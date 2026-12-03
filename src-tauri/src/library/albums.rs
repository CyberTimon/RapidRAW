use crate::app::settings::load_settings;
use crate::library::file_ops::{is_cloud_placeholder, write_file_atomic};
use crate::library::listing::{ImageFile, assign_group_ids, build_image_file, modified_secs};
use crate::library::sidecars::parse_virtual_path;
use crate::metadata::xmp::{folder_raw_stems, has_raw_partner_in};
use anyhow::Result;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tauri::{AppHandle, Manager};

const OPENED_ALBUM_ID: &str = "opened-files";

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AlbumItem {
    Album {
        id: String,
        name: String,
        icon: Option<String>,
        images: Vec<String>,
    },
    Group {
        id: String,
        name: String,
        icon: Option<String>,
        children: Vec<AlbumItem>,
    },
}

fn get_albums_path(app_handle: &AppHandle) -> Result<PathBuf, String> {
    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    let albums_dir = data_dir.join("albums");
    if !albums_dir.exists() {
        fs::create_dir_all(&albums_dir).map_err(|e| e.to_string())?;
    }
    Ok(albums_dir.join("albums.json"))
}

pub fn sort_album_tree(items: &mut [AlbumItem]) {
    items.sort_by(|a, b| {
        let get_sort_key = |item: &AlbumItem| match item {
            AlbumItem::Group { name, .. } => (0, name.to_lowercase()),
            AlbumItem::Album { name, .. } => (1, name.to_lowercase()),
        };

        let key_a = get_sort_key(a);
        let key_b = get_sort_key(b);

        key_a.cmp(&key_b)
    });

    for item in items.iter_mut() {
        if let AlbumItem::Group { children, .. } = item {
            sort_album_tree(children);
        }
    }
}

#[tauri::command]
pub fn get_albums(app_handle: AppHandle) -> Result<Vec<AlbumItem>, String> {
    let path = get_albums_path(&app_handle)?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut items: Vec<AlbumItem> = serde_json::from_str(&content).map_err(|e| e.to_string())?;
    sort_album_tree(&mut items);
    Ok(items)
}

static ALBUMS_LOCK: Mutex<()> = Mutex::new(());

fn lock_albums() -> MutexGuard<'static, ()> {
    ALBUMS_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

#[tauri::command]
pub fn save_albums(tree: Vec<AlbumItem>, app_handle: AppHandle) -> Result<(), String> {
    let _albums = lock_albums();
    write_albums(tree, &app_handle)
}

fn write_albums(mut tree: Vec<AlbumItem>, app_handle: &AppHandle) -> Result<(), String> {
    let path = get_albums_path(app_handle)?;
    sort_album_tree(&mut tree);
    let json_string = serde_json::to_string_pretty(&tree).map_err(|e| e.to_string())?;
    write_file_atomic(&path, json_string.as_bytes()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn add_to_album(
    album_id: String,
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    if let Some(result) = crate::integrations::immich::add_to_album(&app_handle, &album_id, &paths)
    {
        return result;
    }
    let _albums = lock_albums();
    let mut tree = get_albums(app_handle.clone())?;
    if let Some(AlbumItem::Album { images, .. }) = find_album(&mut tree, &album_id) {
        for path in paths {
            if !images.contains(&path) {
                images.push(path);
            }
        }
        write_albums(tree, &app_handle)?;
    }
    Ok(())
}

fn find_album<'a>(items: &'a mut [AlbumItem], target: &str) -> Option<&'a mut AlbumItem> {
    items.iter_mut().find_map(|item| match item {
        AlbumItem::Album { id, .. } if id == target => Some(item),
        AlbumItem::Group { children, .. } => find_album(children, target),
        AlbumItem::Album { .. } => None,
    })
}

#[tauri::command]
pub fn set_opened_album(
    name: String,
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<AlbumItem, String> {
    let _albums = lock_albums();
    let mut tree = get_albums(app_handle.clone())?;
    let album = match find_album(&mut tree, OPENED_ALBUM_ID) {
        Some(AlbumItem::Album { images, .. }) => {
            *images = paths;
            None
        }
        _ => Some(AlbumItem::Album {
            id: OPENED_ALBUM_ID.to_string(),
            name,
            icon: None,
            images: paths,
        }),
    };
    tree.extend(album);
    let opened = find_album(&mut tree, OPENED_ALBUM_ID).cloned();
    write_albums(tree, &app_handle)?;
    opened.ok_or_else(|| "Opened files album is missing".to_string())
}

pub fn sync_album_path_changes(
    app_handle: &AppHandle,
    renames: Option<&HashMap<String, String>>,
    deletions: Option<&HashSet<String>>,
    folder_rename: Option<(&str, &str)>,
) {
    crate::video::project_files::follow_moved_projects(app_handle, renames, folder_rename);
    let _albums = lock_albums();
    if let Ok(mut tree) = get_albums(app_handle.clone()) {
        let mut changed = false;

        fn process_nodes(
            nodes: &mut [AlbumItem],
            renames: Option<&HashMap<String, String>>,
            deletions: Option<&HashSet<String>>,
            folder_rename: Option<(&str, &str)>,
            changed: &mut bool,
        ) {
            for node in nodes.iter_mut() {
                match node {
                    AlbumItem::Album { images, .. } => {
                        let mut new_images = Vec::new();

                        for img in images.drain(..) {
                            let mut current_img = img;

                            if let Some((old_folder, new_folder)) = folder_rename {
                                let img_path = Path::new(&current_img);
                                let old_path = Path::new(old_folder);
                                if let Ok(stripped) = img_path.strip_prefix(old_path) {
                                    let new_img_path = Path::new(new_folder).join(stripped);
                                    current_img = new_img_path.to_string_lossy().into_owned();
                                    *changed = true;
                                }
                            }

                            if let Some(r) = renames {
                                if let Some(new_path) = r.get(&current_img) {
                                    current_img = new_path.clone();
                                    *changed = true;
                                } else if let Some((base_path, vc_id)) =
                                    current_img.rsplit_once("?vc=")
                                    && let Some(new_base) = r.get(base_path)
                                {
                                    current_img = format!("{}?vc={}", new_base, vc_id);
                                    *changed = true;
                                }
                            }

                            let mut is_deleted = false;
                            if let Some(d) = deletions {
                                if d.contains(&current_img) {
                                    is_deleted = true;
                                } else {
                                    let img_path = Path::new(&current_img);
                                    for del_path_str in d {
                                        let del_path = Path::new(del_path_str);
                                        if img_path.starts_with(del_path) {
                                            is_deleted = true;
                                            break;
                                        }

                                        if let Some((base_path, _)) =
                                            current_img.rsplit_once("?vc=")
                                            && base_path == del_path_str
                                        {
                                            is_deleted = true;
                                            break;
                                        }
                                    }
                                }
                            }

                            if !is_deleted {
                                new_images.push(current_img);
                            } else {
                                *changed = true;
                            }
                        }
                        *images = new_images;
                    }
                    AlbumItem::Group { children, .. } => {
                        process_nodes(children, renames, deletions, folder_rename, changed);
                    }
                }
            }
        }

        process_nodes(&mut tree, renames, deletions, folder_rename, &mut changed);

        if changed {
            let _ = write_albums(tree, app_handle);
        }
    }
}

#[tauri::command]
pub async fn get_album_images(
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<Vec<ImageFile>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let enable_xmp_sync = settings.enable_xmp_sync.unwrap_or(false);
        let raw_stems = if enable_xmp_sync {
            let sources: Vec<PathBuf> = paths.iter().map(|p| parse_virtual_path(p).0).collect();
            folder_raw_stems(sources.iter().filter_map(|p| p.parent()))
        } else {
            HashSet::new()
        };

        let mut result_list: Vec<ImageFile> = paths
            .into_par_iter()
            .filter_map(|virtual_path| {
                let (source_path, sidecar_path) = parse_virtual_path(&virtual_path);
                let metadata = fs::metadata(&source_path).ok()?;
                let modified = modified_secs(Ok(metadata), &source_path);
                let is_cloud_placeholder = is_cloud_placeholder(&source_path);

                Some(build_image_file(
                    &app_handle,
                    &settings,
                    &source_path,
                    virtual_path,
                    &sidecar_path,
                    true,
                    modified,
                    is_cloud_placeholder,
                    enable_xmp_sync && !has_raw_partner_in(&source_path, &raw_stems),
                ))
            })
            .collect();

        assign_group_ids(&mut result_list, &settings);
        result_list
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))
}

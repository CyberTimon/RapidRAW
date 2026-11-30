use crate::app::settings::load_settings;
use crate::decode::formats::is_supported_image_file;
use crate::library::file_ops::{is_cloud_placeholder, write_file_atomic};
use crate::library::listing::{ImageFile, assign_group_ids, build_image_file, modified_secs};
use crate::library::sidecars::{VirtualCopy, parse_virtual_path};
use anyhow::Result;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tauri::{AppHandle, Manager};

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
    assign_to_album(&app_handle, &album_id, paths, true)
}

pub(super) fn add_duplicate_to_album(
    app_handle: &AppHandle,
    album_id: &str,
    path: String,
) -> Result<(), String> {
    assign_to_album(app_handle, album_id, vec![path], false)
}

fn assign_to_album(
    app_handle: &AppHandle,
    album_id: &str,
    paths: Vec<String>,
    report_legacy_errors: bool,
) -> Result<(), String> {
    if let Some(result) = crate::integrations::immich::add_to_album(app_handle, album_id, &paths) {
        return if report_legacy_errors { result } else { Ok(()) };
    }
    let auto_copy = load_settings(app_handle.clone())?.auto_virtual_copy_on_album_add;
    let result = add_to_local_album(app_handle, album_id, paths, auto_copy);
    match (auto_copy, report_legacy_errors) {
        (true, _) => result.and_then(|found| {
            found
                .then_some(())
                .ok_or_else(|| format!("Album not found: {album_id}"))
        }),
        (false, true) => result.map(|_| ()),
        (false, false) => Ok(()),
    }
}

pub(super) fn add_existing_to_album(
    app_handle: &AppHandle,
    album_id: &str,
    path: String,
) -> Result<(), String> {
    let paths = vec![path];
    if crate::integrations::immich::add_to_album(app_handle, album_id, &paths).is_some() {
        return Ok(());
    }
    if !add_to_local_album(app_handle, album_id, paths, false)? {
        return Err(format!("Album not found: {album_id}"));
    }
    Ok(())
}

fn find_album_images<'a>(
    items: &'a mut [AlbumItem],
    target_id: &str,
) -> Option<&'a mut Vec<String>> {
    for item in items {
        match item {
            AlbumItem::Album { id, images, .. } if id == target_id => return Some(images),
            AlbumItem::Group { children, .. } => {
                if let Some(images) = find_album_images(children, target_id) {
                    return Some(images);
                }
            }
            _ => {}
        }
    }
    None
}

fn add_to_local_album(
    app_handle: &AppHandle,
    album_id: &str,
    paths: Vec<String>,
    auto_copy: bool,
) -> Result<bool, String> {
    let _albums = lock_albums();
    let mut tree = get_albums(app_handle.clone())?;
    let Some(images) = find_album_images(&mut tree, album_id) else {
        return Ok(false);
    };
    let mut copies = Vec::new();
    let result = append_album_images(images, paths, auto_copy, &mut copies)
        .and_then(|()| write_albums(tree, app_handle));
    if let Err(error) = result {
        return Err(VirtualCopy::rollback(copies, error));
    }
    Ok(true)
}

fn append_album_images(
    images: &mut Vec<String>,
    paths: Vec<String>,
    auto_copy: bool,
    copies: &mut Vec<VirtualCopy>,
) -> Result<(), String> {
    let mut originals: HashSet<_> = images
        .iter()
        .filter(|_| auto_copy)
        .map(|path| parse_virtual_path(path).0)
        .collect();
    for path in paths {
        if auto_copy {
            let (source, _) = parse_virtual_path(&path);
            if is_supported_image_file(&source) && !crate::integrations::immich::is_remote(&source)
            {
                // Reserve one automatic copy per original in this album. Explicit copies can coexist.
                if originals.insert(source.clone()) {
                    if !source.is_file() {
                        return Err(format!("Image not found: {}", source.display()));
                    }
                    let copy = VirtualCopy::create(&path)?;
                    images.push(copy.path.clone());
                    copies.push(copy);
                }
                continue;
            }
        }
        if !images.contains(&path) {
            images.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_assignment_keeps_originals_and_explicit_copies() {
        let paths = vec!["photo.jpg".into(), "photo.jpg?vc=abcdef".into()];
        let mut images = vec!["photo.jpg".into()];
        let mut copies = Vec::new();
        append_album_images(&mut images, paths.clone(), false, &mut copies).unwrap();
        assert_eq!(images, paths);
        assert!(copies.is_empty());
    }

    #[test]
    fn automatic_assignment_copies_the_selected_development_once_per_album() {
        let dir = tempfile::tempdir().unwrap();
        let originals: Vec<String> = ["first.jpg", "second.jpg"]
            .map(|name| {
                let path = dir.path().join(name);
                fs::write(&path, []).unwrap();
                path.to_string_lossy().into_owned()
            })
            .into();
        let edits = br#"{"adjustments":{"exposure":1.5,"crop":{"x":12}}}"#;
        let (_, original_sidecar) = parse_virtual_path(&originals[0]);
        fs::write(&original_sidecar, edits).unwrap();

        let mut first_album = Vec::new();
        let mut copies = Vec::new();
        for _ in 0..2 {
            append_album_images(&mut first_album, originals.clone(), true, &mut copies).unwrap();
        }
        assert_eq!(first_album.len(), 2);
        let (_, first_sidecar) = parse_virtual_path(&first_album[0]);
        let (_, unedited_sidecar) = parse_virtual_path(&first_album[1]);
        assert_eq!(fs::read(&first_sidecar).unwrap(), edits);
        let unedited: serde_json::Value =
            serde_json::from_slice(&fs::read(unedited_sidecar).unwrap()).unwrap();
        assert!(unedited["adjustments"].is_null());

        let new_edits = br#"{"adjustments":{"exposure":2,"crop":{"x":24}}}"#;
        fs::write(&first_sidecar, new_edits).unwrap();
        let mut second_album = Vec::new();
        append_album_images(
            &mut second_album,
            vec![first_album[0].clone()],
            true,
            &mut copies,
        )
        .unwrap();
        assert_ne!(first_album[0], second_album[0]);
        let (_, second_sidecar) = parse_virtual_path(&second_album[0]);
        assert_eq!(fs::read(&second_sidecar).unwrap(), new_edits);
        fs::write(second_sidecar, br#"{"adjustments":null}"#).unwrap();
        assert_eq!(fs::read(first_sidecar).unwrap(), new_edits);
        assert_eq!(fs::read(original_sidecar).unwrap(), edits);
    }

    #[test]
    fn failed_batch_can_remove_new_copies_and_their_default_primary_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("first.jpg");
        fs::write(&original, []).unwrap();
        let paths = vec![
            original.to_string_lossy().into_owned(),
            dir.path()
                .join("missing.jpg")
                .to_string_lossy()
                .into_owned(),
        ];
        let mut images = Vec::new();
        let mut copies = Vec::new();
        let error = append_album_images(&mut images, paths, true, &mut copies).unwrap_err();
        assert_eq!(copies.len(), 1);
        assert_eq!(VirtualCopy::rollback(copies, error.clone()), error);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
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
                ))
            })
            .collect();

        assign_group_ids(&mut result_list, &settings);
        result_list
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))
}

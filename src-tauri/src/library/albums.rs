use crate::catalog::index;
use crate::catalog::query::{self, QueryScope};
use crate::library::file_ops::write_file_atomic;
use crate::library::listing::{ImageFile, album_images};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tauri::{AppHandle, Manager};

pub(crate) const OPENED_ALBUM_ID: &str = "opened-files";
pub(crate) const QUICK: &str = "quick";
const QUICK_NAME: &str = "Quick album";

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum AlbumKind {
    #[default]
    Manual,
    Smart,
    Quick,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AlbumItem {
    Album {
        id: String,
        name: String,
        icon: Option<String>,
        images: Vec<String>,
        #[serde(default, skip_serializing_if = "is_manual")]
        kind: AlbumKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rule: Option<String>,
        #[serde(default, skip_deserializing, skip_serializing_if = "is_zero")]
        count: usize,
    },
    Group {
        id: String,
        name: String,
        icon: Option<String>,
        children: Vec<AlbumItem>,
        #[serde(default, skip_deserializing, skip_serializing_if = "is_zero")]
        count: usize,
    },
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

fn is_manual(kind: &AlbumKind) -> bool {
    *kind == AlbumKind::Manual
}

fn present<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(value).map(Some)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct AlbumPatch {
    pub name: Option<String>,
    #[serde(deserialize_with = "present")]
    pub parent: Option<Option<String>>,
    #[serde(deserialize_with = "present")]
    pub icon: Option<Option<String>>,
    pub rule: Option<String>,
}

impl AlbumItem {
    pub(crate) fn id(&self) -> &str {
        match self {
            AlbumItem::Album { id, .. } | AlbumItem::Group { id, .. } => id,
        }
    }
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

static ALBUMS_LOCK: Mutex<()> = Mutex::new(());

fn lock_albums() -> MutexGuard<'static, ()> {
    ALBUMS_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read_albums(app_handle: &AppHandle) -> Result<Vec<AlbumItem>, String> {
    let path = get_albums_path(app_handle)?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&content).map_err(|e| e.to_string())
}

fn write_albums(mut tree: Vec<AlbumItem>, app_handle: &AppHandle) -> Result<(), String> {
    let path = get_albums_path(app_handle)?;
    sort_album_tree(&mut tree);
    let json_string = serde_json::to_string_pretty(&tree).map_err(|e| e.to_string())?;
    write_file_atomic(&path, json_string.as_bytes()).map_err(|e| e.to_string())
}

pub(crate) fn edit_albums<T>(
    app_handle: &AppHandle,
    edit: impl FnOnce(&mut Vec<AlbumItem>) -> Result<T, String>,
) -> Result<T, String> {
    let _albums = lock_albums();
    let mut tree = read_albums(app_handle)?;
    let result = edit(&mut tree)?;
    write_albums(tree, app_handle)?;
    crate::catalog::changed("albums");
    crate::catalog::lrbridge::record_library_change();
    Ok(result)
}

fn library_scope() -> QueryScope {
    QueryScope {
        library: Some(true),
        ..Default::default()
    }
}

fn smart_count(rule: Option<&str>) -> usize {
    index::get()
        .and_then(|index| {
            index
                .read(|conn| query::count(conn, rule.unwrap_or_default(), &library_scope()))
                .ok()
        })
        .unwrap_or(0) as usize
}

fn count_tree(items: &mut [AlbumItem]) -> usize {
    let mut total = 0;
    for item in items.iter_mut() {
        total += match item {
            AlbumItem::Album {
                kind: AlbumKind::Smart,
                rule,
                count,
                ..
            } => {
                *count = smart_count(rule.as_deref());
                *count
            }
            AlbumItem::Album { images, count, .. } => {
                *count = images.len();
                *count
            }
            AlbumItem::Group {
                children, count, ..
            } => {
                *count = count_tree(children);
                *count
            }
        };
    }
    total
}

pub(crate) fn find_item<'a>(items: &'a mut [AlbumItem], target: &str) -> Option<&'a mut AlbumItem> {
    for item in items.iter_mut() {
        if item.id() == target {
            return Some(item);
        }
        if let AlbumItem::Group { children, .. } = item
            && let Some(found) = find_item(children, target)
        {
            return Some(found);
        }
    }
    None
}

pub(crate) fn take_item(items: &mut Vec<AlbumItem>, target: &str) -> Option<AlbumItem> {
    if let Some(at) = items.iter().position(|item| item.id() == target) {
        return Some(items.remove(at));
    }
    items.iter_mut().find_map(|item| match item {
        AlbumItem::Group { children, .. } => take_item(children, target),
        AlbumItem::Album { .. } => None,
    })
}

pub(crate) fn parent_of(items: &[AlbumItem], target: &str) -> Option<Option<String>> {
    for item in items {
        if item.id() == target {
            return Some(None);
        }
        if let AlbumItem::Group { id, children, .. } = item
            && let Some(found) = parent_of(children, target)
        {
            return Some(found.or_else(|| Some(id.clone())));
        }
    }
    None
}

fn contains(item: &AlbumItem, target: &str) -> bool {
    item.id() == target
        || matches!(item, AlbumItem::Group { children, .. } if children.iter().any(|child| contains(child, target)))
}

pub(crate) fn insert_item(
    tree: &mut Vec<AlbumItem>,
    parent: Option<&str>,
    item: AlbumItem,
) -> Result<(), String> {
    match parent {
        None => tree.push(item),
        Some(parent) => match find_item(tree, parent) {
            Some(AlbumItem::Group { children, .. }) => children.push(item),
            _ => return Err("Albums can only be placed inside a group".to_string()),
        },
    }
    Ok(())
}

fn album_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("An album needs a name".to_string());
    }
    Ok(name.to_string())
}

pub(crate) fn quick_album() -> AlbumItem {
    AlbumItem::Album {
        id: QUICK.to_string(),
        name: QUICK_NAME.to_string(),
        icon: None,
        images: Vec::new(),
        kind: AlbumKind::Quick,
        rule: None,
        count: 0,
    }
}

fn editable_images<'a>(
    tree: &'a mut Vec<AlbumItem>,
    album_id: &str,
) -> Result<&'a mut Vec<String>, String> {
    if album_id == QUICK && find_item(tree, QUICK).is_none() {
        tree.push(quick_album());
    }
    match find_item(tree, album_id) {
        Some(AlbumItem::Album {
            kind: AlbumKind::Smart,
            ..
        }) => Err("Photos can't be added to a smart album".to_string()),
        Some(AlbumItem::Album { images, .. }) => Ok(images),
        _ => Err("This album no longer exists".to_string()),
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| format!("Task failed: {}", e))?
}

#[tauri::command]
pub async fn get_albums(app_handle: AppHandle) -> Result<Vec<AlbumItem>, String> {
    blocking(move || {
        let mut items = {
            let _albums = lock_albums();
            read_albums(&app_handle)?
        };
        if find_item(&mut items, QUICK).is_none() {
            items.push(quick_album());
        }
        index::barrier();
        count_tree(&mut items);
        sort_album_tree(&mut items);
        Ok(items)
    })
    .await
}

#[tauri::command]
pub async fn album_create(
    parent: Option<String>,
    name: String,
    kind: String,
    rule: Option<String>,
    icon: Option<String>,
    app_handle: AppHandle,
) -> Result<String, String> {
    blocking(move || {
        let name = album_name(&name)?;
        let id = uuid::Uuid::new_v4().to_string();
        let item = match kind.as_str() {
            "group" => AlbumItem::Group {
                id: id.clone(),
                name,
                icon,
                children: Vec::new(),
                count: 0,
            },
            "album" | "smart" => AlbumItem::Album {
                id: id.clone(),
                name,
                icon,
                images: Vec::new(),
                kind: if kind == "smart" {
                    AlbumKind::Smart
                } else {
                    AlbumKind::Manual
                },
                rule: rule.filter(|_| kind == "smart"),
                count: 0,
            },
            other => return Err(format!("Unknown album kind: {}", other)),
        };
        edit_albums(&app_handle, |tree| {
            insert_item(tree, parent.as_deref(), item)
        })?;
        Ok(id)
    })
    .await
}

#[tauri::command]
pub async fn album_update(
    id: String,
    patch: AlbumPatch,
    app_handle: AppHandle,
) -> Result<(), String> {
    blocking(move || {
        if id == QUICK {
            return Err("The Quick album can't be changed".to_string());
        }
        edit_albums(&app_handle, |tree| {
            let item =
                find_item(tree, &id).ok_or_else(|| "This album no longer exists".to_string())?;
            if let Some(new_name) = &patch.name {
                let new_name = album_name(new_name)?;
                match item {
                    AlbumItem::Album { name, .. } | AlbumItem::Group { name, .. } => {
                        *name = new_name
                    }
                }
            }
            if let Some(new_icon) = patch.icon {
                match item {
                    AlbumItem::Album { icon, .. } | AlbumItem::Group { icon, .. } => {
                        *icon = new_icon
                    }
                }
            }
            if let Some(new_rule) = patch.rule {
                match item {
                    AlbumItem::Album {
                        kind: AlbumKind::Smart,
                        rule,
                        ..
                    } => *rule = Some(new_rule),
                    _ => return Err("Only smart albums have a rule".to_string()),
                }
            }
            if let Some(parent) = patch.parent {
                if parent
                    .as_deref()
                    .is_some_and(|parent| contains(item, parent))
                {
                    return Err("A group can't be moved into itself".to_string());
                }
                let moved = take_item(tree, &id)
                    .ok_or_else(|| "This album no longer exists".to_string())?;
                insert_item(tree, parent.as_deref(), moved)?;
            }
            Ok(())
        })
    })
    .await
}

#[derive(Serialize, Deserialize)]
pub struct RemovedAlbum {
    parent: Option<String>,
    item: AlbumItem,
}

#[tauri::command]
pub async fn album_delete(
    ids: Vec<String>,
    app_handle: AppHandle,
) -> Result<Vec<RemovedAlbum>, String> {
    blocking(move || {
        edit_albums(&app_handle, |tree| {
            let mut removed = Vec::new();
            for id in &ids {
                let parent = parent_of(tree, id).flatten();
                if id == QUICK {
                    if let Some(item) = find_item(tree, QUICK) {
                        removed.push(RemovedAlbum {
                            parent,
                            item: item.clone(),
                        });
                        if let AlbumItem::Album { images, .. } = item {
                            images.clear();
                        }
                    }
                } else if let Some(item) = take_item(tree, id) {
                    removed.push(RemovedAlbum { parent, item });
                }
            }
            Ok(removed)
        })
    })
    .await
}

#[tauri::command]
pub async fn album_restore(items: Vec<RemovedAlbum>, app_handle: AppHandle) -> Result<(), String> {
    blocking(move || {
        edit_albums(&app_handle, |tree| {
            for RemovedAlbum { parent, item } in items.into_iter().rev() {
                if item.id() == QUICK {
                    if let (AlbumItem::Album { images: saved, .. }, Ok(images)) =
                        (item, editable_images(tree, QUICK))
                    {
                        *images = saved;
                    }
                    continue;
                }
                if find_item(tree, item.id()).is_some() {
                    continue;
                }
                let parent = parent.filter(|parent| find_item(tree, parent).is_some());
                insert_item(tree, parent.as_deref(), item)?;
            }
            Ok(())
        })
    })
    .await
}

#[tauri::command]
pub async fn add_to_album(
    album_id: String,
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    blocking(move || add_paths(&album_id, paths, &app_handle)).await
}

pub fn add_paths(album_id: &str, paths: Vec<String>, app_handle: &AppHandle) -> Result<(), String> {
    if let Some(result) = crate::integrations::immich::add_to_album(app_handle, album_id, &paths) {
        return result;
    }
    edit_albums(app_handle, |tree| {
        let images = editable_images(tree, album_id)?;
        for path in paths {
            if !images.contains(&path) {
                images.push(path);
            }
        }
        Ok(())
    })
}

#[tauri::command]
pub async fn album_remove(
    album_id: String,
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    blocking(move || {
        let removed: HashSet<String> = paths.into_iter().collect();
        edit_albums(&app_handle, |tree| {
            editable_images(tree, &album_id)?.retain(|path| !removed.contains(path));
            Ok(())
        })
    })
    .await
}

#[tauri::command]
pub fn set_opened_album(
    name: String,
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<AlbumItem, String> {
    edit_albums(&app_handle, |tree| {
        match find_item(tree, OPENED_ALBUM_ID) {
            Some(AlbumItem::Album { images, .. }) => *images = paths,
            _ => tree.push(AlbumItem::Album {
                id: OPENED_ALBUM_ID.to_string(),
                name,
                icon: None,
                images: paths,
                kind: AlbumKind::Manual,
                rule: None,
                count: 0,
            }),
        }
        let mut opened = find_item(tree, OPENED_ALBUM_ID)
            .cloned()
            .ok_or_else(|| "Opened files album is missing".to_string())?;
        count_tree(std::slice::from_mut(&mut opened));
        Ok(opened)
    })
}

pub fn moved_path(
    path: &str,
    renames: Option<&HashMap<String, String>>,
    folder_rename: Option<(&str, &str)>,
) -> Option<String> {
    let in_folder = folder_rename.and_then(|(old_folder, new_folder)| {
        let stripped = Path::new(path).strip_prefix(old_folder).ok()?;
        Some(if stripped.as_os_str().is_empty() {
            new_folder.to_string()
        } else {
            Path::new(new_folder)
                .join(stripped)
                .to_string_lossy()
                .into_owned()
        })
    });
    let current = in_folder.as_deref().unwrap_or(path);
    let renamed = renames.and_then(|renames| {
        renames.get(current).cloned().or_else(|| {
            let (base, copy) = current.rsplit_once("?vc=")?;
            renames
                .get(base)
                .map(|new_base| format!("{}?vc={}", new_base, copy))
        })
    });
    renamed.or(in_folder)
}

fn follow_paths(
    images: &mut Vec<String>,
    renames: Option<&HashMap<String, String>>,
    deletions: Option<&HashSet<String>>,
    folder_rename: Option<(&str, &str)>,
) -> bool {
    let mut changed = false;
    let mut new_images = Vec::with_capacity(images.len());
    for mut current in images.drain(..) {
        if let Some(moved) = moved_path(&current, renames, folder_rename) {
            current = moved;
            changed = true;
        }
        let deleted = deletions.is_some_and(|deletions| {
            deletions.contains(&current)
                || deletions.iter().any(|deleted| {
                    Path::new(&current).starts_with(deleted)
                        || current
                            .rsplit_once("?vc=")
                            .is_some_and(|(base, _)| base == deleted)
                })
        });
        if deleted {
            changed = true;
        } else {
            new_images.push(current);
        }
    }
    *images = new_images;
    changed
}

fn follow_tree(
    items: &mut [AlbumItem],
    renames: Option<&HashMap<String, String>>,
    deletions: Option<&HashSet<String>>,
    folder_rename: Option<(&str, &str)>,
) -> bool {
    let mut changed = false;
    for item in items.iter_mut() {
        changed |= match item {
            AlbumItem::Album { images, .. } => {
                follow_paths(images, renames, deletions, folder_rename)
            }
            AlbumItem::Group { children, .. } => {
                follow_tree(children, renames, deletions, folder_rename)
            }
        };
    }
    changed
}

pub fn sync_album_path_changes(
    app_handle: &AppHandle,
    renames: Option<&HashMap<String, String>>,
    deletions: Option<&HashSet<String>>,
    folder_rename: Option<(&str, &str)>,
) {
    crate::video::project_files::follow_moved_projects(app_handle, renames, folder_rename);
    let _albums = lock_albums();
    if let Ok(mut tree) = read_albums(app_handle)
        && follow_tree(&mut tree, renames, deletions, folder_rename)
        && write_albums(tree, app_handle).is_ok()
    {
        crate::catalog::changed("albums");
        crate::catalog::lrbridge::record_library_change();
    }
}

pub(crate) fn stored_albums(app_handle: &AppHandle) -> Result<Option<Vec<AlbumItem>>, String> {
    let _albums = lock_albums();
    if !get_albums_path(app_handle)?.exists() {
        return Ok(None);
    }
    read_albums(app_handle).map(Some)
}

pub fn album_paths(app_handle: &AppHandle, album_id: &str) -> Result<Vec<String>, String> {
    let mut tree = {
        let _albums = lock_albums();
        read_albums(app_handle)?
    };
    match find_item(&mut tree, album_id) {
        Some(AlbumItem::Album {
            kind: AlbumKind::Smart,
            rule,
            ..
        }) => crate::catalog::facets::search(rule.as_deref().unwrap_or_default()),
        Some(AlbumItem::Album { images, .. }) => Ok(std::mem::take(images)),
        _ => Ok(Vec::new()),
    }
}

pub fn quick_count(app_handle: &AppHandle) -> usize {
    let _albums = lock_albums();
    read_albums(app_handle)
        .ok()
        .and_then(|mut tree| match find_item(&mut tree, QUICK) {
            Some(AlbumItem::Album { images, .. }) => Some(images.len()),
            _ => None,
        })
        .unwrap_or(0)
}

#[tauri::command]
pub async fn get_album_images(paths: Vec<String>) -> Result<Vec<ImageFile>, String> {
    tauri::async_runtime::spawn_blocking(move || album_images(paths))
        .await
        .map_err(|e| format!("Task failed: {}", e))
}

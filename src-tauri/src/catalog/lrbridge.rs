use crate::catalog::export_keywords;
use crate::catalog::importers::{SourceApp, linked, normalize_capture_time};
use crate::catalog::index::{
    self,
    roots::{dir_path, rel_under},
    rows::{decode_paths, now_ms},
};
use crate::catalog::keywords::{Tree, path_key, text};
use crate::library::albums::{AlbumItem, AlbumKind};
use crate::library::file_ops::write_file_atomic;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime};
use tauri::{AppHandle, Manager};

pub const FORMAT_VERSION: u32 = 1;
pub const CHANGES_FORMAT: &str = "rapidraw.lightroom.changes";
pub const ACK_FORMAT: &str = "rapidraw.lightroom.ack";
pub const CHANGES_FILE: &str = "RapidRAW-changes.json";
const ACK_PREFIX: &str = "RapidRAW-ack-";
const APPLYING_PREFIX: &str = "RapidRAW-applying-";
const FOLDER_SUFFIX: &str = ".rapidraw";
const PLUGIN_RESOURCE: &str = "resources/lightroom/RapidRAW.lrplugin";
const PLUGIN_NAME: &str = "RapidRAW.lrplugin";
const POLL: Duration = Duration::from_secs(30);
const SETTLE: Duration = Duration::from_secs(2);
const RESYNC: Duration = Duration::from_secs(10 * 60);
const STALE_CLAIM: Duration = Duration::from_secs(15 * 60);
const RETRY_FIRST_MS: i64 = 5 * 60 * 1000;
const RETRY_MAX_MS: i64 = 24 * 60 * 60 * 1000;
const BRIDGE_DIR: &str = "lightroom";
const PLUGIN_FILE: &str = "plugin.json";

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PhotoValues {
    pub rating: u8,
    pub pick: i8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<Vec<String>>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Retry {
    #[serde(skip_serializing_if = "is_zero")]
    pub failures: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<i64>,
}

impl Retry {
    fn waiting(&self, now: i64) -> bool {
        self.retry_at.is_some_and(|at| at > now)
    }

    fn failed(&mut self, now: i64) {
        self.failures = self.failures.saturating_add(1);
        let delay = RETRY_FIRST_MS << self.failures.saturating_sub(1).min(16);
        self.retry_at = Some(now.saturating_add(delay.min(RETRY_MAX_MS)));
    }
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PhotoBase {
    #[serde(flatten)]
    pub values: PhotoValues,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lr_id: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
    #[serde(flatten)]
    pub retry: Retry,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AlbumBase {
    pub path: Vec<String>,
    pub members: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lr_id: Option<String>,
    #[serde(flatten)]
    pub retry: Retry,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Base {
    pub photos: HashMap<String, PhotoBase>,
    pub albums: HashMap<String, AlbumBase>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_sent: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_ack: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Photo {
    pub id: String,
    pub path: String,
    pub capture_time: Option<String>,
    pub values: PhotoValues,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Album {
    pub id: String,
    pub path: Vec<String>,
    pub members: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PhotoChange {
    pub id: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lr_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pick: Option<i8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords_add: Vec<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords_remove: Vec<Vec<String>>,
}

impl PhotoChange {
    fn has_fields(&self) -> bool {
        self.rating.is_some()
            || self.pick.is_some()
            || self.label.is_some()
            || !self.keywords_add.is_empty()
            || !self.keywords_remove.is_empty()
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AlbumChange {
    pub id: String,
    pub path: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_path: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lr_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct KeywordInfo {
    pub path: Vec<String>,
    pub include_on_export: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub synonyms: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ChangeFile {
    pub format: String,
    pub version: u32,
    pub batch: String,
    pub created_at: i64,
    pub catalog: String,
    pub photos: Vec<PhotoChange>,
    pub albums: Vec<AlbumChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<KeywordInfo>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AckEntry {
    pub id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lr_id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AckFile {
    pub format: String,
    pub version: u32,
    pub batch: String,
    pub changes: String,
    pub photos: Vec<AckEntry>,
    pub albums: Vec<AckEntry>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pending {
    pub photos: Vec<PhotoChange>,
    pub albums: Vec<AlbumChange>,
    pub keywords: Vec<KeywordInfo>,
    pub seeds: Vec<(String, PhotoBase)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BaseUpdate {
    pub photos: Vec<(String, PhotoBase)>,
    pub albums: Vec<(String, AlbumBase)>,
    pub removed_albums: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LightroomState {
    Photo {
        path: String,
        lr_id: Option<String>,
        values: PhotoValues,
    },
    Album {
        album_id: String,
        lr_id: Option<String>,
        path: Vec<String>,
        members: Vec<String>,
    },
}

#[derive(Serialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub waiting_photos: usize,
    pub waiting_albums: usize,
    pub acknowledged: usize,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CatalogStatus {
    pub path: String,
    pub name: String,
    pub folder: String,
    pub pending: usize,
    pub waiting_photos: usize,
    pub waiting_albums: usize,
    pub applying: bool,
    pub missing: usize,
    pub failed: usize,
    pub last_sent: Option<i64>,
    pub last_ack: Option<i64>,
    pub synced_at: Option<i64>,
    pub plugin_installed: bool,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeStatus {
    pub catalogs: Vec<CatalogStatus>,
    pub plugin_installed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LinkedLightroom {
    pub catalog: PathBuf,
    pub roots: Vec<PathBuf>,
    pub synced_at: Option<i64>,
}

static LINKED: RwLock<Vec<LinkedLightroom>> = RwLock::new(Vec::new());
static IMPORTING: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());
static DIRTY: Mutex<bool> = Mutex::new(false);
static WAKE: Condvar = Condvar::new();
static STARTED: AtomicBool = AtomicBool::new(false);
static RETRIES: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());
static BASES: Mutex<()> = Mutex::new(());

pub fn catalog_key(catalog: &Path) -> String {
    let absolute = std::path::absolute(catalog).unwrap_or_else(|_| catalog.to_path_buf());
    let key = absolute.to_string_lossy().replace('\\', "/");
    if cfg!(any(windows, target_os = "macos")) {
        key.to_lowercase()
    } else {
        key
    }
}

fn data_file(name: &str) -> Option<PathBuf> {
    crate::catalog::data_dir().map(|dir| dir.join(BRIDGE_DIR).join(name))
}

fn base_file(key: &str) -> Option<PathBuf> {
    let hash = blake3::hash(key.as_bytes()).to_hex();
    data_file(&format!("{}.json", &hash[..16]))
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(text)?;
    }
    write_file_atomic(path, &serde_json::to_vec(value).map_err(text)?).map_err(text)
}

fn load_base(key: &str) -> Base {
    base_file(key)
        .and_then(|path| read_json(&path))
        .unwrap_or_default()
}

fn edit_base<T>(key: &str, edit: impl FnOnce(&mut Base) -> T) -> Result<T, String> {
    let _bases = BASES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut base = load_base(key);
    let result = edit(&mut base);
    write_json(
        &base_file(key).ok_or_else(crate::catalog::keywords::unavailable)?,
        &base,
    )?;
    Ok(result)
}

pub fn bridge_dir(catalog: &Path) -> PathBuf {
    let stem = catalog
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    catalog.with_file_name(format!("{}{}", stem, FOLDER_SUFFIX))
}

fn label_text(label: &Option<String>) -> String {
    label.clone().unwrap_or_else(|| "none".to_string())
}

fn minus(list: &[Vec<String>], other: &[Vec<String>]) -> Vec<Vec<String>> {
    let other: HashSet<String> = other.iter().map(|item| path_key(item)).collect();
    list.iter()
        .filter(|item| !other.contains(&path_key(item)))
        .cloned()
        .collect()
}

fn minus_ids(list: &[String], other: &[String]) -> Vec<String> {
    let other: HashSet<&String> = other.iter().collect();
    list.iter()
        .filter(|item| !other.contains(item))
        .cloned()
        .collect()
}

fn photo_change(photo: &Photo, base: &PhotoBase) -> PhotoChange {
    let now = &photo.values;
    let was = &base.values;
    PhotoChange {
        id: photo.id.clone(),
        path: photo.path.clone(),
        capture_time: photo.capture_time.clone(),
        lr_id: base.lr_id.clone(),
        rating: (now.rating != was.rating).then_some(now.rating),
        pick: (now.pick != was.pick).then_some(now.pick),
        label: (now.label != was.label).then(|| label_text(&now.label)),
        keywords_add: minus(&now.keywords, &was.keywords),
        keywords_remove: minus(&was.keywords, &now.keywords),
    }
}

pub fn changes_since(
    photos: &[Photo],
    albums: &[Album],
    base: &Base,
    deleted: &HashSet<String>,
    now: i64,
) -> Pending {
    let mut pending = Pending::default();
    let current: HashMap<&str, &Photo> = photos.iter().map(|p| (p.id.as_str(), p)).collect();
    for photo in photos {
        match base.photos.get(&photo.id) {
            None => pending.seeds.push((
                photo.id.clone(),
                PhotoBase {
                    values: photo.values.clone(),
                    path: photo.path.clone(),
                    ..PhotoBase::default()
                },
            )),
            Some(known) if known.missing || known.retry.waiting(now) => {}
            Some(known) => {
                let change = photo_change(photo, known);
                if change.has_fields() {
                    pending.photos.push(change);
                }
            }
        }
    }
    let usable = |id: &String| {
        current.contains_key(id.as_str()) && !base.photos.get(id).is_some_and(|b| b.missing)
    };
    let mut seen: HashSet<&str> = HashSet::new();
    for album in albums {
        seen.insert(album.id.as_str());
        let members: Vec<String> = album
            .members
            .iter()
            .filter(|m| usable(m))
            .cloned()
            .collect();
        let previous = base.albums.get(&album.id);
        if (previous.is_none() && members.is_empty())
            || previous.is_some_and(|p| p.retry.waiting(now))
        {
            continue;
        }
        let before = previous.map(|p| p.members.as_slice()).unwrap_or_default();
        let add = minus_ids(&members, before);
        let remove = minus_ids(before, &album.members);
        let moved = previous.is_some_and(|p| p.path != album.path);
        if previous.is_some() && add.is_empty() && remove.is_empty() && !moved {
            continue;
        }
        pending.albums.push(AlbumChange {
            id: album.id.clone(),
            path: album.path.clone(),
            previous_path: previous.filter(|_| moved).map(|p| p.path.clone()),
            lr_id: previous.and_then(|p| p.lr_id.clone()),
            add,
            remove,
            deleted: false,
        });
    }
    for (id, previous) in &base.albums {
        if seen.contains(id.as_str()) || !deleted.contains(id) || previous.retry.waiting(now) {
            continue;
        }
        pending.albums.push(AlbumChange {
            id: id.clone(),
            path: previous.path.clone(),
            lr_id: previous.lr_id.clone(),
            remove: previous.members.clone(),
            deleted: true,
            ..AlbumChange::default()
        });
    }
    let listed: HashSet<String> = pending.photos.iter().map(|p| p.id.clone()).collect();
    let mut referenced: HashSet<String> = HashSet::new();
    for album in &mut pending.albums {
        for list in [&mut album.add, &mut album.remove] {
            list.retain(|id| {
                if listed.contains(id) || referenced.contains(id) {
                    return true;
                }
                let path = current
                    .get(id.as_str())
                    .map(|p| p.path.clone())
                    .or_else(|| base.photos.get(id).map(|b| b.path.clone()))
                    .filter(|path| !path.is_empty());
                if path.is_some() {
                    referenced.insert(id.clone());
                }
                path.is_some()
            });
        }
    }
    let mut references: Vec<String> = referenced.into_iter().collect();
    references.sort();
    for id in references {
        let known = base.photos.get(&id);
        let photo = current.get(id.as_str());
        pending.photos.push(PhotoChange {
            path: photo
                .map(|p| p.path.clone())
                .or_else(|| known.map(|b| b.path.clone()))
                .unwrap_or_default(),
            capture_time: photo.and_then(|p| p.capture_time.clone()),
            lr_id: known.and_then(|b| b.lr_id.clone()),
            id,
            ..PhotoChange::default()
        });
    }
    pending.photos.sort_by(|a, b| a.id.cmp(&b.id));
    pending
        .albums
        .sort_by(|a, b| (&a.path, &a.id).cmp(&(&b.path, &b.id)));
    pending
}

pub fn keyword_info(photos: &[PhotoChange], tree: &Tree) -> Vec<KeywordInfo> {
    let mut seen: HashSet<Vec<String>> = HashSet::new();
    let mut info = Vec::new();
    for path in photos.iter().flat_map(|p| &p.keywords_add) {
        let mut private = false;
        for depth in 1..=path.len() {
            let prefix = &path[..depth];
            let node = tree.at(prefix);
            private |= node.is_some_and(|n| n.flags.private);
            let Some(node) = node else {
                continue;
            };
            if !seen.insert(prefix.to_vec()) {
                continue;
            }
            info.push(KeywordInfo {
                path: prefix.to_vec(),
                include_on_export: node.flags.include_on_export
                    && !node.flags.container
                    && !private,
                synonyms: node.synonyms.clone(),
            });
        }
    }
    info
}

fn id_text(value: &Option<Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

pub fn apply_ack(base: &Base, changes: &ChangeFile, ack: &AckFile, now: i64) -> BaseUpdate {
    let mut update = BaseUpdate::default();
    if ack.batch != changes.batch {
        return update;
    }
    let photo_acks: HashMap<&str, &AckEntry> =
        ack.photos.iter().map(|a| (a.id.as_str(), a)).collect();
    let mut applied: HashSet<&str> = HashSet::new();
    for change in &changes.photos {
        let Some(entry) = photo_acks.get(change.id.as_str()) else {
            continue;
        };
        let mut next = base.photos.get(&change.id).cloned().unwrap_or_default();
        next.path = change.path.clone();
        match entry.status.as_str() {
            "applied" => {
                applied.insert(change.id.as_str());
                if let Some(rating) = change.rating {
                    next.values.rating = rating;
                }
                if let Some(pick) = change.pick {
                    next.values.pick = pick;
                }
                if let Some(label) = &change.label {
                    next.values.label = (label != "none").then(|| label.clone());
                }
                next.values
                    .keywords
                    .retain(|k| !change.keywords_remove.contains(k));
                for keyword in &change.keywords_add {
                    if !next.values.keywords.contains(keyword) {
                        next.values.keywords.push(keyword.clone());
                    }
                }
                next.lr_id = id_text(&entry.lr_id).or(next.lr_id);
                next.missing = false;
                next.retry = Retry::default();
            }
            "missing" | "mismatch" => next.missing = true,
            _ => next.retry.failed(now),
        }
        update.photos.push((change.id.clone(), next));
    }
    let album_acks: HashMap<&str, &AckEntry> =
        ack.albums.iter().map(|a| (a.id.as_str(), a)).collect();
    for change in &changes.albums {
        let Some(entry) = album_acks.get(change.id.as_str()) else {
            continue;
        };
        if entry.status != "applied" {
            let mut next = base
                .albums
                .get(&change.id)
                .cloned()
                .unwrap_or_else(|| AlbumBase {
                    path: change.path.clone(),
                    ..AlbumBase::default()
                });
            next.retry.failed(now);
            update.albums.push((change.id.clone(), next));
            continue;
        }
        if change.deleted {
            update.removed_albums.push(change.id.clone());
            continue;
        }
        let mut next = base.albums.get(&change.id).cloned().unwrap_or_default();
        next.retry = Retry::default();
        next.path = change.path.clone();
        next.members.retain(|m| !change.remove.contains(m));
        for member in &change.add {
            if applied.contains(member.as_str()) && !next.members.contains(member) {
                next.members.push(member.clone());
            }
        }
        next.lr_id = id_text(&entry.lr_id).or(next.lr_id);
        update.albums.push((change.id.clone(), next));
    }
    update
}

impl Base {
    pub fn apply(&mut self, update: &BaseUpdate) {
        for (id, photo) in &update.photos {
            self.photos.insert(id.clone(), photo.clone());
        }
        for (id, album) in &update.albums {
            self.albums.insert(id.clone(), album.clone());
        }
        for id in &update.removed_albums {
            self.albums.remove(id);
        }
    }
}

pub fn record_lightroom_state(catalog: &Path, states: &[LightroomState]) -> Result<(), String> {
    let mut update = BaseUpdate::default();
    for state in states {
        match state {
            LightroomState::Photo {
                path,
                lr_id,
                values,
            } => update.photos.push((
                path.clone(),
                PhotoBase {
                    values: values.clone(),
                    path: path.clone(),
                    lr_id: lr_id.clone(),
                    ..PhotoBase::default()
                },
            )),
            LightroomState::Album {
                album_id,
                lr_id,
                path,
                members,
            } => update.albums.push((
                album_id.clone(),
                AlbumBase {
                    path: path.clone(),
                    members: members.clone(),
                    lr_id: lr_id.clone(),
                    ..AlbumBase::default()
                },
            )),
        }
    }
    edit_base(&catalog_key(catalog), |base| base.apply(&update))
}

pub fn album_for_collection(catalog: &Path, lr_id: &str) -> Option<String> {
    load_base(&catalog_key(catalog))
        .albums
        .into_iter()
        .find(|(_, album)| album.lr_id.as_deref() == Some(lr_id))
        .map(|(id, _)| id)
}

fn pick_value(flag: Option<&str>) -> i8 {
    match flag {
        Some("pick") => 1,
        Some("reject") => -1,
        _ => 0,
    }
}

pub fn current_photos(conn: &Connection, roots: &[PathBuf]) -> rusqlite::Result<Vec<Photo>> {
    let mut stmt = conn.prepare(
        "SELECT i.capture_time, i.rating, i.flag, i.label, i.keywords, r.mount_path, d.rel_path, f.name
         FROM images i
         JOIN files f ON f.file_id = i.file_id
         JOIN dirs d ON d.dir_id = f.dir_id
         JOIN roots r ON r.root_id = d.root_id
         WHERE i.copy_tag = '' AND i.pending = 0",
    )?;
    let rows = stmt.query_map([], |row| {
        let mount: String = row.get(5)?;
        let rel: String = row.get(6)?;
        let name: String = row.get(7)?;
        let path = dir_path(Path::new(&mount), &rel)
            .join(name)
            .to_string_lossy()
            .into_owned();
        let label: Option<String> = row.get(3)?;
        Ok(Photo {
            id: path.clone(),
            capture_time: row
                .get::<_, Option<String>>(0)?
                .as_deref()
                .and_then(normalize_capture_time),
            values: PhotoValues {
                rating: row.get::<_, i64>(1)?.clamp(0, 5) as u8,
                pick: pick_value(row.get::<_, Option<String>>(2)?.as_deref()),
                label: label
                    .map(|l| l.trim().to_lowercase())
                    .filter(|l| !l.is_empty()),
                keywords: decode_paths(row.get::<_, Option<String>>(4)?.as_deref()),
            },
            path,
        })
    })?;
    let mut photos = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for photo in rows {
        let photo = photo?;
        let inside = roots
            .iter()
            .any(|root| rel_under(root, Path::new(&photo.path)).is_some());
        if inside && seen.insert(photo.id.clone()) {
            photos.push(photo);
        }
    }
    photos.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(photos)
}

fn collect_albums(items: &[AlbumItem], parents: &mut Vec<String>, albums: &mut Vec<Album>) {
    for item in items {
        match item {
            AlbumItem::Group { name, children, .. } => {
                parents.push(name.clone());
                collect_albums(children, parents, albums);
                parents.pop();
            }
            AlbumItem::Album {
                id,
                name,
                images,
                kind: AlbumKind::Manual,
                ..
            } if id != crate::library::albums::OPENED_ALBUM_ID => {
                let mut path = parents.clone();
                path.push(name.clone());
                albums.push(Album {
                    id: id.clone(),
                    path,
                    members: images.clone(),
                });
            }
            AlbumItem::Album { .. } => {}
        }
    }
}

fn current_albums() -> Option<(Vec<Album>, bool)> {
    let tree = crate::library::albums::stored_albums(crate::catalog::app()?).ok()?;
    let mut albums = Vec::new();
    if let Some(tree) = &tree {
        collect_albums(tree, &mut Vec::new(), &mut albums);
    }
    Some((albums, tree.is_some()))
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn names_in(folder: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(prefix) && n.ends_with(".json"))
                })
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

fn safe_name(name: &str) -> bool {
    name.starts_with(APPLYING_PREFIX)
        && name.ends_with(".json")
        && !name.contains(['/', '\\'])
        && !name.contains("..")
}

struct Acknowledged {
    ack_path: PathBuf,
    ack: AckFile,
    claimed: Option<(PathBuf, ChangeFile)>,
}

fn acknowledgements(folder: &Path) -> Vec<Acknowledged> {
    let mut acks: Vec<Acknowledged> = names_in(folder, ACK_PREFIX)
        .into_iter()
        .map(|ack_path| {
            let ack = read_json::<AckFile>(&ack_path)
                .filter(|a| a.format == ACK_FORMAT)
                .unwrap_or_default();
            let claimed = safe_name(&ack.changes)
                .then(|| folder.join(&ack.changes))
                .and_then(|path| read_json::<ChangeFile>(&path).map(|file| (path, file)));
            Acknowledged {
                ack_path,
                ack,
                claimed,
            }
        })
        .collect();
    acks.sort_by(|a, b| a.ack.batch.cmp(&b.ack.batch));
    acks
}

fn claimed_at(path: &Path) -> Option<SystemTime> {
    let seconds: u64 = path
        .file_name()?
        .to_str()?
        .strip_prefix(APPLYING_PREFIX)?
        .split(['-', '.'])
        .next()?
        .parse()
        .ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

fn is_stale_claim(path: &Path) -> bool {
    claimed_at(path)
        .or_else(|| std::fs::metadata(path).ok()?.modified().ok())
        .and_then(|claimed| SystemTime::now().duration_since(claimed).ok())
        .is_some_and(|age| age > STALE_CLAIM)
}

fn in_flight(folder: &Path, acknowledged: &HashSet<PathBuf>) -> Vec<ChangeFile> {
    let mut flying = Vec::new();
    for path in names_in(folder, APPLYING_PREFIX) {
        if acknowledged.contains(&path) {
            continue;
        }
        if is_stale_claim(&path) {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if let Some(file) = read_json::<ChangeFile>(&path) {
            flying.push(file);
        }
    }
    flying
}

fn same_content(a: &ChangeFile, pending: &Pending) -> bool {
    a.photos == pending.photos && a.albums == pending.albums
}

fn write_changes(
    folder: &Path,
    catalog: &Path,
    pending: &Pending,
    flying: &[ChangeFile],
) -> Result<bool, String> {
    let target = folder.join(CHANGES_FILE);
    let existing = read_json::<ChangeFile>(&target);
    let idle = pending.photos.is_empty() && pending.albums.is_empty();
    if idle || flying.iter().any(|f| same_content(f, pending)) {
        if target.exists() {
            std::fs::remove_file(&target).map_err(text)?;
        }
        return Ok(false);
    }
    if existing.is_some_and(|file| same_content(&file, pending)) {
        return Ok(false);
    }
    std::fs::create_dir_all(folder).map_err(text)?;
    let file = ChangeFile {
        format: CHANGES_FORMAT.to_string(),
        version: FORMAT_VERSION,
        batch: format!(
            "{:013}-{}",
            now_ms(),
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ),
        created_at: now_ms(),
        catalog: catalog.to_string_lossy().into_owned(),
        photos: pending.photos.clone(),
        albums: pending.albums.clone(),
        keywords: pending.keywords.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&file).map_err(text)?;
    write_file_atomic(&target, &bytes).map_err(text)?;
    Ok(true)
}

fn due(key: &str, folder: &Path, now: i64) -> bool {
    !names_in(folder, ACK_PREFIX).is_empty()
        || names_in(folder, APPLYING_PREFIX)
            .iter()
            .any(|path| is_stale_claim(path))
        || RETRIES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|(retry, at)| retry == key && *at <= now)
}

fn note_retries(key: &str, base: &Base, now: i64) {
    let next = base
        .photos
        .values()
        .map(|photo| &photo.retry)
        .chain(base.albums.values().map(|album| &album.retry))
        .filter_map(|retry| retry.retry_at.filter(|at| *at > now))
        .min();
    let mut retries = RETRIES.lock().unwrap_or_else(PoisonError::into_inner);
    retries.retain(|(retry, _)| retry != key);
    if let Some(at) = next {
        retries.push((key.to_string(), at));
    }
}

pub fn sync_catalog(catalog: &Path, roots: &[PathBuf], full: bool) -> Result<SyncReport, String> {
    let index = index::get().ok_or_else(crate::catalog::keywords::unavailable)?;
    if !catalog.is_file() {
        return Ok(SyncReport::default());
    }
    let key = catalog_key(catalog);
    let folder = bridge_dir(catalog);
    let now = now_ms();
    if !full && !due(&key, &folder, now) {
        return Ok(SyncReport::default());
    }
    let Some((albums, albums_known)) = current_albums() else {
        return Ok(SyncReport::default());
    };
    index::barrier();
    let acks = acknowledgements(&folder);
    let mut acknowledged = 0;
    let mut finished: Vec<PathBuf> = Vec::new();
    if !acks.is_empty() {
        let updates = edit_base(&key, |base| {
            let mut updates = Vec::new();
            for entry in &acks {
                if let Some((_, changes)) = &entry.claimed {
                    let update = apply_ack(base, changes, &entry.ack, now);
                    acknowledged +=
                        update.photos.len() + update.albums.len() + update.removed_albums.len();
                    base.apply(&update);
                    updates.push(update);
                }
            }
            base.last_ack = Some(now_ms());
            updates
        })?;
        for update in &updates {
            crate::catalog::importers::apply::note_pushed(catalog, update);
        }
        for entry in &acks {
            finished.push(entry.ack_path.clone());
            if let Some((path, _)) = &entry.claimed {
                finished.push(path.clone());
            }
        }
    }
    let mut photos = index
        .read(|conn| current_photos(conn, roots))
        .map_err(text)?;
    let tree = crate::catalog::keywords::read_tree()?;
    let mut base = load_base(&key);
    let current: HashSet<&str> = albums.iter().map(|album| album.id.as_str()).collect();
    let deleted: HashSet<String> = base
        .albums
        .keys()
        .filter(|id| albums_known && !current.contains(id.as_str()))
        .cloned()
        .collect();
    note_retries(&key, &base, now);
    for values in photos
        .iter_mut()
        .map(|photo| &mut photo.values)
        .chain(base.photos.values_mut().map(|known| &mut known.values))
    {
        values.keywords = export_keywords::visible(&values.keywords, &tree);
    }
    let mut pending = changes_since(&photos, &albums, &base, &deleted, now);
    pending.keywords = keyword_info(&pending.photos, &tree);
    if !pending.seeds.is_empty() {
        let seeds = BaseUpdate {
            photos: pending.seeds.clone(),
            ..BaseUpdate::default()
        };
        edit_base(&key, |base| base.apply(&seeds))?;
    }
    for path in &finished {
        let _ = std::fs::remove_file(path);
    }
    let finished: HashSet<PathBuf> = finished.into_iter().collect();
    let flying = in_flight(&folder, &finished);
    if write_changes(&folder, catalog, &pending, &flying)? {
        edit_base(&key, |base| base.last_sent = Some(now_ms()))?;
    }
    Ok(SyncReport {
        waiting_photos: pending.photos.len(),
        waiting_albums: pending.albums.len(),
        acknowledged,
    })
}

fn linked_lightroom() -> Vec<LinkedLightroom> {
    linked::list()
        .into_iter()
        .filter(|entry| entry.app == SourceApp::Lightroom)
        .map(|entry| LinkedLightroom {
            catalog: PathBuf::from(entry.path),
            roots: entry.roots.into_iter().map(PathBuf::from).collect(),
            synced_at: entry.synced_at,
        })
        .collect()
}

fn installed_at() -> Option<PathBuf> {
    data_file(PLUGIN_FILE).and_then(|path| read_json(&path))
}

fn plugin_installed(app_handle: &AppHandle) -> bool {
    modules_dir(app_handle)
        .map(|dir| dir.join(PLUGIN_NAME))
        .into_iter()
        .chain(installed_at())
        .any(|dir| dir.join("Info.lua").is_file())
}

pub fn importing(roots: &[String]) {
    *IMPORTING.write().unwrap_or_else(PoisonError::into_inner) =
        roots.iter().map(PathBuf::from).collect();
}

pub fn imported() {
    IMPORTING
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    wake();
}

pub fn carries(path: &Path) -> bool {
    linked::is_linked_photo(path)
        || IMPORTING
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|root| rel_under(root, path).is_some())
}

pub fn sync_all(full: bool) -> usize {
    let linked = linked_lightroom();
    *LINKED.write().unwrap_or_else(PoisonError::into_inner) = linked.clone();
    let mut waiting = 0;
    for entry in linked {
        match sync_catalog(&entry.catalog, &entry.roots, full) {
            Ok(report) => waiting += report.waiting_photos + report.waiting_albums,
            Err(e) => log::warn!(
                "Could not prepare changes for {}: {}",
                entry.catalog.display(),
                e
            ),
        }
    }
    waiting
}

fn wake() {
    *DIRTY.lock().unwrap_or_else(PoisonError::into_inner) = true;
    WAKE.notify_one();
}

pub fn record_change(paths: &[PathBuf]) {
    if !STARTED.load(Ordering::Relaxed) {
        return;
    }
    let relevant = LINKED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|entry| {
            paths.iter().any(|path| {
                entry
                    .roots
                    .iter()
                    .any(|root| rel_under(root, path).is_some())
            })
        });
    if relevant {
        wake();
    }
}

pub fn unlinked(catalog: &Path) {
    let changes = bridge_dir(catalog).join(CHANGES_FILE);
    if changes.exists()
        && let Err(e) = std::fs::remove_file(&changes)
    {
        log::warn!("Could not remove {}: {}", changes.display(), e);
    }
    wake();
}

pub fn record_library_change() {
    if STARTED.load(Ordering::Relaxed)
        && !LINKED
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    {
        wake();
    }
}

pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("lightroom-bridge".to_string())
        .spawn(|| {
            let mut full = true;
            let mut synced = Instant::now();
            loop {
                if synced.elapsed() >= RESYNC {
                    full = true;
                }
                sync_all(full);
                if full {
                    synced = Instant::now();
                }
                full = {
                    let dirty = DIRTY.lock().unwrap_or_else(PoisonError::into_inner);
                    let (mut dirty, _) = WAKE
                        .wait_timeout_while(dirty, POLL, |dirty| !*dirty)
                        .unwrap_or_else(PoisonError::into_inner);
                    std::mem::take(&mut *dirty)
                };
                if full {
                    std::thread::sleep(SETTLE);
                }
            }
        });
    if let Err(e) = spawned {
        log::error!("Failed to start the Lightroom bridge: {}", e);
    }
}

fn modules_dir(app_handle: &AppHandle) -> Option<PathBuf> {
    if !cfg!(any(windows, target_os = "macos")) {
        return None;
    }
    app_handle
        .path()
        .config_dir()
        .ok()
        .map(|dir| dir.join("Adobe").join("Lightroom").join("Modules"))
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn status_of(entry: &LinkedLightroom, installed: bool) -> CatalogStatus {
    let folder = bridge_dir(&entry.catalog);
    let waiting = read_json::<ChangeFile>(&folder.join(CHANGES_FILE));
    let base = load_base(&catalog_key(&entry.catalog));
    let missing = base.photos.values().filter(|photo| photo.missing).count();
    let failed = base
        .photos
        .values()
        .map(|photo| &photo.retry)
        .chain(base.albums.values().map(|album| &album.retry))
        .filter(|retry| retry.failures > 0)
        .count();
    let waiting_photos = waiting.as_ref().map_or(0, |w| w.photos.len());
    let waiting_albums = waiting.as_ref().map_or(0, |w| w.albums.len());
    CatalogStatus {
        path: entry.catalog.to_string_lossy().into_owned(),
        name: entry
            .catalog
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        folder: folder.to_string_lossy().into_owned(),
        pending: waiting_photos + waiting_albums,
        waiting_photos,
        waiting_albums,
        applying: !names_in(&folder, APPLYING_PREFIX).is_empty(),
        missing,
        failed,
        last_sent: base.last_sent,
        last_ack: base.last_ack,
        synced_at: entry.synced_at,
        plugin_installed: installed,
    }
}

#[tauri::command]
pub fn lr_bridge_status(app_handle: AppHandle) -> BridgeStatus {
    let installed = plugin_installed(&app_handle);
    BridgeStatus {
        catalogs: linked_lightroom()
            .iter()
            .map(|entry| status_of(entry, installed))
            .collect(),
        plugin_installed: installed,
    }
}

#[tauri::command]
pub fn lr_bridge_install_plugin(
    app_handle: AppHandle,
    dest: Option<String>,
) -> Result<String, String> {
    let source = app_handle
        .path()
        .resolve(PLUGIN_RESOURCE, tauri::path::BaseDirectory::Resource)
        .map_err(text)?;
    if !source.join("Info.lua").is_file() {
        return Err("The Lightroom plug-in is missing from this installation".to_string());
    }
    let folder = match dest {
        Some(dest) => PathBuf::from(dest),
        None => modules_dir(&app_handle)
            .ok_or_else(|| "Lightroom Classic is not available on this system".to_string())?,
    };
    let target = if folder
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lrplugin"))
    {
        folder
    } else {
        folder.join(PLUGIN_NAME)
    };
    if target.join("Info.lua").is_file() {
        std::fs::remove_dir_all(&target).map_err(text)?;
    }
    copy_dir(&source, &target).map_err(text)?;
    let installed = target.to_string_lossy().into_owned();
    write_json(
        &data_file(PLUGIN_FILE).ok_or_else(crate::catalog::keywords::unavailable)?,
        &installed,
    )?;
    wake();
    Ok(installed)
}

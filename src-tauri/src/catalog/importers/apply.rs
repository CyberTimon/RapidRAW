use super::{
    CollectionKind, ImportDelta, ImportSource, ImportSummary, SourceApp, SourceCollection,
    SourceImage, SourceKeyword, SourceRoot, linked,
};
use crate::catalog::index::roots;
use crate::catalog::jobs::Job;
use crate::catalog::keywords::{self, KeywordFlags, Moves, StoredKeyword, path_key, text};
use crate::catalog::lrbridge::{self, LightroomState, PhotoValues};
use crate::library::albums::{self, AlbumItem, AlbumKind};
use crate::library::file_ops::write_file_atomic;
use crate::library::listing::virtual_path;
use crate::library::preset_converter::convert_xmp_to_preset;
use crate::library::sidecars::parse_virtual_path;
use crate::metadata::history::{Kind, Record};
use crate::metadata::sidecar::{
    self, Gps, ImageFlag, ImageMetadata, Location, get_primary_sidecar_path,
    update_sidecar_recorded,
};
use crate::render::adjustment_utils::{default_adjustments, is_default_adjustments};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

const BASES_DIR: &str = "imports";
const DEVELOP_TAG: &str = "develop-defaults";
static IMPORTING: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct ApplyOptions {
    pub start_from_edits: bool,
    pub keep_synced: bool,
}

#[derive(Serialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ApplyReport {
    pub folders_added: usize,
    pub folders_not_found: usize,
    pub photos: usize,
    pub matched: usize,
    pub not_found: usize,
    pub updated: usize,
    pub failed: usize,
    pub virtual_copies: usize,
    pub develop_applied: usize,
    pub keywords_created: usize,
    pub albums_created: usize,
    pub smart_albums_created: usize,
    pub albums_from_smart: usize,
    pub albums_removed: usize,
    pub updates: usize,
    pub cancelled: bool,
    pub warnings: Vec<String>,
    pub folders: Vec<String>,
    #[serde(skip)]
    pub roots: Vec<String>,
    #[serde(skip)]
    pub source_id: String,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    #[serde(flatten)]
    pub counts: ImportSummary,
    pub found: usize,
    pub not_found: usize,
    pub folders_not_found: usize,
    pub imported_before: bool,
    pub updates: usize,
    pub linked: bool,
    pub warnings: Vec<String>,
}

fn is_zero(value: &u8) -> bool {
    *value == 0
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
struct Values {
    #[serde(skip_serializing_if = "is_zero")]
    rating: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    flag: Option<ImageFlag>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    caption: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    creator: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    copyright: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<Location>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gps: Option<Gps>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    keywords: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    develop: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
struct PhotoBase {
    #[serde(flatten)]
    values: Values,
    #[serde(skip_serializing_if = "Option::is_none")]
    applied: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct Row<T> {
    entity: String,
    value: T,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct KeywordRow {
    path: Vec<String>,
    value: SourceKeyword,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Base {
    roots: HashMap<String, SourceRoot>,
    images: HashMap<String, Row<PhotoBase>>,
    keywords: HashMap<String, KeywordRow>,
    collections: HashMap<String, Row<SourceCollection>>,
}

impl Base {
    fn is_empty(&self) -> bool {
        self.roots.is_empty()
            && self.images.is_empty()
            && self.keywords.is_empty()
            && self.collections.is_empty()
    }

    fn previous(&self) -> ImportSource {
        ImportSource {
            roots: self.roots.values().cloned().collect(),
            keywords: self
                .keywords
                .values()
                .map(|row| row.value.clone())
                .collect(),
            collections: self
                .collections
                .values()
                .map(|row| row.value.clone())
                .collect(),
            ..ImportSource::default()
        }
    }
}

struct Ctx {
    source_id: String,
    keyword_paths: HashMap<String, Vec<String>>,
    start_from_edits: bool,
}

fn hash_hex(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

fn settle(value: f64) -> f64 {
    (value * 1e9).round() / 1e9
}

fn adjustments_hash(adjustments: &Value) -> String {
    crate::metadata::history::head(adjustments)
}

impl Ctx {
    fn new(source: &ImportSource, source_id: String, options: ApplyOptions) -> Ctx {
        Ctx {
            source_id,
            keyword_paths: source.keyword_paths(),
            start_from_edits: options.start_from_edits,
        }
    }

    fn copy_tag(&self, key: &str) -> String {
        hash_hex(&format!("{}:{}", self.source_id, key))[..6].to_string()
    }

    fn values(&self, image: &SourceImage) -> Values {
        let mut keywords: Vec<String> = image
            .keywords
            .iter()
            .filter(|key| self.keyword_paths.get(*key).is_some_and(|p| !p.is_empty()))
            .cloned()
            .collect();
        keywords.sort();
        keywords.dedup();
        Values {
            rating: image.rating.min(5),
            flag: match image.pick.signum() {
                1 => Some(ImageFlag::Pick),
                -1 => Some(ImageFlag::Reject),
                _ => None,
            },
            label: image.label.clone(),
            title: image.title.trim().to_string(),
            caption: image.caption.trim().to_string(),
            creator: image.creator.trim().to_string(),
            copyright: image.copyright.trim().to_string(),
            location: image.location.clone().filter(|l| !l.is_empty()),
            gps: image.gps.as_ref().map(|gps| Gps {
                lat: settle(gps.lat),
                lon: settle(gps.lon),
                alt: gps.alt.map(settle),
            }),
            keywords,
            develop: image
                .develop
                .as_deref()
                .map(|text| hash_hex(&format!("{DEVELOP_TAG}:{text}"))[..16].to_string()),
        }
    }
}

pub fn source_id(path: &Path, catalog_id: Option<&str>) -> String {
    if let Some(id) = catalog_id {
        return format!("src_{}", &hash_hex(&format!("lightroom:{id}"))[..16]);
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut text = absolute.to_string_lossy().replace('\\', "/");
    if cfg!(any(windows, target_os = "macos")) {
        text = text.to_lowercase();
    }
    format!("src_{}", &hash_hex(&text)[..16])
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn join_rel(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in rel.split(['/', '\\']).filter(|part| !part.is_empty()) {
        path.push(part);
    }
    path
}

fn adopt<T: PartialEq + Default + Clone>(current: &T, base: Option<&T>, ours: &mut T) -> usize {
    let take = *ours != *current
        && match base {
            None => *current != T::default(),
            Some(base) => base != current && ours == base,
        };
    if take {
        *ours = current.clone();
        1
    } else {
        0
    }
}

fn merge_values(
    current: &Values,
    base: Option<&Values>,
    metadata: &mut ImageMetadata,
    paths: &HashMap<String, Vec<String>>,
) -> usize {
    let meta = &mut metadata.meta;
    let mut count = adopt(&current.rating, base.map(|b| &b.rating), &mut meta.rating)
        + adopt(&current.flag, base.map(|b| &b.flag), &mut meta.flag)
        + adopt(&current.label, base.map(|b| &b.label), &mut meta.label)
        + adopt(&current.title, base.map(|b| &b.title), &mut meta.title)
        + adopt(
            &current.caption,
            base.map(|b| &b.caption),
            &mut meta.caption,
        )
        + adopt(
            &current.creator,
            base.map(|b| &b.creator),
            &mut meta.creator,
        )
        + adopt(
            &current.copyright,
            base.map(|b| &b.copyright),
            &mut meta.copyright,
        )
        + adopt(
            &current.location,
            base.map(|b| &b.location),
            &mut meta.location,
        )
        + adopt(&current.gps, base.map(|b| &b.gps), &mut meta.gps);
    let previous: &[String] = base.map_or(&[], |b| &b.keywords);
    for key in &current.keywords {
        if let Some(path) = paths.get(key)
            && !previous.contains(key)
            && !meta.keywords.contains(path)
        {
            meta.keywords.push(path.clone());
            count += 1;
        }
    }
    for key in previous {
        if !current.keywords.contains(key)
            && let Some(path) = paths.get(key)
            && let Some(at) = meta.keywords.iter().position(|k| k == path)
        {
            meta.keywords.remove(at);
            meta.from_ai.retain(|k| k != path);
            count += 1;
        }
    }
    count
}

fn wants_develop(
    current: &Values,
    base: Option<&PhotoBase>,
    metadata: &ImageMetadata,
    source: &Path,
) -> bool {
    if current.develop.is_none() {
        return false;
    }
    let changed = base.is_none_or(|b| b.applied.is_none() || b.values.develop != current.develop);
    changed
        && match base.and_then(|b| b.applied.as_deref()) {
            Some(applied) => applied == adjustments_hash(&metadata.adjustments),
            None => {
                metadata.adjustments.is_null()
                    || is_default_adjustments(&metadata.adjustments, source)
            }
        }
}

fn apply_develop(
    text: &str,
    image: &SourceImage,
    source: &Path,
    metadata: &mut ImageMetadata,
) -> bool {
    let Ok(preset) = convert_xmp_to_preset(text) else {
        return false;
    };
    let Value::Object(mut fields) = preset.adjustments else {
        return false;
    };
    fields.extend(super::lightroom::develop_white_balance(text));
    let settings = crate::catalog::index::current_settings();
    if let Some((size, exif)) = crate::decode::image_loader::still_frame(source, &settings)
        && let Some(geometry) =
            super::lightroom::develop_geometry(text, image.orientation.as_deref(), exif, size)
    {
        fields.extend(geometry);
    }
    let existing = std::mem::replace(&mut metadata.adjustments, default_adjustments(source));
    if let Some(adjustments) = metadata.adjustments.as_object_mut() {
        if let Value::Object(existing) = existing {
            adjustments.extend(existing);
        }
        adjustments.extend(fields);
    }
    true
}

struct Work<'a> {
    image: &'a SourceImage,
    values: Values,
    base: Option<&'a Row<PhotoBase>>,
}

struct Done {
    key: String,
    path: PathBuf,
    record: String,
    base: PhotoBase,
    updates: usize,
    developed: bool,
}

enum Outcome {
    Done(Box<Done>),
    NotFound,
    Failed,
    Skipped,
}

fn tally(outcome: Outcome, report: &mut ApplyReport, done: &mut Vec<Done>) {
    match outcome {
        Outcome::Done(item) => {
            report.matched += 1;
            report.updated += usize::from(item.updates > 0);
            report.develop_applied += usize::from(item.developed);
            report.updates += item.updates;
            done.push(*item);
        }
        Outcome::NotFound => report.not_found += 1,
        Outcome::Failed => report.failed += 1,
        Outcome::Skipped => report.cancelled = true,
    }
}

fn locate(
    image: &SourceImage,
    roots: &HashMap<String, PathBuf>,
    base: Option<&Row<PhotoBase>>,
) -> Option<PathBuf> {
    if let Some(root) = roots.get(&image.root_key) {
        let path = join_rel(root, &image.rel_path);
        if path.is_file() {
            return Some(path);
        }
    }
    let (source, _) = parse_virtual_path(&base?.entity);
    source.is_file().then_some(source)
}

fn sync_photo(
    work: &Work,
    ctx: &Ctx,
    paths: &HashMap<String, Vec<String>>,
    source: &Path,
    tag: Option<&str>,
) -> Result<Done, String> {
    let (sidecar_path, record) = match tag {
        Some(tag) => {
            let virtual_path = virtual_path(&source.to_string_lossy(), tag);
            (parse_virtual_path(&virtual_path).1, virtual_path)
        }
        None => (
            get_primary_sidecar_path(source),
            source.to_string_lossy().into_owned(),
        ),
    };
    let base = work.base.map(|row| &row.value);
    let develop = work
        .image
        .develop
        .as_deref()
        .filter(|_| ctx.start_from_edits);
    let existing = sidecar_path.exists();
    let mut probe = sidecar::load_sidecar(&sidecar_path);
    let planned = merge_values(&work.values, base.map(|b| &b.values), &mut probe, paths);
    let develops = develop.is_some() && wants_develop(&work.values, base, &probe, source);
    let carried = base.and_then(|b| b.applied.clone());
    let mut values = work.values.clone();
    if !ctx.start_from_edits
        && let Some(base) = base
    {
        values.develop = base.values.develop.clone();
    }

    if planned == 0 && !develops && (existing || tag.is_none()) {
        return Ok(Done {
            key: work.image.key.clone(),
            path: source.to_path_buf(),
            record,
            base: PhotoBase {
                values,
                applied: carried,
            },
            updates: 0,
            developed: false,
        });
    }

    let seed = (tag.is_some() && !existing && develop.is_none())
        .then(|| sidecar::load_primary_metadata(source).adjustments);
    let mut updates = 0;
    let mut developed = false;
    let import = Record::new(Kind::Import);
    let step = develop.and(Some(&import));
    let written = update_sidecar_recorded(&sidecar_path, source, step, |metadata| {
        if let Some(seed) = seed
            && metadata.adjustments.is_null()
        {
            metadata.adjustments = seed;
        }
        updates = merge_values(&work.values, base.map(|b| &b.values), metadata, paths);
        if let Some(text) = develop
            && wants_develop(&work.values, base, metadata, source)
        {
            developed = apply_develop(text, work.image, source, metadata);
        }
    })
    .map_err(|e| format!("{}: {}", sidecar_path.display(), e))?;
    if tag.is_some()
        && let Err(e) = sidecar::update_primary_metadata(source, true, |_| {})
    {
        log::warn!("Could not write the sidecar of {}: {}", source.display(), e);
    }
    Ok(Done {
        key: work.image.key.clone(),
        path: source.to_path_buf(),
        record,
        base: PhotoBase {
            values,
            applied: if developed {
                Some(adjustments_hash(&written.adjustments))
            } else {
                carried
            },
        },
        updates: updates + usize::from(developed),
        developed,
    })
}

fn outcome(result: Result<Done, String>) -> Outcome {
    match result {
        Ok(done) => Outcome::Done(Box::new(done)),
        Err(e) => {
            log::warn!("Import could not update a photo: {}", e);
            Outcome::Failed
        }
    }
}

fn base_path(source_id: &str) -> Option<PathBuf> {
    crate::catalog::data_dir().map(|dir| dir.join(BASES_DIR).join(format!("{source_id}.json")))
}

fn load_base(source_id: &str) -> Base {
    base_path(source_id)
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_base(source_id: &str, base: &Base) -> Result<(), String> {
    let path = base_path(source_id).ok_or_else(keywords::unavailable)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(text)?;
    }
    write_file_atomic(&path, &serde_json::to_vec(base).map_err(text)?).map_err(text)
}

pub(crate) fn note_pushed(catalog: &Path, update: &lrbridge::BaseUpdate) {
    let _importing = IMPORTING.lock().unwrap_or_else(PoisonError::into_inner);
    let source_id = linked::stored_source_id(catalog).unwrap_or_else(|| source_id(catalog, None));
    let mut base = load_base(&source_id);
    if base.is_empty() {
        return;
    }
    let keyword_keys: HashMap<String, String> = base
        .keywords
        .iter()
        .map(|(key, row)| (path_key(&row.path), key.clone()))
        .collect();
    let image_keys: HashMap<String, String> = base
        .images
        .iter()
        .map(|(key, row)| (row.entity.clone(), key.clone()))
        .collect();
    for (path, photo) in &update.photos {
        let key = photo
            .lr_id
            .clone()
            .filter(|key| base.images.contains_key(key))
            .or_else(|| image_keys.get(path).cloned());
        let Some(row) = key.and_then(|key| base.images.get_mut(&key)) else {
            continue;
        };
        let values = &mut row.value.values;
        values.rating = photo.values.rating;
        values.flag = match photo.values.pick.signum() {
            1 => Some(ImageFlag::Pick),
            -1 => Some(ImageFlag::Reject),
            _ => None,
        };
        values.label = photo.values.label.clone();
        let mut keywords: Vec<String> = photo
            .values
            .keywords
            .iter()
            .filter_map(|path| keyword_keys.get(&path_key(path)).cloned())
            .collect();
        keywords.sort();
        keywords.dedup();
        values.keywords = keywords;
    }
    for (album_id, album) in &update.albums {
        if let Some(row) = base
            .collections
            .values_mut()
            .find(|row| row.entity == *album_id)
        {
            row.value.members = album
                .members
                .iter()
                .filter_map(|path| image_keys.get(path).cloned())
                .collect();
            if let Some(name) = album.path.last() {
                row.value.name = name.clone();
            }
        }
    }
    if let Err(e) = save_base(&source_id, &base) {
        log::warn!("Could not note what Lightroom applied: {}", e);
    }
}

fn keyword_flags(keyword: &SourceKeyword) -> KeywordFlags {
    KeywordFlags {
        include_on_export: keyword.include_on_export,
        export_parents: keyword.export_parents,
        export_synonyms: keyword.export_synonyms,
        private: keyword.private,
        container: keyword.container,
        person: keyword.person,
    }
}

fn depth_order<T>(
    items: &[T],
    key: impl Fn(&T) -> &str,
    parent: impl Fn(&T) -> Option<&str>,
) -> Vec<usize> {
    let position: HashMap<&str, usize> = items
        .iter()
        .enumerate()
        .map(|(i, item)| (key(item), i))
        .collect();
    let mut depth: Vec<(usize, usize)> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let mut steps = 0;
            let mut current = parent(item);
            while let Some(p) = current {
                steps += 1;
                if steps > items.len() {
                    break;
                }
                current = position.get(p).and_then(|&at| parent(&items[at]));
            }
            (steps, i)
        })
        .collect();
    depth.sort();
    depth.into_iter().map(|(_, i)| i).collect()
}

fn apply_keywords(
    source: &ImportSource,
    base: &Base,
    report: &mut ApplyReport,
) -> Result<HashMap<String, KeywordRow>, String> {
    let paths = source.keyword_paths();
    let mut moves = Moves::default();
    let tree = keywords::read_tree()?;
    for keyword in &source.keywords {
        let (Some(row), Some(path)) = (base.keywords.get(&keyword.key), paths.get(&keyword.key))
        else {
            continue;
        };
        if path_key(&row.path) != path_key(path) && tree.at(&row.path).is_some() {
            moves.push(row.path.clone(), Some(path.clone()));
        }
    }
    keywords::move_now(&moves)?;
    report.updates += moves.len();

    let tree = keywords::read_tree()?;
    let mut entries = Vec::new();
    let mut rows = HashMap::new();
    for keyword in &source.keywords {
        let Some(path) = paths.get(&keyword.key).filter(|path| !path.is_empty()) else {
            continue;
        };
        let flags = keyword_flags(keyword);
        let node = tree.at(path);
        let entry = match (base.keywords.get(&keyword.key), node) {
            (_, None) => {
                report.keywords_created += 1;
                Some((keyword.synonyms.clone(), flags))
            }
            (None, Some(_)) => None,
            (Some(row), Some(node)) => {
                let old = &row.value;
                let synonyms = if node.synonyms == old.synonyms {
                    keyword.synonyms.clone()
                } else {
                    node.synonyms.clone()
                };
                let flags = if node.flags == keyword_flags(old) {
                    flags
                } else {
                    node.flags
                };
                (synonyms != node.synonyms || flags != node.flags).then_some((synonyms, flags))
            }
        };
        if let Some((synonyms, flags)) = entry {
            report.updates += 1;
            entries.push(StoredKeyword {
                path: path.clone(),
                synonyms,
                flags,
            });
        }
        rows.insert(
            keyword.key.clone(),
            KeywordRow {
                path: path.clone(),
                value: keyword.clone(),
            },
        );
    }
    keywords::set_entries(entries)?;
    Ok(rows)
}

struct AlbumPass<'a> {
    report: &'a mut ApplyReport,
    lightroom: Option<&'a Path>,
    bridged: Vec<LightroomState>,
}

fn album_kind(collection: &SourceCollection) -> (&'static str, Option<String>) {
    match (&collection.kind, &collection.rule) {
        (CollectionKind::Set, _) => ("group", None),
        (CollectionKind::Smart, Some(rule)) => ("smart", Some(rule.clone())),
        _ => ("album", None),
    }
}

fn kind_of(item: &AlbumItem) -> &'static str {
    match item {
        AlbumItem::Group { .. } => "group",
        AlbumItem::Album {
            kind: AlbumKind::Smart,
            ..
        } => "smart",
        AlbumItem::Album { .. } => "album",
    }
}

fn named_items(
    items: &[AlbumItem],
    parent: Option<&str>,
    out: &mut HashMap<(String, Option<String>, &'static str), String>,
) {
    for item in items {
        let (id, name) = match item {
            AlbumItem::Album { id, name, .. } | AlbumItem::Group { id, name, .. } => (id, name),
        };
        out.entry((
            name.to_lowercase(),
            parent.map(str::to_string),
            kind_of(item),
        ))
        .or_insert_with(|| id.clone());
        if let AlbumItem::Group { children, .. } = item {
            named_items(children, Some(id), out);
        }
    }
}

fn add_images(tree: &mut Vec<AlbumItem>, id: &str, paths: &[String]) -> usize {
    if id == albums::QUICK && albums::find_item(tree, id).is_none() {
        tree.push(albums::quick_album());
    }
    let Some(AlbumItem::Album { images, .. }) = albums::find_item(tree, id) else {
        return 0;
    };
    let before = images.len();
    for path in paths {
        if !images.contains(path) {
            images.push(path.clone());
        }
    }
    images.len() - before
}

fn live_group(tree: &mut [AlbumItem], id: Option<String>) -> Option<String> {
    id.filter(|id| matches!(albums::find_item(tree, id), Some(AlbumItem::Group { .. })))
}

fn sync_members(
    tree: &mut Vec<AlbumItem>,
    id: &str,
    old: &[String],
    new: &[String],
    images: &HashMap<String, String>,
) -> usize {
    let after: HashSet<&String> = new.iter().collect();
    let removed: HashSet<&String> = old
        .iter()
        .filter(|key| !after.contains(key))
        .filter_map(|key| images.get(key))
        .collect();
    let before: HashSet<&String> = old.iter().collect();
    let added: Vec<String> = new
        .iter()
        .filter(|key| !before.contains(key))
        .filter_map(|key| images.get(key))
        .cloned()
        .collect();
    let mut updates = 0;
    if !removed.is_empty()
        && let Some(AlbumItem::Album { images, .. }) = albums::find_item(tree, id)
    {
        let count = images.len();
        images.retain(|path| !removed.contains(path));
        updates += count - images.len();
    }
    updates + add_images(tree, id, &added)
}

fn remove_collection(tree: &mut Vec<AlbumItem>, id: &str) -> bool {
    let parent = albums::parent_of(tree, id).flatten();
    let parent = live_group(tree, parent);
    let Some(item) = albums::take_item(tree, id) else {
        return false;
    };
    if let AlbumItem::Group { children, .. } = item {
        for child in children {
            if albums::insert_item(tree, parent.as_deref(), child.clone()).is_err() {
                tree.push(child);
            }
        }
    }
    true
}

impl AlbumPass<'_> {
    fn collections(
        &mut self,
        tree: &mut Vec<AlbumItem>,
        source: &ImportSource,
        base: &Base,
        delta: &ImportDelta,
        images: &HashMap<String, String>,
    ) -> Result<HashMap<String, Row<SourceCollection>>, String> {
        let mut named = HashMap::new();
        named_items(tree, None, &mut named);
        let changed: HashMap<&str, &super::CollectionPatch> = delta
            .collections_changed
            .iter()
            .map(|patch| (patch.key.as_str(), patch))
            .collect();
        let by_key: HashMap<&str, &SourceCollection> = source
            .collections
            .iter()
            .map(|collection| (collection.key.as_str(), collection))
            .collect();
        let mut ids: HashMap<String, String> = HashMap::new();
        let mut rows = HashMap::new();
        let order = depth_order(
            &source.collections,
            |c| c.key.as_str(),
            |c| c.parent.as_deref(),
        );
        for collection in order.into_iter().map(|i| &source.collections[i]) {
            let mapped: Vec<String> = collection
                .members
                .iter()
                .filter(|key| images.contains_key(*key))
                .cloned()
                .collect();
            let member_paths: Vec<String> = mapped
                .iter()
                .filter_map(|key| images.get(key))
                .cloned()
                .collect();
            let recorded = SourceCollection {
                members: mapped,
                ..collection.clone()
            };
            if collection.kind == CollectionKind::Quick {
                self.report.updates += match base.collections.get(&collection.key) {
                    Some(row) => sync_members(
                        tree,
                        albums::QUICK,
                        &row.value.members,
                        &recorded.members,
                        images,
                    ),
                    None => add_images(tree, albums::QUICK, &member_paths),
                };
                rows.insert(
                    collection.key.clone(),
                    Row {
                        entity: albums::QUICK.to_string(),
                        value: recorded,
                    },
                );
                continue;
            }
            let (kind, rule) = album_kind(collection);
            let parent = live_group(
                tree,
                collection.parent.as_ref().and_then(|p| ids.get(p)).cloned(),
            );
            let previous = base.collections.get(&collection.key);
            if let Some(row) = previous
                && albums::find_item(tree, &row.entity).is_none()
            {
                rows.insert(collection.key.clone(), row.clone());
                continue;
            }
            let id = match previous {
                Some(row) => {
                    let old_parent = row
                        .value
                        .parent
                        .as_ref()
                        .and_then(|p| base.collections.get(p))
                        .map(|row| row.entity.clone());
                    self.update_existing(
                        tree,
                        row,
                        collection,
                        changed.get(collection.key.as_str()).copied(),
                        (parent.clone(), old_parent),
                        images,
                    )?;
                    row.entity.clone()
                }
                None => {
                    let key = (collection.name.to_lowercase(), parent.clone(), kind);
                    let bridged = match self.lightroom {
                        Some(catalog) if kind == "album" => {
                            lrbridge::album_for_collection(catalog, &collection.key)
                                .filter(|id| albums::find_item(tree, id).is_some())
                        }
                        _ => None,
                    };
                    let id = match bridged.or_else(|| named.get(&key).cloned()) {
                        Some(id) => id,
                        None => {
                            let id = uuid::Uuid::new_v4().to_string();
                            let item = if kind == "group" {
                                AlbumItem::Group {
                                    id: id.clone(),
                                    name: collection.name.clone(),
                                    icon: None,
                                    children: Vec::new(),
                                    count: 0,
                                }
                            } else {
                                AlbumItem::Album {
                                    id: id.clone(),
                                    name: collection.name.clone(),
                                    icon: None,
                                    images: Vec::new(),
                                    kind: if kind == "smart" {
                                        AlbumKind::Smart
                                    } else {
                                        AlbumKind::Manual
                                    },
                                    rule: rule.clone(),
                                    count: 0,
                                }
                            };
                            albums::insert_item(tree, parent.as_deref(), item)?;
                            self.report.updates += 1;
                            match (collection.kind, kind) {
                                (CollectionKind::Smart, "smart") => {
                                    self.report.smart_albums_created += 1
                                }
                                (CollectionKind::Smart, _) => self.report.albums_from_smart += 1,
                                _ => self.report.albums_created += 1,
                            }
                            named.insert(key, id.clone());
                            id
                        }
                    };
                    if kind == "album" {
                        self.report.updates += add_images(tree, &id, &member_paths);
                    }
                    id
                }
            };
            if self.lightroom.is_some() && kind == "album" {
                let mut path = vec![collection.name.clone()];
                let mut up = collection.parent.as_deref();
                while let Some(parent) = up.and_then(|key| by_key.get(key)) {
                    if path.len() > by_key.len() {
                        break;
                    }
                    path.push(parent.name.clone());
                    up = parent.parent.as_deref();
                }
                path.reverse();
                self.bridged.push(LightroomState::Album {
                    album_id: id.clone(),
                    lr_id: Some(collection.key.clone()),
                    path,
                    members: member_paths,
                });
            }
            rows.insert(
                collection.key.clone(),
                Row {
                    entity: id.clone(),
                    value: recorded,
                },
            );
            ids.insert(collection.key.clone(), id);
        }
        for key in &delta.collections_removed {
            if let Some(row) = base.collections.get(key)
                && row.entity != albums::QUICK
                && remove_collection(tree, &row.entity)
            {
                self.report.albums_removed += 1;
                self.report.updates += 1;
            }
        }
        Ok(rows)
    }

    fn update_existing(
        &mut self,
        tree: &mut Vec<AlbumItem>,
        row: &Row<SourceCollection>,
        collection: &SourceCollection,
        patch: Option<&super::CollectionPatch>,
        (parent, old_parent): (Option<String>, Option<String>),
        images: &HashMap<String, String>,
    ) -> Result<(), String> {
        let id = &row.entity;
        let old = &row.value;
        let (kind, rule) = album_kind(collection);
        if let Some(patch) = patch {
            let local_parent = albums::parent_of(tree, id).flatten();
            if let Some(item) = albums::find_item(tree, id) {
                match item {
                    AlbumItem::Album { name, .. } | AlbumItem::Group { name, .. }
                        if patch.name.is_some() && *name == old.name =>
                    {
                        *name = collection.name.clone();
                        self.report.updates += 1;
                    }
                    _ => {}
                }
                if let AlbumItem::Album {
                    kind: AlbumKind::Smart,
                    rule: local_rule,
                    ..
                } = item
                    && patch.rule.is_some()
                    && kind == "smart"
                    && *local_rule == old.rule
                {
                    *local_rule = rule;
                    self.report.updates += 1;
                }
            }
            if patch.parent.is_some()
                && local_parent == old_parent
                && parent != local_parent
                && let Some(moved) = albums::take_item(tree, id)
            {
                albums::insert_item(tree, parent.as_deref(), moved)?;
                self.report.updates += 1;
            }
        }
        if kind != "group" {
            self.report.updates +=
                sync_members(tree, id, &old.members, &collection.members, images);
        }
        Ok(())
    }
}

fn lightroom_photos(done: &[Done], paths: &HashMap<String, Vec<String>>) -> Vec<LightroomState> {
    done.iter()
        .filter(|item| item.record == item.path.to_string_lossy())
        .map(|item| {
            let values = &item.base.values;
            LightroomState::Photo {
                path: item.record.clone(),
                lr_id: Some(item.key.clone()),
                values: PhotoValues {
                    rating: values.rating,
                    pick: match values.flag {
                        Some(ImageFlag::Pick) => 1,
                        Some(ImageFlag::Reject) => -1,
                        None => 0,
                    },
                    label: values.label.clone(),
                    keywords: values
                        .keywords
                        .iter()
                        .filter_map(|key| paths.get(key).cloned())
                        .collect(),
                },
            }
        })
        .collect()
}

fn catalog_path(app: SourceApp, path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    match app {
        SourceApp::CaptureOne => super::captureone::locate(&path).unwrap_or(path),
        _ => path,
    }
}

fn root_paths(source: &ImportSource) -> HashMap<String, PathBuf> {
    source
        .roots
        .iter()
        .map(|root| (root.key.clone(), PathBuf::from(&root.path)))
        .collect()
}

fn found_count(source: &ImportSource, roots: &HashMap<String, PathBuf>, base: &Base) -> usize {
    let found: HashSet<&str> = source
        .images
        .par_iter()
        .filter(|image| image.master_key.is_none())
        .filter(|image| locate(image, roots, base.images.get(&image.key)).is_some())
        .map(|image| image.key.as_str())
        .collect();
    found.len()
        + source
            .images
            .iter()
            .filter(|image| {
                image
                    .master_key
                    .as_deref()
                    .is_some_and(|master| found.contains(master))
            })
            .count()
}

fn structure_delta(source: &ImportSource, base: &Base) -> ImportDelta {
    ImportSource {
        images: Vec::new(),
        warnings: Vec::new(),
        ..source.clone()
    }
    .changes_since(&base.previous())
}

pub fn preview(app: SourceApp, path: &Path) -> Result<Preview, String> {
    let source = app.read(path)?;
    let source_id = source_id(path, source.catalog_id.as_deref());
    let base = load_base(&source_id);
    let ctx = Ctx::new(&source, source_id, ApplyOptions::default());
    let roots = root_paths(&source);
    let found = found_count(&source, &roots, &base);
    let updates = if base.is_empty() {
        0
    } else {
        structure_delta(&source, &base).update_count()
            + source
                .images
                .iter()
                .filter(|image| {
                    base.images
                        .get(&image.key)
                        .is_none_or(|row| row.value.values != ctx.values(image))
                })
                .count()
    };
    Ok(Preview {
        counts: source.summary(),
        found,
        not_found: source.images.len() - found,
        folders_not_found: source
            .roots
            .iter()
            .filter(|root| !Path::new(&root.path).is_dir())
            .count(),
        imported_before: !base.is_empty(),
        updates,
        linked: linked::is_linked(path),
        warnings: source.warnings,
    })
}

fn in_library(folder: &Path) -> bool {
    roots::library_roots()
        .iter()
        .any(|root| roots::rel_under(&root.mount, folder).is_some())
}

pub fn run(
    app: SourceApp,
    path: &Path,
    options: ApplyOptions,
    job: Option<&Job>,
) -> Result<ApplyReport, String> {
    let source = app.read(path)?;
    let source_id = source_id(path, source.catalog_id.as_deref());
    let base = load_base(&source_id);
    let ctx = Ctx::new(&source, source_id.clone(), options);
    let mut report = ApplyReport {
        source_id: source_id.clone(),
        photos: source.images.len(),
        warnings: source.warnings.clone(),
        ..ApplyReport::default()
    };
    let delta = structure_delta(&source, &base);
    let mut next = Base::default();

    let roots = root_paths(&source);
    for root in &source.roots {
        let folder = Path::new(&root.path);
        if !folder.is_dir() {
            report.folders_not_found += 1;
            if let Some(known) = base.roots.get(&root.key) {
                next.roots.insert(root.key.clone(), known.clone());
            }
            continue;
        }
        report.roots.push(root.path.clone());
        let known = base
            .roots
            .get(&root.key)
            .is_some_and(|known| known.path == root.path);
        if !known && !in_library(folder) {
            report.folders.push(root.path.clone());
            report.folders_added += 1;
        }
        next.roots.insert(root.key.clone(), root.clone());
    }
    if app == SourceApp::Lightroom {
        lrbridge::importing(&report.roots);
    }

    next.keywords = apply_keywords(&source, &base, &mut report)?;
    let paths: HashMap<String, Vec<String>> = base
        .keywords
        .iter()
        .chain(&next.keywords)
        .map(|(key, row)| (key.clone(), row.path.clone()))
        .collect();

    let works: Vec<Work> = source
        .images
        .iter()
        .map(|image| Work {
            image,
            values: ctx.values(image),
            base: base.images.get(&image.key),
        })
        .collect();
    let total = works.len();
    let processed = AtomicUsize::new(0);
    let step = || {
        let current = processed.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(job) = job {
            job.progress(current, total);
        }
    };
    let cancelled = || job.is_some_and(Job::cancelled);

    let masters: Vec<Outcome> = works
        .par_iter()
        .filter(|work| work.image.master_key.is_none())
        .map(|work| {
            let result = if cancelled() {
                Outcome::Skipped
            } else {
                match locate(work.image, &roots, work.base) {
                    Some(source) => outcome(sync_photo(work, &ctx, &paths, &source, None)),
                    None => Outcome::NotFound,
                }
            };
            step();
            result
        })
        .collect();
    let mut done: Vec<Done> = Vec::new();
    for result in masters {
        tally(result, &mut report, &mut done);
    }
    let master_paths: HashMap<String, PathBuf> = done
        .iter()
        .map(|item| (item.key.clone(), item.path.clone()))
        .collect();
    let copies: Vec<Outcome> = works
        .par_iter()
        .filter(|work| work.image.master_key.is_some())
        .map(|work| {
            let result = if cancelled() {
                Outcome::Skipped
            } else {
                match work
                    .image
                    .master_key
                    .as_ref()
                    .and_then(|master| master_paths.get(master))
                {
                    Some(source) => {
                        let tag = ctx.copy_tag(&work.image.key);
                        outcome(sync_photo(work, &ctx, &paths, source, Some(&tag)))
                    }
                    None => Outcome::NotFound,
                }
            };
            step();
            result
        })
        .collect();
    let before = done.len();
    for result in copies {
        tally(result, &mut report, &mut done);
    }
    report.virtual_copies = done.len() - before;

    let images: HashMap<String, String> = done
        .iter()
        .map(|item| (item.key.clone(), item.record.clone()))
        .collect();
    let current: HashSet<&str> = source.images.iter().map(|i| i.key.as_str()).collect();
    for (key, row) in &base.images {
        if current.contains(key.as_str()) && !images.contains_key(key) {
            next.images.insert(key.clone(), row.clone());
        }
    }
    for item in &done {
        next.images.insert(
            item.key.clone(),
            Row {
                entity: item.record.clone(),
                value: item.base.clone(),
            },
        );
    }

    if report.cancelled {
        next.collections = base.collections;
    } else {
        let lightroom = (app == SourceApp::Lightroom).then_some(path);
        let app_handle = crate::catalog::app().ok_or_else(keywords::unavailable)?;
        let mut pass = AlbumPass {
            report: &mut report,
            lightroom,
            bridged: Vec::new(),
        };
        next.collections = albums::edit_albums(app_handle, |tree| {
            pass.collections(tree, &source, &base, &delta, &images)
        })?;
        if let Some(catalog) = lightroom {
            let mut states = lightroom_photos(&done, &paths);
            states.append(&mut pass.bridged);
            lrbridge::record_lightroom_state(catalog, &states)?;
        }
    }
    report.updates += report.folders_added;
    save_base(&source_id, &next)?;
    Ok(report)
}

pub fn import(
    app: SourceApp,
    path: &Path,
    options: ApplyOptions,
    job: Option<&Job>,
) -> Result<ApplyReport, String> {
    let _importing = IMPORTING.lock().unwrap_or_else(PoisonError::into_inner);
    let stamp = linked::stamp(path);
    let report = match run(app, path, options, job) {
        Ok(report) => report,
        Err(e) => {
            lrbridge::imported();
            linked::attempted(path, stamp, false);
            return Err(e);
        }
    };
    if report.cancelled {
        linked::attempted(path, stamp, true);
    } else if app == SourceApp::Lightroom && !options.keep_synced {
        linked::unlink(path);
    } else if app == SourceApp::Lightroom {
        linked::link(linked::LinkedCatalog {
            app,
            source_id: report.source_id.clone(),
            path: path.to_string_lossy().into_owned(),
            roots: report.roots.clone(),
            start_from_edits: options.start_from_edits,
            size: stamp.map_or(0, |(size, _)| size),
            modified: stamp.map_or(0, |(_, modified)| modified),
            synced_at: Some(crate::catalog::index::rows::now_ms()),
            attempt: None,
        });
    }
    lrbridge::imported();
    for what in ["albums", "keywords", "counts"] {
        crate::catalog::changed(what);
    }
    Ok(report)
}

#[tauri::command]
pub async fn import_catalog_preview(app: SourceApp, path: String) -> Result<Preview, String> {
    tauri::async_runtime::spawn_blocking(move || preview(app, &catalog_path(app, &path)))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn import_catalog_apply(
    app: SourceApp,
    path: String,
    options: ApplyOptions,
) -> Result<String, String> {
    let catalog = catalog_path(app, &path);
    if !catalog.is_file() {
        return Err(format!("{} was not found", path));
    }
    let job = Job::start("import", display_name(&catalog));
    let id = job.id().to_string();
    std::thread::Builder::new()
        .name("library-import".to_string())
        .spawn(move || match import(app, &catalog, options, Some(&job)) {
            Ok(report) => job.finish(serde_json::to_string(&report).ok().as_deref()),
            Err(e) => job.fail(&e),
        })
        .map_err(|e| e.to_string())?;
    Ok(id)
}

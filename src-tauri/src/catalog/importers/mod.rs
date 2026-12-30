pub mod apply;
pub mod captureone;
pub mod darktable;
pub mod digikam;
pub mod lightroom;
pub mod linked;
mod lua;
mod smart;

use crate::metadata::xmp::label_colour;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use crate::metadata::sidecar::{Gps, Location};

const COPY_PREFIX: &str = "rapidraw-import-";
const STALE_COPY_AGE: Duration = Duration::from_secs(60 * 60);

pub fn start() {
    std::thread::spawn(remove_stale_copies);
    linked::start();
}

fn remove_stale_copies() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry.file_name().to_string_lossy().starts_with(COPY_PREFIX)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= STALE_COPY_AGE));
        if stale && let Err(e) = std::fs::remove_dir_all(entry.path()) {
            log::warn!("Could not remove {}: {}", entry.path().display(), e);
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SourceApp {
    #[default]
    Lightroom,
    Darktable,
    Digikam,
    CaptureOne,
}

impl SourceApp {
    pub fn read(self, path: &Path) -> Result<ImportSource, String> {
        let mut source = match self {
            SourceApp::Lightroom => lightroom::read(path),
            SourceApp::Darktable => darktable::read(path),
            SourceApp::Digikam => digikam::read(path),
            SourceApp::CaptureOne => captureone::read(path),
        }?;
        source.settle_labels();
        Ok(source)
    }

    pub fn is_locked(self, path: &Path) -> bool {
        match self {
            SourceApp::Lightroom => lightroom::is_locked(path),
            SourceApp::Darktable => darktable::is_locked(path),
            SourceApp::Digikam | SourceApp::CaptureOne => false,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub struct ImportSource {
    pub app: SourceApp,
    pub catalog_id: Option<String>,
    pub roots: Vec<SourceRoot>,
    pub images: Vec<SourceImage>,
    pub keywords: Vec<SourceKeyword>,
    pub collections: Vec<SourceCollection>,
    pub warnings: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub struct SourceRoot {
    pub key: String,
    pub path: String,
    pub name: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub struct SourceImage {
    pub key: String,
    pub root_key: String,
    pub rel_path: String,
    pub master_key: Option<String>,
    pub copy_name: Option<String>,
    pub capture_time: Option<String>,
    pub rating: u8,
    pub pick: i8,
    pub label: Option<String>,
    pub title: String,
    pub caption: String,
    pub creator: String,
    pub copyright: String,
    pub location: Option<Location>,
    pub gps: Option<Gps>,
    pub keywords: Vec<String>,
    pub develop: Option<String>,
    pub orientation: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SourceKeyword {
    pub key: String,
    pub parent: Option<String>,
    pub name: String,
    pub synonyms: Vec<String>,
    pub include_on_export: bool,
    pub export_parents: bool,
    pub export_synonyms: bool,
    pub private: bool,
    pub container: bool,
    pub person: bool,
}

impl Default for SourceKeyword {
    fn default() -> Self {
        SourceKeyword {
            key: String::new(),
            parent: None,
            name: String::new(),
            synonyms: Vec::new(),
            include_on_export: true,
            export_parents: true,
            export_synonyms: true,
            private: false,
            container: false,
            person: false,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum CollectionKind {
    Set,
    #[default]
    Manual,
    Smart,
    Quick,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub struct SourceCollection {
    pub key: String,
    pub parent: Option<String>,
    pub name: String,
    pub kind: CollectionKind,
    pub rule: Option<String>,
    pub members: Vec<String>,
}

#[derive(Serialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImportSummary {
    pub roots: usize,
    pub images: usize,
    pub virtual_copies: usize,
    pub rated: usize,
    pub picks: usize,
    pub rejects: usize,
    pub labeled: usize,
    pub with_text: usize,
    pub with_keywords: usize,
    pub with_gps: usize,
    pub with_develop: usize,
    pub keywords: usize,
    pub albums: usize,
    pub groups: usize,
    pub smart_albums: usize,
    pub smart_as_albums: usize,
    #[serde(skip)]
    pub warnings: usize,
}

#[derive(Serialize, Debug, Clone, Default, PartialEq)]
pub struct KeywordPatch {
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synonyms: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_on_export: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_parents: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_synonyms: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person: Option<bool>,
}

#[derive(Serialize, Debug, Clone, Default, PartialEq)]
pub struct CollectionPatch {
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<CollectionKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<Option<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub members_added: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub members_removed: Vec<String>,
}

#[derive(Serialize, Debug, Clone, Default, PartialEq)]
pub struct ImportDelta {
    pub roots_added: Vec<SourceRoot>,
    pub roots_changed: Vec<SourceRoot>,
    pub roots_removed: Vec<String>,
    pub keywords_added: Vec<SourceKeyword>,
    pub keywords_changed: Vec<KeywordPatch>,
    pub keywords_removed: Vec<String>,
    pub collections_added: Vec<SourceCollection>,
    pub collections_changed: Vec<CollectionPatch>,
    pub collections_removed: Vec<String>,
}

fn changed<T: PartialEq + Clone>(old: &T, new: &T) -> Option<T> {
    (old != new).then(|| new.clone())
}

fn list_diff(old: &[String], new: &[String]) -> (Vec<String>, Vec<String>) {
    let old_set: HashSet<&String> = old.iter().collect();
    let new_set: HashSet<&String> = new.iter().collect();
    let added = new
        .iter()
        .filter(|k| !old_set.contains(k))
        .cloned()
        .collect();
    let removed = old
        .iter()
        .filter(|k| !new_set.contains(k))
        .cloned()
        .collect();
    (added, removed)
}

fn count_some<T>(value: &Option<T>) -> usize {
    usize::from(value.is_some())
}

impl KeywordPatch {
    fn between(old: &SourceKeyword, new: &SourceKeyword) -> KeywordPatch {
        KeywordPatch {
            key: new.key.clone(),
            parent: changed(&old.parent, &new.parent),
            name: changed(&old.name, &new.name),
            synonyms: changed(&old.synonyms, &new.synonyms),
            include_on_export: changed(&old.include_on_export, &new.include_on_export),
            export_parents: changed(&old.export_parents, &new.export_parents),
            export_synonyms: changed(&old.export_synonyms, &new.export_synonyms),
            private: changed(&old.private, &new.private),
            container: changed(&old.container, &new.container),
            person: changed(&old.person, &new.person),
        }
    }

    pub fn count(&self) -> usize {
        count_some(&self.parent)
            + count_some(&self.name)
            + count_some(&self.synonyms)
            + count_some(&self.include_on_export)
            + count_some(&self.export_parents)
            + count_some(&self.export_synonyms)
            + count_some(&self.private)
            + count_some(&self.container)
            + count_some(&self.person)
    }
}

impl CollectionPatch {
    fn between(old: &SourceCollection, new: &SourceCollection) -> CollectionPatch {
        let (members_added, members_removed) =
            if new.kind == CollectionKind::Smart && new.rule.is_some() && old.rule.is_some() {
                (Vec::new(), Vec::new())
            } else {
                list_diff(&old.members, &new.members)
            };
        CollectionPatch {
            key: new.key.clone(),
            parent: changed(&old.parent, &new.parent),
            name: changed(&old.name, &new.name),
            kind: changed(&old.kind, &new.kind),
            rule: changed(&old.rule, &new.rule),
            members_added,
            members_removed,
        }
    }

    pub fn count(&self) -> usize {
        count_some(&self.parent)
            + count_some(&self.name)
            + count_some(&self.kind)
            + count_some(&self.rule)
            + self.members_added.len()
            + self.members_removed.len()
    }
}

impl ImportDelta {
    pub fn update_count(&self) -> usize {
        self.roots_added.len()
            + self.roots_changed.len()
            + self.roots_removed.len()
            + self.keywords_added.len()
            + self
                .keywords_changed
                .iter()
                .map(KeywordPatch::count)
                .sum::<usize>()
            + self.keywords_removed.len()
            + self.collections_added.len()
            + self
                .collections_changed
                .iter()
                .map(CollectionPatch::count)
                .sum::<usize>()
            + self.collections_removed.len()
    }
}

fn diff_by_key<'a, T, P>(
    old: &'a [T],
    new: &'a [T],
    key: impl Fn(&T) -> &str,
    patch: impl Fn(&T, &T) -> Option<P>,
) -> (Vec<T>, Vec<P>, Vec<String>)
where
    T: Clone,
{
    let old_by_key: HashMap<&str, &T> = old.iter().map(|item| (key(item), item)).collect();
    let new_keys: HashSet<&str> = new.iter().map(&key).collect();
    let mut added = Vec::new();
    let mut patches = Vec::new();
    for item in new {
        match old_by_key.get(key(item)) {
            None => added.push(item.clone()),
            Some(previous) => {
                if let Some(p) = patch(previous, item) {
                    patches.push(p);
                }
            }
        }
    }
    let removed = old
        .iter()
        .map(&key)
        .filter(|k| !new_keys.contains(k))
        .map(str::to_string)
        .collect();
    (added, patches, removed)
}

impl ImportSource {
    pub(crate) fn settle_labels(&mut self) {
        let mut unknown: Vec<String> = Vec::new();
        let mut count = 0;
        for image in &mut self.images {
            let Some(text) = image.label.take() else {
                continue;
            };
            image.label = label_colour(&text);
            if image.label.is_none() {
                count += 1;
                if !unknown.contains(&text) {
                    unknown.push(text);
                }
            }
        }
        if count > 0 {
            self.warnings.push(format!(
                "{} photos have colour labels RapidRAW has no colour for ({}); they were imported without a label",
                count,
                unknown.join(", ")
            ));
        }
    }

    pub(crate) fn prune_implied_keywords(&mut self) {
        let parent_of: HashMap<&str, &str> = self
            .keywords
            .iter()
            .filter_map(|k| Some((k.key.as_str(), k.parent.as_deref()?)))
            .collect();
        for image in &mut self.images {
            let mut seen = HashSet::new();
            image.keywords.retain(|k| seen.insert(k.clone()));
            if image.keywords.len() < 2 {
                continue;
            }
            let mut implied: HashSet<&str> = HashSet::new();
            for key in &image.keywords {
                let mut current = parent_of.get(key.as_str()).copied();
                let mut guard = 0;
                while let Some(parent) = current {
                    if !implied.insert(parent) {
                        break;
                    }
                    guard += 1;
                    if guard > 256 {
                        break;
                    }
                    current = parent_of.get(parent).copied();
                }
            }
            let implied: HashSet<String> = implied.into_iter().map(str::to_string).collect();
            image.keywords.retain(|k| !implied.contains(k));
        }
    }

    pub fn summary(&self) -> ImportSummary {
        let mut summary = ImportSummary {
            roots: self.roots.len(),
            images: self.images.len(),
            keywords: self.keywords.len(),
            warnings: self.warnings.len(),
            ..ImportSummary::default()
        };
        for image in &self.images {
            summary.virtual_copies += usize::from(image.master_key.is_some());
            summary.rated += usize::from(image.rating > 0);
            summary.picks += usize::from(image.pick > 0);
            summary.rejects += usize::from(image.pick < 0);
            summary.labeled += usize::from(image.label.is_some());
            summary.with_text += usize::from(!image.title.is_empty() || !image.caption.is_empty());
            summary.with_keywords += usize::from(!image.keywords.is_empty());
            summary.with_gps += usize::from(image.gps.is_some());
            summary.with_develop += usize::from(image.develop.is_some());
        }
        for collection in &self.collections {
            match collection.kind {
                CollectionKind::Set => summary.groups += 1,
                CollectionKind::Manual | CollectionKind::Quick => summary.albums += 1,
                CollectionKind::Smart if collection.rule.is_some() => summary.smart_albums += 1,
                CollectionKind::Smart => summary.smart_as_albums += 1,
            }
        }
        summary
    }

    pub fn changes_since(&self, previous: &ImportSource) -> ImportDelta {
        let (roots_added, roots_changed, roots_removed) = diff_by_key(
            &previous.roots,
            &self.roots,
            |r| r.key.as_str(),
            |old, new| (old != new).then(|| new.clone()),
        );
        let (keywords_added, keywords_changed, keywords_removed) = diff_by_key(
            &previous.keywords,
            &self.keywords,
            |k| k.key.as_str(),
            |old, new| {
                let patch = KeywordPatch::between(old, new);
                (patch.count() > 0).then_some(patch)
            },
        );
        let (collections_added, collections_changed, collections_removed) = diff_by_key(
            &previous.collections,
            &self.collections,
            |c| c.key.as_str(),
            |old, new| {
                let patch = CollectionPatch::between(old, new);
                (patch.count() > 0).then_some(patch)
            },
        );
        ImportDelta {
            roots_added,
            roots_changed,
            roots_removed,
            keywords_added,
            keywords_changed,
            keywords_removed,
            collections_added,
            collections_changed,
            collections_removed,
        }
    }

    pub fn keyword_paths(&self) -> HashMap<String, Vec<String>> {
        let by_key: HashMap<&str, &SourceKeyword> =
            self.keywords.iter().map(|k| (k.key.as_str(), k)).collect();
        self.keywords
            .iter()
            .map(|keyword| {
                let mut path = Vec::new();
                let mut current = Some(keyword);
                while let Some(node) = current {
                    path.push(node.name.clone());
                    if path.len() > 256 {
                        break;
                    }
                    current = node
                        .parent
                        .as_deref()
                        .and_then(|parent| by_key.get(parent).copied());
                }
                path.reverse();
                (keyword.key.clone(), path)
            })
            .collect()
    }
}

pub(crate) struct DbCopy {
    pub conns: Vec<Connection>,
    _dir: tempfile::TempDir,
}

pub(crate) fn open_copies(sources: &[&Path]) -> Result<DbCopy, String> {
    let dir = tempfile::Builder::new()
        .prefix(COPY_PREFIX)
        .tempdir()
        .map_err(|e| format!("Could not create a temporary folder: {}", e))?;
    let mut conns = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let name = format!(
            "source{}.{}",
            index,
            source.extension().and_then(|e| e.to_str()).unwrap_or("db")
        );
        let target = dir.path().join(&name);
        std::fs::copy(source, &target)
            .map_err(|e| format!("Could not copy {}: {}", source.display(), e))?;
        let wal = sibling_with_suffix(source, "-wal");
        if wal.is_file() {
            std::fs::copy(&wal, dir.path().join(format!("{}-wal", name)))
                .map_err(|e| format!("Could not copy {}: {}", wal.display(), e))?;
        }
        let conn = Connection::open_with_flags(
            &target,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| format!("Could not open {}: {}", source.display(), e))?;
        conns.push(conn);
    }
    Ok(DbCopy { conns, _dir: dir })
}

pub(crate) fn query_rows(
    conn: &Connection,
    sql: &str,
    mut each: impl FnMut(&rusqlite::Row) -> rusqlite::Result<()>,
) -> Result<(), String> {
    let mut stmt = conn.prepare(sql).map_err(|e| format!("{}: {}", sql, e))?;
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        each(row).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

pub(crate) fn table_columns(conn: &Connection, table: &str) -> HashSet<String> {
    let mut columns = HashSet::new();
    if let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info(\"{}\")", table))
        && let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1))
    {
        columns.extend(rows.flatten().map(|c| c.to_ascii_lowercase()));
    }
    columns
}

pub(crate) fn column_or_null(columns: &HashSet<String>, column: &str) -> String {
    if columns.contains(&column.to_ascii_lowercase()) {
        format!("\"{}\"", column)
    } else {
        "NULL".to_string()
    }
}

pub(crate) fn value_text(value: ValueRef) -> Option<String> {
    let text = match value {
        ValueRef::Null => return None,
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(f) => lua::format_number(f),
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        ValueRef::Blob(b) => String::from_utf8_lossy(b).into_owned(),
    };
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(crate) fn value_f64(value: ValueRef) -> Option<f64> {
    match value {
        ValueRef::Integer(i) => Some(i as f64),
        ValueRef::Real(f) => Some(f),
        ValueRef::Text(t) => std::str::from_utf8(t).ok()?.trim().parse().ok(),
        _ => None,
    }
}

pub(crate) fn value_i64(value: ValueRef) -> Option<i64> {
    value_f64(value).map(|v| v.round() as i64)
}

#[derive(Default)]
pub(crate) struct KeywordPaths(HashMap<String, String>);

impl KeywordPaths {
    pub(crate) fn insert(
        &mut self,
        keywords: &mut Vec<SourceKeyword>,
        path: &str,
        known: impl Fn(&str) -> Option<SourceKeyword>,
    ) -> Option<String> {
        let segments: Vec<&str> = path
            .split('|')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let mut parent: Option<String> = None;
        for depth in 1..=segments.len() {
            let prefix = segments[..depth].join("|");
            let key = match self.0.get(&prefix) {
                Some(key) => key.clone(),
                None => {
                    let node = known(&prefix).unwrap_or_else(|| SourceKeyword {
                        key: format!("p:{}", prefix),
                        ..SourceKeyword::default()
                    });
                    let key = node.key.clone();
                    keywords.push(SourceKeyword {
                        parent: parent.clone(),
                        name: segments[depth - 1].to_string(),
                        ..node
                    });
                    self.0.insert(prefix, key.clone());
                    key
                }
            };
            parent = Some(key);
        }
        parent
    }
}

pub(crate) fn native_path(path: &str) -> String {
    let mut out = path.trim().to_string();
    let windows_like = out.len() >= 2 && out.as_bytes()[1] == b':'
        || out.starts_with("//")
        || out.starts_with("\\\\");
    if windows_like {
        out = out.replace('/', "\\");
    }
    while out.len() > 1 && (out.ends_with('/') || out.ends_with('\\')) {
        if out.len() == 3 && out.as_bytes()[1] == b':' {
            break;
        }
        out.pop();
    }
    if out.len() == 2 && out.as_bytes()[1] == b':' {
        out.push('\\');
    }
    out
}

pub(crate) fn last_component(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_string()
}

pub(crate) fn normalize_capture_time(text: &str) -> Option<String> {
    let text = text.trim();
    if text.len() < 10 {
        return None;
    }
    let bytes = text.as_bytes();
    let date_ok = bytes[..4].iter().all(u8::is_ascii_digit)
        && matches!(bytes[4], b'-' | b':')
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && matches!(bytes[7], b'-' | b':')
        && bytes[8..10].iter().all(u8::is_ascii_digit);
    if !date_ok {
        return None;
    }
    let date = format!("{}-{}-{}", &text[..4], &text[5..7], &text[8..10]);
    if date.starts_with("0000") {
        return None;
    }
    let time = text
        .get(11..19)
        .filter(|t| {
            let b = t.as_bytes();
            b[2] == b':' && b[5] == b':' && t.bytes().filter(u8::is_ascii_digit).count() == 6
        })
        .unwrap_or("00:00:00");
    Some(format!("{}T{}", date, time))
}

use crate::adjustments::develop_defaults;
use crate::adjustments::lens_correction::{LENS_NO_ZOOM_OUT_KEY, keep_lens_scale};
use crate::catalog::index::rows::Stamp;
use crate::metadata::sidecar::{ImageMetadata, SIDECAR_VERSION};
use crate::render::adjustment_utils::{factory_adjustments, is_unedited, mark_baseline_exposure};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::ser::{CompactFormatter, Formatter, PrettyFormatter};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

pub const MAX_STEPS: usize = 200;
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
pub const ORIGIN: &str = "origin";
const BLOB_MIN_LEN: usize = 4096;
const BLOB_KEY: &str = "$blob";
const COALESCE_MS: i64 = 2000;
const WHOLE_KEY: &str = "adjustments";
const MASKS_KEY: &str = "masks";
const MASK_ORDER_KEY: &str = "a.masks";
const BASELINE_EXPOSURE_KEY: &str = "baselineExposure";
const COMPACT_SECTIONS: [&str; 2] = ["snapshots", "blobs"];
pub(crate) const LOG_DIR: &str = "history";

pub type Changes = BTreeMap<String, (Value, Value)>;
pub type Blobs = BTreeMap<String, Value>;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Edit,
    Paste,
    Preset,
    Reset,
    Auto,
    Snapshot,
    Import,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Edit => "edit",
            Kind::Paste => "paste",
            Kind::Preset => "preset",
            Kind::Reset => "reset",
            Kind::Auto => "auto",
            Kind::Snapshot => "snapshot",
            Kind::Import => "import",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub kind: Kind,
    pub label: Option<String>,
}

impl Record {
    pub fn new(kind: Kind) -> Record {
        Record { kind, label: None }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub struct Step {
    pub id: String,
    pub version: u32,
    pub at: i64,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub changes: Changes,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub struct Snapshot {
    pub id: String,
    pub version: u32,
    pub name: String,
    pub at: i64,
    pub adjustments: Value,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn unique_id(prefix: &str, at: i64, taken: impl Fn(&str) -> bool) -> String {
    let base = format!("{prefix}_{at:013}");
    if !taken(&base) {
        return base;
    }
    (1..)
        .map(|n| format!("{base}_{n}"))
        .find(|id| !taken(id))
        .unwrap_or(base)
}

fn blob_ref(value: &Value) -> Option<&str> {
    match value {
        Value::Object(map) if map.len() == 1 => map.get(BLOB_KEY)?.as_str(),
        _ => None,
    }
}

pub fn stash(value: &mut Value, blobs: &mut Blobs) {
    if blob_ref(value).is_some() {
        return;
    }
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| stash(item, blobs)),
        Value::Object(map) => map.values_mut().for_each(|item| stash(item, blobs)),
        Value::String(text) if text.len() > BLOB_MIN_LEN => {}
        _ => return,
    }
    let canonical = value.to_string();
    if canonical.len() > BLOB_MIN_LEN {
        let key = format!("b3:{}", blake3::hash(canonical.as_bytes()).to_hex());
        let reference = Value::Object(Map::from_iter([(
            BLOB_KEY.to_string(),
            Value::String(key.clone()),
        )]));
        let stored = std::mem::replace(value, reference);
        blobs.entry(key).or_insert(stored);
    }
}

pub fn resolve(value: &mut Value, blobs: &Blobs) {
    if let Some(stored) = blob_ref(value).and_then(|key| blobs.get(key)) {
        *value = stored.clone();
    }
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| resolve(item, blobs)),
        Value::Object(map) => map.values_mut().for_each(|item| resolve(item, blobs)),
        _ => {}
    }
}

fn references<'a>(value: &'a Value, blobs: &'a Blobs, found: &mut BTreeSet<&'a str>) {
    if let Some(key) = blob_ref(value) {
        if found.insert(key)
            && let Some(stored) = blobs.get(key)
        {
            references(stored, blobs, found);
        }
        return;
    }
    match value {
        Value::Array(items) => items.iter().for_each(|item| references(item, blobs, found)),
        Value::Object(map) => map.values().for_each(|item| references(item, blobs, found)),
        _ => {}
    }
}

fn step_references<'a>(step: &'a Step, blobs: &'a Blobs) -> BTreeSet<&'a str> {
    let mut found = BTreeSet::new();
    for (before, after) in step.changes.values() {
        references(before, blobs, &mut found);
        references(after, blobs, &mut found);
    }
    found
}

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, x)| y.get(k).is_some_and(|y| same(x, y)))
        }
        _ => a == b,
    }
}

fn same_opt(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => same(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn adjustment_map(adjustments: &Value) -> Option<Cow<'_, Map<String, Value>>> {
    match adjustments {
        Value::Null => Some(Cow::Owned(Map::from_iter([(
            BASELINE_EXPOSURE_KEY.to_string(),
            Value::Bool(true),
        )]))),
        Value::Object(map) => Some(Cow::Borrowed(map)),
        _ => None,
    }
}

fn adjustment_same(key: &str, a: Option<&Value>, b: Option<&Value>) -> bool {
    if key == BASELINE_EXPOSURE_KEY {
        let uses = |v: Option<&Value>| v.and_then(Value::as_bool).unwrap_or(false);
        return uses(a) == uses(b);
    }
    let factory = factory_adjustments().and_then(|factory| factory.get(key));
    same_opt(
        a.filter(|v| !v.is_null()).or(factory),
        b.filter(|v| !v.is_null()).or(factory),
    )
}

fn mask_id(mask: &Value) -> Option<&str> {
    mask.get("id")?.as_str()
}

fn mask_entries(value: Option<&Value>) -> Option<Vec<(String, &Value)>> {
    match value {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(items)) => {
            let mut seen = BTreeSet::new();
            items
                .iter()
                .map(|item| {
                    let id = mask_id(item)?.to_string();
                    seen.insert(id.clone()).then_some((id, item))
                })
                .collect()
        }
        Some(_) => None,
    }
}

fn adjustment_diff(before: &Value, after: &Value) -> Changes {
    let mut changes = Changes::new();
    let side = |v: Option<&Value>| v.cloned().unwrap_or(Value::Null);
    let (Some(b), Some(a)) = (adjustment_map(before), adjustment_map(after)) else {
        if !same(before, after) {
            changes.insert(WHOLE_KEY.to_string(), (before.clone(), after.clone()));
        }
        return changes;
    };
    let keys: BTreeSet<&String> = b.keys().chain(a.keys()).collect();
    for key in keys {
        if key == MASKS_KEY
            && let (Some(bm), Some(am)) = (mask_entries(b.get(key)), mask_entries(a.get(key)))
        {
            let bmap: BTreeMap<&str, &Value> = bm.iter().map(|(id, m)| (id.as_str(), *m)).collect();
            let amap: BTreeMap<&str, &Value> = am.iter().map(|(id, m)| (id.as_str(), *m)).collect();
            for id in bmap.keys().chain(amap.keys()).collect::<BTreeSet<_>>() {
                let (bv, av) = (bmap.get(id).copied(), amap.get(id).copied());
                if !same_opt(bv, av) {
                    changes.insert(format!("m.{id}"), (side(bv), side(av)));
                }
            }
            let ids = |entries: &[(String, &Value)]| -> Vec<String> {
                entries.iter().map(|(id, _)| id.clone()).collect()
            };
            let (bo, ao) = (ids(&bm), ids(&am));
            if bo != ao {
                changes.insert(
                    MASK_ORDER_KEY.to_string(),
                    (Value::from(bo), Value::from(ao)),
                );
            }
        } else if !adjustment_same(key, b.get(key), a.get(key)) {
            changes.insert(format!("a.{key}"), (side(b.get(key)), side(a.get(key))));
        }
    }
    changes
}

fn diff(source: &Path, before: &Value, after: &Value) -> Changes {
    let mut changes = adjustment_diff(
        &develop_defaults::resolve(before, source),
        &develop_defaults::resolve(after, source),
    );
    if !changes.is_empty() && is_unedited(before) != is_unedited(after) {
        changes.insert(WHOLE_KEY.to_string(), (before.clone(), after.clone()));
    }
    changes
}

fn controls(changes: &Changes) -> impl Iterator<Item = &String> {
    changes.keys().filter(|key| *key != WHOLE_KEY)
}

fn mask_order(value: &Value) -> Option<Vec<&str>> {
    value.as_array()?.iter().map(Value::as_str).collect()
}

fn put(map: &mut Map<String, Value>, key: &str, value: &Value) {
    if value.is_null() {
        map.remove(key);
    } else {
        map.insert(key.to_string(), value.clone());
    }
}

fn apply_change(adjustments: &mut Value, key: &str, value: &Value) {
    if key == WHOLE_KEY {
        *adjustments = value.clone();
        return;
    }
    let (mask, name) = (key.strip_prefix("m."), key.strip_prefix("a."));
    if mask.is_none() && name.is_none() {
        return;
    }
    if adjustments.is_null() {
        *adjustments = Value::Object(Map::new());
        mark_baseline_exposure(adjustments);
    }
    let Some(map) = adjustments.as_object_mut() else {
        return;
    };
    let order = if key == MASK_ORDER_KEY {
        mask_order(value)
    } else {
        None
    };
    if let (None, None, Some(name)) = (mask, &order, name) {
        put(map, name, value);
        return;
    }
    let had_masks = map.contains_key(MASKS_KEY);
    let mut current = match map.remove(MASKS_KEY) {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    if let Some(id) = mask {
        let at = current.iter().position(|mask| mask_id(mask) == Some(id));
        match (at, value.is_null()) {
            (Some(at), true) => {
                current.remove(at);
            }
            (Some(at), false) => current[at] = value.clone(),
            (None, false) => current.push(value.clone()),
            (None, true) => {}
        }
    }
    if let Some(ids) = order {
        let mut ordered = Vec::with_capacity(current.len());
        for id in ids {
            if let Some(at) = current.iter().position(|mask| mask_id(mask) == Some(id)) {
                ordered.push(current.remove(at));
            }
        }
        ordered.append(&mut current);
        current = ordered;
    }
    if had_masks || !current.is_empty() {
        map.insert(MASKS_KEY.to_string(), Value::Array(current));
    }
}

fn undo(adjustments: &mut Value, changes: &Changes, blobs: &Blobs) {
    let mut apply = |key: &str, before: &Value| {
        let mut before = before.clone();
        resolve(&mut before, blobs);
        apply_change(adjustments, key, &before);
    };
    if let Some((before, _)) = changes.get(WHOLE_KEY) {
        apply(WHOLE_KEY, before);
        return;
    }
    let order = changes.get_key_value(MASK_ORDER_KEY);
    for (key, (before, _)) in changes
        .iter()
        .filter(|(key, _)| *key != MASK_ORDER_KEY)
        .chain(order)
    {
        apply(key, before);
    }
}

fn fold(older: Step, newer: &mut Step, blobs: &mut Blobs) {
    if let Some((before, _)) = newer.changes.get_mut(WHOLE_KEY) {
        resolve(before, blobs);
        undo(before, &older.changes, blobs);
        stash(before, blobs);
    }
    for (key, (before, after)) in older.changes {
        newer.changes.entry(key).or_insert((Value::Null, after)).0 = before;
    }
}

pub fn state_after(current: &Value, steps: &[Step], blobs: &Blobs, id: &str) -> Option<Value> {
    let keep = if id == ORIGIN {
        0
    } else {
        steps.iter().position(|step| step.id == id)? + 1
    };
    let mut adjustments = current.clone();
    for step in steps[keep..].iter().rev() {
        undo(&mut adjustments, &step.changes, blobs);
    }
    if steps
        .get(keep.saturating_sub(1))
        .is_some_and(|step| step.version < 2)
    {
        keep_lens_scale(&mut adjustments);
    }
    Some(adjustments)
}

pub fn snapshot_adjustments(metadata: &ImageMetadata, id: &str) -> Option<Value> {
    let snapshot = metadata
        .snapshots
        .iter()
        .find(|snapshot| snapshot.id == id)?;
    let mut adjustments = snapshot.adjustments.clone();
    resolve(&mut adjustments, &metadata.blobs);
    if snapshot.version < 2 {
        keep_lens_scale(&mut adjustments);
    }
    Some(adjustments)
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Log {
    path: String,
    source: String,
    head: String,
    pub steps: Vec<Step>,
    #[serde(skip_serializing_if = "Blobs::is_empty")]
    pub blobs: Blobs,
}

static LOGS: Mutex<()> = Mutex::new(());
static LOG_KEY: Mutex<Option<(PathBuf, Option<Stamp>, String)>> = Mutex::new(None);

fn log_key(source: &Path) -> String {
    let stamp = Stamp::read(source);
    let mut cached = LOG_KEY.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((path, at, key)) = cached.as_ref()
        && path == source
        && *at == stamp
    {
        return key.clone();
    }
    let key = crate::catalog::index::rows::stored_fingerprint(source)
        .or_else(|| crate::catalog::fingerprint::fingerprint(source).map(|found| found.fp))
        .map(|fp| fp.trim_start_matches("b3:").to_string())
        .unwrap_or_else(|| {
            blake3::hash(source.to_string_lossy().as_bytes())
                .to_hex()
                .to_string()
        });
    *cached = Some((source.to_path_buf(), stamp, key.clone()));
    key
}

fn log_file(source: &Path) -> Option<PathBuf> {
    crate::catalog::data_dir()
        .map(|dir| dir.join(LOG_DIR).join(format!("{}.json", log_key(source))))
}

fn hash_value(value: &Value, hasher: &mut blake3::Hasher) {
    match value {
        Value::Null => {
            hasher.update(b"n");
        }
        Value::Bool(flag) => {
            hasher.update(if *flag { b"t" } else { b"f" });
        }
        Value::Number(number) => {
            hasher.update(b"#");
            hasher.update(&(number.as_f64().unwrap_or_default() as f32).to_le_bytes());
        }
        Value::String(text) => {
            hasher.update(b"s");
            hasher.update(&(text.len() as u64).to_le_bytes());
            hasher.update(text.as_bytes());
        }
        Value::Array(items) => {
            hasher.update(b"[");
            items.iter().for_each(|item| hash_value(item, hasher));
            hasher.update(b"]");
        }
        Value::Object(map) => {
            hasher.update(b"{");
            for (key, item) in map.iter().filter(|(key, _)| *key != LENS_NO_ZOOM_OUT_KEY) {
                hasher.update(&(key.len() as u64).to_le_bytes());
                hasher.update(key.as_bytes());
                hash_value(item, hasher);
            }
            hasher.update(b"}");
        }
    }
}

pub(crate) fn head(adjustments: &Value) -> String {
    let mut hasher = blake3::Hasher::new();
    hash_value(adjustments, &mut hasher);
    hasher.finalize().to_hex()[..32].to_string()
}

pub(crate) fn read_log_file<T: DeserializeOwned + Default>(file: &Path) -> T {
    std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(crate) fn write_log_file<T: Serialize>(file: &Path, value: Option<&T>) -> io::Result<()> {
    match value {
        None => match std::fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
        Some(value) => file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| serde_json::to_vec(value).map_err(io::Error::other))
            .and_then(|json| crate::library::file_ops::write_file_atomic(file, &json)),
    }
}

fn find_log(logs: &[Log], sidecar: &str, head: &str) -> Option<usize> {
    logs.iter()
        .position(|log| log.path == sidecar)
        .filter(|&at| logs[at].head == head)
        .or_else(|| {
            logs.iter()
                .position(|log| log.head == head && !Path::new(&log.source).exists())
        })
}

pub fn steps(source: &Path, sidecar: &Path, current: &Value) -> Log {
    let Some(file) = log_file(source) else {
        return Log::default();
    };
    let _guard = LOGS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut logs: Vec<Log> = read_log_file(&file);
    match find_log(&logs, &sidecar.to_string_lossy(), &head(current)) {
        Some(at) => logs.swap_remove(at),
        None => Log::default(),
    }
}

fn edit_log(source: &Path, sidecar: &Path, current: &Value, edit: impl FnOnce(&mut Log)) {
    let Some(file) = log_file(source) else {
        return;
    };
    let _guard = LOGS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut logs: Vec<Log> = read_log_file(&file);
    let path = sidecar.to_string_lossy().into_owned();
    let mut log = match find_log(&logs, &path, &head(current)) {
        Some(at) => logs.swap_remove(at),
        None => Log::default(),
    };
    logs.retain(|other| other.path != path);
    edit(&mut log);
    if !log.steps.is_empty() {
        log.path = path;
        log.source = source.to_string_lossy().into_owned();
        logs.push(log);
    }
    if let Err(e) = write_log_file(&file, (!logs.is_empty()).then_some(&logs)) {
        log::warn!(
            "Could not save the edit history of {}: {}",
            source.display(),
            e
        );
    }
}

pub fn record(source: &Path, sidecar: &Path, before: &Value, after: &Value, record: &Record) {
    edit_log(source, sidecar, before, |log| {
        let at = now_ms();
        let changes = diff(source, before, after);
        let coalesce = record.kind == Kind::Edit
            && log.steps.last().is_some_and(|last| {
                last.kind == Kind::Edit.as_str()
                    && (0..=COALESCE_MS).contains(&(at - last.at))
                    && controls(&last.changes).eq(controls(&changes))
            });
        let step = match log.steps.pop_if(|_| coalesce) {
            Some(last) => {
                let mut start = before.clone();
                undo(&mut start, &last.changes, &log.blobs);
                Step {
                    at,
                    changes: diff(source, &start, after),
                    ..last
                }
            }
            None => Step {
                id: unique_id("h", at, |id| log.steps.iter().any(|step| step.id == id)),
                version: SIDECAR_VERSION,
                at,
                kind: record.kind.as_str().to_string(),
                label: record.label.clone(),
                changes,
                extra: Map::new(),
            },
        };
        if !step.changes.is_empty() {
            let mut step = step;
            for (old, new) in step.changes.values_mut() {
                stash(old, &mut log.blobs);
                stash(new, &mut log.blobs);
            }
            log.steps.push(step);
        }
        while log.steps.len() > MAX_STEPS {
            let oldest = log.steps.remove(0);
            fold(oldest, &mut log.steps[0], &mut log.blobs);
        }
        let dropped = oversized_steps(&log.steps, &log.blobs, MAX_BYTES);
        log.steps.drain(..dropped);
        let used = log
            .steps
            .iter()
            .flat_map(|step| step_references(step, &log.blobs))
            .map(str::to_string)
            .collect::<BTreeSet<String>>();
        log.blobs.retain(|key, _| used.contains(key));
        log.head = head(after);
    });
}

pub fn clear(source: &Path, sidecar: &Path, current: &Value) {
    edit_log(source, sidecar, current, |log| log.steps.clear());
}

fn json_len<T: Serialize>(value: &T) -> usize {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

fn oversized_steps(history: &[Step], blobs: &Blobs, limit: usize) -> usize {
    let refs: Vec<BTreeSet<&str>> = history
        .iter()
        .map(|step| step_references(step, blobs))
        .collect();
    let sizes: Vec<usize> = history.iter().map(|step| json_len(step) + 1).collect();
    let mut users: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for key in refs.iter().flatten() {
        users
            .entry(*key)
            .or_insert_with(|| (0, key.len() + blobs.get(*key).map_or(0, json_len) + 4))
            .0 += 1;
    }
    let mut total: usize =
        sizes.iter().sum::<usize>() + users.values().map(|(_, len)| len).sum::<usize>();
    let mut dropped = 0;
    while total > limit && dropped + 1 < history.len() {
        total -= sizes[dropped];
        for key in &refs[dropped] {
            if let Some((count, len)) = users.get_mut(*key) {
                *count -= 1;
                if *count == 0 {
                    total -= *len;
                }
            }
        }
        dropped += 1;
    }
    dropped
}

pub fn prune(metadata: &mut ImageMetadata) {
    if metadata.blobs.is_empty() {
        return;
    }
    let mut used = BTreeSet::new();
    for snapshot in &metadata.snapshots {
        references(&snapshot.adjustments, &metadata.blobs, &mut used);
    }
    let used: BTreeSet<String> = used.into_iter().map(str::to_string).collect();
    metadata.blobs.retain(|key, _| used.contains(key));
}

struct SidecarFormatter {
    pretty: PrettyFormatter<'static>,
    depth: usize,
    compact_from: Option<usize>,
    key: Option<String>,
    section: String,
}

impl SidecarFormatter {
    fn open(&mut self) -> bool {
        self.depth += 1;
        if self.compact_from.is_none()
            && self.depth == 3
            && COMPACT_SECTIONS.contains(&self.section.as_str())
        {
            self.compact_from = Some(self.depth);
        }
        self.compact_from.is_some()
    }

    fn close(&mut self) -> bool {
        let compact = self.compact_from.is_some();
        if self.compact_from == Some(self.depth) {
            self.compact_from = None;
        }
        self.depth -= 1;
        compact
    }
}

impl Formatter for SidecarFormatter {
    fn begin_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        if self.open() {
            CompactFormatter.begin_array(writer)
        } else {
            self.pretty.begin_array(writer)
        }
    }

    fn end_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        if self.close() {
            CompactFormatter.end_array(writer)
        } else {
            self.pretty.end_array(writer)
        }
    }

    fn begin_array_value<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if self.compact_from.is_some() {
            CompactFormatter.begin_array_value(writer, first)
        } else {
            self.pretty.begin_array_value(writer, first)
        }
    }

    fn end_array_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        if self.compact_from.is_some() {
            CompactFormatter.end_array_value(writer)
        } else {
            self.pretty.end_array_value(writer)
        }
    }

    fn begin_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        if self.open() {
            CompactFormatter.begin_object(writer)
        } else {
            self.pretty.begin_object(writer)
        }
    }

    fn end_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        if self.close() {
            CompactFormatter.end_object(writer)
        } else {
            self.pretty.end_object(writer)
        }
    }

    fn begin_object_key<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if self.depth == 1 {
            self.key = Some(String::new());
        }
        if self.compact_from.is_some() {
            CompactFormatter.begin_object_key(writer, first)
        } else {
            self.pretty.begin_object_key(writer, first)
        }
    }

    fn end_object_key<W: ?Sized + Write>(&mut self, _writer: &mut W) -> io::Result<()> {
        if let Some(key) = self.key.take() {
            self.section = key;
        }
        Ok(())
    }

    fn begin_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        if self.compact_from.is_some() {
            CompactFormatter.begin_object_value(writer)
        } else {
            self.pretty.begin_object_value(writer)
        }
    }

    fn end_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        if self.compact_from.is_some() {
            CompactFormatter.end_object_value(writer)
        } else {
            self.pretty.end_object_value(writer)
        }
    }

    fn write_string_fragment<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        if let Some(key) = &mut self.key {
            key.push_str(fragment);
        }
        writer.write_all(fragment.as_bytes())
    }
}

pub fn to_sidecar_json(metadata: &ImageMetadata) -> serde_json::Result<Vec<u8>> {
    let mut serializer = serde_json::Serializer::with_formatter(
        Vec::new(),
        SidecarFormatter {
            pretty: PrettyFormatter::new(),
            depth: 0,
            compact_from: None,
            key: None,
            section: String::new(),
        },
    );
    metadata.serialize(&mut serializer)?;
    Ok(serializer.into_inner())
}

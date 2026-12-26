mod fields;
mod rdf;
mod writer;

use crate::catalog::export_keywords::{self, KeywordTarget};
use crate::catalog::index::rows::Stamp;
use crate::catalog::index::{self, XmpState};
use crate::decode::formats::{
    is_raw_file, is_supported_image_file, is_video_file, is_video_project_file,
};
use crate::library::file_ops::write_file_atomic;
use crate::metadata::sidecar::{
    ImageMetadata, Meta, get_primary_sidecar_path, load_sidecar, try_load, update_sidecar,
};
use fields::Fields;
use quick_xml::escape::unescape;
use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub use fields::LABEL_COLOURS;
pub use writer::{flush_pending, schedule_keyword_rewrite, schedule_write};

fn extract_list(content: &str, key: rdf::Key) -> Vec<String> {
    rdf::parse(content)
        .and_then(|doc| doc.list(key))
        .unwrap_or_default()
        .iter()
        .map(|tag| quick_xml::escape::escape(tag.as_str()).into_owned())
        .collect()
}

pub fn extract_xmp_tags(content: &str) -> Vec<String> {
    extract_list(content, fields::SUBJECT)
}

pub fn extract_xmp_hierarchy(content: &str) -> Vec<String> {
    extract_list(content, fields::HIERARCHY)
}

const NEW_XMP: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"RapidRAW\">\n <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  <rdf:Description rdf:about=\"\">\n  </rdf:Description>\n </rdf:RDF>\n</x:xmpmeta>\n";
const LISTING_TTL: Duration = Duration::from_secs(10);
const FRESH: Duration = Duration::from_secs(2);
const XMP_LOCK_STRIPES: usize = 16;

static CREATE_XMP: AtomicBool = AtomicBool::new(false);
static UPDATE_XMP: AtomicBool = AtomicBool::new(false);
static XMP_LOCKS: [Mutex<()>; XMP_LOCK_STRIPES] = [const { Mutex::new(()) }; XMP_LOCK_STRIPES];
static LISTINGS: LazyLock<Mutex<HashMap<PathBuf, Arc<Listing>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone)]
struct Listing {
    scanned: Instant,
    xmps: Vec<String>,
    owners: HashMap<String, Vec<String>>,
}

struct Targets {
    existing: Vec<PathBuf>,
    new: PathBuf,
}

#[derive(Default)]
struct Reconciled {
    changed: bool,
    stale: bool,
    pending: Option<Meta>,
}

pub fn configure(settings: &crate::app::settings::AppSettings) {
    let update = settings.enable_xmp_sync.unwrap_or(false);
    UPDATE_XMP.store(update, Ordering::Relaxed);
    CREATE_XMP.store(
        update && settings.create_xmp_if_missing.unwrap_or(false),
        Ordering::Relaxed,
    );
}

pub(crate) fn updates_xmp() -> bool {
    UPDATE_XMP.load(Ordering::Relaxed)
}

pub fn xmp_rating(metadata: &ImageMetadata) -> String {
    fields::rating_value(&metadata.meta).to_string()
}

pub fn xmp_label(label: Option<&str>) -> Option<String> {
    fields::english_label(label)
}

pub fn label_colour(text: &str) -> Option<String> {
    fields::label_from_text(text).flatten()
}

pub fn gps_coordinate(text: &str) -> Option<f64> {
    fields::parse_coord(text)
}

fn bag<S: AsRef<str>>(name: &str, items: &[S]) -> String {
    let items: Vec<String> = items
        .iter()
        .map(|item| {
            unescape(item.as_ref()).map_or_else(|_| item.as_ref().to_string(), Cow::into_owned)
        })
        .collect();
    rdf::list_xml(
        name,
        name,
        &rdf::RdfName {
            prefix: "rdf".to_string(),
            decl: String::new(),
        },
        "Bag",
        &items,
        Some(&rdf::Layout {
            newline: "\n",
            indent: "   ",
            unit: " ",
        }),
    )
}

pub fn xmp_subject_bag<S: AsRef<str>>(items: &[S]) -> String {
    bag("dc:subject", items)
}

pub fn xmp_hierarchy_bag<S: AsRef<str>>(items: &[S]) -> String {
    bag("lr:hierarchicalSubject", items)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lock_xmp(source: &Path) -> MutexGuard<'static, ()> {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    lock(&XMP_LOCKS[hasher.finish() as usize % XMP_LOCK_STRIPES])
}

fn content_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn is_xmp(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xmp"))
}

fn owner_rank(name: &str) -> Option<u8> {
    if is_raw_file(name) {
        Some(0)
    } else if is_video_file(name) {
        Some(1)
    } else if is_supported_image_file(name) {
        Some(2)
    } else {
        None
    }
}

pub fn xmp_owners<'a>(names: impl IntoIterator<Item = &'a str>) -> HashMap<String, Vec<String>> {
    let mut media: Vec<(u8, String, &str)> = names
        .into_iter()
        .filter_map(|name| Some((owner_rank(name)?, name.to_lowercase(), name)))
        .collect();
    media.sort();
    let full: HashSet<&str> = media.iter().map(|(_, lower, _)| lower.as_str()).collect();
    let mut owners: HashMap<String, Vec<String>> = HashMap::new();
    let mut claimed = HashSet::new();
    for (_, lower, name) in &media {
        owners
            .entry(format!("{lower}.xmp"))
            .or_default()
            .push(name.to_string());
        let Some(stem) = Path::new(lower.as_str())
            .file_stem()
            .and_then(|stem| stem.to_str())
        else {
            continue;
        };
        if !full.contains(stem) && claimed.insert(stem.to_string()) {
            owners
                .entry(format!("{stem}.xmp"))
                .or_default()
                .push(name.to_string());
        }
    }
    owners
}

fn listing_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn scan(dir: &Path) -> Option<Listing> {
    let mut xmps = Vec::new();
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if is_xmp(&name) {
            xmps.push(name);
        } else {
            names.push(name);
        }
    }
    Some(Listing {
        scanned: Instant::now(),
        owners: xmp_owners(names.iter().map(String::as_str)),
        xmps,
    })
}

fn listing(dir: &Path, max_age: Duration) -> Option<Arc<Listing>> {
    if let Some(cached) = lock(&LISTINGS)
        .get(dir)
        .filter(|cached| cached.scanned.elapsed() < max_age)
    {
        return Some(cached.clone());
    }
    let listing = Arc::new(scan(dir)?);
    let mut cache = lock(&LISTINGS);
    if cache.len() > 256 {
        cache.clear();
    }
    cache.insert(dir.to_path_buf(), listing.clone());
    Some(listing)
}

pub fn forget_dir(dir: &Path) {
    lock(&LISTINGS).remove(dir);
}

fn note_created(path: &Path) {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    if let Some(listing) = lock(&LISTINGS).get_mut(listing_dir(path)) {
        Arc::make_mut(listing).xmps.push(name.to_string());
    }
}

fn targets(source: &Path, max_age: Duration) -> Option<Targets> {
    let name = source.file_name()?.to_str()?;
    let stem = source.file_stem()?.to_str()?;
    if is_xmp(name) {
        return None;
    }
    let dir = listing_dir(source);
    let mut found = listing(dir, max_age)?;
    if !found
        .owners
        .contains_key(&format!("{name}.xmp").to_lowercase())
    {
        found = listing(dir, max_age.min(FRESH))?;
    }
    let lower = name.to_lowercase();
    let owns = |xmp: &str| {
        found
            .owners
            .get(&xmp.to_lowercase())
            .is_some_and(|names| names.iter().any(|owner| owner.to_lowercase() == lower))
    };
    let short = format!("{stem}.xmp");
    Some(Targets {
        existing: found
            .xmps
            .iter()
            .filter(|xmp| owns(xmp))
            .map(|xmp| source.with_file_name(xmp))
            .collect(),
        new: source.with_file_name(if owns(&short) {
            short
        } else {
            format!("{name}.xmp")
        }),
    })
}

pub fn associated_xmp_paths(source_path: &Path) -> Vec<PathBuf> {
    targets(source_path, FRESH).map_or_else(Vec::new, |targets| targets.existing)
}

fn is_shared_sidecar(source: &Path, sidecar: &Path) -> bool {
    sidecar == get_primary_sidecar_path(source) && !is_video_project_file(source)
}

pub fn derived_meta<'a>(bases: impl IntoIterator<Item = &'a serde_json::Value>) -> Option<Meta> {
    let mut meta = None;
    for base in bases {
        Fields::from_json(base).apply(meta.get_or_insert_with(Meta::default));
    }
    meta
}

fn states_meta(paths: &[PathBuf]) -> Option<Meta> {
    let states: Vec<XmpState> = paths
        .iter()
        .filter_map(|path| index::xmp_state(path))
        .collect();
    derived_meta(states.iter().map(|state| &state.base))
}

pub fn recorded_meta(source_path: &Path, sidecar_path: &Path) -> Option<Meta> {
    if !updates_xmp()
        || !is_shared_sidecar(source_path, sidecar_path)
        || index::roots::unavailable_source(source_path).is_some()
    {
        return None;
    }
    targets(source_path, LISTING_TTL)
        .and_then(|targets| states_meta(&targets.existing))
        .filter(|meta| !Fields::is_blank(meta))
}

pub fn seed(metadata: &mut ImageMetadata, recorded: &Meta) {
    Fields::seed(&mut metadata.meta, recorded);
}

pub fn cleared_fields(
    source_path: &Path,
    sidecar_path: &Path,
    before: &Meta,
    meta: &Meta,
) -> Vec<String> {
    let was_blank = Fields::blank_names(before);
    let mut cleared = Fields::blank_names(meta);
    cleared.retain(|name| {
        !was_blank.contains(name) || before.cleared.iter().any(|known| known == name)
    });
    if cleared.is_empty() {
        return Vec::new();
    }
    let Some(recorded) = recorded_meta(source_path, sidecar_path) else {
        return Vec::new();
    };
    let unrecorded = Fields::blank_names(&recorded);
    cleared
        .into_iter()
        .filter(|name| !unrecorded.contains(name))
        .map(str::to_string)
        .collect()
}

fn seeded(source: &Path, sidecar: &Path, mut metadata: ImageMetadata) -> ImageMetadata {
    if let Some(recorded) = recorded_meta(source, sidecar) {
        seed(&mut metadata, &recorded);
    }
    metadata
}

fn read_current(source: &Path, sidecar: &Path) -> (ImageMetadata, bool) {
    let exists = sidecar.exists();
    let metadata = if exists {
        load_sidecar(sidecar)
    } else {
        ImageMetadata::default()
    };
    (seeded(source, sidecar, metadata), exists)
}

pub fn load_shown(source_path: &Path, sidecar_path: &Path, explicit: bool) -> ImageMetadata {
    let metadata = load_sidecar(sidecar_path);
    shown(source_path, sidecar_path, explicit, metadata)
}

pub fn try_load_shown(
    source_path: &Path,
    sidecar_path: &Path,
    explicit: bool,
) -> std::io::Result<ImageMetadata> {
    let metadata = try_load(sidecar_path)?;
    Ok(shown(source_path, sidecar_path, explicit, metadata))
}

fn shown(
    source_path: &Path,
    sidecar_path: &Path,
    explicit: bool,
    mut metadata: ImageMetadata,
) -> ImageMetadata {
    let outcome = reconcile(source_path, sidecar_path, explicit);
    if outcome.changed {
        metadata = load_sidecar(sidecar_path);
    }
    match outcome.pending {
        Some(meta) => {
            metadata.meta = meta;
            metadata
        }
        None => seeded(source_path, sidecar_path, metadata),
    }
}

fn record(path: &Path, stamp: Stamp, hash: String, base: &Fields) {
    index::set_xmp_state(
        path,
        &XmpState {
            hash,
            size: stamp.size,
            mtime: stamp.millis() as i64,
            base: base.to_json(),
        },
    );
}

fn reconcile(source_path: &Path, sidecar_path: &Path, explicit: bool) -> Reconciled {
    if !updates_xmp() || !is_shared_sidecar(source_path, sidecar_path) {
        return Reconciled::default();
    }
    let Some(targets) = targets(source_path, LISTING_TTL) else {
        return Reconciled::default();
    };
    if targets.existing.is_empty() {
        return Reconciled::default();
    }
    let _guard = lock_xmp(source_path);
    let mut outcome = Reconciled::default();
    for path in &targets.existing {
        let file = reconcile_file(source_path, sidecar_path, path, explicit);
        outcome.changed |= file.changed;
        outcome.stale |= file.stale;
        outcome.pending = file.pending.or(outcome.pending);
    }
    if outcome.stale && explicit {
        writer::enqueue(source_path, sidecar_path);
    }
    outcome
}

pub fn adopt_changes(source_path: &Path, sidecar_path: &Path) {
    reconcile(source_path, sidecar_path, true);
    let Some(recorded) = recorded_meta(source_path, sidecar_path).filter(|_| sidecar_path.exists())
    else {
        return;
    };
    let current = load_sidecar(sidecar_path).meta;
    let mut seeded = current.clone();
    Fields::seed(&mut seeded, &recorded);
    if seeded != current
        && let Err(e) = update_sidecar(sidecar_path, source_path, |metadata| {
            seed(metadata, &recorded)
        })
    {
        log::warn!(
            "Failed to apply XMP changes to {}: {}",
            sidecar_path.display(),
            e
        );
    }
}

fn in_step(source: &Path, sidecar: &Path, state: &XmpState) -> Reconciled {
    let base = Fields::from_json(&state.base);
    let (current, exists) = read_current(source, sidecar);
    Reconciled {
        stale: exists && base != Fields::written(&current.meta),
        ..Reconciled::default()
    }
}

fn reconcile_file(source: &Path, sidecar: &Path, path: &Path, explicit: bool) -> Reconciled {
    let Some(file) = Stamp::read(path) else {
        return Reconciled::default();
    };
    let state = index::xmp_state(path);
    let listed = |state: &XmpState| index::xmp_stamp_matches((state.size, state.mtime), file);
    if let Some(state) = state.as_ref().filter(|state| listed(state)) {
        return in_step(source, sidecar, state);
    }
    let Ok(bytes) = fs::read(path) else {
        return Reconciled::default();
    };
    let hash = content_hash(&bytes);
    if let Some(state) = state.as_ref().filter(|state| state.hash == hash) {
        let state = XmpState {
            size: file.size,
            mtime: file.millis() as i64,
            ..state.clone()
        };
        index::set_xmp_state(path, &state);
        return in_step(source, sidecar, &state);
    }
    let (current, exists) = read_current(source, sidecar);
    let base = state
        .as_ref()
        .map(|state| Fields::from_json(&state.base))
        .unwrap_or_default();
    let Some(doc) = std::str::from_utf8(&bytes).ok().and_then(rdf::parse) else {
        log::warn!("Unreadable XMP sidecar {}", path.display());
        record(path, file, hash, &base);
        return Reconciled::default();
    };
    let mut known = base.known_keywords().to_vec();
    known.extend(current.meta.keywords.iter().cloned());
    let xmp = fields::read(&doc, &base, &known);
    let mut preview = current.meta.clone();
    fields::merge(&base, &xmp, &preview).apply(&mut preview);
    if !exists {
        record(path, file, hash, &Fields::from_meta(&preview));
        return Reconciled::default();
    }
    let mut changed = false;
    let mut meta = current.meta.clone();
    if preview != current.meta {
        if !explicit {
            return Reconciled {
                pending: Some(preview),
                ..Reconciled::default()
            };
        }
        match update_sidecar(sidecar, source, |metadata| metadata.meta = preview.clone()) {
            Ok(updated) => {
                changed = updated.meta != current.meta;
                meta = updated.meta;
            }
            Err(e) => {
                log::warn!(
                    "Failed to apply XMP changes to {}: {}",
                    sidecar.display(),
                    e
                );
                return Reconciled::default();
            }
        }
    }
    let base = base.overlay(&xmp);
    let stale = fields::patch(&doc, &meta, &base, false).is_some();
    let adopted = if stale { base } else { Fields::written(&meta) };
    record(path, file, hash, &adopted);
    Reconciled {
        changed,
        stale,
        pending: None,
    }
}

fn write_now(source: &Path, sidecar: &Path, keywords: bool) -> bool {
    if !updates_xmp() {
        return true;
    }
    let _guard = lock_xmp(source);
    let Some(targets) = targets(source, LISTING_TTL) else {
        return true;
    };
    for path in &targets.existing {
        reconcile_file(source, sidecar, path, true);
    }
    if crate::catalog::lrbridge::carries(source) {
        return true;
    }
    let (metadata, _) = read_current(source, sidecar);
    if targets.existing.is_empty() {
        if !CREATE_XMP.load(Ordering::Relaxed) || Fields::is_blank(&metadata.meta) {
            return true;
        }
        return match self::targets(source, FRESH) {
            Some(fresh) if fresh.existing.is_empty() => {
                write_xmp(&fresh.new, false, &metadata, false)
            }
            Some(_) => false,
            None => true,
        };
    }
    let mut done = true;
    for path in &targets.existing {
        done &= write_xmp(path, true, &metadata, keywords);
    }
    done
}

pub fn exported(mut meta: Meta) -> Meta {
    meta.keywords = export_keywords::rules()
        .map(|rules| {
            let (_, exported) =
                export_keywords::export_keywords(&meta.keywords, &rules, KeywordTarget::Export);
            exported
                .iter()
                .map(|path| path.split('|').map(str::to_string).collect())
                .collect()
        })
        .unwrap_or_default();
    meta
}

pub fn packet(meta: &Meta) -> Option<String> {
    fields::patch(&rdf::parse(NEW_XMP)?, meta, &Fields::default(), false)
}

fn write_xmp(path: &Path, existing: bool, metadata: &ImageMetadata, keywords: bool) -> bool {
    let before = Stamp::read(path);
    if before.is_some() != existing {
        forget_dir(listing_dir(path));
        return false;
    }
    let state = index::xmp_state(path);
    let wanted = Fields::written(&metadata.meta);
    if existing
        && !keywords
        && state.as_ref().is_some_and(|state| {
            Fields::from_json(&state.base) == wanted
                && before
                    .is_some_and(|stamp| index::xmp_stamp_matches((state.size, state.mtime), stamp))
        })
    {
        return true;
    }
    let content = if existing {
        match fs::read_to_string(path) {
            Ok(content) => content,
            Err(e) => {
                log::warn!("Failed to read XMP sidecar {}: {}", path.display(), e);
                return e.kind() == std::io::ErrorKind::InvalidData;
            }
        }
    } else {
        NEW_XMP.to_string()
    };
    let Some(doc) = rdf::parse(&content) else {
        log::warn!("Unreadable XMP sidecar {}", path.display());
        return true;
    };
    let base = state
        .as_ref()
        .map(|state| Fields::from_json(&state.base))
        .unwrap_or_default();
    let Some(updated) = fields::patch(&doc, &metadata.meta, &base, keywords) else {
        if let Some(stamp) = before
            && base != wanted
        {
            record(path, stamp, content_hash(content.as_bytes()), &wanted);
        }
        return true;
    };
    if Stamp::read(path) != before {
        return false;
    }
    if let Err(e) = write_file_atomic(path, updated.as_bytes()) {
        log::warn!("Failed to write XMP sidecar {}: {}", path.display(), e);
        return false;
    }
    if !existing {
        note_created(path);
    }
    if let Some(after) = Stamp::read(path) {
        record(path, after, content_hash(updated.as_bytes()), &wanted);
    }
    true
}

use super::lua::Lua;
use super::smart::{self, Combine, Criterion, Rule};
use super::{
    CollectionKind, Gps, ImportSource, KeywordPaths, Location, SourceApp, SourceCollection,
    SourceImage, SourceKeyword, SourceRoot, column_or_null, last_component, open_copies,
    query_rows, table_columns, value_f64, value_i64, value_text,
};
use crate::catalog::index::roots::rel_under;
use crate::metadata::xmp::gps_coordinate;
use chrono::DateTime;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

const EXTENSIONS: [&str; 2] = ["cocatalogdb", "cosessiondb"];
const COLOUR_TAGS: [&str; 8] = [
    "", "red", "orange", "yellow", "green", "blue", "pink", "purple",
];
const REQUIRED: [(&str, &[&str]); 4] = [
    ("ZIMAGE", &["Z_PK", "ZIMAGEFILENAME", "ZIMAGELOCATION"]),
    ("ZPATHLOCATION", &["Z_PK", "ZRELATIVEPATH", "ZISRELATIVE"]),
    ("ZVARIANT", &["Z_PK", "ZIMAGE"]),
    ("ZENTITIES", &["Z_ENT", "ZNAME"]),
];
const LAYERS: [&str; 3] = ["ZCOMBINEDSETTINGS", "ZADJUSTMENTLAYER", "ZDEFAULTLAYER"];
const SYSTEM_COLLECTIONS: [&str; 7] = [
    "ZTRASHCOLLECTION",
    "ZLASTIMPORTSCOLLECTION",
    "ZLASTCAPTURESCOLLECTION",
    "ZALLIMAGESCOLLECTION",
    "ZCAPTURECOLLECTION",
    "ZPROCESSCOLLECTION",
    "ZMOVETOCOLLECTION",
];
const VARIANT_MEMBERS: (&[&str], &str) = (
    &["ZVARIANTINCOLLECTION"],
    "SELECT ZCOLLECTION, ZVARIANT FROM ZVARIANTINCOLLECTION ORDER BY Z_PK",
);
const IMAGE_MEMBERS: [(&[&str], &str); 2] = [
    (
        &["ZIMAGEINCOLLECTION"],
        "SELECT ZCOLLECTION, ZIMAGE FROM ZIMAGEINCOLLECTION ORDER BY Z_PK",
    ),
    (
        &["ZSTACK", "ZSTACKIMAGELINK"],
        "SELECT s.ZCOLLECTION, l.ZIMAGE FROM ZSTACKIMAGELINK l JOIN ZSTACK s ON s.Z_PK = l.ZSTACK ORDER BY l.Z_PK",
    ),
];

pub fn locate(path: &Path) -> Option<PathBuf> {
    let is_db = |p: &Path| {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
    };
    if path.is_file() {
        return is_db(path).then(|| path.to_path_buf());
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(path)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p.is_file() && is_db(p))
        .collect();
    found.sort();
    let stem = path.file_stem().map(|n| n.to_string_lossy().to_lowercase());
    found
        .iter()
        .find(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()) == stem)
        .cloned()
        .or_else(|| found.into_iter().next())
}

pub fn read(path: &Path) -> Result<ImportSource, String> {
    let db = locate(path).ok_or_else(|| {
        format!(
            "No Capture One session or catalog database found at {}",
            path.display()
        )
    })?;
    let copy = open_copies(&[db.as_path()])?;
    read_document(&copy.conns[0], db.parent().unwrap_or(Path::new("")))
}

fn read_document(conn: &Connection, folder: &Path) -> Result<ImportSource, String> {
    for (table, columns) in REQUIRED {
        let present = table_columns(conn, table);
        if let Some(missing) = columns
            .iter()
            .find(|c| !present.contains(&c.to_ascii_lowercase()))
        {
            return Err(format!(
                "Not a Capture One session or catalog (no {}.{})",
                table, missing
            ));
        }
    }
    let mut source = ImportSource {
        app: SourceApp::CaptureOne,
        ..ImportSource::default()
    };
    let entities = entities(conn)?;
    let root = root_collection(conn);
    let (collections, system) = read_collections(conn, &entities)?;
    let folders = locations(conn, folder)?;
    let trash = trash_folder(&collections, root, &folders);
    let photos = read_photos(conn, &folders, trash.as_deref(), &mut source)?;
    let places = place_roots(&photos, folder, &mut source);
    let tree = read_keyword_tree(conn, &entities)?;
    let mut paths = KeywordPaths::default();
    tree.add_all(&mut paths, &mut source.keywords);
    let metadata = read_metadata(conn, &tree, &mut paths, &mut source)?;
    let slots = read_variants(conn, &photos, &places, &metadata, &mut source)?;
    source.prune_implied_keywords();
    add_collections(conn, &collections, root, &system, &slots, &mut source)?;
    Ok(source)
}

fn raw_text(value: ValueRef) -> Option<String> {
    match value {
        ValueRef::Text(t) => {
            Some(String::from_utf8_lossy(t).into_owned()).filter(|t| !t.trim().is_empty())
        }
        _ => None,
    }
}

fn join(base: &Path, relative: &str) -> PathBuf {
    let mut path = base.to_path_buf();
    for part in relative.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                path.pop();
            }
            part => path.push(part),
        }
    }
    path
}

fn capture_time(value: ValueRef) -> Option<String> {
    let seconds = value_f64(value).filter(|s| s.is_finite() && *s > 0.0)?;
    let time = DateTime::from_timestamp(seconds.floor() as i64, 0)?;
    Some(time.naive_utc().format("%Y-%m-%dT%H:%M:%S").to_string())
}

fn entities(conn: &Connection) -> Result<HashMap<i64, String>, String> {
    let mut names = HashMap::new();
    query_rows(conn, "SELECT Z_ENT, ZNAME FROM ZENTITIES", |row| {
        if let (Some(ent), Some(name)) = (value_i64(row.get_ref(0)?), value_text(row.get_ref(1)?)) {
            names.insert(ent, name);
        }
        Ok(())
    })?;
    Ok(names)
}

fn root_collection(conn: &Connection) -> Option<i64> {
    if !table_columns(conn, "ZDOCUMENTCONTENT").contains("zrootcollection") {
        return None;
    }
    conn.query_row(
        "SELECT ZROOTCOLLECTION FROM ZDOCUMENTCONTENT ORDER BY Z_PK LIMIT 1",
        [],
        |row| Ok(value_i64(row.get_ref(0)?)),
    )
    .ok()
    .flatten()
}

fn locations(conn: &Connection, base: &Path) -> Result<HashMap<i64, PathBuf>, String> {
    let cols = table_columns(conn, "ZPATHLOCATION");
    let (own, other) = if cfg!(windows) {
        ("ZWINROOT", "ZMACROOT")
    } else {
        ("ZMACROOT", "ZWINROOT")
    };
    let mut folders = HashMap::new();
    query_rows(
        conn,
        &format!(
            "SELECT Z_PK, ZRELATIVEPATH, ZISRELATIVE, {}, {} FROM ZPATHLOCATION",
            column_or_null(&cols, own),
            column_or_null(&cols, other)
        ),
        |row| {
            let Some(id) = value_i64(row.get_ref(0)?) else {
                return Ok(());
            };
            let relative = raw_text(row.get_ref(1)?).unwrap_or_default();
            let folder = if value_i64(row.get_ref(2)?).is_some_and(|v| v != 0) {
                Some(join(base, &relative))
            } else {
                raw_text(row.get_ref(3)?)
                    .or(raw_text(row.get_ref(4)?))
                    .map(|root| join(Path::new(&root), &relative))
            };
            if let Some(folder) = folder {
                folders.insert(id, folder);
            }
            Ok(())
        },
    )?;
    Ok(folders)
}

struct Collection {
    id: i64,
    entity: String,
    name: Option<String>,
    parent: Option<i64>,
    folder: Option<i64>,
    criteria: Option<String>,
    trash: Option<i64>,
}

fn read_collections(
    conn: &Connection,
    entities: &HashMap<i64, String>,
) -> Result<(Vec<Collection>, HashSet<i64>), String> {
    let cols = table_columns(conn, "ZCOLLECTION");
    let mut collections = Vec::new();
    let mut system = HashSet::new();
    if cols.is_empty() {
        return Ok((collections, system));
    }
    let c = |name: &str| column_or_null(&cols, name);
    let pointers: Vec<String> = SYSTEM_COLLECTIONS.iter().map(|name| c(name)).collect();
    query_rows(
        conn,
        &format!(
            "SELECT Z_PK, {}, {}, {}, {}, {}, {} FROM ZCOLLECTION ORDER BY Z_PK",
            c("Z_ENT"),
            c("ZNAME"),
            c("ZPARENT"),
            c("ZFOLDERLOCATION"),
            c("ZSMARTCRITERIA"),
            pointers.join(", ")
        ),
        |row| {
            let Some(id) = value_i64(row.get_ref(0)?) else {
                return Ok(());
            };
            for at in 0..pointers.len() {
                if let Some(pointer) = value_i64(row.get_ref(6 + at)?) {
                    system.insert(pointer);
                }
            }
            collections.push(Collection {
                id,
                entity: value_i64(row.get_ref(1)?)
                    .and_then(|ent| entities.get(&ent).cloned())
                    .unwrap_or_default(),
                name: value_text(row.get_ref(2)?),
                parent: value_i64(row.get_ref(3)?).filter(|p| *p != id),
                folder: value_i64(row.get_ref(4)?),
                criteria: value_text(row.get_ref(5)?),
                trash: value_i64(row.get_ref(6)?),
            });
            Ok(())
        },
    )?;
    Ok((collections, system))
}

fn trash_folder(
    collections: &[Collection],
    root: Option<i64>,
    folders: &HashMap<i64, PathBuf>,
) -> Option<PathBuf> {
    let find = |id: i64| collections.iter().find(|c| c.id == id);
    let trash = find(root?)?.trash?;
    folders.get(&find(trash)?.folder?).cloned()
}

struct Photo {
    file: PathBuf,
    trashed: bool,
    capture_time: Option<String>,
    gps: Option<Gps>,
}

fn read_photos(
    conn: &Connection,
    folders: &HashMap<i64, PathBuf>,
    trash: Option<&Path>,
    source: &mut ImportSource,
) -> Result<BTreeMap<i64, Photo>, String> {
    let cols = table_columns(conn, "ZIMAGE");
    let mut photos = BTreeMap::new();
    let mut unplaced = 0usize;
    query_rows(
        conn,
        &format!(
            "SELECT Z_PK, ZIMAGELOCATION, ZIMAGEFILENAME, {}, {}, {}, {} FROM ZIMAGE",
            column_or_null(&cols, "ZISTRASHED"),
            column_or_null(&cols, "ZEXP_DATE"),
            column_or_null(&cols, "ZGPSLATITUDE"),
            column_or_null(&cols, "ZGPSLONGITUDE")
        ),
        |row| {
            let Some(id) = value_i64(row.get_ref(0)?) else {
                return Ok(());
            };
            let folder = value_i64(row.get_ref(1)?).and_then(|loc| folders.get(&loc));
            let name = raw_text(row.get_ref(2)?).filter(|n| !n.contains(['/', '\\']));
            let (Some(folder), Some(name)) = (folder, name) else {
                unplaced += 1;
                return Ok(());
            };
            let file = folder.join(name);
            let trashed = value_i64(row.get_ref(3)?).is_some_and(|v| v != 0)
                || trash.is_some_and(|trash| file.starts_with(trash));
            let lat = value_text(row.get_ref(5)?).and_then(|t| gps_coordinate(&t));
            let lon = value_text(row.get_ref(6)?).and_then(|t| gps_coordinate(&t));
            let gps = lat.zip(lon).map(|(lat, lon)| Gps {
                lat,
                lon,
                alt: None,
            });
            photos.insert(
                id,
                Photo {
                    file,
                    trashed,
                    capture_time: capture_time(row.get_ref(4)?),
                    gps,
                },
            );
            Ok(())
        },
    )?;
    if unplaced > 0 {
        source.warnings.push(format!(
            "{} photos have no file name or folder in the Capture One database and were skipped",
            unplaced
        ));
    }
    Ok(photos)
}

fn place_roots(
    photos: &BTreeMap<i64, Photo>,
    document: &Path,
    source: &mut ImportSource,
) -> HashMap<i64, (String, String)> {
    let mut folders: BTreeSet<&Path> = photos
        .values()
        .filter_map(|photo| photo.file.parent())
        .collect();
    if folders.iter().any(|f| f.starts_with(document)) {
        folders.insert(document);
    }
    let mut roots: Vec<&Path> = Vec::new();
    for folder in folders {
        if !roots.iter().any(|root| folder.starts_with(root)) {
            roots.push(folder);
        }
    }
    for root in &roots {
        let path = root.to_string_lossy().into_owned();
        source.roots.push(SourceRoot {
            key: path.clone(),
            name: last_component(&path),
            path,
        });
    }
    photos
        .iter()
        .filter_map(|(id, photo)| {
            let root = roots.iter().find(|root| photo.file.starts_with(root))?;
            let rel = rel_under(root, &photo.file)?;
            Some((*id, (root.to_string_lossy().into_owned(), rel)))
        })
        .collect()
}

#[derive(Default)]
struct KeywordTree {
    nodes: Vec<(i64, String, bool)>,
    by_path: HashMap<String, (i64, bool)>,
    by_name: HashMap<String, Vec<String>>,
}

impl KeywordTree {
    fn known(&self, prefix: &str) -> Option<SourceKeyword> {
        self.by_path
            .get(prefix)
            .map(|(id, exportable)| SourceKeyword {
                key: format!("k{}", id),
                include_on_export: *exportable,
                ..SourceKeyword::default()
            })
    }

    fn key(
        &self,
        paths: &mut KeywordPaths,
        keywords: &mut Vec<SourceKeyword>,
        path: &str,
    ) -> Option<String> {
        paths.insert(keywords, path, |prefix| self.known(prefix))
    }

    fn add_all(&self, paths: &mut KeywordPaths, keywords: &mut Vec<SourceKeyword>) {
        for (_, path, _) in &self.nodes {
            self.key(paths, keywords, path);
        }
    }

    fn entry_path(&self, entry: &str) -> String {
        let entry = match entry.rsplit_once("||") {
            Some((path, order)) if order.trim().bytes().all(|b| b.is_ascii_digit()) => path,
            _ => entry,
        }
        .trim();
        if entry.contains('|') {
            return entry.to_string();
        }
        match self.by_name.get(&entry.to_lowercase()).map(Vec::as_slice) {
            Some([path]) => path.clone(),
            _ => entry.to_string(),
        }
    }
}

fn read_keyword_tree(
    conn: &Connection,
    entities: &HashMap<i64, String>,
) -> Result<KeywordTree, String> {
    let mut tree = KeywordTree::default();
    let cols = table_columns(conn, "ZKEYWORD");
    if !cols.contains("zname") {
        return Ok(tree);
    }
    let mut rows: BTreeMap<i64, (String, Option<i64>, bool)> = BTreeMap::new();
    query_rows(
        conn,
        &format!(
            "SELECT Z_PK, ZNAME, {}, {}, {} FROM ZKEYWORD",
            column_or_null(&cols, "ZPARENT"),
            column_or_null(&cols, "Z_ENT"),
            column_or_null(&cols, "ZISEXPORTABLE")
        ),
        |row| {
            let synonym = value_i64(row.get_ref(3)?)
                .and_then(|ent| entities.get(&ent))
                .is_some_and(|name| name == "Synonym");
            if let (Some(id), Some(name), false) = (
                value_i64(row.get_ref(0)?),
                value_text(row.get_ref(1)?),
                synonym,
            ) {
                let exportable = value_i64(row.get_ref(4)?).is_none_or(|v| v != 0);
                rows.insert(id, (name, value_i64(row.get_ref(2)?), exportable));
            }
            Ok(())
        },
    )?;
    for (id, (name, _, exportable)) in &rows {
        let mut names = Vec::new();
        let mut current = Some(*id);
        while let Some((name, parent, _)) = current.and_then(|c| rows.get(&c)) {
            if names.len() > rows.len() {
                break;
            }
            names.push(name.as_str());
            current = *parent;
        }
        if names.len() > rows.len() {
            continue;
        }
        names.reverse();
        let path = names.join("|");
        tree.by_path
            .entry(path.clone())
            .or_insert((*id, *exportable));
        tree.by_name
            .entry(name.to_lowercase())
            .or_default()
            .push(path.clone());
        tree.nodes.push((*id, path, *exportable));
    }
    Ok(tree)
}

#[derive(Default, Clone)]
struct Metadata {
    rating: u8,
    label: Option<String>,
    title: String,
    caption: String,
    creator: String,
    copyright: String,
    location: Option<Location>,
    keywords: Vec<String>,
}

fn read_metadata(
    conn: &Connection,
    tree: &KeywordTree,
    paths: &mut KeywordPaths,
    source: &mut ImportSource,
) -> Result<HashMap<i64, Metadata>, String> {
    let cols = table_columns(conn, "ZVARIANTMETADATA");
    let mut metadata = HashMap::new();
    if !cols.contains("zlayer") || !cols.contains("zbasic_rating") {
        source.warnings.push(
            "This Capture One version stores ratings, colour tags, captions and keywords differently; they were not imported"
                .to_string(),
        );
        return Ok(metadata);
    }
    let c = |name: &str| column_or_null(&cols, name);
    let sql = format!(
        "SELECT ZLAYER, ZBASIC_RATING, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {} FROM ZVARIANTMETADATA",
        c("ZCOLOR_TAG_INDEX"),
        c("ZSTATUS_TITLE"),
        c("ZCONTENT_DESCRIPTION"),
        c("ZCONTACT_CREATOR"),
        c("ZSTATUS_COPYRIGHTNOTICE"),
        c("ZIMAGE_LOCATION"),
        c("ZIMAGE_CITY"),
        c("ZIMAGE_STATE"),
        c("ZIMAGE_COUNTRY"),
        c("ZIMAGE_ISOCOUNTRYCODE"),
        c("ZCONTENT_KEYWORDS"),
    );
    query_rows(conn, &sql, |row| {
        let Some(layer) = value_i64(row.get_ref(0)?) else {
            return Ok(());
        };
        let text = |at: usize| -> rusqlite::Result<String> {
            Ok(value_text(row.get_ref(at)?).unwrap_or_default())
        };
        let location = Location {
            sublocation: text(7)?,
            city: text(8)?,
            state: text(9)?,
            country: text(10)?,
            country_code: text(11)?,
        };
        let mut keywords = Vec::new();
        for entry in text(12)?.split([',', '\n', '\r']) {
            if let Some(key) = tree.key(paths, &mut source.keywords, &tree.entry_path(entry))
                && !keywords.contains(&key)
            {
                keywords.push(key);
            }
        }
        metadata.insert(
            layer,
            Metadata {
                rating: value_i64(row.get_ref(1)?).map_or(0, |r| r.clamp(0, 5) as u8),
                label: value_i64(row.get_ref(2)?)
                    .and_then(|i| COLOUR_TAGS.get(usize::try_from(i).ok()?))
                    .filter(|name| !name.is_empty())
                    .map(|name| name.to_string()),
                title: text(3)?,
                caption: text(4)?,
                creator: text(5)?,
                copyright: text(6)?,
                location: (!location.is_empty()).then_some(location),
                keywords,
            },
        );
        Ok(())
    })?;
    Ok(metadata)
}

struct Variant {
    index: i64,
    id: i64,
    layers: [Option<i64>; 3],
}

#[derive(Default)]
struct Slots {
    variants: HashMap<i64, String>,
    primaries: HashMap<i64, String>,
}

fn read_variants(
    conn: &Connection,
    photos: &BTreeMap<i64, Photo>,
    places: &HashMap<i64, (String, String)>,
    metadata: &HashMap<i64, Metadata>,
    source: &mut ImportSource,
) -> Result<Slots, String> {
    let cols = table_columns(conn, "ZVARIANT");
    let mut by_image: HashMap<i64, Vec<Variant>> = HashMap::new();
    query_rows(
        conn,
        &format!(
            "SELECT Z_PK, ZIMAGE, {}, {}, {}, {} FROM ZVARIANT",
            column_or_null(&cols, "ZINDEX"),
            column_or_null(&cols, LAYERS[0]),
            column_or_null(&cols, LAYERS[1]),
            column_or_null(&cols, LAYERS[2])
        ),
        |row| {
            if let (Some(id), Some(image)) =
                (value_i64(row.get_ref(0)?), value_i64(row.get_ref(1)?))
            {
                let layers = [
                    value_i64(row.get_ref(3)?),
                    value_i64(row.get_ref(4)?),
                    value_i64(row.get_ref(5)?),
                ];
                let index = value_i64(row.get_ref(2)?).unwrap_or(id);
                by_image
                    .entry(image)
                    .or_default()
                    .push(Variant { index, id, layers });
            }
            Ok(())
        },
    )?;
    let mut slots = Slots::default();
    let mut trashed = 0usize;
    for (image, photo) in photos {
        let Some((root_key, rel_path)) = places.get(image) else {
            continue;
        };
        let mut variants = by_image.remove(image).unwrap_or_default();
        variants.sort_by_key(|v| (v.index, v.id));
        let keys: Vec<String> = if variants.is_empty() {
            vec![format!("i{}", image)]
        } else {
            variants.iter().map(|v| format!("v{}", v.id)).collect()
        };
        trashed += usize::from(photo.trashed) * keys.len();
        for (at, key) in keys.iter().enumerate() {
            let meta = variants
                .get(at)
                .and_then(|v| {
                    v.layers
                        .iter()
                        .flatten()
                        .find_map(|layer| metadata.get(layer))
                })
                .cloned()
                .unwrap_or_default();
            source.images.push(SourceImage {
                key: key.clone(),
                root_key: root_key.clone(),
                rel_path: rel_path.clone(),
                master_key: (at > 0).then(|| keys[0].clone()),
                capture_time: photo.capture_time.clone(),
                rating: meta.rating,
                pick: if photo.trashed { -1 } else { 0 },
                label: meta.label,
                title: meta.title,
                caption: meta.caption,
                creator: meta.creator,
                copyright: meta.copyright,
                location: meta.location,
                gps: photo.gps.clone(),
                keywords: meta.keywords,
                ..SourceImage::default()
            });
            if let Some(v) = variants.get(at) {
                slots.variants.insert(v.id, key.clone());
            }
        }
        slots.primaries.insert(*image, keys[0].clone());
    }
    if trashed > 0 {
        source.warnings.push(format!(
            "{} photos in Capture One's trash were imported as rejected",
            trashed
        ));
    }
    Ok(slots)
}

fn pairs(conn: &Connection, (tables, sql): (&[&str], &str)) -> Result<Vec<(i64, i64)>, String> {
    let mut out = Vec::new();
    if tables
        .iter()
        .any(|table| table_columns(conn, table).is_empty())
    {
        return Ok(out);
    }
    query_rows(conn, sql, |row| {
        if let (Some(a), Some(b)) = (value_i64(row.get_ref(0)?), value_i64(row.get_ref(1)?)) {
            out.push((a, b));
        }
        Ok(())
    })?;
    Ok(out)
}

fn members(conn: &Connection, slots: &Slots) -> Result<HashMap<i64, Vec<String>>, String> {
    let mut by_variant: HashMap<i64, Vec<String>> = HashMap::new();
    for (collection, variant) in pairs(conn, VARIANT_MEMBERS)? {
        if let Some(key) = slots.variants.get(&variant) {
            by_variant.entry(collection).or_default().push(key.clone());
        }
    }
    let mut by_image: HashMap<i64, Vec<String>> = HashMap::new();
    for query in IMAGE_MEMBERS {
        for (collection, image) in pairs(conn, query)? {
            if !by_variant.contains_key(&collection)
                && let Some(key) = slots.primaries.get(&image)
            {
                by_image.entry(collection).or_default().push(key.clone());
            }
        }
    }
    by_variant.extend(by_image);
    for list in by_variant.values_mut() {
        let mut seen = HashSet::new();
        list.retain(|key| seen.insert(key.clone()));
    }
    Ok(by_variant)
}

fn collection_kind(
    collection: &Collection,
    root: Option<i64>,
    system: &HashSet<i64>,
) -> Option<CollectionKind> {
    match collection.entity.as_str() {
        "AlbumCollection" => Some(CollectionKind::Manual),
        "SmartCollection" => Some(CollectionKind::Smart),
        "ProjectCollection" if Some(collection.id) != root => Some(CollectionKind::Set),
        "VirtualFolderCollection" if !system.contains(&collection.id) => Some(CollectionKind::Set),
        _ => None,
    }
}

fn add_collections(
    conn: &Connection,
    collections: &[Collection],
    root: Option<i64>,
    system: &HashSet<i64>,
    slots: &Slots,
    source: &mut ImportSource,
) -> Result<(), String> {
    let kinds: HashMap<i64, CollectionKind> = collections
        .iter()
        .filter_map(|c| collection_kind(c, root, system).map(|kind| (c.id, kind)))
        .collect();
    let parents: HashMap<i64, Option<i64>> = collections.iter().map(|c| (c.id, c.parent)).collect();
    let under_root = |collection: &Collection| {
        let mut parent = collection.parent;
        for _ in 0..=collections.len() {
            match parent {
                None => return root.is_none(),
                Some(p) if Some(p) == root => return true,
                Some(p) if kinds.get(&p) == Some(&CollectionKind::Set) => {
                    parent = parents.get(&p).copied().flatten();
                }
                Some(_) => return false,
            }
        }
        false
    };
    let mut members = members(conn, slots)?;
    for collection in collections {
        let (Some(kind), Some(name)) = (kinds.get(&collection.id), &collection.name) else {
            continue;
        };
        if !under_root(collection) {
            continue;
        }
        let rule = match (kind, &collection.criteria) {
            (CollectionKind::Smart, None) => continue,
            (CollectionKind::Smart, Some(criteria)) => {
                match smart_rule(criteria).and_then(|rule| smart::to_query(&rule)) {
                    Ok(query) => Some(query),
                    Err(reason) => {
                        source.warnings.push(format!(
                            "Smart album \"{}\" uses \"{}\", which has no equivalent; imported as an empty album",
                            name, reason
                        ));
                        None
                    }
                }
            }
            _ => None,
        };
        source.collections.push(SourceCollection {
            key: format!("c{}", collection.id),
            parent: collection
                .parent
                .filter(|p| Some(*p) != root)
                .map(|p| format!("c{}", p)),
            name: name.clone(),
            kind: *kind,
            rule,
            members: if *kind == CollectionKind::Manual {
                members.remove(&collection.id).unwrap_or_default()
            } else {
                Vec::new()
            },
        });
    }
    Ok(())
}

fn condition(key: &str, operator: &str, value: &str) -> Result<Rule, String> {
    let unknown = || match key.strip_prefix("IB_").and_then(|key| key.split_once('_')) {
        Some((_, field)) => field.replace('_', " ").to_lowercase(),
        None => key.to_string(),
    };
    let number = value.parse::<f64>().map_err(|_| unknown())?;
    let (criteria, operation, value) = match (key, operator) {
        ("IB_I_BASIC_RATING", _) => {
            let operation = match operator {
                "0" => "==",
                "1" => "!=",
                "2" => ">=",
                "3" => "<=",
                "4" => "<",
                "5" => ">",
                _ => return Err(unknown()),
            };
            ("rating", operation, Lua::Num(number))
        }
        ("IB_S_BASIC_URGENCY", "0" | "1") => {
            let colour = COLOUR_TAGS
                .get(number as usize)
                .filter(|_| number.fract() == 0.0 && number >= 0.0)
                .ok_or_else(unknown)?;
            let colour = if colour.is_empty() { "none" } else { colour };
            let operation = if operator == "0" { "==" } else { "!=" };
            ("labelColor", operation, Lua::Str(colour.to_string()))
        }
        _ => return Err(unknown()),
    };
    Ok(Rule::Criterion(Criterion {
        criteria: criteria.to_string(),
        operation: operation.to_string(),
        value,
        value2: Lua::Nil,
        units: None,
    }))
}

fn attribute(tag: &BytesStart, name: &str) -> Option<String> {
    tag.try_get_attribute(name)
        .ok()
        .flatten()
        .map(|a| a.value.trim().to_ascii_uppercase())
}

fn smart_rule(xml: &str) -> Result<Rule, String> {
    let mut reader = Reader::from_str(xml);
    let mut groups: Vec<(Combine, Vec<Rule>)> = Vec::new();
    let mut parts: Option<(bool, [String; 3])> = None;
    let mut field: Option<usize> = None;
    let mut result = None;
    loop {
        let event = reader.read_event().map_err(|e| e.to_string())?;
        if let Event::Start(tag) | Event::Empty(tag) = &event {
            match tag.local_name().as_ref() {
                "MatchOperator" => {
                    let combine = match attribute(tag, "Kind").as_deref() {
                        Some("AND") => Combine::All,
                        Some("OR") => Combine::Any,
                        kind => return Err(format!("a {} rule group", kind.unwrap_or_default())),
                    };
                    groups.push((combine, Vec::new()));
                }
                "Condition" => {
                    let enabled = attribute(tag, "Enabled").as_deref() != Some("NO");
                    parts = Some((enabled, Default::default()));
                }
                "Key" => field = Some(0),
                "Operator" => field = Some(1),
                "Criterion" => field = Some(2),
                _ => {}
            }
        }
        let closed = match &event {
            Event::End(tag) => Some(tag.local_name().as_ref().to_string()),
            Event::Empty(tag) => Some(tag.local_name().as_ref().to_string()),
            _ => None,
        };
        match closed.as_deref() {
            Some("MatchOperator") => {
                if let Some((combine, rules)) = groups.pop() {
                    let rule = Rule::Group { combine, rules };
                    match groups.last_mut() {
                        Some((_, parent)) => parent.push(rule),
                        None => result = Some(rule),
                    }
                }
            }
            Some("Condition") => {
                if let Some((true, [key, operator, value])) = parts.take() {
                    let rule = condition(key.trim(), operator.trim(), value.trim())?;
                    if let Some((_, rules)) = groups.last_mut() {
                        rules.push(rule);
                    }
                }
            }
            Some(_) => field = None,
            None => {}
        }
        match event {
            Event::Text(text) => {
                if let (Some(at), Some((_, values))) = (field, parts.as_mut()) {
                    values[at].push_str(&text.xml10_content());
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    result.ok_or_else(|| "an empty rule".to_string())
}

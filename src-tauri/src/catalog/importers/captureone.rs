use super::{
    CollectionKind, ImportSource, SourceApp, SourceCollection, SourceImage, SourceKeyword,
    SourceRoot, last_component, native_path, normalize_capture_time, normalize_label, open_copies,
    prune_implied_keywords, query_rows, sibling_with_suffix, table_columns, value_f64, value_i64,
    value_text,
};
use crate::catalog::index::roots::rel_under;
use chrono::{DateTime, Local};
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

const CORE_DATA_EPOCH: i64 = 978_307_200;
const COLOR_TAGS: [&str; 8] = [
    "", "Red", "Orange", "Yellow", "Green", "Blue", "Pink", "Purple",
];
const SESSION_ROOT: &str = "session";
const EXTENSIONS: [&str; 2] = ["cosessiondb", "cocatalogdb"];

const NAME_COLUMNS: [&str; 4] = ["ZDISPLAYNAME", "ZFILENAME", "ZIMAGEFILENAME", "ZNAME"];
const LOCATION_COLUMNS: [&str; 4] = ["ZIMAGELOCATION", "ZPATHLOCATION", "ZLOCATION", "ZFOLDER"];
const FULL_PATH_COLUMNS: [&str; 3] = ["ZFULLPATH", "ZIMAGEPATH", "ZPATH"];
const POSITION_COLUMNS: [&str; 4] = ["ZPOSITION", "ZVARIANTPOSITION", "ZVARIANTINDEX", "ZINDEX"];
const RATING_COLUMNS: [&str; 2] = ["ZRATING", "ZSTARRATING"];
const COLOR_COLUMNS: [&str; 4] = [
    "ZCOLORTAG",
    "ZCOLORTAGINDEX",
    "ZCOLORLABEL",
    "ZCOLORTAGNAME",
];
const TITLE_COLUMNS: [&str; 3] = ["ZTITLE", "ZHEADLINE", "ZIPTCTITLE"];
const CAPTION_COLUMNS: [&str; 3] = ["ZDESCRIPTION", "ZCAPTION", "ZIPTCDESCRIPTION"];
const CREATOR_COLUMNS: [&str; 3] = ["ZCREATOR", "ZBYLINE", "ZIPTCCREATOR"];
const COPYRIGHT_COLUMNS: [&str; 3] = ["ZCOPYRIGHT", "ZCOPYRIGHTNOTICE", "ZIPTCCOPYRIGHT"];
const CAPTURE_COLUMNS: [&str; 5] = [
    "ZCAPTUREDATE",
    "ZDATETIMEORIGINAL",
    "ZDATECAPTURED",
    "ZIMAGEDATE",
    "ZCREATIONDATE",
];
const RULE_COLUMNS: [&str; 5] = [
    "ZSEARCHCRITERIA",
    "ZSMARTALBUMDEFINITION",
    "ZRULES",
    "ZFILTER",
    "ZQUERY",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Variant,
    Image,
}

type TextField = fn(&mut SourceImage) -> &mut String;

struct Variants {
    index: HashMap<i64, usize>,
    of_image: HashMap<i64, Vec<usize>>,
}

impl Variants {
    fn targets(&self, owner: Owner, id: i64) -> Vec<usize> {
        match owner {
            Owner::Variant => self.index.get(&id).copied().into_iter().collect(),
            Owner::Image => self.of_image.get(&id).cloned().unwrap_or_default(),
        }
    }

    fn first(&self, owner: Owner, id: i64) -> Option<usize> {
        match owner {
            Owner::Variant => self.index.get(&id).copied(),
            Owner::Image => self.of_image.get(&id).and_then(|v| v.first().copied()),
        }
    }
}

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
    let stem = path.file_name().map(|n| n.to_string_lossy().to_lowercase());
    found
        .iter()
        .find(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()) == stem)
        .cloned()
        .or_else(|| found.into_iter().next())
}

pub fn is_locked(path: &Path) -> bool {
    locate(path).is_some_and(|db| {
        sibling_with_suffix(&db, ".lock").exists() || sibling_with_suffix(&db, "-wal").exists()
    })
}

pub fn read(path: &Path) -> Result<ImportSource, String> {
    let db = locate(path).ok_or_else(|| {
        format!(
            "No Capture One session or catalog database found at {}",
            path.display()
        )
    })?;
    let copy = open_copies(&[db.as_path()])?;
    let folder = db.parent().unwrap_or(Path::new(""));
    read_session(&copy.conns[0], folder)
}

fn first_column(columns: &HashSet<String>, candidates: &[&'static str]) -> Option<&'static str> {
    candidates
        .iter()
        .copied()
        .find(|c| columns.contains(&c.to_ascii_lowercase()))
}

fn core_data_time(value: ValueRef) -> Option<String> {
    match value {
        ValueRef::Integer(_) | ValueRef::Real(_) => {
            let seconds = value_f64(value)?;
            let utc = DateTime::from_timestamp(seconds.floor() as i64 + CORE_DATA_EPOCH, 0)?;
            Some(
                utc.with_timezone(&Local)
                    .format("%Y-%m-%dT%H:%M:%S")
                    .to_string(),
            )
        }
        other => value_text(other)
            .as_deref()
            .and_then(normalize_capture_time),
    }
}

fn color_label(value: ValueRef) -> Option<String> {
    match value {
        ValueRef::Integer(_) | ValueRef::Real(_) => {
            let index = value_i64(value)?;
            let name = COLOR_TAGS.get(usize::try_from(index).ok()?)?;
            normalize_label(name)
        }
        other => value_text(other).as_deref().and_then(normalize_label),
    }
}

fn is_absolute_text(text: &str) -> bool {
    let bytes = text.as_bytes();
    text.starts_with('/')
        || text.starts_with("\\\\")
        || (bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic())
}

fn join_text(base: &Path, rel: &str) -> PathBuf {
    let mut path = base.to_path_buf();
    for part in rel.split(['/', '\\']).filter(|p| !p.is_empty()) {
        path.push(part);
    }
    path
}

fn read_locations(conn: &Connection, session: &Path) -> Result<HashMap<i64, PathBuf>, String> {
    let mut folders = HashMap::new();
    let cols = table_columns(conn, "ZPATHLOCATION");
    if cols.is_empty() {
        return Ok(folders);
    }
    let pick = |names: &[&'static str]| {
        first_column(&cols, names).map_or("NULL".to_string(), |c| format!("\"{}\"", c))
    };
    let own_root = if cfg!(windows) {
        ["ZWINROOT", "ZMACROOT", "ZROOTPATH", "ZROOT"]
    } else {
        ["ZMACROOT", "ZWINROOT", "ZROOTPATH", "ZROOT"]
    };
    let sql = format!(
        "SELECT Z_PK, {}, {}, {} FROM ZPATHLOCATION",
        pick(&own_root),
        pick(&["ZRELATIVEPATH", "ZPATH", "ZFOLDERPATH"]),
        pick(&["ZISRELATIVE", "ZRELATIVE"])
    );
    query_rows(conn, &sql, |row| {
        let Some(id) = value_i64(row.get_ref(0)?) else {
            return Ok(());
        };
        let root = value_text(row.get_ref(1)?);
        let rel = value_text(row.get_ref(2)?).unwrap_or_default();
        let relative = value_i64(row.get_ref(3)?).map(|v| v != 0);
        let resolved = if is_absolute_text(&rel) {
            PathBuf::from(native_path(&rel))
        } else {
            match (&root, relative) {
                (Some(root), Some(false) | None) => join_text(Path::new(&native_path(root)), &rel),
                _ => join_text(session, &rel),
            }
        };
        let in_session = join_text(session, &rel);
        let folder = if !resolved.exists() && !is_absolute_text(&rel) && in_session.exists() {
            in_session
        } else {
            resolved
        };
        folders.insert(id, folder);
        Ok(())
    })?;
    Ok(folders)
}

struct Placed {
    root_key: String,
    rel_path: String,
    capture_time: Option<String>,
    trashed: bool,
}

fn place(
    source: &mut ImportSource,
    roots: &mut HashMap<String, String>,
    session: &Path,
    file: &Path,
) -> (String, String, bool) {
    if let Some(rel) = rel_under(session, file).filter(|rel| !rel.is_empty()) {
        let trashed = rel
            .split('/')
            .next()
            .is_some_and(|top| top.eq_ignore_ascii_case("Trash"));
        return (SESSION_ROOT.to_string(), rel, trashed);
    }
    let folder = file.parent().unwrap_or(Path::new(""));
    let folder_text = native_path(&folder.to_string_lossy());
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let key = match roots.get(&folder_text) {
        Some(key) => key.clone(),
        None => {
            let key = format!("dir{}", roots.len() + 1);
            roots.insert(folder_text.clone(), key.clone());
            source.roots.push(SourceRoot {
                key: key.clone(),
                name: last_component(&folder_text),
                path: folder_text,
            });
            key
        }
    };
    (key, name, false)
}

fn read_images(
    conn: &Connection,
    session: &Path,
    source: &mut ImportSource,
) -> Result<HashMap<i64, Placed>, String> {
    let cols = table_columns(conn, "ZIMAGE");
    let folders = read_locations(conn, session)?;
    let pick = |names: &[&'static str]| {
        first_column(&cols, names).map_or("NULL".to_string(), |c| format!("\"{}\"", c))
    };
    let sql = format!(
        "SELECT Z_PK, {}, {}, {}, {} FROM ZIMAGE ORDER BY Z_PK",
        pick(&LOCATION_COLUMNS),
        pick(&NAME_COLUMNS),
        pick(&FULL_PATH_COLUMNS),
        pick(&CAPTURE_COLUMNS)
    );
    let mut roots: HashMap<String, String> = HashMap::new();
    let mut images = HashMap::new();
    let mut unplaced = 0usize;
    query_rows(conn, &sql, |row| {
        let Some(id) = value_i64(row.get_ref(0)?) else {
            return Ok(());
        };
        let name = value_text(row.get_ref(2)?);
        let full = value_text(row.get_ref(3)?).filter(|p| is_absolute_text(p));
        let file = match (full, name) {
            (Some(full), _) => PathBuf::from(native_path(&full)),
            (None, Some(name)) => {
                let folder = value_i64(row.get_ref(1)?)
                    .and_then(|loc| folders.get(&loc).cloned())
                    .unwrap_or_else(|| session.to_path_buf());
                folder.join(name)
            }
            (None, None) => {
                unplaced += 1;
                return Ok(());
            }
        };
        let (root_key, rel_path, trashed) = place(source, &mut roots, session, &file);
        images.insert(
            id,
            Placed {
                root_key,
                rel_path,
                capture_time: core_data_time(row.get_ref(4)?),
                trashed,
            },
        );
        Ok(())
    })?;
    if unplaced > 0 {
        source.warnings.push(format!(
            "{} photos have no file name in the Capture One database and were skipped",
            unplaced
        ));
    }
    Ok(images)
}

fn read_variants(
    conn: &Connection,
    images: &HashMap<i64, Placed>,
    source: &mut ImportSource,
) -> Result<Variants, String> {
    let mut ordered: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
    let cols = table_columns(conn, "ZVARIANT");
    let by_variant = !cols.is_empty() && cols.contains("zimage");
    if by_variant {
        let position = first_column(&cols, &POSITION_COLUMNS)
            .map_or("Z_PK".to_string(), |c| format!("\"{}\"", c));
        query_rows(
            conn,
            &format!("SELECT Z_PK, ZIMAGE, {} FROM ZVARIANT", position),
            |row| {
                if let (Some(id), Some(image)) =
                    (value_i64(row.get_ref(0)?), value_i64(row.get_ref(1)?))
                    && images.contains_key(&image)
                {
                    let position = value_i64(row.get_ref(2)?).unwrap_or(id);
                    ordered.entry(image).or_default().push((position, id));
                }
                Ok(())
            },
        )?;
    }
    let mut image_ids: Vec<&i64> = images.keys().collect();
    image_ids.sort();
    let mut variants = Variants {
        index: HashMap::new(),
        of_image: HashMap::new(),
    };
    for image in image_ids {
        let placed = &images[image];
        let mut members = ordered.remove(image).unwrap_or_default();
        if members.is_empty() {
            members.push((0, -*image));
        }
        members.sort();
        let master = members[0].1;
        let key_of = |id: i64| {
            if id < 0 {
                format!("i{}", -id)
            } else {
                format!("v{}", id)
            }
        };
        for (_, id) in &members {
            let slot = source.images.len();
            source.images.push(SourceImage {
                key: key_of(*id),
                root_key: placed.root_key.clone(),
                rel_path: placed.rel_path.clone(),
                master_key: (*id != master).then(|| key_of(master)),
                capture_time: placed.capture_time.clone(),
                pick: if placed.trashed { -1 } else { 0 },
                ..SourceImage::default()
            });
            if *id > 0 {
                variants.index.insert(*id, slot);
            }
            variants.of_image.entry(*image).or_default().push(slot);
        }
    }
    Ok(variants)
}

fn attribute_sources(conn: &Connection) -> Vec<(&'static str, String, Owner, HashSet<String>)> {
    [
        ("ZVARIANTMETADATA", "ZVARIANT", Owner::Variant),
        ("ZVARIANT", "Z_PK", Owner::Variant),
        ("ZIMAGEMETADATA", "ZIMAGE", Owner::Image),
        ("ZIMAGE", "Z_PK", Owner::Image),
    ]
    .into_iter()
    .filter_map(|(table, key, owner)| {
        let cols = table_columns(conn, table);
        cols.contains(&key.to_ascii_lowercase())
            .then(|| (table, key.to_string(), owner, cols))
    })
    .collect()
}

fn read_attribute(
    conn: &Connection,
    sources: &[(&'static str, String, Owner, HashSet<String>)],
    candidates: &[&'static str],
    mut each: impl FnMut(Owner, i64, ValueRef),
) -> Result<(), String> {
    let Some((table, key, owner, column)) = sources.iter().find_map(|(table, key, owner, cols)| {
        first_column(cols, candidates).map(|c| (*table, key, *owner, c))
    }) else {
        return Ok(());
    };
    query_rows(
        conn,
        &format!(
            "SELECT \"{}\", \"{}\" FROM \"{}\" WHERE \"{}\" IS NOT NULL",
            key, column, table, column
        ),
        |row| {
            if let Some(id) = value_i64(row.get_ref(0)?) {
                each(owner, id, row.get_ref(1)?);
            }
            Ok(())
        },
    )
}

fn read_attributes(
    conn: &Connection,
    variants: &Variants,
    source: &mut ImportSource,
) -> Result<(), String> {
    let sources = attribute_sources(conn);
    let images = &mut source.images;
    read_attribute(conn, &sources, &RATING_COLUMNS, |owner, id, value| {
        let rating = value_f64(value).unwrap_or(0.0).round() as i64;
        for slot in variants.targets(owner, id) {
            if rating < 0 {
                images[slot].pick = -1;
            } else {
                images[slot].rating = rating.min(5) as u8;
            }
        }
    })?;
    let mut unusual: HashSet<usize> = HashSet::new();
    read_attribute(conn, &sources, &COLOR_COLUMNS, |owner, id, value| {
        if let Some(label) = color_label(value) {
            for slot in variants.targets(owner, id) {
                if !matches!(
                    label.as_str(),
                    "red" | "yellow" | "green" | "blue" | "purple"
                ) {
                    unusual.insert(slot);
                }
                images[slot].label = Some(label.clone());
            }
        }
    })?;
    let text_fields: [(&[&'static str], TextField); 4] = [
        (&TITLE_COLUMNS, |i| &mut i.title),
        (&CAPTION_COLUMNS, |i| &mut i.caption),
        (&CREATOR_COLUMNS, |i| &mut i.creator),
        (&COPYRIGHT_COLUMNS, |i| &mut i.copyright),
    ];
    for (candidates, field) in text_fields {
        read_attribute(conn, &sources, candidates, |owner, id, value| {
            if let Some(text) = value_text(value) {
                for slot in variants.targets(owner, id) {
                    *field(&mut images[slot]) = text.clone();
                }
            }
        })?;
    }
    let image_has_time = first_column(&table_columns(conn, "ZIMAGE"), &CAPTURE_COLUMNS).is_some();
    if !image_has_time {
        read_attribute(conn, &sources, &CAPTURE_COLUMNS, |owner, id, value| {
            if let Some(time) = core_data_time(value) {
                for slot in variants.targets(owner, id) {
                    images[slot].capture_time = Some(time.clone());
                }
            }
        })?;
    }
    if !unusual.is_empty() {
        source.warnings.push(format!(
            "{} photos have Capture One colour tags RapidRAW has no label for (orange, pink); they were kept as text",
            unusual.len()
        ));
    }
    let trashed = source.images.iter().filter(|i| i.pick < 0).count();
    if trashed > 0 {
        source.warnings.push(format!(
            "{} photos in the session Trash or marked rejected were imported as rejected",
            trashed
        ));
    }
    Ok(())
}

fn entity_suffix(column: &str, entity: &str) -> bool {
    let upper = column.to_ascii_uppercase();
    let Some(rest) = upper.strip_prefix('Z') else {
        return false;
    };
    let rest = rest.trim_start_matches('_');
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    rest == entity || rest.strip_suffix('S') == Some(entity)
}

fn links(
    conn: &Connection,
    left: &[(&str, Owner)],
    right: &[&str],
    skip: &[&str],
) -> Result<Vec<(Owner, i64, i64)>, String> {
    let mut tables: Vec<String> = Vec::new();
    query_rows(
        conn,
        "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
        |row| {
            if let Some(name) = value_text(row.get_ref(0)?) {
                tables.push(name);
            }
            Ok(())
        },
    )?;
    let mut out = Vec::new();
    for table in tables {
        if skip.iter().any(|s| s.eq_ignore_ascii_case(&table)) {
            continue;
        }
        let mut columns: Vec<String> = table_columns(conn, &table)
            .into_iter()
            .filter(|c| !matches!(c.as_str(), "z_pk" | "z_ent" | "z_opt"))
            .collect();
        columns.sort();
        let right_col = columns
            .iter()
            .find(|c| right.iter().any(|entity| entity_suffix(c, entity)));
        let left_col = left.iter().find_map(|(entity, owner)| {
            columns
                .iter()
                .find(|c| Some(*c) != right_col && entity_suffix(c, entity))
                .map(|c| (c, *owner))
        });
        let (Some(right_col), Some((left_col, owner))) = (right_col, left_col) else {
            continue;
        };
        query_rows(
            conn,
            &format!(
                "SELECT \"{}\", \"{}\" FROM \"{}\"",
                left_col, right_col, table
            ),
            |row| {
                if let (Some(a), Some(b)) = (value_i64(row.get_ref(0)?), value_i64(row.get_ref(1)?))
                {
                    out.push((owner, a, b));
                }
                Ok(())
            },
        )?;
    }
    Ok(out)
}

const ENTITY_TABLES: [&str; 7] = [
    "ZIMAGE",
    "ZVARIANT",
    "ZKEYWORD",
    "ZCOLLECTION",
    "ZPATHLOCATION",
    "ZVARIANTMETADATA",
    "ZIMAGEMETADATA",
];
const MEDIA: [(&str, Owner); 2] = [("VARIANT", Owner::Variant), ("IMAGE", Owner::Image)];

fn read_keywords(
    conn: &Connection,
    variants: &Variants,
    source: &mut ImportSource,
) -> Result<(), String> {
    let cols = table_columns(conn, "ZKEYWORD");
    let Some(name_col) = first_column(&cols, &["ZNAME", "ZKEYWORD", "ZTITLE"]) else {
        return Ok(());
    };
    let pick = |names: &[&'static str]| {
        first_column(&cols, names).map_or("NULL".to_string(), |c| format!("\"{}\"", c))
    };
    let mut known: HashSet<String> = HashSet::new();
    query_rows(
        conn,
        &format!(
            "SELECT Z_PK, \"{}\", {}, {} FROM ZKEYWORD ORDER BY Z_PK",
            name_col,
            pick(&["ZPARENT", "ZPARENTKEYWORD"]),
            pick(&["ZSYNONYMS", "ZSYNONYM"])
        ),
        |row| {
            let (Some(id), Some(name)) = (value_i64(row.get_ref(0)?), value_text(row.get_ref(1)?))
            else {
                return Ok(());
            };
            let synonyms = value_text(row.get_ref(3)?)
                .map(|s| {
                    s.split([',', ';', '\n'])
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let key = format!("k{}", id);
            known.insert(key.clone());
            source.keywords.push(SourceKeyword {
                key,
                parent: value_i64(row.get_ref(2)?)
                    .filter(|p| *p != id)
                    .map(|p| format!("k{}", p)),
                name,
                synonyms,
                ..SourceKeyword::default()
            });
            Ok(())
        },
    )?;
    for keyword in &mut source.keywords {
        if keyword.parent.as_ref().is_some_and(|p| !known.contains(p)) {
            keyword.parent = None;
        }
    }
    for (owner, media, keyword) in links(conn, &MEDIA, &["KEYWORD"], &ENTITY_TABLES)? {
        let key = format!("k{}", keyword);
        if !known.contains(&key) {
            continue;
        }
        for slot in variants.targets(owner, media) {
            source.images[slot].keywords.push(key.clone());
        }
    }
    let parent_of: HashMap<String, Option<String>> = source
        .keywords
        .iter()
        .map(|k| (k.key.clone(), k.parent.clone()))
        .collect();
    for image in &mut source.images {
        prune_implied_keywords(&mut image.keywords, &parent_of);
    }
    Ok(())
}

fn classify(name: &str) -> Option<CollectionKind> {
    let name = name.to_lowercase();
    if name.contains("smart") {
        Some(CollectionKind::Smart)
    } else if name.contains("group") || name.contains("project") {
        Some(CollectionKind::Set)
    } else if name.contains("album") {
        Some(CollectionKind::Manual)
    } else {
        None
    }
}

fn entity_names(conn: &Connection) -> HashMap<i64, String> {
    let mut names = HashMap::new();
    if table_columns(conn, "Z_PRIMARYKEY").contains("z_name") {
        let _ = query_rows(conn, "SELECT Z_ENT, Z_NAME FROM Z_PRIMARYKEY", |row| {
            if let (Some(ent), Some(name)) =
                (value_i64(row.get_ref(0)?), value_text(row.get_ref(1)?))
            {
                names.insert(ent, name);
            }
            Ok(())
        });
    }
    names
}

struct RawCollection {
    id: i64,
    name: String,
    parent: Option<i64>,
    typed: Option<Option<CollectionKind>>,
    has_rule: bool,
}

fn read_collections(
    conn: &Connection,
    variants: &Variants,
    source: &mut ImportSource,
) -> Result<(), String> {
    let cols = table_columns(conn, "ZCOLLECTION");
    if cols.is_empty() {
        return Ok(());
    }
    let pick = |names: &[&'static str]| {
        first_column(&cols, names).map_or("NULL".to_string(), |c| format!("\"{}\"", c))
    };
    let entities = entity_names(conn);
    let mut raw: Vec<RawCollection> = Vec::new();
    query_rows(
        conn,
        &format!(
            "SELECT Z_PK, {}, {}, {}, {}, {} FROM ZCOLLECTION ORDER BY Z_PK",
            pick(&["ZNAME", "ZTITLE"]),
            pick(&["ZPARENT", "ZPARENTCOLLECTION", "ZGROUP"]),
            pick(&["Z_ENT"]),
            pick(&["ZKIND", "ZTYPE", "ZCOLLECTIONTYPE"]),
            pick(&RULE_COLUMNS)
        ),
        |row| {
            let Some(id) = value_i64(row.get_ref(0)?) else {
                return Ok(());
            };
            let by_entity = value_i64(row.get_ref(3)?)
                .and_then(|ent| entities.get(&ent))
                .map(|name| classify(name));
            let by_kind = match row.get_ref(4)? {
                ValueRef::Text(_) => value_text(row.get_ref(4)?).map(|t| classify(&t)),
                _ => None,
            };
            raw.push(RawCollection {
                id,
                name: value_text(row.get_ref(1)?).unwrap_or_default(),
                parent: value_i64(row.get_ref(2)?).filter(|p| *p != id),
                typed: by_entity.or(by_kind),
                has_rule: value_text(row.get_ref(5)?).is_some(),
            });
            Ok(())
        },
    )?;
    let has_children: HashSet<i64> = raw.iter().filter_map(|c| c.parent).collect();
    let mut members: HashMap<i64, Vec<String>> = HashMap::new();
    for (owner, media, collection) in links(conn, &MEDIA, &["COLLECTION", "ALBUM"], &ENTITY_TABLES)?
    {
        if let Some(slot) = variants.first(owner, media) {
            let key = source.images[slot].key.clone();
            let list = members.entry(collection).or_default();
            if !list.contains(&key) {
                list.push(key);
            }
        }
    }
    let mut kinds: HashMap<i64, CollectionKind> = HashMap::new();
    let mut smart_skipped = 0usize;
    for collection in &raw {
        let kind = match collection.typed {
            Some(kind) => kind,
            None if has_children.contains(&collection.id) => Some(CollectionKind::Set),
            None if collection.has_rule => Some(CollectionKind::Smart),
            None if members.get(&collection.id).is_some_and(|m| !m.is_empty()) => {
                Some(CollectionKind::Manual)
            }
            None => None,
        };
        match kind {
            Some(CollectionKind::Smart) => smart_skipped += 1,
            Some(kind) if !collection.name.is_empty() => {
                kinds.insert(collection.id, kind);
            }
            _ => {}
        }
    }
    let parents: HashMap<i64, Option<i64>> = raw.iter().map(|c| (c.id, c.parent)).collect();
    for collection in &raw {
        let Some(kind) = kinds.get(&collection.id).copied() else {
            continue;
        };
        let mut parent = collection.parent;
        let mut guard = 0;
        while let Some(p) = parent {
            if kinds.get(&p) == Some(&CollectionKind::Set) {
                break;
            }
            guard += 1;
            if guard > raw.len() {
                parent = None;
                break;
            }
            parent = parents.get(&p).copied().flatten();
        }
        source.collections.push(SourceCollection {
            key: format!("c{}", collection.id),
            parent: parent.map(|p| format!("c{}", p)),
            name: collection.name.clone(),
            kind,
            rule: None,
            members: if kind == CollectionKind::Set {
                Vec::new()
            } else {
                members.remove(&collection.id).unwrap_or_default()
            },
        });
    }
    if smart_skipped > 0 {
        source.warnings.push(format!(
            "{} smart albums were not imported; Capture One's rules can't be read",
            smart_skipped
        ));
    }
    Ok(())
}

pub(crate) fn read_session(conn: &Connection, folder: &Path) -> Result<ImportSource, String> {
    if table_columns(conn, "ZIMAGE").is_empty() {
        return Err("Not a Capture One session or catalog (no ZIMAGE table)".to_string());
    }
    let session_text = native_path(&folder.to_string_lossy());
    let session = PathBuf::from(&session_text);
    let mut source = ImportSource {
        app: SourceApp::CaptureOne,
        ..ImportSource::default()
    };
    source.roots.push(SourceRoot {
        key: SESSION_ROOT.to_string(),
        name: last_component(&session_text),
        path: session_text,
    });
    let images = read_images(conn, &session, &mut source)?;
    let variants = read_variants(conn, &images, &mut source)?;
    read_attributes(conn, &variants, &mut source)?;
    read_keywords(conn, &variants, &mut source)?;
    read_collections(conn, &variants, &mut source)?;
    if !source.images.iter().any(|i| i.root_key == SESSION_ROOT) {
        source.roots.retain(|r| r.key != SESSION_ROOT);
    }
    Ok(source)
}

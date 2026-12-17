use super::{
    Gps, ImportSource, SourceApp, SourceImage, SourceKeyword, SourceRoot, column_or_null,
    last_component, native_path, normalize_capture_time, open_copies, prune_implied_keywords,
    query_rows, sibling_with_suffix, table_columns, value_f64, value_i64, value_text,
};
use chrono::{Duration, NaiveDate};
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use std::collections::{HashMap, HashSet};
use std::path::Path;

const LABELS: [&str; 5] = ["red", "yellow", "green", "blue", "purple"];
const DEFAULT_METADATA: [&str; 9] = [
    "Xmp.dc.creator",
    "Xmp.dc.publisher",
    "Xmp.dc.title",
    "Xmp.dc.description",
    "Xmp.dc.rights",
    "Xmp.acdsee.notes",
    "Xmp.darktable.version_name",
    "Xmp.darktable.image_id",
    "Xmp.xmpMM.PreservedFileName",
];
const TAG_CATEGORY: i64 = 1;
const TAG_PRIVATE: i64 = 2;
const IMAGE_REJECTED: i64 = 8;

pub fn is_locked(library: &Path) -> bool {
    sibling_with_suffix(library, ".lock").exists()
        || library.with_file_name("data.db.lock").exists()
}

pub fn read(library: &Path) -> Result<ImportSource, String> {
    let data = library.with_file_name("data.db");
    let copy = if data.is_file() {
        open_copies(&[library, data.as_path()])?
    } else {
        open_copies(&[library])?
    };
    read_databases(&copy.conns[0], copy.conns.get(1))
}

fn taken(value: ValueRef) -> Option<String> {
    match value {
        ValueRef::Integer(micros) if micros > 0 => {
            let base = NaiveDate::from_ymd_opt(1, 1, 1)?.and_hms_opt(0, 0, 0)?;
            let time = base.checked_add_signed(Duration::microseconds(micros))?;
            Some(time.format("%Y-%m-%dT%H:%M:%S").to_string())
        }
        other => value_text(other)
            .as_deref()
            .and_then(normalize_capture_time),
    }
}

pub(crate) fn read_databases(
    library: &Connection,
    data: Option<&Connection>,
) -> Result<ImportSource, String> {
    let image_cols = table_columns(library, "images");
    if image_cols.is_empty() || table_columns(library, "film_rolls").is_empty() {
        return Err("Not a darktable library (no images or film_rolls table)".to_string());
    }
    let mut source = ImportSource {
        app: SourceApp::Darktable,
        ..ImportSource::default()
    };

    query_rows(
        library,
        "SELECT id, folder FROM film_rolls ORDER BY id",
        |row| {
            let key = value_i64(row.get_ref(0)?).unwrap_or_default().to_string();
            let path = native_path(&value_text(row.get_ref(1)?).unwrap_or_default());
            let name = last_component(&path);
            source.roots.push(SourceRoot { key, path, name });
            Ok(())
        },
    )?;
    let root_keys: HashSet<String> = source.roots.iter().map(|r| r.key.clone()).collect();

    let c = |name: &str| column_or_null(&image_cols, name);
    let mut index: HashMap<i64, usize> = HashMap::new();
    let mut versions: HashMap<(String, String), Vec<(i64, i64)>> = HashMap::new();
    query_rows(
        library,
        &format!(
            "SELECT id, film_id, filename, {}, {}, {}, {}, {}, {} FROM images ORDER BY id",
            c("flags"),
            c("version"),
            c("datetime_taken"),
            c("longitude"),
            c("latitude"),
            c("altitude")
        ),
        |row| {
            let Some(id) = value_i64(row.get_ref(0)?) else {
                return Ok(());
            };
            let root_key = value_i64(row.get_ref(1)?).unwrap_or_default().to_string();
            if !root_keys.contains(&root_key) {
                return Ok(());
            }
            let filename = value_text(row.get_ref(2)?).unwrap_or_default();
            let flags = value_i64(row.get_ref(3)?).unwrap_or_default();
            let stars = flags & 7;
            let rejected = flags & IMAGE_REJECTED != 0 || stars == 6;
            let version = value_i64(row.get_ref(4)?).unwrap_or_default();
            let gps = match (value_f64(row.get_ref(7)?), value_f64(row.get_ref(6)?)) {
                (Some(lat), Some(lon)) => Some(Gps {
                    lat,
                    lon,
                    alt: value_f64(row.get_ref(8)?),
                }),
                _ => None,
            };
            versions
                .entry((root_key.clone(), filename.clone()))
                .or_default()
                .push((version, id));
            index.insert(id, source.images.len());
            source.images.push(SourceImage {
                key: id.to_string(),
                root_key,
                rel_path: filename,
                capture_time: taken(row.get_ref(5)?),
                rating: if rejected { 0 } else { stars.min(5) as u8 },
                pick: if rejected { -1 } else { 0 },
                gps,
                ..SourceImage::default()
            });
            Ok(())
        },
    )?;

    for mut members in versions.into_values() {
        if members.len() < 2 {
            continue;
        }
        members.sort();
        let master = members[0].1.to_string();
        for (_, id) in &members[1..] {
            source.images[index[id]].master_key = Some(master.clone());
        }
    }

    if !table_columns(library, "color_labels").is_empty() {
        let mut multiple: HashSet<i64> = HashSet::new();
        query_rows(
            library,
            "SELECT imgid, color FROM color_labels ORDER BY imgid, color",
            |row| {
                if let (Some(id), Some(color)) =
                    (value_i64(row.get_ref(0)?), value_i64(row.get_ref(1)?))
                    && let Some(&i) = index.get(&id)
                    && let Some(label) = LABELS.get(color as usize)
                {
                    if source.images[i].label.is_some() {
                        multiple.insert(id);
                    } else {
                        source.images[i].label = Some(label.to_string());
                    }
                }
                Ok(())
            },
        )?;
        if !multiple.is_empty() {
            source.warnings.push(format!(
                "{} photos have more than one colour label; the first was kept",
                multiple.len()
            ));
        }
    }

    let mut metadata_names: HashMap<i64, String> = DEFAULT_METADATA
        .iter()
        .enumerate()
        .map(|(k, name)| (k as i64, name.to_string()))
        .collect();
    if let Some(data) = data {
        let cols = table_columns(data, "meta_data");
        if cols.contains("key") && cols.contains("tagname") {
            metadata_names.clear();
            query_rows(data, "SELECT key, tagname FROM meta_data", |row| {
                if let (Some(key), Some(name)) =
                    (value_i64(row.get_ref(0)?), value_text(row.get_ref(1)?))
                {
                    metadata_names.insert(key, name);
                }
                Ok(())
            })?;
        }
    }
    if !table_columns(library, "meta_data").is_empty() {
        query_rows(library, "SELECT id, key, value FROM meta_data", |row| {
            let (Some(id), Some(key)) = (value_i64(row.get_ref(0)?), value_i64(row.get_ref(1)?))
            else {
                return Ok(());
            };
            let (Some(&i), Some(value)) = (index.get(&id), value_text(row.get_ref(2)?)) else {
                return Ok(());
            };
            let image = &mut source.images[i];
            match metadata_names.get(&key).map(String::as_str) {
                Some("Xmp.dc.title") => image.title = value,
                Some("Xmp.dc.description") => image.caption = value,
                Some("Xmp.dc.creator") => image.creator = value,
                Some("Xmp.dc.rights") => image.copyright = value,
                Some("Xmp.darktable.version_name") => image.copy_name = Some(value),
                _ => {}
            }
            Ok(())
        })?;
    }

    match data {
        Some(data) if !table_columns(data, "tags").is_empty() => {
            read_tags(library, data, &mut source, &index)?
        }
        _ => source.warnings.push(
            "darktable's data.db was not found next to library.db; tags were not imported"
                .to_string(),
        ),
    }
    Ok(source)
}

fn read_tags(
    library: &Connection,
    data: &Connection,
    source: &mut ImportSource,
    index: &HashMap<i64, usize>,
) -> Result<(), String> {
    let cols = table_columns(data, "tags");
    let mut by_name: HashMap<String, (i64, Vec<String>, i64)> = HashMap::new();
    let mut names: Vec<(i64, String)> = Vec::new();
    query_rows(
        data,
        &format!(
            "SELECT id, name, {}, {} FROM tags ORDER BY id",
            column_or_null(&cols, "synonyms"),
            column_or_null(&cols, "flags")
        ),
        |row| {
            let (Some(id), Some(name)) = (value_i64(row.get_ref(0)?), value_text(row.get_ref(1)?))
            else {
                return Ok(());
            };
            if name.starts_with("darktable|") || name == "darktable" {
                return Ok(());
            }
            let segments: Vec<&str> = name
                .split('|')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if segments.is_empty() {
                return Ok(());
            }
            let path = segments.join("|");
            let synonyms = value_text(row.get_ref(2)?)
                .map(|s| {
                    s.split(',')
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let flags = value_i64(row.get_ref(3)?).unwrap_or_default();
            by_name.entry(path.clone()).or_insert((id, synonyms, flags));
            names.push((id, path));
            Ok(())
        },
    )?;

    let mut keys: HashMap<String, String> = HashMap::new();
    let mut tag_keys: HashMap<i64, String> = HashMap::new();
    for (id, path) in &names {
        let segments: Vec<&str> = path.split('|').collect();
        let mut parent: Option<String> = None;
        for depth in 1..=segments.len() {
            let prefix = segments[..depth].join("|");
            let key = match keys.get(&prefix) {
                Some(key) => key.clone(),
                None => {
                    let row = by_name.get(&prefix);
                    let key = match row {
                        Some((row_id, _, _)) => format!("t{}", row_id),
                        None => format!("p:{}", prefix),
                    };
                    let (synonyms, flags) =
                        row.map(|(_, s, f)| (s.clone(), *f)).unwrap_or_default();
                    source.keywords.push(SourceKeyword {
                        key: key.clone(),
                        parent: parent.clone(),
                        name: segments[depth - 1].to_string(),
                        synonyms,
                        container: flags & TAG_CATEGORY != 0,
                        private: flags & TAG_PRIVATE != 0,
                        ..SourceKeyword::default()
                    });
                    keys.insert(prefix, key.clone());
                    key
                }
            };
            parent = Some(key);
        }
        if let Some(key) = parent {
            tag_keys.insert(*id, key);
        }
    }

    if !table_columns(library, "tagged_images").is_empty() {
        query_rows(
            library,
            "SELECT imgid, tagid FROM tagged_images ORDER BY imgid, tagid",
            |row| {
                if let (Some(&i), Some(key)) = (
                    value_i64(row.get_ref(0)?).and_then(|id| index.get(&id)),
                    value_i64(row.get_ref(1)?).and_then(|t| tag_keys.get(&t)),
                ) {
                    source.images[i].keywords.push(key.clone());
                }
                Ok(())
            },
        )?;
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

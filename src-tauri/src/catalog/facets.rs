use super::index::{self, rows};
use super::keywords::{text, unavailable};
use super::query::{self, QueryScope};
use crate::library::albums;
use crate::library::listing::{ImageFile, album_images, library_images};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use tauri::AppHandle;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const RECENTLY_ADDED_DAYS: u32 = 30;
const RECENTLY_EDITED_DAYS: u32 = 7;
const COMPLETIONS: usize = 20;
const LIBRARY_ROWS: &str = "FROM images i JOIN files f ON f.file_id = i.file_id
  JOIN dirs d ON d.dir_id = f.dir_id JOIN roots r ON r.root_id = d.root_id WHERE r.kind = 'library'";
const DATED: &str = "length(i.capture_time) >= 10";
const WITH_CAMERA: &str = "(i.make IS NOT NULL OR i.model IS NOT NULL)";
const WITH_LENS: &str = "i.lens IS NOT NULL";
const WITH_PLACE: &str = "(i.country IS NOT NULL OR i.city IS NOT NULL)";
const FACET_KINDS: [(&str, &str); 5] = [
    ("dates", DATED),
    ("cameras", WITH_CAMERA),
    ("lenses", WITH_LENS),
    ("places", WITH_PLACE),
    ("types", "1"),
];

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LibraryView {
    pub kind: String,
    pub id: Option<String>,
    pub days: Option<u32>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryCounts {
    pub all: u64,
    pub recently_added: u64,
    pub recently_edited: u64,
    pub quick: u64,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Facet {
    pub label: String,
    pub query: String,
    pub count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<Facet>>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Completion {
    pub value: String,
    pub detail: String,
}

fn since(days: u32) -> i64 {
    rows::now_ms() - i64::from(days) * DAY_MS
}

fn library_scope() -> QueryScope {
    QueryScope {
        library: Some(true),
        ..Default::default()
    }
}

fn read<T>(work: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, String> {
    let index = index::get().ok_or_else(unavailable)?;
    index::barrier();
    index.read(work).map_err(text)
}

pub fn search(query: &str) -> Result<Vec<String>, String> {
    read(|conn| query::search(conn, query, &library_scope()))
}

fn view_paths(view: &LibraryView, app_handle: &AppHandle) -> Result<Vec<String>, String> {
    match view.kind.as_str() {
        "recentlyAdded" => search(&format!("added:{}d", RECENTLY_ADDED_DAYS)),
        "recentlyEdited" => search(&format!(
            "edited:{}d",
            view.days.unwrap_or(RECENTLY_EDITED_DAYS)
        )),
        "album" => match &view.id {
            Some(id) => albums::album_paths(app_handle, id),
            None => Ok(Vec::new()),
        },
        _ => Ok(Vec::new()),
    }
}

#[tauri::command]
pub async fn library_list(
    view: LibraryView,
    app_handle: AppHandle,
) -> Result<Vec<ImageFile>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if view.kind == "all" {
            return library_images();
        }
        let paths = view_paths(&view, &app_handle)?;
        Ok(album_images(paths))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn counts(conn: &Connection) -> rusqlite::Result<LibraryCounts> {
    conn.query_row(
        &format!(
            "SELECT count(*), coalesce(sum(i.added_at >= ?1), 0),
               coalesce(sum(i.edited = 1 AND i.edited_at >= ?2), 0) {LIBRARY_ROWS}"
        ),
        params![
            since(RECENTLY_ADDED_DAYS),
            format!("{:013}", since(RECENTLY_EDITED_DAYS).max(0))
        ],
        |row| {
            Ok(LibraryCounts {
                all: row.get::<_, i64>(0)? as u64,
                recently_added: row.get::<_, i64>(1)? as u64,
                recently_edited: row.get::<_, i64>(2)? as u64,
                quick: 0,
            })
        },
    )
}

#[tauri::command]
pub async fn library_counts(app_handle: AppHandle) -> Result<LibraryCounts, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut counts = read(counts)?;
        counts.quick = albums::quick_count(&app_handle) as u64;
        Ok(counts)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn term(field: &str, value: &str) -> String {
    format!("{}:\"{}\"", field, value.replace('"', ""))
}

fn exact(field: &str, value: &str, all: &[String]) -> String {
    let lower = value.to_lowercase();
    let mut query = term(field, value);
    for other in all {
        if other.len() > value.len() && other.to_lowercase().contains(&lower) {
            query.push_str(" -");
            query.push_str(&term(field, other));
        }
    }
    query
}

fn facet(
    label: impl Into<String>,
    query: String,
    count: u64,
    children: Option<Vec<Facet>>,
) -> Facet {
    Facet {
        label: label.into(),
        query,
        count,
        children,
    }
}

fn grouped<T>(
    conn: &Connection,
    sql: &str,
    map: impl FnMut(&rusqlite::Row) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    conn.prepare(sql)?.query_map([], map)?.collect()
}

fn dates(conn: &Connection) -> rusqlite::Result<Vec<Facet>> {
    let days: Vec<(String, u64)> = grouped(
        conn,
        &format!(
            "SELECT substr(i.capture_time, 1, 10), count(*) {LIBRARY_ROWS} AND {DATED} GROUP BY 1"
        ),
        |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)),
    )?;
    let mut years: BTreeMap<String, BTreeMap<String, Vec<(String, u64)>>> = BTreeMap::new();
    for (day, count) in days {
        if !day.is_ascii() {
            continue;
        }
        years
            .entry(day[..4].to_string())
            .or_default()
            .entry(day[..7].to_string())
            .or_default()
            .push((day, count));
    }
    Ok(years
        .into_iter()
        .rev()
        .map(|(year, months)| {
            let months: Vec<Facet> = months
                .into_iter()
                .rev()
                .map(|(month, mut days)| {
                    days.sort_by(|a, b| b.0.cmp(&a.0));
                    let days: Vec<Facet> = days
                        .into_iter()
                        .map(|(day, count)| {
                            facet(day.clone(), format!("taken:{}", day), count, None)
                        })
                        .collect();
                    let total = days.iter().map(|d| d.count).sum();
                    facet(month.clone(), format!("taken:{}", month), total, Some(days))
                })
                .collect();
            let total = months.iter().map(|m| m.count).sum();
            facet(year.clone(), format!("taken:{}", year), total, Some(months))
        })
        .collect())
}

fn body_label(make: &str, model: &str) -> String {
    if make.is_empty() || model.to_lowercase().starts_with(&make.to_lowercase()) {
        model.to_string()
    } else if model.is_empty() {
        make.to_string()
    } else {
        format!("{} {}", make, model)
    }
}

fn cameras(conn: &Connection) -> rusqlite::Result<Vec<Facet>> {
    let bodies: Vec<(String, String, u64)> = grouped(
        conn,
        &format!(
            "SELECT coalesce(i.make, ''), coalesce(i.model, ''), count(*) {LIBRARY_ROWS}
             AND {WITH_CAMERA} GROUP BY 1, 2"
        ),
        |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? as u64)),
    )?;
    let values: Vec<String> = bodies
        .iter()
        .map(|(make, model, _)| format!("{} {}", make, model).trim().to_string())
        .collect();
    let mut out: Vec<Facet> = bodies
        .iter()
        .zip(&values)
        .map(|((make, model, count), value)| {
            facet(
                body_label(make, model),
                exact("camera", value, &values),
                *count,
                None,
            )
        })
        .collect();
    out.sort_by_key(|f| f.label.to_lowercase());
    Ok(out)
}

fn lenses(conn: &Connection) -> rusqlite::Result<Vec<Facet>> {
    let lenses: Vec<(String, u64)> = grouped(
        conn,
        &format!("SELECT i.lens, count(*) {LIBRARY_ROWS} AND {WITH_LENS} GROUP BY 1"),
        |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)),
    )?;
    let values: Vec<String> = lenses.iter().map(|(lens, _)| lens.clone()).collect();
    let mut out: Vec<Facet> = lenses
        .iter()
        .map(|(lens, count)| facet(lens.clone(), exact("lens", lens, &values), *count, None))
        .collect();
    out.sort_by_key(|f| f.label.to_lowercase());
    Ok(out)
}

fn places(conn: &Connection) -> rusqlite::Result<Vec<Facet>> {
    let rows: Vec<(String, String, u64)> = grouped(
        conn,
        &format!(
            "SELECT coalesce(i.country, ''), coalesce(i.city, ''), count(*) {LIBRARY_ROWS}
             AND {WITH_PLACE} GROUP BY 1, 2"
        ),
        |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? as u64)),
    )?;
    let mut countries: BTreeMap<String, (u64, Vec<Facet>)> = BTreeMap::new();
    let mut out = Vec::new();
    for (country, city, count) in rows {
        if country.is_empty() {
            out.push(facet(
                city.clone(),
                format!("{} country:none", term("city", &city)),
                count,
                None,
            ));
            continue;
        }
        let entry = countries.entry(country.clone()).or_default();
        entry.0 += count;
        if !city.is_empty() {
            entry.1.push(facet(
                city.clone(),
                format!("{} {}", term("country", &country), term("city", &city)),
                count,
                None,
            ));
        }
    }
    for (country, (count, mut cities)) in countries {
        cities.sort_by_key(|f| f.label.to_lowercase());
        out.push(facet(
            country.clone(),
            term("country", &country),
            count,
            (!cities.is_empty()).then_some(cities),
        ));
    }
    out.sort_by_key(|f| f.label.to_lowercase());
    Ok(out)
}

fn types(conn: &Connection) -> rusqlite::Result<Vec<Facet>> {
    let rows: Vec<(String, String, u64)> = grouped(
        conn,
        &format!("SELECT i.kind, i.ext, count(*) {LIBRARY_ROWS} GROUP BY 1, 2"),
        |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? as u64)),
    )?;
    let mut kinds: BTreeMap<String, Vec<Facet>> = BTreeMap::new();
    for (kind, ext, count) in rows {
        let children = kinds.entry(kind).or_default();
        if !ext.is_empty() {
            children.push(facet(
                ext.to_uppercase(),
                format!("ext:{}", ext),
                count,
                None,
            ));
        }
    }
    Ok(kinds
        .into_iter()
        .map(|(kind, mut children)| {
            children.sort_by(|a, b| a.label.cmp(&b.label));
            let count = children.iter().map(|c| c.count).sum();
            facet(
                kind.clone(),
                format!("type:{}", kind),
                count,
                Some(children),
            )
        })
        .collect())
}

fn facets(conn: &Connection, kind: &str) -> rusqlite::Result<Vec<Facet>> {
    match kind {
        "dates" => dates(conn),
        "cameras" => cameras(conn),
        "lenses" => lenses(conn),
        "places" => places(conn),
        "types" => types(conn),
        _ => Ok(Vec::new()),
    }
}

#[tauri::command]
pub async fn library_facets(kind: String) -> Result<Vec<Facet>, String> {
    tauri::async_runtime::spawn_blocking(move || read(|conn| facets(conn, &kind)))
        .await
        .map_err(|e| e.to_string())?
}

fn facet_kinds(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let checks: Vec<String> = FACET_KINDS
        .iter()
        .map(|(_, filter)| format!("EXISTS(SELECT 1 {LIBRARY_ROWS} AND {filter})"))
        .collect();
    conn.query_row(&format!("SELECT {}", checks.join(", ")), [], |row| {
        let mut kinds = Vec::new();
        for (index, (kind, _)) in FACET_KINDS.iter().enumerate() {
            if row.get::<_, bool>(index)? {
                kinds.push(kind.to_string());
            }
        }
        Ok(kinds)
    })
}

#[tauri::command]
pub async fn library_facet_kinds() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(|| read(facet_kinds))
        .await
        .map_err(|e| e.to_string())?
}

struct Candidate {
    value: String,
    detail: String,
    keys: Vec<String>,
}

fn candidate(value: String, detail: String, extra: &[&str]) -> Candidate {
    let mut keys = vec![value.to_lowercase()];
    keys.extend(
        extra
            .iter()
            .filter(|k| !k.is_empty())
            .map(|k| k.to_lowercase()),
    );
    Candidate {
        value,
        detail,
        keys,
    }
}

fn distinct(conn: &Connection, sql: &str) -> rusqlite::Result<Vec<(String, String)>> {
    grouped(conn, sql, |row| {
        Ok((
            row.get::<_, Option<String>>(0)?.unwrap_or_default(),
            row.get::<_, Option<String>>(1)?.unwrap_or_default(),
        ))
    })
}

fn keyword_candidates(
    conn: &Connection,
    stored: Vec<Vec<String>>,
) -> rusqlite::Result<Vec<Candidate>> {
    let mut paths: BTreeSet<Vec<String>> = BTreeSet::new();
    for (text, _) in distinct(
        conn,
        "SELECT DISTINCT keywords, NULL FROM images WHERE keywords IS NOT NULL",
    )? {
        paths.extend(rows::decode_paths(Some(&text)));
    }
    paths.extend(stored);
    Ok(paths
        .into_iter()
        .filter_map(|mut path| {
            let leaf = path.pop().filter(|leaf| !leaf.is_empty())?;
            Some(candidate(leaf, path.join(" › "), &[]))
        })
        .collect())
}

fn candidates(
    conn: &Connection,
    stored: Vec<Vec<String>>,
    field: &str,
) -> rusqlite::Result<Vec<Candidate>> {
    let cities = || -> rusqlite::Result<Vec<Candidate>> {
        Ok(distinct(
            conn,
            "SELECT DISTINCT city, country FROM images WHERE city IS NOT NULL",
        )?
        .into_iter()
        .map(|(city, country)| candidate(city, country, &[]))
        .collect())
    };
    let countries = || -> rusqlite::Result<Vec<Candidate>> {
        Ok(distinct(
            conn,
            "SELECT DISTINCT country, NULL FROM images WHERE country IS NOT NULL",
        )?
        .into_iter()
        .map(|(country, _)| candidate(country, String::new(), &[]))
        .collect())
    };
    let extensions = || -> rusqlite::Result<Vec<Candidate>> {
        Ok(distinct(
            conn,
            "SELECT DISTINCT ext, kind FROM images WHERE ext != ''",
        )?
        .into_iter()
        .map(|(ext, kind)| candidate(ext, kind, &[]))
        .collect())
    };
    Ok(match field {
        "kw" | "keyword" | "tag" => keyword_candidates(conn, stored)?,
        "camera" | "make" | "model" => distinct(
            conn,
            "SELECT DISTINCT make, model FROM images WHERE make IS NOT NULL OR model IS NOT NULL",
        )?
        .into_iter()
        .map(|(make, model)| {
            let label = body_label(&make, &model);
            let value = if model.is_empty() {
                make.clone()
            } else {
                model.clone()
            };
            let detail = if label == value {
                String::new()
            } else {
                make.clone()
            };
            candidate(value, detail, &[&make, &label])
        })
        .collect(),
        "lens" => distinct(
            conn,
            "SELECT DISTINCT lens, NULL FROM images WHERE lens IS NOT NULL",
        )?
        .into_iter()
        .map(|(lens, _)| candidate(lens, String::new(), &[]))
        .collect(),
        "city" => cities()?,
        "country" => countries()?,
        "place" => {
            let mut all = cities()?;
            all.extend(countries()?);
            all
        }
        "ext" => extensions()?,
        "type" => {
            let mut all: Vec<Candidate> = ["raw", "jpeg", "photo", "video", "audio", "project"]
                .into_iter()
                .map(|kind| candidate(kind.to_string(), String::new(), &[]))
                .collect();
            all.extend(extensions()?);
            all
        }
        _ => Vec::new(),
    })
}

fn complete(
    conn: &Connection,
    stored: Vec<Vec<String>>,
    field: &str,
    prefix: &str,
) -> rusqlite::Result<Vec<Completion>> {
    let needle = prefix.trim().trim_matches('"').to_lowercase();
    let mut tiers: [BTreeSet<Completion>; 2] = [BTreeSet::new(), BTreeSet::new()];
    for item in candidates(conn, stored, &field.to_lowercase())? {
        let tier = if item.keys.iter().any(|key| key.starts_with(&needle)) {
            0
        } else if item.keys.iter().any(|key| key.contains(&needle)) {
            1
        } else {
            continue;
        };
        tiers[tier].insert(Completion {
            value: item.value,
            detail: item.detail,
        });
    }
    let [first, second] = tiers;
    let second: Vec<Completion> = second.difference(&first).cloned().collect();
    let mut out: Vec<Completion> = first.into_iter().chain(second).collect();
    out.truncate(COMPLETIONS);
    Ok(out)
}

#[tauri::command]
pub async fn library_complete(field: String, prefix: String) -> Result<Vec<Completion>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let stored = crate::catalog::keywords::stored_paths();
        read(|conn| complete(conn, stored, &field, &prefix))
    })
    .await
    .map_err(|e| e.to_string())?
}

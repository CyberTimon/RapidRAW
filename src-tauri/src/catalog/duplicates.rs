use crate::catalog::index;
use crate::catalog::query::{Fragment, LIBRARY_DIRS, QueryScope};
use crate::catalog::query::{rowid_paths, scope_fragment};
use rusqlite::Connection;
use rusqlite::types::Value;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

const SPECIFIC_KEY: &str = "(i.capture_key GLOB '*|*|*|*.*|*' OR i.capture_key NOT GLOB '*|')";

const SCHEMA: &str = "
CREATE INDEX IF NOT EXISTS images_capture_key ON images (capture_key);
";

pub fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA)
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Fingerprint,
    Capture,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DuplicateGroup {
    pub reason: Reason,
    pub paths: Vec<String>,
}

fn in_scope(conn: &Connection, scope: Option<&Fragment>) -> rusqlite::Result<Option<HashSet<i64>>> {
    let Some((scope, params)) = scope else {
        return Ok(None);
    };
    let mut statement = conn.prepare(&format!(
        "SELECT i.rowid FROM images i JOIN files f ON f.file_id = i.file_id WHERE {scope}"
    ))?;
    let rowids = statement.query_map(rusqlite::params_from_iter(params), |row| {
        row.get::<_, i64>(0)
    })?;
    rowids.collect::<rusqlite::Result<HashSet<i64>>>().map(Some)
}

fn grouped(rows: Vec<(String, i64)>) -> Vec<Vec<i64>> {
    let mut groups: Vec<Vec<i64>> = Vec::new();
    let mut last: Option<String> = None;
    for (key, rowid) in rows {
        if last.as_ref() == Some(&key)
            && let Some(group) = groups.last_mut()
        {
            group.push(rowid);
        } else {
            groups.push(vec![rowid]);
            last = Some(key);
        }
    }
    groups.retain(|group| group.len() > 1);
    groups
}

pub fn exact_groups(
    conn: &Connection,
    scope: Option<&Fragment>,
) -> rusqlite::Result<Vec<(Reason, Vec<i64>)>> {
    let wanted = in_scope(conn, scope)?;
    let touches = |group: &Vec<i64>| {
        wanted
            .as_ref()
            .is_none_or(|wanted| group.iter().any(|rowid| wanted.contains(rowid)))
    };
    let candidate = |rowid: i64, library: bool| {
        library
            || wanted
                .as_ref()
                .is_some_and(|wanted| wanted.contains(&rowid))
    };
    let by_fp: Vec<(String, i64, bool)> = conn
        .prepare(&format!(
            "SELECT f.fp, i.rowid, f.dir_id IN ({LIBRARY_DIRS}) FROM images i
             JOIN files f ON f.file_id = i.file_id
             WHERE i.copy_tag = '' AND f.fp_weak = 0 AND f.fp IN (
               SELECT g.fp FROM files g JOIN images h ON h.file_id = g.file_id
               WHERE g.fp IS NOT NULL AND g.fp_weak = 0 AND h.copy_tag = ''
               GROUP BY g.fp HAVING count(*) > 1)
             ORDER BY f.fp, i.rowid"
        ))?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let by_fp = by_fp
        .into_iter()
        .filter(|(_, rowid, library)| candidate(*rowid, *library))
        .map(|(fp, rowid, _)| (fp, rowid))
        .collect();
    let mut groups: Vec<(Reason, Vec<i64>)> = grouped(by_fp)
        .into_iter()
        .filter(touches)
        .map(|group| (Reason::Fingerprint, group))
        .collect();
    let by_capture: Vec<(String, i64, Option<String>, bool)> = conn
        .prepare(&format!(
            "SELECT i.capture_key || '|' || i.ext || '|' || coalesce(i.width, '') || 'x'
               || coalesce(i.height, ''), i.rowid, f.fp, f.dir_id IN ({LIBRARY_DIRS}) FROM images i
             JOIN files f ON f.file_id = i.file_id
             WHERE i.copy_tag = '' AND {SPECIFIC_KEY} AND i.capture_key IN (
               SELECT capture_key FROM images WHERE copy_tag = '' AND capture_key IS NOT NULL
               GROUP BY capture_key HAVING count(*) > 1)
             ORDER BY 1, i.rowid"
        ))?
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let by_capture: Vec<(String, i64, Option<String>)> = by_capture
        .into_iter()
        .filter(|(_, rowid, _, library)| candidate(*rowid, *library))
        .map(|(key, rowid, fp, _)| (key, rowid, fp))
        .collect();
    let capture_fps: HashMap<i64, Option<String>> = by_capture
        .iter()
        .map(|(_, rowid, fp)| (*rowid, fp.clone()))
        .collect();
    for group in grouped(
        by_capture
            .into_iter()
            .map(|(key, rowid, _)| (key, rowid))
            .collect(),
    ) {
        let distinct: HashSet<Option<&String>> = group
            .iter()
            .map(|rowid| capture_fps.get(rowid).and_then(Option::as_ref))
            .collect();
        if distinct.len() > 1 && touches(&group) {
            groups.push((Reason::Capture, group));
        }
    }
    Ok(groups)
}

fn never() -> Option<(String, Vec<Value>)> {
    Some(("0".to_string(), Vec::new()))
}

pub fn dup_filter(value: &str) -> Option<(String, Vec<Value>)> {
    let duplicate = format!(
        "(i.copy_tag = '' AND f.fp IS NOT NULL AND f.fp_weak = 0 AND EXISTS (
           SELECT 1 FROM files g JOIN images h ON h.file_id = g.file_id WHERE g.fp = f.fp
             AND g.fp_weak = 0 AND g.file_id != f.file_id AND h.copy_tag = ''
             AND (g.dir_id IN ({LIBRARY_DIRS}) OR f.dir_id NOT IN ({LIBRARY_DIRS}))))"
    );
    match value.trim() {
        "yes" | "true" | "1" => Some((duplicate, Vec::new())),
        "no" | "false" | "0" => Some((format!("NOT {duplicate}"), Vec::new())),
        _ => never(),
    }
}

fn read<T>(work: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, String> {
    let index = index::get().ok_or_else(|| "The library is not available".to_string())?;
    index.read(work).map_err(text)
}

fn paths_of(groups: Vec<(Reason, Vec<i64>)>) -> Result<Vec<DuplicateGroup>, String> {
    let rowids: Vec<i64> = groups.iter().flat_map(|(_, g)| g.iter().copied()).collect();
    let paths = read(|conn| rowid_paths(conn, &rowids))?;
    Ok(groups
        .into_iter()
        .map(|(reason, group)| DuplicateGroup {
            reason,
            paths: group
                .iter()
                .filter_map(|rowid| paths.get(rowid).cloned())
                .collect(),
        })
        .filter(|group| group.paths.len() > 1)
        .collect())
}

#[tauri::command]
pub async fn duplicates_find(scope: Option<QueryScope>) -> Result<Vec<DuplicateGroup>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        index::barrier();
        let groups = read(|conn| {
            let scope = scope_fragment(conn, scope.as_ref())?;
            exact_groups(conn, scope.as_ref())
        })?;
        paths_of(groups)
    })
    .await
    .map_err(text)?
}

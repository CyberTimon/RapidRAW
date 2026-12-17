use super::roots::{self, Root};
use crate::catalog::fingerprint;
use crate::decode::formats::{is_audio_file, is_raw_file, is_video_file, is_video_project_file};
use crate::library::sidecars::parse_sidecar_name;
use crate::metadata::sidecar::{ImageFlag, ImageMetadata, Meta, is_image_edited};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub mtime: i64,
}

impl Stamp {
    pub fn of(metadata: &fs::Metadata) -> Stamp {
        let mtime = metadata
            .modified()
            .map_or(0, |time| match time.duration_since(UNIX_EPOCH) {
                Ok(after) => after.as_nanos() as i64,
                Err(before) => -(before.duration().as_nanos() as i64),
            });
        Stamp {
            size: metadata.len(),
            mtime,
        }
    }

    pub fn read(path: &Path) -> Option<Stamp> {
        fs::metadata(path).ok().map(|metadata| Stamp::of(&metadata))
    }

    pub fn modified_secs(&self) -> u64 {
        if self.mtime > 0 {
            (self.mtime / 1_000_000_000) as u64
        } else {
            0
        }
    }

    pub fn millis(&self) -> u64 {
        self.mtime.max(0) as u64 / 1_000_000
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidecarFacts {
    pub rating: u8,
    pub flag: Option<ImageFlag>,
    pub label: Option<String>,
    pub keywords: Vec<Vec<String>>,
    pub from_ai: Vec<Vec<String>>,
    pub title: String,
    pub caption: String,
    pub edited: bool,
    pub edited_at: Option<String>,
    pub ai_adjustments: Option<String>,
    pub city: String,
    pub country: String,
}

impl SidecarFacts {
    pub fn from_metadata(
        metadata: &ImageMetadata,
        source_path: &Path,
        sidecar: Option<Stamp>,
        tonemapper_override: Option<u32>,
    ) -> SidecarFacts {
        let is_raw = is_raw_file(source_path);
        let edited = is_image_edited(
            &metadata.adjustments,
            source_path,
            is_raw,
            tonemapper_override,
        );
        SidecarFacts {
            edited,
            edited_at: sidecar
                .filter(|_| edited)
                .map(|stamp| format!("{:013}", stamp.millis())),
            ai_adjustments: crate::ai::jobs::has_ai_results(&metadata.adjustments)
                .then(|| metadata.adjustments.to_string()),
            ..SidecarFacts::default().with_meta(&metadata.meta)
        }
    }

    pub fn with_meta(&self, meta: &Meta) -> SidecarFacts {
        let location = meta.location.as_ref();
        SidecarFacts {
            rating: meta.rating,
            flag: meta.flag,
            label: meta.label.clone(),
            keywords: meta.keywords.clone(),
            from_ai: meta.from_ai.clone(),
            title: meta.title.clone(),
            caption: meta.caption.clone(),
            city: location.map(|l| l.city.clone()).unwrap_or_default(),
            country: location.map(|l| l.country.clone()).unwrap_or_default(),
            ..self.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageRow {
    pub copy_tag: String,
    pub sidecar: Option<Stamp>,
    pub pending: bool,
    pub facts: SidecarFacts,
    pub thumb_key: Option<String>,
}

#[derive(Clone, Debug)]
pub struct FileRow {
    pub name: String,
    pub stamp: Stamp,
    pub cloud: bool,
    pub images: Vec<ImageRow>,
}

#[derive(Clone, Debug)]
pub struct Companion {
    pub name: String,
    pub stamp: Stamp,
    pub owner: String,
}

pub struct DirSnapshot {
    pub seq: u64,
    pub root: Arc<Root>,
    pub rel_path: String,
    pub listed_key: Option<String>,
    pub subdirs: Vec<String>,
    pub files: Vec<FileRow>,
    pub companions: Vec<Companion>,
}

#[derive(Clone, Debug)]
pub struct StoredFile {
    pub file_id: i64,
    pub stamp: Stamp,
    pub cloud: bool,
    pub kind: String,
    pub images: Vec<ImageRow>,
}

#[derive(Clone, Debug, Default)]
pub struct StoredDir {
    pub dir_id: i64,
    pub rel_path: String,
    pub listed_key: Option<String>,
    pub files: Vec<(String, StoredFile)>,
    pub companions: HashMap<String, Stamp>,
    pub subdirs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExifColumns {
    pub capture_time: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub lens_text: Option<String>,
    pub focal: Option<f64>,
    pub aperture: Option<f64>,
    pub shutter: Option<f64>,
    pub iso: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration: Option<f64>,
    pub fps: Option<f64>,
    pub codec: Option<String>,
    pub bit_depth: Option<i64>,
    pub log_profile: Option<String>,
    pub audio_channels: Option<i64>,
}

const EXIF_COLUMNS: &str = "capture_time, make, model, lens, lens_text, focal, aperture, shutter, iso, width, height, duration, fps, codec, bit_depth, log_profile, audio_channels";

pub fn media_kind(name: &str) -> &'static str {
    if is_video_project_file(name) {
        "project"
    } else if is_video_file(name) {
        "video"
    } else if is_audio_file(name) {
        "audio"
    } else {
        "photo"
    }
}

fn extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn encode_paths(paths: &[Vec<String>]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    Some(
        paths
            .iter()
            .map(|path| path.join("\u{1f}"))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

pub fn decode_paths(text: Option<&str>) -> Vec<Vec<String>> {
    match text {
        None => Vec::new(),
        Some(text) => text
            .split('\n')
            .map(|path| path.split('\u{1f}').map(str::to_string).collect())
            .collect(),
    }
}

fn flag_text(flag: Option<ImageFlag>) -> Option<&'static str> {
    flag.map(|flag| match flag {
        ImageFlag::Pick => "pick",
        ImageFlag::Reject => "reject",
    })
}

fn flag_value(text: Option<String>) -> Option<ImageFlag> {
    match text.as_deref() {
        Some("pick") => Some(ImageFlag::Pick),
        Some("reject") => Some(ImageFlag::Reject),
        _ => None,
    }
}

fn non_empty(text: &str) -> Option<&str> {
    (!text.is_empty()).then_some(text)
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub fn subtree_filter(rel_path: &str) -> (&'static str, Vec<String>) {
    if rel_path.is_empty() {
        ("root_id = ?1", Vec::new())
    } else {
        (
            "root_id = ?1 AND (rel_path = ?2 OR (rel_path > ?3 AND rel_path < ?4))",
            vec![
                rel_path.to_string(),
                format!("{}/", rel_path),
                format!("{}0", rel_path),
            ],
        )
    }
}

pub fn subtree_params(root_id: &str, extra: Vec<String>) -> Vec<String> {
    let mut all = vec![root_id.to_string()];
    all.extend(extra);
    all
}

pub fn ensure_root(conn: &Connection, root: &Root) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT INTO roots (root_id, kind, name, mount_path, network) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(root_id) DO UPDATE SET kind = excluded.kind, name = excluded.name",
    )?
    .execute(params![
        root.id,
        root.kind.as_str(),
        root.name,
        root.mount.to_string_lossy(),
        root.network
    ])?;
    conn.prepare_cached("DELETE FROM meta WHERE key = ?1")?
        .execute([format!("detached:{}", root.id)])?;
    Ok(())
}

const DETACHED_KEEP_MS: i64 = 30 * 24 * 60 * 60 * 1000;

pub fn detach_root(conn: &Connection, root_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE roots SET kind = 'detached' WHERE root_id = ?1",
        [root_id],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, ?2)",
        params![format!("detached:{root_id}"), now_ms().to_string()],
    )?;
    Ok(())
}

pub fn purge_detached_roots(conn: &Connection) -> rusqlite::Result<()> {
    let expired: Vec<String> = conn
        .prepare(
            "SELECT substr(key, 10) FROM meta
             WHERE key LIKE 'detached:%' AND CAST(value AS INTEGER) < ?1",
        )?
        .query_map([now_ms() - DETACHED_KEEP_MS], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for root_id in expired {
        forget_root(conn, &root_id)?;
        conn.execute(
            "DELETE FROM meta WHERE key = ?1",
            [format!("detached:{root_id}")],
        )?;
    }
    Ok(())
}

pub fn find_dir(conn: &Connection, root_id: &str, rel_path: &str) -> rusqlite::Result<Option<i64>> {
    conn.prepare_cached("SELECT dir_id FROM dirs WHERE root_id = ?1 AND rel_path = ?2")?
        .query_row(params![root_id, rel_path], |row| row.get(0))
        .optional()
}

pub fn ensure_dir(conn: &Connection, root_id: &str, rel_path: &str) -> rusqlite::Result<i64> {
    if let Some(dir_id) = find_dir(conn, root_id, rel_path)? {
        return Ok(dir_id);
    }
    let parent_id = match roots::rel_parent(rel_path) {
        Some(parent) => Some(ensure_dir(conn, root_id, parent)?),
        None => None,
    };
    conn.prepare_cached("INSERT INTO dirs (root_id, rel_path, parent_id) VALUES (?1, ?2, ?3)")?
        .execute(params![root_id, rel_path, parent_id])?;
    Ok(conn.last_insert_rowid())
}

fn touch_dir(conn: &Connection, dir_id: i64, seq: u64) -> rusqlite::Result<()> {
    conn.prepare_cached("UPDATE dirs SET touched = max(touched, ?2) WHERE dir_id = ?1")?
        .execute(params![dir_id, seq as i64])?;
    Ok(())
}

fn touch_parent(
    conn: &Connection,
    root_id: &str,
    rel_path: &str,
    seq: u64,
) -> rusqlite::Result<()> {
    if let Some(parent) = roots::rel_parent(rel_path)
        && let Some(parent_id) = find_dir(conn, root_id, parent)?
    {
        touch_dir(conn, parent_id, seq)?;
    }
    Ok(())
}

fn dir_touched(conn: &Connection, dir_id: i64) -> rusqlite::Result<u64> {
    conn.prepare_cached("SELECT touched FROM dirs WHERE dir_id = ?1")?
        .query_row([dir_id], |row| row.get::<_, i64>(0))
        .map(|touched| touched.max(0) as u64)
}

pub fn delete_dir_tree(conn: &Connection, root_id: &str, rel_path: &str) -> rusqlite::Result<()> {
    let (filter, extra) = subtree_filter(rel_path);
    let values = subtree_params(root_id, extra);
    let in_tree = format!("SELECT dir_id FROM dirs WHERE {}", filter);
    conn.execute(
        &format!(
            "DELETE FROM images WHERE file_id IN (SELECT file_id FROM files WHERE dir_id IN ({}))",
            in_tree
        ),
        params_from_iter(values.iter()),
    )?;
    conn.execute(
        &format!("DELETE FROM files WHERE dir_id IN ({})", in_tree),
        params_from_iter(values.iter()),
    )?;
    conn.execute(
        &format!("DELETE FROM dirs WHERE {}", filter),
        params_from_iter(values.iter()),
    )?;
    Ok(())
}

fn update_dir_counts(conn: &Connection, dir_id: i64) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "UPDATE dirs SET
           photo_count = (SELECT COUNT(*) FROM files WHERE dir_id = ?1 AND kind = 'photo'),
           edited_count = (SELECT COUNT(*) FROM images i JOIN files f ON f.file_id = i.file_id
                           WHERE f.dir_id = ?1 AND i.edited = 1)
         WHERE dir_id = ?1",
    )?
    .execute([dir_id])?;
    Ok(())
}

const IMAGE_COLUMNS: &str = "f.file_id, f.name, f.size, f.mtime, f.cloud, f.kind,
  i.copy_tag, i.sidecar_size, i.sidecar_mtime, i.rating, i.flag, i.label, i.keywords,
  i.from_ai, i.title, i.caption, i.edited, i.edited_at, i.city, i.country, i.ai_adjustments, i.pending, i.thumb_key";
const IMAGE_FROM: &str = "FROM files f JOIN images i ON i.file_id = f.file_id";

fn read_image(
    row: &rusqlite::Row,
) -> rusqlite::Result<(i64, String, Stamp, bool, String, ImageRow)> {
    let sidecar_size: Option<i64> = row.get(7)?;
    let sidecar_mtime: Option<i64> = row.get(8)?;
    let facts = SidecarFacts {
        rating: row.get::<_, i64>(9)? as u8,
        flag: flag_value(row.get(10)?),
        label: row.get(11)?,
        keywords: decode_paths(row.get::<_, Option<String>>(12)?.as_deref()),
        from_ai: decode_paths(row.get::<_, Option<String>>(13)?.as_deref()),
        title: row.get::<_, Option<String>>(14)?.unwrap_or_default(),
        caption: row.get::<_, Option<String>>(15)?.unwrap_or_default(),
        edited: row.get(16)?,
        edited_at: row.get(17)?,
        city: row.get::<_, Option<String>>(18)?.unwrap_or_default(),
        country: row.get::<_, Option<String>>(19)?.unwrap_or_default(),
        ai_adjustments: row.get(20)?,
    };
    let image = ImageRow {
        copy_tag: row.get(6)?,
        sidecar: sidecar_size.zip(sidecar_mtime).map(|(size, mtime)| Stamp {
            size: size as u64,
            mtime,
        }),
        pending: row.get(21)?,
        facts,
        thumb_key: row.get(22)?,
    };
    Ok((
        row.get(0)?,
        row.get(1)?,
        Stamp {
            size: row.get::<_, i64>(2)? as u64,
            mtime: row.get(3)?,
        },
        row.get(4)?,
        row.get(5)?,
        image,
    ))
}

pub fn read_dirs(
    conn: &Connection,
    root_id: &str,
    rel_path: &str,
    recursive: bool,
) -> rusqlite::Result<Vec<StoredDir>> {
    let (filter, extra) = if recursive {
        subtree_filter(rel_path)
    } else {
        ("root_id = ?1 AND rel_path = ?2", vec![rel_path.to_string()])
    };
    let values = subtree_params(root_id, extra);
    let mut dirs: Vec<StoredDir> = conn
        .prepare_cached(&format!(
            "SELECT dir_id, rel_path, listed_key FROM dirs WHERE {} ORDER BY rel_path",
            filter
        ))?
        .query_map(params_from_iter(values.iter()), |row| {
            Ok(StoredDir {
                dir_id: row.get(0)?,
                rel_path: row.get(1)?,
                listed_key: row.get(2)?,
                ..StoredDir::default()
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut statement = conn.prepare_cached("SELECT rel_path FROM dirs WHERE parent_id = ?1")?;
    for dir in dirs.iter_mut() {
        dir.subdirs = statement
            .query_map([dir.dir_id], |row| row.get::<_, String>(0))?
            .filter_map(Result::ok)
            .map(|rel| rel.rsplit('/').next().unwrap_or(&rel).to_string())
            .collect();
    }
    Ok(dirs)
}

pub fn read_dir_files(conn: &Connection, dir: &mut StoredDir) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {IMAGE_COLUMNS} {IMAGE_FROM}
         WHERE f.dir_id = ?1 AND f.kind != 'companion' ORDER BY f.name, i.copy_tag"
    ))?;
    let mut rows = statement.query([dir.dir_id])?;
    while let Some(row) = rows.next()? {
        push_image(&mut dir.files, read_image(row)?);
    }
    let mut statement = conn.prepare_cached(
        "SELECT name, size, mtime FROM files WHERE dir_id = ?1 AND kind = 'companion'",
    )?;
    let mut rows = statement.query([dir.dir_id])?;
    while let Some(row) = rows.next()? {
        dir.companions.insert(
            row.get(0)?,
            Stamp {
                size: row.get::<_, i64>(1)? as u64,
                mtime: row.get(2)?,
            },
        );
    }
    Ok(())
}

fn push_image(
    files: &mut Vec<(String, StoredFile)>,
    (file_id, name, stamp, cloud, kind, image): (i64, String, Stamp, bool, String, ImageRow),
) {
    match files.last_mut() {
        Some((last, file)) if *last == name => file.images.push(image),
        _ => files.push((
            name,
            StoredFile {
                file_id,
                stamp,
                cloud,
                kind,
                images: vec![image],
            },
        )),
    }
}

pub fn read_root_files(conn: &Connection, root_id: &str) -> rusqlite::Result<Vec<StoredDir>> {
    let mut dirs: Vec<StoredDir> = conn
        .prepare_cached("SELECT dir_id, rel_path, listed_key FROM dirs WHERE root_id = ?1")?
        .query_map([root_id], |row| {
            Ok(StoredDir {
                dir_id: row.get(0)?,
                rel_path: row.get(1)?,
                listed_key: row.get(2)?,
                ..StoredDir::default()
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let positions: HashMap<i64, usize> = dirs
        .iter()
        .enumerate()
        .map(|(position, dir)| (dir.dir_id, position))
        .collect();
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {IMAGE_COLUMNS}, f.dir_id {IMAGE_FROM} JOIN dirs d ON d.dir_id = f.dir_id
         WHERE d.root_id = ?1 AND f.kind != 'companion' ORDER BY f.dir_id, f.name, i.copy_tag"
    ))?;
    let mut rows = statement.query([root_id])?;
    while let Some(row) = rows.next()? {
        if let Some(&position) = positions.get(&row.get::<_, i64>(23)?) {
            push_image(&mut dirs[position].files, read_image(row)?);
        }
    }
    Ok(dirs)
}

pub fn read_tree(
    conn: &Connection,
    root_id: &str,
    rel_path: &str,
    recursive: bool,
) -> rusqlite::Result<Vec<StoredDir>> {
    let mut dirs = read_dirs(conn, root_id, rel_path, recursive)?;
    for dir in dirs.iter_mut() {
        read_dir_files(conn, dir)?;
    }
    Ok(dirs)
}

fn insert_image(
    conn: &Connection,
    file_id: i64,
    name: &str,
    image: &ImageRow,
) -> rusqlite::Result<i64> {
    let facts = &image.facts;
    conn.prepare_cached(
        "INSERT INTO images (file_id, copy_tag, kind, is_raw, ext, rating, flag, label, title, caption,
           keywords, from_ai, edited, edited_at, city, country, sidecar_size, sidecar_mtime, added_at,
           ai_adjustments, pending, thumb_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19,
           ?20, ?21, ?22)",
    )?
    .execute(params![
        file_id,
        image.copy_tag,
        media_kind(name),
        is_raw_file(name),
        extension(name),
        facts.rating,
        flag_text(facts.flag),
        facts.label,
        non_empty(&facts.title),
        non_empty(&facts.caption),
        encode_paths(&facts.keywords),
        encode_paths(&facts.from_ai),
        facts.edited,
        facts.edited_at,
        non_empty(&facts.city),
        non_empty(&facts.country),
        image.sidecar.map(|s| s.size as i64),
        image.sidecar.map(|s| s.mtime),
        now_ms(),
        facts.ai_adjustments,
        image.pending,
        image.thumb_key,
    ])?;
    let rowid = conn.last_insert_rowid();
    let copied: Vec<String> = EXIF_COLUMNS
        .split(", ")
        .map(|column| format!("s.{column}"))
        .collect();
    conn.prepare_cached(&format!(
        "UPDATE images SET ({cols}) = (SELECT {copied} FROM images s
           WHERE s.file_id = ?1 AND s.rowid != ?2 ORDER BY s.rowid LIMIT 1)
         WHERE rowid = ?2 AND EXISTS (SELECT 1 FROM images s WHERE s.file_id = ?1 AND s.rowid != ?2)",
        cols = EXIF_COLUMNS,
        copied = copied.join(", ")
    ))?
    .execute(params![file_id, rowid])?;
    Ok(rowid)
}

fn update_image(conn: &Connection, file_id: i64, image: &ImageRow) -> rusqlite::Result<()> {
    let facts = &image.facts;
    conn.prepare_cached(
        "UPDATE images SET rating = ?3, flag = ?4, label = ?5, title = ?6, caption = ?7, keywords = ?8,
           from_ai = ?9, edited = ?10, edited_at = ?11, city = ?12, country = ?13,
           sidecar_size = ?14, sidecar_mtime = ?15, ai_adjustments = ?16, pending = ?17,
           thumb_key = ?18
         WHERE file_id = ?1 AND copy_tag = ?2",
    )?
    .execute(params![
        file_id,
        image.copy_tag,
        facts.rating,
        flag_text(facts.flag),
        facts.label,
        non_empty(&facts.title),
        non_empty(&facts.caption),
        encode_paths(&facts.keywords),
        encode_paths(&facts.from_ai),
        facts.edited,
        facts.edited_at,
        non_empty(&facts.city),
        non_empty(&facts.country),
        image.sidecar.map(|s| s.size as i64),
        image.sidecar.map(|s| s.mtime),
        facts.ai_adjustments,
        image.pending,
        image.thumb_key,
    ])?;
    Ok(())
}

fn insert_file(
    conn: &Connection,
    dir_id: i64,
    name: &str,
    stamp: Stamp,
    cloud: bool,
    kind: &str,
    owner: Option<i64>,
) -> rusqlite::Result<i64> {
    conn.prepare_cached(
        "INSERT INTO files (dir_id, name, size, mtime, kind, owner_file, cloud) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?
    .execute(params![dir_id, name, stamp.size as i64, stamp.mtime, kind, owner, cloud])?;
    Ok(conn.last_insert_rowid())
}

fn update_file_stamp(
    conn: &Connection,
    file_id: i64,
    stamp: Stamp,
    cloud: bool,
    kind: &str,
    content_changed: bool,
) -> rusqlite::Result<()> {
    if content_changed {
        conn.prepare_cached(
            "UPDATE files SET size = ?2, mtime = ?3, cloud = ?4, kind = ?5, fp = NULL, fp_weak = 0,
               exif = NULL, exif_state = 0 WHERE file_id = ?1",
        )?
        .execute(params![
            file_id,
            stamp.size as i64,
            stamp.mtime,
            cloud,
            kind
        ])?;
        conn.prepare_cached(&format!(
            "UPDATE images SET ({}) = (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
               NULL, NULL, NULL, NULL, NULL, NULL), capture_key = NULL WHERE file_id = ?1",
            EXIF_COLUMNS
        ))?
        .execute([file_id])?;
    } else {
        conn.prepare_cached("UPDATE files SET cloud = ?2, kind = ?3 WHERE file_id = ?1")?
            .execute(params![file_id, cloud, kind])?;
    }
    Ok(())
}

fn delete_file(conn: &Connection, file_id: i64) -> rusqlite::Result<()> {
    conn.prepare_cached("DELETE FROM images WHERE file_id = ?1")?
        .execute([file_id])?;
    conn.prepare_cached("DELETE FROM files WHERE file_id = ?1 OR owner_file = ?1")?
        .execute([file_id])?;
    Ok(())
}

pub fn adopt_dirs(conn: &Connection, root_id: &str, mount: &Path) -> rusqlite::Result<()> {
    let others: Vec<(String, String)> = conn
        .prepare("SELECT root_id, mount_path FROM roots WHERE root_id != ?1 AND mount_path != ''")?
        .query_map([root_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut has_own: bool = conn
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM dirs WHERE root_id = ?1)")?
        .query_row([root_id], |row| row.get(0))?;
    for (other, other_mount) in others {
        let Some(rel) = roots::rel_under(Path::new(&other_mount), mount) else {
            continue;
        };
        if find_dir(conn, &other, &rel)?.is_some() {
            if has_own {
                delete_dir_tree(conn, &other, &rel)?;
            } else {
                move_subtree(conn, &other, &rel, root_id)?;
                has_own = true;
            }
        }
        if rel.is_empty() {
            conn.execute("DELETE FROM roots WHERE root_id = ?1", [&other])?;
        }
    }
    Ok(())
}

fn move_subtree(conn: &Connection, from: &str, rel_path: &str, to: &str) -> rusqlite::Result<()> {
    let (filter, extra) = subtree_filter(rel_path);
    let values = subtree_params(from, extra);
    let moving: Vec<(i64, String)> = conn
        .prepare(&format!(
            "SELECT dir_id, rel_path FROM dirs WHERE {}",
            filter
        ))?
        .query_map(params_from_iter(values.iter()), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut statement = conn.prepare_cached(
        "UPDATE dirs SET root_id = ?2, rel_path = ?3,
           parent_id = CASE WHEN ?4 THEN NULL ELSE parent_id END WHERE dir_id = ?1",
    )?;
    for (dir_id, rel) in moving {
        let target = rel[rel_path.len()..].trim_start_matches('/').to_string();
        statement.execute(params![dir_id, to, target, rel == rel_path])?;
    }
    Ok(())
}

pub fn forget_root(conn: &Connection, root_id: &str) -> rusqlite::Result<()> {
    delete_dir_tree(conn, root_id, "")?;
    conn.execute("DELETE FROM roots WHERE root_id = ?1", [root_id])?;
    conn.execute(
        "DELETE FROM meta WHERE key = ?1",
        [format!("scanned:{root_id}")],
    )?;
    Ok(())
}

fn sync_images(
    conn: &Connection,
    file_id: i64,
    name: &str,
    stored: Vec<ImageRow>,
    images: &[ImageRow],
) -> rusqlite::Result<()> {
    let mut by_tag: HashMap<String, ImageRow> = stored
        .into_iter()
        .map(|image| (image.copy_tag.clone(), image))
        .collect();
    for image in images {
        match by_tag.remove(&image.copy_tag) {
            Some(existing) if existing == *image => {}
            Some(_) => update_image(conn, file_id, image)?,
            None => {
                insert_image(conn, file_id, name, image)?;
            }
        }
    }
    for tag in by_tag.keys() {
        conn.prepare_cached("DELETE FROM images WHERE file_id = ?1 AND copy_tag = ?2")?
            .execute(params![file_id, tag])?;
    }
    Ok(())
}

pub fn apply_snapshot(conn: &Connection, snapshot: &DirSnapshot) -> rusqlite::Result<bool> {
    ensure_root(conn, &snapshot.root)?;
    let dir_id = match find_dir(conn, &snapshot.root.id, &snapshot.rel_path)? {
        Some(dir_id) => dir_id,
        None => {
            let mut ancestor = roots::rel_parent(&snapshot.rel_path);
            while let Some(rel) = ancestor {
                if let Some(ancestor_id) = find_dir(conn, &snapshot.root.id, rel)? {
                    if dir_touched(conn, ancestor_id)? > snapshot.seq {
                        return Ok(false);
                    }
                    break;
                }
                ancestor = roots::rel_parent(rel);
            }
            ensure_dir(conn, &snapshot.root.id, &snapshot.rel_path)?
        }
    };
    if dir_touched(conn, dir_id)? > snapshot.seq {
        return Ok(false);
    }
    let stored = read_tree(conn, &snapshot.root.id, &snapshot.rel_path, false)?
        .into_iter()
        .next()
        .unwrap_or_default();
    let mut stored_files: HashMap<String, StoredFile> = stored.files.into_iter().collect();
    let mut ids: HashMap<String, i64> = HashMap::new();
    for file in &snapshot.files {
        let kind = media_kind(&file.name);
        let file_id = match stored_files.remove(&file.name) {
            Some(existing) => {
                let content_changed = existing.stamp != file.stamp;
                if content_changed || existing.cloud != file.cloud || existing.kind != kind {
                    update_file_stamp(
                        conn,
                        existing.file_id,
                        file.stamp,
                        file.cloud,
                        kind,
                        content_changed,
                    )?;
                }
                sync_images(
                    conn,
                    existing.file_id,
                    &file.name,
                    existing.images,
                    &file.images,
                )?;
                existing.file_id
            }
            None => {
                let file_id =
                    insert_file(conn, dir_id, &file.name, file.stamp, file.cloud, kind, None)?;
                for image in &file.images {
                    insert_image(conn, file_id, &file.name, image)?;
                }
                file_id
            }
        };
        ids.insert(file.name.clone(), file_id);
    }
    for file in stored_files.into_values() {
        delete_file(conn, file.file_id)?;
    }
    let mut stale_companions = stored.companions;
    for companion in &snapshot.companions {
        let Some(&owner) = ids.get(&companion.owner) else {
            continue;
        };
        match stale_companions.remove(&companion.name) {
            Some(stamp) if stamp == companion.stamp => {}
            Some(_) => {
                conn.prepare_cached(
                    "UPDATE files SET size = ?3, mtime = ?4, owner_file = ?5 WHERE dir_id = ?1 AND name = ?2",
                )?
                .execute(params![
                    dir_id,
                    companion.name,
                    companion.stamp.size as i64,
                    companion.stamp.mtime,
                    owner
                ])?;
            }
            None => {
                conn.prepare_cached("DELETE FROM files WHERE dir_id = ?1 AND name = ?2")?
                    .execute(params![dir_id, companion.name])?;
                insert_file(
                    conn,
                    dir_id,
                    &companion.name,
                    companion.stamp,
                    false,
                    "companion",
                    Some(owner),
                )?;
            }
        }
    }
    for name in stale_companions.keys() {
        conn.prepare_cached("DELETE FROM files WHERE dir_id = ?1 AND name = ?2")?
            .execute(params![dir_id, name])?;
    }
    for subdir in &snapshot.subdirs {
        if !stored.subdirs.contains(subdir) {
            ensure_dir(
                conn,
                &snapshot.root.id,
                &roots::rel_join(&snapshot.rel_path, subdir),
            )?;
        }
    }
    for subdir in &stored.subdirs {
        if !snapshot.subdirs.contains(subdir) {
            delete_dir_tree(
                conn,
                &snapshot.root.id,
                &roots::rel_join(&snapshot.rel_path, subdir),
            )?;
        }
    }
    update_dir_counts(conn, dir_id)?;
    conn.prepare_cached(
        "UPDATE dirs SET listed_key = coalesce(?2, listed_key), last_seen = ?3 WHERE dir_id = ?1",
    )?
    .execute(params![dir_id, snapshot.listed_key, now_ms()])?;
    Ok(true)
}

pub struct FileRef {
    pub root: Arc<Root>,
    pub rel_dir: String,
    pub name: String,
}

impl FileRef {
    pub fn of(path: &Path) -> Option<FileRef> {
        let (root, rel_dir, name) = roots::locate_file(path)?;
        Some(FileRef {
            root,
            rel_dir,
            name,
        })
    }
}

fn find_file(conn: &Connection, file: &FileRef) -> rusqlite::Result<Option<(i64, i64)>> {
    let Some(dir_id) = find_dir(conn, &file.root.id, &file.rel_dir)? else {
        return Ok(None);
    };
    conn.prepare_cached("SELECT file_id FROM files WHERE dir_id = ?1 AND name = ?2")?
        .query_row(params![dir_id, file.name], |row| row.get(0))
        .optional()
        .map(|found| found.map(|file_id| (dir_id, file_id)))
}

pub fn default_row(copy_tag: &str) -> ImageRow {
    ImageRow {
        copy_tag: copy_tag.to_string(),
        sidecar: None,
        pending: false,
        facts: SidecarFacts::default(),
        thumb_key: None,
    }
}

fn file_images(conn: &Connection, file_id: i64) -> rusqlite::Result<Vec<ImageRow>> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {IMAGE_COLUMNS} {IMAGE_FROM} WHERE f.file_id = ?1 ORDER BY i.copy_tag"
    ))?;
    let rows = statement
        .query_map([file_id], |row| read_image(row).map(|(.., image)| image))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn put_image(
    conn: &Connection,
    file_id: i64,
    name: &str,
    copy_tag: &str,
    row: Option<ImageRow>,
) -> rusqlite::Result<()> {
    let stored = file_images(conn, file_id)?;
    let mut images: Vec<ImageRow> = stored
        .iter()
        .filter(|image| {
            image.copy_tag != copy_tag && (image.sidecar.is_some() || image.copy_tag.is_empty())
        })
        .cloned()
        .collect();
    images.extend(row);
    if !images.iter().any(|image| image.copy_tag.is_empty()) {
        images.push(default_row(""));
    }
    images.sort_by(|a, b| a.copy_tag.cmp(&b.copy_tag));
    sync_images(conn, file_id, name, stored, &images)
}

pub fn apply_sidecar(
    conn: &Connection,
    seq: u64,
    source: &Path,
    sidecar: &Path,
    row: Option<ImageRow>,
    exif: Option<&HashMap<String, String>>,
) -> rusqlite::Result<()> {
    let Some(file) = FileRef::of(source) else {
        return Ok(());
    };
    if is_video_project_file(&file.name) {
        return Ok(());
    }
    let copy_tag = sidecar_copy_tag(sidecar);
    ensure_root(conn, &file.root)?;
    let dir_id = ensure_dir(conn, &file.root.id, &file.rel_dir)?;
    touch_dir(conn, dir_id, seq)?;
    let file_id = match find_file(conn, &file)? {
        Some((_, file_id)) => file_id,
        None => {
            if row.is_none() {
                return Ok(());
            }
            let Some(stamp) = Stamp::read(source) else {
                return Ok(());
            };
            insert_file(
                conn,
                dir_id,
                &file.name,
                stamp,
                false,
                media_kind(&file.name),
                None,
            )?
        }
    };
    let row = row.map(|row| ImageRow {
        copy_tag: copy_tag.clone(),
        ..row
    });
    put_image(conn, file_id, &file.name, &copy_tag, row)?;
    if let Some(exif) = exif.filter(|exif| !exif.is_empty()) {
        store_exif(conn, file_id, exif, &exif_columns(exif))?;
    }
    update_dir_counts(conn, dir_id)
}

pub fn project_paths(conn: &Connection) -> rusqlite::Result<Vec<PathBuf>> {
    conn.prepare_cached(
        "SELECT r.mount_path, d.rel_path, f.name FROM files f
         JOIN dirs d ON d.dir_id = f.dir_id JOIN roots r ON r.root_id = d.root_id
         WHERE f.kind = 'project' AND r.mount_path != ''",
    )?
    .query_map([], |row| {
        let mount: String = row.get(0)?;
        let rel_path: String = row.get(1)?;
        let name: String = row.get(2)?;
        Ok(roots::dir_path(Path::new(&mount), &rel_path).join(name))
    })?
    .collect()
}

pub fn note_written(
    conn: &Connection,
    seq: u64,
    path: &Path,
    stamp: Stamp,
    thumb_key: Option<String>,
) -> rusqlite::Result<()> {
    let Some(file) = FileRef::of(path) else {
        return Ok(());
    };
    let Some((dir_id, file_id)) = find_file(conn, &file)? else {
        return Ok(());
    };
    touch_dir(conn, dir_id, seq)?;
    update_file_stamp(conn, file_id, stamp, false, media_kind(&file.name), true)?;
    conn.prepare_cached("UPDATE images SET thumb_key = ?2 WHERE file_id = ?1 AND copy_tag = ''")?
        .execute(params![file_id, thumb_key])?;
    Ok(())
}

pub fn store_exif(
    conn: &Connection,
    file_id: i64,
    exif: &HashMap<String, String>,
    columns: &ExifColumns,
) -> rusqlite::Result<()> {
    conn.prepare_cached("UPDATE files SET exif = ?2, exif_state = 1 WHERE file_id = ?1")?
        .execute(params![
            file_id,
            serde_json::to_string(exif).unwrap_or_default()
        ])?;
    let raw = raw_file(conn, file_id)?;
    conn.prepare_cached(&format!(
        "UPDATE images SET ({}) = (?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
           CASE WHEN ?19 THEN coalesce(width, ?11) ELSE ?11 END,
           CASE WHEN ?19 THEN coalesce(height, ?12) ELSE ?12 END,
           ?13, ?14, ?15, ?16, ?17, ?18)
         WHERE file_id = ?1",
        EXIF_COLUMNS
    ))?
    .execute(params![
        file_id,
        columns.capture_time,
        columns.make,
        columns.model,
        columns.lens,
        columns.lens_text,
        columns.focal,
        columns.aperture,
        columns.shutter,
        columns.iso,
        columns.width,
        columns.height,
        columns.duration,
        columns.fps,
        columns.codec,
        columns.bit_depth,
        columns.log_profile,
        columns.audio_channels,
        raw,
    ])?;
    Ok(())
}

fn raw_file(conn: &Connection, file_id: i64) -> rusqlite::Result<bool> {
    let name: Option<String> = conn
        .prepare_cached("SELECT name FROM files WHERE file_id = ?1")?
        .query_row([file_id], |row| row.get(0))
        .optional()?;
    Ok(name.is_some_and(|name| is_raw_file(&name)))
}

pub struct LooseImage {
    pub source: PathBuf,
    pub stamp: Stamp,
    pub cloud: bool,
    pub row: ImageRow,
}

pub fn add_images(
    conn: &Connection,
    seq: u64,
    images: &[LooseImage],
) -> rusqlite::Result<Vec<PathBuf>> {
    let mut dirs = HashSet::new();
    let mut unread = HashSet::new();
    for image in images {
        let Some(file) = FileRef::of(&image.source) else {
            continue;
        };
        ensure_root(conn, &file.root)?;
        let dir_id = ensure_dir(conn, &file.root.id, &file.rel_dir)?;
        if dir_touched(conn, dir_id)? > seq {
            continue;
        }
        let kind = media_kind(&file.name);
        let file_id = match find_file(conn, &file)? {
            Some((_, file_id)) => {
                let (stamp, cloud): (Stamp, bool) = conn
                    .prepare_cached("SELECT size, mtime, cloud FROM files WHERE file_id = ?1")?
                    .query_row([file_id], |row| {
                        Ok((
                            Stamp {
                                size: row.get::<_, i64>(0)? as u64,
                                mtime: row.get(1)?,
                            },
                            row.get(2)?,
                        ))
                    })?;
                if stamp != image.stamp || cloud != image.cloud {
                    update_file_stamp(
                        conn,
                        file_id,
                        image.stamp,
                        image.cloud,
                        kind,
                        stamp != image.stamp,
                    )?;
                }
                file_id
            }
            None => insert_file(
                conn,
                dir_id,
                &file.name,
                image.stamp,
                image.cloud,
                kind,
                None,
            )?,
        };
        put_image(
            conn,
            file_id,
            &file.name,
            &image.row.copy_tag,
            Some(image.row.clone()),
        )?;
        dirs.insert(dir_id);
        let needs_scan: bool = conn
            .prepare_cached(
                "SELECT (exif_state = 0 OR fp IS NULL) AND cloud = 0 FROM files WHERE file_id = ?1",
            )?
            .query_row([file_id], |row| row.get(0))?;
        if needs_scan && let Some(parent) = image.source.parent() {
            unread.insert(parent.to_path_buf());
        }
    }
    for dir_id in dirs {
        update_dir_counts(conn, dir_id)?;
    }
    Ok(unread.into_iter().collect())
}

pub struct ScanResult {
    pub file_id: i64,
    pub stamp: Stamp,
    pub exif: HashMap<String, String>,
    pub columns: ExifColumns,
    pub fingerprint: Option<fingerprint::Fingerprint>,
    pub capture_key: Option<String>,
}

pub fn store_scan(conn: &Connection, result: &ScanResult) -> rusqlite::Result<()> {
    let current: Option<(i64, i64)> = conn
        .prepare_cached("SELECT size, mtime FROM files WHERE file_id = ?1")?
        .query_row([result.file_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    if current != Some((result.stamp.size as i64, result.stamp.mtime)) {
        return Ok(());
    }
    if result.exif.is_empty() {
        conn.prepare_cached("UPDATE files SET exif = NULL, exif_state = 2 WHERE file_id = ?1")?
            .execute([result.file_id])?;
    } else {
        store_exif(conn, result.file_id, &result.exif, &result.columns)?;
    }
    store_fingerprint(
        conn,
        result.file_id,
        result.fingerprint.as_ref(),
        result.capture_key.as_deref(),
    )
}

pub struct UnreadFile {
    pub id: i64,
    pub name: String,
    pub stamp: Stamp,
    pub kind: String,
    pub tried: bool,
}

pub fn unread_files(
    conn: &Connection,
    root_id: &str,
    rel_path: &str,
) -> rusqlite::Result<Vec<UnreadFile>> {
    conn.prepare_cached(
        "SELECT f.file_id, f.name, f.size, f.mtime, f.kind, f.exif_state != 0 FROM files f JOIN dirs d ON d.dir_id = f.dir_id
         WHERE d.root_id = ?1 AND d.rel_path = ?2 AND (f.exif_state = 0 OR f.fp IS NULL)
           AND f.cloud = 0 AND f.kind != 'companion'",
    )?
    .query_map(params![root_id, rel_path], |row| {
        Ok(UnreadFile {
            id: row.get(0)?,
            name: row.get(1)?,
            stamp: Stamp {
                size: row.get::<_, i64>(2)? as u64,
                mtime: row.get(3)?,
            },
            kind: row.get(4)?,
            tried: row.get(5)?,
        })
    })?
    .collect()
}

pub fn stored_fingerprint(path: &Path) -> Option<String> {
    let (root, rel, name) = roots::locate_file(path)?;
    let stamp = Stamp::read(path)?;
    super::get()?
        .read(|conn| {
            conn.prepare_cached(
                "SELECT f.fp FROM files f JOIN dirs d ON d.dir_id = f.dir_id
                 WHERE d.root_id = ?1 AND d.rel_path = ?2 AND f.name = ?3
                 AND f.size = ?4 AND f.mtime = ?5",
            )?
            .query_row(
                params![root.id, rel, name, stamp.size as i64, stamp.mtime],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
        })
        .ok()
        .flatten()
        .flatten()
}

pub fn store_fingerprint(
    conn: &Connection,
    file_id: i64,
    fp: Option<&fingerprint::Fingerprint>,
    capture_key: Option<&str>,
) -> rusqlite::Result<()> {
    conn.prepare_cached("UPDATE files SET fp = ?2, fp_weak = ?3 WHERE file_id = ?1")?
        .execute(params![
            file_id,
            fp.map(|fp| fp.fp.clone()),
            fp.is_some_and(|fp| fp.weak)
        ])?;
    if let Some(fp) = fp.filter(|fp| fp.width > 0 && fp.height > 0) {
        conn.prepare_cached(
            "UPDATE images SET width = CASE WHEN ?4 THEN ?2 ELSE coalesce(width, ?2) END,
               height = CASE WHEN ?4 THEN ?3 ELSE coalesce(height, ?3) END WHERE file_id = ?1",
        )?
        .execute(params![
            file_id,
            fp.width,
            fp.height,
            raw_file(conn, file_id)?
        ])?;
    }
    conn.prepare_cached("UPDATE images SET capture_key = ?2 WHERE file_id = ?1")?
        .execute(params![file_id, capture_key])?;
    Ok(())
}

pub type KnownFile = (Stamp, Vec<(String, Option<Stamp>)>);

pub fn known_file(conn: &Connection, path: &Path) -> rusqlite::Result<Option<KnownFile>> {
    let Some(file) = FileRef::of(path) else {
        return Ok(None);
    };
    let Some((_, file_id)) = find_file(conn, &file)? else {
        return Ok(None);
    };
    let stamp: Stamp = conn
        .prepare_cached("SELECT size, mtime FROM files WHERE file_id = ?1")?
        .query_row([file_id], |row| {
            Ok(Stamp {
                size: row.get::<_, i64>(0)? as u64,
                mtime: row.get(1)?,
            })
        })?;
    let images = file_images(conn, file_id)?
        .into_iter()
        .map(|image| (image.copy_tag, image.sidecar))
        .collect();
    Ok(Some((stamp, images)))
}

pub fn known_dir(conn: &Connection, path: &Path) -> rusqlite::Result<bool> {
    let Some((root, rel)) = roots::locate_dir(path) else {
        return Ok(false);
    };
    Ok(find_dir(conn, &root.id, &rel)?.is_some())
}

pub fn listed_dirs(
    conn: &Connection,
    root_id: &str,
    rel_path: &str,
) -> rusqlite::Result<Vec<String>> {
    let (filter, extra) = subtree_filter(rel_path);
    let values = subtree_params(root_id, extra);
    conn.prepare_cached(&format!(
        "SELECT rel_path FROM dirs WHERE {} AND listed_key IS NOT NULL ORDER BY rel_path",
        filter
    ))?
    .query_map(params_from_iter(values.iter()), |row| row.get(0))?
    .collect()
}

pub fn apply_moves(
    conn: &Connection,
    seq: u64,
    moves: &[(std::path::PathBuf, std::path::PathBuf)],
) -> rusqlite::Result<()> {
    for (old, new) in moves {
        conn.prepare_cached("UPDATE OR REPLACE xmp_state SET path = ?2 WHERE path = ?1")?
            .execute(params![old.to_string_lossy(), new.to_string_lossy()])?;
        if let (Some((old_root, old_rel)), Some((new_root, new_rel))) =
            (roots::locate_dir(old), roots::locate_dir(new))
            && find_dir(conn, &old_root.id, &old_rel)?.is_some()
            && !old_rel.is_empty()
        {
            move_dir_tree(conn, seq, &old_root.id, &old_rel, &new_root, &new_rel)?;
            continue;
        }
        let (Some(from), Some(to)) = (FileRef::of(old), FileRef::of(new)) else {
            continue;
        };
        if parse_sidecar_name(&from.name).is_some() {
            continue;
        }
        let Some((from_dir, file_id)) = find_file(conn, &from)? else {
            if crate::decode::formats::is_supported_media_file(&to.name, || true)
                && let Some(to_dir) = find_dir(conn, &to.root.id, &to.rel_dir)?
            {
                conn.prepare_cached("UPDATE dirs SET listed_key = NULL WHERE dir_id = ?1")?
                    .execute([to_dir])?;
            }
            continue;
        };
        ensure_root(conn, &to.root)?;
        let to_dir = ensure_dir(conn, &to.root.id, &to.rel_dir)?;
        if let Some((_, existing)) = find_file(conn, &to)?
            && existing != file_id
        {
            delete_file(conn, existing)?;
        }
        conn.prepare_cached("UPDATE files SET dir_id = ?2, name = ?3 WHERE file_id = ?1")?
            .execute(params![file_id, to_dir, to.name])?;
        conn.prepare_cached("UPDATE files SET dir_id = ?2 WHERE owner_file = ?1")?
            .execute(params![file_id, to_dir])?;
        conn.prepare_cached("UPDATE dirs SET listed_key = NULL WHERE dir_id = ?1")?
            .execute([to_dir])?;
        conn.prepare_cached(
            "UPDATE images SET kind = ?2, is_raw = ?3, ext = ?4 WHERE file_id = ?1",
        )?
        .execute(params![
            file_id,
            media_kind(&to.name),
            is_raw_file(&to.name),
            extension(&to.name)
        ])?;
        touch_dir(conn, from_dir, seq)?;
        touch_dir(conn, to_dir, seq)?;
        update_dir_counts(conn, from_dir)?;
        update_dir_counts(conn, to_dir)?;
    }
    Ok(())
}

fn move_dir_tree(
    conn: &Connection,
    seq: u64,
    root_id: &str,
    rel_path: &str,
    new_root: &Root,
    new_rel: &str,
) -> rusqlite::Result<()> {
    touch_parent(conn, root_id, rel_path, seq)?;
    if new_rel.is_empty() {
        return delete_dir_tree(conn, root_id, rel_path);
    }
    ensure_root(conn, new_root)?;
    delete_dir_tree(conn, &new_root.id, new_rel)?;
    let (filter, extra) = subtree_filter(rel_path);
    let values = subtree_params(root_id, extra);
    let moving: Vec<(i64, String)> = conn
        .prepare(&format!(
            "SELECT dir_id, rel_path FROM dirs WHERE {} ORDER BY length(rel_path)",
            filter
        ))?
        .query_map(params_from_iter(values.iter()), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let new_parent = match roots::rel_parent(new_rel) {
        Some(parent) => Some(ensure_dir(conn, &new_root.id, parent)?),
        None => None,
    };
    if let Some(parent_id) = new_parent {
        touch_dir(conn, parent_id, seq)?;
    }
    let mut statement = conn.prepare_cached(
        "UPDATE dirs SET root_id = ?2, rel_path = ?3, listed_key = NULL WHERE dir_id = ?1",
    )?;
    for (dir_id, rel) in &moving {
        let suffix = &rel[rel_path.len()..];
        let target = format!("{}{}", new_rel, suffix);
        let target = target.trim_start_matches('/').to_string();
        statement.execute(params![dir_id, new_root.id, target])?;
        if rel == rel_path {
            conn.prepare_cached("UPDATE dirs SET parent_id = ?2 WHERE dir_id = ?1")?
                .execute(params![dir_id, new_parent])?;
        }
    }
    let old_path = roots::root_by_id(root_id).map(|root| roots::dir_path(&root.mount, rel_path));
    let new_path = roots::dir_path(&new_root.mount, new_rel);
    if let Some(old_path) = old_path {
        move_xmp_states(conn, &old_path, &new_path)?;
    }
    Ok(())
}

pub fn move_xmp_states(conn: &Connection, old: &Path, new: &Path) -> rusqlite::Result<()> {
    let prefix = |path: &Path| {
        let text = path.to_string_lossy();
        format!(
            "{}{}",
            text.trim_end_matches(['/', '\\']),
            std::path::MAIN_SEPARATOR
        )
    };
    let (old, new) = (prefix(old), prefix(new));
    if old == new {
        return Ok(());
    }
    conn.execute(
        "UPDATE xmp_state SET path = char(1) || ?2 || substr(path, length(?1) + 1)
         WHERE substr(path, 1, length(?1)) = ?1",
        params![old, new],
    )?;
    conn.execute(
        "DELETE FROM xmp_state WHERE path IN
           (SELECT substr(path, 2) FROM xmp_state WHERE substr(path, 1, 1) = char(1))",
        [],
    )?;
    conn.execute(
        "UPDATE xmp_state SET path = substr(path, 2) WHERE substr(path, 1, 1) = char(1)",
        [],
    )?;
    Ok(())
}

pub fn apply_deletes(
    conn: &Connection,
    seq: u64,
    paths: &[std::path::PathBuf],
) -> rusqlite::Result<()> {
    for path in paths {
        let text = path.to_string_lossy();
        if text.contains("?vc=") {
            let (source, sidecar) = crate::library::sidecars::parse_virtual_path(&text);
            apply_sidecar(conn, seq, &source, &sidecar, None, None)?;
            continue;
        }
        conn.prepare_cached("DELETE FROM xmp_state WHERE path = ?1")?
            .execute([text.as_ref()])?;
        if let Some((root, rel)) = roots::locate_dir(path)
            && !rel.is_empty()
            && find_dir(conn, &root.id, &rel)?.is_some()
        {
            touch_parent(conn, &root.id, &rel, seq)?;
            delete_dir_tree(conn, &root.id, &rel)?;
            let prefix = format!("{}{}", text, std::path::MAIN_SEPARATOR);
            conn.execute(
                "DELETE FROM xmp_state WHERE substr(path, 1, length(?1)) = ?1",
                [prefix],
            )?;
            continue;
        }
        let Some(file) = FileRef::of(path) else {
            continue;
        };
        if let Some((source_name, _)) = parse_sidecar_name(&file.name) {
            let source = path.with_file_name(source_name);
            apply_sidecar(conn, seq, &source, path, None, None)?;
            continue;
        }
        if let Some((dir_id, file_id)) = find_file(conn, &file)? {
            delete_file(conn, file_id)?;
            touch_dir(conn, dir_id, seq)?;
            update_dir_counts(conn, dir_id)?;
        }
    }
    Ok(())
}

fn first_number(text: &str) -> Option<f64> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let rest = &text[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    rest[..end].trim_end_matches('.').parse().ok()
}

fn significant(value: f64, digits: i32) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return value;
    }
    let scale = 10f64.powi(digits - 1 - value.abs().log10().floor() as i32);
    (value * scale).round() / scale
}

fn clean_text(value: Option<&String>) -> Option<String> {
    value
        .map(|v| v.trim().trim_matches('"').trim().to_string())
        .filter(|v| !v.is_empty())
}

fn channel_count(text: &str) -> Option<i64> {
    let lower = text.to_lowercase();
    if lower.starts_with("mono") {
        return Some(1);
    }
    if lower.starts_with("stereo") {
        return Some(2);
    }
    if let Some((front, sub)) = lower.split_once('.')
        && let (Ok(front), Some(sub)) = (front.trim().parse::<i64>(), first_number(sub))
    {
        return Some(front + sub as i64);
    }
    first_number(&lower).map(|count| count as i64)
}

pub fn exif_columns(exif: &HashMap<String, String>) -> ExifColumns {
    let get = |key: &str| exif.get(key);
    let date = get("DateTimeOriginal")
        .or_else(|| get("CreateDate"))
        .or_else(|| get("DateTimeDigitized"))
        .or_else(|| get("DateTime"));
    let capture_time = date
        .map(|date| {
            crate::metadata::exif_processing::format_creation_datetime(date, "%Y-%m-%d %H:%M:%S")
        })
        .filter(|text| chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").is_ok());
    let dimension = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| get(key).and_then(|v| first_number(v)))
            .map(|v| v as i64)
            .filter(|v| *v > 0)
    };
    ExifColumns {
        capture_time,
        make: clean_text(get("Make")),
        model: clean_text(get("Model")),
        lens: clean_text(get("LensModel").or_else(|| get("Lens"))),
        lens_text: Some(
            ["LensModel", "Lens", "LensMake"]
                .map(|key| get(key).map_or("", String::as_str))
                .join(" "),
        )
        .filter(|text| !text.trim().is_empty()),
        focal: get("FocalLength").and_then(|v| first_number(v)),
        aperture: get("FNumber")
            .or_else(|| get("ApertureValue"))
            .and_then(|v| first_number(v)),
        shutter: crate::metadata::exif_processing::exposure_time_in(exif)
            .map(|seconds| significant(f64::from(seconds), 7)),
        iso: crate::metadata::exif_processing::iso_in(exif)
            .map(i64::from)
            .or_else(|| {
                get("PhotographicSensitivity")
                    .or_else(|| get("ISOSpeedRatings"))
                    .and_then(|v| first_number(v))
                    .map(|v| v as i64)
            }),
        width: dimension(&["PixelXDimension", "ImageWidth"]),
        height: dimension(&["PixelYDimension", "ImageLength", "ImageHeight"]),
        duration: None,
        fps: None,
        codec: clean_text(get("VideoCodec")),
        bit_depth: get("BitDepth")
            .and_then(|v| first_number(v))
            .map(|v| v as i64),
        log_profile: None,
        audio_channels: get("AudioChannels").and_then(|v| channel_count(v)),
    }
}

pub fn sidecar_copy_tag(sidecar: &Path) -> String {
    sidecar
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .and_then(|name| parse_sidecar_name(&name).map(|(_, tag)| tag.unwrap_or("").to_string()))
        .unwrap_or_default()
}

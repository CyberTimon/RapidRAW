use crate::ai::models::{ClipModels, get_or_init_clip_models};
use crate::app::settings::load_settings;
use crate::app::state::AppState;
use crate::catalog::index::{self, rows};
use crate::catalog::keywords::{self, Tree, emit_job, path_key, text, unavailable};
use crate::catalog::query::{PhotoRow, photo_row};
use crate::library::sidecars::parse_virtual_path;
use crate::library::tagging::candidates::TAG_CANDIDATES;
use crate::library::tagging::clip_embeddings;
use crate::library::tagging::hierarchy::seed_path;
use crate::library::thumbnails;
use crate::metadata::xmp::load_shown;
use crate::render::gpu::context::{GpuContext, get_or_init_gpu_context};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use tauri::{AppHandle, Manager, State};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS kw_embeds (key TEXT PRIMARY KEY, embed BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS kw_text_embeds (text TEXT PRIMARY KEY, embed BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS kw_dismissed (key TEXT NOT NULL, keyword TEXT NOT NULL, PRIMARY KEY (key, keyword));
";

const MAX_SUGGESTIONS: usize = 12;
const PER_PHOTO: usize = 12;
const LOGIT_SCALE: f32 = 100.0;
const TREE_MIN: f32 = 0.01;
const RECENT_MIN: f32 = 0.02;
const GENERIC_MIN: f32 = 0.05;
const NEIGHBOUR_SHARE: f32 = 0.25;
const NEIGHBOUR_HOURS: f64 = 2.0;
const NEIGHBOUR_LIMIT: i64 = 400;
const RECENT_LIMIT: usize = 20;
const TEXT_BATCH: usize = 64;
const QUIET_RUN: usize = 48;
const JOB_KIND: &str = "keywordSuggestions";

static GENERATION: AtomicU64 = AtomicU64::new(0);
static LATEST: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static TEXTS: LazyLock<Mutex<HashMap<String, Vec<f32>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static JOBS: LazyLock<Mutex<HashMap<String, bool>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Group {
    Tree,
    Neighbour,
    Recent,
    Generic,
}

impl Group {
    fn cap(self) -> usize {
        match self {
            Group::Tree => 5,
            Group::Neighbour => 3,
            Group::Recent => 2,
            Group::Generic => usize::MAX,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Candidate {
    key: String,
    path: Vec<String>,
    group: Group,
    score: f32,
    from_tree: bool,
}

struct Entry {
    path: Vec<String>,
    texts: Vec<String>,
    from_tree: bool,
}

#[derive(Default)]
struct Vocabulary {
    tree: Vec<Entry>,
    recent: Vec<Vec<String>>,
    generic: Vec<Entry>,
    tree_keys: HashSet<String>,
}

fn prompt(name: &str) -> String {
    format!("a photo of {}", name)
}

impl Vocabulary {
    fn build(tree: &Tree, recent: Vec<Vec<String>>, custom: &[String]) -> Vocabulary {
        let mut vocab = Vocabulary::default();
        for node in tree.nodes.values() {
            if node.flags.container || node.path.is_empty() {
                continue;
            }
            vocab.tree_keys.insert(path_key(&node.path));
            vocab.tree.push(Entry {
                path: node.path.clone(),
                texts: std::iter::once(&node.name)
                    .chain(&node.synonyms)
                    .map(|name| prompt(name))
                    .collect(),
                from_tree: true,
            });
        }
        for tag in custom {
            let Some(tag) = keywords::clean_name(tag) else {
                continue;
            };
            let path = tree
                .resolve_flat(&tag)
                .map_or_else(|| vec![tag.clone()], |node| node.path.clone());
            let from_tree = vocab.tree_keys.contains(&path_key(&path));
            vocab.tree.push(Entry {
                path,
                texts: vec![prompt(&tag)],
                from_tree,
            });
        }
        for word in TAG_CANDIDATES {
            let (path, from_tree) = match tree.resolve_flat(word) {
                Some(node) => (node.path.clone(), true),
                None => (seed_path(word), false),
            };
            vocab.generic.push(Entry {
                path,
                texts: vec![prompt(word)],
                from_tree,
            });
        }
        vocab.recent = recent;
        vocab
    }

    fn texts(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.tree
            .iter()
            .chain(&self.generic)
            .flat_map(|entry| entry.texts.iter().cloned())
            .chain(
                self.recent
                    .iter()
                    .filter_map(|path| path.last().map(|leaf| prompt(leaf))),
            )
            .filter(|text| seen.insert(text.clone()))
            .collect()
    }
}

#[derive(Clone, Debug, Default)]
struct Photo {
    path: String,
    key: String,
    existing: HashSet<String>,
    dismissed: HashSet<String>,
    neighbours: Vec<(Vec<String>, f32)>,
}

fn rank(
    vocab: &Vocabulary,
    photo: &Photo,
    similarity: &dyn Fn(&str) -> Option<f32>,
    limit: usize,
) -> Vec<Candidate> {
    let logits: Vec<Option<f32>> = vocab
        .generic
        .iter()
        .map(|entry| similarity(&entry.texts[0]).map(|s| s * LOGIT_SCALE))
        .collect();
    let max = logits
        .iter()
        .flatten()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    let z: f32 = logits.iter().flatten().map(|l| (l - max).exp()).sum();
    let ai = max.is_finite() && z > 0.0;
    let fit = |text: &str| -> f32 {
        if !ai {
            return 0.0;
        }
        similarity(text).map_or(0.0, |s| {
            let e = (s * LOGIT_SCALE - max).exp();
            e / (z + e)
        })
    };
    let mut seen: HashSet<String> = photo.existing.union(&photo.dismissed).cloned().collect();
    let mut out: Vec<Candidate> = Vec::new();
    let mut take = |group: Group, scored: Scored<'_>| {
        let mut taken = 0;
        for (score, path, from_tree) in scored {
            if taken >= group.cap() || out.len() >= limit {
                break;
            }
            let key = path_key(path);
            if seen.insert(key.clone()) {
                taken += 1;
                out.push(Candidate {
                    key,
                    path: path.clone(),
                    group,
                    score,
                    from_tree,
                });
            }
        }
    };
    if ai {
        let tree = vocab
            .tree
            .iter()
            .map(|entry| {
                let best = entry.texts.iter().map(|t| fit(t)).fold(0.0, f32::max);
                (best, &entry.path, entry.from_tree)
            })
            .filter(|(score, ..)| *score >= TREE_MIN)
            .collect();
        take(Group::Tree, by_score(tree));
    }
    let neighbours = photo
        .neighbours
        .iter()
        .filter(|(_, share)| *share >= NEIGHBOUR_SHARE)
        .map(|(path, share)| (*share, path, vocab.tree_keys.contains(&path_key(path))))
        .collect();
    take(Group::Neighbour, by_score(neighbours));
    let recent: Scored<'_> = vocab
        .recent
        .iter()
        .map(|path| {
            let score = path.last().map_or(0.0, |leaf| fit(&prompt(leaf)));
            (score, path, vocab.tree_keys.contains(&path_key(path)))
        })
        .filter(|(score, ..)| !ai || *score >= RECENT_MIN)
        .collect();
    take(Group::Recent, if ai { by_score(recent) } else { recent });
    if ai {
        let generic = vocab
            .generic
            .iter()
            .zip(&logits)
            .filter_map(|(entry, logit)| {
                let p = (logit.as_ref()? - max).exp() / z;
                (p >= GENERIC_MIN).then_some((p, &entry.path, entry.from_tree))
            })
            .collect();
        take(Group::Generic, by_score(generic));
    }
    out
}

type Scored<'a> = Vec<(f32, &'a Vec<String>, bool)>;

fn by_score(mut scored: Scored<'_>) -> Scored<'_> {
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub path: Vec<String>,
    pub count: usize,
    pub total: usize,
    pub from_tree: bool,
    pub paths: Vec<String>,
}

fn aggregate(per_photo: Vec<(String, Vec<Candidate>)>, total: usize) -> Vec<Suggestion> {
    struct Agg {
        candidate: Candidate,
        score: f32,
        paths: Vec<String>,
    }
    let mut order: Vec<String> = Vec::new();
    let mut by_key: HashMap<String, Agg> = HashMap::new();
    for (photo, list) in per_photo {
        for candidate in list {
            match by_key.get_mut(&candidate.key) {
                Some(agg) => {
                    agg.candidate.group = agg.candidate.group.min(candidate.group);
                    agg.candidate.from_tree |= candidate.from_tree;
                    agg.score += candidate.score;
                    agg.paths.push(photo.clone());
                }
                None => {
                    order.push(candidate.key.clone());
                    by_key.insert(
                        candidate.key.clone(),
                        Agg {
                            score: candidate.score,
                            candidate,
                            paths: vec![photo.clone()],
                        },
                    );
                }
            }
        }
    }
    let mut all: Vec<Agg> = order
        .into_iter()
        .filter_map(|key| by_key.remove(&key))
        .collect();
    all.sort_by(|a, b| {
        (a.candidate.group, Reverse(a.paths.len()))
            .cmp(&(b.candidate.group, Reverse(b.paths.len())))
            .then(b.score.total_cmp(&a.score))
    });
    let mut used: HashMap<Group, usize> = HashMap::new();
    let mut out = Vec::new();
    for agg in all {
        let group = agg.candidate.group;
        let count = used.entry(group).or_default();
        if *count >= group.cap() || out.len() >= MAX_SUGGESTIONS {
            continue;
        }
        *count += 1;
        out.push(Suggestion {
            path: agg.candidate.path,
            count: agg.paths.len(),
            total,
            from_tree: agg.candidate.from_tree,
            paths: agg.paths,
        });
    }
    out
}

fn neighbours(conn: &Connection, row: &PhotoRow) -> rusqlite::Result<Vec<(Vec<String>, f32)>> {
    let mut statement = conn.prepare_cached(
        "SELECT i.keywords FROM images i JOIN files f ON f.file_id = i.file_id
         WHERE f.dir_id = ?1 AND i.rowid != ?2 AND (?3 IS NULL OR (i.capture_time IS NOT NULL
           AND abs(julianday(i.capture_time) - julianday(?3)) * 24 <= ?4))
         LIMIT ?5",
    )?;
    let lists: Vec<Option<String>> = statement
        .query_map(
            params![
                row.dir_id,
                row.rowid,
                row.capture_time,
                NEIGHBOUR_HOURS,
                NEIGHBOUR_LIMIT
            ],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?;
    let total = lists.len();
    let mut counts: HashMap<String, (Vec<String>, usize)> = HashMap::new();
    for list in &lists {
        let mut seen = HashSet::new();
        for path in rows::decode_paths(list.as_deref()) {
            let key = path_key(&path);
            if seen.insert(key.clone()) {
                counts.entry(key).or_insert((path, 0)).1 += 1;
            }
        }
    }
    Ok(counts
        .into_values()
        .map(|(path, count)| (path, count as f32 / total.max(1) as f32))
        .collect())
}

fn photo(conn: &Connection, path: &str) -> rusqlite::Result<Photo> {
    let row = photo_row(conn, path)?;
    let keywords = match &row {
        Some(row) => rows::decode_paths(row.keywords.as_deref()),
        None => {
            let (source, sidecar) = parse_virtual_path(path);
            load_shown(&source, &sidecar, false).meta.keywords
        }
    };
    let key = path.to_string();
    let dismissed = conn
        .prepare_cached("SELECT keyword FROM kw_dismissed WHERE key = ?1")?
        .query_map([&key], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let neighbours = match &row {
        Some(row) => neighbours(conn, row)?,
        None => Vec::new(),
    };
    Ok(Photo {
        path: path.to_string(),
        key,
        existing: keywords.iter().map(|k| path_key(k)).collect(),
        dismissed,
        neighbours,
    })
}

fn vocabulary(custom: &[String]) -> Result<Vocabulary, String> {
    let tree = keywords::read_tree()?;
    Ok(Vocabulary::build(
        &tree,
        keywords::recent(RECENT_LIMIT),
        custom,
    ))
}

fn to_blob(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn from_blob(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect()
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn text_embeddings(clip: &ClipModels, texts: &[String]) -> HashMap<String, Vec<f32>> {
    let mut cache = TEXTS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut missing: Vec<String> = texts
        .iter()
        .filter(|t| !cache.contains_key(*t))
        .cloned()
        .collect();
    if !missing.is_empty()
        && let Some(index) = index::get()
    {
        let stored: Vec<(String, Vec<u8>)> = index
            .read(|conn| {
                let mut statement =
                    conn.prepare_cached("SELECT embed FROM kw_text_embeds WHERE text = ?1")?;
                let mut out = Vec::new();
                for text in &missing {
                    if let Some(blob) = statement
                        .query_row([text], |row| row.get::<_, Vec<u8>>(0))
                        .optional()?
                    {
                        out.push((text.clone(), blob));
                    }
                }
                Ok(out)
            })
            .unwrap_or_default();
        for (text, blob) in stored {
            cache.insert(text, from_blob(&blob));
        }
        missing.retain(|t| !cache.contains_key(t));
    }
    for batch in missing.chunks(TEXT_BATCH) {
        match clip_embeddings(clip, None, batch) {
            Ok((_, embeds)) => {
                let rows: Vec<(String, Vec<u8>)> = batch
                    .iter()
                    .zip(&embeds)
                    .map(|(text, embed)| (text.clone(), to_blob(embed)))
                    .collect();
                for (text, embed) in batch.iter().zip(embeds) {
                    cache.insert(text.clone(), embed);
                }
                index::submit(rows.len(), move |conn| {
                    let mut insert = conn.prepare_cached(
                        "INSERT OR REPLACE INTO kw_text_embeds (text, embed) VALUES (?1, ?2)",
                    )?;
                    for (text, blob) in &rows {
                        insert.execute(params![text, blob])?;
                    }
                    Ok(())
                });
            }
            Err(e) => {
                log::warn!("Keyword text scoring failed: {}", e);
                break;
            }
        }
    }
    texts
        .iter()
        .filter_map(|t| cache.get(t).map(|e| (t.clone(), e.clone())))
        .collect()
}

fn image_embedding(
    app: &AppHandle,
    clip: &ClipModels,
    gpu: Option<&GpuContext>,
    photo: &Photo,
) -> Option<Vec<f32>> {
    let index = index::get()?;
    let cached = index
        .read(|conn| {
            conn.prepare_cached("SELECT embed FROM kw_embeds WHERE key = ?1")?
                .query_row([&photo.key], |row| row.get::<_, Vec<u8>>(0))
                .optional()
        })
        .ok()
        .flatten();
    if let Some(blob) = cached {
        return Some(from_blob(&blob));
    }
    let image = thumbnails::get_cached_or_generate_thumbnail_image(&photo.path, app, gpu)
        .map_err(|e| {
            log::warn!(
                "No thumbnail for keyword suggestions of {}: {}",
                photo.path,
                e
            )
        })
        .ok()?;
    let (embed, _) = clip_embeddings(clip, Some(&image), &[])
        .map_err(|e| log::warn!("Keyword suggestions failed for {}: {}", photo.path, e))
        .ok()?;
    let (key, blob) = (photo.key.clone(), to_blob(&embed));
    index::submit(1, move |conn| {
        conn.prepare_cached("INSERT OR REPLACE INTO kw_embeds (key, embed) VALUES (?1, ?2)")?
            .execute(params![key, blob])?;
        Ok(())
    });
    Some(embed)
}

fn score_photos(
    app: &AppHandle,
    clip: &ClipModels,
    vocab: &Vocabulary,
    paths: &[String],
    limit: usize,
    mut keep_going: impl FnMut(usize) -> bool,
) -> Result<Vec<(String, Vec<Candidate>)>, String> {
    let index = index::get().ok_or_else(unavailable)?;
    let texts = text_embeddings(clip, &vocab.texts());
    let gpu = get_or_init_gpu_context(&app.state::<AppState>(), app).ok();
    let mut out = Vec::with_capacity(paths.len());
    for (done, path) in paths.iter().enumerate() {
        if !keep_going(done) {
            break;
        }
        let photo = index.read(|conn| photo(conn, path)).map_err(text)?;
        let image = image_embedding(app, clip, gpu.as_ref(), &photo);
        let similarity =
            |text: &str| -> Option<f32> { Some(dot(image.as_ref()?, texts.get(text)?)) };
        out.push((photo.path.clone(), rank(vocab, &photo, &similarity, limit)));
    }
    Ok(out)
}

async fn clip_models(
    app: &AppHandle,
    state: &State<'_, AppState>,
) -> Result<std::sync::Arc<ClipModels>, String> {
    get_or_init_clip_models(app, &state.ai_state, &state.ai_init_lock)
        .await
        .map_err(text)
}

#[tauri::command]
pub async fn keyword_suggestions(
    paths: Vec<String>,
    channel: String,
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<Vec<Suggestion>>, String> {
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    LATEST
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(channel.clone(), generation);
    if paths.is_empty() {
        return Ok(None);
    }
    let custom = load_settings(app_handle.clone())
        .unwrap_or_default()
        .custom_ai_tags
        .unwrap_or_default();
    let clip = clip_models(&app_handle, &state).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let total = paths.len();
        let job = (total > QUIET_RUN).then(|| format!("{JOB_KIND}-{}", rows::now_ms()));
        if let Some(job) = &job {
            JOBS.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(job.clone(), false);
            emit_job(JOB_KIND, job, "", "started", 0, total);
        }
        let current = || {
            LATEST
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&channel)
                == Some(&generation)
                && !job.as_deref().is_some_and(cancelled)
        };
        let result = vocabulary(&custom).and_then(|vocab| {
            score_photos(&app_handle, &clip, &vocab, &paths, PER_PHOTO, |done| {
                if let Some(job) = &job
                    && done > 0
                    && done % 10 == 0
                {
                    emit_job(JOB_KIND, job, "", "progress", done, total);
                }
                current()
            })
        });
        let complete = current();
        if let Some(job) = &job {
            let state = match (&result, complete) {
                (Err(_), _) => "failed",
                (Ok(_), false) => "cancelled",
                (Ok(_), true) => "finished",
            };
            JOBS.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(job);
            emit_job(JOB_KIND, job, "", state, total, total);
        }
        let scored = result?;
        Ok(complete.then(|| aggregate(scored, total)))
    })
    .await
    .map_err(text)?
}

#[tauri::command]
pub async fn keyword_dismiss_suggestion(
    paths: Vec<String>,
    keyword: Vec<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        index::get().ok_or_else(unavailable)?;
        let keys = paths;
        let keyword = path_key(&keyword);
        index::submit(keys.len(), move |conn| {
            let mut insert = conn.prepare_cached(
                "INSERT OR IGNORE INTO kw_dismissed (key, keyword) VALUES (?1, ?2)",
            )?;
            for key in &keys {
                insert.execute(params![key, keyword])?;
            }
            Ok(())
        });
        Ok(())
    })
    .await
    .map_err(text)?
}

pub fn cancel_job(id: &str) -> bool {
    match JOBS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_mut(id)
    {
        Some(cancelled) => {
            *cancelled = true;
            true
        }
        None => false,
    }
}

fn cancelled(id: &str) -> bool {
    JOBS.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(id)
        .copied()
        .unwrap_or(true)
}

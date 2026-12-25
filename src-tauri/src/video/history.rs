use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::metadata::history::{LOG_DIR, read_log_file, write_log_file};
use crate::video::blocking;
use crate::video::project_files::{json_escaped, rewrite_paths};

const PROJECT_DIR: &str = "projects";
const MAX_BYTES: usize = 4 << 20;

static LOGS: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProjectStep {
    id: String,
    at: i64,
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    changes: Option<String>,
}

impl ProjectStep {
    fn size(&self) -> usize {
        let changes = self.changes.as_deref().unwrap_or_default();
        let escaped = changes
            .bytes()
            .filter(|b| matches!(b, b'"' | b'\\'))
            .count();
        self.id.len() + self.label.len() + changes.len() + escaped + 32
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectLog {
    path: String,
    head: String,
    cursor: usize,
    steps: Vec<ProjectStep>,
}

#[derive(Serialize)]
pub struct ProjectHistory {
    cursor: usize,
    steps: Vec<ProjectStep>,
}

fn log_file(project_id: &str) -> Option<PathBuf> {
    let key = blake3::hash(project_id.as_bytes()).to_hex();
    crate::catalog::data_dir().map(|dir| {
        dir.join(LOG_DIR)
            .join(PROJECT_DIR)
            .join(format!("{}.json", &key[..32]))
    })
}

fn find_log(logs: &[ProjectLog], path: &str, head: &str, any_head: bool) -> Option<usize> {
    logs.iter()
        .position(|log| log.path == path && (any_head || log.head == head))
        .or_else(|| {
            logs.iter()
                .position(|log| log.head == head && !Path::new(&log.path).exists())
        })
}

fn kept_steps(
    steps: Vec<ProjectStep>,
    cursor: usize,
    stored: Vec<ProjectStep>,
) -> (Vec<ProjectStep>, usize) {
    let mut known: HashMap<String, String> = stored
        .into_iter()
        .filter_map(|step| Some((step.id, step.changes?)))
        .collect();
    let steps: Vec<Option<ProjectStep>> = steps
        .into_iter()
        .map(|mut step| {
            step.changes = step.changes.or_else(|| known.remove(&step.id));
            step.changes.is_some().then_some(step)
        })
        .collect();
    let first = steps[..cursor]
        .iter()
        .rposition(Option::is_none)
        .map_or(0, |at| at + 1);
    let last = steps[cursor..]
        .iter()
        .position(Option::is_none)
        .map_or(steps.len(), |at| cursor + at);
    let mut kept: Vec<ProjectStep> = steps.into_iter().take(last).skip(first).flatten().collect();
    let mut cursor = cursor - first;
    let mut total: usize = kept.iter().map(ProjectStep::size).sum();
    let mut dropped = 0;
    while total > MAX_BYTES && dropped < cursor {
        total -= kept[dropped].size();
        dropped += 1;
    }
    kept.drain(..dropped);
    cursor -= dropped;
    (kept, cursor)
}

#[tauri::command]
pub async fn video_history_load(
    project_id: String,
    path: String,
    head: String,
) -> Result<Option<ProjectHistory>, String> {
    blocking(move || {
        let file = log_file(&project_id)?;
        let _guard = LOGS.lock().unwrap_or_else(PoisonError::into_inner);
        let mut logs: Vec<ProjectLog> = read_log_file(&file);
        let at = find_log(&logs, &path, &head, false)?;
        if logs[at].path != path {
            logs[at].path = path;
            if let Err(e) = write_log_file(&file, Some(&logs)) {
                log::warn!(
                    "Could not move the history of project {}: {}",
                    project_id,
                    e
                );
            }
        }
        let log = logs.swap_remove(at);
        Some(ProjectHistory {
            cursor: log.cursor,
            steps: log.steps,
        })
    })
    .await
}

pub fn follow_moved_media(needles: &[String], moved: &dyn Fn(&str) -> Option<String>) {
    let Some(dir) = crate::catalog::data_dir().map(|dir| dir.join(LOG_DIR).join(PROJECT_DIR))
    else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let needles: Vec<String> = needles
        .iter()
        .flat_map(|needle| [needle.clone(), json_escaped(needle)])
        .collect();
    let _guard = LOGS.lock().unwrap_or_else(PoisonError::into_inner);
    for file in entries.flatten().map(|entry| entry.path()) {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        if !needles.iter().any(|needle| text.contains(needle.as_str())) {
            continue;
        }
        let Ok(mut logs) = serde_json::from_str::<Vec<ProjectLog>>(&text) else {
            continue;
        };
        let mut changed = false;
        for log in &mut logs {
            if let Some(path) = moved(&log.path) {
                log.path = path;
                changed = true;
            }
            for changes in log
                .steps
                .iter_mut()
                .filter_map(|step| step.changes.as_mut())
            {
                let Ok(mut value) = serde_json::from_str::<Value>(changes) else {
                    continue;
                };
                if rewrite_paths(&mut value, moved) {
                    *changes = value.to_string();
                    changed = true;
                }
            }
        }
        if changed && let Err(err) = write_log_file(&file, Some(&logs)) {
            log::warn!(
                "Could not update the history in {}: {}",
                file.display(),
                err
            );
        }
    }
}

#[tauri::command]
pub async fn video_history_save(
    project_id: String,
    path: String,
    head: String,
    cursor: usize,
    steps: Vec<ProjectStep>,
) -> Result<(), String> {
    blocking(move || {
        let Some(file) = log_file(&project_id) else {
            return Ok(());
        };
        let _guard = LOGS.lock().unwrap_or_else(PoisonError::into_inner);
        let mut logs: Vec<ProjectLog> = read_log_file(&file);
        let stored = find_log(&logs, &path, &head, true).map(|at| logs.swap_remove(at));
        let (steps, cursor) =
            kept_steps(steps, cursor, stored.map_or_else(Vec::new, |log| log.steps));
        if !steps.is_empty() {
            logs.push(ProjectLog {
                path,
                head,
                cursor,
                steps,
            });
        }
        write_log_file(&file, (!logs.is_empty()).then_some(&logs)).map_err(|e| {
            format!(
                "Could not save the history of project {}: {}",
                project_id, e
            )
        })
    })
    .await?
}

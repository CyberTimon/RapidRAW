pub mod align;
pub mod blending;
pub mod burst;
pub mod dng;
pub mod features;
pub mod flow;
pub mod focus;
pub mod hdr;
pub mod homography;
pub mod matching;
pub mod noise;
pub mod output;
pub mod panorama;
pub mod raster;
pub mod source;

use crate::app::memory_budget::MemoryBudget;
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::AppState;
use crate::library::sidecars::parse_virtual_path;
use base64::{Engine as _, engine::general_purpose};
use output::{
    MergeOutput, MergePreview, PreparedOutput, prepare_output, publish_output, write_output,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use source::{SourceLoader, source_paths};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Emitter};

const PENDING_OUTPUT_LIMIT: usize = 1 << 30;

struct PendingSave {
    settings: Value,
    output: PreparedOutput,
}

#[derive(Default)]
pub struct MergeSlot {
    session: Option<Box<dyn MergeSession>>,
    pending: Option<PendingSave>,
}

pub trait MergeSession: Send {
    fn preview(&mut self, settings: &Value) -> Result<MergePreview, String>;
    fn render(&mut self, settings: &Value, context: &MergeContext) -> Result<MergeOutput, String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MergeKind {
    Panorama,
    Hdr,
    FocusStack,
    BurstDenoise,
    LongExposure,
}

pub const CANCELLED: &str = "The merge was cancelled.";

pub struct MergeContext<'a> {
    pub settings: &'a AppSettings,
    pub memory_budget: &'a Arc<MemoryBudget>,
    pub progress: &'a (dyn Fn(String) + Sync),
    pub cancelled: &'a (dyn Fn() -> bool + Sync),
}

impl MergeContext<'_> {
    pub fn loader(&self, linear_raw: bool) -> SourceLoader<'_> {
        SourceLoader::new(
            self.settings,
            self.memory_budget,
            linear_raw,
            self.cancelled,
        )
    }

    pub fn report(&self, message: impl Into<String>) {
        let message = message.into();
        log::info!("merge: {}", message);
        (self.progress)(message);
    }
}

pub fn parse_settings<T: DeserializeOwned>(settings: &Value) -> Result<T, String> {
    serde_json::from_value(settings.clone()).map_err(|e| format!("Invalid merge settings: {}", e))
}

fn build_session(
    kind: MergeKind,
    paths: &[String],
    context: &MergeContext,
) -> Result<Box<dyn MergeSession>, String> {
    Ok(match kind {
        MergeKind::Panorama => Box::new(panorama::build_session(paths, context)?),
        MergeKind::Hdr => Box::new(hdr::build_session(paths, context)?),
        MergeKind::FocusStack => Box::new(focus::build_session(paths, context)?),
        MergeKind::BurstDenoise => {
            Box::new(burst::build_session(burst::Mode::Denoise, paths, context)?)
        }
        MergeKind::LongExposure => Box::new(burst::build_session(
            burst::Mode::LongExposure,
            paths,
            context,
        )?),
    })
}

#[tauri::command]
pub async fn start_merge(
    kind: MergeKind,
    paths: Vec<String>,
    settings: Value,
    app_handle: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<MergePreview, String> {
    if paths.len() < 2 {
        return Err("Please select at least two images.".to_string());
    }
    let generation = state.merge_generation.fetch_add(1, Ordering::SeqCst) + 1;
    let previous = std::mem::take(&mut *state.merge_session.lock().unwrap());
    drop(previous);
    let slot = state.merge_session.clone();
    let current_generation = state.merge_generation.clone();
    let memory_budget = state.memory_budget.clone();
    let paths = source_paths(&paths);

    tokio::task::spawn_blocking(move || {
        let app_settings = load_settings(app_handle.clone()).unwrap_or_default();
        let progress = |message: String| {
            let _ = app_handle.emit("merge-progress", message);
        };
        let cancelled = || current_generation.load(Ordering::SeqCst) != generation;
        let context = MergeContext {
            settings: &app_settings,
            memory_budget: &memory_budget,
            progress: &progress,
            cancelled: &cancelled,
        };
        let start = std::time::Instant::now();
        let mut session = build_session(kind, &paths, &context)?;
        context.report("Creating preview...");
        let preview = session.preview(&settings)?;
        log::info!(
            "{:?} merge of {} images took {:.2?}",
            kind,
            paths.len(),
            start.elapsed()
        );
        let mut guard = slot.lock().unwrap();
        if cancelled() {
            return Err(CANCELLED.to_string());
        }
        *guard = MergeSlot {
            session: Some(session),
            pending: None,
        };
        Ok(preview)
    })
    .await
    .map_err(|e| format!("Merge task failed: {}", e))?
}

#[tauri::command]
pub async fn update_merge_preview(
    settings: Value,
    state: tauri::State<'_, AppState>,
) -> Result<MergePreview, String> {
    let slot = state.merge_session.clone();
    tokio::task::spawn_blocking(move || {
        let mut guard = slot.lock().unwrap();
        let session = guard
            .session
            .as_mut()
            .ok_or("The merge is no longer available. Please run it again.")?;
        session.preview(&settings)
    })
    .await
    .map_err(|e| format!("Merge preview task failed: {}", e))?
}

fn save_merge_step(
    session: &mut Option<Box<dyn MergeSession>>,
    pending: &mut Option<PendingSave>,
    settings: &Value,
    context: &MergeContext,
) -> Result<String, String> {
    if pending
        .as_ref()
        .is_some_and(|saved| saved.settings != *settings)
    {
        *pending = None;
    }
    if pending.is_none() {
        let session = session
            .as_mut()
            .ok_or("The merge is no longer available to save.")?;
        let output = session.render(settings, context)?;
        if (context.cancelled)() {
            return Err(CANCELLED.into());
        }
        context.report("Saving...");
        *pending = Some(PendingSave {
            settings: settings.clone(),
            output: prepare_output(output)?,
        });
    }

    let prepared = &pending.as_ref().expect("pending merge output").output;
    match publish_output(prepared) {
        Ok(path) => {
            *pending = None;
            Ok(path)
        }
        Err(error) => {
            if prepared.size_bytes() > PENDING_OUTPUT_LIMIT {
                *pending = None;
            }
            Err(error)
        }
    }
}

#[tauri::command]
pub async fn save_merge(
    settings: Value,
    app_handle: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let slot = state.merge_session.clone();
    let current_generation = state.merge_generation.clone();
    let generation = current_generation.load(Ordering::SeqCst);
    let memory_budget = state.memory_budget.clone();
    let MergeSlot {
        mut session,
        mut pending,
    } = {
        let mut guard = slot.lock().unwrap();
        if guard.session.is_none() && guard.pending.is_none() {
            return Err(
                "No merged image found in memory to save. It might have already been saved."
                    .to_string(),
            );
        }
        std::mem::take(&mut *guard)
    };

    tokio::task::spawn_blocking(move || {
        let app_settings = load_settings(app_handle.clone()).unwrap_or_default();
        let progress = |message: String| {
            let _ = app_handle.emit("merge-progress", message);
        };
        let cancelled = || current_generation.load(Ordering::SeqCst) != generation;
        let context = MergeContext {
            settings: &app_settings,
            memory_budget: &memory_budget,
            progress: &progress,
            cancelled: &cancelled,
        };
        let start = std::time::Instant::now();
        let result = save_merge_step(&mut session, &mut pending, &settings, &context);
        if result.is_ok() {
            log::info!("Full resolution merge saved in {:.2?}", start.elapsed());
        } else if !cancelled() {
            *slot.lock().unwrap() = MergeSlot { session, pending };
        }
        result
    })
    .await
    .map_err(|e| format!("Merge save task failed: {}", e))?
}

#[tauri::command]
pub async fn discard_merge(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.merge_generation.fetch_add(1, Ordering::SeqCst);
    let slot = std::mem::take(&mut *state.merge_session.lock().unwrap());
    drop(slot);
    Ok(())
}

#[tauri::command]
pub async fn save_collage(base64_data: String, first_path_str: String) -> Result<String, String> {
    let data_url_prefix = "data:image/png;base64,";
    if !base64_data.starts_with(data_url_prefix) {
        return Err("Invalid base64 data format".to_string());
    }
    let encoded_data = &base64_data[data_url_prefix.len()..];

    let decoded_bytes = general_purpose::STANDARD
        .decode(encoded_data)
        .map_err(|e| format!("Failed to decode base64: {}", e))?;

    let (first_path, _) = parse_virtual_path(&first_path_str);
    let output_path = write_output(
        &first_path.to_string_lossy(),
        "Collage",
        "png",
        &decoded_bytes,
    )?;
    Ok(output_path.to_string_lossy().to_string())
}

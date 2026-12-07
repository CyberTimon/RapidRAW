//! Deleting files and folders: move to trash first, and delete permanently only on explicit confirmation.

use crate::library::sidecars::parse_virtual_path;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeleteOutcome {
    /// Files and folders moved to the trash.
    pub trashed: usize,
    /// Files and folders the trash refused; they remain untouched on disk.
    pub not_trashed: Vec<String>,
    /// Requested paths whose own file is still on disk.
    pub unfinished_requests: Vec<String>,
    /// First error returned by the system trash.
    pub trash_error: Option<String>,
}

fn system_trash(paths: &[PathBuf]) -> Result<(), String> {
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        trash::delete_all(paths).map_err(|e| e.to_string())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = paths;
        Err("This platform has no trash.".to_string())
    }
}

fn is_gone(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

fn is_photo(path: &Path) -> bool {
    crate::decode::formats::is_supported_image_file(path)
        || crate::decode::formats::is_video_project_file(path)
}

fn belongs_to(file: &Path, photo: &Path) -> bool {
    let (Some(name), Some(photo_name)) = (file.file_name(), photo.file_name()) else {
        return false;
    };
    if file.parent() != photo.parent() {
        return false;
    }
    let name = name.to_string_lossy();
    let photo_name = photo_name.to_string_lossy();
    let stem = photo.file_stem().map(|s| s.to_string_lossy());
    name.starts_with(&format!("{photo_name}."))
        || stem.is_some_and(|stem| name.starts_with(&format!("{stem}.")))
}

fn trash_group(files: &[PathBuf], outcome: &mut DeleteOutcome) -> Vec<PathBuf> {
    let mut failed = Vec::new();
    if files.is_empty() {
        return failed;
    }
    match system_trash(files) {
        Ok(()) => outcome.trashed += files.len(),
        Err(batch_error) => {
            log::warn!("Could not move files to the trash: {batch_error}");
            outcome.trash_error.get_or_insert(batch_error);
            for file in files {
                if is_gone(file) {
                    outcome.trashed += 1;
                } else if let Err(error) = system_trash(std::slice::from_ref(file)) {
                    log::warn!("Could not trash {}: {error}", file.display());
                    failed.push(file.clone());
                } else {
                    outcome.trashed += 1;
                }
            }
        }
    }
    failed
}

/// Trashes `files`, photos first. Sidecars belonging to a photo the trash refused
/// stay next to that photo and are listed in `not_trashed`. Nothing is permanently deleted.
pub(crate) fn trash_files(files: &[PathBuf], requests: &HashSet<String>) -> DeleteOutcome {
    let mut outcome = DeleteOutcome::default();
    if files.is_empty() {
        return outcome;
    }

    let (photos, others): (Vec<PathBuf>, Vec<PathBuf>) =
        files.iter().cloned().partition(|file| is_photo(file));
    let mut failed = trash_group(&photos, &mut outcome);
    let (held, to_trash): (Vec<PathBuf>, Vec<PathBuf>) = others
        .into_iter()
        .partition(|file| failed.iter().any(|photo| belongs_to(file, photo)));
    failed.extend(trash_group(&to_trash, &mut outcome));
    failed.extend(held);

    outcome.unfinished_requests = unfinished_requests(requests, &failed);
    outcome.not_trashed = failed
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if outcome.not_trashed.is_empty() {
        outcome.trash_error = None;
    }
    outcome
}

pub(crate) fn unfinished_requests(
    requests: &HashSet<String>,
    remaining: &[PathBuf],
) -> Vec<String> {
    let mut unfinished: Vec<String> = requests
        .iter()
        .filter(|request| {
            let (source, sidecar) = parse_virtual_path(request);
            let own_file = if request.contains("?vc=") {
                sidecar
            } else {
                source
            };
            remaining.contains(&own_file)
        })
        .cloned()
        .collect();
    unfinished.sort();
    unfinished
}

/// Permanently deletes `files` after explicit user confirmation. Refuses directories.
pub(crate) fn delete_permanently(files: &[PathBuf]) -> Vec<(PathBuf, String)> {
    let mut failed = Vec::new();
    for file in files {
        let result = match fs::symlink_metadata(file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => Err(e),
            Ok(meta) if meta.is_dir() => Err(io::Error::other("is a folder")),
            Ok(_) => fs::remove_file(file),
        };
        if let Err(e) = result {
            log::warn!("Failed to delete {}: {e}", file.display());
            failed.push((file.clone(), e.to_string()));
        }
    }
    failed
}

pub(crate) fn is_plain_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|c| !matches!(c, std::path::Component::ParentDir))
}

pub(crate) fn trash_folder(path: &str) -> DeleteOutcome {
    let requests = HashSet::from([path.to_string()]);
    trash_files(&[PathBuf::from(path)], &requests)
}

pub(crate) fn trash_import_source(source: &Path) -> Result<(), String> {
    system_trash(&[source.to_path_buf()]).map_err(|e| {
        format!(
            "Copied, but could not move {} to the trash, so it was kept: {e}",
            source.display()
        )
    })
}

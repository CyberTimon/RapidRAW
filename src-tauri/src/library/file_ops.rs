use crate::decode::formats::{is_supported_image_file, is_video_file, is_video_project_file};
use crate::library::albums::{add_paths, sync_album_path_changes};
use crate::library::sidecars::{parse_sidecar_name, parse_virtual_path};
use crate::metadata::exif_processing;
#[cfg(target_os = "android")]
use crate::platform::android::*;
use anyhow::Result;
use chrono::{DateTime, Utc};
use memmap2::{Mmap, MmapOptions};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::process::Command;
use std::sync::LazyLock;
use std::{fmt, fs, thread};
use tauri::{AppHandle, Emitter};
use tempfile::NamedTempFile;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransferConflictAction {
    Abort,
    Replace,
    Ignore,
}

#[tauri::command]
pub async fn save_temp_file(bytes: Vec<u8>) -> Result<String, String> {
    let mut temp_file = NamedTempFile::new().map_err(|e| e.to_string())?;
    temp_file.write_all(&bytes).map_err(|e| e.to_string())?;
    let (_file, path) = temp_file.keep().map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

#[derive(Debug)]
pub enum ReadFileError {
    Io(std::io::Error),
    Locked,
    Empty,
    NotFound,
    Invalid,
}

impl fmt::Display for ReadFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadFileError::Io(err) => write!(f, "IO error: {}", err),
            ReadFileError::Locked => write!(f, "File is locked"),
            ReadFileError::Empty => write!(f, "File is empty"),
            ReadFileError::NotFound => write!(f, "File not found"),
            ReadFileError::Invalid => write!(f, "Invalid file"),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ImportSettings {
    pub filename_template: String,
    pub organize_by_date: bool,
    pub date_folder_format: String,
    pub delete_after_import: bool,
}

#[cfg(target_os = "macos")]
pub fn is_cloud_placeholder(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    const SF_DATALESS: u32 = 0x4000_0000;

    if crate::integrations::immich::is_placeholder(path) {
        return true;
    }

    let c_path = match std::ffi::CString::new(path.as_os_str().as_bytes()) {
        Ok(p) => p,
        Err(_) => return false,
    };
    let mut stat_buf: libc::stat = unsafe { std::mem::zeroed() };
    let ret = unsafe { libc::lstat(c_path.as_ptr(), &mut stat_buf) };
    ret == 0 && (stat_buf.st_flags & SF_DATALESS) != 0
}

#[cfg(not(target_os = "macos"))]
pub fn is_cloud_placeholder(path: &Path) -> bool {
    crate::integrations::immich::is_placeholder(path)
}

pub fn read_file_mapped(path: &Path) -> Result<Mmap, ReadFileError> {
    if !path.is_file() {
        return Err(ReadFileError::Invalid);
    }
    if !path.exists() {
        return Err(ReadFileError::NotFound);
    }
    if path.metadata().map_err(ReadFileError::Io)?.len() == 0 {
        return Err(ReadFileError::Empty);
    }
    let file = fs::File::open(path).map_err(ReadFileError::Io)?;
    // Filesystems that cannot lock, such as the Flatpak document portal, are mapped unlocked.
    if let Err(fs::TryLockError::WouldBlock) = file.try_lock_shared() {
        return Err(ReadFileError::Locked);
    }
    let mmap = unsafe {
        MmapOptions::new()
            .len(file.metadata().map_err(ReadFileError::Io)?.len() as usize)
            .map(&file)
            .map_err(ReadFileError::Io)?
    };
    Ok(mmap)
}

pub fn write_unique_output(
    dir: &Path,
    stem: &str,
    extension: &str,
    contents: &[u8],
) -> std::io::Result<PathBuf> {
    use std::io::{self, Write};

    let mut builder = tempfile::Builder::new();
    builder.prefix(".rr-output-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut temporary = builder.tempfile_in(dir)?;
    temporary.write_all(contents)?;
    sync_file(temporary.as_file())?;

    let mut sidecar_sources = HashSet::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if let Some(name) = name.to_str() {
            let name = name.to_lowercase();
            let source = parse_sidecar_name(&name)
                .map(|(source, _)| source)
                .or_else(|| name.strip_suffix(".rrexif"));
            if let Some(source) = source {
                sidecar_sources.insert(source.to_owned());
            }
        }
    }

    let mut counter = 0_u64;
    loop {
        let mut name = if counter == 0 {
            stem.to_string()
        } else {
            format!("{stem}_{counter}")
        };
        if !extension.is_empty() {
            name.push('.');
            name.push_str(extension);
        }
        let path = dir.join(&name);
        let mut has_sidecar = sidecar_sources.contains(&name.to_lowercase());
        for suffix in [".rrdata", ".rrexif"] {
            if has_sidecar {
                break;
            }
            let mut sidecar = path.as_os_str().to_owned();
            sidecar.push(suffix);
            has_sidecar = Path::new(&sidecar).try_exists()?;
        }
        if !has_sidecar {
            match temporary.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                    temporary = error.file;
                }
                Err(error) if is_exclusive_rename_unsupported(&error.error) => {
                    temporary = error.file;
                    match fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&path)
                    {
                        Ok(_) => {
                            if let Err(error) = temporary.persist(&path) {
                                let _ = fs::remove_file(&path);
                                return Err(error.error);
                            }
                            return Ok(path);
                        }
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error),
                    }
                }
                Err(error) => return Err(error.error),
            }
        }
        counter = counter
            .checked_add(1)
            .ok_or_else(|| io::Error::other("No available output filename"))?;
    }
}

fn is_exclusive_rename_unsupported(error: &std::io::Error) -> bool {
    match error.kind() {
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied => true,
        #[cfg(unix)]
        _ => matches!(
            error.raw_os_error(),
            Some(code) if code == libc::ENOTSUP || code == libc::EOPNOTSUPP
        ),
        #[cfg(not(unix))]
        _ => false,
    }
}

pub fn write_file_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".rr-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    tmp.write_all(contents)?;
    sync_file(tmp.as_file())?;

    let mut tmp = tmp.into_temp_path();
    let mut attempt = 0;
    loop {
        match tmp.persist(path) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 5 && e.error.kind() == std::io::ErrorKind::PermissionDenied => {
                tmp = e.path;
                attempt += 1;
                thread::sleep(std::time::Duration::from_millis(20 << attempt));
            }
            Err(e) => return Err(e.error),
        }
    }
}

fn sync_file(file: &fs::File) -> std::io::Result<()> {
    match file.sync_all() {
        #[cfg(unix)]
        Err(e) if is_sync_unsupported(&e) => {
            #[cfg(target_vendor = "apple")]
            {
                use std::os::fd::AsRawFd;
                if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
                    let e = std::io::Error::last_os_error();
                    if !is_sync_unsupported(&e) {
                        return Err(e);
                    }
                }
            }
            Ok(())
        }
        result => result,
    }
}

#[cfg(unix)]
fn is_sync_unsupported(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(code) if code == libc::ENOTSUP || code == libc::EOPNOTSUPP)
}

pub(crate) fn copy_entry(app_handle: &AppHandle, source: &Path, dest: &Path) -> Result<(), String> {
    if is_video_project_file(source) {
        return crate::video::project_files::copy_project(app_handle, source, dest);
    }
    fs::copy(source, dest).map(drop).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn duplicate_file(
    path: String,
    target_album_id: Option<String>,
    app_handle: AppHandle,
) -> Result<String, String> {
    let (source_path, source_sidecar_path) = parse_virtual_path(&path);
    if !source_path.is_file() {
        return Err("Source path is not a file.".to_string());
    }

    let parent = source_path
        .parent()
        .ok_or("Could not get parent directory")?;
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Could not get file stem")?;
    let extension = source_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    let mut counter = 1;
    let mut dest_path;
    loop {
        let new_stem = if counter == 1 {
            format!("{}_copy", stem)
        } else {
            format!("{}_copy_{}", stem, counter - 1)
        };
        dest_path = parent.join(format!("{}.{}", new_stem, extension));
        if !dest_path.exists() {
            break;
        }
        counter += 1;
    }

    copy_entry(&app_handle, &source_path, &dest_path)?;

    if source_sidecar_path.exists()
        && !is_video_project_file(&source_path)
        && let Some(dest_str) = dest_path.to_str()
    {
        let (_, dest_sidecar_path) = parse_virtual_path(dest_str);
        fs::copy(&source_sidecar_path, &dest_sidecar_path).map_err(|e| e.to_string())?;
    }

    let mut source_rrexif_name = source_path.file_name().unwrap().to_os_string();
    source_rrexif_name.push(".rrexif");
    let source_rrexif = source_path.with_file_name(source_rrexif_name);

    if source_rrexif.exists() {
        let mut dest_rrexif_name = dest_path.file_name().unwrap().to_os_string();
        dest_rrexif_name.push(".rrexif");
        let dest_rrexif = dest_path.with_file_name(dest_rrexif_name);
        let _ = fs::copy(&source_rrexif, &dest_rrexif);
    }

    let dest_path_str = dest_path.to_string_lossy().into_owned();

    if let Some(album_id) = target_album_id {
        let _ = add_paths(&album_id, vec![dest_path_str.clone()], &app_handle);
    }

    Ok(dest_path_str)
}

const VIDEO_COMPANION_SUFFIXES: [&str; 4] = [".LRF", ".LRV", ".THM", "M01.XML"];

fn companion_names(source_path: &Path) -> Vec<String> {
    let mut names: Vec<String> = crate::metadata::xmp::associated_xmp_paths(source_path)
        .iter()
        .filter_map(|path| Some(path.file_name()?.to_str()?.to_string()))
        .collect();
    if is_video_file(source_path)
        && let Some(stem) = source_path.file_stem().and_then(|s| s.to_str())
    {
        names.extend(
            VIDEO_COMPANION_SUFFIXES
                .iter()
                .map(|suffix| format!("{stem}{suffix}")),
        );
        if let Some(number) = stem.strip_prefix("GX").or_else(|| stem.strip_prefix("GH"))
            && number.len() == 6
            && number.bytes().all(|b| b.is_ascii_digit())
        {
            names.push(format!("GL{number}.LRV"));
        }
    }
    names
}

fn strip_suffix_ignore_case<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    let cut = name
        .len()
        .checked_sub(suffix.len())
        .filter(|&cut| cut > 0)?;
    name.get(cut..)?
        .eq_ignore_ascii_case(suffix)
        .then(|| &name[..cut])
}

pub fn video_companion_stem(name: &str) -> Option<&str> {
    VIDEO_COMPANION_SUFFIXES
        .iter()
        .find_map(|suffix| strip_suffix_ignore_case(name, suffix))
}

fn renamed_companion(companion: &Path, old_source: &Path, new_source: &Path) -> Option<String> {
    let file_name = companion.file_name()?.to_str()?;
    let old_name = old_source.file_name()?.to_str()?;
    let new_name = new_source.file_name()?.to_str()?;
    if let Some(rest) = file_name.strip_prefix(old_name) {
        return Some(format!("{new_name}{rest}"));
    }
    let new_stem = new_source.file_stem()?.to_str()?;
    if let Some(rest) = old_source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| file_name.strip_prefix(stem))
    {
        return Some(format!("{new_stem}{rest}"));
    }
    let extension = companion.extension()?.to_str()?;
    Some(format!("{new_stem}.{extension}"))
}

fn rename_target_taken(old: &Path, new: &Path) -> bool {
    if new == old || !new.exists() {
        return false;
    }
    let case_only = new.to_string_lossy().to_lowercase() == old.to_string_lossy().to_lowercase()
        && !new
            .parent()
            .and_then(|parent| fs::read_dir(parent).ok())
            .is_some_and(|entries| {
                entries
                    .filter_map(Result::ok)
                    .any(|entry| Some(entry.file_name().as_os_str()) == new.file_name())
            });
    !case_only
}

fn find_all_associated_files(source_image_path: &Path) -> Result<Vec<PathBuf>, String> {
    let mut associated_files = vec![source_image_path.to_path_buf()];
    if is_video_project_file(source_image_path) {
        return Ok(associated_files);
    }
    let companions = companion_names(source_image_path);

    let mut rrexif_name = source_image_path
        .file_name()
        .unwrap_or_default()
        .to_os_string();
    rrexif_name.push(".rrexif");
    let rrexif_path = source_image_path.with_file_name(rrexif_name);

    if rrexif_path.exists() {
        associated_files.push(rrexif_path);
    }

    let parent_dir = source_image_path
        .parent()
        .ok_or("Could not determine parent directory")?;
    let source_filename = source_image_path
        .file_name()
        .ok_or("Could not get source filename")?
        .to_string_lossy();

    if let Ok(entries) = fs::read_dir(parent_dir) {
        for entry in entries.filter_map(Result::ok) {
            let entry_path = entry.path();
            if !entry_path.is_file() {
                continue;
            }

            let entry_os_filename = entry.file_name();
            let entry_filename = entry_os_filename.to_string_lossy();

            if parse_sidecar_name(&entry_filename).is_some_and(|(name, _)| name == source_filename)
                || companions
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&entry_filename))
            {
                associated_files.push(entry_path);
            }
        }
    }

    Ok(associated_files)
}

fn find_file_transfer_conflicts(
    source_paths: &[String],
    destination: &Path,
) -> Result<Vec<String>, String> {
    let mut seen_sources = HashSet::new();
    let mut conflicts = Vec::new();

    for source_path in source_paths {
        let source_image_path = parse_virtual_path(source_path).0;
        if !seen_sources.insert(source_image_path.clone()) {
            continue;
        }

        let has_conflict = find_all_associated_files(&source_image_path)?
            .iter()
            .filter_map(|path| path.file_name())
            .any(|file_name| destination.join(file_name).exists());
        if has_conflict {
            conflicts.push(source_path.clone());
        }
    }

    Ok(conflicts)
}

#[cfg(test)]
mod transfer_conflict_tests {
    use super::*;

    #[test]
    fn associated_sidecar_conflict_counts_once_for_the_media_file() {
        let temporary = tempfile::tempdir().unwrap();
        let source_folder = temporary.path().join("source");
        let destination_folder = temporary.path().join("destination");
        fs::create_dir_all(&source_folder).unwrap();
        fs::create_dir_all(&destination_folder).unwrap();
        let source_path = source_folder.join("IMG_001.ORF");
        fs::write(&source_path, b"raw").unwrap();
        fs::write(source_folder.join("IMG_001.ORF.rrdata"), b"sidecar").unwrap();
        fs::write(
            destination_folder.join("IMG_001.ORF.rrdata"),
            b"existing sidecar",
        )
        .unwrap();

        let source_path = source_path.to_string_lossy().into_owned();
        let conflicts =
            find_file_transfer_conflicts(std::slice::from_ref(&source_path), &destination_folder)
                .unwrap();

        assert_eq!(conflicts, vec![source_path]);
    }
}

#[tauri::command]
pub async fn get_file_transfer_conflicts(
    source_paths: Vec<String>,
    destination_folder: String,
) -> Result<Vec<String>, String> {
    match tauri::async_runtime::spawn_blocking(move || {
        find_file_transfer_conflicts(&source_paths, Path::new(&destination_folder))
    })
    .await
    {
        Ok(result) => result,
        Err(error) => Err(format!("Task failed: {}", error)),
    }
}

#[tauri::command]
pub async fn copy_files(
    source_paths: Vec<String>,
    destination_folder: String,
    conflict_action: TransferConflictAction,
    app_handle: AppHandle,
) -> Result<(), String> {
    let dest_path = Path::new(&destination_folder);
    if !dest_path.is_dir() {
        return Err(format!(
            "Destination is not a folder: {}",
            destination_folder
        ));
    }

    let unique_source_images: HashSet<PathBuf> = source_paths
        .iter()
        .map(|p| parse_virtual_path(p).0)
        .collect();

    for source_image_path in &unique_source_images {
        crate::integrations::immich::ensure_local(&app_handle, source_image_path).await?;
    }

    let mut operations_to_perform = Vec::new();

    for source_image_path in &unique_source_images {
        let all_files_to_copy = find_all_associated_files(source_image_path)?;

        let source_parent = source_image_path
            .parent()
            .ok_or("Could not get parent directory")?;

        if source_parent != dest_path
            && let Some(conflict_path) = all_files_to_copy.iter().find(|source| {
                source
                    .file_name()
                    .is_some_and(|file_name| dest_path.join(file_name).exists())
            })
        {
            match conflict_action {
                TransferConflictAction::Abort => {
                    return Err(format!(
                        "Copy aborted: File already exists at destination: {}",
                        dest_path.join(conflict_path.file_name().unwrap()).display()
                    ));
                }
                TransferConflictAction::Ignore => continue,
                TransferConflictAction::Replace => {}
            }
        }

        if source_parent == dest_path {
            if matches!(
                conflict_action,
                TransferConflictAction::Replace | TransferConflictAction::Ignore
            ) {
                continue;
            }

            let stem = source_image_path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or("Could not get file stem")?;
            let extension = source_image_path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("");

            let mut counter = 1;
            let new_base_path = loop {
                let new_stem = format!("{}_copy_{}", stem, counter);
                let temp_path = source_parent.join(format!("{}.{}", new_stem, extension));
                if !temp_path.exists() {
                    break temp_path;
                }
                counter += 1;
            };

            for original_file in all_files_to_copy {
                let Some(new_dest_filename) =
                    renamed_companion(&original_file, source_image_path, &new_base_path)
                else {
                    continue;
                };
                operations_to_perform.push((original_file, dest_path.join(new_dest_filename)));
            }
        } else {
            for file_to_copy in all_files_to_copy {
                if let Some(file_name) = file_to_copy.file_name() {
                    let dest_file_path = dest_path.join(file_name);

                    if operations_to_perform
                        .iter()
                        .any(|(_, dest)| *dest == dest_file_path)
                    {
                        return Err(format!(
                            "Copy aborted: Multiple source files map to destination: {}",
                            dest_file_path.display()
                        ));
                    }

                    operations_to_perform.push((file_to_copy, dest_file_path));
                }
            }
        }
    }

    for (source, dest) in operations_to_perform {
        copy_entry(&app_handle, &source, &dest)
            .map_err(|e| format!("Copy failed for {}: {}", source.display(), e))?;
    }

    Ok(())
}

#[derive(Eq, PartialEq, Hash)]
enum DestinationKey {
    Folded(String),
    Exact(std::ffi::OsString),
}

fn destination_key(file_name: &std::ffi::OsStr) -> DestinationKey {
    match file_name.to_str() {
        Some(name) => DestinationKey::Folded(name.to_lowercase()),
        None => DestinationKey::Exact(file_name.to_os_string()),
    }
}

#[tauri::command]
pub async fn move_files(
    source_paths: Vec<String>,
    destination_folder: String,
    conflict_action: TransferConflictAction,
    app_handle: AppHandle,
) -> Result<HashMap<String, String>, String> {
    crate::video::project_files::settle_writes(&source_paths)?;
    let dest_path = Path::new(&destination_folder);
    if !dest_path.is_dir() {
        return Err(format!(
            "Destination is not a folder: {}",
            destination_folder
        ));
    }

    let unique_source_images: HashSet<PathBuf> = source_paths
        .iter()
        .map(|p| parse_virtual_path(p).0)
        .collect();

    for source_image_path in &unique_source_images {
        crate::integrations::immich::ensure_local(&app_handle, source_image_path).await?;
    }

    static MOVES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _move_guard = MOVES.lock().await;

    let mut operations_to_perform = Vec::new();
    let mut planned_destinations: HashMap<DestinationKey, PathBuf> = HashMap::new();
    let mut renames = HashMap::new();

    for source_image_path in &unique_source_images {
        let source_parent = source_image_path
            .parent()
            .ok_or("Could not get parent directory")?;

        let all_files_to_move = find_all_associated_files(source_image_path)?;
        if source_parent == dest_path {
            match conflict_action {
                TransferConflictAction::Abort => {
                    return Err(
                        "Cannot move files into the same folder they are already in.".to_string(),
                    );
                }
                TransferConflictAction::Replace | TransferConflictAction::Ignore => continue,
            }
        }

        if let Some(conflict_path) = all_files_to_move.iter().find(|source| {
            source
                .file_name()
                .is_some_and(|file_name| dest_path.join(file_name).exists())
        }) {
            match conflict_action {
                TransferConflictAction::Abort => {
                    return Err(format!(
                        "Move aborted: File already exists at destination: {}",
                        dest_path.join(conflict_path.file_name().unwrap()).display()
                    ));
                }
                TransferConflictAction::Ignore => continue,
                TransferConflictAction::Replace => {}
            }
        }

        let is_remote = crate::integrations::immich::is_remote(source_image_path);

        for file_to_move in &all_files_to_move {
            if let Some(file_name) = file_to_move.file_name() {
                let dest_file_path = dest_path.join(file_name);
                let dest_key = destination_key(file_name);

                if let Some(existing_dest) = planned_destinations.get(&dest_key) {
                    let detail = if *existing_dest != dest_file_path {
                        let existing_name = existing_dest
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy();
                        format!(" (conflicts with {} ignoring case)", existing_name)
                    } else {
                        String::new()
                    };
                    return Err(format!(
                        "Move aborted: File already exists at destination: {}{}",
                        dest_file_path.display(),
                        detail
                    ));
                }

                if dest_file_path.exists() {
                    return Err(format!(
                        "Move aborted: Multiple source files map to destination: {}",
                        dest_file_path.display()
                    ));
                }

                planned_destinations.insert(dest_key, dest_file_path.clone());
                operations_to_perform.push((file_to_move.clone(), dest_file_path, is_remote));
            }
        }

        if is_remote {
            continue;
        }
        let dest_image_path = dest_path.join(source_image_path.file_name().unwrap());
        renames.insert(
            source_image_path.to_string_lossy().into_owned(),
            dest_image_path.to_string_lossy().into_owned(),
        );
    }

    let mut moved = HashSet::new();
    let mut moved_pairs = Vec::new();
    let mut result = Ok(());
    for (source, dest, is_remote) in operations_to_perform {
        if is_remote {
            if let Err(e) = fs::copy(&source, &dest) {
                result = Err(format!("Copy failed for {}: {}", source.display(), e));
                break;
            }
        } else if fs::rename(&source, &dest).is_err() {
            if let Err(e) = fs::copy(&source, &dest) {
                result = Err(format!(
                    "Move failed during copy for {}: {}",
                    source.display(),
                    e
                ));
                break;
            }

            if let Err(e) = fs::remove_file(&source) {
                log::warn!(
                    "Moved file successfully, but failed to delete original {}: {}",
                    source.display(),
                    e
                );
            }
        }
        if !is_remote {
            moved_pairs.push((source.clone(), dest));
        }
        moved.insert(source);
    }

    crate::catalog::index::note_paths_moved(&moved_pairs);
    renames.retain(|source, _| moved.contains(Path::new(source)));
    sync_album_path_changes(&app_handle, Some(&renames), None, None);

    result.map(|_| renames)
}

#[tauri::command]
pub fn show_in_finder(path: String) -> Result<(), String> {
    let (source_path, _) = parse_virtual_path(&path);

    #[cfg(target_os = "windows")]
    {
        let source_path_str = source_path.to_string_lossy().to_string();
        Command::new("explorer")
            .args(["/select,", &source_path_str])
            .spawn()
            .map_err(|e| e.to_string())?;
    }

    #[cfg(target_os = "macos")]
    {
        let source_path_str = source_path.to_string_lossy().to_string();
        Command::new("open")
            .args(["-R", &source_path_str])
            .spawn()
            .map_err(|e| e.to_string())?;
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(parent) = source_path.parent() {
            Command::new("xdg-open")
                .arg(parent)
                .spawn()
                .map_err(|e| e.to_string())?;
        } else {
            return Err("Could not get parent directory".into());
        }
    }

    #[cfg(target_os = "android")]
    {
        let _ = source_path;
        Err("Show in File Manager is not natively supported via CLI on Android.".into())
    }

    #[cfg(target_os = "ios")]
    {
        let _ = source_path;
        Err("Show in File Manager is not supported on iOS.".into())
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        Ok(())
    }
}

pub(crate) fn delete_permanently(files: &[PathBuf]) {
    for path in files {
        let removed = if path.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        if let Err(e) = removed {
            log::warn!("Failed to delete {}: {}", path.display(), e);
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn move_to_trash(files: &[PathBuf]) {
    let recyclable = files
        .iter()
        .filter(|file| crate::catalog::index::roots::has_recycle_bin(file));
    if let Err(e) = trash::delete_all(recyclable) {
        log::warn!("Failed to move files to the trash: {}", e);
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn move_to_trash(files: &[PathBuf]) {
    if let Err(e) = trash::delete_all(files) {
        log::warn!("Failed to move files to the trash: {}", e);
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn move_to_trash(files: &[PathBuf]) {
    if !Path::new("/.flatpak-info").exists() {
        if let Err(e) = trash::delete_all(files) {
            log::warn!("Failed to move files to the trash: {}", e);
        }
        return;
    }
    zbus::block_on(async {
        let portal = match zbus::Connection::session().await {
            Ok(connection) => {
                zbus::Proxy::new(
                    &connection,
                    "org.freedesktop.portal.Desktop",
                    "/org/freedesktop/portal/desktop",
                    "org.freedesktop.portal.Trash",
                )
                .await
            }
            Err(e) => Err(e),
        };
        let portal = match portal {
            Ok(portal) => portal,
            Err(e) => {
                log::warn!("The trash portal is unavailable: {}", e);
                return;
            }
        };
        for path in files {
            use std::os::unix::fs::OpenOptionsExt;
            let opened = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
                .open(path);
            let trashed = match opened {
                Ok(file) => portal
                    .call::<_, _, u32>("TrashFile", &(zbus::Fd::from(&file),))
                    .await
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            if !matches!(trashed, Ok(1)) {
                log::warn!(
                    "Failed to move {} to the trash: {:?}",
                    path.display(),
                    trashed
                );
            }
        }
    });
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub(crate) fn move_to_trash(_files: &[PathBuf]) {}

fn remove_files_of(
    app_handle: &AppHandle,
    files_by_path: Vec<(String, Vec<PathBuf>)>,
    permanently: bool,
) -> Result<Vec<String>, String> {
    let files: Vec<PathBuf> = files_by_path
        .iter()
        .flat_map(|(_, files)| files.iter().cloned())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if files.is_empty() {
        return Ok(Vec::new());
    }

    if permanently {
        delete_permanently(&files);
    } else {
        move_to_trash(&files);
    }

    let (kept, removed): (Vec<PathBuf>, Vec<PathBuf>) =
        files.into_iter().partition(|file| file.exists());
    let kept: HashSet<PathBuf> = kept.into_iter().collect();
    let mut deletions: HashSet<String> = removed
        .iter()
        .filter(|file| is_supported_image_file(file) || is_video_file(file))
        .map(|file| file.to_string_lossy().into_owned())
        .collect();
    let mut not_removed = Vec::new();
    for (path, files) in files_by_path {
        if files.iter().any(|file| kept.contains(file)) {
            not_removed.push(path);
        } else {
            deletions.insert(path);
        }
    }

    sync_album_path_changes(app_handle, None, Some(&deletions), None);
    crate::catalog::index::note_paths_deleted(&removed);

    if permanently && !not_removed.is_empty() {
        return Err(format!("{} could not be deleted", not_removed.len()));
    }
    Ok(not_removed)
}

#[tauri::command]
pub fn delete_files_from_disk(
    paths: Vec<String>,
    permanently: bool,
    app_handle: AppHandle,
) -> Result<Vec<String>, String> {
    crate::library::sidecars::ensure_online(&paths)?;
    crate::video::project_files::settle_writes(&paths)?;
    let paths = crate::integrations::immich::trash_remote(&app_handle, paths, false)?;
    let files_by_path = paths
        .into_iter()
        .map(|path_str| {
            let (source_path, sidecar_path) = parse_virtual_path(&path_str);
            let files = if path_str.contains("?vc=") {
                if sidecar_path.exists() {
                    vec![sidecar_path]
                } else {
                    Vec::new()
                }
            } else {
                find_all_associated_files(&source_path)
                    .map(|files| files.into_iter().filter(|file| file.exists()).collect())
                    .unwrap_or_else(|e| {
                        log::warn!(
                            "Could not find associated files for {}: {}",
                            source_path.display(),
                            e
                        );
                        Vec::new()
                    })
            };
            (path_str, files)
        })
        .collect();

    remove_files_of(&app_handle, files_by_path, permanently)
}

fn deletion_stem_for(filename: &str) -> Option<&str> {
    let image_filename = if let Some((image_name, _)) = parse_sidecar_name(filename) {
        image_name
    } else if filename.ends_with(".rrexif") {
        filename.trim_end_matches(".rrexif")
    } else if is_supported_image_file(filename) || is_video_file(filename) {
        filename
    } else {
        return None;
    };
    Path::new(image_filename)
        .file_stem()
        .and_then(|s| s.to_str())
}

#[tauri::command]
pub fn delete_files_with_associated(
    paths: Vec<String>,
    permanently: bool,
    app_handle: AppHandle,
) -> Result<Vec<String>, String> {
    crate::library::sidecars::ensure_online(&paths)?;
    crate::video::project_files::settle_writes(&paths)?;
    let paths = crate::integrations::immich::trash_remote(&app_handle, paths, true)?;

    let stem_of = |source_path: &Path| {
        Some((
            source_path.parent()?.to_path_buf(),
            source_path.file_stem()?.to_str()?.to_string(),
        ))
    };
    let mut stems_by_dir: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    for path_str in &paths {
        let (source_path, _) = parse_virtual_path(path_str);
        if !is_video_project_file(&source_path)
            && let Some((parent, stem)) = stem_of(&source_path)
        {
            stems_by_dir.entry(parent).or_default().insert(stem);
        }
    }

    let mut files_by_stem: HashMap<(PathBuf, String), Vec<PathBuf>> = HashMap::new();
    for (parent_dir, stems_to_delete) in stems_by_dir {
        if let Ok(entries) = fs::read_dir(&parent_dir) {
            for entry in entries.filter_map(Result::ok) {
                let entry_path = entry.path();
                if !entry_path.is_file() {
                    continue;
                }

                let entry_filename = entry.file_name();
                let entry_filename_str = entry_filename.to_string_lossy();

                if let Some(stem) = deletion_stem_for(&entry_filename_str)
                    && stems_to_delete.contains(stem)
                {
                    let files = files_by_stem
                        .entry((parent_dir.clone(), stem.to_string()))
                        .or_default();
                    if is_video_file(&entry_path) {
                        files.extend(find_all_associated_files(&entry_path).unwrap_or_default());
                    } else {
                        if is_supported_image_file(&entry_path) {
                            files.extend(crate::metadata::xmp::associated_xmp_paths(&entry_path));
                        }
                        files.push(entry_path);
                    }
                }
            }
        }
    }

    let files_by_path = paths
        .into_iter()
        .map(|path_str| {
            let (source_path, _) = parse_virtual_path(&path_str);
            let files = if !is_video_project_file(&source_path) {
                stem_of(&source_path)
                    .and_then(|key| files_by_stem.get(&key).cloned())
                    .unwrap_or_default()
            } else if source_path.is_file() {
                vec![source_path]
            } else {
                Vec::new()
            };
            (path_str, files)
        })
        .collect();

    remove_files_of(&app_handle, files_by_path, permanently)
}

#[tauri::command]
pub async fn import_files(
    source_paths: Vec<String>,
    destination_folder: String,
    settings: ImportSettings,
    app_handle: AppHandle,
) -> Result<(), String> {
    let total_files = source_paths.len();
    let _ = app_handle.emit("import-start", serde_json::json!({ "total": total_files }));

    tauri::async_runtime::spawn_blocking(move || {
        for (i, source_path_str) in source_paths.iter().enumerate() {
            let _ = app_handle.emit(
                "import-progress",
                serde_json::json!({ "current": i, "total": total_files, "path": source_path_str }),
            );

            let import_result: Result<(), String> = (|| {
                #[cfg(target_os = "android")]
                if is_android_content_uri(source_path_str) {
                    let resolved_name = resolve_android_content_uri_name(source_path_str)?;
                    let source_bytes = read_android_content_uri(source_path_str)?;
                    let source_name_path = Path::new(&resolved_name);
                    let file_date = exif_processing::get_creation_date_from_bytes(
                        &resolved_name,
                        &source_bytes,
                    );

                    let mut final_dest_folder = PathBuf::from(&destination_folder);
                    if settings.organize_by_date {
                        let date_format_str = settings
                            .date_folder_format
                            .replace("YYYY", "%Y")
                            .replace("MM", "%m")
                            .replace("DD", "%d");
                        let subfolder = file_date
                            .with_timezone(&chrono::Local)
                            .format(&date_format_str)
                            .to_string();
                        final_dest_folder.push(subfolder);
                    }

                    fs::create_dir_all(&final_dest_folder)
                        .map_err(|e| format!("Failed to create destination folder: {}", e))?;

                    let new_stem = generate_filename_from_template(
                        &settings.filename_template,
                        source_name_path,
                        i + 1,
                        total_files,
                        &file_date,
                    );
                    let extension = source_name_path
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    let new_filename = format!("{}.{}", new_stem, extension);
                    let dest_file_path = final_dest_folder.join(new_filename);

                    if dest_file_path.exists() {
                        return Err(format!(
                            "File already exists at destination: {}",
                            dest_file_path.display()
                        ));
                    }

                    fs::write(&dest_file_path, source_bytes).map_err(|e| e.to_string())?;

                    if settings.delete_after_import {
                        log::info!(
                            "Skipping delete_after_import for Android content URI source: {}",
                            source_path_str
                        );
                    }

                    return Ok(());
                }

                let (source_path, source_sidecar) = parse_virtual_path(source_path_str);
                if !source_path.exists() {
                    return Err(format!("Source file not found: {}", source_path_str));
                }

                let file_date = exif_processing::get_creation_date_from_path(&source_path);

                let mut final_dest_folder = PathBuf::from(&destination_folder);
                if settings.organize_by_date {
                    let date_format_str = settings
                        .date_folder_format
                        .replace("YYYY", "%Y")
                        .replace("MM", "%m")
                        .replace("DD", "%d");
                    let subfolder = file_date
                        .with_timezone(&chrono::Local)
                        .format(&date_format_str)
                        .to_string();
                    final_dest_folder.push(subfolder);
                }

                fs::create_dir_all(&final_dest_folder)
                    .map_err(|e| format!("Failed to create destination folder: {}", e))?;

                let new_stem = generate_filename_from_template(
                    &settings.filename_template,
                    &source_path,
                    i + 1,
                    total_files,
                    &file_date,
                );
                let extension = source_path
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                let new_filename = format!("{}.{}", new_stem, extension);
                let dest_file_path = final_dest_folder.join(new_filename);

                if dest_file_path.exists() {
                    return Err(format!(
                        "File already exists at destination: {}",
                        dest_file_path.display()
                    ));
                }

                fs::copy(&source_path, &dest_file_path).map_err(|e| e.to_string())?;
                if source_sidecar.exists()
                    && let Some(dest_str) = dest_file_path.to_str()
                {
                    let (_, dest_sidecar) = parse_virtual_path(dest_str);
                    fs::copy(&source_sidecar, &dest_sidecar).map_err(|e| e.to_string())?;
                }

                let mut source_rrexif_name = source_path.file_name().unwrap().to_os_string();
                source_rrexif_name.push(".rrexif");
                let source_rrexif = source_path.with_file_name(source_rrexif_name);

                if source_rrexif.exists() {
                    let mut dest_rrexif_name = dest_file_path.file_name().unwrap().to_os_string();
                    dest_rrexif_name.push(".rrexif");
                    let dest_rrexif = dest_file_path.with_file_name(dest_rrexif_name);
                    let _ = fs::copy(&source_rrexif, &dest_rrexif);
                }

                if settings.delete_after_import {
                    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
                    {
                        if let Err(trash_error) = trash::delete(&source_path) {
                            log::warn!(
                                "Failed to trash source file {}: {}. Deleting permanently.",
                                source_path.display(),
                                trash_error
                            );
                            fs::remove_file(&source_path).map_err(|e| e.to_string())?;
                        }
                        if source_sidecar.exists()
                            && let Err(trash_error) = trash::delete(&source_sidecar)
                        {
                            log::warn!(
                                "Failed to trash source sidecar {}: {}. Deleting permanently.",
                                source_sidecar.display(),
                                trash_error
                            );
                            fs::remove_file(&source_sidecar).map_err(|e| e.to_string())?;
                        }
                        if source_rrexif.exists() {
                            let _ = fs::remove_file(&source_rrexif);
                        }
                    }

                    #[cfg(not(any(
                        target_os = "windows",
                        target_os = "macos",
                        target_os = "linux"
                    )))]
                    {
                        fs::remove_file(&source_path).map_err(|e| e.to_string())?;
                        if source_sidecar.exists() {
                            fs::remove_file(&source_sidecar).map_err(|e| e.to_string())?;
                        }
                        if source_rrexif.exists() {
                            let _ = fs::remove_file(&source_rrexif);
                        }
                    }
                }

                Ok(())
            })();

            if let Err(e) = import_result {
                eprintln!("Failed to import {}: {}", source_path_str, e);
                let _ = app_handle.emit("import-error", e);
                continue;
            }
        }

        let _ = app_handle.emit(
            "import-progress",
            serde_json::json!({ "current": total_files, "total": total_files, "path": "" }),
        );
        let _ = app_handle.emit("import-complete", ());
    });

    Ok(())
}

static PADDED_SEQUENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{sequence:(\d{1,2})\}").unwrap());

pub fn generate_filename_from_template(
    template: &str,
    original_path: &std::path::Path,
    sequence: usize,
    total: usize,
    file_date: &DateTime<Utc>,
) -> String {
    let stem = original_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    let sequence_str = format!(
        "{:0width$}",
        sequence,
        width = total.to_string().len().max(1)
    );
    let local_date = file_date.with_timezone(&chrono::Local);
    let stem_prefix = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let filename_number = &stem[stem_prefix.len()..];

    let mut result = template.to_string();
    result = result.replace("{original_filename}", stem);
    result = result.replace("{original_filename_number}", filename_number);
    result = result.replace("{sequence}", &sequence_str);
    result = PADDED_SEQUENCE
        .replace_all(&result, |caps: &regex::Captures| {
            let width: usize = caps[1].parse().unwrap_or(0);
            format!("{:0width$}", sequence)
        })
        .into_owned();
    result = result.replace("{YYYY}", &local_date.format("%Y").to_string());
    result = result.replace("{MM}", &local_date.format("%m").to_string());
    result = result.replace("{DD}", &local_date.format("%d").to_string());
    result = result.replace("{hh}", &local_date.format("%H").to_string());
    result = result.replace("{mm}", &local_date.format("%M").to_string());
    result = result.replace("{ss}", &local_date.format("%S").to_string());

    result
}

#[tauri::command]
pub fn rename_files(
    paths: Vec<String>,
    name_template: String,
    app_handle: AppHandle,
) -> Result<Vec<String>, String> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    crate::video::project_files::settle_writes(&paths)?;

    // An image and its virtual copies share one file, so rename each file once.
    let mut original_paths: Vec<PathBuf> = Vec::new();
    for path_str in &paths {
        let (original_path, _) = parse_virtual_path(path_str);
        if !original_paths.contains(&original_path) {
            original_paths.push(original_path);
        }
    }

    let mut operations: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut renames = HashMap::new();

    for (i, original_path) in original_paths.iter().enumerate() {
        let original_path = original_path.clone();
        if !original_path.exists() {
            return Err(format!("File not found: {}", original_path.display()));
        }

        let parent = original_path
            .parent()
            .ok_or("Could not get parent directory")?;
        let extension = original_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("");

        let file_date = exif_processing::get_creation_date_from_path(&original_path);

        let new_stem = generate_filename_from_template(
            &name_template,
            &original_path,
            i + 1,
            original_paths.len(),
            &file_date,
        );
        let new_filename = format!("{}.{}", new_stem, extension);
        let new_path = parent.join(new_filename);

        let case_only_rename = new_path != original_path
            && new_path.to_string_lossy().to_lowercase()
                == original_path.to_string_lossy().to_lowercase()
            && !fs::read_dir(parent).is_ok_and(|entries| {
                entries
                    .filter_map(Result::ok)
                    .any(|entry| Some(entry.file_name().as_os_str()) == new_path.file_name())
            });

        if new_path.exists() && new_path != original_path && !case_only_rename {
            return Err(format!(
                "A file with the name {} already exists.",
                new_path.display()
            ));
        }

        if operations.iter().any(|(other_original, other_new)| {
            *other_new == new_path && *other_original != original_path
        }) {
            return Err(format!(
                "More than one file would be renamed to {}.",
                new_path.display()
            ));
        }

        operations.push((original_path, new_path));
    }

    let mut sidecar_operations: Vec<Vec<(PathBuf, PathBuf)>> = Vec::new();
    for (original_path, new_path) in &operations {
        let parent = original_path
            .parent()
            .ok_or("Could not get parent directory")?;
        let mut image_sidecars = Vec::new();
        for companion in find_all_associated_files(original_path)?
            .into_iter()
            .skip(1)
        {
            let Some(name) = renamed_companion(&companion, original_path, new_path) else {
                continue;
            };
            let target = parent.join(name);
            let planned = sidecar_operations
                .iter()
                .flatten()
                .chain(&image_sidecars)
                .find(|(_, other)| *other == target);
            match planned {
                Some((source, _)) if *source == companion => continue,
                Some(_) => {
                    return Err(format!(
                        "More than one file would be renamed to {}.",
                        target.display()
                    ));
                }
                None if rename_target_taken(&companion, &target) => {
                    return Err(format!(
                        "A file with the name {} already exists.",
                        target.display()
                    ));
                }
                None => image_sidecars.push((companion, target)),
            }
        }
        sidecar_operations.push(image_sidecars);
    }

    let mut moved_pairs = Vec::new();
    for (image_operation, image_sidecars) in operations.into_iter().zip(sidecar_operations) {
        for (index, (old_path, new_path)) in std::iter::once(image_operation)
            .chain(image_sidecars)
            .enumerate()
        {
            if let Err(e) = fs::rename(&old_path, &new_path) {
                log::warn!(
                    "Failed to rename {} to {}: {}",
                    old_path.display(),
                    new_path.display(),
                    e
                );
                if index == 0 {
                    break;
                }
                continue;
            }

            let old_str = old_path.to_string_lossy().into_owned();
            let new_str = new_path.to_string_lossy().into_owned();

            renames.insert(old_str, new_str);
            moved_pairs.push((old_path, new_path));
        }
    }

    crate::catalog::index::note_paths_moved(&moved_pairs);
    sync_album_path_changes(&app_handle, Some(&renames), None, None);

    // One entry per input path, in order, keeping virtual copy ids; unrenamed files keep their path.
    let final_new_paths = paths
        .iter()
        .map(|path_str| {
            let (base, copy_suffix) = match path_str.rsplit_once("?vc=") {
                Some((base, id)) => (base, format!("?vc={}", id)),
                None => (path_str.as_str(), String::new()),
            };
            let new_base = renames.get(base).map_or(base, String::as_str);
            format!("{}{}", new_base, copy_suffix)
        })
        .collect();

    Ok(final_new_paths)
}

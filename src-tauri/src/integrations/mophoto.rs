use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    id: uuid::Uuid,
    expires: u64,
    action: Action,
    revision: Option<uuid::Uuid>,
    adjustments: Option<std::collections::BTreeMap<String, f64>>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Current,
    Adjust,
    Compare,
}

fn directory(photo: &str) -> Result<PathBuf, String> {
    let path = Path::new(photo);
    if !path.is_absolute() || photo.starts_with(['\\', '/']) && cfg!(windows) {
        return Err("local path required".into());
    }
    let parent = path.parent().ok_or("missing parent")?;
    let dir = parent.join(".mophoto");
    if dir.is_symlink() || dir.exists() && dir.canonicalize().map_err(|e| e.to_string())?
        != parent.canonicalize().map_err(|e| e.to_string())?.join(".mophoto")
    {
        return Err("invalid MoPhoto directory".into());
    }
    Ok(dir)
}

#[tauri::command]
pub fn mophoto_take(photo: String) -> Result<Option<Request>, String> {
    let path = directory(&photo)?.join("live.request.json");
    if !path.exists() {
        return Ok(None);
    }
    if path.is_symlink() || !path.is_file() {
        return Err("invalid request".into());
    }
    let mut bytes = vec![];
    fs::File::open(&path)
        .and_then(|file| file.take(8193).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > 8192 {
        return Err("oversized request".into());
    }
    let request = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    fs::remove_file(path).map_err(|e| e.to_string())?;
    Ok(Some(request))
}

#[tauri::command]
pub fn mophoto_reply(photo: String, id: uuid::Uuid, result: serde_json::Value) -> Result<(), String> {
    let dir = directory(&photo)?;
    let tmp = dir.join(format!("live.{id}.tmp"));
    let dest = dir.join(format!("live.{id}.json"));
    let data = serde_json::to_vec(&result).map_err(|e| e.to_string())?;
    if data.len() > 8192 || dest.exists() {
        return Err("invalid reply".into());
    }
    let mut file = fs::File::create_new(&tmp).map_err(|e| e.to_string())?;
    file.write_all(&data).map_err(|e| e.to_string())?;
    drop(file);
    fs::rename(tmp, dest).map_err(|e| e.to_string())
}

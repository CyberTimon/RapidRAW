use tauri::{AppHandle, Url};

use super::registry::{self, AssetDetails, RemoteImage};
use super::{files, resolve, session};

pub fn handle(app_handle: &AppHandle, urls: Vec<Url>) {
    for url in urls {
        let Some(asset_id) = asset_id(&url) else {
            log::warn!("Ignoring unsupported link {url}");
            continue;
        };
        let app_handle = app_handle.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = open(&app_handle, &asset_id).await {
                log::error!("Could not open Immich asset {asset_id}: {e}");
            }
        });
    }
}

fn asset_id(url: &Url) -> Option<String> {
    if url.scheme() != "rapidraw" || !url.host_str()?.eq_ignore_ascii_case("immich") {
        return None;
    }
    let mut segments = url.path_segments()?.filter(|segment| !segment.is_empty());
    match (segments.next(), segments.next(), segments.next()) {
        (Some("asset"), Some(id), None) => uuid::Uuid::parse_str(id).ok().map(|id| id.to_string()),
        _ => None,
    }
}

async fn open(app_handle: &AppHandle, asset_id: &str) -> Result<(), String> {
    let session = session(app_handle)?;
    let asset = session.client.asset(asset_id).await?;
    let path = resolve::cache_path(&asset, &session.cache_dir);
    registry::set_details(
        &asset.id,
        AssetDetails {
            modified: asset.file_modified_at.clone(),
            checksum: asset.checksum.clone(),
            original_path: asset.original_path.clone(),
        },
    );
    registry::insert(
        path.clone(),
        RemoteImage {
            asset_id: asset.id.clone(),
            listed_asset_id: asset.id.clone(),
            album_id: None,
        },
    );
    files::ensure_local(app_handle, &path).await?;
    crate::app::launch_request::open_paths(app_handle, vec![path.to_string_lossy().into_owned()]);
    Ok(())
}

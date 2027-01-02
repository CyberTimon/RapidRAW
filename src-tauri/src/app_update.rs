#[cfg(desktop)]
mod desktop {
    use serde::Serialize;
    use tauri::{AppHandle, Emitter, Runtime, plugin::TauriPlugin};
    use tauri_plugin_updater::{Updater, UpdaterExt};

    const PUBKEY: Option<&str> = option_env!("RAPIDRAW_UPDATER_PUBKEY");
    const REPO: Option<&str> = option_env!("RAPIDRAW_UPDATER_REPO");

    #[derive(Serialize, Clone)]
    struct UpdateProgress {
        downloaded: u64,
        total: Option<u64>,
    }

    pub fn source() -> Option<(&'static str, &'static str)> {
        let pubkey = PUBKEY.map(str::trim).filter(|k| !k.is_empty())?;
        let repo = REPO.map(str::trim).filter(|r| r.contains('/'))?;
        Some((pubkey, repo))
    }

    pub fn plugin<R: Runtime>() -> Option<TauriPlugin<R, tauri_plugin_updater::Config>> {
        let (pubkey, _) = source()?;
        Some(tauri_plugin_updater::Builder::new().pubkey(pubkey).build())
    }

    fn updater(app: &AppHandle) -> Result<Updater, String> {
        let (_, repo) = source().ok_or("In-app updates are not available in this build")?;
        let url = format!("https://github.com/{repo}/releases/latest/download/latest.json");
        let endpoint = url
            .parse()
            .map_err(|e| format!("Invalid update URL {url}: {e}"))?;
        app.updater_builder()
            .endpoints(vec![endpoint])
            .and_then(|b| b.build())
            .map_err(|e| e.to_string())
    }

    pub async fn check(app: AppHandle) -> Result<Option<String>, String> {
        let update = updater(&app)?.check().await.map_err(|e| e.to_string())?;
        Ok(update.map(|u| u.version))
    }

    pub async fn install(app: AppHandle) -> Result<(), String> {
        let update = updater(&app)?
            .check()
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Already on the latest version")?;
        let mut downloaded: u64 = 0;
        update
            .download_and_install(
                |chunk, total| {
                    downloaded += chunk as u64;
                    let _ = app.emit("app-update-progress", UpdateProgress { downloaded, total });
                },
                || {},
            )
            .await
            .map_err(|e| e.to_string())?;
        app.restart()
    }
}

#[cfg(desktop)]
pub use desktop::plugin;

#[tauri::command]
pub fn app_update_supported() -> bool {
    #[cfg(desktop)]
    return desktop::source().is_some();
    #[cfg(not(desktop))]
    return false;
}

#[tauri::command]
pub async fn check_app_update(app: tauri::AppHandle) -> Result<Option<String>, String> {
    #[cfg(desktop)]
    return desktop::check(app).await;
    #[cfg(not(desktop))]
    {
        let _ = app;
        Ok(None)
    }
}

#[tauri::command]
pub async fn install_app_update(app: tauri::AppHandle) -> Result<(), String> {
    #[cfg(desktop)]
    return desktop::install(app).await;
    #[cfg(not(desktop))]
    {
        let _ = app;
        Err("In-app updates are not available on this platform".to_string())
    }
}

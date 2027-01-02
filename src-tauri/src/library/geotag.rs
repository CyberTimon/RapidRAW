use std::collections::HashMap;
use std::path::Path;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::library::sidecars::parse_virtual_path;
use crate::metadata::exif_processing::{read_exif_data_from_bytes, read_rrexif_sidecar};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoLocation {
    lat: f64,
    lon: f64,
    edited: bool,
}

fn parse_dms(value: &str) -> Option<f64> {
    let mut parts = value.split_whitespace();
    let mut next = |unit: &str| -> Option<f64> {
        let number = parts.next()?.parse::<f64>().ok()?;
        (parts.next()? == unit).then_some(number)
    };
    let degrees = next("deg")?;
    let minutes = next("min")?;
    let seconds = next("sec")?;
    Some(degrees + minutes / 60.0 + seconds / 3600.0)
}

fn signed(value: f64, reference: &str, negative: &str) -> f64 {
    if reference.trim().eq_ignore_ascii_case(negative) {
        -value
    } else {
        value
    }
}

fn gps_from_exif(exif: &HashMap<String, String>) -> Option<(f64, f64)> {
    let lat = parse_dms(exif.get("GPSLatitude")?)?;
    let lon = parse_dms(exif.get("GPSLongitude")?)?;
    let lat = signed(lat, exif.get("GPSLatitudeRef")?, "S");
    let lon = signed(lon, exif.get("GPSLongitudeRef")?, "W");
    let valid = lat.abs() <= 90.0 && lon.abs() <= 180.0 && (lat, lon) != (0.0, 0.0);
    valid.then_some((lat, lon))
}

fn exif_location(source_path: &Path) -> Option<(f64, f64)> {
    let exif = read_rrexif_sidecar(source_path).or_else(|| {
        let bytes = crate::library::file_ops::read_file_mapped(source_path).ok()?;
        Some(read_exif_data_from_bytes(
            &source_path.to_string_lossy(),
            &bytes,
        ))
    })?;
    gps_from_exif(&exif)
}

fn location_of(path: &str) -> Option<PhotoLocation> {
    let (source_path, sidecar_path) = parse_virtual_path(path);
    let metadata = crate::metadata::xmp::load_shown(&source_path, &sidecar_path, false);
    if let Some(gps) = metadata.meta.gps {
        return Some(PhotoLocation {
            lat: gps.lat,
            lon: gps.lon,
            edited: true,
        });
    }
    let (lat, lon) = exif_location(&source_path)?;
    Some(PhotoLocation {
        lat,
        lon,
        edited: false,
    })
}

#[tauri::command]
pub async fn photo_locations(paths: Vec<String>) -> Result<HashMap<String, PhotoLocation>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        paths
            .into_par_iter()
            .filter_map(|path| location_of(&path).map(|location| (path, location)))
            .collect()
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))
}

const NOMINATIM_URL: &str = "https://nominatim.openstreetmap.org/search";
const SEARCH_LIMIT: usize = 6;

#[derive(Serialize)]
pub struct Place {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct SearchArea {
    pub lat: f64,
    pub lon: f64,
    pub lat_span: f64,
    pub lon_span: f64,
}

#[derive(Deserialize)]
struct NominatimPlace {
    display_name: String,
    lat: String,
    lon: String,
}

#[tauri::command]
pub async fn search_places(
    app: tauri::AppHandle,
    query: String,
    near: Option<SearchArea>,
) -> Result<Vec<Place>, String> {
    let query = query.trim().to_string();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    #[cfg(target_os = "macos")]
    {
        let (send, receive) = tokio::sync::oneshot::channel();
        let search_query = query.clone();
        app.run_on_main_thread(move || {
            crate::library::apple_map::search(search_query, near, move |places| {
                let _ = send.send(places);
            })
        })
        .map_err(|e| e.to_string())?;
        let mut places = receive.await.unwrap_or_default();
        places.truncate(SEARCH_LIMIT);
        if !places.is_empty() {
            return Ok(places);
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = &app;
    nominatim_search(&query, near).await
}

async fn nominatim_search(query: &str, near: Option<SearchArea>) -> Result<Vec<Place>, String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!(
            "RapidRAW/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/CyberTimon/RapidRAW)"
        ))
        .build()
        .map_err(|e| e.to_string())?;
    let mut params = vec![
        ("q", query.to_string()),
        ("format", "jsonv2".to_string()),
        ("limit", SEARCH_LIMIT.to_string()),
    ];
    if let Some(area) = near {
        params.push((
            "viewbox",
            format!(
                "{},{},{},{}",
                area.lon - area.lon_span / 2.0,
                area.lat + area.lat_span / 2.0,
                area.lon + area.lon_span / 2.0,
                area.lat - area.lat_span / 2.0
            ),
        ));
    }
    let url = reqwest::Url::parse_with_params(NOMINATIM_URL, &params).map_err(|e| e.to_string())?;
    let places: Vec<NominatimPlace> = client
        .get(url)
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    Ok(places
        .into_iter()
        .filter_map(|place| {
            Some(Place {
                name: place.display_name,
                lat: place.lat.parse().ok()?,
                lon: place.lon.parse().ok()?,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exif(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn parses_degrees_minutes_seconds() {
        let value = parse_dms("35 deg 39 min 36 sec").unwrap();
        assert!((value - 35.66).abs() < 1e-9);
        assert_eq!(parse_dms("35 deg 39 min"), None);
        assert_eq!(parse_dms("north"), None);
    }

    #[test]
    fn applies_hemisphere_references() {
        let map = exif(&[
            ("GPSLatitude", "33 deg 52 min 4.8 sec"),
            ("GPSLatitudeRef", "S"),
            ("GPSLongitude", "151 deg 12 min 36 sec"),
            ("GPSLongitudeRef", "E"),
        ]);
        let (lat, lon) = gps_from_exif(&map).unwrap();
        assert!((lat + 33.868).abs() < 1e-9);
        assert!((lon - 151.21).abs() < 1e-9);
    }

    #[test]
    fn ignores_missing_or_null_island_coordinates() {
        assert_eq!(
            gps_from_exif(&exif(&[("GPSLatitude", "1 deg 0 min 0 sec")])),
            None
        );
        let zero = exif(&[
            ("GPSLatitude", "0 deg 0 min 0 sec"),
            ("GPSLatitudeRef", "N"),
            ("GPSLongitude", "0 deg 0 min 0 sec"),
            ("GPSLongitudeRef", "E"),
        ]);
        assert_eq!(gps_from_exif(&zero), None);
    }
}

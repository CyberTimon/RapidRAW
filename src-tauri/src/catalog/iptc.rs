use crate::library::sidecars::{parse_virtual_path, update_metadata_for_paths};
use crate::metadata::sidecar::Meta;
use crate::metadata::xmp::load_shown;
use rayon::prelude::*;
use serde::{Deserialize, Deserializer};
use std::collections::HashMap;

fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct LocationPatch {
    pub sublocation: Option<String>,
    pub city: Option<String>,
    pub state: Option<String>,
    pub country: Option<String>,
    pub country_code: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MetaPatch {
    pub title: Option<String>,
    pub caption: Option<String>,
    pub creator: Option<String>,
    pub copyright: Option<String>,
    #[serde(deserialize_with = "present")]
    pub location: Option<Option<LocationPatch>>,
}

fn set_text(value: &Option<String>, target: &mut String) {
    if let Some(value) = value {
        *target = value.trim().to_string();
    }
}

impl MetaPatch {
    fn apply(&self, meta: &mut Meta) {
        set_text(&self.title, &mut meta.title);
        set_text(&self.caption, &mut meta.caption);
        set_text(&self.creator, &mut meta.creator);
        set_text(&self.copyright, &mut meta.copyright);
        match &self.location {
            Some(Some(patch)) => {
                let mut location = meta.location.take().unwrap_or_default();
                set_text(&patch.sublocation, &mut location.sublocation);
                set_text(&patch.city, &mut location.city);
                set_text(&patch.state, &mut location.state);
                set_text(&patch.country, &mut location.country);
                set_text(&patch.country_code, &mut location.country_code);
                meta.location = (!location.is_empty()).then_some(location);
            }
            Some(None) => meta.location = None,
            None => {}
        }
    }
}

#[tauri::command]
pub fn set_meta_for_paths(paths: Vec<String>, patch: MetaPatch) -> Result<(), String> {
    update_metadata_for_paths(&paths, |metadata| patch.apply(&mut metadata.meta));
    Ok(())
}

#[tauri::command]
pub async fn load_meta_for_paths(paths: Vec<String>) -> Result<HashMap<String, Meta>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        paths
            .into_par_iter()
            .map(|path| {
                let (source, sidecar) = parse_virtual_path(&path);
                let metadata = load_shown(&source, &sidecar, false);
                let mut meta = metadata.meta;
                if let Some(exif) = &metadata.exif {
                    for (field, key) in [
                        (&mut meta.title, "ImageDescription"),
                        (&mut meta.caption, "UserComment"),
                        (&mut meta.creator, "Artist"),
                        (&mut meta.copyright, "Copyright"),
                    ] {
                        if field.is_empty()
                            && let Some(value) = exif.get(key)
                        {
                            *field = value.trim().trim_matches('"').trim().to_string();
                        }
                    }
                }
                (path, meta)
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

use super::lua::{self, Lua, format_number};
use super::smart::{self, EvalImage};
use super::{
    CollectionKind, Gps, ImportSource, Location, SourceApp, SourceCollection, SourceImage,
    SourceKeyword, SourceRoot, column_or_null, last_component, native_path, normalize_capture_time,
    open_copies, query_rows, sibling_with_suffix, table_columns, value_f64, value_i64, value_text,
};
use crate::decode::white_balance::WhiteBalance;
use chrono::{Local, NaiveDateTime};
use flate2::read::ZlibDecoder;
use regex::regex;
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

const COLLECTION: &str = "com.adobe.ag.library.collection";
const GROUP: &str = "com.adobe.ag.library.group";
const SMART: &str = "com.adobe.ag.library.smart_collection";
const SMART_MODULE: &str = "ag.library.smart_collection";

pub fn is_locked(path: &Path) -> bool {
    sibling_with_suffix(path, ".lock").exists()
}

pub fn read(path: &Path) -> Result<ImportSource, String> {
    let copy = open_copies(&[path])?;
    read_catalog(&copy.conns[0], path.parent())
}

struct Extra {
    file_name: String,
    folder: String,
    file_format: String,
    touch_time: Option<NaiveDateTime>,
    edited: bool,
    camera: String,
    lens: String,
    iso: Option<f64>,
    aperture: Option<f64>,
    focal: Option<f64>,
}

fn interned(conn: &Connection, table: &str) -> HashMap<i64, String> {
    let mut map = HashMap::new();
    if table_columns(conn, table).contains("value") {
        let _ = query_rows(
            conn,
            &format!("SELECT id_local, value FROM \"{}\"", table),
            |row| {
                if let (Some(id), Some(value)) =
                    (value_i64(row.get_ref(0)?), value_text(row.get_ref(1)?))
                {
                    map.insert(id, value);
                }
                Ok(())
            },
        );
    }
    map
}

fn truthy(value: ValueRef) -> bool {
    match value {
        ValueRef::Text(t) => {
            let text = String::from_utf8_lossy(t).trim().to_ascii_lowercase();
            text == "true" || text.parse::<f64>().is_ok_and(|v| v != 0.0)
        }
        other => value_f64(other).is_some_and(|v| v != 0.0),
    }
}

pub(crate) fn decode_text(value: ValueRef) -> Option<String> {
    match value {
        ValueRef::Blob(bytes) => {
            let looks_textual = bytes
                .iter()
                .take(16)
                .all(|b| b.is_ascii_graphic() || b.is_ascii_whitespace());
            if looks_textual {
                return Some(String::from_utf8_lossy(bytes).into_owned());
            }
            let inflate = |data: &[u8]| {
                let mut out = String::new();
                ZlibDecoder::new(data)
                    .read_to_string(&mut out)
                    .ok()
                    .map(|_| out)
            };
            bytes.get(4..).and_then(inflate).or_else(|| inflate(bytes))
        }
        other => value_text(other),
    }
}

fn xml_unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    regex!(r"&(#x[0-9A-Fa-f]+|#[0-9]+|amp|lt|gt|quot|apos);")
        .replace_all(text, |caps: &regex::Captures| {
            let entity = &caps[1];
            match entity {
                "amp" => "&".to_string(),
                "lt" => "<".to_string(),
                "gt" => ">".to_string(),
                "quot" => "\"".to_string(),
                "apos" => "'".to_string(),
                _ => {
                    let code = if let Some(hex) = entity.strip_prefix("#x") {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        entity[1..].parse().ok()
                    };
                    code.and_then(char::from_u32)
                        .map(String::from)
                        .unwrap_or_default()
                }
            }
        })
        .into_owned()
}

fn xmp_alt(xmp: &str, property: &str) -> Option<String> {
    let start = xmp.find(&format!("<{}>", property))?;
    let end = xmp[start..].find(&format!("</{}>", property))? + start;
    let block = &xmp[start..end];
    let value = regex!(r"(?s)<rdf:li[^>]*>(.*?)</rdf:li>")
        .captures_iter(block)
        .map(|c| xml_unescape(c[1].trim()))
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join("; ");
    (!value.is_empty()).then_some(value)
}

fn escape_attr(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(crate) fn develop_xmp(text: &str) -> Option<String> {
    let parsed = lua::parse(text).ok()?;
    let table = parsed.as_table()?;
    let mut attrs = String::new();
    let mut sequences = String::new();
    for (key, value) in &table.fields {
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        match value {
            Lua::Num(n) if (*n + 999999.0).abs() >= 1e-6 => {
                attrs.push_str(&format!("\n   crs:{}=\"{}\"", key, format_number(*n)))
            }
            Lua::Bool(b) => attrs.push_str(&format!(
                "\n   crs:{}=\"{}\"",
                key,
                if *b { "True" } else { "False" }
            )),
            Lua::Str(s) => attrs.push_str(&format!("\n   crs:{}=\"{}\"", key, escape_attr(s))),
            Lua::Table(t)
                if t.fields.is_empty()
                    && !t.items.is_empty()
                    && t.items.len() % 2 == 0
                    && t.items.iter().all(|i| matches!(i, Lua::Num(_))) =>
            {
                sequences.push_str(&format!("\n   <crs:{}>\n    <rdf:Seq>", key));
                for pair in t.items.chunks(2) {
                    if let (Lua::Num(x), Lua::Num(y)) = (&pair[0], &pair[1]) {
                        sequences.push_str(&format!(
                            "\n     <rdf:li>{}, {}</rdf:li>",
                            format_number(*x),
                            format_number(*y)
                        ));
                    }
                }
                sequences.push_str(&format!("\n    </rdf:Seq>\n   </crs:{}>", key));
            }
            _ => {}
        }
    }
    if attrs.is_empty() && sequences.is_empty() {
        return None;
    }
    Some(format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  <rdf:Description rdf:about=\"\"\n   xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\"{}>{}\n  </rdf:Description>\n </rdf:RDF>\n</x:xmpmeta>\n",
        attrs, sequences
    ))
}

type Orientation = [i8; 4];

const ORIENTATIONS: [Orientation; 8] = [
    [1, 0, 0, 1],
    [-1, 0, 0, 1],
    [-1, 0, 0, -1],
    [1, 0, 0, -1],
    [0, 1, 1, 0],
    [0, -1, 1, 0],
    [0, -1, -1, 0],
    [0, 1, -1, 0],
];
const TURN: Orientation = ORIENTATIONS[5];
const MIRROR: Orientation = ORIENTATIONS[1];

fn orient(m: Orientation, (x, y): (f64, f64)) -> (f64, f64) {
    (
        f64::from(m[0]) * x + f64::from(m[1]) * y,
        f64::from(m[2]) * x + f64::from(m[3]) * y,
    )
}

fn then(first: Orientation, second: Orientation) -> Orientation {
    [
        second[0] * first[0] + second[1] * first[2],
        second[0] * first[1] + second[1] * first[3],
        second[2] * first[0] + second[3] * first[2],
        second[2] * first[1] + second[3] * first[3],
    ]
}

fn lightroom_orientation(code: &str) -> Option<Orientation> {
    let corner = |(x, y): (f64, f64)| match (x < 0.0, y < 0.0) {
        (true, true) => 'A',
        (false, true) => 'B',
        (false, false) => 'C',
        (true, false) => 'D',
    };
    ORIENTATIONS.into_iter().find(|&m| {
        code.trim().chars().eq([
            corner(orient(m, (-1.0, -1.0))),
            corner(orient(m, (1.0, -1.0))),
        ])
    })
}

fn crs_number(xmp: &str, name: &str) -> Option<f64> {
    let start = xmp.find(&format!("crs:{name}=\""))? + name.len() + 6;
    let end = start + xmp[start..].find('"')?;
    xmp[start..end]
        .trim()
        .parse()
        .ok()
        .filter(|v: &f64| v.is_finite())
}

pub(crate) fn develop_white_balance(xmp: &str) -> serde_json::Map<String, serde_json::Value> {
    let white_balance = crs_number(xmp, "Temperature")
        .filter(|_| !xmp.contains("crs:WhiteBalance=\"As Shot\""))
        .map(|temperature| {
            WhiteBalance {
                temperature,
                tint: crs_number(xmp, "Tint").unwrap_or(0.0),
            }
            .clamped()
        });
    let mut fields = serde_json::Map::new();
    fields.insert("temperature".into(), serde_json::json!(0));
    fields.insert("tint".into(), serde_json::json!(0));
    fields.insert("whiteBalance".into(), serde_json::json!(white_balance));
    fields
}

pub(crate) fn develop_geometry(
    xmp: &str,
    orientation: Option<&str>,
    exif_orientation: u16,
    decoded: (u32, u32),
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let exif = ORIENTATIONS
        .get(usize::from(exif_orientation).wrapping_sub(1))
        .copied()
        .unwrap_or(ORIENTATIONS[0]);
    let shown = orientation.and_then(lightroom_orientation).unwrap_or(exif);
    let edges = [
        crs_number(xmp, "CropLeft").unwrap_or(0.0),
        crs_number(xmp, "CropTop").unwrap_or(0.0),
        crs_number(xmp, "CropRight").unwrap_or(1.0),
        crs_number(xmp, "CropBottom").unwrap_or(1.0),
    ];
    let angle = crs_number(xmp, "CropAngle").unwrap_or(0.0);
    let cropped = edges != [0.0, 0.0, 1.0, 1.0] || angle != 0.0;
    let (steps, mirrored) = (0..4)
        .flat_map(|steps| [(steps, false), (steps, true)])
        .find(|&(steps, mirrored)| {
            let turned = (0..steps).fold(exif, |m, _| then(m, TURN));
            (if mirrored {
                then(turned, MIRROR)
            } else {
                turned
            }) == shown
        })?;
    let swaps = |m: Orientation| m[0] == 0;
    let stored = if swaps(exif) {
        (f64::from(decoded.1), f64::from(decoded.0))
    } else {
        (f64::from(decoded.0), f64::from(decoded.1))
    };
    let frame = if swaps(shown) {
        (stored.1, stored.0)
    } else {
        stored
    };
    let turn = if shown[0] * shown[3] - shown[1] * shown[2] > 0 {
        -angle
    } else {
        angle
    };
    let (sin, cos) = turn.to_radians().sin_cos();
    let corner = |u: f64, v: f64| {
        let (x, y) = orient(shown, ((u - 0.5) * stored.0, (v - 0.5) * stored.1));
        (cos * x - sin * y, sin * x + cos * y)
    };
    let (a, b) = (corner(edges[0], edges[1]), corner(edges[2], edges[3]));
    let x = (a.0.min(b.0) + frame.0 / 2.0).max(0.0);
    let y = (a.1.min(b.1) + frame.1 / 2.0).max(0.0);
    let width = (a.0.max(b.0) + frame.0 / 2.0).min(frame.0) - x;
    let height = (a.1.max(b.1) + frame.1 / 2.0).min(frame.1) - y;
    let crop = (cropped && width >= 1.0 && height >= 1.0).then(
        || serde_json::json!({ "unit": "px", "x": x, "y": y, "width": width, "height": height }),
    );
    let mut geometry = serde_json::Map::new();
    geometry.insert("crop".into(), crop.unwrap_or(serde_json::Value::Null));
    geometry.insert(
        "rotation".into(),
        serde_json::json!(if cropped { turn } else { 0.0 }),
    );
    geometry.insert("orientationSteps".into(), serde_json::json!(steps));
    geometry.insert("flipHorizontal".into(), serde_json::json!(mirrored));
    geometry.insert("flipVertical".into(), serde_json::json!(false));
    Some(geometry)
}

fn resolve_root(absolute: &str, relative: Option<&str>, catalog_dir: Option<&Path>) -> String {
    let native = native_path(absolute);
    if let (Some(rel), Some(dir)) = (relative, catalog_dir)
        && !Path::new(&native).exists()
    {
        let candidate = dir.join(rel.trim_end_matches(['/', '\\']));
        if candidate.is_dir()
            && let Ok(canonical) = canonical_string(&candidate)
        {
            return canonical;
        }
    }
    native
}

fn canonical_string(path: &Path) -> std::io::Result<String> {
    let canonical = path.canonicalize()?.to_string_lossy().into_owned();
    Ok(match canonical.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => canonical
            .strip_prefix(r"\\?\")
            .map(str::to_string)
            .unwrap_or(canonical),
    })
}

pub(crate) fn read_catalog(
    conn: &Connection,
    catalog_dir: Option<&Path>,
) -> Result<ImportSource, String> {
    for required in [
        "Adobe_images",
        "AgLibraryFile",
        "AgLibraryFolder",
        "AgLibraryRootFolder",
    ] {
        if table_columns(conn, required).is_empty() {
            return Err(format!("Not a Lightroom Classic catalog (no {})", required));
        }
    }
    let mut source = ImportSource {
        app: SourceApp::Lightroom,
        catalog_id: conn
            .query_row(
                "SELECT value FROM Adobe_variablesTable WHERE name = 'Adobe_storeProviderID'",
                [],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .map(|id| id.trim().to_lowercase())
            .filter(|id| !id.is_empty()),
        ..ImportSource::default()
    };

    let root_cols = table_columns(conn, "AgLibraryRootFolder");
    query_rows(
        conn,
        &format!(
            "SELECT id_local, absolutePath, {}, {} FROM AgLibraryRootFolder ORDER BY id_local",
            column_or_null(&root_cols, "name"),
            column_or_null(&root_cols, "relativePathFromCatalog")
        ),
        |row| {
            let key = value_i64(row.get_ref(0)?).unwrap_or_default().to_string();
            let absolute = value_text(row.get_ref(1)?).unwrap_or_default();
            let relative = value_text(row.get_ref(3)?);
            let path = resolve_root(&absolute, relative.as_deref(), catalog_dir);
            let name = value_text(row.get_ref(2)?).unwrap_or_else(|| last_component(&path));
            source.roots.push(SourceRoot { key, path, name });
            Ok(())
        },
    )?;
    let root_keys: HashSet<String> = source.roots.iter().map(|r| r.key.clone()).collect();

    let mut folders: HashMap<i64, (String, String)> = HashMap::new();
    query_rows(
        conn,
        "SELECT id_local, rootFolder, pathFromRoot FROM AgLibraryFolder",
        |row| {
            if let Some(id) = value_i64(row.get_ref(0)?) {
                let root = value_i64(row.get_ref(1)?).unwrap_or_default().to_string();
                let path = value_text(row.get_ref(2)?).unwrap_or_default();
                folders.insert(id, (root, path));
            }
            Ok(())
        },
    )?;

    let image_cols = table_columns(conn, "Adobe_images");
    let col = |name: &str| column_or_null(&image_cols, name);
    let sql = format!(
        "SELECT i.id_local, {}, {}, {}, {}, {}, {}, {}, {}, f.baseName, f.extension, f.folder, {} \
         FROM Adobe_images i JOIN AgLibraryFile f ON f.id_local = i.rootFile ORDER BY i.id_local",
        col("masterImage"),
        col("copyName"),
        col("captureTime"),
        col("rating"),
        col("pick"),
        col("colorLabels"),
        col("fileFormat"),
        col("touchTime"),
        col("orientation"),
    );
    let mut index: HashMap<i64, usize> = HashMap::new();
    let mut extras: Vec<Extra> = Vec::new();
    query_rows(conn, &sql, |row| {
        let Some(id) = value_i64(row.get_ref(0)?) else {
            return Ok(());
        };
        let base = value_text(row.get_ref(9)?).unwrap_or_default();
        let ext = value_text(row.get_ref(10)?).unwrap_or_default();
        let folder_id = value_i64(row.get_ref(11)?).unwrap_or_default();
        let Some((root_key, folder_path)) = folders.get(&folder_id) else {
            return Ok(());
        };
        if !root_keys.contains(root_key) {
            return Ok(());
        }
        let file_name = if ext.is_empty() {
            base.clone()
        } else {
            format!("{}.{}", base, ext)
        };
        let folder_path = folder_path.replace('\\', "/");
        let rel_path = format!(
            "{}{}",
            if folder_path.is_empty() || folder_path.ends_with('/') {
                folder_path.clone()
            } else {
                format!("{}/", folder_path)
            },
            file_name
        );
        let pick = value_f64(row.get_ref(5)?).unwrap_or(0.0);
        let image = SourceImage {
            key: id.to_string(),
            root_key: root_key.clone(),
            rel_path,
            master_key: value_i64(row.get_ref(1)?)
                .filter(|m| *m != id && *m != 0)
                .map(|m| m.to_string()),
            copy_name: value_text(row.get_ref(2)?),
            capture_time: value_text(row.get_ref(3)?)
                .as_deref()
                .and_then(normalize_capture_time),
            rating: value_f64(row.get_ref(4)?)
                .map(|r| r.round().clamp(0.0, 5.0) as u8)
                .unwrap_or(0),
            pick: if pick > 0.5 {
                1
            } else if pick < -0.5 {
                -1
            } else {
                0
            },
            label: value_text(row.get_ref(6)?),
            orientation: value_text(row.get_ref(12)?),
            ..SourceImage::default()
        };
        index.insert(id, source.images.len());
        source.images.push(image);
        extras.push(Extra {
            file_name,
            folder: folder_path.trim_end_matches('/').to_string(),
            file_format: value_text(row.get_ref(7)?).unwrap_or_default(),
            touch_time: value_f64(row.get_ref(8)?)
                .filter(|t| *t > 0.0)
                .and_then(smart::cocoa_time),
            edited: false,
            camera: String::new(),
            lens: String::new(),
            iso: None,
            aperture: None,
            focal: None,
        });
        Ok(())
    })?;
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM Adobe_images", [], |r| r.get(0))
        .unwrap_or_default();
    let skipped = (total.max(0) as usize).saturating_sub(source.images.len());
    if skipped > 0 {
        source.warnings.push(format!(
            "{} photos have no file or folder record and were skipped",
            skipped
        ));
    }
    for image in &mut source.images {
        if let Some(master) = &image.master_key
            && let Ok(id) = master.parse::<i64>()
            && !index.contains_key(&id)
        {
            image.master_key = None;
        }
    }

    let image_at = |value: ValueRef| value_i64(value).and_then(|id| index.get(&id).copied());

    let iptc_cols = table_columns(conn, "AgLibraryIPTC");
    if iptc_cols.contains("image") {
        let mut rows = Vec::new();
        query_rows(
            conn,
            &format!(
                "SELECT image, {}, {} FROM AgLibraryIPTC",
                column_or_null(&iptc_cols, "caption"),
                column_or_null(&iptc_cols, "copyright")
            ),
            |row| {
                if let Some(i) = image_at(row.get_ref(0)?) {
                    rows.push((i, value_text(row.get_ref(1)?), value_text(row.get_ref(2)?)));
                }
                Ok(())
            },
        )?;
        for (i, caption, copyright) in rows {
            source.images[i].caption = caption.unwrap_or_default();
            source.images[i].copyright = copyright.unwrap_or_default();
        }
    }

    let harvested_cols = table_columns(conn, "AgHarvestedIptcMetadata");
    if harvested_cols.contains("image") {
        let creators = interned(conn, "AgInternedIptcCreator");
        let locations = interned(conn, "AgInternedIptcLocation");
        let cities = interned(conn, "AgInternedIptcCity");
        let states = interned(conn, "AgInternedIptcState");
        let countries = interned(conn, "AgInternedIptcCountry");
        let codes = interned(conn, "AgInternedIptcIsoCountryCode");
        let c = |name: &str| column_or_null(&harvested_cols, name);
        let mut rows = Vec::new();
        query_rows(
            conn,
            &format!(
                "SELECT image, {}, {}, {}, {}, {}, {} FROM AgHarvestedIptcMetadata",
                c("creatorRef"),
                c("locationRef"),
                c("cityRef"),
                c("stateRef"),
                c("countryRef"),
                c("isoCountryCodeRef")
            ),
            |row| {
                if let Some(i) = image_at(row.get_ref(0)?) {
                    let mut refs = [None; 6];
                    for (slot, r) in refs.iter_mut().enumerate() {
                        *r = value_i64(row.get_ref(slot + 1)?);
                    }
                    rows.push((i, refs));
                }
                Ok(())
            },
        )?;
        let lookup = |map: &HashMap<i64, String>, r: Option<i64>| {
            r.and_then(|id| map.get(&id).cloned()).unwrap_or_default()
        };
        for (i, refs) in rows {
            let image = &mut source.images[i];
            let creator = lookup(&creators, refs[0]);
            if !creator.is_empty() {
                image.creator = creator;
            }
            let location = Location {
                sublocation: lookup(&locations, refs[1]),
                city: lookup(&cities, refs[2]),
                state: lookup(&states, refs[3]),
                country: lookup(&countries, refs[4]),
                country_code: lookup(&codes, refs[5]),
            };
            if !location.is_empty() {
                image.location = Some(location);
            }
        }
    }

    let additional_cols = table_columns(conn, "Adobe_AdditionalMetadata");
    if additional_cols.contains("xmp") && additional_cols.contains("image") {
        let mut rows = Vec::new();
        query_rows(
            conn,
            "SELECT image, xmp FROM Adobe_AdditionalMetadata",
            |row| {
                if let Some(i) = image_at(row.get_ref(0)?) {
                    let raw = row.get_ref(1)?;
                    let has_text = match raw {
                        ValueRef::Text(t) => mentions_dc(t),
                        _ => true,
                    };
                    if has_text && let Some(xmp) = decode_text(raw) {
                        rows.push((i, xmp));
                    }
                }
                Ok(())
            },
        )?;
        for (i, xmp) in rows {
            if !xmp.contains("<dc:") {
                continue;
            }
            let image = &mut source.images[i];
            if image.title.is_empty() {
                image.title = xmp_alt(&xmp, "dc:title").unwrap_or_default();
            }
            if image.caption.is_empty() {
                image.caption = xmp_alt(&xmp, "dc:description").unwrap_or_default();
            }
            if image.creator.is_empty() {
                image.creator = xmp_alt(&xmp, "dc:creator").unwrap_or_default();
            }
            if image.copyright.is_empty() {
                image.copyright = xmp_alt(&xmp, "dc:rights").unwrap_or_default();
            }
        }
    }

    let exif_cols = table_columns(conn, "AgHarvestedExifMetadata");
    if exif_cols.contains("image") {
        let cameras = interned(conn, "AgInternedExifCameraModel");
        let lenses = interned(conn, "AgInternedExifLens");
        let c = |name: &str| column_or_null(&exif_cols, name);
        query_rows(
            conn,
            &format!(
                "SELECT image, {}, {}, {}, {}, {}, {}, {}, {} FROM AgHarvestedExifMetadata",
                c("gpsLatitude"),
                c("gpsLongitude"),
                c("hasGPS"),
                c("cameraModelRef"),
                c("lensRef"),
                c("isoSpeedRating"),
                c("aperture"),
                c("focalLength")
            ),
            |row| {
                if let Some(i) = image_at(row.get_ref(0)?) {
                    let lat = value_f64(row.get_ref(1)?);
                    let lon = value_f64(row.get_ref(2)?);
                    let has_gps = match row.get_ref(3)? {
                        ValueRef::Null => true,
                        other => truthy(other),
                    };
                    if let (Some(lat), Some(lon), true) = (lat, lon, has_gps) {
                        source.images[i].gps = Some(Gps {
                            lat,
                            lon,
                            alt: None,
                        });
                    }
                    let extra = &mut extras[i];
                    extra.camera = value_i64(row.get_ref(4)?)
                        .and_then(|r| cameras.get(&r).cloned())
                        .unwrap_or_default();
                    extra.lens = value_i64(row.get_ref(5)?)
                        .and_then(|r| lenses.get(&r).cloned())
                        .unwrap_or_default();
                    extra.iso = value_f64(row.get_ref(6)?);
                    extra.aperture = value_f64(row.get_ref(7)?).map(|av| 2f64.powf(av / 2.0));
                    extra.focal = value_f64(row.get_ref(8)?);
                }
                Ok(())
            },
        )?;
    }

    let develop_cols = table_columns(conn, "Adobe_imageDevelopSettings");
    if develop_cols.contains("image") && develop_cols.contains("text") {
        let flag_col = if develop_cols.contains("hasdevelopadjustmentsex") {
            "hasDevelopAdjustmentsEx"
        } else if develop_cols.contains("hasdevelopadjustments") {
            "hasDevelopAdjustments"
        } else {
            "NULL"
        };
        let mut rows = Vec::new();
        query_rows(
            conn,
            &format!(
                "SELECT image, {}, {} FROM Adobe_imageDevelopSettings",
                flag_col,
                column_or_null(&develop_cols, "croppedWidth")
            ),
            |row| {
                if let Some(i) = image_at(row.get_ref(0)?) {
                    let edited = match row.get_ref(1)? {
                        ValueRef::Null => flag_col == "NULL",
                        other => value_f64(other).is_some_and(|v| v > 0.0),
                    };
                    let cropped = value_text(row.get_ref(2)?)
                        .is_some_and(|width| !width.eq_ignore_ascii_case("uncropped"));
                    if edited || cropped {
                        rows.push(i);
                    }
                }
                Ok(())
            },
        )?;
        let wanted: HashSet<usize> = rows.into_iter().collect();
        if !wanted.is_empty() {
            query_rows(
                conn,
                "SELECT image, text FROM Adobe_imageDevelopSettings",
                |row| {
                    if let Some(i) = image_at(row.get_ref(0)?)
                        && wanted.contains(&i)
                    {
                        extras[i].edited = true;
                        if let Some(text) = decode_text(row.get_ref(1)?) {
                            source.images[i].develop = develop_xmp(&text);
                        }
                    }
                    Ok(())
                },
            )?;
        }
    }

    read_keywords(conn, &mut source, &index)?;
    source.settle_labels();
    read_collections(conn, &mut source, &index, &extras)?;
    Ok(source)
}

fn mentions_dc(bytes: &[u8]) -> bool {
    bytes.windows(4).any(|w| w == b"<dc:")
}

fn read_keywords(
    conn: &Connection,
    source: &mut ImportSource,
    index: &HashMap<i64, usize>,
) -> Result<(), String> {
    let cols = table_columns(conn, "AgLibraryKeyword");
    if cols.is_empty() {
        return Ok(());
    }
    let c = |name: &str| column_or_null(&cols, name);
    let mut roots: HashSet<String> = HashSet::new();
    let mut nodes: Vec<SourceKeyword> = Vec::new();
    query_rows(
        conn,
        &format!(
            "SELECT id_local, {}, {}, {}, {}, {}, {} FROM AgLibraryKeyword ORDER BY id_local",
            c("name"),
            c("parent"),
            c("includeOnExport"),
            c("includeParents"),
            c("includeSynonyms"),
            c("keywordType")
        ),
        |row| {
            let key = value_i64(row.get_ref(0)?).unwrap_or_default().to_string();
            let name = value_text(row.get_ref(1)?);
            let parent = value_i64(row.get_ref(2)?).map(|p| p.to_string());
            let Some(name) = name else {
                if parent.is_none() {
                    roots.insert(key);
                }
                return Ok(());
            };
            let flag = |value: ValueRef| match value {
                ValueRef::Null => true,
                other => truthy(other),
            };
            nodes.push(SourceKeyword {
                key,
                parent,
                name,
                synonyms: Vec::new(),
                include_on_export: flag(row.get_ref(3)?),
                export_parents: flag(row.get_ref(4)?),
                export_synonyms: flag(row.get_ref(5)?),
                private: false,
                container: false,
                person: value_text(row.get_ref(6)?).is_some_and(|t| t == "person"),
            });
            Ok(())
        },
    )?;
    let known: HashSet<String> = nodes.iter().map(|k| k.key.clone()).collect();
    for node in &mut nodes {
        if node
            .parent
            .as_ref()
            .is_some_and(|p| roots.contains(p) || !known.contains(p))
        {
            node.parent = None;
        }
    }
    let position: HashMap<String, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, k)| (k.key.clone(), i))
        .collect();
    let synonym_cols = table_columns(conn, "AgLibraryKeywordSynonym");
    if synonym_cols.contains("keyword") && synonym_cols.contains("name") {
        query_rows(
            conn,
            "SELECT keyword, name FROM AgLibraryKeywordSynonym ORDER BY id_local",
            |row| {
                if let (Some(k), Some(name)) =
                    (value_i64(row.get_ref(0)?), value_text(row.get_ref(1)?))
                    && let Some(&i) = position.get(&k.to_string())
                    && !nodes[i].synonyms.contains(&name)
                {
                    nodes[i].synonyms.push(name);
                }
                Ok(())
            },
        )?;
    }
    let assignment_cols = table_columns(conn, "AgLibraryKeywordImage");
    if assignment_cols.contains("image") && assignment_cols.contains("tag") {
        query_rows(
            conn,
            "SELECT image, tag FROM AgLibraryKeywordImage ORDER BY id_local",
            |row| {
                if let (Some(i), Some(tag)) = (
                    value_i64(row.get_ref(0)?).and_then(|id| index.get(&id)),
                    value_i64(row.get_ref(1)?),
                ) {
                    let tag = tag.to_string();
                    if position.contains_key(&tag) {
                        source.images[*i].keywords.push(tag);
                    }
                }
                Ok(())
            },
        )?;
    }
    source.keywords = nodes;
    source.prune_implied_keywords();
    Ok(())
}

fn read_collections(
    conn: &Connection,
    source: &mut ImportSource,
    index: &HashMap<i64, usize>,
    extras: &[Extra],
) -> Result<(), String> {
    let cols = table_columns(conn, "AgLibraryCollection");
    if cols.is_empty() {
        return Ok(());
    }
    let c = |name: &str| column_or_null(&cols, name);
    let mut collections: Vec<SourceCollection> = Vec::new();
    let mut skipped = 0usize;
    query_rows(
        conn,
        &format!(
            "SELECT id_local, {}, {}, {}, {} FROM AgLibraryCollection ORDER BY id_local",
            c("creationId"),
            c("name"),
            c("parent"),
            c("systemOnly")
        ),
        |row| {
            let key = value_i64(row.get_ref(0)?).unwrap_or_default().to_string();
            let creation = value_text(row.get_ref(1)?).unwrap_or_default();
            let name = value_text(row.get_ref(2)?).unwrap_or_default();
            let system = truthy(row.get_ref(4)?);
            let kind = match creation.as_str() {
                GROUP if !system => CollectionKind::Set,
                SMART if !system => CollectionKind::Smart,
                COLLECTION if !system => CollectionKind::Manual,
                COLLECTION if name.to_lowercase().contains("quick") => CollectionKind::Quick,
                _ => {
                    if !system {
                        skipped += 1;
                    }
                    return Ok(());
                }
            };
            collections.push(SourceCollection {
                key,
                parent: value_i64(row.get_ref(3)?).map(|p| p.to_string()),
                name,
                kind,
                rule: None,
                members: Vec::new(),
            });
            Ok(())
        },
    )?;
    if skipped > 0 {
        source.warnings.push(format!(
            "{} prints, books, slideshows, web galleries or publish services were not imported",
            skipped
        ));
    }
    let position: HashMap<String, usize> = collections
        .iter()
        .enumerate()
        .map(|(i, c)| (c.key.clone(), i))
        .collect();
    let sets: HashSet<String> = collections
        .iter()
        .filter(|c| c.kind == CollectionKind::Set)
        .map(|c| c.key.clone())
        .collect();
    for collection in &mut collections {
        if collection
            .parent
            .as_ref()
            .is_some_and(|p| !sets.contains(p))
        {
            collection.parent = None;
        }
    }

    let image_cols = table_columns(conn, "AgLibraryCollectionImage");
    if image_cols.contains("collection") && image_cols.contains("image") {
        query_rows(
            conn,
            &format!(
                "SELECT collection, image FROM AgLibraryCollectionImage ORDER BY collection, {}, id_local",
                column_or_null(&image_cols, "positionInCollection")
            ),
            |row| {
                if let (Some(collection), Some(&i)) = (
                    value_i64(row.get_ref(0)?).and_then(|id| position.get(&id.to_string())),
                    value_i64(row.get_ref(1)?).and_then(|id| index.get(&id)),
                ) {
                    let target = &mut collections[*collection];
                    if matches!(target.kind, CollectionKind::Manual | CollectionKind::Quick) {
                        target.members.push(source.images[i].key.clone());
                    }
                }
                Ok(())
            },
        )?;
    }

    let mut rules: HashMap<usize, String> = HashMap::new();
    let content_cols = table_columns(conn, "AgLibraryCollectionContent");
    if content_cols.contains("collection") && content_cols.contains("content") {
        let module = column_or_null(&content_cols, "owningModule");
        query_rows(
            conn,
            &format!(
                "SELECT collection, content, {} FROM AgLibraryCollectionContent ORDER BY id_local",
                module
            ),
            |row| {
                let owning = value_text(row.get_ref(2)?).unwrap_or_default();
                if let Some(&i) =
                    value_i64(row.get_ref(0)?).and_then(|id| position.get(&id.to_string()))
                    && collections[i].kind == CollectionKind::Smart
                    && (owning == SMART_MODULE || module == "NULL")
                    && let Some(text) = decode_text(row.get_ref(1)?)
                {
                    rules.insert(i, text);
                }
                Ok(())
            },
        )?;
    }

    let mut evaluation: Option<Vec<EvalImage>> = None;
    let mut warnings = Vec::new();
    let now = Local::now().naive_local();
    for i in 0..collections.len() {
        if collections[i].kind != CollectionKind::Smart {
            continue;
        }
        let name = collections[i].name.clone();
        let Some(text) = rules.get(&i) else {
            warnings.push(format!(
                "Smart album \"{}\" has no rules and was imported empty",
                name
            ));
            continue;
        };
        let rule = match lua::parse(text).and_then(|lua| smart::parse_rule(&lua)) {
            Ok(rule) => rule,
            Err(error) => {
                warnings.push(format!(
                    "Smart album \"{}\" could not be read ({}) and was imported empty",
                    name, error
                ));
                continue;
            }
        };
        match smart::to_query(&rule) {
            Ok(query) => collections[i].rule = Some(query),
            Err(reason) => {
                let images =
                    evaluation.get_or_insert_with(|| eval_images(source, extras, &collections));
                let mut members = Vec::new();
                let mut unknown = false;
                for (image, eval) in source.images.iter().zip(images.iter()) {
                    match smart::matches(&rule, eval, now) {
                        Some(true) => members.push(image.key.clone()),
                        Some(false) => {}
                        None => {
                            unknown = true;
                            break;
                        }
                    }
                }
                if unknown {
                    warnings.push(format!(
                        "Smart album \"{}\" uses \"{}\", which has no equivalent; imported as an empty album",
                        name, reason
                    ));
                } else {
                    warnings.push(format!(
                        "Smart album \"{}\" uses \"{}\", which has no equivalent; imported as an album with its {} current photos",
                        name,
                        reason,
                        members.len()
                    ));
                    collections[i].members = members;
                }
            }
        }
    }
    source.warnings.extend(warnings);
    source.collections = collections;
    Ok(())
}

fn eval_images<'a>(
    source: &'a ImportSource,
    extras: &'a [Extra],
    collections: &[SourceCollection],
) -> Vec<EvalImage<'a>> {
    let by_key: HashMap<&str, &SourceKeyword> = source
        .keywords
        .iter()
        .map(|k| (k.key.as_str(), k))
        .collect();
    let mut memberships: HashMap<&str, Vec<String>> = HashMap::new();
    for collection in collections {
        for member in &collection.members {
            memberships
                .entry(member.as_str())
                .or_default()
                .push(collection.name.clone());
        }
    }
    source
        .images
        .iter()
        .zip(extras)
        .map(|(image, extra)| {
            let mut keywords = Vec::new();
            for key in &image.keywords {
                let mut current = by_key.get(key.as_str()).copied();
                let mut depth = 0;
                while let Some(node) = current {
                    keywords.push(node.name.clone());
                    if node.export_synonyms || depth == 0 {
                        keywords.extend(node.synonyms.iter().cloned());
                    }
                    depth += 1;
                    if depth > 64 {
                        break;
                    }
                    current = node.parent.as_deref().and_then(|p| by_key.get(p).copied());
                }
            }
            let location = image.location.as_ref();
            EvalImage {
                rating: image.rating,
                pick: image.pick,
                label: image.label.as_deref(),
                capture_time: image
                    .capture_time
                    .as_deref()
                    .and_then(|t| NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S").ok()),
                touch_time: extra.touch_time,
                edited: extra.edited,
                keywords,
                title: &image.title,
                caption: &image.caption,
                creator: &image.creator,
                copyright: &image.copyright,
                file_name: extra.file_name.clone(),
                folder: extra.folder.clone(),
                file_format: extra.file_format.clone(),
                camera: extra.camera.clone(),
                lens: extra.lens.clone(),
                iso: extra.iso,
                aperture: extra.aperture,
                focal: extra.focal,
                city: location.map(|l| l.city.as_str()).unwrap_or(""),
                state: location.map(|l| l.state.as_str()).unwrap_or(""),
                country: location.map(|l| l.country.as_str()).unwrap_or(""),
                sublocation: location.map(|l| l.sublocation.as_str()).unwrap_or(""),
                collections: memberships.remove(image.key.as_str()).unwrap_or_default(),
                has_gps: image.gps.is_some(),
            }
        })
        .collect()
}

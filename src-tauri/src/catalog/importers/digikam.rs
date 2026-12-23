use super::{
    Gps, ImportSource, Location, SourceApp, SourceImage, SourceKeyword, SourceRoot, column_or_null,
    last_component, native_path, normalize_capture_time, open_copies, query_rows, table_columns,
    value_f64, value_i64, value_text,
};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

const INTERNAL_ROOT: &str = "_Digikam_Internal_Tags_";
const COLOR_LABELS: [&str; 10] = [
    "None", "Red", "Orange", "Yellow", "Green", "Blue", "Magenta", "Gray", "Black", "White",
];
const PICK_LABELS: [&str; 4] = ["None", "Rejected", "Pending", "Accepted"];
const COMMENT: i64 = 1;
const TITLE: i64 = 3;
const TRASHED: i64 = 3;
const OBSOLETE: i64 = 4;

pub fn read(path: &Path) -> Result<ImportSource, String> {
    let copy = open_copies(&[path])?;
    read_database(&copy.conns[0])
}

fn color_label(index: i64) -> Option<String> {
    match COLOR_LABELS.get(usize::try_from(index).ok()?)? {
        &"None" => None,
        &"Magenta" => Some("purple".to_string()),
        name => Some(name.to_lowercase()),
    }
}

fn pick_label(index: i64) -> i8 {
    match PICK_LABELS.get(usize::try_from(index).unwrap_or(0)) {
        Some(&"Rejected") => -1,
        Some(&"Accepted") => 1,
        _ => 0,
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(value) = text
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(value);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn join_specific(base: &str, specific: &str) -> String {
    let specific = specific.trim_matches(['/', '\\']);
    if specific.is_empty() {
        native_path(base)
    } else {
        native_path(&format!(
            "{}/{}",
            base.trim_end_matches(['/', '\\']),
            specific
        ))
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn same_id(a: &str, b: &str) -> bool {
    let clean = |text: &str| {
        let text: String = text
            .chars()
            .filter(|c| !matches!(c, '-' | '{' | '}'))
            .collect::<String>()
            .to_lowercase();
        text.trim_start_matches('0').to_string()
    };
    !a.trim().is_empty() && clean(a) == clean(b)
}

#[cfg(windows)]
fn mounts() -> Vec<String> {
    use windows::Win32::Storage::FileSystem::GetLogicalDrives;
    let drives = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|bit| drives & (1 << bit) != 0)
        .map(|bit| format!("{}:\\", (b'A' + bit) as char))
        .collect()
}

#[cfg(windows)]
fn volume_mount(uuid: Option<&str>, label: Option<&str>, _specific: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{
        GetVolumeInformationW, GetVolumeNameForVolumeMountPointW,
    };
    use windows::core::PCWSTR;
    mounts().into_iter().find(|mount| {
        let wide: Vec<u16> = mount.encode_utf16().chain(Some(0)).collect();
        let mut name = [0u16; 261];
        let mut serial = 0u32;
        let known = unsafe {
            GetVolumeInformationW(
                PCWSTR(wide.as_ptr()),
                Some(&mut name),
                Some(&mut serial),
                None,
                None,
                None,
            )
        };
        if known.is_err() {
            return false;
        }
        let volume_label = String::from_utf16_lossy(&name)
            .trim_end_matches('\0')
            .to_string();
        let mut guid = [0u16; 64];
        let guid = unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(wide.as_ptr()), &mut guid) }
            .ok()
            .map(|_| {
                String::from_utf16_lossy(&guid)
                    .trim_end_matches('\0')
                    .trim_start_matches(r"\\?\Volume")
                    .trim_end_matches('\\')
                    .to_string()
            });
        match (uuid, label) {
            (Some(uuid), _) => {
                same_id(uuid, &format!("{:x}", serial))
                    || guid.as_deref().is_some_and(|guid| same_id(uuid, guid))
            }
            (None, Some(label)) => !label.is_empty() && volume_label == label,
            (None, None) => false,
        }
    })
}

#[cfg(target_os = "linux")]
fn udev_name(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if !c.is_ascii() || c.is_ascii_alphanumeric() || "#+-.:=@_".contains(c) {
            out.push(c);
        } else {
            out.push_str(&format!("\\x{:02x}", c as u32));
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn unescape_mount(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && let Some(value) = text
                .get(i + 1..i + 4)
                .and_then(|octal| u8::from_str_radix(octal, 8).ok())
        {
            out.push(value);
            i += 4;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(target_os = "linux")]
fn mount_table() -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string("/proc/self/mounts") else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.to_string(), unescape_mount(fields.next()?)))
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn mounts() -> Vec<String> {
    mount_table()
        .into_iter()
        .map(|(_, target)| target)
        .collect()
}

#[cfg(target_os = "linux")]
fn volume_mount(uuid: Option<&str>, label: Option<&str>, _specific: &str) -> Option<String> {
    let (folder, wanted) = match (uuid, label) {
        (Some(uuid), _) => ("/dev/disk/by-uuid", uuid.to_string()),
        (None, Some(label)) => ("/dev/disk/by-label", udev_name(label)),
        (None, None) => return None,
    };
    let link = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .find_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let hit = if uuid.is_some() {
                same_id(&wanted, &name)
            } else {
                name == wanted
            };
            hit.then(|| entry.path())
        })?;
    let device = std::fs::canonicalize(link).ok()?;
    mount_table().into_iter().find_map(|(source, target)| {
        (std::fs::canonicalize(source).ok()? == device).then_some(target)
    })
}

#[cfg(target_os = "macos")]
fn mounts() -> Vec<String> {
    let volumes = std::fs::read_dir("/Volumes")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path().to_string_lossy().into_owned());
    std::iter::once("/".to_string()).chain(volumes).collect()
}

#[cfg(target_os = "macos")]
fn volume_mount(_uuid: Option<&str>, label: Option<&str>, specific: &str) -> Option<String> {
    if let Some(label) = label {
        return Some(format!("/Volumes/{}", label));
    }
    let candidates: Vec<String> = mounts()
        .into_iter()
        .filter(|mount| Path::new(&join_specific(mount, specific)).is_dir())
        .collect();
    let [mount] = distinct(candidates, |mount| join_specific(mount, specific))
        .try_into()
        .ok()?;
    Some(mount)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn mounts() -> Vec<String> {
    Vec::new()
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn volume_mount(_uuid: Option<&str>, _label: Option<&str>, _specific: &str) -> Option<String> {
    None
}

fn distinct(items: Vec<String>, folder: impl Fn(&str) -> String) -> Vec<String> {
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter(|item| {
            let path = folder(item);
            seen.insert(std::fs::canonicalize(&path).unwrap_or_else(|_| path.into()))
        })
        .collect()
}

fn collection_uuid(folder: &str) -> Option<String> {
    let bytes = std::fs::read(Path::new(folder).join(".dtrash").join("digikam.uuid")).ok()?;
    let uuid = bytes.get(..36)?;
    uuid.is_ascii()
        .then(|| String::from_utf8_lossy(uuid).into_owned())
}

fn resolve_album_root(identifier: &str, specific: &str) -> Option<String> {
    let query = identifier.split_once('?').map(|(_, q)| q).unwrap_or("");
    let params: Vec<(&str, String)> = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (k, percent_decode(v)))
        .collect();
    let param = |name: &str| {
        params
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.clone())
    };
    let file_uuid = param("fileuuid");
    let marked = |folder: &String| file_uuid.is_some() && collection_uuid(folder) == file_uuid;
    let shares: Vec<String> = params
        .iter()
        .filter(|(k, _)| matches!(*k, "path" | "mountpath"))
        .map(|(_, base)| join_specific(base, specific))
        .collect();
    if let Some(first) = shares.first() {
        return Some(
            shares
                .iter()
                .find(|folder| marked(folder))
                .or_else(|| shares.iter().find(|folder| Path::new(folder).is_dir()))
                .unwrap_or(first)
                .clone(),
        );
    }
    let volume = volume_mount(
        param("uuid").as_deref(),
        param("label").as_deref(),
        specific,
    )
    .map(|mount| join_specific(&mount, specific));
    if file_uuid.is_some() {
        let found: Vec<String> = mounts()
            .iter()
            .map(|mount| join_specific(mount, specific))
            .filter(|folder| marked(folder))
            .collect();
        let found = distinct(found, str::to_string);
        if let Some(folder) = volume.as_ref().filter(|folder| found.contains(folder)) {
            return Some(folder.clone());
        }
        if let [folder] = found.as_slice() {
            return Some(folder.clone());
        }
    }
    volume.filter(|folder| Path::new(folder).is_dir())
}

pub(crate) fn read_database(conn: &Connection) -> Result<ImportSource, String> {
    for required in ["AlbumRoots", "Albums", "Images"] {
        if table_columns(conn, required).is_empty() {
            return Err(format!("Not a digiKam database (no {} table)", required));
        }
    }
    let mut source = ImportSource {
        app: SourceApp::Digikam,
        ..ImportSource::default()
    };

    let root_cols = table_columns(conn, "AlbumRoots");
    let mut unresolved = Vec::new();
    query_rows(
        conn,
        &format!(
            "SELECT id, {}, identifier, specificPath FROM AlbumRoots ORDER BY id",
            column_or_null(&root_cols, "label")
        ),
        |row| {
            let key = value_i64(row.get_ref(0)?).unwrap_or_default().to_string();
            let label = value_text(row.get_ref(1)?);
            let identifier = value_text(row.get_ref(2)?).unwrap_or_default();
            let specific = value_text(row.get_ref(3)?).unwrap_or_default();
            let Some(path) = resolve_album_root(&identifier, &specific) else {
                unresolved.push(label.unwrap_or_else(|| last_component(&specific)));
                return Ok(());
            };
            let name = label.unwrap_or_else(|| last_component(&path));
            source.roots.push(SourceRoot { key, path, name });
            Ok(())
        },
    )?;
    for name in unresolved {
        source.warnings.push(format!(
            "The drive of library folder \"{}\" was not found",
            name
        ));
    }

    let mut albums: HashMap<i64, (String, String)> = HashMap::new();
    query_rows(
        conn,
        "SELECT id, albumRoot, relativePath FROM Albums",
        |row| {
            if let Some(id) = value_i64(row.get_ref(0)?) {
                let root = value_i64(row.get_ref(1)?).unwrap_or_default().to_string();
                let relative = value_text(row.get_ref(2)?).unwrap_or_default();
                albums.insert(id, (root, relative.trim_matches('/').to_string()));
            }
            Ok(())
        },
    )?;

    let image_cols = table_columns(conn, "Images");
    let mut index: HashMap<i64, usize> = HashMap::new();
    query_rows(
        conn,
        &format!(
            "SELECT id, album, name, {} FROM Images WHERE album IS NOT NULL ORDER BY id",
            column_or_null(&image_cols, "status")
        ),
        |row| {
            let Some(id) = value_i64(row.get_ref(0)?) else {
                return Ok(());
            };
            let status = value_i64(row.get_ref(3)?).unwrap_or(1);
            if status == TRASHED || status == OBSOLETE {
                return Ok(());
            }
            let Some((root_key, album_path)) =
                value_i64(row.get_ref(1)?).and_then(|a| albums.get(&a))
            else {
                return Ok(());
            };
            let name = value_text(row.get_ref(2)?).unwrap_or_default();
            let rel_path = if album_path.is_empty() {
                name
            } else {
                format!("{}/{}", album_path, name)
            };
            index.insert(id, source.images.len());
            source.images.push(SourceImage {
                key: id.to_string(),
                root_key: root_key.clone(),
                rel_path,
                ..SourceImage::default()
            });
            Ok(())
        },
    )?;
    let image_at = |id: Option<i64>| id.and_then(|id| index.get(&id).copied());

    let info_cols = table_columns(conn, "ImageInformation");
    if info_cols.contains("imageid") {
        let c = |name: &str| column_or_null(&info_cols, name);
        query_rows(
            conn,
            &format!(
                "SELECT imageid, {}, {}, {}, {} FROM ImageInformation",
                c("rating"),
                c("creationDate"),
                c("colorLabel"),
                c("pickLabel")
            ),
            |row| {
                let Some(i) = image_at(value_i64(row.get_ref(0)?)) else {
                    return Ok(());
                };
                let image = &mut source.images[i];
                image.rating = value_i64(row.get_ref(1)?)
                    .map(|r| r.clamp(0, 5) as u8)
                    .unwrap_or(0);
                image.capture_time = value_text(row.get_ref(2)?)
                    .as_deref()
                    .and_then(normalize_capture_time);
                if let Some(label) = value_i64(row.get_ref(3)?) {
                    image.label = color_label(label);
                }
                if let Some(pick) = value_i64(row.get_ref(4)?) {
                    image.pick = pick_label(pick);
                }
                Ok(())
            },
        )?;
    }

    let mut tags: BTreeMap<i64, (i64, String)> = BTreeMap::new();
    if !table_columns(conn, "Tags").is_empty() {
        query_rows(conn, "SELECT id, pid, name FROM Tags ORDER BY id", |row| {
            if let (Some(id), Some(name)) =
                (value_i64(row.get_ref(0)?), value_text(row.get_ref(2)?))
            {
                tags.insert(id, (value_i64(row.get_ref(1)?).unwrap_or(0), name));
            }
            Ok(())
        })?;
    }
    let mut tag_properties: HashMap<i64, HashSet<String>> = HashMap::new();
    if !table_columns(conn, "TagProperties").is_empty() {
        query_rows(conn, "SELECT tagid, property FROM TagProperties", |row| {
            if let (Some(id), Some(property)) =
                (value_i64(row.get_ref(0)?), value_text(row.get_ref(1)?))
            {
                tag_properties.entry(id).or_default().insert(property);
            }
            Ok(())
        })?;
    }
    let top_of = |mut id: i64| -> Option<i64> {
        let mut guard = 0;
        while let Some((pid, _)) = tags.get(&id) {
            if *pid <= 0 || !tags.contains_key(pid) || guard > 256 {
                return Some(id);
            }
            id = *pid;
            guard += 1;
        }
        None
    };
    let is_root_marker = |id: i64| {
        tags.get(&id)
            .is_some_and(|(pid, name)| *pid < 0 || name.starts_with("_Digikam_root_tag_"))
    };
    let is_internal = |id: i64| {
        top_of(id)
            .and_then(|top| tags.get(&top))
            .is_some_and(|(_, name)| name == INTERNAL_ROOT)
    };
    let has_property = |id: &i64, property: &str| {
        tag_properties
            .get(id)
            .is_some_and(|props| props.contains(property))
    };
    let special_person = |id: i64| {
        ["unknownPerson", "unconfirmedPerson", "ignoredPerson"]
            .iter()
            .any(|property| has_property(&id, property))
    };
    let people_roots: HashSet<i64> = tags
        .keys()
        .filter(|id| has_property(id, "person"))
        .filter_map(|id| top_of(*id).filter(|top| top != id))
        .collect();
    let mut label_tags: HashMap<i64, (Option<Option<String>>, Option<i8>)> = HashMap::new();
    for (id, (_, name)) in &tags {
        if !is_internal(*id) {
            continue;
        }
        if let Some(colour) = name.strip_prefix("Color Label ")
            && let Some(position) = COLOR_LABELS.iter().position(|c| *c == colour)
        {
            label_tags.insert(*id, (Some(color_label(position as i64)), None));
        } else if let Some(pick) = name.strip_prefix("Pick Label ")
            && let Some(position) = PICK_LABELS.iter().position(|p| *p == pick)
        {
            label_tags.insert(*id, (None, Some(pick_label(position as i64))));
        }
    }
    for (id, (pid, name)) in &tags {
        if is_root_marker(*id) || is_internal(*id) || special_person(*id) {
            continue;
        }
        let container = people_roots.contains(id);
        let person = !container
            && (has_property(id, "person")
                || top_of(*id).is_some_and(|top| people_roots.contains(&top)));
        source.keywords.push(SourceKeyword {
            key: id.to_string(),
            parent: (*pid > 0 && tags.contains_key(pid) && !is_root_marker(*pid))
                .then(|| pid.to_string()),
            name: name.clone(),
            container,
            person,
            ..SourceKeyword::default()
        });
    }
    let keyword_keys: HashSet<String> = source.keywords.iter().map(|k| k.key.clone()).collect();

    if !table_columns(conn, "ImageTags").is_empty() {
        query_rows(
            conn,
            "SELECT imageid, tagid FROM ImageTags ORDER BY imageid, tagid",
            |row| {
                let (Some(i), Some(tag)) = (
                    image_at(value_i64(row.get_ref(0)?)),
                    value_i64(row.get_ref(1)?),
                ) else {
                    return Ok(());
                };
                let image = &mut source.images[i];
                if let Some((colour, pick)) = label_tags.get(&tag) {
                    if let Some(colour) = colour
                        && !info_cols.contains("colorlabel")
                    {
                        image.label = colour.clone();
                    }
                    if let Some(pick) = pick
                        && !info_cols.contains("picklabel")
                    {
                        image.pick = *pick;
                    }
                } else if keyword_keys.contains(&tag.to_string()) {
                    image.keywords.push(tag.to_string());
                }
                Ok(())
            },
        )?;
    }
    source.prune_implied_keywords();

    let comment_cols = table_columns(conn, "ImageComments");
    if comment_cols.contains("imageid") {
        query_rows(
            conn,
            &format!(
                "SELECT imageid, type, {}, comment FROM ImageComments ORDER BY imageid, rowid",
                column_or_null(&comment_cols, "language")
            ),
            |row| {
                let Some(i) = image_at(value_i64(row.get_ref(0)?)) else {
                    return Ok(());
                };
                let kind = value_i64(row.get_ref(1)?).unwrap_or_default();
                let default_language =
                    value_text(row.get_ref(2)?).is_none_or(|l| l.eq_ignore_ascii_case("x-default"));
                let Some(text) = value_text(row.get_ref(3)?) else {
                    return Ok(());
                };
                let image = &mut source.images[i];
                let target = match kind {
                    COMMENT => &mut image.caption,
                    TITLE => &mut image.title,
                    _ => return Ok(()),
                };
                if target.is_empty() || default_language {
                    *target = text;
                }
                Ok(())
            },
        )?;
    }

    let copyright_cols = table_columns(conn, "ImageCopyright");
    if copyright_cols.contains("imageid") {
        query_rows(
            conn,
            "SELECT imageid, property, value FROM ImageCopyright ORDER BY imageid, rowid",
            |row| {
                let (Some(i), Some(property), Some(value)) = (
                    image_at(value_i64(row.get_ref(0)?)),
                    value_text(row.get_ref(1)?),
                    value_text(row.get_ref(2)?),
                ) else {
                    return Ok(());
                };
                let image = &mut source.images[i];
                let target = match property.as_str() {
                    "creator" => &mut image.creator,
                    "copyrightNotice" => &mut image.copyright,
                    _ => return Ok(()),
                };
                if target.is_empty() {
                    *target = value;
                } else if property == "creator" {
                    target.push_str("; ");
                    target.push_str(&value);
                }
                Ok(())
            },
        )?;
    }

    let position_cols = table_columns(conn, "ImagePositions");
    if position_cols.contains("imageid") {
        query_rows(
            conn,
            &format!(
                "SELECT imageid, latitudeNumber, longitudeNumber, {} FROM ImagePositions",
                column_or_null(&position_cols, "altitude")
            ),
            |row| {
                if let (Some(i), Some(lat), Some(lon)) = (
                    image_at(value_i64(row.get_ref(0)?)),
                    value_f64(row.get_ref(1)?),
                    value_f64(row.get_ref(2)?),
                ) {
                    source.images[i].gps = Some(Gps {
                        lat,
                        lon,
                        alt: value_f64(row.get_ref(3)?),
                    });
                }
                Ok(())
            },
        )?;
    }

    if table_columns(conn, "ImageProperties").contains("imageid") {
        query_rows(
            conn,
            "SELECT imageid, property, value FROM ImageProperties WHERE property IN \
             ('location', 'city', 'provinceState', 'country', 'countryCode')",
            |row| {
                let (Some(i), Some(property), Some(value)) = (
                    image_at(value_i64(row.get_ref(0)?)),
                    value_text(row.get_ref(1)?),
                    value_text(row.get_ref(2)?),
                ) else {
                    return Ok(());
                };
                let location = source.images[i]
                    .location
                    .get_or_insert_with(Location::default);
                match property.as_str() {
                    "location" => location.sublocation = value,
                    "city" => location.city = value,
                    "provinceState" => location.state = value,
                    "country" => location.country = value,
                    _ => location.country_code = value,
                }
                Ok(())
            },
        )?;
    }

    Ok(source)
}

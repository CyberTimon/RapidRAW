use crate::decode::formats::is_raw_file;
use crate::library::tagging::{COLOR_TAG_PREFIX, USER_TAG_PREFIX};

use crate::library::file_ops::write_file_atomic;
use crate::metadata::sidecar::{ImageFlag, ImageMetadata};
use quick_xml::escape::{escape, resolve_predefined_entity, unescape};
use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer, XmlVersion};
use std::borrow::Cow;
use std::collections::HashSet;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

const XMP_REJECTED_RATING: i8 = -1;
const KNOWN_LABELS: [&str; 5] = ["red", "yellow", "green", "blue", "purple"];

pub fn xmp_rating(metadata: &ImageMetadata) -> String {
    if metadata.flag == Some(ImageFlag::Reject) {
        XMP_REJECTED_RATING.to_string()
    } else {
        metadata.rating.to_string()
    }
}

pub fn xmp_label(tags: &[String]) -> Option<String> {
    tags.iter()
        .rev()
        .find_map(|t| t.strip_prefix(COLOR_TAG_PREFIX))
        .map(|color| {
            let mut c = color.chars();
            match c.next() {
                None => String::new(),
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            }
        })
}

pub fn xmp_subject_bag<S: AsRef<str>>(items: &[S]) -> String {
    let mut bag = String::from("<dc:subject>\n    <rdf:Bag>\n");
    for item in items {
        bag.push_str(&format!("     <rdf:li>{}</rdf:li>\n", item.as_ref()));
    }
    bag.push_str("    </rdf:Bag>\n   </dc:subject>");
    bag
}

const DC_NS: &str = "http://purl.org/dc/elements/1.1/";
const XMP_NS: &str = "http://ns.adobe.com/xap/1.0/";

#[derive(Default)]
pub struct XmpFields {
    pub rating: Option<i8>,
    pub label: Option<String>,
    pub tags: Vec<String>,
}

fn is_description(name: &[u8]) -> bool {
    name == b"rdf:Description"
}

fn is_replaced_property(name: &[u8]) -> bool {
    matches!(name, b"xmp:Rating" | b"xmp:Label" | b"dc:subject")
}

enum Property {
    Rating,
    Label,
    Tag,
}

fn read_description_attributes(
    e: &BytesStart,
    fields: &mut XmpFields,
) -> Result<(), Box<dyn Error>> {
    for attr in e.attributes() {
        let attr = attr?;
        let value = attr.normalized_value(XmlVersion::Implicit1_0)?;
        match attr.key.as_ref() {
            b"xmp:Rating" => fields.rating = value.trim().parse().ok(),
            b"xmp:Label" => fields.label = Some(value.into_owned()),
            _ => {}
        }
    }
    Ok(())
}

pub fn parse_xmp(content: &str) -> Result<XmpFields, Box<dyn Error>> {
    let mut reader = Reader::from_str(content.trim_end_matches('\0'));
    let mut fields = XmpFields::default();
    let mut depth = 0;
    let mut done = false;
    let mut in_subject = false;
    let mut open: Option<(Property, String)> = None;

    loop {
        match reader.read_event()? {
            Event::Eof if depth > 0 => return Err("unexpected end of file".into()),
            Event::Eof => break,
            Event::Start(e) | Event::Empty(e)
                if depth == 0 && done && is_description(e.name().as_ref()) =>
            {
                return Err("more than one rdf:Description".into());
            }
            Event::Start(e) if depth == 0 && !done && is_description(e.name().as_ref()) => {
                read_description_attributes(&e, &mut fields)?;
                depth = 1;
            }
            Event::Empty(e) if depth == 0 && !done && is_description(e.name().as_ref()) => {
                read_description_attributes(&e, &mut fields)?;
                done = true;
            }
            Event::Start(e) if depth > 0 => {
                match (depth, e.name().as_ref()) {
                    (1, b"xmp:Rating") => open = Some((Property::Rating, String::new())),
                    (1, b"xmp:Label") => open = Some((Property::Label, String::new())),
                    (1, b"dc:subject") => in_subject = true,
                    (_, b"rdf:li") if in_subject => open = Some((Property::Tag, String::new())),
                    _ => {}
                }
                depth += 1;
            }
            Event::Text(t) => {
                if let Some((_, text)) = &mut open {
                    text.push_str(&t.decode()?);
                }
            }
            Event::CData(c) => {
                if let Some((_, text)) = &mut open {
                    text.push_str(&c.decode()?);
                }
            }
            Event::GeneralRef(r) => {
                if let Some((_, text)) = &mut open {
                    match r.resolve_char_ref()? {
                        Some(c) => text.push(c),
                        None => text.push_str(
                            resolve_predefined_entity(&r.decode()?).ok_or("unknown entity")?,
                        ),
                    }
                }
            }
            Event::End(_) if depth > 0 => {
                depth -= 1;
                if let Some((property, text)) = open.take() {
                    match property {
                        Property::Rating => fields.rating = text.trim().parse().ok(),
                        Property::Label => fields.label = Some(text),
                        Property::Tag => fields.tags.push(text),
                    }
                }
                if depth == 1 {
                    in_subject = false;
                }
                if depth == 0 {
                    done = true;
                }
            }
            _ => {}
        }
    }
    Ok(fields)
}

pub fn read_xmp(content: &str) -> XmpFields {
    parse_xmp(content).unwrap_or_else(|e| {
        log::warn!("Ignoring unparsable XMP: {}", e);
        XmpFields::default()
    })
}

fn description_start(e: &BytesStart) -> Result<BytesStart<'static>, Box<dyn Error>> {
    let mut start = BytesStart::new(String::from_utf8_lossy(e.name().as_ref()).into_owned());
    for attr in e.attributes() {
        let attr = attr?;
        if !matches!(attr.key.as_ref(), b"xmp:Rating" | b"xmp:Label") {
            start.push_attribute(Attribute {
                key: attr.key,
                value: Cow::Owned(attr.value.into_owned()),
            });
        }
    }
    for (key, uri) in [("xmlns:dc", DC_NS), ("xmlns:xmp", XMP_NS)] {
        if e.try_get_attribute(key)?.is_none() {
            start.push_attribute((key, uri));
        }
    }
    Ok(start)
}

fn xmp_keywords(tags: &[String]) -> Vec<&str> {
    let mut keywords = Vec::new();
    for tag in tags.iter().filter(|t| !t.starts_with(COLOR_TAG_PREFIX)) {
        let name = tag.strip_prefix(USER_TAG_PREFIX).unwrap_or(tag);
        if !keywords.contains(&name) {
            keywords.push(name);
        }
    }
    keywords
}

fn replacement_properties(
    metadata: &ImageMetadata,
    label: Option<String>,
    keywords: &[&str],
) -> String {
    let mut xml = format!("\n<xmp:Rating>{}</xmp:Rating>", xmp_rating(metadata));
    if let Some(label) = label {
        xml.push_str(&format!(
            "\n<xmp:Label>{}</xmp:Label>",
            escape(label.as_str())
        ));
    }
    let normal: Vec<Cow<str>> = keywords.iter().map(|k| escape(*k)).collect();
    if !normal.is_empty() {
        xml.push('\n');
        xml.push_str(&xmp_subject_bag(&normal));
    }
    xml.push('\n');
    xml
}

pub fn update_xmp(content: &str, metadata: &ImageMetadata) -> Result<String, Box<dyn Error>> {
    let body = content.trim_end_matches('\0');
    let mut reader = Reader::from_str(body);
    let mut writer = Writer::new(Vec::new());
    let tags = metadata.tags.clone().unwrap_or_default();
    let keywords = xmp_keywords(&tags);
    let old = parse_xmp(body)?;
    let label = xmp_label(&tags).or_else(|| {
        old.label
            .filter(|l| !KNOWN_LABELS.contains(&l.to_lowercase().as_str()))
    });
    let old_keywords = xmp_keywords(&old.tags);
    let properties = replacement_properties(metadata, label, &keywords);
    let mut depth = 0;
    let mut done = false;
    let mut in_hierarchy = false;
    let mut ws_start = None;

    loop {
        let ws = ws_start.take().unwrap_or(usize::MAX);
        match reader.read_event()? {
            Event::Eof => break,
            Event::Text(t) if t.iter().all(u8::is_ascii_whitespace) => {
                ws_start = Some(writer.get_ref().len());
                writer.write_event(Event::Text(t))?;
            }
            Event::Start(e) if depth == 0 && !done && is_description(e.name().as_ref()) => {
                writer.write_event(Event::Start(description_start(&e)?))?;
                depth = 1;
            }
            Event::Empty(e) if depth == 0 && !done && is_description(e.name().as_ref()) => {
                writer.write_event(Event::Start(description_start(&e)?))?;
                writer.write_event(Event::Text(BytesText::from_escaped(&properties)))?;
                writer.write_event(Event::End(e.to_end().into_owned()))?;
                done = true;
            }
            Event::Start(e) if depth == 1 && is_replaced_property(e.name().as_ref()) => {
                writer.get_mut().truncate(ws);
                reader.read_to_end(e.name())?;
            }
            Event::Empty(e) if depth == 1 && is_replaced_property(e.name().as_ref()) => {
                writer.get_mut().truncate(ws);
            }
            Event::End(e) if depth == 1 => {
                writer.get_mut().truncate(ws);
                writer.write_event(Event::Text(BytesText::from_escaped(&properties)))?;
                writer.write_event(Event::End(e))?;
                depth = 0;
                done = true;
            }
            Event::Start(e) if in_hierarchy && e.name().as_ref() == b"rdf:li" => {
                let raw = reader.read_text(e.name())?.decode()?.into_owned();
                let path = unescape(&raw)?;
                if path
                    .rsplit('|')
                    .next()
                    .is_some_and(|node| keywords.contains(&node) || !old_keywords.contains(&node))
                {
                    writer.write_event(Event::Start(e.borrow()))?;
                    writer.write_event(Event::Text(BytesText::from_escaped(raw.as_str())))?;
                    writer.write_event(Event::End(e.to_end()))?;
                } else {
                    writer.get_mut().truncate(ws);
                }
            }
            event => {
                match &event {
                    Event::Start(e) if depth > 0 => {
                        in_hierarchy |=
                            depth == 1 && e.name().as_ref() == b"lr:hierarchicalSubject";
                        depth += 1;
                    }
                    Event::End(_) if depth > 1 => {
                        depth -= 1;
                        if depth == 1 {
                            in_hierarchy = false;
                        }
                    }
                    _ => {}
                }
                writer.write_event(event)?;
            }
        }
    }

    if !done {
        return Err("no complete rdf:Description".into());
    }
    let mut out = String::from_utf8(writer.into_inner())?;
    parse_xmp(&out)?;
    out.push_str(&content[body.len()..]);
    Ok(out)
}

pub fn resolve_xmp_path(image_path: &Path) -> Option<PathBuf> {
    let xmp_path = image_path.with_extension("xmp");
    let xmp_path_upper = image_path.with_extension("XMP");
    if xmp_path.exists() {
        Some(xmp_path)
    } else if xmp_path_upper.exists() {
        Some(xmp_path_upper)
    } else {
        None
    }
}

pub fn raw_stems<'a>(paths: impl Iterator<Item = &'a Path>) -> HashSet<PathBuf> {
    paths
        .filter(|p| is_raw_file(p))
        .map(|p| p.with_extension(""))
        .collect()
}

pub fn has_raw_partner_in(path: &Path, raw_stems: &HashSet<PathBuf>) -> bool {
    !is_raw_file(path) && raw_stems.contains(&path.with_extension(""))
}

pub fn folder_raw_stems<'a>(dirs: impl Iterator<Item = &'a Path>) -> HashSet<PathBuf> {
    let dirs: HashSet<&Path> = dirs.collect();
    let files: Vec<PathBuf> = dirs
        .into_iter()
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    raw_stems(files.iter().map(PathBuf::as_path))
}

pub fn has_raw_partner(path: &Path) -> bool {
    !is_raw_file(path)
        && path
            .parent()
            .is_some_and(|dir| has_raw_partner_in(path, &folder_raw_stems(std::iter::once(dir))))
}

pub fn sync_metadata_from_xmp(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &mut ImageMetadata,
) -> bool {
    !has_raw_partner(source_path) && read_xmp_into(source_path, sidecar_path, metadata)
}

pub fn read_xmp_into(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &mut ImageMetadata,
) -> bool {
    if sidecar_path != crate::metadata::sidecar::get_primary_sidecar_path(source_path) {
        return false;
    }

    let actual_xmp = resolve_xmp_path(source_path);

    let mut changed = false;

    if let Some(xmp_file) = actual_xmp
        && let Ok(content) = fs::read_to_string(&xmp_file)
    {
        let fields = match parse_xmp(&content) {
            Ok(fields) => fields,
            Err(e) => {
                log::warn!("Not importing {}: {}", xmp_file.display(), e);
                return false;
            }
        };
        let XmpFields {
            rating: xmp_rating,
            label: xmp_label,
            tags: xmp_tags,
        } = fields;

        if xmp_rating == Some(XMP_REJECTED_RATING) && metadata.flag.is_none() {
            metadata.flag = Some(ImageFlag::Reject);
            changed = true;
        }

        if let Some(rating) = xmp_rating.and_then(|r| u8::try_from(r).ok())
            && metadata.rating != rating
        {
            metadata.rating = rating;
            changed = true;
        }

        let current = metadata.tags.clone().unwrap_or_default();
        let mut tags = Vec::new();
        for keyword in xmp_tags {
            let name = keyword.strip_prefix(USER_TAG_PREFIX).unwrap_or(&keyword);
            tags.push(if current.iter().any(|t| t == name) {
                name.to_string()
            } else {
                format!("{}{}", USER_TAG_PREFIX, name)
            });
        }
        if let Some(label) = xmp_label.map(|l| l.to_lowercase())
            && KNOWN_LABELS.contains(&label.as_str())
        {
            tags.push(format!("{}{}", COLOR_TAG_PREFIX, label));
        }
        tags.sort_unstable();
        tags.dedup();

        let mut old = current;
        old.sort_unstable();
        old.dedup();
        if tags != old {
            metadata.tags = (!tags.is_empty()).then_some(tags);
            changed = true;
        }
    }
    changed
}

static XMP_LOCK: Mutex<()> = Mutex::new(());

pub fn write_xmp_sidecar(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &ImageMetadata,
    create_if_missing: bool,
) -> Result<(), String> {
    if sidecar_path != crate::metadata::sidecar::get_primary_sidecar_path(source_path)
        || has_raw_partner(source_path)
    {
        return Ok(());
    }

    let _xmp = XMP_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let xmp_path = source_path.with_extension("xmp");
    let mut actual_xmp = resolve_xmp_path(source_path);

    if actual_xmp.is_none() {
        if !create_if_missing {
            return Ok(());
        }
        let skeleton = r#"<?xml version="1.0" encoding="UTF-8"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="RapidRAW">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/">
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;
        write_file_atomic(&xmp_path, skeleton.as_bytes())
            .map_err(|e| format!("{}: {}", xmp_path.display(), e))?;
        actual_xmp = Some(xmp_path);
    }

    if let Some(xmp_file) = actual_xmp {
        let err = |e: &dyn std::fmt::Display| format!("{}: {}", xmp_file.display(), e);
        let content = fs::read_to_string(&xmp_file).map_err(|e| err(&e))?;
        let updated = update_xmp(&content, metadata).map_err(|e| err(&e))?;
        write_file_atomic(&xmp_file, updated.as_bytes()).map_err(|e| err(&e))?;
    }
    Ok(())
}

pub fn sync_metadata_to_xmp(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &ImageMetadata,
    create_if_missing: bool,
) {
    if let Err(e) = write_xmp_sidecar(source_path, sidecar_path, metadata, create_if_missing) {
        log::error!("XMP write failed: {}", e);
        if let Some(app_handle) = crate::render::gpu::context::app_handle() {
            let _ = tauri::Emitter::emit(app_handle, "xmp-write-error", e);
        }
    }
}

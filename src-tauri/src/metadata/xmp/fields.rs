use super::rdf::{Doc, Key, Ns, Patch};
use crate::catalog::export_keywords::{self, KeywordTarget};
use crate::catalog::keywords::Tree;
use crate::metadata::sidecar::{Gps, ImageFlag, Location, Meta, USER_TAG_PREFIX};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

const XMP: Ns = Ns {
    uris: &["http://ns.adobe.com/xap/1.0/"],
    prefix: "xmp",
};
const XMP_DM: Ns = Ns {
    uris: &["http://ns.adobe.com/xmp/1.0/DynamicMedia/"],
    prefix: "xmpDM",
};
const DC: Ns = Ns {
    uris: &["http://purl.org/dc/elements/1.1/"],
    prefix: "dc",
};
const LR: Ns = Ns {
    uris: &["http://ns.adobe.com/lightroom/1.0/"],
    prefix: "lr",
};
const DIGIKAM: Ns = Ns {
    uris: &["http://www.digikam.org/ns/1.0/"],
    prefix: "digiKam",
};
const MICROSOFT_PHOTO: Ns = Ns {
    uris: &[
        "http://ns.microsoft.com/photo/1.0/",
        "http://ns.microsoft.com/photo/1.0",
    ],
    prefix: "MicrosoftPhoto",
};
const MEDIAPRO: Ns = Ns {
    uris: &["http://ns.iview-multimedia.com/mediapro/1.0/"],
    prefix: "mediapro",
};
const PHOTOSHOP: Ns = Ns {
    uris: &["http://ns.adobe.com/photoshop/1.0/"],
    prefix: "photoshop",
};
const IPTC_CORE: Ns = Ns {
    uris: &["http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/"],
    prefix: "Iptc4xmpCore",
};
const EXIF: Ns = Ns {
    uris: &["http://ns.adobe.com/exif/1.0/"],
    prefix: "exif",
};
const DARKTABLE: Ns = Ns {
    uris: &["http://darktable.sf.net/"],
    prefix: "darktable",
};
const PHOTO_MECHANIC: Ns = Ns {
    uris: &["http://ns.camerabits.com/photomechanic/1.0/"],
    prefix: "photomechanic",
};

const fn key(ns: Ns, local: &'static str) -> Key {
    Key { ns, local }
}

const RATING: Key = key(XMP, "Rating");
const LABEL: Key = key(XMP, "Label");
const PICK: Key = key(XMP_DM, "pick");
const GOOD: Key = key(XMP_DM, "good");
const PICK_LABEL: Key = key(DIGIKAM, "PickLabel");
const COLOR_LABEL: Key = key(DIGIKAM, "ColorLabel");
const TAGS_LIST: Key = key(DIGIKAM, "TagsList");
const COLOR_LABELS: Key = key(DARKTABLE, "colorlabels");
const COLOR_CLASS: Key = key(PHOTO_MECHANIC, "ColorClass");
const URGENCY: Key = key(PHOTOSHOP, "Urgency");
pub const HIERARCHY: Key = key(LR, "hierarchicalSubject");
pub const SUBJECT: Key = key(DC, "subject");
const LAST_KEYWORD: Key = key(MICROSOFT_PHOTO, "LastKeywordXMP");
const WINDOWS_RATING: Key = key(MICROSOFT_PHOTO, "Rating");
const CATALOG_SETS: Key = key(MEDIAPRO, "CatalogSets");
const TITLE: Key = key(DC, "title");
const DESCRIPTION: Key = key(DC, "description");
const CREATOR: Key = key(DC, "creator");
const RIGHTS: Key = key(DC, "rights");
const SUBLOCATION: Key = key(IPTC_CORE, "Location");
const CITY: Key = key(PHOTOSHOP, "City");
const STATE: Key = key(PHOTOSHOP, "State");
const COUNTRY: Key = key(PHOTOSHOP, "Country");
const COUNTRY_CODE: Key = key(IPTC_CORE, "CountryCode");
const GPS_LAT: Key = key(EXIF, "GPSLatitude");
const GPS_LON: Key = key(EXIF, "GPSLongitude");
const GPS_ALT: Key = key(EXIF, "GPSAltitude");
const GPS_ALT_REF: Key = key(EXIF, "GPSAltitudeRef");

const LABEL_NAMES: &[(&str, &str)] = &[
    (
        "red",
        "red|rot|rouge|rojo|rosso|rood|vermelho|röd|rød|punainen|\
         czerwony|červená|kırmızı|красный|レッド|赤|红色|紅色|빨간색|빨강|select",
    ),
    (
        "yellow",
        "yellow|gelb|jaune|amarillo|giallo|geel|amarelo|gul|\
         keltainen|żółty|žlutá|sarı|желтый|жёлтый|イエロー|黄|黄色|黃色|노란색|\
         노랑|second",
    ),
    (
        "green",
        "green|grün|vert|verde|groen|grön|grøn|grønn|vihreä|zielony|\
         zelená|yeşil|зеленый|зелёный|グリーン|緑|绿色|綠色|녹색|초록|approved",
    ),
    (
        "blue",
        "blue|blau|bleu|azul|blu|blauw|blå|sininen|niebieski|modrá|\
         mavi|синий|ブルー|青|蓝色|藍色|파란색|파랑|review",
    ),
    (
        "purple",
        "purple|lila|violett|violet|morado|púrpura|viola|paars|roxo|\
         purpur|purpura|violetti|fioletowy|purpurowy|fialová|mor|фиолетовый|\
         пурпурный|パープル|紫|紫色|자주색|보라색|보라|to do",
    ),
];

pub const LABEL_COLOURS: &[&str] = &["red", "yellow", "green", "blue", "purple"];
const NUMBERED_LABELS: &[(i64, &str)] = &[
    (1, "red"),
    (3, "yellow"),
    (4, "green"),
    (5, "blue"),
    (6, "purple"),
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Keywords(pub Vec<Vec<String>>);

impl PartialEq for Keywords {
    fn eq(&self, other: &Self) -> bool {
        self.0.iter().collect::<HashSet<_>>() == other.0.iter().collect::<HashSet<_>>()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fields {
    pub rating: Option<u8>,
    pub flag: Option<Option<ImageFlag>>,
    pub label: Option<Option<String>>,
    pub keywords: Option<Keywords>,
    pub title: Option<String>,
    pub caption: Option<String>,
    pub creator: Option<String>,
    pub copyright: Option<String>,
    pub location: Option<Location>,
    pub gps: Option<Option<Gps>>,
}

macro_rules! each_field {
    ($apply:ident) => {
        $apply!(rating);
        $apply!(flag);
        $apply!(label);
        $apply!(keywords);
        $apply!(title);
        $apply!(caption);
        $apply!(creator);
        $apply!(copyright);
        $apply!(location);
        $apply!(gps);
    };
}

impl Fields {
    pub fn from_meta(meta: &Meta) -> Fields {
        Fields {
            rating: Some(meta.rating.min(5)),
            flag: Some(meta.flag),
            label: Some(
                meta.label
                    .as_deref()
                    .map(str::to_lowercase)
                    .filter(|label| !label.is_empty()),
            ),
            keywords: Some(Keywords(clean_keywords(meta.keywords.iter().cloned()))),
            title: Some(meta.title.clone()),
            caption: Some(meta.caption.clone()),
            creator: Some(meta.creator.clone()),
            copyright: Some(meta.copyright.clone()),
            location: Some(meta.location.clone().unwrap_or_default()),
            gps: Some(meta.gps.as_ref().map(normalize_gps)),
        }
    }

    pub fn written(meta: &Meta) -> Fields {
        let rules = export_keywords::rules();
        let mut fields = Fields::from_meta(meta);
        fields.keywords = rules
            .as_deref()
            .zip(fields.keywords)
            .map(|(rules, Keywords(paths))| Keywords(export_keywords::visible(&paths, rules)));
        fields
    }

    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        macro_rules! put {
            ($field:ident) => {
                if let Some(value) = &self.$field {
                    map.insert(
                        stringify!($field).to_string(),
                        serde_json::to_value(value).unwrap_or(Value::Null),
                    );
                }
            };
        }
        each_field!(put);
        Value::Object(map)
    }

    pub fn from_json(value: &Value) -> Fields {
        let mut fields = Fields::default();
        if let Some(map) = value.as_object() {
            macro_rules! take {
                ($field:ident) => {
                    fields.$field = map
                        .get(stringify!($field))
                        .and_then(|value| serde_json::from_value(value.clone()).ok());
                };
            }
            each_field!(take);
        }
        fields
    }

    pub fn overlay(&self, newer: &Fields) -> Fields {
        let mut fields = self.clone();
        macro_rules! over {
            ($field:ident) => {
                if newer.$field.is_some() {
                    fields.$field = newer.$field.clone();
                }
            };
        }
        each_field!(over);
        fields
    }

    pub fn is_blank(meta: &Meta) -> bool {
        Fields::written(meta) == Fields::from_meta(&Meta::default())
    }

    pub fn blank_names(meta: &Meta) -> Vec<&'static str> {
        let blank = Fields::from_meta(&Meta::default());
        let current = Fields::from_meta(meta);
        let mut names = Vec::new();
        macro_rules! name {
            ($field:ident) => {
                if current.$field == blank.$field {
                    names.push(stringify!($field));
                }
            };
        }
        each_field!(name);
        names
    }

    pub fn seed(meta: &mut Meta, recorded: &Meta) {
        let blank = Fields::from_meta(&Meta::default());
        let current = Fields::from_meta(meta);
        let recorded = Fields::from_meta(recorded);
        let mut unset = Fields::default();
        macro_rules! fill {
            ($field:ident) => {
                if current.$field == blank.$field
                    && !meta.cleared.iter().any(|name| name == stringify!($field))
                {
                    unset.$field = recorded.$field;
                }
            };
        }
        each_field!(fill);
        unset.apply(meta);
    }

    pub fn known_keywords(&self) -> &[Vec<String>] {
        self.keywords.as_ref().map_or(&[], |keywords| &keywords.0)
    }

    pub fn apply(self, meta: &mut Meta) {
        if let Some(rating) = self.rating {
            meta.rating = rating;
        }
        if let Some(flag) = self.flag {
            meta.flag = flag;
        }
        if let Some(label) = self.label {
            meta.label = label;
        }
        if let Some(Keywords(keywords)) = self.keywords {
            let mut merged: Vec<Vec<String>> = meta
                .keywords
                .iter()
                .filter(|path| keywords.contains(path))
                .cloned()
                .collect();
            for path in keywords {
                if !merged.contains(&path) {
                    merged.push(path);
                }
            }
            meta.from_ai.retain(|path| merged.contains(path));
            meta.keywords = merged;
        }
        if let Some(title) = self.title {
            meta.title = title;
        }
        if let Some(caption) = self.caption {
            meta.caption = caption;
        }
        if let Some(creator) = self.creator {
            meta.creator = creator;
        }
        if let Some(copyright) = self.copyright {
            meta.copyright = copyright;
        }
        if let Some(location) = self.location {
            meta.location = (!location.is_empty()).then_some(location);
        }
        if let Some(gps) = self.gps {
            meta.gps = gps;
        }
    }
}

fn xmp_changed<T: PartialEq + Default>(base: Option<&T>, theirs: &T, ours: &T) -> bool {
    theirs != ours
        && match base {
            Some(base) => theirs != base,
            None => *ours == T::default(),
        }
}

pub fn merge(base: &Fields, xmp: &Fields, meta: &Meta) -> Fields {
    let ours = Fields::from_meta(meta);
    let mut winners = Fields::default();
    macro_rules! decide {
        ($field:ident) => {
            if let (Some(theirs), Some(current)) = (&xmp.$field, &ours.$field)
                && xmp_changed(base.$field.as_ref(), theirs, current)
            {
                winners.$field = Some(theirs.clone());
            }
        };
    }
    each_field!(decide);
    if let (Some(theirs), Some(current)) = (&xmp.keywords, &ours.keywords) {
        let base = base.known_keywords();
        let removed = |path: &Vec<String>| {
            base.contains(path) && (!current.0.contains(path) || !theirs.0.contains(path))
        };
        let merged: Vec<Vec<String>> = current
            .0
            .iter()
            .chain(theirs.0.iter())
            .filter(|path| !removed(path))
            .cloned()
            .collect();
        let merged = Keywords(clean_keywords(merged));
        winners.keywords = (merged != *current).then_some(merged);
    }
    winners
}

fn clean_keywords(paths: impl IntoIterator<Item = Vec<String>>) -> Vec<Vec<String>> {
    let mut cleaned: Vec<Vec<String>> = Vec::new();
    for path in paths {
        let path: Vec<String> = path
            .iter()
            .map(|segment| segment.trim())
            .filter(|segment| !segment.is_empty())
            .map(str::to_string)
            .collect();
        if !path.is_empty() && !cleaned.contains(&path) {
            cleaned.push(path);
        }
    }
    cleaned
}

fn split_paths(items: &[String], separator: char, known: &[Vec<String>]) -> Vec<Vec<String>> {
    let joiner = separator.to_string();
    clean_keywords(items.iter().flat_map(|item| {
        let matches: Vec<Vec<String>> = known
            .iter()
            .filter(|path| path.join(&joiner) == item.trim())
            .cloned()
            .collect();
        if matches.is_empty() {
            vec![item.split(separator).map(str::to_string).collect()]
        } else {
            matches
        }
    }))
}

fn flat_keywords(subject: &[String], known: &[Vec<String>]) -> Vec<Vec<String>> {
    let names = clean_keywords(subject.iter().map(|name| vec![name.clone()]));
    let present: HashSet<&str> = names.iter().map(|name| name[0].as_str()).collect();
    let mut keywords: Vec<Vec<String>> = known
        .iter()
        .filter(|path| {
            path.last()
                .is_some_and(|leaf| present.contains(leaf.as_str()))
        })
        .cloned()
        .collect();
    let covered: HashSet<String> = keywords.iter().flatten().cloned().collect();
    keywords.extend(names.into_iter().filter(|name| !covered.contains(&name[0])));
    clean_keywords(keywords)
}

fn joined(paths: &[Vec<String>], separator: &str) -> Vec<String> {
    paths.iter().map(|path| path.join(separator)).collect()
}

fn parse_number(value: &str) -> Option<i64> {
    let value = value.trim();
    value.parse::<i64>().ok().or_else(|| {
        value
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v.round() as i64)
    })
}

pub fn label_from_text(text: &str) -> Option<Option<String>> {
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return Some(None);
    }
    LABEL_NAMES
        .iter()
        .find(|(_, names)| names.split('|').any(|name| name == text))
        .map(|(color, _)| Some(color.to_string()))
}

fn numbered_label(value: Option<String>) -> Option<Option<String>> {
    match parse_number(&value?)? {
        0 => Some(None),
        n => NUMBERED_LABELS
            .iter()
            .find(|(number, _)| *number == n)
            .map(|(_, color)| Some(color.to_string())),
    }
}

fn changed_source<T: PartialEq + Clone>(
    sources: impl IntoIterator<Item = Option<T>>,
    base: Option<&T>,
) -> Option<T> {
    let present: Vec<T> = sources.into_iter().flatten().collect();
    base.and_then(|base| present.iter().find(|value| *value != base))
        .or(present.first())
        .cloned()
}

fn darktable_label(doc: &Doc) -> Option<Option<String>> {
    let items = doc.list(COLOR_LABELS)?;
    if items.is_empty() {
        return Some(None);
    }
    let index = usize::try_from(items.iter().find_map(|item| parse_number(item))?).ok()?;
    LABEL_COLOURS
        .get(index)
        .map(|color| Some(color.to_string()))
}

fn read_label(doc: &Doc, base: Option<&Option<String>>) -> Option<Option<String>> {
    changed_source(
        [
            doc.simple(LABEL).and_then(|text| label_from_text(&text)),
            darktable_label(doc),
            numbered_label(doc.simple(COLOR_LABEL)),
        ],
        base,
    )
    .or_else(|| numbered_label(doc.simple(COLOR_CLASS)))
    .or_else(|| numbered_label(doc.simple(URGENCY)))
}

fn pick_label_flag(value: i64) -> Option<Option<ImageFlag>> {
    match value {
        0 | 2 => Some(None),
        1 => Some(Some(ImageFlag::Reject)),
        3 => Some(Some(ImageFlag::Pick)),
        _ => None,
    }
}

fn read_flag(
    doc: &Doc,
    rating: Option<i64>,
    base: Option<&Option<ImageFlag>>,
) -> Option<Option<ImageFlag>> {
    let pick = doc
        .simple(PICK)
        .and_then(|value| parse_number(&value))
        .map(|pick| match pick {
            1 => Some(ImageFlag::Pick),
            -1 if rating != Some(0) => Some(ImageFlag::Reject),
            _ => None,
        });
    let label = doc
        .simple(PICK_LABEL)
        .and_then(|value| parse_number(&value))
        .and_then(pick_label_flag);
    changed_source(
        [
            (rating == Some(-1)).then_some(Some(ImageFlag::Reject)),
            pick,
            label,
        ],
        base,
    )
    .or_else(|| {
        doc.simple(GOOD).map(|good| {
            good.trim()
                .eq_ignore_ascii_case("true")
                .then_some(ImageFlag::Pick)
        })
    })
}

fn has_legacy_keywords(doc: &Doc) -> bool {
    [SUBJECT, HIERARCHY, TAGS_LIST].into_iter().any(|key| {
        doc.list(key)
            .is_some_and(|items| items.iter().any(|item| item.starts_with(USER_TAG_PREFIX)))
    })
}

fn keyword_items(doc: &Doc, key: Key) -> Option<Vec<String>> {
    doc.list(key).map(|items| {
        items
            .into_iter()
            .map(|item| match item.strip_prefix(USER_TAG_PREFIX) {
                Some(name) => name.to_string(),
                None => item,
            })
            .collect()
    })
}

fn read_keywords(doc: &Doc, known: &[Vec<String>]) -> Option<Keywords> {
    let subject = keyword_items(doc, SUBJECT);
    let mut keywords = if let Some(paths) = keyword_items(doc, HIERARCHY) {
        split_paths(&paths, '|', known)
    } else if let Some(paths) = keyword_items(doc, TAGS_LIST) {
        split_paths(&paths, '/', known)
    } else {
        return subject.map(|subject| Keywords(flat_keywords(&subject, known)));
    };
    let covered: HashSet<String> = keywords
        .iter()
        .flatten()
        .cloned()
        .chain(
            export_keywords::rules()
                .map(|rules| export_keywords::synonyms(&keywords, &rules))
                .unwrap_or_default(),
        )
        .collect();
    let extra: Vec<Vec<String>> = clean_keywords(
        subject
            .unwrap_or_default()
            .into_iter()
            .map(|name| vec![name]),
    )
    .into_iter()
    .filter(|name| !covered.contains(&name[0]))
    .collect();
    keywords.extend(extra);
    Some(Keywords(clean_keywords(keywords)))
}

fn read_location(doc: &Doc) -> Option<Location> {
    let values = [SUBLOCATION, CITY, STATE, COUNTRY, COUNTRY_CODE].map(|key| doc.simple(key));
    if values.iter().all(Option::is_none) {
        return None;
    }
    let [sublocation, city, state, country, country_code] = values.map(Option::unwrap_or_default);
    Some(Location {
        sublocation,
        city,
        state,
        country,
        country_code,
    })
}

fn round_to(value: f64, scale: f64) -> f64 {
    (value * scale).round() / scale
}

fn normalize_gps(gps: &Gps) -> Gps {
    Gps {
        lat: round_to(gps.lat, 1e7),
        lon: round_to(gps.lon, 1e7),
        alt: gps.alt.map(|alt| round_to(alt, 100.0)),
    }
}

pub fn parse_coord(value: &str) -> Option<f64> {
    let value = value.trim();
    let (body, negative) = match value.chars().last()?.to_ascii_uppercase() {
        'N' | 'E' => (&value[..value.len() - 1], false),
        'S' | 'W' => (&value[..value.len() - 1], true),
        _ => (value, value.starts_with('-')),
    };
    let mut parts = body.trim().trim_start_matches('-').split(',');
    let degrees: f64 = parts.next()?.trim().parse().ok()?;
    let minutes: f64 = parts.next().map_or(Some(0.0), |m| m.trim().parse().ok())?;
    let seconds: f64 = parts.next().map_or(Some(0.0), |s| s.trim().parse().ok())?;
    let magnitude = degrees + minutes / 60.0 + seconds / 3600.0;
    magnitude
        .is_finite()
        .then_some(if negative { -magnitude } else { magnitude })
}

fn format_coord(value: f64, positive: char, negative: char) -> String {
    let direction = if value < 0.0 { negative } else { positive };
    let magnitude = value.abs();
    let mut degrees = magnitude.trunc();
    let mut minutes = format!("{:.6}", (magnitude - degrees) * 60.0);
    if minutes.starts_with("60") {
        degrees += 1.0;
        minutes = format!("{:.6}", 0.0);
    }
    format!("{},{}{}", degrees as i64, minutes, direction)
}

fn parse_rational(value: &str) -> Option<f64> {
    let value = value.trim();
    let parsed = match value.split_once('/') {
        Some((num, den)) => {
            let den: f64 = den.trim().parse().ok()?;
            (den != 0.0).then(|| num.trim().parse::<f64>().ok().map(|num| num / den))??
        }
        None => value.parse().ok()?,
    };
    parsed.is_finite().then_some(parsed)
}

fn read_altitude(doc: &Doc) -> Option<f64> {
    let altitude = doc
        .simple(GPS_ALT)
        .and_then(|value| parse_rational(&value))?;
    let below = doc
        .simple(GPS_ALT_REF)
        .is_some_and(|value| value.trim() == "1");
    Some(round_to(
        if below { -altitude.abs() } else { altitude },
        100.0,
    ))
}

fn read_gps(doc: &Doc) -> Option<Option<Gps>> {
    let lat = doc.simple(GPS_LAT).and_then(|value| parse_coord(&value))?;
    let lon = doc.simple(GPS_LON).and_then(|value| parse_coord(&value))?;
    Some(Some(normalize_gps(&Gps {
        lat,
        lon,
        alt: read_altitude(doc),
    })))
}

pub fn read(doc: &Doc, base: &Fields, known: &[Vec<String>]) -> Fields {
    let rating = doc.simple(RATING).and_then(|value| parse_number(&value));
    Fields {
        rating: rating.map(|r| r.clamp(0, 5) as u8),
        flag: read_flag(doc, rating, base.flag.as_ref()),
        label: read_label(doc, base.label.as_ref()),
        keywords: read_keywords(doc, known),
        title: doc.alt(TITLE),
        caption: doc.alt(DESCRIPTION),
        creator: doc.list(CREATOR).map(|items| items.join("; ")),
        copyright: doc.alt(RIGHTS),
        location: read_location(doc),
        gps: read_gps(doc),
    }
}

pub fn rating_value(meta: &Meta) -> i64 {
    if meta.flag == Some(ImageFlag::Reject) && meta.rating == 0 {
        -1
    } else {
        i64::from(meta.rating.min(5))
    }
}

pub fn english_label(label: Option<&str>) -> Option<String> {
    label.map(|color| {
        let mut chars = color.chars();
        match chars.next() {
            None => String::new(),
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        }
    })
}

fn differs<T: PartialEq + Default>(current: &Option<T>, wanted: &Option<T>) -> bool {
    match (current, wanted) {
        (_, None) => false,
        (None, Some(wanted)) => *wanted != T::default(),
        (Some(current), Some(wanted)) => current != wanted,
    }
}

fn in_step<T: PartialEq>(
    current: Option<Option<T>>,
    wanted: &Option<T>,
    base: Option<&Option<T>>,
) -> bool {
    match current {
        Some(current) => current == *wanted,
        None => base.and_then(Option::as_ref) == wanted.as_ref(),
    }
}

fn write_label(patch: &mut Patch, doc: &Doc, meta: &Meta, base: &Fields) {
    let label = meta
        .label
        .as_deref()
        .map(str::to_lowercase)
        .filter(|label| !label.is_empty());
    let base = base.label.as_ref();
    let fallback = numbered_label(doc.simple(COLOR_CLASS))
        .or_else(|| numbered_label(doc.simple(URGENCY)))
        .flatten()
        .is_some();
    let text_in_step = match doc.simple(LABEL) {
        None => label.is_none() && !fallback,
        Some(text) => in_step(label_from_text(&text), &label, base),
    };
    if !text_in_step {
        match english_label(label.as_deref()) {
            Some(english) => patch.put(LABEL, &english),
            None if fallback => patch.put(LABEL, ""),
            None => patch.clear(LABEL),
        }
    }
    if doc.has(COLOR_LABELS) && !in_step(darktable_label(doc), &label, base) {
        let items: Vec<String> = label
            .as_deref()
            .and_then(|color| LABEL_COLOURS.iter().position(|known| *known == color))
            .map(|index| vec![index.to_string()])
            .unwrap_or_default();
        patch.put_list(COLOR_LABELS, "Seq", &items);
    }
    if let Some(value) = doc.simple(COLOR_LABEL)
        && !in_step(numbered_label(Some(value)), &label, base)
    {
        let number = label
            .as_deref()
            .and_then(|color| NUMBERED_LABELS.iter().find(|(_, known)| *known == color))
            .map_or(0, |(number, _)| *number);
        patch.put(COLOR_LABEL, &number.to_string());
    }
}

fn write_flag(patch: &mut Patch, doc: &Doc, meta: &Meta, base: &Fields) {
    let (pick, label) = match meta.flag {
        Some(ImageFlag::Pick) => (1, 3),
        Some(ImageFlag::Reject) => (-1, 1),
        None => (0, 0),
    };
    let current = doc.simple(PICK).and_then(|value| parse_number(&value));
    if current.map_or(meta.flag.is_some(), |current| current != pick) {
        patch.put(PICK, &pick.to_string());
    }
    if let Some(value) = doc.simple(PICK_LABEL)
        && !in_step(
            parse_number(&value).and_then(pick_label_flag),
            &meta.flag,
            base.flag.as_ref(),
        )
    {
        patch.put(PICK_LABEL, &label.to_string());
    }
}

fn windows_stars(value: i64) -> i64 {
    match value {
        ..=0 => 0,
        1..=12 => 1,
        13..=37 => 2,
        38..=62 => 3,
        63..=87 => 4,
        _ => 5,
    }
}

fn write_rating(patch: &mut Patch, doc: &Doc, meta: &Meta) {
    let rating = rating_value(meta);
    let current = doc.simple(RATING).and_then(|value| parse_number(&value));
    if current != Some(rating) && (current.is_some() || rating != 0) {
        patch.put(RATING, &rating.to_string());
    }
    let stars = i64::from(meta.rating.min(5));
    if let Some(value) = doc.simple(WINDOWS_RATING)
        && parse_number(&value).map(windows_stars) != Some(stars)
    {
        let percent = [0, 1, 25, 50, 75, 99][stars as usize];
        patch.put(WINDOWS_RATING, &percent.to_string());
    }
}

fn same_items(doc: &Doc, key: Key, wanted: &[String]) -> bool {
    let mut current = doc.list(key).unwrap_or_default();
    let mut wanted = wanted.to_vec();
    current.sort();
    wanted.sort();
    current == wanted
}

fn write_keywords(
    patch: &mut Patch,
    doc: &Doc,
    current: &Fields,
    wanted: &Fields,
    withheld: &[String],
    rules: Option<&Tree>,
    force: bool,
) {
    let (Some(rules), Some(Keywords(paths))) = (rules, &wanted.keywords) else {
        return;
    };
    let shown = current
        .keywords
        .as_ref()
        .map(|Keywords(paths)| Keywords(export_keywords::visible(paths, rules)));
    let (subject, hierarchical) =
        export_keywords::export_keywords(paths, rules, KeywordTarget::Sidecar);
    let lists = [
        (SUBJECT, None, subject),
        (HIERARCHY, Some('|'), hierarchical),
        (TAGS_LIST, Some('/'), joined(paths, "/")),
        (LAST_KEYWORD, Some('/'), joined(paths, "/")),
        (CATALOG_SETS, Some('|'), joined(paths, "|")),
    ];
    let leaked = shown != current.keywords
        || lists.iter().any(|(key, separator, written)| {
            keyword_items(doc, *key)
                .unwrap_or_default()
                .iter()
                .any(|item| {
                    let path: Vec<String> = match separator {
                        Some(separator) => item
                            .split(*separator)
                            .map(str::trim)
                            .map(str::to_string)
                            .collect(),
                        None => vec![item.trim().to_string()],
                    };
                    !written.contains(item)
                        && (withheld.contains(item) || export_keywords::is_private(&path, rules))
                })
        });
    let [(_, _, subject), (_, _, hierarchical), rest @ ..] = &lists;
    let rules_changed =
        force && !(same_items(doc, HIERARCHY, hierarchical) && same_items(doc, SUBJECT, subject));
    if !differs(&shown, &wanted.keywords) && !has_legacy_keywords(doc) && !rules_changed && !leaked
    {
        return;
    }
    if paths.is_empty() {
        for key in [HIERARCHY, SUBJECT, TAGS_LIST, LAST_KEYWORD, CATALOG_SETS] {
            patch.clear(key);
        }
        return;
    }
    patch.put_list(HIERARCHY, "Bag", hierarchical);
    if subject.is_empty() {
        patch.clear(SUBJECT);
    } else {
        patch.put_list(SUBJECT, "Bag", subject);
    }
    for (key, _, items) in rest {
        if doc.has(*key) {
            patch.put_list(*key, "Bag", items);
        }
    }
}

fn write_text(
    patch: &mut Patch,
    key: Key,
    kind: &str,
    current: &Option<String>,
    wanted: &Option<String>,
) {
    if !differs(current, wanted) {
        return;
    }
    match wanted.as_deref() {
        Some("") | None => patch.clear(key),
        Some(value) => patch.put_list(key, kind, &[value.to_string()]),
    }
}

fn write_location(patch: &mut Patch, doc: &Doc, wanted: &Location) {
    for (key, value) in [
        (SUBLOCATION, &wanted.sublocation),
        (CITY, &wanted.city),
        (STATE, &wanted.state),
        (COUNTRY, &wanted.country),
        (COUNTRY_CODE, &wanted.country_code),
    ] {
        match doc.simple(key) {
            Some(current) if current == *value => {}
            Some(_) if value.is_empty() => patch.clear(key),
            None if value.is_empty() => {}
            _ => patch.put(key, value),
        }
    }
}

fn write_gps(patch: &mut Patch, doc: &Doc, current: &Fields, wanted: &Fields) {
    if !differs(&current.gps, &wanted.gps) {
        return;
    }
    let Some(gps) = wanted.gps.clone().flatten() else {
        for key in [GPS_LAT, GPS_LON, GPS_ALT, GPS_ALT_REF] {
            patch.clear(key);
        }
        return;
    };
    for (key, value, positive, negative) in
        [(GPS_LAT, gps.lat, 'N', 'S'), (GPS_LON, gps.lon, 'E', 'W')]
    {
        let text = format_coord(value, positive, negative);
        let existing = doc
            .simple(key)
            .and_then(|value| parse_coord(&value))
            .map(|value| format_coord(round_to(value, 1e7), positive, negative));
        if existing.as_deref() != Some(text.as_str()) {
            patch.put(key, &text);
        }
    }
    match gps.alt {
        Some(alt) if read_altitude(doc) != Some(alt) => {
            patch.put(
                GPS_ALT,
                &format!("{}/100", (alt.abs() * 100.0).round() as i64),
            );
            patch.put(GPS_ALT_REF, if alt < 0.0 { "1" } else { "0" });
        }
        Some(_) => {}
        None => {
            patch.clear(GPS_ALT);
            patch.clear(GPS_ALT_REF);
        }
    }
}

pub fn patch(doc: &Doc, meta: &Meta, base: &Fields, keywords: bool) -> Option<String> {
    let current = read(doc, base, base.known_keywords());
    let wanted = Fields::written(meta);
    let rules = export_keywords::rules();
    let withheld = rules
        .as_deref()
        .map(|rules| export_keywords::withheld(&meta.keywords, rules))
        .unwrap_or_default();
    let mut patch = Patch::new(doc);

    write_rating(&mut patch, doc, meta);
    write_flag(&mut patch, doc, meta, base);
    write_label(&mut patch, doc, meta, base);
    write_keywords(
        &mut patch,
        doc,
        &current,
        &wanted,
        &withheld,
        rules.as_deref(),
        keywords,
    );
    write_text(&mut patch, TITLE, "Alt", &current.title, &wanted.title);
    write_text(
        &mut patch,
        DESCRIPTION,
        "Alt",
        &current.caption,
        &wanted.caption,
    );
    write_text(
        &mut patch,
        CREATOR,
        "Seq",
        &current.creator,
        &wanted.creator,
    );
    write_text(
        &mut patch,
        RIGHTS,
        "Alt",
        &current.copyright,
        &wanted.copyright,
    );
    if differs(&current.location, &wanted.location) {
        write_location(
            &mut patch,
            doc,
            &wanted.location.clone().unwrap_or_default(),
        );
    }
    write_gps(&mut patch, doc, &current, &wanted);
    patch.finish()
}

use crate::catalog::duplicates;
use crate::catalog::index::{self, roots};
use crate::library::listing::{index_paths, virtual_path};
use chrono::{Duration, Local, Months, NaiveDate, NaiveDateTime, TimeZone};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::iter::Peekable;
use std::path::{MAIN_SEPARATOR, MAIN_SEPARATOR_STR, Path};
use std::vec::IntoIter;

const FROM: &str = "images i JOIN files f ON f.file_id = i.file_id";
const DIR: &str = "f.dir_id";
const FILE_ID: &str = "f.file_id";
const FILE_NAME: &str = "f.name";
const FILE_BY_NAME: &str = "SELECT file_id FROM files WHERE dir_id = ?1 AND name = ?2";
const IMAGE_BY_TAG: &str = "SELECT 1 FROM images WHERE file_id = ?1 AND copy_tag = ?2";
const COPY_TAG: &str = "i.copy_tag";
const ROWID: &str = "i.rowid";
const FTS: &str = "images_fts";
const TEXT_COLUMNS: &[&str] = &["name", "title", "caption", "keywords", "camera", "lens"];
const KEYWORDS: &str = "i.keywords";
const SEGMENT: char = '\u{1f}';
const RATING: &str = "i.rating";
const FLAG: &str = "i.flag";
const LABEL: &str = "i.label";
const ISO: &str = "i.iso";
const APERTURE: &str = "i.aperture";
const SHUTTER: &str = "i.shutter";
const FOCAL: &str = "i.focal";
const DURATION: &str = "i.duration";
const FPS: &str = "i.fps";
const KIND: &str = "i.kind";
const IS_RAW: &str = "i.is_raw";
const EXT: &str = "i.ext";
const CAPTURE_TIME: &str = "i.capture_time";
const EDITED: &str = "i.edited";
const EDITED_AT: &str = "i.edited_at";
const ADDED_AT: &str = "i.added_at";
const CITY: &str = "i.city";
const COUNTRY: &str = "i.country";
const ROOTS: &str = "SELECT root_id, mount_path FROM roots WHERE mount_path IS NOT NULL";
const ROOT_DIRS: &str = "SELECT dir_id, rel_path FROM dirs WHERE root_id = ?1";
const ALL_DIRS: &str = "SELECT d.dir_id, r.mount_path, d.rel_path FROM dirs d
     JOIN roots r ON r.root_id = d.root_id WHERE r.mount_path IS NOT NULL";
pub(crate) const LIBRARY_DIRS: &str =
    "SELECT dir_id FROM dirs WHERE root_id IN (SELECT root_id FROM roots WHERE kind = 'library')";
const PHOTO_ROW: &str = "SELECT i.rowid, i.keywords, f.dir_id, i.capture_time
  FROM dirs d JOIN files f ON f.dir_id = d.dir_id JOIN images i ON i.file_id = f.file_id
  WHERE d.root_id = ?1 AND d.rel_path = ?2 AND f.name = ?3 AND i.copy_tag = ?4";
const PHOTO_ROW_NOCASE: &str = "SELECT i.rowid, i.keywords, f.dir_id, i.capture_time
  FROM dirs d JOIN files f ON f.dir_id = d.dir_id JOIN images i ON i.file_id = f.file_id
  WHERE d.root_id = ?1 AND d.rel_path = ?2 COLLATE NOCASE AND f.name = ?3 COLLATE NOCASE
    AND i.copy_tag = ?4";

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QueryScope {
    pub folder: Option<String>,
    pub recursive: Option<bool>,
    pub paths: Option<Vec<String>>,
    pub library: Option<bool>,
    pub query: Option<String>,
}

pub struct PhotoRow {
    pub rowid: i64,
    pub keywords: Option<String>,
    pub dir_id: i64,
    pub capture_time: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Field {
    Iso,
    Aperture,
    Shutter,
    Focal,
    Rating,
    Color,
    Camera,
    Lens,
    Label,
    Flag,
    Keyword,
    Taken,
    Edited,
    Copy,
    Added,
    Type,
    Ext,
    Name,
    Folder,
    Title,
    Caption,
    Duration,
    Fps,
    City,
    Country,
    Dup,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Eq,
    Gt,
    Ge,
    Lt,
    Le,
}

#[derive(Debug, PartialEq)]
enum Token {
    Open,
    Close,
    Or,
    Not,
    Term(Option<Field>, Op, String),
}

#[derive(Debug, PartialEq)]
enum Node {
    All(Vec<Node>),
    Any(Vec<Node>),
    Not(Box<Node>),
    Term(Option<Field>, Op, String),
}

pub type Fragment = (String, Vec<Value>);

enum Part {
    Sql(Fragment),
    Text(String),
}

struct Context {
    local: NaiveDateTime,
    rowids: Option<(i64, i64)>,
}

impl Context {
    fn sql(&self, part: Part) -> Fragment {
        let (condition, mut params) = match part {
            Part::Sql(fragment) => return fragment,
            Part::Text(filter) => (format!("{FTS} MATCH ?"), vec![Value::Text(filter)]),
        };
        let Some((low, high)) = self.rowids else {
            return (
                format!("{ROWID} IN (SELECT rowid FROM {FTS} WHERE {condition})"),
                params,
            );
        };
        params.extend([Value::Integer(low), Value::Integer(high)]);
        (
            format!(
                "{ROWID} IN (SELECT rowid FROM {FTS} WHERE ({condition}) AND rowid BETWEEN ? AND ?)"
            ),
            params,
        )
    }
}

fn field(name: &str) -> Option<Field> {
    Some(match name.to_ascii_lowercase().as_str() {
        "iso" => Field::Iso,
        "aperture" | "f" => Field::Aperture,
        "shutter" | "s" => Field::Shutter,
        "focal" | "mm" => Field::Focal,
        "rating" => Field::Rating,
        "color" => Field::Color,
        "camera" | "make" | "model" => Field::Camera,
        "lens" => Field::Lens,
        "label" => Field::Label,
        "flag" => Field::Flag,
        "kw" | "keyword" | "tag" => Field::Keyword,
        "taken" | "date" => Field::Taken,
        "edited" => Field::Edited,
        "vc" => Field::Copy,
        "added" => Field::Added,
        "type" => Field::Type,
        "ext" => Field::Ext,
        "name" | "file" => Field::Name,
        "folder" => Field::Folder,
        "title" => Field::Title,
        "caption" => Field::Caption,
        "dur" | "duration" => Field::Duration,
        "fps" => Field::Fps,
        "city" => Field::City,
        "country" => Field::Country,
        "dup" | "duplicate" => Field::Dup,
        _ => return None,
    })
}

fn skip_space(chars: &[char], mut at: usize) -> usize {
    while chars.get(at).is_some_and(|c| c.is_whitespace()) {
        at += 1;
    }
    at
}

fn quoted(chars: &[char], at: usize) -> (String, usize) {
    let end = chars[at + 1..]
        .iter()
        .position(|&c| c == '"')
        .map_or(chars.len(), |offset| at + 1 + offset);
    (
        chars[at + 1..end].iter().collect(),
        (end + 1).min(chars.len()),
    )
}

fn bare(chars: &[char], at: usize) -> (String, usize) {
    let end = chars[at..]
        .iter()
        .position(|&c| c.is_whitespace() || c == '(' || c == ')')
        .map_or(chars.len(), |offset| at + offset);
    (chars[at..end].iter().collect(), end)
}

fn tokenize(query: &str) -> Vec<Token> {
    let chars: Vec<char> = query.chars().collect();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        match chars[at] {
            c if c.is_whitespace() => at += 1,
            '(' => {
                tokens.push(Token::Open);
                at += 1;
            }
            ')' => {
                tokens.push(Token::Close);
                at += 1;
            }
            '-' => {
                if chars.get(at + 1).is_some_and(|c| !c.is_whitespace()) {
                    tokens.push(Token::Not);
                }
                at += 1;
            }
            '"' => {
                let (text, next) = quoted(&chars, at);
                tokens.push(Token::Term(None, Op::Eq, text.to_lowercase()));
                at = next;
            }
            _ => {
                let name_end = chars[at..]
                    .iter()
                    .position(|c| !c.is_ascii_alphabetic())
                    .map_or(chars.len(), |offset| at + offset);
                let name: String = chars[at..name_end].iter().collect();
                let mut next = skip_space(&chars, name_end);
                if let Some(field) = field(&name)
                    && chars.get(next).is_some_and(|c| ":<>=".contains(*c))
                {
                    if chars[next] == ':' {
                        next = skip_space(&chars, next + 1);
                    }
                    let (op, width) = match (chars.get(next), chars.get(next + 1)) {
                        (Some('>'), Some('=')) => (Op::Ge, 2),
                        (Some('<'), Some('=')) => (Op::Le, 2),
                        (Some('>'), _) => (Op::Gt, 1),
                        (Some('<'), _) => (Op::Lt, 1),
                        (Some('='), _) => (Op::Eq, 1),
                        _ => (Op::Eq, 0),
                    };
                    next = skip_space(&chars, next + width);
                    let (value, end) = if chars.get(next) == Some(&'"') {
                        quoted(&chars, next)
                    } else {
                        bare(&chars, next)
                    };
                    tokens.push(Token::Term(Some(field), op, value.to_lowercase()));
                    at = end;
                    continue;
                }
                let (word, end) = bare(&chars, at);
                match word.as_str() {
                    "OR" => tokens.push(Token::Or),
                    "AND" => {}
                    _ => tokens.push(Token::Term(None, Op::Eq, word.to_lowercase())),
                }
                at = end.max(at + 1);
            }
        }
    }
    tokens
}

struct Parser {
    tokens: Peekable<IntoIter<Token>>,
}

impl Parser {
    fn ends_term(&mut self) -> bool {
        matches!(self.tokens.peek(), None | Some(Token::Close | Token::Or))
    }

    fn all(&mut self, nested: bool) -> Node {
        let mut items = Vec::new();
        while let Some(token) = self.tokens.peek() {
            match token {
                Token::Close => {
                    self.tokens.next();
                    if nested {
                        break;
                    }
                }
                Token::Or => {
                    self.tokens.next();
                }
                _ => items.push(self.any()),
            }
        }
        Node::All(items)
    }

    fn any(&mut self) -> Node {
        let mut items = vec![self.unary()];
        while self.tokens.next_if_eq(&Token::Or).is_some() {
            if !self.ends_term() {
                items.push(self.unary());
            }
        }
        if items.len() == 1 {
            items.pop().unwrap()
        } else {
            Node::Any(items)
        }
    }

    fn unary(&mut self) -> Node {
        if self.ends_term() {
            return Node::All(Vec::new());
        }
        match self.tokens.next() {
            Some(Token::Not) => Node::Not(Box::new(self.unary())),
            Some(Token::Open) => self.all(true),
            Some(Token::Term(field, op, value)) => Node::Term(field, op, value),
            _ => Node::All(Vec::new()),
        }
    }
}

fn parse(query: &str) -> Node {
    Parser {
        tokens: tokenize(query).into_iter().peekable(),
    }
    .all(false)
}

fn js_float(value: &str) -> f64 {
    let text = value.trim_start();
    let bytes = text.as_bytes();
    let digits = |mut at: usize| {
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        at
    };
    let sign = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let mut end = digits(sign);
    let mut mantissa = end > sign;
    if bytes.get(end) == Some(&b'.') {
        let fraction = digits(end + 1);
        if mantissa || fraction > end + 1 {
            mantissa = true;
            end = fraction;
        }
    }
    if !mantissa {
        return f64::NAN;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = end + 1 + usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits(sign);
        if exponent > sign {
            end = exponent;
        }
    }
    text[..end].parse().unwrap_or(f64::NAN)
}

fn js_shutter(value: &str) -> f64 {
    if value.is_empty() {
        return 0.0;
    }
    let cleaned = match value.find(['s', 'S']) {
        Some(at) => format!("{}{}", &value[..at], &value[at + 1..]),
        None => value.to_string(),
    };
    let cleaned = cleaned.trim();
    let parts: Vec<&str> = cleaned.split('/').collect();
    if let [numerator, denominator] = parts[..] {
        let denominator = js_float(denominator);
        return if denominator != 0.0 {
            js_float(numerator) / denominator
        } else {
            0.0
        };
    }
    let number = js_float(cleaned);
    if number.is_nan() { 0.0 } else { number }
}

fn seconds(value: &str) -> f64 {
    if value.contains(':') {
        return value.split(':').fold(0.0, |total, part| {
            total * 60.0 + part.trim().parse::<f64>().unwrap_or(f64::NAN)
        });
    }
    let split = value
        .find(|c: char| c.is_alphabetic())
        .unwrap_or(value.len());
    let Ok(number) = value[..split].trim().parse::<f64>() else {
        return f64::NAN;
    };
    match value[split..].trim() {
        "" | "s" | "sec" => number,
        "ms" => number / 1000.0,
        "m" | "min" => number * 60.0,
        "h" => number * 3600.0,
        _ => f64::NAN,
    }
}

fn never() -> Option<Fragment> {
    Some(("0".to_string(), Vec::new()))
}

fn fragment(sql: impl Into<String>, params: Vec<Value>) -> Option<Fragment> {
    Some((sql.into(), params))
}

fn phrase(columns: &[&str], needle: &str) -> String {
    format!(
        "{{{}}} : \"{}\"",
        columns.join(" "),
        needle.replace('"', "\"\"")
    )
}

fn keyword(value: &str) -> Option<Part> {
    let path = |separators: &[char]| {
        let segments: Vec<&str> = value
            .split(separators)
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .collect();
        (!segments.is_empty()).then(|| {
            let path = segments.join(&SEGMENT.to_string());
            phrase(&["keywords"], &format!("{SEGMENT}{path}{SEGMENT}"))
        })
    };
    let named = path(&['|'])?;
    let nested = if value.contains('|') {
        None
    } else {
        path(&['/', '>'])
    };
    Some(Part::Text(match nested {
        Some(nested) if nested != named => format!("{named} OR {nested}"),
        _ => named,
    }))
}

fn text(columns: &[&str], needle: &str) -> Option<Part> {
    if needle.chars().count() >= 3 {
        return Some(Part::Text(phrase(columns, needle)));
    }
    let scans: Vec<String> = columns
        .iter()
        .map(|column| match *column {
            "folder" => format!(
                "{DIR} IN (SELECT d.dir_id FROM dirs d JOIN roots r ON r.root_id = d.root_id
                   WHERE instr(ulower({}), ?))",
                index::schema::folder_path()
            ),
            column => format!("instr(ulower({}), ?)", scan_column(column)),
        })
        .collect();
    Some(Part::Sql((
        format!("({})", scans.join(" OR ")),
        vec![Value::Text(needle.to_string()); columns.len()],
    )))
}

fn scan_column(column: &str) -> &'static str {
    match column {
        "name" => FILE_NAME,
        "title" => "i.title",
        "caption" => "i.caption",
        "keywords" => KEYWORDS,
        "camera" => "coalesce(i.make, '') || ' ' || coalesce(i.model, '')",
        "lens" => "i.lens_text",
        _ => "NULL",
    }
}

fn numeric(
    column: &str,
    op: Op,
    value: &str,
    parse: fn(&str) -> f64,
    zero_when_missing: bool,
) -> Option<Fragment> {
    let (lower, upper) = match value.split_once("..") {
        Some((low, high)) => {
            let bound = |text: &str| {
                let text = text.trim();
                (!text.is_empty()).then(|| (parse(text), true))
            };
            (bound(low), bound(high))
        }
        None => {
            let number = parse(value);
            match op {
                Op::Eq => (Some((number, true)), Some((number, true))),
                Op::Gt => (Some((number, false)), None),
                Op::Ge => (Some((number, true)), None),
                Op::Lt => (None, Some((number, false))),
                Op::Le => (None, Some((number, true))),
            }
        }
    };
    lower.or(upper)?;
    if lower
        .into_iter()
        .chain(upper)
        .any(|(number, _)| number.is_nan())
    {
        return never();
    }
    let slack = |number: f64| number.abs() * 1e-6;
    let mut conditions = Vec::new();
    let mut params = Vec::new();
    if let Some((number, inclusive)) = lower {
        conditions.push(format!("{column} {} ?", if inclusive { ">=" } else { ">" }));
        params.push(Value::Real(if inclusive {
            number - slack(number)
        } else {
            number + slack(number)
        }));
    }
    if let Some((number, inclusive)) = upper {
        conditions.push(format!("{column} {} ?", if inclusive { "<=" } else { "<" }));
        params.push(Value::Real(if inclusive {
            number + slack(number)
        } else {
            number - slack(number)
        }));
    }
    let zero_matches = lower
        .is_none_or(|(n, inclusive)| if inclusive { 0.0 >= n } else { 0.0 > n })
        && upper.is_none_or(|(n, inclusive)| if inclusive { 0.0 <= n } else { 0.0 < n });
    let joined = conditions.join(" AND ");
    if zero_when_missing && zero_matches {
        fragment(format!("({column} IS NULL OR ({joined}))"), params)
    } else {
        fragment(format!("({joined})"), params)
    }
}

enum When {
    Span(NaiveDateTime, NaiveDateTime),
    Ago(NaiveDateTime),
}

fn when(value: &str, now: NaiveDateTime) -> Option<When> {
    let value = value.trim();
    if let Some(unit) = value.chars().last().filter(|c| c.is_ascii_alphabetic()) {
        let amount: u32 = value[..value.len() - 1].parse().ok()?;
        return Some(When::Ago(match unit {
            'd' => now - Duration::days(i64::from(amount)),
            'w' => now - Duration::weeks(i64::from(amount)),
            'm' => now.checked_sub_months(Months::new(amount))?,
            'y' => now.checked_sub_months(Months::new(amount.checked_mul(12)?))?,
            _ => return None,
        }));
    }
    let parts: Vec<&str> = value.split(['-', '/', '.', ':']).collect();
    if parts.len() > 3 || parts[0].len() != 4 {
        return None;
    }
    let year: i32 = parts[0].parse().ok()?;
    let month: u32 = parts.get(1).map_or(Some(1), |part| part.parse().ok())?;
    let day: u32 = parts.get(2).map_or(Some(1), |part| part.parse().ok())?;
    let start = NaiveDate::from_ymd_opt(year, month, day)?;
    let end = match parts.len() {
        1 => NaiveDate::from_ymd_opt(year + 1, 1, 1)?,
        2 => start.checked_add_months(Months::new(1))?,
        _ => start.succ_opt()?,
    };
    Some(When::Span(
        start.and_hms_opt(0, 0, 0)?,
        end.and_hms_opt(0, 0, 0)?,
    ))
}

fn moments(
    op: Op,
    value: &str,
    now: NaiveDateTime,
) -> Option<(Option<NaiveDateTime>, Option<NaiveDateTime>)> {
    let span = |text: &str| {
        Some(match when(text, now)? {
            When::Span(start, end) => (start, end),
            When::Ago(moment) => (moment, moment),
        })
    };
    if let Some((low, high)) = value.split_once("..") {
        let (low, high) = (low.trim(), high.trim());
        let low = if low.is_empty() {
            None
        } else {
            Some(span(low)?)
        };
        let high = if high.is_empty() {
            None
        } else {
            Some(span(high)?)
        };
        return Some(match (low, high) {
            (Some(a), Some(b)) => (Some(a.0.min(b.0)), Some(a.1.max(b.1))),
            (Some(a), None) => (Some(a.0), None),
            (None, Some(b)) => (None, Some(b.1)),
            (None, None) => (None, None),
        });
    }
    Some(match (when(value, now)?, op) {
        (When::Span(start, end), Op::Eq) => (Some(start), Some(end)),
        (When::Span(_, end), Op::Gt) => (Some(end), None),
        (When::Span(start, _), Op::Ge) => (Some(start), None),
        (When::Span(start, _), Op::Lt) => (None, Some(start)),
        (When::Span(_, end), Op::Le) => (None, Some(end)),
        (When::Ago(moment), Op::Eq | Op::Lt | Op::Le) => (Some(moment), None),
        (When::Ago(moment), Op::Gt | Op::Ge) => (None, Some(moment)),
    })
}

fn local_millis(moment: NaiveDateTime) -> i64 {
    Local.from_local_datetime(&moment).earliest().map_or_else(
        || moment.and_utc().timestamp_millis(),
        |t| t.timestamp_millis(),
    )
}

fn dated(
    column: &str,
    op: Op,
    value: &str,
    now: NaiveDateTime,
    convert: fn(NaiveDateTime) -> Value,
) -> Option<Fragment> {
    let Some((start, end)) = moments(op, value, now) else {
        return never();
    };
    let mut conditions = Vec::new();
    let mut params = Vec::new();
    if let Some(start) = start {
        conditions.push(format!("{column} >= ?"));
        params.push(convert(start));
    }
    if let Some(end) = end {
        conditions.push(format!("{column} < ?"));
        params.push(convert(end));
    }
    if conditions.is_empty() {
        return None;
    }
    fragment(format!("({})", conditions.join(" AND ")), params)
}

fn capture_moment(moment: NaiveDateTime) -> Value {
    Value::Text(moment.format("%Y-%m-%d %H:%M:%S").to_string())
}

fn epoch_moment(moment: NaiveDateTime) -> Value {
    Value::Integer(local_millis(moment))
}

fn clock_moment(moment: NaiveDateTime) -> Value {
    Value::Text(format!("{:013}", local_millis(moment).max(0)))
}

fn term(field: Option<Field>, op: Op, value: &str, context: &Context) -> Option<Part> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let equality = op == Op::Eq;
    let text_value = || Value::Text(value.to_string());
    let sql = match field {
        None => return text(TEXT_COLUMNS, value),
        Some(Field::Camera) if equality => return text(&["camera"], value),
        Some(Field::Lens) if equality => return text(&["lens"], value),
        Some(Field::Name) => return text(&["name"], value),
        Some(Field::Title) => return text(&["title"], value),
        Some(Field::Caption) => return text(&["caption"], value),
        Some(Field::Folder) => {
            return text(&["folder"], &value.replace(['/', '\\'], MAIN_SEPARATOR_STR));
        }
        Some(Field::Keyword) if value != "none" => return keyword(value),
        Some(Field::Iso) => numeric(ISO, op, value, js_float, true),
        Some(Field::Aperture) => numeric(APERTURE, op, value, js_float, true),
        Some(Field::Shutter) => numeric(SHUTTER, op, value, js_shutter, true),
        Some(Field::Focal) => numeric(FOCAL, op, value, js_float, true),
        Some(Field::Rating) => numeric(RATING, op, value, js_float, true),
        Some(Field::Duration) => numeric(DURATION, op, value, seconds, false),
        Some(Field::Fps) => numeric(FPS, op, value, js_float, false),
        Some(Field::Color) if equality => fragment(
            format!("instr(coalesce({LABEL}, ''), ?)"),
            vec![text_value()],
        ),
        Some(Field::Camera | Field::Lens | Field::Color) => never(),
        Some(Field::Label) if value == "none" => {
            fragment(format!("coalesce({LABEL}, '') = ''"), Vec::new())
        }
        Some(Field::Label) => fragment(format!("{LABEL} = ?"), vec![text_value()]),
        Some(Field::Flag) => match value {
            "pick" | "picked" => fragment(format!("{FLAG} = 'pick'"), Vec::new()),
            "reject" | "rejected" => fragment(format!("{FLAG} = 'reject'"), Vec::new()),
            "none" | "unflagged" => fragment(format!("coalesce({FLAG}, '') = ''"), Vec::new()),
            _ => never(),
        },
        Some(Field::Keyword) => fragment(format!("coalesce({KEYWORDS}, '') = ''"), Vec::new()),
        Some(Field::Type) => match value {
            "raw" => fragment(format!("{IS_RAW} = 1"), Vec::new()),
            "jpeg" | "jpg" => fragment(format!("{EXT} IN ('jpg', 'jpeg')"), Vec::new()),
            "photo" | "image" => fragment(format!("{KIND} = 'photo'"), Vec::new()),
            "video" | "project" => fragment(format!("{KIND} = ?"), vec![text_value()]),
            _ => fragment(
                format!("{EXT} = ?"),
                vec![Value::Text(value.trim_start_matches('.').to_string())],
            ),
        },
        Some(Field::Ext) => fragment(
            format!("{EXT} = ?"),
            vec![Value::Text(value.trim_start_matches('.').to_string())],
        ),
        Some(Field::City | Field::Country) => {
            let column = if field == Some(Field::City) {
                CITY
            } else {
                COUNTRY
            };
            if value == "none" {
                fragment(format!("coalesce({column}, '') = ''"), Vec::new())
            } else {
                fragment(format!("ulower({column}) = ?"), vec![text_value()])
            }
        }
        Some(Field::Dup) => duplicates::dup_filter(value),
        Some(Field::Taken) => dated(CAPTURE_TIME, op, value, context.local, capture_moment),
        Some(Field::Added) => dated(ADDED_AT, op, value, context.local, epoch_moment),
        Some(Field::Copy) => match value {
            "yes" | "true" | "1" => fragment(format!("{COPY_TAG} != ''"), Vec::new()),
            "no" | "false" | "0" => fragment(format!("{COPY_TAG} = ''"), Vec::new()),
            _ => None,
        },
        Some(Field::Edited) => match value {
            "yes" | "true" | "1" => fragment(format!("{EDITED} = 1"), Vec::new()),
            "no" | "false" | "0" => fragment(format!("{EDITED} = 0"), Vec::new()),
            _ => dated(EDITED_AT, op, value, context.local, clock_moment)
                .map(|(sql, params)| (format!("({EDITED} = 1 AND {sql})"), params)),
        },
    };
    sql.map(Part::Sql)
}

fn compile(node: &Node, context: &Context) -> Option<Part> {
    match node {
        Node::Term(field, op, value) => term(*field, *op, value, context),
        Node::Not(inner) => {
            let (sql, params) = context.sql(compile(inner, context)?);
            Some(Part::Sql((format!("NOT coalesce(({sql}), 0)"), params)))
        }
        Node::All(items) | Node::Any(items) => {
            let joiner = if matches!(node, Node::Any(_)) {
                " OR "
            } else {
                " AND "
            };
            let mut filters = Vec::new();
            let mut fragments = Vec::new();
            for item in items {
                match compile(item, context) {
                    Some(Part::Text(filter)) => filters.push(format!("({filter})")),
                    Some(part) => fragments.push(context.sql(part)),
                    None if joiner == " OR " => return None,
                    None => {}
                }
            }
            let filter = (!filters.is_empty()).then(|| filters.join(joiner));
            if fragments.is_empty() {
                return filter.map(Part::Text);
            }
            fragments.extend(filter.map(|filter| context.sql(Part::Text(filter))));
            if fragments.len() == 1 {
                return fragments.pop().map(Part::Sql);
            }
            let (sqls, params): (Vec<String>, Vec<Vec<Value>>) = fragments.into_iter().unzip();
            Some(Part::Sql((
                format!("({})", sqls.join(joiner)),
                params.concat(),
            )))
        }
    }
}

fn components(path: &str) -> Vec<&str> {
    path.split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect()
}

fn same_parts(a: &[&str], b: &[&str]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| roots::name_key(x) == roots::name_key(y))
}

fn joined(base: &str, parts: &[&str]) -> String {
    let mut path = base.to_string();
    for part in parts {
        path.push(MAIN_SEPARATOR);
        path.push_str(part);
    }
    path
}

fn scoped_dirs(
    conn: &Connection,
    folder: &str,
    recursive: bool,
) -> rusqlite::Result<HashMap<i64, String>> {
    let base = folder.trim_end_matches(['/', '\\']);
    let target = components(folder);
    let roots: Vec<(String, String)> = conn
        .prepare_cached(ROOTS)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut dirs = HashMap::new();
    for (root_id, mount) in roots {
        let mount = components(&mount);
        let shared = mount.len().min(target.len());
        if !same_parts(&mount[..shared], &target[..shared])
            || (mount.len() > target.len() && !recursive)
        {
            continue;
        }
        let inner = &target[shared..];
        let outer = &mount[shared..];
        let mut statement = conn.prepare_cached(ROOT_DIRS)?;
        let mut rows = statement.query([&root_id])?;
        while let Some(row) = rows.next()? {
            let rel: String = row.get(1)?;
            let rel = components(&rel);
            if rel.len() < inner.len()
                || !same_parts(&rel[..inner.len()], inner)
                || (!recursive && rel.len() != inner.len())
            {
                continue;
            }
            let tail: Vec<&str> = outer.iter().chain(&rel[inner.len()..]).copied().collect();
            dirs.insert(row.get(0)?, joined(base, &tail));
        }
    }
    Ok(dirs)
}

pub fn all_dirs(conn: &Connection) -> rusqlite::Result<HashMap<i64, String>> {
    let mut statement = conn.prepare_cached(ALL_DIRS)?;
    let mut rows = statement.query([])?;
    let mut dirs = HashMap::new();
    while let Some(row) = rows.next()? {
        let mount: String = row.get(1)?;
        let rel: String = row.get(2)?;
        dirs.insert(
            row.get(0)?,
            joined(mount.trim_end_matches(['/', '\\']), &components(&rel)),
        );
    }
    Ok(dirs)
}

fn folder_key(path: &str) -> String {
    components(path)
        .iter()
        .map(|part| roots::name_key(part))
        .collect::<Vec<_>>()
        .join("/")
}

fn file_id(conn: &Connection, dir: i64, name: &str) -> rusqlite::Result<Option<i64>> {
    let exact = conn
        .prepare_cached(FILE_BY_NAME)?
        .query_row(rusqlite::params![dir, name], |row| row.get(0))
        .optional()?;
    if exact.is_some() || !roots::case_insensitive() {
        return Ok(exact);
    }
    conn.prepare_cached(&format!("{FILE_BY_NAME} COLLATE NOCASE"))?
        .query_row(rusqlite::params![dir, name], |row| row.get(0))
        .optional()
}

fn id_list(ids: impl Iterator<Item = i64>) -> String {
    ids.map(|id| id.to_string()).collect::<Vec<_>>().join(",")
}

fn searches_text(node: &Node) -> bool {
    match node {
        Node::Term(field, _, _) => matches!(
            field,
            None | Some(
                Field::Camera
                    | Field::Lens
                    | Field::Name
                    | Field::Title
                    | Field::Caption
                    | Field::Folder
                    | Field::Keyword
            )
        ),
        Node::Not(inner) => searches_text(inner),
        Node::All(items) | Node::Any(items) => items.iter().any(searches_text),
    }
}

fn condition(
    conn: &Connection,
    query: &Node,
    scope: Option<String>,
) -> rusqlite::Result<Option<Fragment>> {
    let mut context = Context {
        local: Local::now().naive_local(),
        rowids: None,
    };
    let mut clauses = Vec::new();
    if let Some(scope) = scope {
        if searches_text(query) {
            let bounds: (Option<i64>, Option<i64>) = conn.query_row(
                &format!("SELECT min({ROWID}), max({ROWID}) FROM {FROM} WHERE {scope}"),
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let (Some(low), Some(high)) = bounds else {
                return Ok(None);
            };
            context.rowids = Some((low, high));
        }
        clauses.push(scope);
    }
    let mut params = Vec::new();
    if let Some((sql, condition_params)) = compile(query, &context).map(|part| context.sql(part)) {
        clauses.push(sql);
        params = condition_params;
    }
    Ok(Some((clauses.join(" AND "), params)))
}

fn statement(
    conn: &Connection,
    query: &Node,
    scope: Option<String>,
    columns: &str,
) -> rusqlite::Result<Option<Fragment>> {
    Ok(condition(conn, query, scope)?.map(|(condition, params)| {
        (
            format!(
                "SELECT {columns} FROM {FROM}{}{condition}",
                if condition.is_empty() { "" } else { " WHERE " }
            ),
            params,
        )
    }))
}

fn matches(
    conn: &Connection,
    query: &Node,
    scope: Option<String>,
    mut visit: impl FnMut(i64, i64, &str, &str),
) -> rusqlite::Result<()> {
    let columns = format!("{DIR}, {FILE_ID}, {FILE_NAME}, {COPY_TAG}");
    let Some((sql, params)) = statement(conn, query, scope, &columns)? else {
        return Ok(());
    };
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(rusqlite::params_from_iter(params))?;
    while let Some(row) = rows.next()? {
        let tag = row.get_ref(3)?;
        visit(
            row.get(0)?,
            row.get(1)?,
            row.get_ref(2)?.as_str()?,
            if tag == rusqlite::types::ValueRef::Null {
                ""
            } else {
                tag.as_str()?
            },
        );
    }
    Ok(())
}

type Wanted = HashMap<(i64, String), Vec<usize>>;

fn locate(conn: &Connection, paths: &[String]) -> rusqlite::Result<(Wanted, Vec<usize>)> {
    let mut folders: HashMap<String, Vec<i64>> = HashMap::new();
    for (dir, folder) in all_dirs(conn)? {
        folders.entry(folder_key(&folder)).or_default().push(dir);
    }
    let mut wanted: Wanted = HashMap::new();
    let mut missing = Vec::new();
    for (position, virtual_path) in paths.iter().enumerate() {
        let (base, tag) = split_virtual(virtual_path);
        let path = Path::new(base);
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            continue;
        };
        let mut found = false;
        for &dir in folders
            .get(&folder_key(&parent.to_string_lossy()))
            .into_iter()
            .flatten()
        {
            if let Some(file) = file_id(conn, dir, &name.to_string_lossy())? {
                found |= conn
                    .prepare_cached(IMAGE_BY_TAG)?
                    .exists(rusqlite::params![file, tag])?;
                wanted
                    .entry((file, tag.to_string()))
                    .or_default()
                    .push(position);
            }
        }
        if !found {
            missing.push(position);
        }
    }
    Ok((wanted, missing))
}

pub fn unindexed(conn: &Connection, paths: &[String]) -> rusqlite::Result<Vec<String>> {
    let (_, missing) = locate(conn, paths)?;
    Ok(missing
        .into_iter()
        .map(|position| paths[position].clone())
        .collect())
}

type Scoped = (HashMap<i64, String>, Option<String>);

fn scope_clause(conn: &Connection, scope: &QueryScope) -> rusqlite::Result<Option<Scoped>> {
    Ok(Some(match &scope.folder {
        _ if scope.library == Some(true) => {
            (all_dirs(conn)?, Some(format!("{DIR} IN ({LIBRARY_DIRS})")))
        }
        Some(folder) => {
            let dirs = scoped_dirs(conn, folder, scope.recursive.unwrap_or(false))?;
            if dirs.is_empty() {
                return Ok(None);
            }
            let clause = format!("{DIR} IN ({})", id_list(dirs.keys().copied()));
            (dirs, Some(clause))
        }
        None => (all_dirs(conn)?, None),
    }))
}

pub fn search(conn: &Connection, query: &str, scope: &QueryScope) -> rusqlite::Result<Vec<String>> {
    let query = parse(query);
    let mut found = Vec::new();
    if let Some(paths) = &scope.paths {
        let (wanted, _) = locate(conn, paths)?;
        if wanted.is_empty() {
            return Ok(found);
        }
        let files: HashSet<i64> = wanted.keys().map(|(file, _)| *file).collect();
        let mut hits = HashSet::new();
        let clause = format!("{FILE_ID} IN ({})", id_list(files.into_iter()));
        matches(conn, &query, Some(clause), |_, file, _, tag| {
            if let Some(positions) = wanted.get(&(file, tag.to_string())) {
                hits.extend(positions.iter().copied());
            }
        })?;
        found.extend(
            paths
                .iter()
                .enumerate()
                .filter(|(position, _)| hits.contains(position))
                .map(|(_, path)| path.clone()),
        );
        return Ok(found);
    }
    let Some((dirs, clause)) = scope_clause(conn, scope)? else {
        return Ok(found);
    };
    matches(conn, &query, clause, |dir, _, name, tag| {
        if let Some(folder) = dirs.get(&dir) {
            found.push(virtual_path(
                &format!("{folder}{MAIN_SEPARATOR}{name}"),
                tag,
            ));
        }
    })?;
    Ok(found)
}

pub fn scope_filter(conn: &Connection, scope: &QueryScope) -> rusqlite::Result<Option<Fragment>> {
    let Some(query) = scope
        .query
        .as_deref()
        .filter(|query| !query.trim().is_empty())
    else {
        return Ok(None);
    };
    let found = match scope_clause(conn, scope)? {
        Some((_, clause)) => condition(conn, &parse(query), clause)?,
        None => None,
    };
    Ok(Some(match found {
        Some((condition, params)) if !condition.is_empty() => (format!("({condition})"), params),
        Some(_) => ("1".to_string(), Vec::new()),
        None => ("0".to_string(), Vec::new()),
    }))
}

pub fn count(conn: &Connection, query: &str, scope: &QueryScope) -> rusqlite::Result<u64> {
    if scope.library != Some(true) {
        return Ok(search(conn, query, scope)?.len() as u64);
    }
    let Some((_, clause)) = scope_clause(conn, scope)? else {
        return Ok(0);
    };
    let Some((sql, params)) = statement(conn, &parse(query), clause, "count(*)")? else {
        return Ok(0);
    };
    conn.query_row(&sql, rusqlite::params_from_iter(params), |row| {
        row.get::<_, i64>(0)
    })
    .map(|count| count as u64)
}

pub fn split_virtual(path: &str) -> (&str, &str) {
    path.rsplit_once("?vc=").unwrap_or((path, ""))
}

pub fn photo_row(conn: &Connection, path: &str) -> rusqlite::Result<Option<PhotoRow>> {
    let (base, tag) = split_virtual(path);
    let Some((root, rel, name)) = roots::locate_file(Path::new(base)) else {
        return Ok(None);
    };
    let row = |sql: &str| {
        conn.prepare_cached(sql)?
            .query_row(params![root.id, rel, name, tag], |row| {
                Ok(PhotoRow {
                    rowid: row.get(0)?,
                    keywords: row.get(1)?,
                    dir_id: row.get(2)?,
                    capture_time: row.get(3)?,
                })
            })
            .optional()
    };
    let found = row(PHOTO_ROW)?;
    if found.is_some() || !roots::case_insensitive() {
        return Ok(found);
    }
    row(PHOTO_ROW_NOCASE)
}

#[tauri::command]
pub async fn library_query(query: String, scope: QueryScope) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let index = index::get().ok_or_else(|| "Library index is not available".to_string())?;
        index::barrier();
        if let Some(paths) = &scope.paths {
            let missing = index
                .read(|conn| unindexed(conn, paths))
                .map_err(|e| e.to_string())?;
            if !missing.is_empty() {
                index_paths(&missing);
                index::barrier();
            }
        }
        index
            .read(|conn| search(conn, &query, &scope))
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

const ID_CHUNK: usize = 500;

fn nocase() -> &'static str {
    if roots::case_insensitive() {
        " COLLATE NOCASE"
    } else {
        ""
    }
}

pub(crate) fn path_rowid(conn: &Connection, path: &str) -> rusqlite::Result<Option<i64>> {
    let (base, tag) = split_virtual(path);
    let Some(file) = index::rows::FileRef::of(Path::new(base)) else {
        return Ok(None);
    };
    let lookup = |collate: &str| {
        conn.prepare_cached(&format!(
            "SELECT i.rowid FROM images i JOIN files f ON f.file_id = i.file_id
             JOIN dirs d ON d.dir_id = f.dir_id
             WHERE d.root_id = ?1 AND d.rel_path{collate} = ?2 AND f.name{collate} = ?3 AND i.copy_tag = ?4"
        ))?
        .query_row(
            params![file.root.id, file.rel_dir, file.name, tag],
            |row| row.get::<_, i64>(0),
        )
        .optional()
    };
    match lookup("")? {
        Some(rowid) => Ok(Some(rowid)),
        None if roots::case_insensitive() => lookup(" COLLATE NOCASE"),
        None => Ok(None),
    }
}

pub(crate) fn stored_thumbnail(
    conn: &Connection,
    path: &str,
) -> rusqlite::Result<Option<(String, u8, bool)>> {
    let Some(rowid) = path_rowid(conn, path)? else {
        return Ok(None);
    };
    conn.prepare_cached(
        "SELECT thumb_key, rating, edited FROM images WHERE rowid = ?1 AND thumb_key IS NOT NULL",
    )?
    .query_row([rowid], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
    .optional()
}

fn folder_dirs(conn: &Connection, folder: &Path, recursive: bool) -> rusqlite::Result<Vec<i64>> {
    let mounts: Vec<(String, String)> = conn
        .prepare_cached("SELECT root_id, mount_path FROM roots")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut dirs = Vec::new();
    for (root_id, mount) in mounts {
        let mount = Path::new(&mount);
        let rel = match roots::rel_under(mount, folder) {
            Some(rel) => rel,
            None if recursive && roots::rel_under(folder, mount).is_some() => String::new(),
            None => continue,
        };
        let sql = if recursive {
            format!(
                "SELECT dir_id FROM dirs WHERE root_id = ?1 AND (?2 = '' OR rel_path{c} = ?2
                   OR (rel_path{c} > ?2 || '/' AND rel_path{c} < ?2 || '0'))",
                c = nocase()
            )
        } else {
            format!(
                "SELECT dir_id FROM dirs WHERE root_id = ?1 AND rel_path{} = ?2",
                nocase()
            )
        };
        let mut statement = conn.prepare_cached(&sql)?;
        let found = statement.query_map(params![root_id, rel], |row| row.get::<_, i64>(0))?;
        for dir in found {
            dirs.push(dir?);
        }
    }
    Ok(dirs)
}

pub(crate) fn scope_fragment(
    conn: &Connection,
    scope: Option<&QueryScope>,
) -> rusqlite::Result<Option<Fragment>> {
    let Some(scope) = scope else {
        return Ok(None);
    };
    if let Some(paths) = &scope.paths {
        let mut rowids = Vec::with_capacity(paths.len());
        for path in paths {
            rowids.extend(path_rowid(conn, path)?);
        }
        return Ok(Some((
            format!("i.rowid IN ({})", id_list(rowids.into_iter())),
            Vec::new(),
        )));
    }
    if let Some(filter) = scope_filter(conn, scope)? {
        return Ok(Some(filter));
    }
    if let Some(folder) = &scope.folder {
        let dirs = folder_dirs(conn, Path::new(folder), scope.recursive.unwrap_or(false))?;
        return Ok(Some((
            format!("f.dir_id IN ({})", id_list(dirs.into_iter())),
            Vec::new(),
        )));
    }
    Ok(None)
}

pub(crate) fn rowid_paths(
    conn: &Connection,
    rowids: &[i64],
) -> rusqlite::Result<HashMap<i64, String>> {
    let mut paths = HashMap::with_capacity(rowids.len());
    for chunk in rowids.chunks(ID_CHUNK) {
        let mut statement = conn.prepare(&format!(
            "SELECT i.rowid, r.mount_path, d.rel_path, f.name, i.copy_tag FROM images i
             JOIN files f ON f.file_id = i.file_id JOIN dirs d ON d.dir_id = f.dir_id
             JOIN roots r ON r.root_id = d.root_id WHERE i.rowid IN ({})",
            id_list(chunk.iter().copied())
        ))?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let mount: String = row.get(1)?;
            let rel: String = row.get(2)?;
            let name: String = row.get(3)?;
            let tag: String = row.get(4)?;
            let source = roots::dir_path(Path::new(&mount), &rel).join(name);
            paths.insert(row.get(0)?, virtual_path(&source.to_string_lossy(), &tag));
        }
    }
    Ok(paths)
}

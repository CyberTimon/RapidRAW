use super::lua::{Lua, LuaTable, format_number};
use chrono::{Duration, Months, NaiveDate, NaiveDateTime};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Rule {
    Group { combine: Combine, rules: Vec<Rule> },
    Criterion(Criterion),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Combine {
    All,
    Any,
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Criterion {
    pub criteria: String,
    pub operation: String,
    pub value: Lua,
    pub value2: Lua,
    pub units: Option<String>,
}

pub(crate) fn parse_rule(lua: &Lua) -> Result<Rule, String> {
    let table = lua
        .as_table()
        .ok_or("smart collection rule is not a table")?;
    if table.get("criteria").is_none()
        && table.items.is_empty()
        && let Some(inner) = table.get("value")
    {
        return parse_rule(inner);
    }
    Ok(parse_table(table))
}

fn parse_table(table: &LuaTable) -> Rule {
    if let Some(criteria) = table.get("criteria") {
        let text = |key: &str| {
            table
                .get(key)
                .and_then(Lua::as_str)
                .unwrap_or_default()
                .to_string()
        };
        return Rule::Criterion(Criterion {
            criteria: criteria.as_str().unwrap_or_default().to_string(),
            operation: text("operation"),
            value: table.get("value").cloned().unwrap_or(Lua::Nil),
            value2: table.get("value2").cloned().unwrap_or(Lua::Nil),
            units: table
                .get("value_units")
                .and_then(Lua::as_str)
                .map(str::to_string),
        });
    }
    let combine = match table.get("combine").and_then(Lua::as_str) {
        Some("union") => Combine::Any,
        Some("exclude") => Combine::None,
        _ => Combine::All,
    };
    let rules = table
        .items
        .iter()
        .filter_map(Lua::as_table)
        .map(parse_table)
        .collect();
    Rule::Group { combine, rules }
}

struct Term {
    text: String,
    atomic: bool,
}

impl Term {
    fn atom(text: String) -> Term {
        Term { text, atomic: true }
    }

    fn wrapped(self) -> String {
        if self.atomic {
            self.text
        } else {
            format!("({})", self.text)
        }
    }

    fn negated(self) -> Term {
        if self.atomic {
            match self.text.strip_prefix('-') {
                Some(positive) => Term::atom(positive.to_string()),
                None => Term::atom(format!("-{}", self.text)),
            }
        } else {
            Term::atom(format!("-({})", self.text))
        }
    }
}

pub(crate) fn to_query(rule: &Rule) -> Result<String, String> {
    match rule {
        Rule::Group {
            combine: Combine::All,
            rules,
        } => Ok(rules
            .iter()
            .map(term)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|t| t.text)
            .collect::<Vec<_>>()
            .join(" ")),
        _ => term(rule).map(|t| t.text),
    }
}

fn term(rule: &Rule) -> Result<Term, String> {
    match rule {
        Rule::Criterion(criterion) => criterion_term(criterion),
        Rule::Group { combine, rules } => {
            let mut parts = rules.iter().map(term).collect::<Result<Vec<_>, _>>()?;
            if parts.is_empty() {
                return Err("an empty rule group".to_string());
            }
            let joined = match combine {
                Combine::All if parts.len() == 1 => parts.remove(0),
                Combine::All => Term {
                    text: parts
                        .into_iter()
                        .map(|p| p.text)
                        .collect::<Vec<_>>()
                        .join(" "),
                    atomic: false,
                },
                Combine::Any | Combine::None => any_of(parts),
            };
            Ok(if *combine == Combine::None {
                joined.negated()
            } else {
                joined
            })
        }
    }
}

fn any_of(mut parts: Vec<Term>) -> Term {
    if parts.len() == 1 {
        return parts.remove(0);
    }
    Term::atom(format!(
        "({})",
        parts
            .into_iter()
            .map(Term::wrapped)
            .collect::<Vec<_>>()
            .join(" OR ")
    ))
}

fn all_of(mut parts: Vec<Term>) -> Term {
    if parts.len() == 1 {
        return parts.remove(0);
    }
    Term {
        text: parts
            .into_iter()
            .map(|p| p.text)
            .collect::<Vec<_>>()
            .join(" "),
        atomic: false,
    }
}

fn query_value(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.contains('"') {
        return Err(format!("the value '{}'", value));
    }
    let needs_quotes = value
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | ':' | '<' | '>' | '='))
        || value.starts_with('-')
        || value.contains("..")
        || value == "OR";
    Ok(if needs_quotes {
        format!("\"{}\"", value)
    } else {
        value.to_string()
    })
}

fn field_term(field: &str, value: &str) -> Result<Term, String> {
    let value = query_value(value)?;
    Ok(Term::atom(if field.is_empty() {
        value
    } else {
        format!("{}:{}", field, value)
    }))
}

fn words(value: &Lua) -> Vec<String> {
    value
        .as_str()
        .map(|text| text.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

fn has_modifier(word: &str) -> bool {
    word.starts_with(['!', '+']) || word.ends_with('+')
}

fn text_term(field: &str, c: &Criterion) -> Result<Term, String> {
    let list = words(&c.value);
    if list.is_empty() || list.iter().any(|w| has_modifier(w)) {
        return Err(describe(c));
    }
    let terms = || {
        list.iter()
            .map(|w| field_term(field, w))
            .collect::<Result<Vec<_>, _>>()
    };
    match c.operation.as_str() {
        "any" => Ok(any_of(terms()?)),
        "all" => Ok(all_of(terms()?)),
        "noneOf" => Ok(all_of(terms()?.into_iter().map(Term::negated).collect())),
        _ => Err(describe(c)),
    }
}

fn keyword_term(c: &Criterion) -> Result<Term, String> {
    let list = words(&c.value);
    let single = || -> Result<Term, String> {
        match list.as_slice() {
            [word] if !has_modifier(word) && !word.contains(['/', '>', '|']) => {
                field_term("kw", word)
            }
            _ => Err(describe(c)),
        }
    };
    match c.operation.as_str() {
        "==" => single(),
        "!=" => single().map(Term::negated),
        "empty" => Ok(Term::atom("kw:none".to_string())),
        "notEmpty" => Ok(Term::atom("-kw:none".to_string())),
        _ => Err(describe(c)),
    }
}

fn numeric_term(field: &str, c: &Criterion, default: Option<f64>) -> Result<Term, String> {
    let value = c.value.as_num().or(default).ok_or_else(|| describe(c))?;
    let v = format_number(value);
    let text = match c.operation.as_str() {
        "==" => format!("{}:{}", field, v),
        "!=" => format!("-{}:{}", field, v),
        ">" | "<" | ">=" | "<=" => format!("{}:{}{}", field, c.operation, v),
        "in" => {
            let other = c.value2.as_num().ok_or_else(|| describe(c))?;
            let (low, high) = if value <= other {
                (value, other)
            } else {
                (other, value)
            };
            format!("{}:{}..{}", field, format_number(low), format_number(high))
        }
        _ => return Err(describe(c)),
    };
    Ok(Term::atom(text))
}

const LABEL_COLOURS: [&str; 5] = ["red", "yellow", "green", "blue", "purple"];

fn label_from_value(value: &Lua) -> Option<String> {
    match value {
        Lua::Num(n) if *n == 0.0 => Some("none".to_string()),
        Lua::Num(n) if (1.0..=5.0).contains(n) && n.fract() == 0.0 => {
            Some(LABEL_COLOURS[*n as usize - 1].to_string())
        }
        Lua::Str(text) => {
            let lower = text.trim().to_lowercase();
            if lower == "none" {
                return Some(lower);
            }
            match super::normalize_label(&lower) {
                Some(label) if LABEL_COLOURS.contains(&label.as_str()) => Some(label),
                _ => None,
            }
        }
        _ => None,
    }
}

fn label_term(c: &Criterion) -> Result<Term, String> {
    match c.operation.as_str() {
        "==" | "!=" => {
            let label = label_from_value(&c.value).ok_or_else(|| describe(c))?;
            let term = Term::atom(format!("label:{}", label));
            Ok(if c.operation == "!=" {
                term.negated()
            } else {
                term
            })
        }
        "empty" if c.criteria == "labelText" => Ok(Term::atom("label:none".to_string())),
        "notEmpty" if c.criteria == "labelText" => Ok(Term::atom("-label:none".to_string())),
        _ => Err(describe(c)),
    }
}

fn pick_term(c: &Criterion) -> Result<Term, String> {
    let flag = match c.value.as_num() {
        Some(v) if v > 0.5 => "pick",
        Some(v) if v < -0.5 => "reject",
        Some(_) => "none",
        None => return Err(describe(c)),
    };
    let term = Term::atom(format!("flag:{}", flag));
    match c.operation.as_str() {
        "==" => Ok(term),
        "!=" => Ok(term.negated()),
        _ => Err(describe(c)),
    }
}

fn date_value(value: &Lua) -> Option<NaiveDate> {
    match value {
        Lua::Str(text) => text
            .get(..10)
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()),
        Lua::Num(seconds) => cocoa_time(*seconds).map(|t| t.date()),
        _ => None,
    }
}

pub(crate) fn cocoa_time(seconds: f64) -> Option<NaiveDateTime> {
    let base = NaiveDate::from_ymd_opt(2001, 1, 1)?.and_hms_opt(0, 0, 0)?;
    base.checked_add_signed(span_ms(seconds * 1000.0)?)
}

fn span_ms(ms: f64) -> Option<Duration> {
    if !ms.is_finite() || ms.abs() >= i64::MAX as f64 {
        return None;
    }
    Duration::try_milliseconds(ms as i64)
}

fn whole_months(n: f64, per: u32) -> Option<Months> {
    if n.fract() != 0.0 || !(0.0..=u32::MAX as f64).contains(&n) {
        return None;
    }
    Some(Months::new((n as u32).checked_mul(per)?))
}

fn relative_suffix(c: &Criterion, allow_long: bool) -> Option<String> {
    let n = c.value.as_num()?;
    if n <= 0.0 || n.fract() != 0.0 || n > u32::MAX as f64 {
        return None;
    }
    let n = n as i64;
    match c.units.as_deref().unwrap_or("days") {
        "days" | "day" => Some(format!("{}d", n)),
        "weeks" | "week" if allow_long => Some(format!("{}w", n)),
        "weeks" | "week" => Some(format!("{}d", n * 7)),
        "months" | "month" if allow_long => Some(format!("{}m", n)),
        "years" | "year" if allow_long => Some(format!("{}y", n)),
        _ => None,
    }
}

fn capture_term(c: &Criterion) -> Result<Term, String> {
    let fail = || describe(c);
    let date = || {
        date_value(&c.value)
            .map(|d| d.format("%Y-%m-%d").to_string())
            .ok_or_else(fail)
    };
    let text = match c.operation.as_str() {
        "==" => format!("taken:{}", date()?),
        "!=" => format!("-taken:{}", date()?),
        ">" | "<" | ">=" | "<=" => format!("taken:{}{}", c.operation, date()?),
        "in" => {
            let a = date_value(&c.value).ok_or_else(fail)?;
            let b = date_value(&c.value2).ok_or_else(fail)?;
            let (low, high) = if a <= b { (a, b) } else { (b, a) };
            format!(
                "taken:{}..{}",
                low.format("%Y-%m-%d"),
                high.format("%Y-%m-%d")
            )
        }
        "inLast" => format!("taken:{}", relative_suffix(c, true).ok_or_else(fail)?),
        "notInLast" => format!("-taken:{}", relative_suffix(c, true).ok_or_else(fail)?),
        _ => return Err(fail()),
    };
    Ok(Term::atom(text))
}

fn edit_date_term(c: &Criterion) -> Result<Term, String> {
    let suffix = relative_suffix(c, false).ok_or_else(|| describe(c))?;
    match c.operation.as_str() {
        "inLast" => Ok(Term::atom(format!("edited:{}", suffix))),
        "notInLast" => Ok(Term::atom(format!("-edited:{}", suffix))),
        _ => Err(describe(c)),
    }
}

fn bool_criterion(c: &Criterion) -> Option<bool> {
    match c.operation.as_str() {
        "isTrue" => Some(true),
        "isFalse" => Some(false),
        "==" => c.value.as_bool(),
        "!=" => c.value.as_bool().map(|v| !v),
        _ => None,
    }
}

fn file_format_term(c: &Criterion) -> Result<Term, String> {
    let value = c
        .value
        .as_str()
        .ok_or_else(|| describe(c))?
        .to_ascii_lowercase();
    let term = match value.as_str() {
        "raw" => Term {
            text: "type:raw -ext:dng".to_string(),
            atomic: false,
        },
        "dng" => Term::atom("ext:dng".to_string()),
        "jpg" | "jpeg" => Term::atom("type:jpeg".to_string()),
        "tif" | "tiff" => Term::atom("(ext:tif OR ext:tiff)".to_string()),
        "heic" | "heif" => Term::atom("(ext:heic OR ext:heif)".to_string()),
        "psd" | "png" | "avif" | "jxl" | "webp" => Term::atom(format!("ext:{}", value)),
        "video" => Term::atom("type:video".to_string()),
        _ => return Err(describe(c)),
    };
    match c.operation.as_str() {
        "==" => Ok(term),
        "!=" => Ok(term.negated()),
        _ => Err(describe(c)),
    }
}

fn criterion_term(c: &Criterion) -> Result<Term, String> {
    match c.criteria.as_str() {
        "rating" => numeric_term("rating", c, Some(0.0)),
        "pick" => pick_term(c),
        "labelColor" | "labelText" => label_term(c),
        "keywords" => keyword_term(c),
        "captureTime" => capture_term(c),
        "touchTime" => edit_date_term(c),
        "hasAdjustments" => match bool_criterion(c) {
            Some(true) => Ok(Term::atom("edited:yes".to_string())),
            Some(false) => Ok(Term::atom("edited:no".to_string())),
            None => Err(describe(c)),
        },
        "camera" => text_term("camera", c),
        "lens" => text_term("lens", c),
        "isoSpeedRating" => numeric_term("iso", c, None),
        "aperture" => numeric_term("f", c, None),
        "focalLength" => numeric_term("focal", c, None),
        "fileFormat" => file_format_term(c),
        "folder" => text_term("folder", c),
        "title" => text_term("title", c),
        "caption" => text_term("caption", c),
        "filename" | "fileName" => text_term("name", c),
        "all" | "allText" | "anyText" | "searchable" => text_term("", c),
        _ => Err(describe(c)),
    }
}

fn describe(c: &Criterion) -> String {
    let value = match &c.value {
        Lua::Str(text) => format!(" \"{}\"", text),
        Lua::Num(n) => format!(" {}", format_number(*n)),
        Lua::Bool(b) => format!(" {}", b),
        _ => String::new(),
    };
    format!("{} {}{}", c.criteria, c.operation, value)
}

pub(crate) struct EvalImage<'a> {
    pub rating: u8,
    pub pick: i8,
    pub label: Option<&'a str>,
    pub capture_time: Option<NaiveDateTime>,
    pub touch_time: Option<NaiveDateTime>,
    pub edited: bool,
    pub keywords: Vec<String>,
    pub title: &'a str,
    pub caption: &'a str,
    pub creator: &'a str,
    pub copyright: &'a str,
    pub file_name: String,
    pub folder: String,
    pub file_format: String,
    pub camera: String,
    pub lens: String,
    pub iso: Option<f64>,
    pub aperture: Option<f64>,
    pub focal: Option<f64>,
    pub city: &'a str,
    pub state: &'a str,
    pub country: &'a str,
    pub sublocation: &'a str,
    pub collections: Vec<String>,
    pub has_gps: bool,
}

pub(crate) fn matches(rule: &Rule, image: &EvalImage, now: NaiveDateTime) -> Option<bool> {
    match rule {
        Rule::Criterion(c) => criterion_matches(c, image, now),
        Rule::Group { combine, rules } => {
            let mut results = Vec::with_capacity(rules.len());
            for r in rules {
                results.push(matches(r, image, now)?);
            }
            Some(match combine {
                Combine::All => results.iter().all(|v| *v),
                Combine::Any => results.is_empty() || results.iter().any(|v| *v),
                Combine::None => !results.iter().any(|v| *v),
            })
        }
    }
}

fn text_matches(values: &[String], c: &Criterion) -> Option<bool> {
    let values: Vec<String> = values
        .iter()
        .map(|v| v.to_lowercase())
        .filter(|v| !v.is_empty())
        .collect();
    let needle = c.value.as_str().unwrap_or_default().trim().to_lowercase();
    let list: Vec<&str> = needle.split_whitespace().collect();
    if matches!(c.operation.as_str(), "any" | "all" | "words" | "noneOf")
        && list.iter().any(|w| has_modifier(w))
    {
        return None;
    }
    let contains = |word: &str| values.iter().any(|v| v.contains(word));
    let has_word = |word: &str| {
        values.iter().any(|v| {
            v.split(|ch: char| !ch.is_alphanumeric())
                .any(|token| token == word)
        })
    };
    Some(match c.operation.as_str() {
        "any" => list.iter().any(|w| contains(w)),
        "all" => list.iter().all(|w| contains(w)),
        "words" => list.iter().all(|w| has_word(w)),
        "noneOf" => !list.iter().any(|w| contains(w)),
        "beginsWith" => values.iter().any(|v| v.starts_with(&needle)),
        "endsWith" => values.iter().any(|v| v.ends_with(&needle)),
        "==" => values.contains(&needle),
        "!=" => !values.contains(&needle),
        "empty" => values.is_empty(),
        "notEmpty" => !values.is_empty(),
        _ => return None,
    })
}

fn one(text: &str) -> Vec<String> {
    vec![text.to_string()]
}

fn number_matches(actual: Option<f64>, c: &Criterion, default: Option<f64>) -> Option<bool> {
    let value = c.value.as_num().or(default)?;
    let Some(actual) = actual else {
        return Some(c.operation == "!=");
    };
    let close = |a: f64, b: f64| (a - b).abs() < 1e-6 * b.abs().max(1.0);
    Some(match c.operation.as_str() {
        "==" => close(actual, value),
        "!=" => !close(actual, value),
        ">" => actual > value,
        "<" => actual < value,
        ">=" => actual >= value || close(actual, value),
        "<=" => actual <= value || close(actual, value),
        "in" => {
            let other = c.value2.as_num()?;
            actual >= value.min(other) && actual <= value.max(other)
        }
        _ => return None,
    })
}

fn date_matches(actual: Option<NaiveDateTime>, c: &Criterion, now: NaiveDateTime) -> Option<bool> {
    let relative_start = || -> Option<NaiveDateTime> {
        let n = c.value.as_num()?;
        let units = c.units.as_deref().unwrap_or("days");
        let span = match units {
            "hours" | "hour" => span_ms(n * 3_600_000.0)?,
            "days" | "day" => span_ms(n * 86_400_000.0)?,
            "weeks" | "week" => span_ms(n * 7.0 * 86_400_000.0)?,
            "months" | "month" => return now.checked_sub_months(whole_months(n, 1)?),
            "years" | "year" => return now.checked_sub_months(whole_months(n, 12)?),
            _ => return None,
        };
        now.checked_sub_signed(span)
    };
    let op = c.operation.as_str();
    if matches!(op, "inLast" | "notInLast") {
        let start = relative_start()?;
        let inside = actual.is_some_and(|t| t >= start && t <= now);
        return Some(if op == "inLast" { inside } else { !inside });
    }
    let today = now.date();
    let Some(actual) = actual else {
        return Some(op == "!=");
    };
    let day = actual.date();
    Some(match op {
        "today" => day == today,
        "yesterday" => Some(day) == today.pred_opt(),
        "==" => day == date_value(&c.value)?,
        "!=" => day != date_value(&c.value)?,
        ">" => day > date_value(&c.value)?,
        "<" => day < date_value(&c.value)?,
        ">=" => day >= date_value(&c.value)?,
        "<=" => day <= date_value(&c.value)?,
        "in" => {
            let a = date_value(&c.value)?;
            let b = date_value(&c.value2)?;
            day >= a.min(b) && day <= a.max(b)
        }
        _ => return None,
    })
}

fn criterion_matches(c: &Criterion, image: &EvalImage, now: NaiveDateTime) -> Option<bool> {
    match c.criteria.as_str() {
        "rating" => number_matches(Some(image.rating as f64), c, Some(0.0)),
        "pick" => number_matches(Some(image.pick as f64), c, None),
        "labelColor" => {
            let wanted = label_from_value(&c.value)?;
            let actual = image.label.unwrap_or("none");
            let actual = if actual == "none" || LABEL_COLOURS.contains(&actual) {
                actual
            } else {
                "custom"
            };
            match c.operation.as_str() {
                "==" => Some(actual == wanted),
                "!=" => Some(actual != wanted),
                _ => None,
            }
        }
        "labelText" => text_matches(&image.label.map(one).unwrap_or_default(), c),
        "keywords" => text_matches(&image.keywords, c),
        "captureTime" => date_matches(image.capture_time, c, now),
        "touchTime" => date_matches(image.touch_time, c, now),
        "hasAdjustments" => bool_criterion(c).map(|wanted| image.edited == wanted),
        "camera" => text_matches(&one(&image.camera), c),
        "lens" => text_matches(&one(&image.lens), c),
        "isoSpeedRating" => number_matches(image.iso, c, None),
        "aperture" => number_matches(image.aperture, c, None),
        "focalLength" => number_matches(image.focal, c, None),
        "fileFormat" => {
            let wanted = c.value.as_str()?.to_ascii_lowercase();
            let actual = image.file_format.to_ascii_lowercase();
            let same = actual == wanted
                || (matches!(wanted.as_str(), "jpg" | "jpeg")
                    && matches!(actual.as_str(), "jpg" | "jpeg"));
            match c.operation.as_str() {
                "==" => Some(same),
                "!=" => Some(!same),
                _ => None,
            }
        }
        "folder" => text_matches(&one(&image.folder), c),
        "title" => text_matches(&one(image.title), c),
        "caption" => text_matches(&one(image.caption), c),
        "creator" => text_matches(&one(image.creator), c),
        "copyright" => text_matches(&one(image.copyright), c),
        "filename" | "fileName" => text_matches(&one(&image.file_name), c),
        "city" => text_matches(&one(image.city), c),
        "state" => text_matches(&one(image.state), c),
        "country" => text_matches(&one(image.country), c),
        "location" => text_matches(&one(image.sublocation), c),
        "collection" => text_matches(&image.collections, c),
        "hasGPSData" | "gps" => bool_criterion(c).map(|wanted| image.has_gps == wanted),
        "all" | "allText" | "anyText" | "searchable" => {
            let mut fields = image.keywords.clone();
            fields.extend(
                [
                    image.title,
                    image.caption,
                    image.creator,
                    image.copyright,
                    image.city,
                    image.state,
                    image.country,
                    image.sublocation,
                ]
                .iter()
                .map(|s| s.to_string()),
            );
            fields.extend([
                image.file_name.clone(),
                image.folder.clone(),
                image.camera.clone(),
                image.lens.clone(),
            ]);
            text_matches(&fields, c)
        }
        _ => None,
    }
}

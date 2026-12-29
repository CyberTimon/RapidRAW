use quick_xml::Reader;
use quick_xml::escape::{escape, partial_escape, unescape};
use quick_xml::events::Event;
use std::collections::HashMap;
use std::ops::Range;

pub const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

#[derive(Clone, Copy)]
pub struct Ns {
    pub uris: &'static [&'static str],
    pub prefix: &'static str,
}

#[derive(Clone, Copy)]
pub struct Key {
    pub ns: Ns,
    pub local: &'static str,
}

impl Key {
    fn matches(&self, ns: &str, local: &str) -> bool {
        self.local == local && self.ns.uris.contains(&ns)
    }
}

struct Attr {
    ns: String,
    local: String,
    value: String,
    span: Range<usize>,
    name_start: usize,
    value_span: Range<usize>,
}

struct Element {
    ns: String,
    local: String,
    qname: String,
    start: usize,
    tag_end: usize,
    attrs_end: usize,
    close: Range<usize>,
    empty: bool,
    attrs: Vec<Attr>,
    decls: Vec<(String, String)>,
    parent: Option<usize>,
    children: Vec<usize>,
    text: String,
}

impl Element {
    fn end(&self) -> usize {
        if self.empty {
            self.tag_end
        } else {
            self.close.end
        }
    }

    fn is(&self, ns: &str, local: &str) -> bool {
        self.ns == ns && self.local == local
    }

    fn attr(&self, ns: &str, local: &str) -> Option<&Attr> {
        self.attrs.iter().find(|a| a.ns == ns && a.local == local)
    }
}

pub struct Doc<'a> {
    src: &'a str,
    elements: Vec<Element>,
    descriptions: Vec<usize>,
    newline: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Prop {
    Attr(usize, usize),
    Elem(usize),
}

pub struct Item {
    pub lang: Option<String>,
    pub text: String,
}

pub struct RdfName {
    pub prefix: String,
    pub decl: String,
}

pub struct Layout<'a> {
    pub newline: &'a str,
    pub indent: &'a str,
    pub unit: &'a str,
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

fn qualified(prefix: &str, local: &str) -> String {
    if prefix.is_empty() {
        local.to_string()
    } else {
        format!("{prefix}:{local}")
    }
}

fn li_xml(rdf: &str, kind: &str, text: &str) -> String {
    let li = qualified(rdf, "li");
    if kind == "Alt" {
        format!(
            "<{li} xml:lang=\"x-default\">{}</{li}>",
            partial_escape(text)
        )
    } else {
        format!("<{li}>{}</{li}>", partial_escape(text))
    }
}

pub fn list_xml(
    open: &str,
    close: &str,
    rdf: &RdfName,
    kind: &str,
    items: &[String],
    layout: Option<&Layout>,
) -> String {
    let container = qualified(&rdf.prefix, kind);
    let decl = &rdf.decl;
    match layout {
        Some(Layout {
            newline: nl,
            indent,
            unit,
        }) => {
            let lis: String = items
                .iter()
                .map(|text| {
                    format!(
                        "{nl}{indent}{unit}{unit}{}",
                        li_xml(&rdf.prefix, kind, text)
                    )
                })
                .collect();
            format!(
                "<{open}>{nl}{indent}{unit}<{container}{decl}>{lis}{nl}{indent}{unit}</{container}>{nl}{indent}</{close}>"
            )
        }
        None => {
            let lis: String = items
                .iter()
                .map(|text| li_xml(&rdf.prefix, kind, text))
                .collect();
            format!("<{open}><{container}{decl}>{lis}</{container}></{close}>")
        }
    }
}

fn prefix_of(qname: &str) -> (&str, &str) {
    qname.split_once(':').unwrap_or(("", qname))
}

fn lookup(
    elements: &[Element],
    decls: &[(String, String)],
    parent: Option<usize>,
    prefix: &str,
) -> String {
    if prefix == "xml" {
        return XML.to_string();
    }
    if let Some((_, uri)) = decls.iter().rev().find(|(p, _)| p == prefix) {
        return uri.clone();
    }
    let mut current = parent;
    while let Some(idx) = current {
        if let Some((_, uri)) = elements[idx].decls.iter().rev().find(|(p, _)| p == prefix) {
            return uri.clone();
        }
        current = elements[idx].parent;
    }
    String::new()
}

fn scan_element(
    src: &str,
    start: usize,
    end: usize,
    empty: bool,
    parent: Option<usize>,
    elements: &[Element],
) -> Option<Element> {
    let bytes = src.as_bytes();
    if bytes.get(start) != Some(&b'<') || end == 0 || bytes.get(end - 1) != Some(&b'>') {
        return None;
    }
    let mut i = start + 1;
    while i < end && !is_space(bytes[i]) && bytes[i] != b'/' && bytes[i] != b'>' {
        i += 1;
    }
    let qname = src[start + 1..i].to_string();
    let mut attrs_end = i;
    let mut raw = Vec::new();
    loop {
        let ws = i;
        while i < end && is_space(bytes[i]) {
            i += 1;
        }
        if i >= end || bytes[i] == b'/' || bytes[i] == b'>' {
            break;
        }
        let name_start = i;
        while i < end && bytes[i] != b'=' && !is_space(bytes[i]) {
            i += 1;
        }
        let name = &src[name_start..i];
        while i < end && is_space(bytes[i]) {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            return None;
        }
        i += 1;
        while i < end && is_space(bytes[i]) {
            i += 1;
        }
        let quote = *bytes.get(i)?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        i += 1;
        let value_start = i;
        while i < end && bytes[i] != quote {
            i += 1;
        }
        if i >= end {
            return None;
        }
        raw.push((name, ws..i + 1, name_start, value_start..i));
        i += 1;
        attrs_end = i;
    }

    let mut decls = Vec::new();
    for (name, _, _, value) in &raw {
        let uri = unescape(&src[value.clone()]).ok()?.into_owned();
        if *name == "xmlns" {
            decls.push((String::new(), uri));
        } else if let Some(prefix) = name.strip_prefix("xmlns:") {
            decls.push((prefix.to_string(), uri));
        }
    }

    let mut attrs = Vec::new();
    for (name, span, name_start, value_span) in raw {
        let (prefix, local) = prefix_of(name);
        let ns = if name == "xmlns" || prefix == "xmlns" {
            XMLNS.to_string()
        } else if prefix.is_empty() {
            String::new()
        } else {
            lookup(elements, &decls, parent, prefix)
        };
        attrs.push(Attr {
            ns,
            local: local.to_string(),
            value: unescape(&src[value_span.clone()]).ok()?.into_owned(),
            span,
            name_start,
            value_span,
        });
    }

    let (prefix, local) = prefix_of(&qname);
    Some(Element {
        ns: lookup(elements, &decls, parent, prefix),
        local: local.to_string(),
        qname: qname.clone(),
        start,
        tag_end: end,
        attrs_end,
        close: end..end,
        empty,
        attrs,
        decls,
        parent,
        children: Vec::new(),
        text: String::new(),
    })
}

pub fn parse(src: &str) -> Option<Doc<'_>> {
    let skip = if src.starts_with('\u{feff}') { 3 } else { 0 };
    let mut reader = Reader::from_str(&src[skip..]);
    let mut elements: Vec<Element> = Vec::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    loop {
        let start = skip + usize::try_from(reader.buffer_position()).ok()?;
        let event = reader.read_event().ok()?;
        let end = skip + usize::try_from(reader.buffer_position()).ok()?;
        match event {
            Event::Start(_) | Event::Empty(_) => {
                let empty = matches!(event, Event::Empty(_));
                let parent = stack.last().map(|(idx, _)| *idx);
                let element = scan_element(src, start, end, empty, parent, &elements)?;
                let idx = elements.len();
                if let Some(parent) = parent {
                    elements[parent].children.push(idx);
                }
                elements.push(element);
                if !empty {
                    stack.push((idx, String::new()));
                }
            }
            Event::End(_) => {
                let (idx, raw) = stack.pop()?;
                let element = &mut elements[idx];
                element.close = start..end;
                element.text = unescape(&raw).ok()?.into_owned();
            }
            Event::Text(text) => {
                if let Some((_, raw)) = stack.last_mut() {
                    raw.push_str(&text);
                }
            }
            Event::GeneralRef(reference) => {
                if let Some((_, raw)) = stack.last_mut() {
                    raw.push('&');
                    raw.push_str(&reference);
                    raw.push(';');
                }
            }
            Event::CData(data) => {
                if let Some((_, raw)) = stack.last_mut() {
                    raw.push_str(&escape(&*data));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return None;
    }
    let descriptions = (0..elements.len())
        .filter(|&idx| {
            elements[idx].is(RDF, "Description")
                && elements[idx]
                    .parent
                    .is_some_and(|parent| elements[parent].is(RDF, "RDF"))
        })
        .collect();
    Some(Doc {
        src,
        elements,
        descriptions,
        newline: if src.contains("\r\n") { "\r\n" } else { "\n" },
    })
}

impl Doc<'_> {
    pub fn props(&self, key: Key) -> Vec<Prop> {
        let mut found = Vec::new();
        for &desc in &self.descriptions {
            let element = &self.elements[desc];
            for (idx, attr) in element.attrs.iter().enumerate() {
                if key.matches(&attr.ns, &attr.local) {
                    found.push(Prop::Attr(desc, idx));
                }
            }
            for &child in &element.children {
                if key.matches(&self.elements[child].ns, &self.elements[child].local) {
                    found.push(Prop::Elem(child));
                }
            }
        }
        found
    }

    pub fn has(&self, key: Key) -> bool {
        !self.props(key).is_empty()
    }

    pub fn simple(&self, key: Key) -> Option<String> {
        self.props(key).first().and_then(|prop| match *prop {
            Prop::Attr(desc, idx) => Some(self.elements[desc].attrs[idx].value.clone()),
            Prop::Elem(idx) => {
                let element = &self.elements[idx];
                match (element.attr(RDF, "resource"), self.value_child(idx)) {
                    (Some(resource), _) => Some(resource.value.clone()),
                    (None, Some(value)) => Some(self.elements[value].text.clone()),
                    (None, None) => element.children.is_empty().then(|| element.text.clone()),
                }
            }
        })
    }

    fn value_child(&self, idx: usize) -> Option<usize> {
        self.elements[idx].children.iter().copied().find(|&child| {
            self.elements[child].is(RDF, "value") && self.elements[child].children.is_empty()
        })
    }

    fn open_tag(&self, idx: usize, text: bool) -> String {
        let element = &self.elements[idx];
        element
            .attrs
            .iter()
            .filter(|attr| {
                attr.ns == XMLNS
                    || attr.ns == XML
                    || (attr.ns == RDF
                        && (attr.local == "ID" || (text && attr.local == "datatype")))
            })
            .fold(element.qname.clone(), |mut tag, attr| {
                tag.push_str(&self.src[attr.span.clone()]);
                tag
            })
    }

    fn container(&self, idx: usize) -> Option<usize> {
        self.elements[idx].children.iter().copied().find(|&child| {
            let element = &self.elements[child];
            element.ns == RDF && matches!(element.local.as_str(), "Bag" | "Seq" | "Alt")
        })
    }

    fn list_items(&self, container: usize) -> Vec<usize> {
        self.elements[container]
            .children
            .iter()
            .copied()
            .filter(|&child| self.elements[child].is(RDF, "li"))
            .collect()
    }

    pub fn items(&self, key: Key) -> Option<Vec<Item>> {
        let prop = *self.props(key).first()?;
        match prop {
            Prop::Attr(desc, idx) => Some(vec![Item {
                lang: None,
                text: self.elements[desc].attrs[idx].value.clone(),
            }]),
            Prop::Elem(idx) => match self.container(idx) {
                Some(container) => Some(
                    self.list_items(container)
                        .into_iter()
                        .map(|li| {
                            let element = &self.elements[li];
                            Item {
                                lang: element.attr(XML, "lang").map(|a| a.value.clone()),
                                text: element
                                    .attr(RDF, "resource")
                                    .map_or_else(|| element.text.clone(), |a| a.value.clone()),
                            }
                        })
                        .collect(),
                ),
                None => {
                    let element = &self.elements[idx];
                    if !element.children.is_empty() {
                        return None;
                    }
                    Some(if element.text.trim().is_empty() {
                        Vec::new()
                    } else {
                        vec![Item {
                            lang: None,
                            text: element.text.clone(),
                        }]
                    })
                }
            },
        }
    }

    pub fn list(&self, key: Key) -> Option<Vec<String>> {
        self.items(key)
            .map(|items| items.into_iter().map(|item| item.text).collect())
    }

    pub fn alt(&self, key: Key) -> Option<String> {
        let items = self.items(key)?;
        Some(
            items
                .iter()
                .find(|item| item.lang.as_deref() == Some("x-default"))
                .or(items.first())
                .map(|item| item.text.clone())
                .unwrap_or_default(),
        )
    }

    fn indent_of(&self, pos: usize) -> Option<&str> {
        let line_start = self.src[..pos].rfind('\n').map_or(0, |i| i + 1);
        let ws = &self.src[line_start..pos];
        ws.bytes().all(|b| b == b' ' || b == b'\t').then_some(ws)
    }

    fn line_start(&self, pos: usize) -> usize {
        let bytes = self.src.as_bytes();
        let mut start = pos;
        while start > 0 && matches!(bytes[start - 1], b' ' | b'\t') {
            start -= 1;
        }
        if start > 0 && bytes[start - 1] == b'\n' {
            start -= 1;
            if start > 0 && bytes[start - 1] == b'\r' {
                start -= 1;
            }
        }
        start
    }

    fn scope(&self, idx: usize) -> HashMap<String, String> {
        let mut scope = HashMap::new();
        let mut current = Some(idx);
        while let Some(i) = current {
            for (prefix, uri) in self.elements[i].decls.iter().rev() {
                scope.entry(prefix.clone()).or_insert_with(|| uri.clone());
            }
            current = self.elements[i].parent;
        }
        scope
    }

    fn rdf_name(&self, idx: usize) -> RdfName {
        let scope = self.scope(idx);
        let declared = scope
            .iter()
            .filter(|(prefix, uri)| *uri == RDF && !prefix.is_empty())
            .min_by_key(|(prefix, _)| (prefix.as_str() != "rdf", prefix.len()))
            .map(|(prefix, _)| prefix.clone())
            .or_else(|| (scope.get("").map(String::as_str) == Some(RDF)).then(String::new));
        if let Some(prefix) = declared {
            return RdfName {
                prefix,
                decl: String::new(),
            };
        }
        let mut prefix = "rdf".to_string();
        let mut n = 1;
        while scope.contains_key(&prefix) {
            prefix = format!("rdf{n}");
            n += 1;
        }
        RdfName {
            decl: format!(" xmlns:{prefix}=\"{RDF}\""),
            prefix,
        }
    }
}

pub struct Patch<'d, 'a> {
    doc: &'d Doc<'a>,
    edits: Vec<(Range<usize>, String)>,
    target: Option<usize>,
    declared: Vec<(String, String)>,
    new_decls: String,
    new_attrs: String,
    new_children: String,
}

impl<'d, 'a> Patch<'d, 'a> {
    pub fn new(doc: &'d Doc<'a>) -> Self {
        Patch {
            doc,
            edits: Vec::new(),
            target: doc.descriptions.first().copied(),
            declared: Vec::new(),
            new_decls: String::new(),
            new_attrs: String::new(),
            new_children: String::new(),
        }
    }

    fn unit(&self) -> String {
        let doc = self.doc;
        self.target
            .and_then(|target| {
                doc.elements[target].children.iter().find_map(|&child| {
                    let outer = doc.indent_of(doc.elements[child].start)?;
                    let inner = doc.indent_of(doc.elements[doc.container(child)?].start)?;
                    inner
                        .strip_prefix(outer)
                        .filter(|unit| !unit.is_empty())
                        .map(str::to_string)
                })
            })
            .unwrap_or_else(|| " ".to_string())
    }

    fn set(&mut self, prop: Prop, value: &str) {
        let doc = self.doc;
        match prop {
            Prop::Attr(desc, idx) => {
                let attr = &doc.elements[desc].attrs[idx];
                self.edits
                    .push((attr.value_span.clone(), escape(value).into_owned()));
            }
            Prop::Elem(idx) => {
                let element = &doc.elements[idx];
                if let Some(resource) = element.attr(RDF, "resource") {
                    self.edits
                        .push((resource.value_span.clone(), escape(value).into_owned()));
                } else if let Some(inner) = doc.value_child(idx) {
                    self.set(Prop::Elem(inner), value);
                } else if element.empty || !element.children.is_empty() {
                    self.edits.push((
                        element.start..element.end(),
                        format!(
                            "<{}>{}</{}>",
                            doc.open_tag(idx, true),
                            partial_escape(value),
                            element.qname
                        ),
                    ));
                } else {
                    self.edits.push((
                        element.tag_end..element.close.start,
                        partial_escape(value).into_owned(),
                    ));
                }
            }
        }
    }

    fn remove(&mut self, prop: Prop) {
        let doc = self.doc;
        match prop {
            Prop::Attr(desc, idx) => {
                self.edits
                    .push((doc.elements[desc].attrs[idx].span.clone(), String::new()));
            }
            Prop::Elem(idx) => {
                let element = &doc.elements[idx];
                self.edits
                    .push((doc.line_start(element.start)..element.end(), String::new()));
            }
        }
    }

    fn set_list(&mut self, idx: usize, kind: &str, items: &[String]) {
        let doc = self.doc;
        let element = &doc.elements[idx];
        match doc.container(idx).filter(|&c| !doc.elements[c].empty) {
            Some(container) => {
                let lis = doc.list_items(container);
                let container = &doc.elements[container];
                let rdf = prefix_of(&container.qname).0;
                let outer = doc.indent_of(container.start);
                let inner = lis
                    .first()
                    .and_then(|&li| doc.indent_of(doc.elements[li].start))
                    .map(str::to_string)
                    .or_else(|| outer.map(|outer| format!("{outer}{}", self.unit())));
                let body = match (inner, outer) {
                    (Some(inner), Some(outer)) => {
                        let nl = doc.newline;
                        let lis: String = items
                            .iter()
                            .map(|text| {
                                format!("{nl}{inner}{}", li_xml(rdf, &container.local, text))
                            })
                            .collect();
                        format!("{lis}{nl}{outer}")
                    }
                    _ => items
                        .iter()
                        .map(|text| li_xml(rdf, &container.local, text))
                        .collect(),
                };
                self.edits
                    .push((container.tag_end..container.close.start, body));
            }
            None => {
                let unit = self.unit();
                let layout = doc.indent_of(element.start).map(|indent| Layout {
                    newline: doc.newline,
                    indent,
                    unit: &unit,
                });
                let text = list_xml(
                    &doc.open_tag(idx, false),
                    &element.qname,
                    &doc.rdf_name(idx),
                    kind,
                    items,
                    layout.as_ref(),
                );
                self.edits.push((element.start..element.end(), text));
            }
        }
    }

    fn set_alt(&mut self, idx: usize, value: &str) {
        let doc = self.doc;
        let container = doc
            .container(idx)
            .filter(|&c| doc.elements[c].local == "Alt" && !doc.elements[c].empty);
        let lis = container.map(|c| doc.list_items(c)).unwrap_or_default();
        let default_li = lis.iter().copied().find(|&li| {
            doc.elements[li]
                .attr(XML, "lang")
                .is_some_and(|lang| lang.value.eq_ignore_ascii_case("x-default"))
        });
        match (container, default_li, lis.first()) {
            (_, Some(li), _) => self.set(Prop::Elem(li), value),
            (Some(container), None, Some(&first)) => {
                let rdf = prefix_of(&doc.elements[container].qname).0;
                let li = li_xml(rdf, "Alt", value);
                let start = doc.elements[first].start;
                let text = match doc.indent_of(start) {
                    Some(indent) => format!("{li}{}{indent}", doc.newline),
                    None => li,
                };
                self.edits.push((start..start, text));
            }
            _ => self.set_list(idx, "Alt", &[value.to_string()]),
        }
    }

    fn prefix_for(&mut self, ns: Ns) -> Option<String> {
        let target = self.target?;
        let mut scope = self.doc.scope(target);
        for (prefix, uri) in &self.declared {
            scope.insert(prefix.clone(), uri.clone());
        }
        if let Some((prefix, _)) = scope
            .iter()
            .filter(|(prefix, uri)| !prefix.is_empty() && ns.uris.contains(&uri.as_str()))
            .min_by_key(|(prefix, _)| (prefix.as_str() != ns.prefix, prefix.len()))
        {
            return Some(prefix.clone());
        }
        let mut prefix = ns.prefix.to_string();
        let mut n = 1;
        while scope.contains_key(&prefix) {
            prefix = format!("{}{}", ns.prefix, n);
            n += 1;
        }
        let separator = self.attr_separator();
        self.new_decls.push_str(&format!(
            "{separator}xmlns:{prefix}=\"{}\"",
            escape(ns.uris[0])
        ));
        self.declared.push((prefix.clone(), ns.uris[0].to_string()));
        Some(prefix)
    }

    fn attr_separator(&self) -> String {
        let doc = self.doc;
        let Some(target) = self.target else {
            return " ".to_string();
        };
        let element = &doc.elements[target];
        match element.attrs.as_slice() {
            [.., _, last] => doc.src[last.span.start..last.name_start].to_string(),
            _ => match doc.indent_of(element.start) {
                Some(indent) => format!("{}{indent}  ", doc.newline),
                None => " ".to_string(),
            },
        }
    }

    fn attribute_style(&self) -> bool {
        let doc = self.doc;
        let Some(target) = self.target else {
            return true;
        };
        let element = &doc.elements[target];
        let attrs = element
            .attrs
            .iter()
            .filter(|a| !a.ns.is_empty() && a.ns != RDF && a.ns != XML && a.ns != XMLNS)
            .count();
        let elements = element
            .children
            .iter()
            .filter(|&&c| doc.elements[c].children.is_empty() && doc.elements[c].ns != RDF)
            .count();
        attrs >= elements
    }

    fn child_indent(&self) -> String {
        let doc = self.doc;
        let Some(target) = self.target else {
            return String::new();
        };
        let element = &doc.elements[target];
        element
            .children
            .last()
            .and_then(|&c| doc.indent_of(doc.elements[c].start))
            .map(str::to_string)
            .or_else(|| {
                doc.indent_of(element.start)
                    .map(|i| format!("{i}{}", self.unit()))
            })
            .unwrap_or_default()
    }

    pub fn put(&mut self, key: Key, value: &str) {
        let props = self.doc.props(key);
        if !props.is_empty() {
            for prop in props {
                self.set(prop, value);
            }
            return;
        }
        let Some(prefix) = self.prefix_for(key.ns) else {
            return;
        };
        if self.attribute_style() {
            let separator = self.attr_separator();
            self.new_attrs.push_str(&format!(
                "{separator}{prefix}:{}=\"{}\"",
                key.local,
                escape(value)
            ));
        } else {
            let nl = self.doc.newline;
            let indent = self.child_indent();
            self.new_children.push_str(&format!(
                "{nl}{indent}<{prefix}:{local}>{}</{prefix}:{local}>",
                partial_escape(value),
                local = key.local
            ));
        }
    }

    pub fn clear(&mut self, key: Key) {
        for prop in self.doc.props(key) {
            self.remove(prop);
        }
    }

    pub fn put_list(&mut self, key: Key, kind: &str, items: &[String]) {
        let mut placed = false;
        for prop in self.doc.props(key) {
            match prop {
                Prop::Attr(..) if kind == "Alt" || items.len() == 1 => {
                    self.set(prop, items.first().map_or("", String::as_str));
                    placed = true;
                }
                Prop::Attr(..) => self.remove(prop),
                Prop::Elem(idx) if kind == "Alt" => {
                    self.set_alt(idx, items.first().map_or("", String::as_str));
                    placed = true;
                }
                Prop::Elem(idx) => {
                    self.set_list(idx, kind, items);
                    placed = true;
                }
            }
        }
        if placed {
            return;
        }
        let Some(target) = self.target else {
            return;
        };
        let Some(prefix) = self.prefix_for(key.ns) else {
            return;
        };
        let nl = self.doc.newline;
        let indent = self.child_indent();
        let unit = self.unit();
        let qname = format!("{prefix}:{}", key.local);
        let text = list_xml(
            &qname,
            &qname,
            &self.doc.rdf_name(target),
            kind,
            items,
            Some(&Layout {
                newline: nl,
                indent: &indent,
                unit: &unit,
            }),
        );
        self.new_children.push_str(&format!("{nl}{indent}{text}"));
    }

    pub fn finish(mut self) -> Option<String> {
        let doc = self.doc;
        if let Some(target) = self.target {
            let element = &doc.elements[target];
            let attrs = format!("{}{}", self.new_decls, self.new_attrs);
            if !attrs.is_empty() {
                self.edits
                    .push((element.attrs_end..element.attrs_end, attrs));
            }
            if !self.new_children.is_empty() {
                if element.empty {
                    let nl = doc.newline;
                    let indent = doc.indent_of(element.start).unwrap_or("");
                    self.edits.push((
                        element.attrs_end..element.tag_end,
                        format!(">{}{nl}{indent}</{}>", self.new_children, element.qname),
                    ));
                } else {
                    let inner = &doc.src[element.tag_end..element.close.start];
                    let pos = element.tag_end + inner.trim_end().len();
                    self.edits
                        .push((pos..pos, std::mem::take(&mut self.new_children)));
                }
            }
        }
        if self.edits.is_empty() {
            return None;
        }
        self.edits
            .sort_by_key(|(range, _)| (range.start, range.end));
        let mut out = String::with_capacity(doc.src.len() + 256);
        let mut pos = 0;
        for (range, text) in &self.edits {
            if range.start < pos {
                log::warn!("Skipped an XMP patch with overlapping edits");
                return None;
            }
            out.push_str(&doc.src[pos..range.start]);
            out.push_str(text);
            pos = range.end;
        }
        out.push_str(&doc.src[pos..]);
        (out != doc.src).then_some(out)
    }
}

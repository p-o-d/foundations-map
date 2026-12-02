//! RFC 5261 / X4 XML `<diff>` patch engine.
//!
//! X4 extensions patch base game and DLC XML files using RFC 5261 `<diff>`
//! documents containing `<add>`, `<replace>`, and `<remove>` operations with
//! XPath `sel` selectors. This module provides a lightweight in-memory XML DOM
//! parser/serializer and XPath evaluator tailored to real-world X4 mods.

use quick_xml::Reader;
use quick_xml::events::Event;

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// Returns `true` if the first root element in `xml` is `<diff>`.
pub fn is_diff_document(xml: &[u8]) -> bool {
    let input = strip_utf8_bom(xml);
    let mut reader = Reader::from_reader(input);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                return e.name().as_ref() == "diff";
            }
            Ok(Event::Eof) | Err(_) => return false,
            _ => {}
        }
        buf.clear();
    }
}

/// Apply a single RFC 5261 `<diff>` patch to `base_xml`, returning the patched
/// UTF-8 XML bytes.
///
/// Returns `Err` only if `base_xml` or `diff_xml` cannot be parsed as valid XML
/// or if `diff_xml`'s root element is not `<diff>`. Individual missing `sel`
/// targets or invalid single operations log a warning (unless `silent="1"`)
/// and are skipped so remaining operations in the diff still apply cleanly.
pub fn apply_xml_diff(base_xml: &[u8], diff_xml: &[u8]) -> Result<Vec<u8>, String> {
    let mut doc = parse_xml_doc(base_xml).map_err(|e| format!("base XML parse error: {e}"))?;
    let ops = parse_diff_ops(diff_xml)?;
    apply_ops(&mut doc, &ops);
    Ok(serialize_xml_doc(&doc))
}

/// Apply a sequence of `<diff>` patches to `base_xml` in order.
///
/// Parses `base_xml` once, parses each diff independently before mutating the
/// DOM, logs warnings and skips failing or non-diff patches without crashing,
/// and serializes the final patched XML once.
pub fn apply_xml_diffs(base_xml: &[u8], diffs: &[&[u8]]) -> Vec<u8> {
    if diffs.is_empty() {
        return base_xml.to_vec();
    }
    let mut doc = match parse_xml_doc(base_xml) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("[map] xml_diff: failed to parse base XML ({e}); returning unpatched XML");
            return base_xml.to_vec();
        }
    };
    let mut applied_any = false;
    for (idx, diff_xml) in diffs.iter().enumerate() {
        if !is_diff_document(diff_xml) {
            eprintln!("[map] xml_diff: skipping patch #{idx} (root element is not <diff>)");
            continue;
        }
        match parse_diff_ops(diff_xml) {
            Ok(ops) => {
                apply_ops(&mut doc, &ops);
                applied_any = true;
            }
            Err(e) => {
                eprintln!("[map] xml_diff: skipping failing patch #{idx}: {e}");
            }
        }
    }
    if !applied_any {
        return base_xml.to_vec();
    }
    serialize_xml_doc(&doc)
}

fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes)
}

// ============================================================================
// Lightweight in-memory XML DOM
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
enum XmlNode {
    Element(XmlElement),
    Text(String),
    CData(String),
    /// Unresolved custom XML entity reference (`&name;`).
    EntityRef(String),
    Comment(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct XmlElement {
    name: String,
    /// Preserves original attribute insertion order. Values are XML-unescaped.
    attrs: Vec<(String, String)>,
    children: Vec<XmlNode>,
}

impl XmlElement {
    fn get_attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn get_attr_ci(&self, key: &str) -> Option<&str> {
        self.get_attr(key).or_else(|| {
            self.attrs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.as_str())
        })
    }

    fn set_attr(&mut self, key: &str, value: String) {
        if let Some((_, v)) = self.attrs.iter_mut().find(|(k, _)| k == key) {
            *v = value;
        } else {
            self.attrs.push((key.to_string(), value));
        }
    }

    fn remove_attr(&mut self, key: &str, case_insensitive: bool) -> bool {
        let before = self.attrs.len();
        if let Some(pos) = self.attrs.iter().position(|(k, _)| k == key) {
            self.attrs.remove(pos);
        } else if case_insensitive
            && let Some(pos) = self
                .attrs
                .iter()
                .position(|(k, _)| k.eq_ignore_ascii_case(key))
        {
            self.attrs.remove(pos);
        }
        self.attrs.len() != before
    }

    fn text_content(&self) -> String {
        let mut out = String::new();
        for child in &self.children {
            match child {
                XmlNode::Text(t) | XmlNode::CData(t) => out.push_str(t),
                XmlNode::EntityRef(name) => {
                    out.push('&');
                    out.push_str(name);
                    out.push(';');
                }
                XmlNode::Element(el) => out.push_str(&el.text_content()),
                XmlNode::Comment(_) => {}
            }
        }
        out
    }

    fn direct_text_content(&self) -> String {
        let mut out = String::new();
        for child in &self.children {
            match child {
                XmlNode::Text(t) | XmlNode::CData(t) => out.push_str(t),
                XmlNode::EntityRef(name) => {
                    out.push('&');
                    out.push_str(name);
                    out.push(';');
                }
                _ => {}
            }
        }
        out
    }

    fn push_text(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        if let Some(XmlNode::Text(last)) = self.children.last_mut() {
            last.push_str(s);
        } else {
            self.children.push(XmlNode::Text(s.to_string()));
        }
    }
}

#[derive(Debug, Clone)]
struct XmlDoc {
    root: XmlElement,
}

/// Path to an element inside `XmlDoc`: `[]` is `doc.root`; `[i, j]` is
/// `doc.root.children[i]` (an Element) -> `.children[j]` (an Element).
type NodePath = Vec<usize>;

impl XmlDoc {
    fn get_element(&self, path: &[usize]) -> Option<&XmlElement> {
        let mut cur = &self.root;
        for &idx in path {
            match cur.children.get(idx) {
                Some(XmlNode::Element(el)) => cur = el,
                _ => return None,
            }
        }
        Some(cur)
    }

    fn get_element_mut(&mut self, path: &[usize]) -> Option<&mut XmlElement> {
        let mut cur = &mut self.root;
        for &idx in path {
            match cur.children.get_mut(idx) {
                Some(XmlNode::Element(el)) => cur = el,
                _ => return None,
            }
        }
        Some(cur)
    }
}

fn parse_attrs(e: &quick_xml::events::BytesStart<'_>) -> Result<Vec<(String, String)>, String> {
    let mut attrs = Vec::new();
    for attr in e.attributes() {
        let attr = attr.map_err(|err| format!("invalid attribute: {err}"))?;
        let key = attr.key.as_ref().to_string();
        let val = quick_xml::escape::unescape(attr.value.as_ref())
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| attr.value.into_owned());
        attrs.push((key, val));
    }
    Ok(attrs)
}

fn resolve_general_ref(name: &str) -> Option<String> {
    match name {
        "amp" => return Some("&".to_string()),
        "lt" => return Some("<".to_string()),
        "gt" => return Some(">".to_string()),
        "quot" => return Some("\"".to_string()),
        "apos" => return Some("'".to_string()),
        _ => {}
    }
    if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
        let code = u32::from_str_radix(hex, 16).ok()?;
        let ch = char::from_u32(code)?;
        return Some(ch.to_string());
    }
    if let Some(dec) = name.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        let ch = char::from_u32(code)?;
        return Some(ch.to_string());
    }
    None
}

fn parse_xml_doc(xml: &[u8]) -> Result<XmlDoc, String> {
    let input = strip_utf8_bom(xml);
    let mut reader = Reader::from_reader(input);
    // Preserve whitespace inside text nodes so entities (`A &amp; B`) and
    // text content round-trip accurately.
    reader.config_mut().trim_text(false);

    let mut stack: Vec<XmlElement> = Vec::new();
    let mut root: Option<XmlElement> = None;
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let el = XmlElement {
                    name: e.name().as_ref().to_string(),
                    attrs: parse_attrs(e)?,
                    children: Vec::new(),
                };
                stack.push(el);
            }
            Ok(Event::Empty(ref e)) => {
                let el = XmlElement {
                    name: e.name().as_ref().to_string(),
                    attrs: parse_attrs(e)?,
                    children: Vec::new(),
                };
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(XmlNode::Element(el));
                } else if root.is_none() {
                    root = Some(el);
                }
            }
            Ok(Event::End(ref e)) => {
                let qname = e.name();
                let end_name = qname.as_ref();
                let popped = stack
                    .pop()
                    .ok_or_else(|| format!("unexpected closing tag </{end_name}>"))?;
                if popped.name != end_name {
                    return Err(format!(
                        "mismatched closing tag </{end_name}> for <{}>",
                        popped.name
                    ));
                }
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(XmlNode::Element(popped));
                } else if root.is_none() {
                    root = Some(popped);
                }
            }
            Ok(Event::Text(ref e)) => {
                if let Some(parent) = stack.last_mut() {
                    let text = e.xml10_content();
                    parent.push_text(text.as_ref());
                }
            }
            Ok(Event::GeneralRef(ref e)) => {
                if let Some(parent) = stack.last_mut() {
                    let ref_name = e.xml10_content();
                    if let Some(resolved) = resolve_general_ref(ref_name.as_ref()) {
                        parent.push_text(&resolved);
                    } else {
                        parent
                            .children
                            .push(XmlNode::EntityRef(ref_name.into_owned()));
                    }
                }
            }
            Ok(Event::CData(ref e)) => {
                if let Some(parent) = stack.last_mut() {
                    let content = e.as_ref().to_string();
                    parent.children.push(XmlNode::CData(content));
                }
            }
            Ok(Event::Comment(ref e)) => {
                if let Some(parent) = stack.last_mut() {
                    let content = e.as_ref().to_string();
                    parent.children.push(XmlNode::Comment(content));
                }
            }
            Ok(Event::Decl(_)) | Ok(Event::PI(_)) | Ok(Event::DocType(_)) => {}
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(format!(
                    "XML error at byte {}: {e}",
                    reader.error_position()
                ));
            }
        }
        buf.clear();
    }

    if !stack.is_empty() {
        return Err(format!(
            "unclosed XML element <{}>",
            stack.last().unwrap().name
        ));
    }
    let root = root.ok_or_else(|| "empty XML document (no root element)".to_string())?;
    Ok(XmlDoc { root })
}

fn serialize_xml_doc(doc: &XmlDoc) -> Vec<u8> {
    let mut out = String::with_capacity(1024);
    out.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    write_element(&doc.root, &mut out);
    out.into_bytes()
}

fn write_element(el: &XmlElement, out: &mut String) {
    out.push('<');
    out.push_str(&el.name);
    for (k, v) in &el.attrs {
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        write_escaped_attr(v, out);
        out.push('"');
    }
    if el.children.is_empty() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    for child in &el.children {
        match child {
            XmlNode::Element(c) => write_element(c, out),
            XmlNode::Text(t) => write_escaped_text(t, out),
            XmlNode::CData(c) => {
                out.push_str("<![CDATA[");
                // Guard against accidental `]]>` inside CDATA payload.
                let safe = c.replace("]]>", "]]]]><![CDATA[>");
                out.push_str(&safe);
                out.push_str("]]>");
            }
            XmlNode::EntityRef(name) => {
                out.push('&');
                out.push_str(name);
                out.push(';');
            }
            XmlNode::Comment(c) => {
                out.push_str("<!--");
                out.push_str(c);
                out.push_str("-->");
            }
        }
    }
    out.push_str("</");
    out.push_str(&el.name);
    out.push('>');
}

fn write_escaped_attr(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

fn write_escaped_text(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

// ============================================================================
// RFC 5261 Diff Operation Parsing & Execution
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddPos {
    Append,
    Prepend,
    Before,
    After,
}

#[derive(Debug, Clone)]
enum DiffOpKind {
    Add {
        pos: AddPos,
        attr_type: Option<String>,
        payload: Vec<XmlNode>,
        text_payload: String,
    },
    Replace {
        payload: Vec<XmlNode>,
        text_payload: String,
    },
    Remove,
}

#[derive(Debug, Clone)]
struct DiffOp {
    sel: String,
    silent: bool,
    kind: DiffOpKind,
}

fn is_silent_attr(el: &XmlElement) -> bool {
    el.get_attr("silent")
        .map(|v| {
            let t = v.trim();
            t == "1" || t.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
}

/// Strip leading/trailing whitespace-only `Text` nodes when `nodes` contains
/// at least one element (typical pretty-printed `<add>` / `<replace>` wrapper).
fn clean_element_payload(nodes: &[XmlNode]) -> Vec<XmlNode> {
    let has_elem = nodes.iter().any(|n| matches!(n, XmlNode::Element(_)));
    if !has_elem {
        return nodes.to_vec();
    }
    let mut start = 0;
    let mut end = nodes.len();
    while start < end {
        if matches!(&nodes[start], XmlNode::Text(t) if t.trim().is_empty()) {
            start += 1;
        } else {
            break;
        }
    }
    while end > start {
        if matches!(&nodes[end - 1], XmlNode::Text(t) if t.trim().is_empty()) {
            end -= 1;
        } else {
            break;
        }
    }
    nodes[start..end].to_vec()
}

fn parse_diff_ops(diff_xml: &[u8]) -> Result<Vec<DiffOp>, String> {
    let diff_doc = parse_xml_doc(diff_xml).map_err(|e| format!("diff XML parse error: {e}"))?;
    if diff_doc.root.name != "diff" {
        return Err(format!(
            "expected root <diff>, found <{}>",
            diff_doc.root.name
        ));
    }

    let mut ops = Vec::new();
    for node in &diff_doc.root.children {
        let XmlNode::Element(el) = node else {
            continue;
        };
        let silent = is_silent_attr(el);
        let Some(sel) = el.get_attr("sel").map(|s| s.trim().to_string()) else {
            if !silent {
                eprintln!(
                    "[map] xml_diff: <{}> missing required `sel` attribute; skipping",
                    el.name
                );
            }
            continue;
        };
        match el.name.as_str() {
            "add" => {
                let pos = match el.get_attr("pos").map(|s| s.trim()) {
                    None | Some("") | Some("append") => AddPos::Append,
                    Some("prepend") => AddPos::Prepend,
                    Some("before") => AddPos::Before,
                    Some("after") => AddPos::After,
                    Some(other) => {
                        if other.eq_ignore_ascii_case("prepend") {
                            AddPos::Prepend
                        } else if other.eq_ignore_ascii_case("before") {
                            AddPos::Before
                        } else if other.eq_ignore_ascii_case("after") {
                            AddPos::After
                        } else if other.eq_ignore_ascii_case("append") {
                            AddPos::Append
                        } else {
                            if !silent {
                                eprintln!(
                                    "[map] xml_diff: unknown <add pos=\"{other}\"> for sel=\"{sel}\"; defaulting to append"
                                );
                            }
                            AddPos::Append
                        }
                    }
                };
                let attr_type = el
                    .get_attr("type")
                    .and_then(|t| t.trim().strip_prefix('@'))
                    .map(|s| s.to_string());
                let text_payload = el.direct_text_content();
                let payload = clean_element_payload(&el.children);
                ops.push(DiffOp {
                    sel,
                    silent,
                    kind: DiffOpKind::Add {
                        pos,
                        attr_type,
                        payload,
                        text_payload,
                    },
                });
            }
            "replace" => {
                let text_payload = el.direct_text_content();
                let payload = clean_element_payload(&el.children);
                ops.push(DiffOp {
                    sel,
                    silent,
                    kind: DiffOpKind::Replace {
                        payload,
                        text_payload,
                    },
                });
            }
            "remove" => {
                ops.push(DiffOp {
                    sel,
                    silent,
                    kind: DiffOpKind::Remove,
                });
            }
            other => {
                if !silent {
                    eprintln!("[map] xml_diff: unsupported diff op <{other}>; skipping");
                }
            }
        }
    }
    Ok(ops)
}

fn apply_ops(doc: &mut XmlDoc, ops: &[DiffOp]) {
    for op in ops {
        let xpath = match parse_xpath(&op.sel) {
            Ok(xp) => xp,
            Err(e) => {
                if !op.silent {
                    eprintln!(
                        "[map] xml_diff: failed to parse XPath sel=\"{}\": {e}; skipping",
                        op.sel
                    );
                }
                continue;
            }
        };

        // For `<add sel=".../@attr">`, the attribute may not exist yet on the
        // target element, whereas `<replace>` / `<remove>` require the attribute
        // to be present.
        let require_attr_present = !matches!(op.kind, DiffOpKind::Add { .. });

        // Evaluate exact match first; fall back to case-insensitive attribute
        // matching (common in X4 macro/id selectors) only if exact yields 0 hits.
        let (mut matches, used_ci) = match evaluate_xpath(doc, &xpath, false, require_attr_present)
        {
            m if !m.is_empty() => (m, false),
            _ => (
                evaluate_xpath(doc, &xpath, true, require_attr_present),
                true,
            ),
        };

        if matches.is_empty() {
            if !op.silent {
                eprintln!(
                    "[map] xml_diff: selector matched 0 nodes: sel=\"{}\"",
                    op.sel
                );
            }
            continue;
        }

        // Sort deduplicated paths in reverse document order so mutations
        // (removals, replacements, before/after insertions) never invalidate
        // indices of remaining target paths.
        matches.sort();
        matches.dedup();
        matches.reverse();

        match &op.kind {
            DiffOpKind::Add {
                pos,
                attr_type,
                payload,
                text_payload,
            } => {
                if let Some(attr_name) = attr_type {
                    for path in &matches {
                        if let Some(el) = doc.get_element_mut(path) {
                            el.set_attr(attr_name, text_payload.clone());
                        }
                    }
                    continue;
                }
                match &xpath.target {
                    TargetKind::Attribute(attr_name) => {
                        for path in &matches {
                            if let Some(el) = doc.get_element_mut(path) {
                                el.set_attr(attr_name, text_payload.clone());
                            }
                        }
                    }
                    TargetKind::Text => {
                        for path in &matches {
                            if let Some(el) = doc.get_element_mut(path) {
                                match pos {
                                    AddPos::Prepend | AddPos::Before => {
                                        el.children.insert(0, XmlNode::Text(text_payload.clone()));
                                    }
                                    AddPos::Append | AddPos::After => {
                                        el.push_text(text_payload);
                                    }
                                }
                            }
                        }
                    }
                    TargetKind::Element => {
                        for path in &matches {
                            match pos {
                                AddPos::Append => {
                                    if let Some(el) = doc.get_element_mut(path) {
                                        el.children.extend(payload.iter().cloned());
                                    }
                                }
                                AddPos::Prepend => {
                                    if let Some(el) = doc.get_element_mut(path) {
                                        el.children.splice(0..0, payload.iter().cloned());
                                    }
                                }
                                AddPos::Before => {
                                    if let Some((&idx, parent_path)) = path.split_last() {
                                        if let Some(parent) = doc.get_element_mut(parent_path)
                                            && idx <= parent.children.len()
                                        {
                                            parent
                                                .children
                                                .splice(idx..idx, payload.iter().cloned());
                                        }
                                    } else if !op.silent {
                                        eprintln!(
                                            "[map] xml_diff: cannot <add pos=\"before\"> on root element sel=\"{}\"",
                                            op.sel
                                        );
                                    }
                                }
                                AddPos::After => {
                                    if let Some((&idx, parent_path)) = path.split_last() {
                                        if let Some(parent) = doc.get_element_mut(parent_path)
                                            && idx < parent.children.len()
                                        {
                                            parent
                                                .children
                                                .splice(idx + 1..idx + 1, payload.iter().cloned());
                                        }
                                    } else if !op.silent {
                                        eprintln!(
                                            "[map] xml_diff: cannot <add pos=\"after\"> on root element sel=\"{}\"",
                                            op.sel
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
            DiffOpKind::Replace {
                payload,
                text_payload,
            } => match &xpath.target {
                TargetKind::Attribute(attr_name) => {
                    for path in &matches {
                        if let Some(el) = doc.get_element_mut(path) {
                            // Update the existing attribute (matching case-insensitively if CI fallback was used).
                            if let Some((_, v)) = el.attrs.iter_mut().find(|(k, _)| k == attr_name)
                            {
                                *v = text_payload.clone();
                            } else if used_ci
                                && let Some((_, v)) = el
                                    .attrs
                                    .iter_mut()
                                    .find(|(k, _)| k.eq_ignore_ascii_case(attr_name))
                            {
                                *v = text_payload.clone();
                            } else {
                                el.set_attr(attr_name, text_payload.clone());
                            }
                        }
                    }
                }
                TargetKind::Text => {
                    for path in &matches {
                        if let Some(el) = doc.get_element_mut(path) {
                            el.children.retain(|n| {
                                !matches!(
                                    n,
                                    XmlNode::Text(_) | XmlNode::CData(_) | XmlNode::EntityRef(_)
                                )
                            });
                            if !text_payload.is_empty() {
                                el.children.push(XmlNode::Text(text_payload.clone()));
                            }
                        }
                    }
                }
                TargetKind::Element => {
                    for path in &matches {
                        if let Some((&idx, parent_path)) = path.split_last() {
                            if let Some(parent) = doc.get_element_mut(parent_path)
                                && idx < parent.children.len()
                            {
                                parent.children.splice(idx..=idx, payload.iter().cloned());
                            }
                        } else {
                            // Replacing root element itself.
                            if let Some(XmlNode::Element(new_root)) =
                                payload.iter().find(|n| matches!(n, XmlNode::Element(_)))
                            {
                                doc.root = new_root.clone();
                            } else if !op.silent {
                                eprintln!(
                                    "[map] xml_diff: <replace> on root element has no replacement element: sel=\"{}\"",
                                    op.sel
                                );
                            }
                        }
                    }
                }
            },
            DiffOpKind::Remove => match &xpath.target {
                TargetKind::Attribute(attr_name) => {
                    for path in &matches {
                        if let Some(el) = doc.get_element_mut(path) {
                            el.remove_attr(attr_name, used_ci);
                        }
                    }
                }
                TargetKind::Text => {
                    for path in &matches {
                        if let Some(el) = doc.get_element_mut(path) {
                            el.children.retain(|n| {
                                !matches!(
                                    n,
                                    XmlNode::Text(_) | XmlNode::CData(_) | XmlNode::EntityRef(_)
                                )
                            });
                        }
                    }
                }
                TargetKind::Element => {
                    for path in &matches {
                        if let Some((&idx, parent_path)) = path.split_last() {
                            if let Some(parent) = doc.get_element_mut(parent_path)
                                && idx < parent.children.len()
                            {
                                parent.children.remove(idx);
                            }
                        } else if !op.silent {
                            eprintln!(
                                "[map] xml_diff: cannot <remove> root element: sel=\"{}\"",
                                op.sel
                            );
                        }
                    }
                }
            },
        }
    }
}

// ============================================================================
// X4 XPath Parser & Evaluator
// ============================================================================

#[derive(Debug, Clone)]
struct XPath {
    steps: Vec<Step>,
    target: TargetKind,
    /// Optional trailing predicates applied to the full result set, e.g. `(//tag)[1]`.
    outer_predicates: Vec<Predicate>,
    /// Optional steps following `(...)[pred]`, e.g. `(//macro)[1]/properties/hull/@max`.
    trailing_steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetKind {
    Element,
    Attribute(String),
    Text,
}

#[derive(Debug, Clone)]
struct Step {
    axis: Axis,
    node_test: NodeTest,
    predicates: Vec<Predicate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    /// First step after leading `/`: matches the root element itself.
    Root,
    /// Direct child element (`/`).
    Child,
    /// Descendant-or-self at start (`//tag`) or descendant between steps (`a//tag`).
    DescendantOrSelf,
    Descendant,
    /// `.`
    SelfNode,
    /// `..`
    Parent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NodeTest {
    Any,
    Name(String),
}

#[derive(Debug, Clone)]
enum Predicate {
    Index(usize),
    Last,
    Expr(PredExpr),
}

#[derive(Debug, Clone)]
enum PredExpr {
    And(Box<PredExpr>, Box<PredExpr>),
    Or(Box<PredExpr>, Box<PredExpr>),
    Not(Box<PredExpr>),
    AttrExists(String),
    AttrEq(String, String),
    AttrNe(String, String),
    AttrContains(String, String),
    AttrStartsWith(String, String),
    TextEq(String),
    TextNe(String),
    TextContains(String),
    PathExists(XPath),
    PathEq(XPath, String),
    PathNe(XPath, String),
    PosEq(usize),
    PosLast,
}

fn parse_xpath(raw: &str) -> Result<XPath, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty XPath".to_string());
    }

    // Handle optional outer grouping like `(//macro[@class='ship_l'])[1]/properties/@x`.
    if let Some(rest) = s.strip_prefix('(')
        && let Some(close_idx) = find_matching_delim(rest, '(', ')')
    {
        let inner = &rest[..close_idx];
        let trailing = rest[close_idx + 1..].trim();
        let mut xp = parse_xpath_inner(inner, true)?;
        if !trailing.is_empty() {
            let mut cur = trailing;
            while let Some(after_open) = cur.strip_prefix('[') {
                let Some(close_br) = find_matching_delim(after_open, '[', ']') else {
                    return Err(format!("unclosed '[' in trailing predicate: {trailing}"));
                };
                let pred_str = &after_open[..close_br];
                xp.outer_predicates.push(parse_predicate(pred_str)?);
                cur = after_open[close_br + 1..].trim_start();
            }
            if !cur.is_empty() {
                if cur.starts_with('/') {
                    let tail = parse_xpath_inner(cur, false)?;
                    xp.trailing_steps = tail.steps;
                    xp.target = tail.target;
                } else {
                    return Err(format!("unexpected trailing tokens in XPath: {cur}"));
                }
            }
        }
        return Ok(xp);
    }

    parse_xpath_inner(s, true)
}

fn parse_xpath_inner(s: &str, is_absolute_context: bool) -> Result<XPath, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("empty XPath".to_string());
    }

    let bytes = s.as_bytes();
    let mut i = 0;
    let mut steps = Vec::new();
    let mut target = TargetKind::Element;
    let mut is_first = true;

    while i < bytes.len() {
        let axis = if s[i..].starts_with("//") {
            i += 2;
            if is_first {
                Axis::DescendantOrSelf
            } else {
                Axis::Descendant
            }
        } else if s[i..].starts_with('/') {
            i += 1;
            if is_first && is_absolute_context {
                Axis::Root
            } else {
                Axis::Child
            }
        } else if is_first {
            // Relative path without leading `/`.
            Axis::Child
        } else {
            return Err(format!("expected '/' at position {i} in \"{s}\""));
        };
        is_first = false;

        // Skip whitespace after slash.
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(format!("trailing '/' in XPath \"{s}\""));
        }

        // Attribute final target `@attr`
        if bytes[i] == b'@' {
            let attr_start = i + 1;
            let mut attr_end = attr_start;
            while attr_end < bytes.len()
                && !matches!(bytes[attr_end], b'/' | b'[' | b' ' | b'\t' | b'\n' | b'\r')
            {
                attr_end += 1;
            }
            let attr_name = &s[attr_start..attr_end];
            if attr_name.is_empty() {
                return Err(format!("empty attribute name after '@' in \"{s}\""));
            }
            let rest = s[attr_end..].trim();
            if !rest.is_empty() {
                return Err(format!(
                    "unexpected tokens after attribute target '@{attr_name}': \"{rest}\""
                ));
            }
            target = TargetKind::Attribute(attr_name.to_string());
            break;
        }

        // Text final target `text()`
        if let Some(after_text) = s[i..].strip_prefix("text()") {
            let rest = after_text.trim();
            if !rest.is_empty() {
                return Err(format!("unexpected tokens after text() target: \"{rest}\""));
            }
            target = TargetKind::Text;
            break;
        }

        // Parent `..` or self `.`
        if s[i..].starts_with("..")
            && (i + 2 == bytes.len() || bytes[i + 2] == b'/' || bytes[i + 2] == b'[')
        {
            i += 2;
            steps.push(Step {
                axis: Axis::Parent,
                node_test: NodeTest::Any,
                predicates: Vec::new(),
            });
            continue;
        }
        if bytes[i] == b'.'
            && (i + 1 == bytes.len() || bytes[i + 1] == b'/' || bytes[i + 1] == b'[')
        {
            i += 1;
            steps.push(Step {
                axis: Axis::SelfNode,
                node_test: NodeTest::Any,
                predicates: Vec::new(),
            });
            continue;
        }

        // Node test: `*` or element name
        let test_start = i;
        while i < bytes.len() && !matches!(bytes[i], b'/' | b'[' | b' ' | b'\t' | b'\n' | b'\r') {
            i += 1;
        }
        let raw_test = &s[test_start..i];
        if raw_test.is_empty() {
            return Err(format!("empty step at position {test_start} in \"{s}\""));
        }
        let node_test = if raw_test == "*" {
            NodeTest::Any
        } else {
            NodeTest::Name(raw_test.to_string())
        };

        // Zero or more `[predicate]` groups
        let mut predicates = Vec::new();
        loop {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'[' {
                let after_open = &s[i + 1..];
                let Some(close_rel) = find_matching_delim(after_open, '[', ']') else {
                    return Err(format!("unclosed '[' in XPath \"{s}\""));
                };
                let pred_str = &after_open[..close_rel];
                predicates.push(parse_predicate(pred_str)?);
                i = i + 1 + close_rel + 1;
            } else {
                break;
            }
        }

        steps.push(Step {
            axis,
            node_test,
            predicates,
        });
    }

    Ok(XPath {
        steps,
        target,
        outer_predicates: Vec::new(),
        trailing_steps: Vec::new(),
    })
}

/// Find the matching closing delimiter `close` for an already-opened `open`,
/// respecting single/double quoted strings and nested `open`/`close` pairs.
fn find_matching_delim(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    for (idx, ch) in s.char_indices() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn parse_predicate(raw: &str) -> Result<Predicate, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty predicate []".to_string());
    }
    if let Ok(n) = s.parse::<usize>() {
        if n == 0 {
            return Err("XPath positional predicate must be >= 1".to_string());
        }
        return Ok(Predicate::Index(n));
    }
    if s == "last()" {
        return Ok(Predicate::Last);
    }
    Ok(Predicate::Expr(parse_pred_expr(s)?))
}

fn parse_pred_expr(raw: &str) -> Result<PredExpr, String> {
    let s = strip_outer_parens(raw.trim());

    // Split by top-level `or` (lowest precedence).
    if let Some((lhs, rhs)) = split_top_level_keyword(s, "or") {
        return Ok(PredExpr::Or(
            Box::new(parse_pred_expr(lhs)?),
            Box::new(parse_pred_expr(rhs)?),
        ));
    }

    // Split by top-level `and`.
    if let Some((lhs, rhs)) = split_top_level_keyword(s, "and") {
        return Ok(PredExpr::And(
            Box::new(parse_pred_expr(lhs)?),
            Box::new(parse_pred_expr(rhs)?),
        ));
    }

    // Unary `not(...)`
    if let Some(rest) = s.strip_prefix("not") {
        let rest_t = rest.trim_start();
        if let Some(after_open) = rest_t.strip_prefix('(')
            && let Some(close_idx) = find_matching_delim(after_open, '(', ')')
            && after_open[close_idx + 1..].trim().is_empty()
        {
            return Ok(PredExpr::Not(Box::new(parse_pred_expr(
                &after_open[..close_idx],
            )?)));
        }
    }

    // `contains(arg1, arg2)`
    if let Some(args) = parse_fn_call(s, "contains") {
        let (a1, a2) = split_top_level_comma(args)
            .ok_or_else(|| format!("contains() expects 2 arguments: \"{s}\""))?;
        let needle = parse_quoted_string(a2.trim())?;
        let a1_t = a1.trim();
        if let Some(attr) = a1_t.strip_prefix('@') {
            return Ok(PredExpr::AttrContains(attr.trim().to_string(), needle));
        }
        if a1_t == "text()" || a1_t == "." {
            return Ok(PredExpr::TextContains(needle));
        }
        return Err(format!("unsupported contains() target: \"{a1_t}\""));
    }

    // `starts-with(@attr, 'prefix')`
    if let Some(args) = parse_fn_call(s, "starts-with") {
        let (a1, a2) = split_top_level_comma(args)
            .ok_or_else(|| format!("starts-with() expects 2 arguments: \"{s}\""))?;
        let prefix = parse_quoted_string(a2.trim())?;
        let a1_t = a1.trim();
        if let Some(attr) = a1_t.strip_prefix('@') {
            return Ok(PredExpr::AttrStartsWith(attr.trim().to_string(), prefix));
        }
        return Err(format!("unsupported starts-with() target: \"{a1_t}\""));
    }

    // Comparison `!=` or `=` at top level (outside quotes and `[...]` / `(...)`).
    if let Some((lhs, op, rhs)) = split_top_level_cmp(s) {
        let lhs = lhs.trim();
        let rhs = rhs.trim();
        if lhs == "position()" && op == "=" {
            if rhs == "last()" {
                return Ok(PredExpr::PosLast);
            }
            let n: usize = rhs
                .parse()
                .map_err(|_| format!("invalid position() value: \"{rhs}\""))?;
            return Ok(PredExpr::PosEq(n));
        }
        let val = parse_quoted_string(rhs)?;
        if let Some(attr) = lhs.strip_prefix('@') {
            let attr_name = attr.trim().to_string();
            return Ok(if op == "=" {
                PredExpr::AttrEq(attr_name, val)
            } else {
                PredExpr::AttrNe(attr_name, val)
            });
        }
        if lhs == "text()" || lhs == "." {
            return Ok(if op == "=" {
                PredExpr::TextEq(val)
            } else {
                PredExpr::TextNe(val)
            });
        }
        // Relative path comparison, e.g. `macro/@ref='Cluster_01_macro'`
        let rel_xp = parse_xpath_inner(lhs, false)?;
        return Ok(if op == "=" {
            PredExpr::PathEq(rel_xp, val)
        } else {
            PredExpr::PathNe(rel_xp, val)
        });
    }

    // Attribute existence `[@attr]`
    if let Some(attr) = s.strip_prefix('@') {
        let attr_name = attr.trim();
        if attr_name.is_empty() {
            return Err("empty attribute name after '@'".to_string());
        }
        return Ok(PredExpr::AttrExists(attr_name.to_string()));
    }

    // Relative path existence, e.g. `[macro[@ref='Cluster_01_macro']]` or `[properties/hull]`
    let rel_xp = parse_xpath_inner(s, false)?;
    Ok(PredExpr::PathExists(rel_xp))
}

fn strip_outer_parens(mut s: &str) -> &str {
    loop {
        if let Some(rest) = s.strip_prefix('(')
            && let Some(close_idx) = find_matching_delim(rest, '(', ')')
            && close_idx + 1 == rest.len()
        {
            s = rest[..close_idx].trim();
        } else {
            return s;
        }
    }
}

fn parse_fn_call<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(name)?.trim_start();
    let after_open = rest.strip_prefix('(')?;
    let close_idx = find_matching_delim(after_open, '(', ')')?;
    if after_open[close_idx + 1..].trim().is_empty() {
        Some(&after_open[..close_idx])
    } else {
        None
    }
}

fn split_top_level_keyword<'a>(s: &'a str, kw: &str) -> Option<(&'a str, &'a str)> {
    let bytes = s.as_bytes();
    let kw_len = kw.len();
    let mut quote: Option<u8> = None;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            _ if paren_depth == 0
                && bracket_depth == 0
                && i + kw_len <= bytes.len()
                && s[i..i + kw_len].eq_ignore_ascii_case(kw) =>
            {
                let prev_ok = i > 0
                    && (bytes[i - 1].is_ascii_whitespace()
                        || bytes[i - 1] == b')'
                        || bytes[i - 1] == b']'
                        || bytes[i - 1] == b'\''
                        || bytes[i - 1] == b'"');
                let next_ok = i + kw_len < bytes.len()
                    && (bytes[i + kw_len].is_ascii_whitespace()
                        || bytes[i + kw_len] == b'('
                        || bytes[i + kw_len] == b'@');
                if prev_ok && next_ok {
                    return Some((&s[..i], &s[i + kw_len..]));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn split_top_level_comma(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b',' if paren_depth == 0 && bracket_depth == 0 => {
                return Some((&s[..i], &s[i + 1..]));
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_cmp(s: &str) -> Option<(&str, &'static str, &str)> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'!' if paren_depth == 0
                && bracket_depth == 0
                && i + 1 < bytes.len()
                && bytes[i + 1] == b'=' =>
            {
                return Some((&s[..i], "!=", &s[i + 2..]));
            }
            b'=' if paren_depth == 0 && bracket_depth == 0 => {
                return Some((&s[..i], "=", &s[i + 1..]));
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn parse_quoted_string(s: &str) -> Result<String, String> {
    let s = s.trim();
    if let Some(inner) = s.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
        return Ok(inner.to_string());
    }
    if let Some(inner) = s.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        return Ok(inner.to_string());
    }
    Err(format!("expected quoted string literal, got \"{s}\""))
}

// ============================================================================
// XPath Evaluation
// ============================================================================

fn evaluate_xpath(
    doc: &XmlDoc,
    xpath: &XPath,
    case_insensitive: bool,
    require_attr_present: bool,
) -> Vec<NodePath> {
    let mut current: Vec<NodePath> = vec![Vec::new()];

    for step in &xpath.steps {
        let mut next = Vec::new();
        for ctx_path in &current {
            let candidates = collect_step_candidates(doc, ctx_path, step);
            let filtered = apply_predicates(doc, candidates, &step.predicates, case_insensitive);
            next.extend(filtered);
        }
        // Preserve document order and deduplicate after each step.
        next.sort();
        next.dedup();
        current = next;
        if current.is_empty() {
            return Vec::new();
        }
    }

    if !xpath.outer_predicates.is_empty() {
        current = apply_predicates(doc, current, &xpath.outer_predicates, case_insensitive);
    }

    for step in &xpath.trailing_steps {
        let mut next = Vec::new();
        for ctx_path in &current {
            let candidates = collect_step_candidates(doc, ctx_path, step);
            let filtered = apply_predicates(doc, candidates, &step.predicates, case_insensitive);
            next.extend(filtered);
        }
        next.sort();
        next.dedup();
        current = next;
        if current.is_empty() {
            return Vec::new();
        }
    }

    // If the target is an attribute (`/@attr`), filter to elements that actually
    // carry that attribute (exact first, or CI when in CI fallback mode) when
    // required (e.g. `<replace>` / `<remove>`).
    if require_attr_present && let TargetKind::Attribute(ref attr_name) = xpath.target {
        current.retain(|path| {
            let Some(el) = doc.get_element(path) else {
                return false;
            };
            if case_insensitive {
                el.get_attr_ci(attr_name).is_some()
            } else {
                el.get_attr(attr_name).is_some()
            }
        });
    }

    current
}

fn evaluate_relative_xpath(
    doc: &XmlDoc,
    start_path: &[usize],
    xpath: &XPath,
    case_insensitive: bool,
) -> Vec<NodePath> {
    let mut current: Vec<NodePath> = vec![start_path.to_vec()];
    for step in &xpath.steps {
        let mut next = Vec::new();
        for ctx_path in &current {
            let candidates = collect_step_candidates(doc, ctx_path, step);
            let filtered = apply_predicates(doc, candidates, &step.predicates, case_insensitive);
            next.extend(filtered);
        }
        next.sort();
        next.dedup();
        current = next;
        if current.is_empty() {
            return Vec::new();
        }
    }
    if let TargetKind::Attribute(ref attr_name) = xpath.target {
        current.retain(|path| {
            let Some(el) = doc.get_element(path) else {
                return false;
            };
            if case_insensitive {
                el.get_attr_ci(attr_name).is_some()
            } else {
                el.get_attr(attr_name).is_some()
            }
        });
    }
    current
}

fn node_test_matches(el: &XmlElement, test: &NodeTest) -> bool {
    match test {
        NodeTest::Any => true,
        NodeTest::Name(name) => el.name == *name,
    }
}

fn collect_step_candidates(doc: &XmlDoc, ctx_path: &[usize], step: &Step) -> Vec<NodePath> {
    match step.axis {
        Axis::Root => {
            if ctx_path.is_empty() && node_test_matches(&doc.root, &step.node_test) {
                vec![Vec::new()]
            } else {
                Vec::new()
            }
        }
        Axis::SelfNode => {
            if let Some(el) = doc.get_element(ctx_path)
                && node_test_matches(el, &step.node_test)
            {
                vec![ctx_path.to_vec()]
            } else {
                Vec::new()
            }
        }
        Axis::Parent => {
            if let Some((_, parent)) = ctx_path.split_last() {
                vec![parent.to_vec()]
            } else {
                Vec::new()
            }
        }
        Axis::Child => {
            let Some(el) = doc.get_element(ctx_path) else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for (idx, child) in el.children.iter().enumerate() {
                if let XmlNode::Element(child_el) = child
                    && node_test_matches(child_el, &step.node_test)
                {
                    let mut p = ctx_path.to_vec();
                    p.push(idx);
                    out.push(p);
                }
            }
            out
        }
        Axis::DescendantOrSelf => {
            let mut out = Vec::new();
            if let Some(el) = doc.get_element(ctx_path) {
                collect_descendants(el, ctx_path, &step.node_test, true, &mut out);
            }
            out
        }
        Axis::Descendant => {
            let mut out = Vec::new();
            if let Some(el) = doc.get_element(ctx_path) {
                collect_descendants(el, ctx_path, &step.node_test, false, &mut out);
            }
            out
        }
    }
}

fn collect_descendants(
    el: &XmlElement,
    path: &[usize],
    test: &NodeTest,
    include_self: bool,
    out: &mut Vec<NodePath>,
) {
    if include_self && node_test_matches(el, test) {
        out.push(path.to_vec());
    }
    for (idx, child) in el.children.iter().enumerate() {
        if let XmlNode::Element(child_el) = child {
            let mut child_path = path.to_vec();
            child_path.push(idx);
            collect_descendants(child_el, &child_path, test, true, out);
        }
    }
}

fn apply_predicates(
    doc: &XmlDoc,
    mut nodes: Vec<NodePath>,
    predicates: &[Predicate],
    case_insensitive: bool,
) -> Vec<NodePath> {
    for pred in predicates {
        if nodes.is_empty() {
            break;
        }
        match pred {
            Predicate::Index(n) => {
                if *n >= 1 && *n <= nodes.len() {
                    let chosen = nodes.swap_remove(*n - 1);
                    nodes = vec![chosen];
                } else {
                    nodes.clear();
                }
            }
            Predicate::Last => {
                if let Some(last) = nodes.pop() {
                    nodes = vec![last];
                }
            }
            Predicate::Expr(expr) => {
                let total = nodes.len();
                let mut kept = Vec::with_capacity(nodes.len());
                for (zero_idx, path) in nodes.into_iter().enumerate() {
                    if eval_pred_expr(doc, &path, expr, zero_idx + 1, total, case_insensitive) {
                        kept.push(path);
                    }
                }
                nodes = kept;
            }
        }
    }
    nodes
}

fn str_eq(a: &str, b: &str, case_insensitive: bool) -> bool {
    if case_insensitive {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn eval_pred_expr(
    doc: &XmlDoc,
    path: &[usize],
    expr: &PredExpr,
    pos_1based: usize,
    total: usize,
    case_insensitive: bool,
) -> bool {
    let Some(el) = doc.get_element(path) else {
        return false;
    };
    match expr {
        PredExpr::And(a, b) => {
            eval_pred_expr(doc, path, a, pos_1based, total, case_insensitive)
                && eval_pred_expr(doc, path, b, pos_1based, total, case_insensitive)
        }
        PredExpr::Or(a, b) => {
            eval_pred_expr(doc, path, a, pos_1based, total, case_insensitive)
                || eval_pred_expr(doc, path, b, pos_1based, total, case_insensitive)
        }
        PredExpr::Not(inner) => {
            !eval_pred_expr(doc, path, inner, pos_1based, total, case_insensitive)
        }
        PredExpr::AttrExists(attr) => {
            if case_insensitive {
                el.get_attr_ci(attr).is_some()
            } else {
                el.get_attr(attr).is_some()
            }
        }
        PredExpr::AttrEq(attr, expected) => {
            let actual = if case_insensitive {
                el.get_attr_ci(attr)
            } else {
                el.get_attr(attr)
            };
            actual.is_some_and(|v| str_eq(v, expected, case_insensitive))
        }
        PredExpr::AttrNe(attr, expected) => {
            let actual = if case_insensitive {
                el.get_attr_ci(attr)
            } else {
                el.get_attr(attr)
            };
            actual.is_some_and(|v| !str_eq(v, expected, case_insensitive))
        }
        PredExpr::AttrContains(attr, needle) => {
            let actual = if case_insensitive {
                el.get_attr_ci(attr)
            } else {
                el.get_attr(attr)
            };
            actual.is_some_and(|v| {
                if case_insensitive {
                    v.to_ascii_lowercase()
                        .contains(&needle.to_ascii_lowercase())
                } else {
                    v.contains(needle.as_str())
                }
            })
        }
        PredExpr::AttrStartsWith(attr, prefix) => {
            let actual = if case_insensitive {
                el.get_attr_ci(attr)
            } else {
                el.get_attr(attr)
            };
            actual.is_some_and(|v| {
                if case_insensitive {
                    v.len() >= prefix.len()
                        && v.is_char_boundary(prefix.len())
                        && v[..prefix.len()].eq_ignore_ascii_case(prefix)
                } else {
                    v.starts_with(prefix.as_str())
                }
            })
        }
        PredExpr::TextEq(expected) => str_eq(&el.text_content(), expected, case_insensitive),
        PredExpr::TextNe(expected) => !str_eq(&el.text_content(), expected, case_insensitive),
        PredExpr::TextContains(needle) => {
            let txt = el.text_content();
            if case_insensitive {
                txt.to_ascii_lowercase()
                    .contains(&needle.to_ascii_lowercase())
            } else {
                txt.contains(needle.as_str())
            }
        }
        PredExpr::PathExists(rel_xp) => {
            !evaluate_relative_xpath(doc, path, rel_xp, case_insensitive).is_empty()
        }
        PredExpr::PathEq(rel_xp, expected) => {
            let hits = evaluate_relative_xpath(doc, path, rel_xp, case_insensitive);
            hits.iter().any(|hit_path| {
                let Some(hit_el) = doc.get_element(hit_path) else {
                    return false;
                };
                match &rel_xp.target {
                    TargetKind::Attribute(attr) => {
                        let actual = if case_insensitive {
                            hit_el.get_attr_ci(attr)
                        } else {
                            hit_el.get_attr(attr)
                        };
                        actual.is_some_and(|v| str_eq(v, expected, case_insensitive))
                    }
                    TargetKind::Text | TargetKind::Element => {
                        str_eq(&hit_el.text_content(), expected, case_insensitive)
                    }
                }
            })
        }
        PredExpr::PathNe(rel_xp, expected) => {
            let hits = evaluate_relative_xpath(doc, path, rel_xp, case_insensitive);
            hits.iter().any(|hit_path| {
                let Some(hit_el) = doc.get_element(hit_path) else {
                    return false;
                };
                match &rel_xp.target {
                    TargetKind::Attribute(attr) => {
                        let actual = if case_insensitive {
                            hit_el.get_attr_ci(attr)
                        } else {
                            hit_el.get_attr(attr)
                        };
                        actual.is_some_and(|v| !str_eq(v, expected, case_insensitive))
                    }
                    TargetKind::Text | TargetKind::Element => {
                        !str_eq(&hit_el.text_content(), expected, case_insensitive)
                    }
                }
            })
        }
        PredExpr::PosEq(n) => pos_1based == *n,
        PredExpr::PosLast => pos_1based == total,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_diff_document_with_decl_bom_and_comments() {
        assert!(is_diff_document(b"<diff><add sel=\"/a\"/></diff>"));
        assert!(is_diff_document(
            b"\xEF\xBB\xBF<?xml version=\"1.0\"?>\n<!-- mod patch -->\n<diff/>"
        ));
        assert!(!is_diff_document(b"<?xml version=\"1.0\"?><macros/>"));
        assert!(!is_diff_document(b""));
        assert!(!is_diff_document(b"<notdiff><diff/></notdiff>"));
    }

    #[test]
    fn add_append_prepend_before_after_and_attribute() {
        let base = br#"<root><item id="a"/><item id="b"/></root>"#;
        let diff = br#"<diff>
            <add sel="/root"><item id="c"/></add>
            <add sel="/root" pos="prepend"><item id="first"/></add>
            <add sel="/root/item[@id='b']" pos="before"><item id="before_b"/></add>
            <add sel="/root/item[@id='b']" pos="after"><item id="after_b"/></add>
            <add sel="/root/item[@id='a']" type="@tag">alpha</add>
        </diff>"#;
        let merged = apply_xml_diff(base, diff).unwrap();
        let doc = parse_xml_doc(&merged).unwrap();
        let ids: Vec<&str> = doc
            .root
            .children
            .iter()
            .filter_map(|n| match n {
                XmlNode::Element(e) => e.get_attr("id"),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec!["first", "a", "before_b", "b", "after_b", "c"]);
        let item_a = doc
            .root
            .children
            .iter()
            .find_map(|n| match n {
                XmlNode::Element(e) if e.get_attr("id") == Some("a") => Some(e),
                _ => None,
            })
            .unwrap();
        assert_eq!(item_a.get_attr("tag"), Some("alpha"));
    }

    #[test]
    fn ship_macro_hull_replace_preserves_identification_and_overrides_name() {
        let base = br#"<?xml version="1.0" encoding="utf-8"?>
<macros>
  <macro name="ship_arg_l_destroyer_01_a_macro" class="ship_l">
    <properties>
      <identification name="{20101,10101}" makerrace="argon"/>
      <hull max="100000"/>
    </properties>
  </macro>
</macros>"#;
        let hull_diff = br#"<diff><replace sel="//hull/@max">175000</replace></diff>"#;
        let after_hull = apply_xml_diff(base, hull_diff).unwrap();
        let s = String::from_utf8(after_hull.clone()).unwrap();
        assert!(s.contains("max=\"175000\""));
        assert!(s.contains("name=\"{20101,10101}\""));
        assert_eq!(
            crate::macro_identification::parse_macro_identification(&after_hull).as_deref(),
            Some("{20101,10101}")
        );

        let name_diff =
            br#"<diff><replace sel="//identification/@name">{99999,500}</replace></diff>"#;
        let after_both = apply_xml_diffs(base, &[hull_diff, name_diff]);
        let s2 = String::from_utf8(after_both.clone()).unwrap();
        assert!(s2.contains("max=\"175000\""));
        assert_eq!(
            crate::macro_identification::parse_macro_identification(&after_both).as_deref(),
            Some("{99999,500}")
        );
    }

    #[test]
    fn galaxy_xml_diff_adds_cluster_and_replaces_position() {
        let base = br#"<macros>
  <macro name="xu_ep2_universe_macro" class="galaxy">
    <connections>
      <connection name="Cluster_01_connection" ref="clusters">
        <offset><position x="0" y="0" z="0"/></offset>
        <macro ref="Cluster_01_macro" connection="galaxy"/>
      </connection>
    </connections>
  </macro>
</macros>"#;
        let diff = br#"<diff>
  <add sel="/macros/macro[@name='xu_ep2_universe_macro']/connections">
    <connection name="Mod_Cluster_connection" ref="clusters">
      <offset><position x="30000000" y="0" z="15000000"/></offset>
      <macro ref="Mod_Cluster_01_macro" connection="galaxy"/>
    </connection>
  </add>
  <replace sel="//connection[macro[@ref='cluster_01_macro']]/offset/position/@x">10000000</replace>
</diff>"#;
        let merged = apply_xml_diff(base, diff).unwrap();
        let text = String::from_utf8(merged).unwrap();
        assert!(text.contains("Mod_Cluster_01_macro"));
        // Case-insensitive fallback matched `cluster_01_macro` against `Cluster_01_macro`!
        assert!(text.contains("x=\"10000000\""));
    }

    #[test]
    fn clusters_sectors_zones_and_mapdefaults_diffs() {
        // clusters.xml: add new sector to cluster
        let clusters_base = br#"<macros>
  <macro name="Cluster_01_macro" class="cluster">
    <connections>
      <connection name="Cluster_01_Sector001_connection" ref="sectors">
        <macro ref="Cluster_01_Sector001_macro" connection="cluster"/>
      </connection>
    </connections>
  </macro>
</macros>"#;
        let clusters_diff = br#"<diff>
  <add sel="/macros/macro[@name='Cluster_01_macro']/connections">
    <connection name="Cluster_01_Sector002_connection" ref="sectors">
      <macro ref="Cluster_01_Sector002_macro" connection="cluster"/>
    </connection>
  </add>
</diff>"#;
        let clusters_merged = apply_xml_diff(clusters_base, clusters_diff).unwrap();
        assert!(
            String::from_utf8(clusters_merged)
                .unwrap()
                .contains("Cluster_01_Sector002_macro")
        );

        // sectors.xml: remove a zone connection and add a replacement
        let sectors_base = br#"<macros>
  <macro name="Cluster_01_Sector001_macro" class="sector">
    <connections>
      <connection name="Zone001_connection" ref="zones">
        <macro ref="Zone001_Cluster_01_Sector001_macro" connection="sector"/>
      </connection>
    </connections>
  </macro>
</macros>"#;
        let sectors_diff = br#"<diff>
  <replace sel="//macro[@name='Cluster_01_Sector001_macro']/connections/connection[@name='Zone001_connection']">
    <connection name="Zone002_connection" ref="zones">
      <macro ref="Zone002_Cluster_01_Sector001_macro" connection="sector"/>
    </connection>
  </replace>
</diff>"#;
        let sectors_merged = apply_xml_diff(sectors_base, sectors_diff).unwrap();
        let sectors_str = String::from_utf8(sectors_merged).unwrap();
        assert!(!sectors_str.contains("Zone001_Cluster_01_Sector001_macro"));
        assert!(sectors_str.contains("Zone002_Cluster_01_Sector001_macro"));

        // zones.xml: toggle gate active attribute via remove & add
        let zones_base = br#"<macros>
  <macro name="Zone001_Cluster_01_Sector001_macro" class="zone">
    <connections>
      <connection name="connection_ClusterGate01" ref="gates">
        <macro ref="props_gates_anc_gate_macro" connection="space"/>
        <properties><active value="0"/></properties>
      </connection>
    </connections>
  </macro>
</macros>"#;
        let zones_diff = br#"<diff>
  <replace sel="//connection[@name='connection_ClusterGate01']/properties/active/@value">1</replace>
</diff>"#;
        let zones_merged = apply_xml_diff(zones_base, zones_diff).unwrap();
        assert!(
            String::from_utf8(zones_merged)
                .unwrap()
                .contains("value=\"1\"")
        );

        // mapdefaults.xml: override sector owner & add resourcearea
        let mapdefaults_base = br#"<defaults>
  <dataset macro="Cluster_01_Sector001_macro">
    <properties>
      <identification name="{20004,101}"/>
      <area sunlight="1.0" owner="argon"/>
      <resourceareas>
        <resourcearea amount="2" ref="sphere_m_ore_low_slow"/>
      </resourceareas>
    </properties>
  </dataset>
</defaults>"#;
        let mapdefaults_diff = br#"<diff>
  <replace sel="/defaults/dataset[@macro='Cluster_01_Sector001_macro']/properties/area/@owner">xenon</replace>
  <add sel="/defaults/dataset[@macro='Cluster_01_Sector001_macro']/properties/resourceareas">
    <resourcearea amount="5" ref="sphere_l_silicon_veryhigh_fast"/>
  </add>
</diff>"#;
        let mapdefaults_merged = apply_xml_diff(mapdefaults_base, mapdefaults_diff).unwrap();
        let md_str = String::from_utf8(mapdefaults_merged).unwrap();
        assert!(md_str.contains("owner=\"xenon\""));
        assert!(md_str.contains("sphere_l_silicon_veryhigh_fast"));
    }

    #[test]
    fn factions_and_colors_diffs() {
        let factions_base = br#"<factions>
  <faction id="argon" name="{20203,201}" shortname="{20203,203}">
    <color ref="faction_argon"/>
  </faction>
</factions>"#;
        let factions_diff = br#"<diff>
  <replace sel="/factions/faction[@id='argon']/color/@ref">faction_argon_custom</replace>
  <add sel="/factions">
    <faction id="rebels" name="Rebel Alliance" shortname="REB">
      <color ref="rebel_red"/>
    </faction>
  </add>
</diff>"#;
        let factions_merged = apply_xml_diff(factions_base, factions_diff).unwrap();
        let factions_str = String::from_utf8(factions_merged).unwrap();
        let parsed = crate::faction_parser::parse_factions_xml(&factions_str);
        assert_eq!(
            parsed["argon"].color_ref.as_deref(),
            Some("faction_argon_custom")
        );
        assert_eq!(parsed["rebels"].name_raw, "Rebel Alliance");

        let colors_base = br#"<colormap>
  <colors>
    <color id="azure_dark" r="40" g="100" b="180" a="220"/>
  </colors>
  <mappings>
    <mapping id="faction_argon" ref="azure_dark"/>
  </mappings>
</colormap>"#;
        let colors_diff = br#"<diff>
  <add sel="/colormap/colors">
    <color id="rebel_red" r="220" g="30" b="30" a="255"/>
    <color id="faction_argon_custom" ref="azure_dark"/>
  </add>
</diff>"#;
        let colors_merged = apply_xml_diff(colors_base, colors_diff).unwrap();
        let colors_str = String::from_utf8(colors_merged).unwrap();
        let (colors, mappings) = crate::faction_parser::parse_colors_xml(&colors_str);
        assert_eq!(colors.get("rebel_red"), Some(&[220, 30, 30, 255]));
        assert_eq!(
            colors.get("faction_argon_custom"),
            Some(&[40, 100, 180, 220])
        );
        assert_eq!(
            crate::faction_parser::resolve_faction_color("rebel_red", &colors, &mappings),
            Some([220, 30, 30, 255])
        );
    }

    #[test]
    fn translations_t0001_diff_preserves_entities_and_cdata() {
        let base = br#"<?xml version="1.0" encoding="utf-8"?>
<language id="44">
  <page id="20001">
    <t id="101">Argon Prime</t>
    <t id="102">Black Hole Sun &amp; Friends</t>
    <t id="103"><![CDATA[Raw <tag> & text]]></t>
  </page>
</language>"#;
        let diff = br#"<diff>
  <replace sel="/language/page[@id='20001']/t[@id='101']/text()">New Argon &amp; Prime</replace>
  <add sel="/language/page[@id='20001']"><t id="104">Mod Sector</t></add>
  <remove sel="/language/page[@id='20001']/t[@id='102']"/>
</diff>"#;
        let merged = apply_xml_diff(base, diff).unwrap();
        let doc = parse_xml_doc(&merged).unwrap();
        let page = match &doc.root.children[1] {
            XmlNode::Element(e) => e,
            other => panic!("expected page element, got {other:?}"),
        };
        let t_entries: Vec<(String, String)> = page
            .children
            .iter()
            .filter_map(|n| match n {
                XmlNode::Element(e) if e.name == "t" => {
                    Some((e.get_attr("id")?.to_string(), e.text_content()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            t_entries,
            vec![
                ("101".to_string(), "New Argon & Prime".to_string()),
                ("103".to_string(), "Raw <tag> & text".to_string()),
                ("104".to_string(), "Mod Sector".to_string()),
            ]
        );
    }

    #[test]
    fn multi_match_remove_replace_predicates_and_positional() {
        let base = br#"<root>
  <item id="1" kind="ship" flag="x"/>
  <item id="2" kind="ship" flag="y"/>
  <item id="3" kind="station" flag="x"/>
  <item id="4" kind="ship"/>
</root>"#;
        let diff = br#"<diff>
  <remove sel="/root/item[@kind='ship'][@flag]/@flag"/>
  <replace sel="/root/item[@kind='ship'][last()]/@id">99</replace>
  <remove sel="/root/item[@kind='ship' and @id='1']"/>
  <add sel="/root/item[1]" type="@first">yes</add>
</diff>"#;
        let merged = apply_xml_diff(base, diff).unwrap();
        let doc = parse_xml_doc(&merged).unwrap();
        let items: Vec<&XmlElement> = doc
            .root
            .children
            .iter()
            .filter_map(|n| match n {
                XmlNode::Element(e) => Some(e),
                _ => None,
            })
            .collect();
        assert_eq!(items.len(), 3);
        // Item 2 is now first, flag removed, first="yes" added
        assert_eq!(items[0].get_attr("id"), Some("2"));
        assert_eq!(items[0].get_attr("flag"), None);
        assert_eq!(items[0].get_attr("first"), Some("yes"));
        // Item 3 untouched
        assert_eq!(items[1].get_attr("id"), Some("3"));
        assert_eq!(items[1].get_attr("flag"), Some("x"));
        // Item 4 id replaced to 99
        assert_eq!(items[2].get_attr("id"), Some("99"));
    }

    #[test]
    fn wildcard_and_remove_multiple_elements() {
        let base = br#"<root><a keep="0"/><b keep="1"/><c keep="0"/></root>"#;
        let diff = br#"<diff><remove sel="/root/*[@keep='0']"/></diff>"#;
        let merged = apply_xml_diff(base, diff).unwrap();
        let doc = parse_xml_doc(&merged).unwrap();
        let names: Vec<&str> = doc
            .root
            .children
            .iter()
            .filter_map(|n| match n {
                XmlNode::Element(e) => Some(e.name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["b"]);
    }

    #[test]
    fn missing_target_silent_and_failing_diff_skipped_gracefully() {
        let base = br#"<root><a id="1"/></root>"#;
        let diff_with_missing = br#"<diff>
  <remove sel="/root/nonexistent" silent="1"/>
  <replace sel="/root/also_missing/@x">5</replace>
  <add sel="/root"><b id="2"/></add>
</diff>"#;
        let malformed_diff = br#"<diff><add sel="/root"><unclosed></diff>"#;
        let not_a_diff = br#"<macros><macro name="x"/></macros>"#;
        let merged = apply_xml_diffs(base, &[diff_with_missing, malformed_diff, not_a_diff]);
        let text = String::from_utf8(merged).unwrap();
        assert!(text.contains("<b id=\"2\"/>"));
        assert!(text.contains("<a id=\"1\"/>"));
    }

    #[test]
    fn handles_utf8_bom_and_numeric_entities() {
        let base = b"\xEF\xBB\xBF<root><t>&#65;&#x42;&apos;ok&apos;</t></root>";
        let diff = b"\xEF\xBB\xBF<diff><add sel=\"/root\"><t id=\"2\">&#x2605;</t></add></diff>";
        let merged = apply_xml_diff(base, diff).unwrap();
        let doc = parse_xml_doc(&merged).unwrap();
        let texts: Vec<String> = doc
            .root
            .children
            .iter()
            .filter_map(|n| match n {
                XmlNode::Element(e) => Some(e.text_content()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["AB'ok'", "★"]);
    }

    #[test]
    fn advanced_xpath_contains_starts_with_or_not_and_child_attr_predicates() {
        let base = br#"<macros>
  <macro name="ship_arg_l_destroyer_01_a_macro" class="ship_l">
    <connections>
      <connection ref="clusters"><macro ref="Cluster_01_macro"/></connection>
      <connection ref="clusters"><macro ref="Cluster_02_macro"/></connection>
    </connections>
    <properties><hull max="1000"/></properties>
  </macro>
  <macro name="ship_par_s_fighter_01_a_macro" class="ship_s">
    <properties><hull max="200"/></properties>
  </macro>
</macros>"#;
        let diff = br#"<diff>
  <replace sel="//macro[starts-with(@name, 'ship_arg') and not(@class='ship_s')]/properties/hull/@max">2500</replace>
  <add sel="//macro[contains(@name, 'fighter')]/properties/hull/@shield">150</add>
  <add sel="//connection[macro/@ref='Cluster_02_macro']" type="@marked">yes</add>
  <replace sel="(//hull)[2]/@max">333</replace>
</diff>"#;
        let merged = apply_xml_diff(base, diff).unwrap();
        let text = String::from_utf8(merged).unwrap();
        assert!(text.contains("max=\"2500\""));
        assert!(text.contains("max=\"333\""));
        assert!(text.contains("shield=\"150\""));
        assert!(text.contains("marked=\"yes\""));
    }

    #[test]
    fn add_into_empty_self_closing_root_element() {
        let base = br#"<index/>"#;
        let diff = br#"<diff><add sel="/index"><entry name="a" value="assets\a"/></add></diff>"#;
        let merged = apply_xml_diff(base, diff).unwrap();
        let idx = crate::macro_index::MacroIndex::parse(&merged);
        assert_eq!(idx.resolve("a"), Some("assets/a.xml"));
    }
}

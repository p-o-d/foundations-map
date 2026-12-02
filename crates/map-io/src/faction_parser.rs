//! Parse `libraries/factions.xml` + `libraries/colors.xml` to build a per-faction
//! mapping of display-name translation refs / literals and palette colour.

use std::collections::{HashMap, HashSet};

/// One faction entry as read from `libraries/factions.xml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionDef {
    /// Translation reference `(page_id, text_id)` when `name` is a single
    /// `{page,text}` reference, or `(0, 0)` for literal / composite names.
    pub name_textref: (u32, u32),
    /// Translation reference for the abbreviated name (`shortname=`), e.g.
    /// `(20203, 203)` → `"ARG"`. `None` when absent or not a single `{p,t}`.
    pub short_name_textref: Option<(u32, u32)>,
    /// Raw `name=` attribute (e.g. `"{20203,201}"`, `"{99999,1} {99999,2}"`, or
    /// literal `"Rebel Alliance"`).
    pub name_raw: String,
    /// Raw `shortname=` attribute (empty when absent).
    pub shortname_raw: String,
    /// Explicit `<color ref="..."/>` declared inside `<faction>`, lowercased,
    /// if present.
    pub color_ref: Option<String>,
    /// The color lookup key used against `libraries/colors.xml`: uses
    /// `color_ref` when present, falling back to `"faction_{id}"`.
    pub color_mapping: String,
}

/// Parse a single `{pageId,textId}` translation reference string.
/// Returns `None` for literal names or composite multi-ref strings like
/// `"{99999,1} {99999,2}"`.
fn parse_textref(s: &str) -> Option<(u32, u32)> {
    let inner = s.trim().strip_prefix('{')?.strip_suffix('}')?;
    if inner.contains('{') || inner.contains('}') {
        return None;
    }
    let mut parts = inner.split(',');
    let p = parts.next()?.trim().parse().ok()?;
    let t = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((p, t))
}

/// Build a `FactionDef` from `<faction ...>` attributes, returning `(id, def)`.
fn extract_faction(e: &quick_xml::events::BytesStart<'_>) -> Option<(String, FactionDef)> {
    let mut id_opt: Option<String> = None;
    let mut name_raw_opt: Option<String> = None;
    let mut shortname_raw = String::new();

    for attr in e.attributes().filter_map(Result::ok) {
        let key = attr.key.as_ref();
        let val = quick_xml::escape::unescape(attr.value.as_ref())
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| attr.value.into_owned());
        match key {
            "id" => {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    id_opt = Some(trimmed.to_lowercase());
                }
            }
            "name" => {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    name_raw_opt = Some(trimmed.to_string());
                }
            }
            "shortname" => {
                shortname_raw = val.trim().to_string();
            }
            _ => {}
        }
    }

    let id = id_opt?;
    let name_raw = name_raw_opt?;
    let name_textref = parse_textref(&name_raw).unwrap_or((0, 0));
    let short_name_textref = if shortname_raw.is_empty() {
        None
    } else {
        parse_textref(&shortname_raw)
    };
    let color_mapping = format!("faction_{id}");

    Some((
        id,
        FactionDef {
            name_textref,
            short_name_textref,
            name_raw,
            shortname_raw,
            color_ref: None,
            color_mapping,
        },
    ))
}

/// Parse the XML body of a `libraries/factions.xml` file (including diff-merged
/// XML) and return a map of lowercase faction-id → `FactionDef`.
pub fn parse_factions_xml(xml: &str) -> HashMap<String, FactionDef> {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let input = xml.strip_prefix('\u{FEFF}').unwrap_or(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut out: HashMap<String, FactionDef> = HashMap::new();
    let mut depth: u32 = 0;
    let mut current_faction: Option<(String, u32)> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                depth += 1;
                match e.name().as_ref() {
                    "faction" => {
                        if let Some((id, def)) = extract_faction(e) {
                            current_faction = Some((id.clone(), depth));
                            out.insert(id, def);
                        }
                    }
                    "color" => {
                        if let Some((ref fid, fdepth)) = current_faction
                            && depth == fdepth + 1
                            && let Some(rf) = attr_str(e, "ref")
                        {
                            let rf_lower = rf.trim().to_lowercase();
                            if !rf_lower.is_empty()
                                && let Some(def) = out.get_mut(fid)
                            {
                                def.color_ref = Some(rf_lower.clone());
                                def.color_mapping = rf_lower;
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "faction" => {
                    if let Some((id, def)) = extract_faction(e) {
                        out.insert(id, def);
                    }
                }
                "color" => {
                    if let Some((ref fid, fdepth)) = current_faction
                        && depth == fdepth
                        && let Some(rf) = attr_str(e, "ref")
                    {
                        let rf_lower = rf.trim().to_lowercase();
                        if !rf_lower.is_empty()
                            && let Some(def) = out.get_mut(fid)
                        {
                            def.color_ref = Some(rf_lower.clone());
                            def.color_mapping = rf_lower;
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::End(ref e)) => {
                if let Some((_, fdepth)) = current_faction
                    && depth == fdepth
                    && e.name().as_ref() == "faction"
                {
                    current_faction = None;
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!("[map] parse_factions_xml: XML error: {e}");
                break;
            }
            _ => {}
        }
        buf.clear();
    }
    out
}

/// Parse `libraries/colors.xml` (including diff-merged XML). Returns two maps
/// with all keys and references lowercased:
/// 1. color id → RGBA bytes (e.g. `"azure_dark"` → `[40, 100, 180, 220]`),
///    including resolved `<color id="x" ref="y"/>` aliases (cycle-safe).
/// 2. mapping id → color-ref id (e.g. `"faction_argon"` → `"azure_dark"`).
pub fn parse_colors_xml(xml: &str) -> (HashMap<String, [u8; 4]>, HashMap<String, String>) {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let input = xml.strip_prefix('\u{FEFF}').unwrap_or(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut colors: HashMap<String, [u8; 4]> = HashMap::new();
    let mut color_aliases: HashMap<String, String> = HashMap::new();
    let mut mappings: HashMap<String, String> = HashMap::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "color" => {
                    if let Some(raw_id) = attr_str(e, "id") {
                        let id = raw_id.trim().to_lowercase();
                        if id.is_empty() {
                            continue;
                        }
                        let r_opt = attr_u8(e, "r");
                        let g_opt = attr_u8(e, "g");
                        let b_opt = attr_u8(e, "b");
                        let a_opt = attr_u8(e, "a");
                        let has_rgba = r_opt.is_some()
                            || g_opt.is_some()
                            || b_opt.is_some()
                            || a_opt.is_some();

                        if !has_rgba && let Some(raw_ref) = attr_str(e, "ref") {
                            let rf = raw_ref.trim().to_lowercase();
                            if !rf.is_empty() {
                                colors.remove(&id);
                                color_aliases.insert(id, rf);
                            }
                        } else {
                            let r = r_opt.unwrap_or(0);
                            let g = g_opt.unwrap_or(0);
                            let b = b_opt.unwrap_or(0);
                            let a = a_opt.unwrap_or(255);
                            color_aliases.remove(&id);
                            colors.insert(id, [r, g, b, a]);
                        }
                    }
                }
                "mapping" => {
                    if let (Some(id), Some(rf)) = (attr_str(e, "id"), attr_str(e, "ref")) {
                        let id_l = id.trim().to_lowercase();
                        let rf_l = rf.trim().to_lowercase();
                        if !id_l.is_empty() && !rf_l.is_empty() {
                            mappings.insert(id_l, rf_l);
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!("[map] parse_colors_xml: XML error: {e}");
                break;
            }
            _ => {}
        }
        buf.clear();
    }

    // Resolve `<color id="x" ref="y"/>` alias chains with cycle detection.
    let mut resolved_aliases: Vec<(String, [u8; 4])> = Vec::new();
    for (alias_id, target) in &color_aliases {
        let mut visited: HashSet<&str> = HashSet::new();
        visited.insert(alias_id.as_str());
        let mut cur = target.as_str();
        loop {
            if let Some(&rgba) = colors.get(cur) {
                resolved_aliases.push((alias_id.clone(), rgba));
                break;
            }
            if let Some(next) = color_aliases.get(cur) {
                if !visited.insert(next.as_str()) {
                    eprintln!(
                        "[map] parse_colors_xml: cycle detected resolving color alias \"{alias_id}\""
                    );
                    break;
                }
                cur = next.as_str();
            } else {
                break;
            }
        }
    }
    for (id, rgba) in resolved_aliases {
        colors.insert(id, rgba);
    }

    (colors, mappings)
}

/// Resolve a faction's color/mapping id to its RGBA.
///
/// Looks up `mapping_id` (case-insensitively) through `mappings` (following
/// chained mappings safely with cycle detection) and falls back to direct
/// lookup in `colors` when no `<mapping>` entry exists (e.g. `<color ref="rebel_red"/>`).
pub fn resolve_faction_color(
    mapping_id: &str,
    colors: &HashMap<String, [u8; 4]>,
    mappings: &HashMap<String, String>,
) -> Option<[u8; 4]> {
    let mut cur = mapping_id.trim().to_string();
    if cur.is_empty() {
        return None;
    }

    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(cur.to_lowercase());

    loop {
        let next_opt = mappings
            .get(&cur)
            .or_else(|| mappings.get(&cur.to_lowercase()));
        match next_opt {
            Some(next) => {
                if let Some(&rgba) = colors
                    .get(next)
                    .or_else(|| colors.get(&next.to_lowercase()))
                {
                    return Some(rgba);
                }
                let next_lower = next.to_lowercase();
                if !visited.insert(next_lower) {
                    return None;
                }
                cur = next.clone();
            }
            None => {
                // Direct lookup in `colors` (no mapping entry required).
                return colors
                    .get(&cur)
                    .or_else(|| colors.get(&cur.to_lowercase()))
                    .copied();
            }
        }
    }
}

fn attr_str(e: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes()
        .filter_map(Result::ok)
        .find(|a| a.key.as_ref() == name)
        .map(|a| {
            quick_xml::escape::unescape(a.value.as_ref())
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| a.value.into_owned())
        })
}

fn attr_u8(e: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<u8> {
    attr_str(e, name)?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_factions() -> String {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/factions_mini.xml"),
        )
        .unwrap()
    }

    #[test]
    fn parse_factions_extracts_id_and_name_textref() {
        let map = parse_factions_xml(&fixture_factions());
        assert_eq!(map.len(), 2);
        let argon = map.get("argon").expect("argon present");
        assert_eq!(argon.name_textref, (20203, 201));
        assert_eq!(argon.short_name_textref, Some((20203, 203)));
        assert_eq!(argon.name_raw, "{20203,201}");
        assert_eq!(argon.shortname_raw, "{20203,203}");
        assert_eq!(argon.color_ref, None);
        assert_eq!(argon.color_mapping, "faction_argon");

        let teladi = map.get("teladi").expect("teladi present");
        assert_eq!(teladi.name_textref, (20203, 1801));
        assert_eq!(teladi.short_name_textref, None);
        assert_eq!(teladi.name_raw, "{20203,1801}");
        assert_eq!(teladi.shortname_raw, "");
        assert_eq!(teladi.color_ref, None);
        assert_eq!(teladi.color_mapping, "faction_teladi");
    }

    #[test]
    fn parse_factions_accepts_literal_composite_and_explicit_color_ref() {
        let xml = r#"<factions>
  <faction id="Rebels" name="Rebel Alliance" shortname="REB">
    <color ref="Rebel_Red" />
  </faction>
  <faction id="composite" name="{99999,1} {99999,2}" shortname="{99999,3}">
    <color ref="Faction_Composite"></color>
  </faction>
  <faction id="default_color" name="Free Traders"/>
</factions>"#;
        let map = parse_factions_xml(xml);
        assert_eq!(map.len(), 3);

        let rebels = &map["rebels"];
        assert_eq!(rebels.name_raw, "Rebel Alliance");
        assert_eq!(rebels.shortname_raw, "REB");
        assert_eq!(rebels.name_textref, (0, 0));
        assert_eq!(rebels.short_name_textref, None);
        assert_eq!(rebels.color_ref.as_deref(), Some("rebel_red"));
        assert_eq!(rebels.color_mapping, "rebel_red");

        let comp = &map["composite"];
        assert_eq!(comp.name_raw, "{99999,1} {99999,2}");
        assert_eq!(comp.name_textref, (0, 0));
        assert_eq!(comp.short_name_textref, Some((99999, 3)));
        assert_eq!(comp.color_ref.as_deref(), Some("faction_composite"));
        assert_eq!(comp.color_mapping, "faction_composite");

        let def_c = &map["default_color"];
        assert_eq!(def_c.color_ref, None);
        assert_eq!(def_c.color_mapping, "faction_default_color");
    }

    fn fixture_colors() -> String {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/colors_mini.xml"),
        )
        .unwrap()
    }

    #[test]
    fn parse_colors_resolves_mapping_chain() {
        let (colors, mappings) = parse_colors_xml(&fixture_colors());
        assert_eq!(colors.get("azure_dark"), Some(&[40, 100, 180, 220]));
        assert_eq!(
            mappings.get("faction_argon"),
            Some(&"azure_dark".to_string())
        );

        let resolved = resolve_faction_color("faction_argon", &colors, &mappings);
        assert_eq!(resolved, Some([40, 100, 180, 220]));

        let missing = resolve_faction_color("faction_unknown", &colors, &mappings);
        assert_eq!(missing, None);
    }

    #[test]
    fn parse_colors_lowercases_resolves_aliases_and_detects_cycles() {
        let xml = r#"<colormap>
  <colors>
    <color id="Base_Blue" r="10" g="20" b="200" a="255"/>
    <color id="Alias_One" ref="BASE_BLUE"/>
    <color id="Alias_Two" ref="alias_one"/>
    <color id="Cycle_A" ref="Cycle_B"/>
    <color id="Cycle_B" ref="Cycle_A"/>
    <color id="Dangling" ref="Does_Not_Exist"/>
  </colors>
  <mappings>
    <mapping id="Faction_Mod" ref="ALIAS_TWO"/>
  </mappings>
</colormap>"#;
        let (colors, mappings) = parse_colors_xml(xml);
        assert_eq!(colors.get("base_blue"), Some(&[10, 20, 200, 255]));
        assert_eq!(colors.get("alias_one"), Some(&[10, 20, 200, 255]));
        assert_eq!(colors.get("alias_two"), Some(&[10, 20, 200, 255]));
        // Cycles and dangling aliases must NOT synthesize `[0, 0, 0, 255]`.
        assert_eq!(colors.get("cycle_a"), None);
        assert_eq!(colors.get("cycle_b"), None);
        assert_eq!(colors.get("dangling"), None);

        // Mapping lookup (case-insensitive) resolves through alias chain.
        assert_eq!(
            resolve_faction_color("Faction_Mod", &colors, &mappings),
            Some([10, 20, 200, 255])
        );
        // Direct color lookup works even without a `<mapping>` entry.
        assert_eq!(
            resolve_faction_color("Alias_Two", &colors, &mappings),
            Some([10, 20, 200, 255])
        );
        assert_eq!(
            resolve_faction_color("base_blue", &colors, &mappings),
            Some([10, 20, 200, 255])
        );
    }

    #[test]
    fn resolve_faction_color_handles_dangling_mapping() {
        let mut colors: HashMap<String, [u8; 4]> = HashMap::new();
        colors.insert("real_color".into(), [1, 2, 3, 4]);
        let mut mappings: HashMap<String, String> = HashMap::new();
        mappings.insert("faction_x".into(), "missing_color".into());

        assert_eq!(resolve_faction_color("faction_x", &colors, &mappings), None);
    }

    #[test]
    fn resolve_faction_color_handles_cyclic_mappings() {
        let colors: HashMap<String, [u8; 4]> = HashMap::new();
        let mut mappings: HashMap<String, String> = HashMap::new();
        mappings.insert("a".into(), "b".into());
        mappings.insert("b".into(), "a".into());
        assert_eq!(resolve_faction_color("a", &colors, &mappings), None);
    }
}

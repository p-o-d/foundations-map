//! Parses `index/macros.xml` (and DLC / mod overlays & `<diff>` patches) into a
//! macro-name → VFS-path index supporting exact names and X4 prefix wildcards.

use std::collections::{HashMap, HashSet};

use quick_xml::Reader;
use quick_xml::events::Event;

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// Mod-safe macro index supporting exact entries, X4 wildcard entries
/// (`name="mod_ship_*"`), `<diff>`-merged overlays, and preserved
/// `extensions/<mod>/...` provenance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MacroIndex {
    /// Exact lowercased macro name → normalized VFS path (with `.xml`,
    /// forward slashes, lowercase, preserving `extensions/<mod>/...`).
    exact: HashMap<String, String>,
    /// Wildcard `(pattern_lowercase, normalized_path)` entries sorted by
    /// decreasing specificity (longest literal character count first, then
    /// lexicographically) so more specific prefixes win over broader ones.
    wildcards: Vec<(String, String)>,
}

impl MacroIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse an `index/macros.xml` document into a `MacroIndex`, preserving
    /// `extensions/<mod>/...` provenance and capturing wildcard entries.
    pub fn parse(xml: &[u8]) -> Self {
        Self::parse_with_origin(xml, None)
    }

    /// Parse an `index/macros.xml` document with optional extension provenance.
    ///
    /// - Preserves any `extensions/<mod>/...` prefix already present in `value`.
    /// - If `extension_origin` is `Some(ext)` and a `value` does NOT start with
    ///   `extensions/` (and is not empty), it is kept as-is unless `qualify_relative`
    ///   semantics are needed; wait — in X4, `index/macros.xml` values are
    ///   relative to the game root (so DLCs/mods write `extensions/<mod>/...`
    ///   for their own assets and `assets/...` for vanilla paths). Preserving
    ///   `extensions/<mod>/...` without stripping prevents cross-mod collisions.
    pub fn parse_with_origin(xml: &[u8], _extension_origin: Option<&str>) -> Self {
        let mut idx = Self::new();
        idx.parse_into(xml);
        idx
    }

    /// Build a `MacroIndex` from a base `index/macros.xml` and an ordered list
    /// of extension overlays (each either an RFC 5261 `<diff>` patch or a
    /// standalone `<index>` overlay).
    pub fn from_layers(base_xml: &[u8], overlays: &[&[u8]]) -> Self {
        let mut diff_layers: Vec<&[u8]> = Vec::new();
        let mut standalone_overlays: Vec<&[u8]> = Vec::new();

        for &overlay in overlays {
            if crate::xml_diff::is_diff_document(overlay) {
                diff_layers.push(overlay);
            } else {
                standalone_overlays.push(overlay);
            }
        }

        let merged_xml = if diff_layers.is_empty() {
            base_xml.to_vec()
        } else {
            crate::xml_diff::apply_xml_diffs(base_xml, &diff_layers)
        };

        let mut index = Self::parse(&merged_xml);
        for overlay in standalone_overlays {
            index.parse_into(overlay);
        }
        index
    }

    /// Insert or overwrite a macro entry (exact or wildcard) after normalizing
    /// both `name` and `value`.
    pub fn insert(&mut self, name: &str, raw_value: &str) {
        let name_norm = name.trim().to_lowercase();
        if name_norm.is_empty() {
            return;
        }
        let Some(path) = normalize_macro_path(raw_value) else {
            return;
        };
        if name_norm.contains('*') {
            if let Some(existing) = self.wildcards.iter_mut().find(|(p, _)| p == &name_norm) {
                existing.1 = path;
            } else {
                self.wildcards.push((name_norm, path));
                self.sort_wildcards();
            }
        } else {
            self.exact.insert(name_norm, path);
        }
    }

    /// Remove an exact or wildcard entry by its pattern/name (case-insensitive).
    pub fn remove(&mut self, name: &str) {
        let name_norm = name.trim().to_lowercase();
        if name_norm.contains('*') {
            self.wildcards.retain(|(p, _)| p != &name_norm);
        } else {
            self.exact.remove(&name_norm);
        }
    }

    /// Merge another `MacroIndex` into `self` (entries in `other` win on key
    /// collision).
    pub fn merge(&mut self, other: MacroIndex) {
        for (k, v) in other.exact {
            self.exact.insert(k, v);
        }
        let mut changed = false;
        for (pat, val) in other.wildcards {
            if let Some(existing) = self.wildcards.iter_mut().find(|(p, _)| p == &pat) {
                existing.1 = val;
            } else {
                self.wildcards.push((pat, val));
                changed = true;
            }
        }
        if changed {
            self.sort_wildcards();
        }
    }

    /// Resolve a concrete macro name (case-insensitive) to its normalized VFS
    /// XML path. Exact entries take precedence over wildcards; among wildcards,
    /// the most specific pattern (longest literal portion) wins.
    pub fn resolve(&self, macro_name: &str) -> Option<&str> {
        let lower = macro_name.trim().to_lowercase();
        if let Some(path) = self.exact.get(&lower) {
            return Some(path.as_str());
        }
        for (pattern, path) in &self.wildcards {
            if matches_wildcard(pattern, &lower) {
                return Some(path.as_str());
            }
        }
        None
    }

    /// Exact (non-wildcard) entries map.
    pub fn exact_entries(&self) -> &HashMap<String, String> {
        &self.exact
    }

    /// Wildcard `(pattern, path)` entries ordered by decreasing specificity.
    pub fn wildcard_entries(&self) -> &[(String, String)] {
        &self.wildcards
    }

    /// Collect all distinct VFS XML paths referenced by exact and wildcard entries.
    pub fn all_paths(&self) -> HashSet<String> {
        let mut paths: HashSet<String> = self.exact.values().cloned().collect();
        for (_, p) in &self.wildcards {
            paths.insert(p.clone());
        }
        paths
    }

    /// Total number of entries (exact + wildcard).
    pub fn len(&self) -> usize {
        self.exact.len() + self.wildcards.len()
    }

    pub fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.wildcards.is_empty()
    }

    fn sort_wildcards(&mut self) {
        self.wildcards.sort_by(|(a, _), (b, _)| {
            let a_lit = a.bytes().filter(|&c| c != b'*').count();
            let b_lit = b.bytes().filter(|&c| c != b'*').count();
            b_lit.cmp(&a_lit).then_with(|| a.cmp(b))
        });
    }

    fn parse_into(&mut self, xml: &[u8]) {
        let input = xml.strip_prefix(UTF8_BOM).unwrap_or(xml);
        let mut reader = Reader::from_reader(input);
        reader.config_mut().trim_text(true);
        let mut buf = Vec::new();
        let mut in_remove_depth: u32 = 0;

        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) => match e.name().as_ref() {
                    "remove" => in_remove_depth += 1,
                    "entry" if in_remove_depth == 0 => {
                        if let Some((n, v)) = extract_entry_attrs(e) {
                            self.insert(&n, &v);
                        }
                    }
                    _ => {}
                },
                Ok(Event::Empty(ref e)) => {
                    if e.name().as_ref() == "entry"
                        && in_remove_depth == 0
                        && let Some((n, v)) = extract_entry_attrs(e)
                    {
                        self.insert(&n, &v);
                    }
                }
                Ok(Event::End(ref e)) => {
                    if e.name().as_ref() == "remove" {
                        in_remove_depth = in_remove_depth.saturating_sub(1);
                    }
                }
                Ok(Event::Eof) => break,
                Err(e) => {
                    eprintln!(
                        "[map] macro_index: XML parse error at byte {}: {e}",
                        reader.error_position()
                    );
                    break;
                }
                _ => {}
            }
            buf.clear();
        }
    }
}

/// Parse `index/macros.xml` with optional extension origin into a `MacroIndex`
/// preserving `extensions/<mod>/...` provenance and wildcard entries.
pub fn parse_macros_index_with_origin(xml: &[u8], origin: Option<&str>) -> MacroIndex {
    MacroIndex::parse_with_origin(xml, origin)
}

/// Parse `index/macros.xml`. Each `<entry name="X" value="path"/>` becomes
/// `("x".to_lowercase(), "path/with/forward/slashes.xml")`.
///
/// Backwards-compatible legacy API: strips leading `extensions/<dlc_name>/`
/// prefixes so direct `cat_reader::read_game_file` lookups work. For mod-safe
/// provenance and wildcard resolution, prefer [`MacroIndex`].
pub fn parse_macros_index(xml: &[u8]) -> HashMap<String, String> {
    let input = xml.strip_prefix(UTF8_BOM).unwrap_or(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, String> = HashMap::new();
    let mut buf = Vec::new();
    let mut in_remove_depth: u32 = 0;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "remove" => in_remove_depth += 1,
                "entry" if in_remove_depth == 0 => {
                    if let Some((n, v)) = extract_entry_attrs(e)
                        && let Some(norm) = normalize_macro_path(&v)
                    {
                        let stripped = strip_extensions_prefix(&norm).to_string();
                        out.insert(n.to_lowercase(), stripped);
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => {
                if e.name().as_ref() == "entry"
                    && in_remove_depth == 0
                    && let Some((n, v)) = extract_entry_attrs(e)
                    && let Some(norm) = normalize_macro_path(&v)
                {
                    let stripped = strip_extensions_prefix(&norm).to_string();
                    out.insert(n.to_lowercase(), stripped);
                }
            }
            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == "remove" {
                    in_remove_depth = in_remove_depth.saturating_sub(1);
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_macros_index: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
        buf.clear();
    }
    out
}

fn extract_entry_attrs(e: &quick_xml::events::BytesStart<'_>) -> Option<(String, String)> {
    let mut name: Option<String> = None;
    let mut value: Option<String> = None;
    for attr in e.attributes().flatten() {
        match attr.key.as_ref() {
            "name" => {
                let decoded = quick_xml::escape::unescape(attr.value.as_ref())
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| attr.value.into_owned());
                let trimmed = decoded.trim();
                if !trimmed.is_empty() {
                    name = Some(trimmed.to_string());
                }
            }
            "value" => {
                let decoded = quick_xml::escape::unescape(attr.value.as_ref())
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| attr.value.into_owned());
                let trimmed = decoded.trim();
                if !trimmed.is_empty() {
                    value = Some(trimmed.to_string());
                }
            }
            _ => {}
        }
    }
    Some((name?, value?))
}

/// Normalize a raw X4 macro path:
/// - Converts `\` to `/`.
/// - Trims whitespace and strips leading `/` or `./`.
/// - Lowercases the path.
/// - Strips an existing `.xml` suffix before appending `.xml` (never `foo.xml.xml`).
fn normalize_macro_path(raw: &str) -> Option<String> {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./").or_else(|| s.strip_prefix('/')) {
        s = rest.to_string();
    }
    // Collapse accidental duplicate slashes.
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    if s.is_empty() {
        return None;
    }
    let lower = s.to_lowercase();
    let stem = lower.strip_suffix(".xml").unwrap_or(&lower);
    if stem.is_empty() {
        return None;
    }
    Some(format!("{stem}.xml"))
}

/// Strip a leading `extensions/<mod_or_dlc>/` segment from `path` if present.
pub fn strip_extensions_prefix(path: &str) -> &str {
    let Some(rest) = path.strip_prefix("extensions/") else {
        return path;
    };
    match rest.find('/') {
        Some(next_slash) => &rest[next_slash + 1..],
        None => path,
    }
}

/// Match a lowercased wildcard pattern (with one or more `*`) against a
/// lowercased macro name.
fn matches_wildcard(pattern: &str, text: &str) -> bool {
    // Fast path for the overwhelmingly common X4 prefix wildcard `foo_*`.
    if let Some(prefix) = pattern.strip_suffix('*')
        && !prefix.contains('*')
    {
        return text.starts_with(prefix);
    }

    // General glob `*` matcher (two-pointer DP, O(N + M) for single/few `*`).
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_entries_and_normalises_paths() {
        let xml = br#"<?xml version="1.0" encoding="utf-8"?>
<index>
  <entry name="station_gen_factory_base_01_macro" value="assets\structures\macros\station_gen_factory_base_01_macro" />
  <entry name="ship_par_l_trans_container_03_a_macro" value="assets\units\size_l\macros\ship_par_l_trans_container_03_a_macro" />
  <entry name="MIXED_Case_Macro" value="assets\foo" />
</index>"#;
        let m = parse_macros_index(xml);
        assert_eq!(
            m.get("station_gen_factory_base_01_macro")
                .map(String::as_str),
            Some("assets/structures/macros/station_gen_factory_base_01_macro.xml")
        );
        assert_eq!(
            m.get("ship_par_l_trans_container_03_a_macro")
                .map(String::as_str),
            Some("assets/units/size_l/macros/ship_par_l_trans_container_03_a_macro.xml")
        );
        // Key is lowercased.
        assert_eq!(
            m.get("mixed_case_macro").map(String::as_str),
            Some("assets/foo.xml")
        );
        // Original case not present.
        assert!(!m.contains_key("MIXED_Case_Macro"));
    }

    #[test]
    fn strips_extensions_dlc_prefix_so_cat_lookup_works() {
        let xml = br#"<index>
  <entry name="ship_spl_s_scout_01_a_macro" value="extensions\ego_dlc_split\assets\units\size_s\macros\ship_spl_s_scout_01_a_macro" />
  <entry name="ship_arg_l_destroyer_01_a_macro" value="assets\units\size_l\macros\ship_arg_l_destroyer_01_a_macro" />
  <entry name="weirdly_namespaced_macro" value="extensions\ego_dlc_terran\some\other\path" />
</index>"#;
        let m = parse_macros_index(xml);
        assert_eq!(
            m.get("ship_spl_s_scout_01_a_macro").map(String::as_str),
            Some("assets/units/size_s/macros/ship_spl_s_scout_01_a_macro.xml")
        );
        assert_eq!(
            m.get("ship_arg_l_destroyer_01_a_macro").map(String::as_str),
            Some("assets/units/size_l/macros/ship_arg_l_destroyer_01_a_macro.xml")
        );
        assert_eq!(
            m.get("weirdly_namespaced_macro").map(String::as_str),
            Some("some/other/path.xml")
        );
    }

    #[test]
    fn missing_attrs_skipped() {
        let xml = br#"<index>
  <entry name="only_name"/>
  <entry value="only_value"/>
  <entry name="both" value="path"/>
</index>"#;
        let m = parse_macros_index(xml);
        assert_eq!(m.len(), 1);
        assert_eq!(m.get("both").map(String::as_str), Some("path.xml"));
    }

    #[test]
    fn strips_existing_xml_suffix_and_lowercases_paths() {
        let xml = br#"<index>
  <entry name="ship_a" value="Assets\Units\Ship_A.XML" />
  <entry name="ship_b" value="extensions\MyMod\Assets\Ship_B.xml" />
  <entry name="ship_c" value="/assets/units/ship_c" />
</index>"#;
        let idx = MacroIndex::parse(xml);
        assert_eq!(idx.resolve("ship_a"), Some("assets/units/ship_a.xml"));
        assert_eq!(
            idx.resolve("SHIP_B"),
            Some("extensions/mymod/assets/ship_b.xml")
        );
        assert_eq!(idx.resolve("ship_c"), Some("assets/units/ship_c.xml"));

        // Legacy function also avoids `.xml.xml` and lowercases paths.
        let legacy = parse_macros_index(xml);
        assert_eq!(
            legacy.get("ship_a").map(String::as_str),
            Some("assets/units/ship_a.xml")
        );
        assert_eq!(
            legacy.get("ship_b").map(String::as_str),
            Some("assets/ship_b.xml")
        );
    }

    #[test]
    fn macro_index_preserves_extensions_provenance_and_resolves_wildcards() {
        let xml = br#"<index>
  <entry name="mod_ship_*" value="extensions\star_wars\assets\units\mod_ships" />
  <entry name="mod_ship_xl_*" value="extensions\star_wars\assets\units\mod_capitals" />
  <entry name="mod_ship_xl_isd_macro" value="extensions\star_wars\assets\units\isd_override" />
  <entry name="cluster_*_sector*_macro" value="extensions\my_map\maps\sectors" />
</index>"#;
        let idx = MacroIndex::parse(xml);
        // Exact entry beats all wildcards.
        assert_eq!(
            idx.resolve("MOD_SHIP_XL_ISD_MACRO"),
            Some("extensions/star_wars/assets/units/isd_override.xml")
        );
        // More specific prefix wildcard (`mod_ship_xl_*`) beats broader (`mod_ship_*`).
        assert_eq!(
            idx.resolve("mod_ship_xl_venator_macro"),
            Some("extensions/star_wars/assets/units/mod_capitals.xml")
        );
        // Broader prefix wildcard matches remaining `mod_ship_*`.
        assert_eq!(
            idx.resolve("mod_ship_s_xwing_macro"),
            Some("extensions/star_wars/assets/units/mod_ships.xml")
        );
        // Multi-star wildcard matches too.
        assert_eq!(
            idx.resolve("Cluster_99_Sector001_macro"),
            Some("extensions/my_map/maps/sectors.xml")
        );
        // Unmatched name returns None.
        assert_eq!(idx.resolve("other_ship_macro"), None);
    }

    #[test]
    fn macro_index_from_layers_applies_diffs_add_replace_remove() {
        let base = br#"<index>
  <entry name="ship_old_macro" value="assets\units\ship_old" />
  <entry name="ship_replace_macro" value="assets\units\ship_v1" />
</index>"#;
        let diff = br#"<diff>
  <remove sel="/index/entry[@name='ship_old_macro']"/>
  <replace sel="/index/entry[@name='ship_replace_macro']/@value">extensions\mod_a\assets\units\ship_v2</replace>
  <add sel="/index">
    <entry name="mod_a_*" value="extensions\mod_a\assets\units\bundle.xml"/>
  </add>
</diff>"#;
        let idx = MacroIndex::from_layers(base, &[diff]);
        assert_eq!(idx.resolve("ship_old_macro"), None);
        assert_eq!(
            idx.resolve("ship_replace_macro"),
            Some("extensions/mod_a/assets/units/ship_v2.xml")
        );
        assert_eq!(
            idx.resolve("mod_a_fighter_01_macro"),
            Some("extensions/mod_a/assets/units/bundle.xml")
        );
    }
}

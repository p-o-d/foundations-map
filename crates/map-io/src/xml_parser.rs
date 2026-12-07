use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use glam::{Vec2, Vec3};
use quick_xml::Reader;
use quick_xml::events::Event;
use rayon::prelude::*;

use map_domain::ids::{ClusterId, FactionId, ObjectId, SectorId};
use map_domain::objects::{StaticObject, StaticObjectKind};
use map_domain::resources::{ResourceTier, SectorResource};
use map_domain::universe::{
    Cluster, Connection, GateConnectionLink, GateType, Sector, ShipRole, StorageSpec, Universe,
    WareGroupMeta, WarePrice,
};

use crate::vfs::{VfsIndex, VfsLayerFile};

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

#[derive(Debug)]
pub enum ParseError {
    Io(std::io::Error),
    Xml(quick_xml::Error),
    MissingAttribute(String),
}

impl From<std::io::Error> for ParseError {
    fn from(e: std::io::Error) -> Self {
        ParseError::Io(e)
    }
}

impl From<quick_xml::Error> for ParseError {
    fn from(e: quick_xml::Error) -> Self {
        ParseError::Xml(e)
    }
}

fn strip_bom_str(s: &str) -> &str {
    s.strip_prefix('\u{FEFF}').unwrap_or(s)
}

fn strip_bom_bytes(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes)
}

fn attr_value(e: &quick_xml::events::BytesStart, name: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == name {
            return Some(
                quick_xml::escape::unescape(attr.value.as_ref())
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| attr.value.into_owned()),
            );
        }
    }
    None
}

fn parse_finite_f32(val: Option<String>, default: f32) -> f32 {
    val.and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn resolve_xml_general_ref(name: &str) -> Option<String> {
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

/// Optional overrides for loading a modded X4 galaxy.
#[derive(Debug, Clone, Default)]
pub struct GalaxyLoadOptions<'a> {
    /// X4 user profile directory (sibling of `save/`), used to read
    /// `<profile>/content.xml` and `<profile>/extensions/`.
    pub profile_dir: Option<&'a Path>,
    /// Optional extension ID allowlist (e.g. from a loaded save's `<info><patches>`).
    pub active_extensions: Option<&'a [String]>,
    /// Optional target galaxy macro (e.g. from a save's `<universe><component class="galaxy" macro="..."/>`).
    pub galaxy_macro: Option<&'a str>,
}

/// Merge a VFS path's ordered layer stack (`base/subst` + active extension
/// overlays) into resolved XML documents in load order:
///
/// - When a base/subst copy exists, all `<diff>` extension overlays are applied
///   to it in load order via [`crate::xml_diff::apply_xml_diffs`], while any
///   standalone non-diff extension XML files are preserved in load order.
/// - When no base copy exists (e.g. a mod's own `maps/mod/clusters.xml` or
///   `t/0001.xml`), the first standalone non-diff document receives any
///   subsequent `<diff>` overlays and any additional standalone documents are
///   retained in load order.
pub fn load_merged_xml_layers(layers: &[VfsLayerFile]) -> Vec<Vec<u8>> {
    if layers.is_empty() {
        return Vec::new();
    }

    let primary_idx = if layers[0].is_base() {
        Some(0)
    } else {
        layers
            .iter()
            .position(|l| !crate::xml_diff::is_diff_document(&l.data))
    };

    let Some(p_idx) = primary_idx else {
        // Only `<diff>` layers exist with no base/standalone document.
        return layers.iter().map(|l| l.data.clone()).collect();
    };

    let mut diffs: Vec<&[u8]> = Vec::new();
    let mut standalones: Vec<&[u8]> = Vec::new();

    for (idx, layer) in layers.iter().enumerate() {
        if idx == p_idx {
            continue;
        }
        if crate::xml_diff::is_diff_document(&layer.data) {
            diffs.push(layer.data.as_slice());
        } else {
            standalones.push(layer.data.as_slice());
        }
    }

    let merged_primary = if diffs.is_empty() {
        layers[p_idx].data.clone()
    } else {
        crate::xml_diff::apply_xml_diffs(&layers[p_idx].data, &diffs)
    };

    let mut out = Vec::with_capacity(1 + standalones.len());
    out.push(merged_primary);
    for doc in standalones {
        out.push(doc.to_vec());
    }
    out
}

/// Enumerate available locale IDs from VFS metadata (`t/*.xml`, ZERO `.dat` I/O).
fn list_available_locales_from_vfs(vfs: &VfsIndex) -> Vec<u32> {
    let paths = vfs.list_paths_matching("t/", ".xml");
    let mut primary: Vec<u32> = Vec::new();
    let mut fallback: Vec<u32> = Vec::new();

    for path in &paths {
        if let Some(rest) = path.strip_prefix("t/0001-l")
            && let Some(num) = rest.strip_suffix(".xml")
            && !num.is_empty()
            && num.bytes().all(|b| b.is_ascii_digit())
            && let Ok(id) = num.parse::<u32>()
            && !primary.contains(&id)
        {
            primary.push(id);
        }
        if let Some(Some(id)) = classify_translation_path(path)
            && !fallback.contains(&id)
        {
            fallback.push(id);
        }
    }

    let mut ids = if !primary.is_empty() {
        primary
    } else {
        fallback
    };
    ids.sort_unstable();
    ids
}

/// Classify a normalized VFS path under `t/*.xml`:
/// - `Some(None)` -> language-neutral file (`t/0001.xml`, `t/9999.xml`)
/// - `Some(Some(lang_id))` -> locale-specific file (`t/0001-l044.xml`, `t/0001-l049.xml`)
/// - `None` -> not a direct `t/*.xml` file
fn classify_translation_path(path: &str) -> Option<Option<u32>> {
    let rel = path.strip_prefix("t/")?;
    if rel.contains('/') {
        return None;
    }
    let stem = rel.strip_suffix(".xml")?;
    if stem.is_empty() {
        return None;
    }
    if let Some((prefix, lang_digits)) = stem.rsplit_once("-l")
        && !prefix.is_empty()
        && !lang_digits.is_empty()
        && lang_digits.bytes().all(|b| b.is_ascii_digit())
        && let Ok(lang_id) = lang_digits.parse::<u32>()
    {
        return Some(Some(lang_id));
    }
    Some(None)
}

/// Load and merge ALL matching `t/*.xml` files across base + active extensions
/// in X4 precedence (last-wins per `(page_id, text_id)`):
/// 1. Language-neutral `t/NNNN.xml` (base -> extensions)
/// 2. English fallback `t/NNNN-l044.xml` (base -> extensions, when `locale != 44`)
/// 3. Active locale `t/NNNN-l{:03}.xml` (base -> extensions)
fn load_translations_from_vfs(vfs: &VfsIndex, locale: u32) -> HashMap<(u32, u32), String> {
    // Metadata-only path scan first (ZERO `.dat` I/O), filtering strictly to
    // neutral + English fallback + active locale so we skip the other ~11 languages.
    let mut neutral_paths: Vec<String> = Vec::new();
    let mut english_paths: Vec<String> = Vec::new();
    let mut active_paths: Vec<String> = Vec::new();
    let mut wanted: HashSet<String> = HashSet::new();

    for path in vfs.list_paths_matching("t/", ".xml") {
        match classify_translation_path(&path) {
            Some(None) => {
                wanted.insert(path.clone());
                neutral_paths.push(path);
            }
            Some(Some(lang)) if lang == locale => {
                wanted.insert(path.clone());
                active_paths.push(path);
            }
            Some(Some(44)) if locale != 44 => {
                wanted.insert(path.clone());
                english_paths.push(path);
            }
            _ => {}
        }
    }

    if wanted.is_empty() {
        return HashMap::new();
    }

    let t_files = vfs.read_files_with_layers(&wanted);
    // Merge diff layers per translation path in parallel.
    let merged_by_path: HashMap<String, Vec<Vec<u8>>> = t_files
        .into_par_iter()
        .map(|(path, layers)| (path, load_merged_xml_layers(&layers)))
        .collect();

    let mut translations: HashMap<(u32, u32), String> = HashMap::with_capacity(65_536);
    for bucket in [neutral_paths, english_paths, active_paths] {
        for path in bucket {
            if let Some(docs) = merged_by_path.get(&path) {
                for doc in docs {
                    let text = String::from_utf8_lossy(doc);
                    parse_translations_xml_into(&text, &mut translations);
                }
            }
        }
    }
    translations
}

fn build_macro_index_from_layers(layers: &[VfsLayerFile]) -> crate::macro_index::MacroIndex {
    if layers.is_empty() {
        return crate::macro_index::MacroIndex::new();
    }

    let primary_idx = if layers[0].is_base() {
        Some(0)
    } else {
        layers
            .iter()
            .position(|l| !crate::xml_diff::is_diff_document(&l.data))
    };

    if let Some(p_idx) = primary_idx {
        let overlays: Vec<&[u8]> = layers
            .iter()
            .enumerate()
            .filter_map(|(i, l)| (i != p_idx).then_some(l.data.as_slice()))
            .collect();
        crate::macro_index::MacroIndex::from_layers(&layers[p_idx].data, &overlays)
    } else {
        let mut idx = crate::macro_index::MacroIndex::new();
        for layer in layers {
            idx.merge(crate::macro_index::MacroIndex::parse(&layer.data));
        }
        idx
    }
}

/// Filter out known non-entity folders when fetching macro XML files from
/// `MacroIndex` so custom mod directories (e.g. `assets/ships/`,
/// `extensions/<mod>/assets/...`, `custom_ships/...`) are loaded cleanly
/// without spending time on FX/weapons/engines/UI/scripts.
fn should_load_macro_file(path: &str) -> bool {
    let rel = crate::macro_index::strip_extensions_prefix(path);
    // Load shield generator macros (for shield capacity bars) while still
    // skipping turrets, engines, weapons, and non-shield surface elements.
    if rel.starts_with("assets/props/surfaceelements/") {
        return rel.contains("shield");
    }
    // Load satellite and lasertower macros for localized names, hull stats, and ShipRole.
    if rel.starts_with("assets/props/weaponsystems/")
        || rel.starts_with("assets/props/weapon_systems/")
    {
        return rel.contains("satellite") || rel.contains("lasertower");
    }
    const SKIP_PREFIXES: &[&str] = &[
        "maps/",
        "assets/fx/",
        "assets/props/weaponsystems/",
        "assets/props/weapon_systems/",
        "assets/props/engines/",
        "assets/interiors/",
        "assets/characters/",
        "assets/textures/",
        "assets/audio/",
        "assets/ui/",
        "libraries/",
        "md/",
        "aiscripts/",
        "t/",
    ];
    !SKIP_PREFIXES.iter().any(|p| rel.starts_with(p))
}

#[derive(Debug, Default)]
struct MapDocInfo {
    path: String,
    text: String,
    galaxy_macros: Vec<String>,
    has_cluster: bool,
    has_sector: bool,
    has_zone: bool,
    has_sechighway: bool,
    has_region: bool,
    is_raw_diff: bool,
}

/// Fast single-pass streaming content classifier for a merged map XML document.
fn classify_map_doc(path: String, text: String) -> MapDocInfo {
    let mut info = MapDocInfo {
        path,
        is_raw_diff: false,
        ..Default::default()
    };
    let input = strip_bom_str(&text);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut saw_root = false;

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let tag = e.name();
                let name = tag.as_ref();
                if !saw_root {
                    saw_root = true;
                    if name == "diff" {
                        info.is_raw_diff = true;
                    }
                }
                match name {
                    "macro" => match attr_value(e, "class").as_deref() {
                        Some("galaxy") => {
                            if let Some(mname) = attr_value(e, "name") {
                                let lc = mname.trim().to_lowercase();
                                if !lc.is_empty() && !info.galaxy_macros.contains(&lc) {
                                    info.galaxy_macros.push(lc);
                                }
                            }
                        }
                        Some("cluster") => info.has_cluster = true,
                        Some("sector") => info.has_sector = true,
                        Some("zone") => info.has_zone = true,
                        Some("highway") => info.has_sechighway = true,
                        Some("region") => info.has_region = true,
                        _ => {}
                    },
                    "connection" => match attr_value(e, "ref").as_deref() {
                        Some("sectors") => info.has_cluster = true,
                        Some("zones") => info.has_sector = true,
                        Some("sechighways") => info.has_sechighway = true,
                        Some("regions") => info.has_region = true,
                        _ => {}
                    },
                    "region" => info.has_region = true,
                    _ => {}
                }
            }
            Err(e) => {
                eprintln!(
                    "[map] classify_map_doc({}): XML error at byte {}: {e}",
                    info.path,
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }

    info.text = text;
    info
}

/// Authoritative connection-graph lookup tables constructed while parsing
/// `galaxy.xml` -> `clusters.xml` -> `sectors.xml`.
#[derive(Debug, Default)]
struct UniverseGraph {
    /// `cluster_conn_lc` -> `cluster_macro_lc`
    cluster_conn_to_macro: HashMap<String, String>,
    /// `(cluster_macro_lc, sector_conn_lc)` -> `sector_macro_lc`
    sector_conn_to_macro: HashMap<(String, String), String>,
    /// `(sector_macro_lc, zone_conn_lc)` -> `zone_macro_lc`
    zone_conn_to_macro: HashMap<(String, String), String>,
    /// `zone_macro_lc` -> `sector_macro_lc`
    zone_to_sector: HashMap<String, String>,
    /// Active sector macros (lowercase) reachable from the active galaxy macro.
    active_sectors: HashSet<String>,
}

impl UniverseGraph {
    /// Resolve a `galaxy.xml` `<connection ref="destination" path="..."/>` path
    /// into `(sector_macro_lc, gate_conn_lc)` using authoritative connection
    /// graph tables first, falling back to the legacy `Cluster_*_Sector*` helper.
    fn resolve_galaxy_gate_path(&self, path: &str) -> Option<(String, String)> {
        let segs: Vec<String> = path
            .split('/')
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "..")
            .map(str::to_lowercase)
            .collect();
        if segs.len() < 2 {
            return parse_galaxy_gate_path(path);
        }
        let gate_conn = segs.last()?.clone();
        if gate_conn.is_empty() {
            return None;
        }

        // 1. Exact 4-segment lookup: `<cluster_conn>/<sector_conn>/<zone_conn>/<gate_conn>`.
        if segs.len() >= 4 {
            let c_conn = &segs[segs.len() - 4];
            let s_conn = &segs[segs.len() - 3];
            let z_conn = &segs[segs.len() - 2];

            if let Some(cluster_macro) = self.cluster_conn_to_macro.get(c_conn)
                && let Some(sector_macro) = self
                    .sector_conn_to_macro
                    .get(&(cluster_macro.clone(), s_conn.clone()))
            {
                return Some((sector_macro.clone(), gate_conn));
            }
            // Zone-connection fallback when cluster/sector connection wasn't matched.
            if let Some(sec) = self.lookup_sector_by_zone_conn(z_conn) {
                return Some((sec, gate_conn));
            }
        }

        // 2. 3-segment relative lookup: `<sector_conn>/<zone_conn>/<gate_conn>`.
        if segs.len() >= 3 {
            let s_conn = &segs[segs.len() - 3];
            let z_conn = &segs[segs.len() - 2];
            if let Some(sec) = self.lookup_unique_sector_by_conn(s_conn) {
                return Some((sec, gate_conn));
            }
            if let Some(sec) = self.lookup_sector_by_zone_conn(z_conn) {
                return Some((sec, gate_conn));
            }
        }

        // 3. Direct check for any segment matching a known zone macro or sector macro.
        for seg in segs[..segs.len() - 1].iter().rev() {
            if let Some(sec) = self.zone_to_sector.get(seg) {
                return Some((sec.clone(), gate_conn));
            }
            if let Some(stem) = seg.strip_suffix("_connection") {
                let candidate_zone = format!("{stem}_macro");
                if let Some(sec) = self.zone_to_sector.get(&candidate_zone) {
                    return Some((sec.clone(), gate_conn));
                }
                if self.active_sectors.contains(&candidate_zone) {
                    return Some((candidate_zone, gate_conn));
                }
            }
            if self.active_sectors.contains(seg) {
                return Some((seg.clone(), gate_conn));
            }
        }

        // 4. Legacy Egosoft naming fallback.
        parse_galaxy_gate_path(path)
    }

    fn lookup_unique_sector_by_conn(&self, s_conn: &str) -> Option<String> {
        let mut found: Option<&String> = None;
        for ((_, sc), sec) in &self.sector_conn_to_macro {
            if sc == s_conn {
                if found.is_some() && found != Some(sec) {
                    return None;
                }
                found = Some(sec);
            }
        }
        found.cloned()
    }

    fn lookup_sector_by_zone_conn(&self, z_conn: &str) -> Option<String> {
        let mut found: Option<&String> = None;
        for (sec, zc) in self.zone_conn_to_macro.keys() {
            if zc == z_conn {
                if found.is_some() && found != Some(sec) {
                    return None;
                }
                found = Some(sec);
            }
        }
        found.cloned()
    }

    fn resolve_zone_sector(&self, zone_name: &str) -> Option<String> {
        let lc = zone_name.trim().to_lowercase();
        if let Some(sec) = self.zone_to_sector.get(&lc) {
            return Some(sec.clone());
        }
        zone_name_to_sector_macro(zone_name)
            .map(|s| s.to_lowercase())
            .or_else(|| zone_macro_to_sector_lower(&lc))
    }
}

/// Parse galaxy from real X4 game directory using VFS (base + extensions).
pub fn parse_galaxy_from_game(game_dir: &Path, locale: u32) -> Result<Universe, ParseError> {
    parse_galaxy_from_game_with_options(game_dir, locale, &GalaxyLoadOptions::default())
}

/// Parse galaxy from X4 game directory with optional profile/mod/galaxy overrides.
pub fn parse_galaxy_from_game_with_options(
    game_dir: &Path,
    locale: u32,
    options: &GalaxyLoadOptions<'_>,
) -> Result<Universe, ParseError> {
    // 1. Build XML-only VfsIndex once for this load (metadata only, zero `.dat` I/O,
    //    parallel `.cat` indexing skipping non-XML binary assets).
    let vfs = VfsIndex::build_xml_only(game_dir, options.profile_dir, options.active_extensions);
    let active_extensions: Vec<String> = vfs
        .active_extensions()
        .iter()
        .map(|e| e.id.clone())
        .collect();
    let missing_extensions: Vec<String> = vfs.missing_extensions().to_vec();
    let available_locales = list_available_locales_from_vfs(&vfs);

    // 2. Load & merge translations (`t/*.xml`) in X4 precedence.
    let translations = load_translations_from_vfs(&vfs, locale);

    // 3. Batch-read all core library + index files in ONE parallel VFS pass.
    let lib_paths: HashSet<String> = [
        "index/macros.xml",
        "libraries/mapdefaults.xml",
        "libraries/wares.xml",
        "libraries/waregroups.xml",
        "libraries/jobs.xml",
        "libraries/factions.xml",
        "libraries/colors.xml",
        "libraries/god.xml",
        "libraries/resourceareas.xml",
        "libraries/region_definitions.xml",
        "libraries/parameters.xml",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let mut lib_files_raw = vfs.read_files_with_layers(&lib_paths);

    // 4. Build merged `MacroIndex` (with `<diff>` + wildcard + provenance support).
    let macro_index_layers = lib_files_raw.remove("index/macros.xml").unwrap_or_default();
    let macro_index = build_macro_index_from_layers(&macro_index_layers);
    drop(macro_index_layers);

    // Merge remaining library `<diff>` layers in parallel via Rayon.
    let merged_lib_files: HashMap<String, Vec<Vec<u8>>> = lib_files_raw
        .into_par_iter()
        .map(|(path, layers)| (path, load_merged_xml_layers(&layers)))
        .collect();

    // 5. Scan ALL `maps/**/*.xml` via VFS (not hardcoded to `xu_ep2_universe`),
    //    merge each path's `<diff>` layers and classify documents in parallel.
    let raw_map_files = vfs.read_all_matching("maps/", ".xml");
    let mut loaded_map_paths: HashSet<String> =
        raw_map_files.iter().map(|(p, _)| p.clone()).collect();
    let mut map_docs: Vec<MapDocInfo> = raw_map_files
        .into_par_iter()
        .flat_map(|(path, layers)| {
            load_merged_xml_layers(&layers)
                .into_iter()
                .map(move |doc_bytes| {
                    let text = String::from_utf8_lossy(&doc_bytes).into_owned();
                    classify_map_doc(path.clone(), text)
                })
                .collect::<Vec<_>>()
        })
        .collect();

    // If an explicit `options.galaxy_macro` resolves via `macro_index` to a path
    // outside `maps/`, load it too so custom map roots still work.
    if let Some(opt_gm) = options
        .galaxy_macro
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Some(resolved_path) = macro_index.resolve(opt_gm)
        && loaded_map_paths.insert(resolved_path.to_string())
    {
        let layers = vfs.read_layers(resolved_path);
        for doc_bytes in load_merged_xml_layers(&layers) {
            let text = String::from_utf8_lossy(&doc_bytes).into_owned();
            map_docs.push(classify_map_doc(resolved_path.to_string(), text));
        }
    }

    if map_docs.is_empty() && translations.is_empty() {
        return Err(ParseError::MissingAttribute(
            "No galaxy map or translation XML files found in game directory".to_string(),
        ));
    }

    // 6. Determine active galaxy macro (`options.galaxy_macro` -> `xu_ep2_universe_macro`
    //    in merged `index/macros.xml` -> first `class="galaxy"` macro in `maps/**/*.xml`).
    let mut all_galaxy_macros: Vec<String> = Vec::new();
    for doc in &map_docs {
        for gm in &doc.galaxy_macros {
            if !all_galaxy_macros.contains(gm) {
                all_galaxy_macros.push(gm.clone());
            }
        }
    }

    let active_galaxy_macro = if let Some(opt_g) = options
        .galaxy_macro
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        opt_g.to_lowercase()
    } else {
        const VANILLA_GALAXY: &str = "xu_ep2_universe_macro";
        let vanilla_in_maps = all_galaxy_macros.iter().any(|g| g == VANILLA_GALAXY);
        let vanilla_in_index = macro_index.resolve(VANILLA_GALAXY).is_some();

        if vanilla_in_maps && (vanilla_in_index || macro_index.is_empty()) {
            VANILLA_GALAXY.to_string()
        } else if let Some(indexed) = all_galaxy_macros
            .iter()
            .find(|g| macro_index.resolve(g).is_some())
        {
            indexed.clone()
        } else if let Some(first) = all_galaxy_macros.first() {
            first.clone()
        } else {
            VANILLA_GALAXY.to_string()
        }
    };

    eprintln!(
        "[map] Universe XML docs: {} (active galaxy: {}, extensions: {}, missing: {})",
        map_docs.len(),
        active_galaxy_macro,
        active_extensions.len(),
        missing_extensions.len(),
    );

    // 7. Level 1: Parse the active galaxy macro (clusters, positions, conn->macro, raw gate paths).
    let mut graph = UniverseGraph::default();
    let mut cluster_positions: HashMap<String, (f32, f32)> = HashMap::new();
    let mut cluster_orig_names: HashMap<String, String> = HashMap::new();
    let mut active_clusters: HashSet<String> = HashSet::new();
    let mut raw_galaxy_gate_links: Vec<(String, String)> = Vec::new();

    for doc in &map_docs {
        if doc.galaxy_macros.contains(&active_galaxy_macro)
            || (doc.is_raw_diff
                && (doc.text.to_lowercase().contains(&active_galaxy_macro)
                    || all_galaxy_macros.is_empty()))
        {
            let parsed = parse_galaxy_macro_xml(&doc.text, &active_galaxy_macro);
            for (cm_lc, (orig, pos)) in parsed.clusters {
                active_clusters.insert(cm_lc.clone());
                cluster_positions.insert(cm_lc.clone(), pos);
                cluster_orig_names.insert(cm_lc, orig);
            }
            graph
                .cluster_conn_to_macro
                .extend(parsed.cluster_conn_to_macro);
            raw_galaxy_gate_links.extend(parsed.raw_gate_links);
        }
    }

    if active_clusters.is_empty() {
        return Err(ParseError::MissingAttribute(format!(
            "No active clusters found for galaxy macro '{active_galaxy_macro}'"
        )));
    }

    // 8. Level 2: Parse active clusters -> sectors, authored (rx, rz), sector_conn_to_macro,
    //    sechighways, and region refs.
    let mut sector_placements: HashMap<String, (String, f32, f32)> = HashMap::new();
    let mut sector_orig_names: HashMap<String, String> = HashMap::new();
    let mut raw_sechighways: Vec<(String, String)> = Vec::new();
    let mut referenced_highway_macros: HashSet<String> = HashSet::new();
    let mut highway_macro_endpoints: HashMap<String, (String, String)> = HashMap::new();
    let mut cluster_region_refs: HashMap<String, Vec<String>> = HashMap::new();
    let mut region_macro_to_def: HashMap<String, String> = HashMap::new();

    for doc in &map_docs {
        if doc.has_cluster || doc.has_sechighway || doc.has_region || doc.is_raw_diff {
            let parsed = parse_clusters_xml_filtered(&doc.text, &active_clusters);
            for (sec_lc, (orig, cluster_lc, rx, rz)) in parsed.sectors {
                sector_placements.insert(sec_lc.clone(), (cluster_lc, rx, rz));
                sector_orig_names.insert(sec_lc, orig);
            }
            graph
                .sector_conn_to_macro
                .extend(parsed.sector_conn_to_macro);
            raw_sechighways.extend(parsed.sechighways);
            referenced_highway_macros.extend(parsed.referenced_highway_macros);
            highway_macro_endpoints.extend(parsed.highway_macro_endpoints);
            for (cl, refs) in parsed.cluster_region_refs {
                cluster_region_refs.entry(cl).or_default().extend(refs);
            }
            region_macro_to_def.extend(parsed.region_macro_to_def);
        }
    }
    for hw_macro in &referenced_highway_macros {
        if let Some(pair) = highway_macro_endpoints.get(hw_macro) {
            raw_sechighways.push(pair.clone());
        }
    }

    graph.active_sectors = sector_placements.keys().cloned().collect();

    // 9. Level 3: Parse active sectors -> zone_positions, zone_to_sector, zone_conn_to_macro,
    //    and sector zone list for superhighway objects & region refs.
    let mut zone_positions: HashMap<String, (f32, f32, f32)> = HashMap::new();
    let mut sector_zone_placements: HashMap<(String, String), (f32, f32, f32)> = HashMap::new();
    let mut sector_region_refs: HashMap<String, Vec<String>> = HashMap::new();

    for doc in &map_docs {
        if doc.has_sector || doc.has_region || doc.is_raw_diff {
            let parsed = parse_sectors_xml_filtered(&doc.text, &graph.active_sectors);
            for (sec_lc, zone_lc, zone_conn_lc, pos) in parsed.zones {
                zone_positions.insert(zone_lc.clone(), pos);
                graph.zone_to_sector.insert(zone_lc.clone(), sec_lc.clone());
                if !zone_conn_lc.is_empty() {
                    graph
                        .zone_conn_to_macro
                        .insert((sec_lc.clone(), zone_conn_lc), zone_lc.clone());
                }
                sector_zone_placements.insert((sec_lc, zone_lc), pos);
            }
            for (sec_lc, refs) in parsed.sector_region_refs {
                sector_region_refs.entry(sec_lc).or_default().extend(refs);
            }
            region_macro_to_def.extend(parsed.region_macro_to_def);
        }
    }
    eprintln!("[map] Zone positions: {}", zone_positions.len());

    // 10. Resources: parse `libraries/resourceareas.xml` + `libraries/region_definitions.xml`,
    //     then `libraries/mapdefaults.xml` (last-wins per sector dataset, zero duplication).
    let mut resource_area_defs: HashMap<String, Vec<(String, ResourceTier)>> = HashMap::new();
    if let Some(docs) = merged_lib_files.get("libraries/resourceareas.xml") {
        for doc in docs {
            let s = String::from_utf8_lossy(doc);
            for (id_lc, defs) in parse_resourceareas_library_xml(&s) {
                resource_area_defs.insert(id_lc, defs);
            }
        }
    }

    let mut region_defs: HashMap<String, Vec<(String, ResourceTier)>> = HashMap::new();
    if let Some(docs) = merged_lib_files.get("libraries/region_definitions.xml") {
        for doc in docs {
            let s = String::from_utf8_lossy(doc);
            for (id_lc, defs) in parse_region_definitions_xml(&s) {
                region_defs.insert(id_lc, defs);
            }
        }
    }

    let mut name_refs: HashMap<String, String> = HashMap::new();
    let mut resource_areas_by_macro: HashMap<String, Vec<SectorResource>> = HashMap::new();
    if let Some(docs) = merged_lib_files.get("libraries/mapdefaults.xml") {
        for doc in docs {
            let s = String::from_utf8_lossy(doc);
            for (macro_lc, raw_name) in parse_sector_name_refs_raw_xml(&s) {
                name_refs.insert(macro_lc, raw_name);
            }
            for (macro_lc, areas) in parse_resource_areas_xml_with_defs(&s, &resource_area_defs) {
                // Last-wins per sector dataset so `<diff>` / mod replacements never duplicate.
                resource_areas_by_macro.insert(macro_lc, areas);
            }
        }
    }

    // Fallback to `region_definitions.xml` yields for sectors without mapdefaults `<resourceareas>`.
    if !region_defs.is_empty() {
        for (sec_lc, (cluster_lc, _, _)) in &sector_placements {
            if resource_areas_by_macro
                .get(sec_lc)
                .is_some_and(|v| !v.is_empty())
            {
                continue;
            }
            let mut collected: Vec<SectorResource> = Vec::new();
            let refs_iter = sector_region_refs
                .get(sec_lc)
                .into_iter()
                .flatten()
                .chain(cluster_region_refs.get(cluster_lc).into_iter().flatten());
            for raw_ref in refs_iter {
                let def_key = region_macro_to_def
                    .get(raw_ref)
                    .map(String::as_str)
                    .unwrap_or(raw_ref.as_str());
                if let Some(entries) = region_defs.get(def_key) {
                    for (ware_lc, tier) in entries {
                        collected.push(SectorResource {
                            ware: ware_lc.clone(),
                            tier: *tier,
                            amount: 1,
                        });
                    }
                }
            }
            if !collected.is_empty() {
                resource_areas_by_macro.insert(sec_lc.clone(), collected);
            }
        }
    }

    // 11. Libraries with last-wins merging across merged base/diff/extension layers.
    let mut ware_names: HashMap<String, String> = HashMap::new();
    let mut ware_factory_names: HashMap<String, String> = HashMap::new();
    let mut ware_to_group: HashMap<String, String> = HashMap::new();
    let mut ware_prices: HashMap<String, WarePrice> = HashMap::new();
    let mut ware_volumes: HashMap<String, u64> = HashMap::new();
    if let Some(docs) = merged_lib_files.get("libraries/wares.xml") {
        for doc in docs {
            for (k, v) in parse_ware_names_xml(doc, &translations) {
                ware_names.insert(k, v);
            }
            for (k, v) in parse_ware_factory_names_xml(doc, &translations) {
                ware_factory_names.insert(k, v);
            }
            for (k, v) in parse_ware_to_group_xml(doc) {
                ware_to_group.insert(k, v);
            }
            for (k, v) in parse_ware_prices_xml(doc) {
                ware_prices.insert(k, v);
            }
            for (k, v) in parse_ware_volumes_xml(doc) {
                ware_volumes.insert(k, v);
            }
        }
    }
    let mut macro_build_value_cr: HashMap<String, u64> = HashMap::new();
    if let Some(docs) = merged_lib_files.get("libraries/wares.xml") {
        for doc in docs {
            for (k, v) in parse_macro_build_values_xml(doc, &ware_prices) {
                macro_build_value_cr.insert(k, v);
            }
        }
    }
    let mut scrap_hull_factors: HashMap<String, f32> = HashMap::new();
    if let Some(docs) = merged_lib_files.get("libraries/parameters.xml") {
        for doc in docs {
            for (k, v) in parse_scrap_hull_factors_xml(doc) {
                scrap_hull_factors.insert(k, v);
            }
        }
    }

    let mut ware_groups: HashMap<String, WareGroupMeta> = HashMap::new();
    if let Some(docs) = merged_lib_files.get("libraries/waregroups.xml") {
        for doc in docs {
            for (k, v) in parse_ware_groups_xml(doc, &translations) {
                ware_groups.insert(k, v);
            }
        }
    }
    eprintln!(
        "[map] Ware names: {}, prices: {}, factory names: {}, ware groups: {}",
        ware_names.len(),
        ware_prices.len(),
        ware_factory_names.len(),
        ware_groups.len()
    );

    let mut job_names: HashMap<String, String> = HashMap::new();
    if let Some(docs) = merged_lib_files.get("libraries/jobs.xml") {
        for doc in docs {
            for (k, v) in parse_jobs_xml(doc, &translations) {
                job_names.insert(k, v);
            }
        }
    }
    eprintln!("[map] Job names: {}", job_names.len());

    // 12. Diff-safe macro identifications & production module wares via `MacroIndex` + VFS.
    let t_macro_id = std::time::Instant::now();
    let wanted_macro_files: HashSet<String> = macro_index
        .all_paths()
        .into_iter()
        .filter(|path| should_load_macro_file(path))
        .collect();
    let macro_file_layers = vfs.read_files_with_layers(&wanted_macro_files);
    // Done reading from VFS — release index memory early to keep peak RSS low.
    drop(vfs);

    // Map each path to exact macro keys pointing to it (fallback for unnamed `<macro>`).
    let mut path_to_exact_macros: HashMap<String, Vec<String>> = HashMap::new();
    for (macro_name, path) in macro_index.exact_entries() {
        if wanted_macro_files.contains(path) {
            path_to_exact_macros
                .entry(path.clone())
                .or_default()
                .push(macro_name.clone());
        }
    }

    let mut macro_layer_items: Vec<(String, Vec<VfsLayerFile>)> =
        macro_file_layers.into_iter().collect();
    macro_layer_items.sort_by(|a, b| a.0.cmp(&b.0));

    type MacroParseBatch = (
        HashMap<String, String>,
        HashMap<String, String>,
        crate::macro_identification::ParsedMacroStats,
    );
    let per_file_parsed: Vec<MacroParseBatch> = macro_layer_items
        .par_iter()
        .map(|(path, layers)| {
            let mut ids: HashMap<String, String> = HashMap::new();
            let mut prods: HashMap<String, String> = HashMap::new();
            let mut stats = crate::macro_identification::ParsedMacroStats::default();
            for doc in load_merged_xml_layers(layers) {
                let file_ids = crate::macro_identification::parse_all_macro_identifications(&doc);
                if file_ids.is_empty() {
                    if let Some(single_id) =
                        crate::macro_identification::parse_macro_identification(&doc)
                        && let Some(keys) = path_to_exact_macros.get(path)
                    {
                        for k in keys {
                            ids.insert(k.clone(), single_id.clone());
                        }
                    }
                } else {
                    for (k, v) in file_ids {
                        ids.insert(k, v);
                    }
                }

                let file_prods =
                    crate::macro_identification::parse_all_macro_production_wares(&doc);
                if file_prods.is_empty() {
                    if let Some(single_ware) = parse_macro_production_ware(&doc)
                        && let Some(keys) = path_to_exact_macros.get(path)
                    {
                        for k in keys {
                            prods.insert(k.clone(), single_ware.clone());
                        }
                    }
                } else {
                    for (k, v) in file_prods {
                        prods.insert(k, v);
                    }
                }

                let file_stats = crate::macro_identification::parse_all_macro_stats(&doc);
                stats.hull_max.extend(file_stats.hull_max);
                stats.shield_max.extend(file_stats.shield_max);
                stats.storage.extend(file_stats.storage);
                stats.scrap_ware.extend(file_stats.scrap_ware);
                stats.ship_roles.extend(file_stats.ship_roles);
            }
            (ids, prods, stats)
        })
        .collect();

    let mut macro_identifications: HashMap<String, String> = HashMap::new();
    let mut prod_module_wares: HashMap<String, String> = HashMap::new();
    let mut macro_hull_max: HashMap<String, f32> = HashMap::new();
    let mut macro_shield_max: HashMap<String, f32> = HashMap::new();
    let mut macro_storage: HashMap<String, StorageSpec> = HashMap::new();
    let mut macro_scrap_ware: HashMap<String, String> = HashMap::new();
    let mut macro_ship_roles: HashMap<String, ShipRole> = HashMap::new();
    for (ids, prods, stats) in per_file_parsed {
        macro_identifications.extend(ids);
        prod_module_wares.extend(prods);
        macro_hull_max.extend(stats.hull_max);
        macro_shield_max.extend(stats.shield_max);
        macro_storage.extend(stats.storage);
        macro_scrap_ware.extend(stats.scrap_ware);
        macro_ship_roles.extend(stats.ship_roles);
    }
    eprintln!(
        "[map] Macro identifications: {} ({} ms), prod modules: {}, hulls: {}, shields: {}, storages: {}, ship_roles: {}",
        macro_identifications.len(),
        t_macro_id.elapsed().as_millis(),
        prod_module_wares.len(),
        macro_hull_max.len(),
        macro_shield_max.len(),
        macro_storage.len(),
        macro_ship_roles.len(),
    );

    // 13. Factions & colors (last-wins across merged base/diff/extension layers).
    let mut faction_defs: HashMap<String, crate::faction_parser::FactionDef> = HashMap::new();
    if let Some(docs) = merged_lib_files.get("libraries/factions.xml") {
        for doc in docs {
            let text = String::from_utf8_lossy(doc);
            for (k, v) in crate::faction_parser::parse_factions_xml(&text) {
                faction_defs.insert(k, v);
            }
        }
    }

    let mut colors_map: HashMap<String, [u8; 4]> = HashMap::new();
    let mut mappings_map: HashMap<String, String> = HashMap::new();
    if let Some(docs) = merged_lib_files.get("libraries/colors.xml") {
        for doc in docs {
            let text = String::from_utf8_lossy(doc);
            let (c, m) = crate::faction_parser::parse_colors_xml(&text);
            colors_map.extend(c);
            mappings_map.extend(m);
        }
    }
    eprintln!(
        "[map] Faction defs: {}, colors: {}, mappings: {}",
        faction_defs.len(),
        colors_map.len(),
        mappings_map.len()
    );

    // 14. Group active sectors by active cluster, sort by authored geometry, and
    //     preserve authored `(rx, rz)` offsets in `sector_relative_positions`.
    let mut cluster_to_sectors: HashMap<String, Vec<(String, f32, f32)>> = HashMap::new();
    for (sector_lc, (cluster_lc, rx, rz)) in &sector_placements {
        if active_clusters.contains(cluster_lc) {
            cluster_to_sectors
                .entry(cluster_lc.clone())
                .or_default()
                .push((sector_lc.clone(), *rx, *rz));
        }
    }
    for list in cluster_to_sectors.values_mut() {
        // Sort by authored geometry (north-to-south `-rz`, then west-to-east `rx`),
        // with deterministic macro-name tie-breaker when offsets match.
        list.sort_by(|(a_mac, a_x, a_z), (b_mac, b_x, b_z)| {
            (-*a_z)
                .total_cmp(&(-*b_z))
                .then_with(|| a_x.total_cmp(b_x))
                .then_with(|| a_mac.cmp(b_mac))
        });
    }

    // Active clusters sorted deterministically from `galaxy.xml` (only those with sectors).
    let mut cluster_macros_sorted: Vec<String> = active_clusters
        .iter()
        .filter(|cm| cluster_to_sectors.contains_key(*cm))
        .cloned()
        .collect();
    cluster_macros_sorted.sort();

    let mut cluster_macro_to_id: HashMap<String, ClusterId> =
        HashMap::with_capacity(cluster_macros_sorted.len());
    for (i, cm) in cluster_macros_sorted.iter().enumerate() {
        cluster_macro_to_id.insert(cm.clone(), ClusterId((i + 1) as u32));
    }

    let mut sectors: Vec<Sector> = Vec::with_capacity(sector_placements.len());
    let mut sector_macro_to_id: HashMap<String, SectorId> =
        HashMap::with_capacity(sector_placements.len());
    let mut id_to_macro_lc: HashMap<SectorId, String> =
        HashMap::with_capacity(sector_placements.len());
    let mut sector_relative_positions: HashMap<SectorId, Vec2> =
        HashMap::with_capacity(sector_placements.len());
    let mut id_counter = 0u32;

    for cluster_lc in &cluster_macros_sorted {
        let (cx, cz) = cluster_positions
            .get(cluster_lc)
            .copied()
            .unwrap_or((0.0, 0.0));
        let cluster_center = Vec2::new(cx / 1_000_000.0, cz / 1_000_000.0);
        let sector_entries = &cluster_to_sectors[cluster_lc];
        let total = sector_entries.len();
        let cluster_id = cluster_macro_to_id[cluster_lc];

        for (idx, (sector_lc, rx, rz)) in sector_entries.iter().enumerate() {
            let orig_name = sector_orig_names
                .get(sector_lc)
                .map(String::as_str)
                .unwrap_or(sector_lc.as_str());
            let name =
                resolve_map_entity_name(sector_lc, orig_name, &name_refs, &translations, true);

            id_counter += 1;
            let id = SectorId(id_counter);
            sector_macro_to_id.insert(sector_lc.clone(), id);
            id_to_macro_lc.insert(id, sector_lc.clone());
            sector_relative_positions.insert(id, Vec2::new(*rx, *rz));
            sectors.push(Sector {
                id,
                name,
                faction: None,
                map_position: cluster_center,
                static_objects: vec![],
                cluster_id: Some(cluster_id),
                index_in_cluster: idx as u32,
                cluster_sector_count: total as u32,
            });
        }
    }

    // O(1) index from SectorId -> position in `sectors`.
    let sector_id_to_idx: HashMap<SectorId, usize> =
        sectors.iter().enumerate().map(|(i, s)| (s.id, i)).collect();
    let sector_names_by_id: HashMap<SectorId, String> =
        sectors.iter().map(|s| (s.id, s.name.clone())).collect();

    let mut clusters: Vec<Cluster> = Vec::with_capacity(cluster_macros_sorted.len());
    for cluster_lc in &cluster_macros_sorted {
        let (cx, cz) = cluster_positions
            .get(cluster_lc)
            .copied()
            .unwrap_or((0.0, 0.0));
        let center = Vec2::new(cx / 1_000_000.0, cz / 1_000_000.0);
        let orig_name = cluster_orig_names
            .get(cluster_lc)
            .map(String::as_str)
            .unwrap_or(cluster_lc.as_str());
        let name = resolve_map_entity_name(cluster_lc, orig_name, &name_refs, &translations, false);
        let cluster_id = cluster_macro_to_id[cluster_lc];
        clusters.push(Cluster {
            id: cluster_id,
            name,
            map_position: center,
            radius: 0.0,
        });
    }
    eprintln!("[map] Clusters built: {}", clusters.len());

    // 15. Resolve galaxy gate links via authoritative connection graph.
    let mut galaxy_links: Vec<((String, String), (String, String))> = Vec::new();
    for (from_path, to_path) in &raw_galaxy_gate_links {
        if let (Some(from), Some(to)) = (
            graph.resolve_galaxy_gate_path(from_path),
            graph.resolve_galaxy_gate_path(to_path),
        ) && graph.active_sectors.contains(&from.0)
            && graph.active_sectors.contains(&to.0)
        {
            galaxy_links.push((from, to));
        }
    }
    let mut gate_dest_map: HashMap<(String, String), (String, String)> =
        HashMap::with_capacity(galaxy_links.len() * 2);
    for (a, b) in &galaxy_links {
        gate_dest_map.insert(a.clone(), b.clone());
        gate_dest_map.insert(b.clone(), a.clone());
    }
    eprintln!("[map] Galaxy gate links: {}", galaxy_links.len());

    // 16. Level 4: Parse gates & non-gate objects from active zones.
    let mut gate_positions: HashMap<String, Vec<ParsedGate>> = HashMap::new();
    let mut seen_gates: HashMap<String, HashSet<String>> = HashMap::new();
    let mut non_gate_objects: NonGateObjectMap = HashMap::new();

    for doc in &map_docs {
        if !(doc.has_zone || doc.is_raw_diff) {
            continue;
        }
        for (sec_lc, gates) in
            parse_gate_positions_xml_with_graph(&doc.text, &zone_positions, &graph, &gate_dest_map)
        {
            if !graph.active_sectors.contains(&sec_lc) {
                continue;
            }
            let seen = seen_gates.entry(sec_lc.clone()).or_default();
            let list = gate_positions.entry(sec_lc).or_default();
            for entry in gates {
                if seen.insert(entry.conn_name.to_lowercase()) {
                    list.push(entry);
                }
            }
        }
        for (sec_lc, objs) in parse_non_gate_objects_xml_with_graph(
            &doc.text,
            &zone_positions,
            &graph,
            &gate_dest_map,
        ) {
            if !graph.active_sectors.contains(&sec_lc) {
                continue;
            }
            non_gate_objects.entry(sec_lc).or_default().extend(objs);
        }
    }

    // Legacy fallback: cluster number -> first sector name (only used if a gate is unlinked
    // and galaxy_links is empty).
    let mut cluster_num_to_name: HashMap<u32, String> = HashMap::new();
    for sector in &sectors {
        if let Some(sec_lc) = id_to_macro_lc.get(&sector.id)
            && let Some((cluster_lc, ..)) = sector_placements.get(sec_lc)
            && let Some(num) = cluster_lc
                .strip_prefix("cluster_")
                .and_then(|s| s.strip_suffix("_macro"))
                .and_then(|s| s.parse::<u32>().ok())
        {
            cluster_num_to_name
                .entry(num)
                .or_insert_with(|| sector.name.clone());
        }
    }

    // Single monotonic ObjectId counter across ALL static object kinds (no bucket collisions).
    let mut next_obj_id: u32 = 0;
    let mut alloc_obj_id = || -> ObjectId {
        next_obj_id = next_obj_id.saturating_add(1);
        ObjectId(next_obj_id)
    };

    let mut static_gate_active: HashMap<(SectorId, String), bool> = HashMap::new();
    let mut gate_object_keys: HashMap<ObjectId, (SectorId, String)> = HashMap::new();
    let mut gate_obj_count = 0u32;
    let has_galaxy_links = !galaxy_links.is_empty();

    for sector in &mut sectors {
        let Some(sec_macro_lc) = id_to_macro_lc.get(&sector.id) else {
            continue;
        };
        if let Some(gates) = gate_positions.get(sec_macro_lc) {
            for gate in gates {
                gate_obj_count += 1;
                let obj_id = alloc_obj_id();
                let gate_lc = gate.conn_name.to_lowercase();
                let linked_dest = gate_dest_map.get(&(sec_macro_lc.clone(), gate_lc.clone()));
                let is_linked = linked_dest.is_some();
                let static_active = gate.static_active_attr && (is_linked || !has_galaxy_links);
                static_gate_active.insert((sector.id, gate_lc.clone()), static_active);
                gate_object_keys.insert(obj_id, (sector.id, gate_lc));

                let resolved_dest_name = linked_dest
                    .and_then(|(dest_sec_lc, _)| sector_macro_to_id.get(dest_sec_lc))
                    .and_then(|dest_id| sector_names_by_id.get(dest_id))
                    .cloned()
                    .or_else(|| {
                        if has_galaxy_links && !is_linked {
                            None
                        } else {
                            parse_gate_cluster_nums(&gate.conn_name)
                                .and_then(|(_, to_n)| cluster_num_to_name.get(&to_n).cloned())
                        }
                    });

                let (gate_name, mut details) = if let Some(dest) = resolved_dest_name {
                    (
                        format!("Gate → {dest}"),
                        vec![
                            ("Type".to_string(), "Standard gate".to_string()),
                            ("Destination".to_string(), dest),
                        ],
                    )
                } else {
                    (
                        "Inactive Gate".to_string(),
                        vec![("Type".to_string(), "Standard gate".to_string())],
                    )
                };
                if !static_active {
                    details.push(("Status".to_string(), "Inactive".to_string()));
                }
                sector.static_objects.push(StaticObject {
                    id: obj_id,
                    kind: StaticObjectKind::Gate,
                    position: Vec3::new(gate.x, gate.y, gate.z),
                    faction: None,
                    name: gate_name,
                    rotation: Some(gate.rot),
                    is_inactive: !static_active,
                    details,
                });
            }
        }
    }
    eprintln!("[map] Gate objects loaded: {gate_obj_count}");

    // 17. Assemble Standard jumpgate Connections from authoritative galaxy links.
    let mut connections: Vec<Connection> = Vec::new();
    let mut gate_connections: Vec<GateConnectionLink> = Vec::new();
    if has_galaxy_links {
        let mut pair_to_idx: HashMap<(SectorId, SectorId), usize> = HashMap::new();
        for ((sec_a, gate_a), (sec_b, gate_b)) in &galaxy_links {
            let (Some(&from), Some(&to)) =
                (sector_macro_to_id.get(sec_a), sector_macro_to_id.get(sec_b))
            else {
                continue;
            };
            if from == to {
                continue;
            }
            let from_active = static_gate_active
                .get(&(from, gate_a.clone()))
                .copied()
                .unwrap_or(true);
            let to_active = static_gate_active
                .get(&(to, gate_b.clone()))
                .copied()
                .unwrap_or(true);
            let link_active = from_active && to_active;
            let key = if from.0 <= to.0 {
                (from, to)
            } else {
                (to, from)
            };
            let conn_idx = match pair_to_idx.get(&key) {
                Some(&idx) => {
                    if link_active {
                        connections[idx].active = true;
                    }
                    idx
                }
                None => {
                    let idx = connections.len();
                    connections.push(Connection {
                        from,
                        to,
                        gate_type: GateType::Standard,
                        active: link_active,
                    });
                    pair_to_idx.insert(key, idx);
                    idx
                }
            };
            gate_connections.push(GateConnectionLink {
                from,
                from_gate: gate_a.clone(),
                to,
                to_gate: gate_b.clone(),
                connection_index: conn_idx,
            });
        }
    } else {
        let mut gate_pairs: Vec<(String, String)> = Vec::new();
        for doc in &map_docs {
            if doc.has_zone || doc.is_raw_diff {
                gate_pairs.extend(parse_gate_connections_xml(&doc.text, &sector_placements));
            }
        }
        let mut seen_pairs: HashSet<(SectorId, SectorId)> = HashSet::new();
        for (a, b) in gate_pairs {
            let Some(&from) = sector_macro_to_id.get(&a.to_lowercase()) else {
                continue;
            };
            let Some(&to) = sector_macro_to_id.get(&b.to_lowercase()) else {
                continue;
            };
            if from == to {
                continue;
            }
            let key = if from.0 <= to.0 {
                (from, to)
            } else {
                (to, from)
            };
            if !seen_pairs.insert(key) {
                continue;
            }
            connections.push(Connection {
                from,
                to,
                gate_type: GateType::Standard,
                active: true,
            });
        }
    }

    // 18. Non-gate static objects from zones.xml.
    let mut non_gate_count = 0u32;
    for sector in &mut sectors {
        if let Some(objects) = id_to_macro_lc
            .get(&sector.id)
            .and_then(|m| non_gate_objects.get(m))
        {
            for (x, y, z, kind, name, macro_ref) in objects {
                non_gate_count += 1;
                let resolved = resolve_static_object_name(
                    macro_ref,
                    &macro_identifications,
                    &translations,
                    name,
                );
                sector.static_objects.push(StaticObject {
                    id: alloc_obj_id(),
                    kind: kind.clone(),
                    position: Vec3::new(*x, *y, *z),
                    faction: None,
                    name: resolved,
                    rotation: None,
                    is_inactive: false,
                    details: vec![("Macro".to_string(), macro_ref.clone())],
                });
            }
        }
    }
    eprintln!("[map] Non-gate objects loaded: {non_gate_count}");

    // 19. Fixed objects from merged `libraries/god.xml` (O(1) sector indexing + zone_positions offset).
    let mut god_count = 0u32;
    if let Some(docs) = merged_lib_files.get("libraries/god.xml") {
        for doc in docs {
            let god_str = String::from_utf8_lossy(doc);
            for (sec_lower, x, y, z, kind, name, mac) in
                parse_god_xml_with_graph(&god_str, &graph, &zone_positions)
            {
                if let Some(&sec_id) = sector_macro_to_id.get(&sec_lower)
                    && let Some(&sec_idx) = sector_id_to_idx.get(&sec_id)
                {
                    god_count += 1;
                    let resolved = resolve_static_object_name(
                        &mac,
                        &macro_identifications,
                        &translations,
                        &name,
                    );
                    sectors[sec_idx].static_objects.push(StaticObject {
                        id: alloc_obj_id(),
                        kind,
                        position: Vec3::new(x, y, z),
                        faction: None,
                        name: resolved,
                        rotation: None,
                        is_inactive: false,
                        details: vec![("Macro".to_string(), mac)],
                    });
                }
            }
        }
    }
    drop(merged_lib_files);
    drop(map_docs);
    eprintln!("[map] God objects loaded: {god_count}");

    // 20. Superhighways: resolve endpoints via `zone_to_sector` FIRST (fallback `shcon`),
    //     deduplicate directed `(from, to)` pairs (skipping `from == to`).
    let mut sh_zone_info: HashMap<String, (ShRole, String)> = HashMap::new();
    let mut seen_sh_pairs: HashSet<(SectorId, SectorId)> = HashSet::new();
    let mut sh_conn_count = 0usize;

    for (entry_zone_lc, exit_zone_lc) in &raw_sechighways {
        let from_sec = graph
            .zone_to_sector
            .get(entry_zone_lc)
            .cloned()
            .or_else(|| shcon_zone_to_sector_macro_lower(entry_zone_lc));
        let to_sec = graph
            .zone_to_sector
            .get(exit_zone_lc)
            .cloned()
            .or_else(|| shcon_zone_to_sector_macro_lower(exit_zone_lc));

        let (Some(from_sec), Some(to_sec)) = (from_sec, to_sec) else {
            continue;
        };
        let (Some(&fid), Some(&tid)) = (
            sector_macro_to_id.get(&from_sec),
            sector_macro_to_id.get(&to_sec),
        ) else {
            continue;
        };
        if fid == tid {
            continue;
        }
        let from_name = sector_names_by_id
            .get(&fid)
            .cloned()
            .unwrap_or_else(|| from_sec.clone());
        let to_name = sector_names_by_id
            .get(&tid)
            .cloned()
            .unwrap_or_else(|| to_sec.clone());

        sh_zone_info.insert(entry_zone_lc.clone(), (ShRole::Entry, to_name));
        sh_zone_info.insert(exit_zone_lc.clone(), (ShRole::Exit, from_name));

        if seen_sh_pairs.insert((fid, tid)) {
            sh_conn_count += 1;
            connections.push(Connection {
                from: fid,
                to: tid,
                gate_type: GateType::Superhighway,
                active: true,
            });
        }
    }
    eprintln!("[map] Superhighway connections (sector pairs): {sh_conn_count}");

    // Place 3D superhighway entry/exit objects for any zone referenced by `sh_zone_info`
    // (or legacy `shcon` name fallback), in deterministic order.
    let mut sh_zones_sorted: Vec<SectorZonePlacement> = sector_zone_placements
        .into_iter()
        .filter(|((_, zone_lc), _)| sh_zone_info.contains_key(zone_lc) || zone_lc.contains("shcon"))
        .collect();
    sh_zones_sorted.sort_by(|a, b| a.0.cmp(&b.0));

    let mut sh_obj_count = 0u32;
    for ((sec_lc, zone_lc), (x_m, y_m, z_m)) in sh_zones_sorted {
        let Some(&sec_id) = sector_macro_to_id.get(&sec_lc) else {
            continue;
        };
        let Some(&sec_idx) = sector_id_to_idx.get(&sec_id) else {
            continue;
        };
        sh_obj_count += 1;
        let (name, details) = match sh_zone_info.get(&zone_lc) {
            Some((ShRole::Entry, dest)) => (
                format!("Superhighway Entry → {dest}"),
                vec![
                    ("Type".to_string(), "Superhighway connection".to_string()),
                    ("Direction".to_string(), "Outbound".to_string()),
                    ("Destination".to_string(), dest.clone()),
                ],
            ),
            Some((ShRole::Exit, src)) => (
                format!("Superhighway Exit ← {src}"),
                vec![
                    ("Type".to_string(), "Superhighway connection".to_string()),
                    ("Direction".to_string(), "Inbound".to_string()),
                    ("Destination".to_string(), src.clone()),
                ],
            ),
            None => (
                format_shcon_fallback_name(&zone_lc),
                vec![("Type".to_string(), "Superhighway connection".to_string())],
            ),
        };
        sectors[sec_idx].static_objects.push(StaticObject {
            id: alloc_obj_id(),
            kind: StaticObjectKind::Highway,
            position: Vec3::new(x_m / 1000.0, y_m / 1000.0, z_m / 1000.0),
            faction: None,
            name,
            rotation: None,
            is_inactive: false,
            details,
        });
    }
    eprintln!("[map] Superhighway zone objects loaded: {sh_obj_count}");

    // 21. Resolve per-sector resources.
    let sector_resources: HashMap<SectorId, Vec<SectorResource>> = resource_areas_by_macro
        .into_iter()
        .filter_map(|(macro_lc, areas)| sector_macro_to_id.get(&macro_lc).map(|&id| (id, areas)))
        .collect();
    eprintln!(
        "[map] Sectors with resources: {} ({} areas)",
        sector_resources.len(),
        sector_resources.values().map(Vec::len).sum::<usize>(),
    );

    let mut universe = Universe {
        sectors,
        clusters,
        connections,
        sector_macros: sector_macro_to_id,
        faction_strings: HashMap::new(),
        faction_table: HashMap::new(),
        ware_names,
        ware_prices,
        ware_volumes,
        macro_hull_max,
        macro_shield_max,
        macro_storage,
        macro_build_value_cr,
        macro_scrap_ware,
        scrap_hull_factors,
        ware_factory_names,
        prod_module_wares,
        job_names,
        translations,
        available_locales,
        current_locale: locale,
        macro_identifications,
        macro_ship_roles,
        zone_positions,
        sector_resources,
        ware_groups,
        ware_to_group,
        static_gate_active,
        gate_object_keys,
        gate_connections,
        route_revision: 0,
        active_extensions,
        missing_extensions,
        galaxy_macro: active_galaxy_macro,
        sector_relative_positions,
    };

    // 22. Build faction table using upgraded `FactionDef` (`name_raw`, `shortname_raw`,
    //     `color_mapping`) + `x4_display_name` + `resolve_faction_color`.
    let mut sorted_keys: Vec<&String> = faction_defs.keys().collect();
    sorted_keys.sort();
    for (next_id, faction_id_str) in (1u32..).zip(sorted_keys) {
        let def = &faction_defs[faction_id_str];
        let fid = FactionId(next_id);

        let display_name =
            resolve_raw_or_fallback(&def.name_raw, &universe.translations, faction_id_str);
        let short_name = if def.shortname_raw.is_empty() {
            String::new()
        } else {
            resolve_raw_or_fallback(&def.shortname_raw, &universe.translations, "")
        };
        let color = crate::faction_parser::resolve_faction_color(
            &def.color_mapping,
            &colors_map,
            &mappings_map,
        )
        .unwrap_or([192, 192, 192, 255]);

        universe.faction_strings.insert(faction_id_str.clone(), fid);
        universe.faction_table.insert(
            fid,
            map_domain::universe::FactionMeta {
                display_name,
                short_name,
                color,
            },
        );
    }
    eprintln!(
        "[map] Built faction table: {} factions",
        universe.faction_table.len()
    );

    Ok(universe)
}

/// Resolve an X4 raw `name=`/`shortname=` attribute (which may be a single `{p,t}`,
/// composite `{p,t} {p,t}`, `(hint){p,t}`, or literal string) via `x4_display_name`,
/// falling back to `fallback` when empty or an unresolved pure `{p,t}` ref.
fn resolve_raw_or_fallback(
    raw: &str,
    translations: &HashMap<(u32, u32), String>,
    fallback: &str,
) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return fallback.to_string();
    }
    let resolved = resolve_display_name(trimmed, translations);
    if resolved.is_empty() || (parse_page_text_ref(trimmed).is_some() && resolved == trimmed) {
        fallback.to_string()
    } else {
        resolved
    }
}

fn resolve_map_entity_name(
    macro_lc: &str,
    orig_macro_name: &str,
    name_refs: &HashMap<String, String>,
    translations: &HashMap<(u32, u32), String>,
    is_sector: bool,
) -> String {
    if let Some(raw) = name_refs.get(macro_lc) {
        let resolved = resolve_raw_or_fallback(raw, translations, "");
        if !resolved.is_empty() {
            return resolved;
        }
    }
    if is_sector
        && let Some((pid, tid)) = derive_sector_text_id(macro_lc)
        && let Some(raw) = translations.get(&(pid, tid))
    {
        let resolved = resolve_display_name(raw, translations);
        if !resolved.is_empty() {
            return resolved;
        }
    }
    macro_to_display_name(orig_macro_name)
}

fn format_shcon_fallback_name(zone_lc: &str) -> String {
    let shcon_label = zone_lc
        .find("shcon")
        .map(|i| {
            let rest = &zone_lc[i..];
            let end = rest
                .find(|c: char| !c.is_ascii_alphanumeric())
                .unwrap_or(rest.len());
            rest[..end].to_string()
        })
        .unwrap_or_else(|| "shcon".into());
    format!("Superhighway {}", shcon_label.to_uppercase())
}

// ============================================================================
// Level 1: galaxy.xml parser (active galaxy macro, cluster positions, conn map, gate paths)
// ============================================================================

#[derive(Debug, Default)]
struct ParsedGalaxyMacro {
    /// `cluster_macro_lc` -> `(original_cluster_macro_name, (x_m, z_m))`
    clusters: HashMap<String, (String, (f32, f32))>,
    /// `cluster_conn_lc` -> `cluster_macro_lc`
    cluster_conn_to_macro: HashMap<String, String>,
    /// `(from_path, to_path)` from `<connection ref="destination">`
    raw_gate_links: Vec<(String, String)>,
}

fn parse_galaxy_macro_xml(xml: &str, target_galaxy_lc: &str) -> ParsedGalaxyMacro {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);

    let mut out = ParsedGalaxyMacro::default();
    let mut macro_depth: u32 = 0;
    let mut galaxy_depth: Option<u32> = None;
    let mut in_diff_fallback = false;
    let mut conn_depth: u32 = 0;

    let mut cluster_conn_depth: Option<u32> = None;
    let mut cluster_conn_name: Option<String> = None;
    let mut cluster_pos: (f32, f32) = (0.0, 0.0);
    let mut cluster_pos_set = false;
    let mut cluster_ref: Option<String> = None;
    let mut offset_depth: u32 = 0;

    let mut dest_conn_depth: Option<u32> = None;
    let mut dest_from_path: Option<String> = None;

    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,

            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "macro" => {
                    macro_depth += 1;
                    if attr_value(e, "class").as_deref() == Some("galaxy") {
                        let name_lc = attr_value(e, "name")
                            .unwrap_or_default()
                            .trim()
                            .to_lowercase();
                        if name_lc == target_galaxy_lc {
                            galaxy_depth = Some(macro_depth);
                        }
                    } else if cluster_conn_depth.is_some()
                        && attr_value(e, "connection").as_deref() == Some("galaxy")
                        && cluster_ref.is_none()
                    {
                        cluster_ref = attr_value(e, "ref");
                    } else if dest_conn_depth.is_some()
                        && attr_value(e, "connection").as_deref() == Some("destination")
                        && let (Some(from_p), Some(to_p)) = (&dest_from_path, attr_value(e, "path"))
                    {
                        out.raw_gate_links.push((from_p.clone(), to_p));
                    }
                }
                "diff" | "add" if galaxy_depth.is_none() => {
                    in_diff_fallback = true;
                }
                "connection" if galaxy_depth.is_some() || in_diff_fallback => {
                    conn_depth += 1;
                    match attr_value(e, "ref").as_deref() {
                        Some("clusters") if cluster_conn_depth.is_none() => {
                            cluster_conn_depth = Some(conn_depth);
                            cluster_conn_name = attr_value(e, "name")
                                .map(|s| s.trim().to_lowercase())
                                .filter(|s| !s.is_empty());
                            cluster_pos = (0.0, 0.0);
                            cluster_pos_set = false;
                            cluster_ref = None;
                            offset_depth = 0;
                        }
                        Some("destination") if dest_conn_depth.is_none() => {
                            dest_conn_depth = Some(conn_depth);
                            dest_from_path = attr_value(e, "path");
                        }
                        _ => {}
                    }
                }
                "offset" if cluster_conn_depth.is_some() => {
                    offset_depth += 1;
                }
                _ => {}
            },

            Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "position"
                    if cluster_conn_depth.is_some() && offset_depth > 0 && !cluster_pos_set =>
                {
                    cluster_pos.0 = parse_finite_f32(attr_value(e, "x"), 0.0);
                    cluster_pos.1 = parse_finite_f32(attr_value(e, "z"), 0.0);
                }
                "macro" if cluster_conn_depth.is_some() => {
                    if attr_value(e, "connection").as_deref() == Some("galaxy")
                        && cluster_ref.is_none()
                    {
                        cluster_ref = attr_value(e, "ref");
                    }
                }
                "macro" if dest_conn_depth.is_some() => {
                    if attr_value(e, "connection").as_deref() == Some("destination")
                        && let (Some(from_p), Some(to_p)) = (&dest_from_path, attr_value(e, "path"))
                    {
                        out.raw_gate_links.push((from_p.clone(), to_p));
                    }
                }
                _ => {}
            },

            Ok(Event::End(ref e)) => match e.name().as_ref() {
                "offset" if cluster_conn_depth.is_some() && offset_depth > 0 => {
                    offset_depth -= 1;
                    if offset_depth == 0 {
                        cluster_pos_set = true;
                    }
                }
                "connection" if galaxy_depth.is_some() || in_diff_fallback => {
                    if cluster_conn_depth == Some(conn_depth) {
                        if let Some(orig) = cluster_ref.take() {
                            let lc = orig.trim().to_lowercase();
                            if !lc.is_empty() {
                                out.clusters.insert(lc.clone(), (orig, cluster_pos));
                                if let Some(cname) = cluster_conn_name.take() {
                                    out.cluster_conn_to_macro.insert(cname, lc);
                                }
                            }
                        }
                        cluster_conn_depth = None;
                        cluster_conn_name = None;
                        offset_depth = 0;
                    } else if dest_conn_depth == Some(conn_depth) {
                        dest_conn_depth = None;
                        dest_from_path = None;
                    }
                    conn_depth = conn_depth.saturating_sub(1);
                }
                "macro" => {
                    if galaxy_depth == Some(macro_depth) {
                        galaxy_depth = None;
                        conn_depth = 0;
                        cluster_conn_depth = None;
                        dest_conn_depth = None;
                    }
                    macro_depth = macro_depth.saturating_sub(1);
                }
                "diff" if in_diff_fallback => {
                    in_diff_fallback = false;
                }
                _ => {}
            },

            Err(e) => {
                eprintln!(
                    "[map] parse_galaxy_macro_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }

    out
}

// ============================================================================
// Level 2: clusters.xml parser (sectors, authored offsets, conn map, sechighways, regions)
// ============================================================================

#[derive(Debug, Default)]
struct ParsedClustersData {
    /// `sector_macro_lc` -> `(orig_sector_name, cluster_macro_lc, rx_m, rz_m)`
    sectors: HashMap<String, (String, String, f32, f32)>,
    /// `(cluster_macro_lc, sector_conn_lc)` -> `sector_macro_lc`
    sector_conn_to_macro: HashMap<(String, String), String>,
    /// `(entry_zone_lc, exit_zone_lc)` from inline `<connection ref="sechighways">`
    sechighways: Vec<(String, String)>,
    /// Highway macro refs from `<connection ref="sechighways">` without inline entry/exit
    referenced_highway_macros: HashSet<String>,
    /// Top-level `<macro class="highway" name="...">` -> `(entry_zone_lc, exit_zone_lc)`
    highway_macro_endpoints: HashMap<String, (String, String)>,
    /// `cluster_macro_lc` -> region refs / macro names
    cluster_region_refs: HashMap<String, Vec<String>>,
    /// `region_macro_lc` -> `region_definition_ref_lc`
    region_macro_to_def: HashMap<String, String>,
}

fn parse_clusters_xml_filtered(xml: &str, active_clusters: &HashSet<String>) -> ParsedClustersData {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);

    let mut out = ParsedClustersData::default();
    let mut macro_depth: u32 = 0;
    let mut current_cluster: Option<(String, u32)> = None;
    let mut current_region_macro: Option<(String, u32)> = None;
    let mut current_highway_macro: Option<(String, u32)> = None;
    let mut hw_macro_role: Option<(ShRole, u32)> = None;
    let mut hw_macro_conn_depth: u32 = 0;
    let mut hw_macro_entry: Option<String> = None;
    let mut hw_macro_exit: Option<String> = None;
    let mut conn_depth: u32 = 0;

    let mut sector_conn_depth: Option<u32> = None;
    let mut sector_conn_name: Option<String> = None;
    let mut sector_pos: (f32, f32) = (0.0, 0.0);
    let mut sector_pos_set = false;
    let mut sector_ref: Option<String> = None;
    let mut offset_depth: u32 = 0;

    let mut sh_conn_depth: Option<u32> = None;
    let mut sh_macro_ref: Option<String> = None;
    let mut sh_role: Option<(ShRole, u32)> = None;
    let mut sh_entry_zone: Option<String> = None;
    let mut sh_exit_zone: Option<String> = None;

    let mut region_conn_depth: Option<u32> = None;

    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,

            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "macro" => {
                    macro_depth += 1;
                    let cls = attr_value(e, "class");
                    if current_cluster.is_none() && cls.as_deref() == Some("cluster") {
                        if let Some(name) = attr_value(e, "name") {
                            let lc = name.trim().to_lowercase();
                            if active_clusters.contains(&lc) {
                                current_cluster = Some((lc, macro_depth));
                            }
                        }
                    } else if current_cluster.is_none()
                        && current_highway_macro.is_none()
                        && cls.as_deref() == Some("highway")
                    {
                        if let Some(name) = attr_value(e, "name") {
                            let lc = name.trim().to_lowercase();
                            if !lc.is_empty() {
                                current_highway_macro = Some((lc, macro_depth));
                                hw_macro_conn_depth = 0;
                                hw_macro_role = None;
                                hw_macro_entry = None;
                                hw_macro_exit = None;
                            }
                        }
                    } else if current_region_macro.is_none() && cls.as_deref() == Some("region") {
                        if let Some(name) = attr_value(e, "name") {
                            let lc = name.trim().to_lowercase();
                            if !lc.is_empty() {
                                current_region_macro = Some((lc, macro_depth));
                            }
                        }
                    } else if let Some((role, _)) = hw_macro_role {
                        if let Some(r) = attr_value(e, "ref") {
                            let z = r.trim().to_lowercase();
                            if !z.is_empty() {
                                match role {
                                    ShRole::Entry => hw_macro_entry = Some(z),
                                    ShRole::Exit => hw_macro_exit = Some(z),
                                }
                            }
                        }
                    } else if sector_conn_depth.is_some() && sector_ref.is_none() {
                        if attr_value(e, "connection").as_deref() == Some("cluster")
                            || attr_value(e, "ref").is_some()
                        {
                            sector_ref = attr_value(e, "ref");
                        }
                    } else if let Some((role, _)) = sh_role {
                        if let Some(r) = attr_value(e, "ref") {
                            let z = r.trim().to_lowercase();
                            if !z.is_empty() {
                                match role {
                                    ShRole::Entry => sh_entry_zone = Some(z),
                                    ShRole::Exit => sh_exit_zone = Some(z),
                                }
                            }
                        }
                    } else if sh_conn_depth.is_some() && sh_macro_ref.is_none() {
                        if let Some(r) = attr_value(e, "ref") {
                            let r_lc = r.trim().to_lowercase();
                            if !r_lc.is_empty() {
                                sh_macro_ref = Some(r_lc);
                            }
                        }
                    } else if region_conn_depth.is_some()
                        && let Some((ref cl, _)) = current_cluster
                        && let Some(r) = attr_value(e, "ref")
                    {
                        let r_lc = r.trim().to_lowercase();
                        if !r_lc.is_empty() {
                            out.cluster_region_refs
                                .entry(cl.clone())
                                .or_default()
                                .push(r_lc);
                        }
                    }
                }
                "connection" if current_highway_macro.is_some() => {
                    hw_macro_conn_depth += 1;
                    if hw_macro_role.is_none() {
                        match attr_value(e, "ref").as_deref() {
                            Some("entrypoint") => {
                                hw_macro_role = Some((ShRole::Entry, hw_macro_conn_depth))
                            }
                            Some("exitpoint") => {
                                hw_macro_role = Some((ShRole::Exit, hw_macro_conn_depth))
                            }
                            _ => {}
                        }
                    }
                }
                "connection" if current_cluster.is_some() => {
                    conn_depth += 1;
                    let r = attr_value(e, "ref").unwrap_or_default();
                    if sector_conn_depth.is_none() && r == "sectors" {
                        sector_conn_depth = Some(conn_depth);
                        sector_conn_name = attr_value(e, "name")
                            .map(|s| s.trim().to_lowercase())
                            .filter(|s| !s.is_empty());
                        sector_pos = (0.0, 0.0);
                        sector_pos_set = false;
                        sector_ref = None;
                        offset_depth = 0;
                    } else if sh_conn_depth.is_none() && r == "sechighways" {
                        sh_conn_depth = Some(conn_depth);
                        sh_macro_ref = None;
                        sh_role = None;
                        sh_entry_zone = None;
                        sh_exit_zone = None;
                    } else if sh_conn_depth.is_some() && sh_role.is_none() {
                        match r.as_str() {
                            "entrypoint" => sh_role = Some((ShRole::Entry, conn_depth)),
                            "exitpoint" => sh_role = Some((ShRole::Exit, conn_depth)),
                            _ => {}
                        }
                    } else if region_conn_depth.is_none() && r == "regions" {
                        region_conn_depth = Some(conn_depth);
                    }
                }
                "offset" if sector_conn_depth.is_some() => {
                    offset_depth += 1;
                }
                "region" => {
                    if let Some(r) = attr_value(e, "ref") {
                        let r_lc = r.trim().to_lowercase();
                        if !r_lc.is_empty() {
                            if let Some((ref rm, _)) = current_region_macro {
                                out.region_macro_to_def.insert(rm.clone(), r_lc.clone());
                            }
                            if let Some((ref cl, _)) = current_cluster {
                                out.cluster_region_refs
                                    .entry(cl.clone())
                                    .or_default()
                                    .push(r_lc);
                            }
                        }
                    }
                }
                _ => {}
            },

            Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "position"
                    if sector_conn_depth.is_some() && offset_depth > 0 && !sector_pos_set =>
                {
                    sector_pos.0 = parse_finite_f32(attr_value(e, "x"), 0.0);
                    sector_pos.1 = parse_finite_f32(attr_value(e, "z"), 0.0);
                }
                "macro" if hw_macro_role.is_some() => {
                    if let (Some((role, _)), Some(r)) = (hw_macro_role, attr_value(e, "ref")) {
                        let z = r.trim().to_lowercase();
                        if !z.is_empty() {
                            match role {
                                ShRole::Entry => hw_macro_entry = Some(z),
                                ShRole::Exit => hw_macro_exit = Some(z),
                            }
                        }
                    }
                }
                "macro" if sector_conn_depth.is_some() => {
                    if sector_ref.is_none()
                        && (attr_value(e, "connection").as_deref() == Some("cluster")
                            || attr_value(e, "ref").is_some())
                    {
                        sector_ref = attr_value(e, "ref");
                    }
                }
                "macro" if sh_role.is_some() => {
                    if let (Some((role, _)), Some(r)) = (sh_role, attr_value(e, "ref")) {
                        let z = r.trim().to_lowercase();
                        if !z.is_empty() {
                            match role {
                                ShRole::Entry => sh_entry_zone = Some(z),
                                ShRole::Exit => sh_exit_zone = Some(z),
                            }
                        }
                    }
                }
                "macro" if sh_conn_depth.is_some() && sh_macro_ref.is_none() => {
                    if let Some(r) = attr_value(e, "ref") {
                        let r_lc = r.trim().to_lowercase();
                        if !r_lc.is_empty() {
                            sh_macro_ref = Some(r_lc);
                        }
                    }
                }
                "macro" if region_conn_depth.is_some() => {
                    if let (Some((cl, _)), Some(r)) = (&current_cluster, attr_value(e, "ref")) {
                        let r_lc = r.trim().to_lowercase();
                        if !r_lc.is_empty() {
                            out.cluster_region_refs
                                .entry(cl.clone())
                                .or_default()
                                .push(r_lc);
                        }
                    }
                }
                "region" => {
                    if let Some(r) = attr_value(e, "ref") {
                        let r_lc = r.trim().to_lowercase();
                        if !r_lc.is_empty() {
                            if let Some((ref rm, _)) = current_region_macro {
                                out.region_macro_to_def.insert(rm.clone(), r_lc.clone());
                            }
                            if let Some((ref cl, _)) = current_cluster {
                                out.cluster_region_refs
                                    .entry(cl.clone())
                                    .or_default()
                                    .push(r_lc);
                            }
                        }
                    }
                }
                _ => {}
            },

            Ok(Event::End(ref e)) => match e.name().as_ref() {
                "offset" if sector_conn_depth.is_some() && offset_depth > 0 => {
                    offset_depth -= 1;
                    if offset_depth == 0 {
                        sector_pos_set = true;
                    }
                }
                "connection" if current_highway_macro.is_some() => {
                    if let Some((_, rdepth)) = hw_macro_role
                        && rdepth == hw_macro_conn_depth
                    {
                        hw_macro_role = None;
                    }
                    hw_macro_conn_depth = hw_macro_conn_depth.saturating_sub(1);
                }
                "connection" if current_cluster.is_some() => {
                    if sector_conn_depth == Some(conn_depth) {
                        if let (Some(orig_sec), Some((cl_lc, _))) =
                            (sector_ref.take(), &current_cluster)
                        {
                            let sec_lc = orig_sec.trim().to_lowercase();
                            if !sec_lc.is_empty() {
                                out.sectors.insert(
                                    sec_lc.clone(),
                                    (orig_sec, cl_lc.clone(), sector_pos.0, sector_pos.1),
                                );
                                if let Some(sconn) = sector_conn_name.take() {
                                    out.sector_conn_to_macro
                                        .insert((cl_lc.clone(), sconn), sec_lc);
                                }
                            }
                        }
                        sector_conn_depth = None;
                        sector_conn_name = None;
                        offset_depth = 0;
                    } else if let Some((_, rdepth)) = sh_role
                        && rdepth == conn_depth
                    {
                        sh_role = None;
                    } else if sh_conn_depth == Some(conn_depth) {
                        if let (Some(ez), Some(xz)) = (sh_entry_zone.take(), sh_exit_zone.take()) {
                            out.sechighways.push((ez, xz));
                        } else if let Some(hw_ref) = sh_macro_ref.take() {
                            out.referenced_highway_macros.insert(hw_ref);
                        }
                        sh_conn_depth = None;
                        sh_macro_ref = None;
                        sh_role = None;
                    } else if region_conn_depth == Some(conn_depth) {
                        region_conn_depth = None;
                    }
                    conn_depth = conn_depth.saturating_sub(1);
                }
                "macro" => {
                    if let Some((_, cdepth)) = current_cluster
                        && cdepth == macro_depth
                    {
                        current_cluster = None;
                        conn_depth = 0;
                        sector_conn_depth = None;
                        sh_conn_depth = None;
                        sh_macro_ref = None;
                        sh_role = None;
                        region_conn_depth = None;
                    }
                    if let Some((ref hw_name, hdepth)) = current_highway_macro
                        && hdepth == macro_depth
                    {
                        if let (Some(ez), Some(xz)) = (hw_macro_entry.take(), hw_macro_exit.take())
                        {
                            out.highway_macro_endpoints
                                .insert(hw_name.clone(), (ez, xz));
                        }
                        current_highway_macro = None;
                        hw_macro_conn_depth = 0;
                        hw_macro_role = None;
                    }
                    if let Some((_, rdepth)) = current_region_macro
                        && rdepth == macro_depth
                    {
                        current_region_macro = None;
                    }
                    macro_depth = macro_depth.saturating_sub(1);
                }
                _ => {}
            },

            Err(e) => {
                eprintln!(
                    "[map] parse_clusters_xml_filtered: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }

    out
}

// ============================================================================
// Level 3: sectors.xml parser (zone positions, zone->sector, zone_conn->zone, regions)
// ============================================================================

type NonGateObjectRecord = (f32, f32, f32, StaticObjectKind, String, String);
type NonGateObjectMap = HashMap<String, Vec<NonGateObjectRecord>>;
type SectorZonePlacement = ((String, String), (f32, f32, f32));
type ParsedZoneEntry = (String, String, String, (f32, f32, f32));

#[derive(Debug, Default)]
struct ParsedSectorsData {
    /// `(sector_macro_lc, zone_macro_lc, zone_conn_lc, (x_m, y_m, z_m))`
    zones: Vec<ParsedZoneEntry>,
    /// `sector_macro_lc` -> region refs
    sector_region_refs: HashMap<String, Vec<String>>,
    /// `region_macro_lc` -> `region_definition_ref_lc`
    region_macro_to_def: HashMap<String, String>,
}

fn parse_sectors_xml_filtered(xml: &str, active_sectors: &HashSet<String>) -> ParsedSectorsData {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);

    let mut out = ParsedSectorsData::default();
    let mut macro_depth: u32 = 0;
    let mut current_sector: Option<(String, u32)> = None;
    let mut current_region_macro: Option<(String, u32)> = None;
    let mut conn_depth: u32 = 0;

    let mut zone_conn_depth: Option<u32> = None;
    let mut zone_conn_name: String = String::new();
    let mut zone_pos: (f32, f32, f32) = (0.0, 0.0, 0.0);
    let mut zone_pos_set = false;
    let mut zone_ref: Option<String> = None;
    let mut offset_depth: u32 = 0;

    let mut region_conn_depth: Option<u32> = None;

    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,

            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "macro" => {
                    macro_depth += 1;
                    let cls = attr_value(e, "class");
                    if current_sector.is_none() && cls.as_deref() == Some("sector") {
                        if let Some(name) = attr_value(e, "name") {
                            let lc = name.trim().to_lowercase();
                            if active_sectors.contains(&lc) {
                                current_sector = Some((lc, macro_depth));
                            }
                        }
                    } else if current_region_macro.is_none() && cls.as_deref() == Some("region") {
                        if let Some(name) = attr_value(e, "name") {
                            let lc = name.trim().to_lowercase();
                            if !lc.is_empty() {
                                current_region_macro = Some((lc, macro_depth));
                            }
                        }
                    } else if zone_conn_depth.is_some() && zone_ref.is_none() {
                        zone_ref = attr_value(e, "ref");
                    } else if region_conn_depth.is_some()
                        && let Some((ref sec, _)) = current_sector
                        && let Some(r) = attr_value(e, "ref")
                    {
                        let r_lc = r.trim().to_lowercase();
                        if !r_lc.is_empty() {
                            out.sector_region_refs
                                .entry(sec.clone())
                                .or_default()
                                .push(r_lc);
                        }
                    }
                }
                "connection" if current_sector.is_some() => {
                    conn_depth += 1;
                    let r = attr_value(e, "ref").unwrap_or_default();
                    if zone_conn_depth.is_none() && r == "zones" {
                        zone_conn_depth = Some(conn_depth);
                        zone_conn_name = attr_value(e, "name")
                            .map(|s| s.trim().to_lowercase())
                            .unwrap_or_default();
                        zone_pos = (0.0, 0.0, 0.0);
                        zone_pos_set = false;
                        zone_ref = None;
                        offset_depth = 0;
                    } else if region_conn_depth.is_none() && r == "regions" {
                        region_conn_depth = Some(conn_depth);
                    }
                }
                "offset" if zone_conn_depth.is_some() => {
                    offset_depth += 1;
                }
                "region" => {
                    if let Some(r) = attr_value(e, "ref") {
                        let r_lc = r.trim().to_lowercase();
                        if !r_lc.is_empty() {
                            if let Some((ref rm, _)) = current_region_macro {
                                out.region_macro_to_def.insert(rm.clone(), r_lc.clone());
                            }
                            if let Some((ref sec, _)) = current_sector {
                                out.sector_region_refs
                                    .entry(sec.clone())
                                    .or_default()
                                    .push(r_lc);
                            }
                        }
                    }
                }
                _ => {}
            },

            Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "position" if zone_conn_depth.is_some() && offset_depth > 0 && !zone_pos_set => {
                    zone_pos.0 = parse_finite_f32(attr_value(e, "x"), 0.0);
                    zone_pos.1 = parse_finite_f32(attr_value(e, "y"), 0.0);
                    zone_pos.2 = parse_finite_f32(attr_value(e, "z"), 0.0);
                }
                "macro" if zone_conn_depth.is_some() && zone_ref.is_none() => {
                    zone_ref = attr_value(e, "ref");
                }
                "macro" if region_conn_depth.is_some() => {
                    if let (Some((sec, _)), Some(r)) = (&current_sector, attr_value(e, "ref")) {
                        let r_lc = r.trim().to_lowercase();
                        if !r_lc.is_empty() {
                            out.sector_region_refs
                                .entry(sec.clone())
                                .or_default()
                                .push(r_lc);
                        }
                    }
                }
                "region" => {
                    if let Some(r) = attr_value(e, "ref") {
                        let r_lc = r.trim().to_lowercase();
                        if !r_lc.is_empty() {
                            if let Some((ref rm, _)) = current_region_macro {
                                out.region_macro_to_def.insert(rm.clone(), r_lc.clone());
                            }
                            if let Some((ref sec, _)) = current_sector {
                                out.sector_region_refs
                                    .entry(sec.clone())
                                    .or_default()
                                    .push(r_lc);
                            }
                        }
                    }
                }
                _ => {}
            },

            Ok(Event::End(ref e)) => match e.name().as_ref() {
                "offset" if zone_conn_depth.is_some() && offset_depth > 0 => {
                    offset_depth -= 1;
                    if offset_depth == 0 {
                        zone_pos_set = true;
                    }
                }
                "connection" if current_sector.is_some() => {
                    if zone_conn_depth == Some(conn_depth) {
                        if let (Some((sec_lc, _)), Some(zm)) = (&current_sector, zone_ref.take()) {
                            let zm_lc = zm.trim().to_lowercase();
                            if !zm_lc.is_empty() {
                                out.zones.push((
                                    sec_lc.clone(),
                                    zm_lc,
                                    std::mem::take(&mut zone_conn_name),
                                    zone_pos,
                                ));
                            }
                        }
                        zone_conn_depth = None;
                        zone_conn_name.clear();
                        offset_depth = 0;
                    } else if region_conn_depth == Some(conn_depth) {
                        region_conn_depth = None;
                    }
                    conn_depth = conn_depth.saturating_sub(1);
                }
                "macro" => {
                    if let Some((_, sdepth)) = current_sector
                        && sdepth == macro_depth
                    {
                        current_sector = None;
                        conn_depth = 0;
                        zone_conn_depth = None;
                        region_conn_depth = None;
                    }
                    if let Some((_, rdepth)) = current_region_macro
                        && rdepth == macro_depth
                    {
                        current_region_macro = None;
                    }
                    macro_depth = macro_depth.saturating_sub(1);
                }
                _ => {}
            },

            Err(e) => {
                eprintln!(
                    "[map] parse_sectors_xml_filtered: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }

    out
}

// ============================================================================
// mapdefaults.xml / resourceareas.xml / region_definitions.xml parsers
// ============================================================================

/// mapdefaults.xml: `dataset macro (lowercase)` -> raw `<identification name="..."/>` string.
/// Preserves single `{p,t}`, composite `{p,t} {p,t}`, `(hint){p,t}`, and literal strings.
fn parse_sector_name_refs_raw_xml(xml: &str) -> HashMap<String, String> {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);

    let mut name_refs: HashMap<String, String> = HashMap::new();
    let mut current_macro: Option<String> = None;
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,

            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "dataset" => {
                    current_macro = attr_value(e, "macro")
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty());
                }
                "identification" => {
                    if let (Some(macro_name), Some(name_attr)) =
                        (&current_macro, attr_value(e, "name"))
                    {
                        let trimmed = name_attr.trim();
                        if !trimmed.is_empty() {
                            name_refs.insert(macro_name.clone(), trimmed.to_string());
                        }
                    }
                }
                _ => {}
            },

            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == "dataset" {
                    current_macro = None;
                }
            }

            Err(e) => {
                eprintln!(
                    "[map] parse_sector_name_refs_raw_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }

    name_refs
}

/// Parse a resource yield/tier string (named tier like `"high"` / `"veryhigh"`,
/// or numeric density fallback).
fn parse_resource_tier_or_yield(val: &str) -> Option<ResourceTier> {
    let trimmed = val.trim();
    if let Some(t) = ResourceTier::parse(trimmed) {
        return Some(t);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "lowest" | "minimal" => return Some(ResourceTier::VeryLow),
        "highest" | "extreme" | "maximum" => return Some(ResourceTier::VeryHigh),
        _ => {}
    }
    if let Ok(num) = trimmed.parse::<f32>()
        && num.is_finite()
        && num > 0.0
    {
        return Some(if num < 0.5 {
            ResourceTier::VeryLow
        } else if num < 2.0 {
            ResourceTier::Low
        } else if num < 10.0 {
            ResourceTier::Medium
        } else if num < 50.0 {
            ResourceTier::High
        } else {
            ResourceTier::VeryHigh
        });
    }
    None
}

/// Parse `libraries/resourceareas.xml` into `resourcearea_id_lc -> Vec<(ware_lc, ResourceTier)>`.
/// Supports both `<resourcearea id="..." ware="..." yield="..."/>` and nested
/// `<resourcearea id="..."><resource ware="..." yield="..."/></resourcearea>`.
fn parse_resourceareas_library_xml(xml: &str) -> HashMap<String, Vec<(String, ResourceTier)>> {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);

    let mut out: HashMap<String, Vec<(String, ResourceTier)>> = HashMap::new();
    let mut current_id: Option<String> = None;
    let mut current_list: Vec<(String, ResourceTier)> = Vec::new();
    let mut buf = Vec::new();

    let extract_ware_tier =
        |e: &quick_xml::events::BytesStart<'_>| -> Option<(String, ResourceTier)> {
            let ware = attr_value(e, "ware")
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())?;
            let tier_raw = attr_value(e, "yield")
                .or_else(|| attr_value(e, "tier"))
                .or_else(|| attr_value(e, "density"))?;
            let tier = parse_resource_tier_or_yield(&tier_raw)?;
            Some((ware, tier))
        };

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "resourcearea" => {
                    current_id = attr_value(e, "id")
                        .or_else(|| attr_value(e, "name"))
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty());
                    current_list.clear();
                    if let Some(pair) = extract_ware_tier(e) {
                        current_list.push(pair);
                    }
                }
                "resource" if current_id.is_some() => {
                    if let Some(pair) = extract_ware_tier(e) {
                        current_list.push(pair);
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "resourcearea" => {
                    if let Some(id) = attr_value(e, "id")
                        .or_else(|| attr_value(e, "name"))
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty())
                        && let Some(pair) = extract_ware_tier(e)
                    {
                        out.insert(id, vec![pair]);
                    }
                }
                "resource" if current_id.is_some() => {
                    if let Some(pair) = extract_ware_tier(e) {
                        current_list.push(pair);
                    }
                }
                _ => {}
            },
            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == "resourcearea" {
                    if let Some(id) = current_id.take()
                        && !current_list.is_empty()
                    {
                        out.insert(id, std::mem::take(&mut current_list));
                    }
                    current_list.clear();
                }
            }
            Err(e) => {
                eprintln!(
                    "[map] parse_resourceareas_library_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }

    out
}

/// Parse `libraries/region_definitions.xml` into `region_name_lc -> Vec<(ware_lc, ResourceTier)>`.
fn parse_region_definitions_xml(xml: &str) -> HashMap<String, Vec<(String, ResourceTier)>> {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);

    let mut out: HashMap<String, Vec<(String, ResourceTier)>> = HashMap::new();
    let mut current_region: Option<String> = None;
    let mut current_list: Vec<(String, ResourceTier)> = Vec::new();
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "region" => {
                    current_region = attr_value(e, "name")
                        .or_else(|| attr_value(e, "id"))
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty());
                    current_list.clear();
                }
                "resource" if current_region.is_some() => {
                    if let Some(ware) = attr_value(e, "ware")
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty())
                        && let Some(tier_raw) = attr_value(e, "yield")
                            .or_else(|| attr_value(e, "tier"))
                            .or_else(|| attr_value(e, "density"))
                        && let Some(tier) = parse_resource_tier_or_yield(&tier_raw)
                    {
                        current_list.push((ware, tier));
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => {
                if e.name().as_ref() == "resource"
                    && current_region.is_some()
                    && let Some(ware) = attr_value(e, "ware")
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty())
                    && let Some(tier_raw) = attr_value(e, "yield")
                        .or_else(|| attr_value(e, "tier"))
                        .or_else(|| attr_value(e, "density"))
                    && let Some(tier) = parse_resource_tier_or_yield(&tier_raw)
                {
                    current_list.push((ware, tier));
                }
            }
            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == "region" {
                    if let Some(name) = current_region.take()
                        && !current_list.is_empty()
                    {
                        out.insert(name, std::mem::take(&mut current_list));
                    }
                    current_list.clear();
                }
            }
            Err(e) => {
                eprintln!(
                    "[map] parse_region_definitions_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }

    out
}

/// mapdefaults.xml: sector dataset macro (lowercase) -> mineable resource areas.
/// Uses authoritative `resource_area_defs` from `libraries/resourceareas.xml`
/// first, falling back to `sphere_<size>_<ware...>_<tier>_<speed>` token parsing
/// (supporting multi-word wares and lowercasing `ware`).
fn parse_resource_areas_xml_with_defs(
    xml: &str,
    defs: &HashMap<String, Vec<(String, ResourceTier)>>,
) -> HashMap<String, Vec<SectorResource>> {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);

    let mut result: HashMap<String, Vec<SectorResource>> = HashMap::new();
    let mut current_macro: Option<String> = None;
    let mut current_areas: Vec<SectorResource> = Vec::new();
    let mut saw_resourceareas_block = false;
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "dataset" => {
                    current_macro = attr_value(e, "macro")
                        .map(|m| m.trim().to_lowercase())
                        .filter(|m| !m.is_empty());
                    current_areas.clear();
                    saw_resourceareas_block = false;
                }
                "resourceareas" if current_macro.is_some() => {
                    saw_resourceareas_block = true;
                }
                "resourcearea" if current_macro.is_some() => {
                    saw_resourceareas_block = true;
                    current_areas.extend(parse_resource_area_entries(e, defs));
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "resourceareas" if current_macro.is_some() => {
                    saw_resourceareas_block = true;
                }
                "resourcearea" if current_macro.is_some() => {
                    saw_resourceareas_block = true;
                    current_areas.extend(parse_resource_area_entries(e, defs));
                }
                _ => {}
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == "dataset" => {
                if let Some(macro_lc) = current_macro.take()
                    && saw_resourceareas_block
                {
                    result.insert(macro_lc, std::mem::take(&mut current_areas));
                }
                current_areas.clear();
                saw_resourceareas_block = false;
            }
            Err(e) => {
                eprintln!(
                    "[map] parse_resource_areas_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    result
}

/// Convenience wrapper without external `resourceareas.xml` definitions (used by unit tests).
#[cfg(test)]
fn parse_resource_areas_xml(xml: &str) -> HashMap<String, Vec<SectorResource>> {
    parse_resource_areas_xml_with_defs(xml, &HashMap::new())
}

fn parse_resource_area_entries(
    e: &quick_xml::events::BytesStart<'_>,
    defs: &HashMap<String, Vec<(String, ResourceTier)>>,
) -> Vec<SectorResource> {
    let Some(r) = attr_value(e, "ref") else {
        return Vec::new();
    };
    let ref_lc = r.trim().to_lowercase();
    if ref_lc.is_empty() {
        return Vec::new();
    }
    let amount = attr_value(e, "amount")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(1);

    // 1. Authoritative lookup from `libraries/resourceareas.xml`.
    if let Some(entries) = defs.get(&ref_lc) {
        return entries
            .iter()
            .map(|(ware, tier)| SectorResource {
                ware: ware.clone(),
                tier: *tier,
                amount,
            })
            .collect();
    }

    // 2. Fallback: `sphere_<size>_<ware...>_<tier>_<speed>` (supports multi-word wares).
    let parts: Vec<&str> = ref_lc.split('_').collect();
    if parts.len() < 5 || parts[0] != "sphere" {
        return Vec::new();
    }
    let Some(tier) = ResourceTier::parse(parts[parts.len() - 2]) else {
        return Vec::new();
    };
    let ware = parts[2..parts.len() - 2].join("_");
    if ware.is_empty() {
        return Vec::new();
    }
    vec![SectorResource { ware, tier, amount }]
}

// ============================================================================
// Translations XML parser (quick-xml 0.42 entity-safe accumulation)
// ============================================================================

/// Translation file: `(page_id, text_id)` -> raw trimmed display string.
///
/// Properly accumulates `Event::Text`, `Event::CData`, and `Event::GeneralRef`
/// (`&apos;`, `&amp;`, `&quot;`, `&lt;`, `&gt;`, `&#...;`) into a per-`<t>`
/// buffer and commits on `Event::End("t")` so entities never truncate entries.
fn parse_translations_xml_into(xml: &str, translations: &mut HashMap<(u32, u32), String>) {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    // Preserve whitespace around entity refs (`Foo &amp; Bar`); trim on `</t>`.
    reader.config_mut().trim_text(false);

    let mut current_page: Option<u32> = None;
    let mut current_text_id: Option<u32> = None;
    let mut text_buf = String::new();
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,

            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "page" => {
                    current_page = attr_value(e, "id").and_then(|s| s.trim().parse().ok());
                }
                "t" => {
                    current_text_id = attr_value(e, "id").and_then(|s| s.trim().parse().ok());
                    text_buf.clear();
                }
                _ => {}
            },

            Ok(Event::Text(ref e)) => {
                if current_page.is_some() && current_text_id.is_some() {
                    let decoded = e.xml10_content();
                    text_buf.push_str(decoded.as_ref());
                }
            }

            Ok(Event::CData(ref e)) => {
                if current_page.is_some() && current_text_id.is_some() {
                    text_buf.push_str(e.as_ref());
                }
            }

            Ok(Event::GeneralRef(ref e)) => {
                if current_page.is_some() && current_text_id.is_some() {
                    let name = e.xml10_content();
                    if let Some(resolved) = resolve_xml_general_ref(name.as_ref()) {
                        text_buf.push_str(&resolved);
                    } else {
                        text_buf.push('&');
                        text_buf.push_str(name.as_ref());
                        text_buf.push(';');
                    }
                }
            }

            Ok(Event::End(ref e)) => match e.name().as_ref() {
                "page" => {
                    current_page = None;
                    current_text_id = None;
                    text_buf.clear();
                }
                "t" => {
                    if let (Some(page_id), Some(text_id)) = (current_page, current_text_id.take()) {
                        let trimmed = text_buf.trim();
                        if !trimmed.is_empty() {
                            translations.insert((page_id, text_id), trimmed.to_string());
                        }
                    }
                    text_buf.clear();
                }
                _ => {}
            },

            Err(e) => {
                eprintln!(
                    "[map] parse_translations_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }

            _ => {}
        }
    }
}

#[cfg(test)]
fn parse_translations_xml(xml: &str) -> Result<HashMap<(u32, u32), String>, ParseError> {
    let mut translations = HashMap::new();
    parse_translations_xml_into(xml, &mut translations);
    Ok(translations)
}

/// Parse `{pageId,textId}` from a string like `{20004,10011}`.
fn parse_page_text_ref(s: &str) -> Option<(u32, u32)> {
    let inner = s.trim().strip_prefix('{')?.strip_suffix('}')?;
    if inner.contains('{') || inner.contains('}') {
        return None;
    }
    let (page, text) = inner.split_once(',')?;
    let page_id: u32 = page.trim().parse().ok()?;
    let text_id: u32 = text.trim().parse().ok()?;
    Some((page_id, text_id))
}

// ============================================================================
// Gate / Zone / Non-Gate / God / Superhighway XML parsers
// ============================================================================

/// zones.xml fallback: return deduplicated (from_sector_macro, to_sector_macro) gate pairs
/// when `galaxy.xml` has no explicit destination links.
fn parse_gate_connections_xml(
    xml: &str,
    sector_placements: &HashMap<String, (String, f32, f32)>,
) -> Vec<(String, String)> {
    let mut cluster_first: HashMap<String, String> = HashMap::new();
    for (sector, (cluster, ..)) in sector_placements {
        cluster_first
            .entry(cluster.to_lowercase())
            .or_insert_with(|| sector.clone());
    }

    let mut raw: Vec<(String, u32, u32)> = Vec::new();
    let mut macro_depth: u32 = 0;
    let mut zone_macro_depth: Option<u32> = None;
    let mut current_sector: Option<String> = None;
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "macro" => {
                    macro_depth += 1;
                    let class = attr_value(e, "class").unwrap_or_default();
                    if class == "zone" {
                        let name = attr_value(e, "name").unwrap_or_default();
                        current_sector = zone_name_to_sector_macro(&name).map(|s| s.to_lowercase());
                        zone_macro_depth = Some(macro_depth);
                    }
                }
                "connection" => {
                    if let Some(ref src) = current_sector
                        && let Some(conn_name) = attr_value(e, "name")
                        && let Some((from_n, to_n)) = parse_gate_cluster_nums(&conn_name)
                    {
                        raw.push((src.clone(), from_n, to_n));
                    }
                }
                _ => {}
            },
            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == "macro" {
                    if zone_macro_depth == Some(macro_depth) {
                        current_sector = None;
                        zone_macro_depth = None;
                    }
                    macro_depth = macro_depth.saturating_sub(1);
                }
            }
            Err(e) => {
                eprintln!(
                    "[map] parse_gate_connections_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }

    let mut gate_map: HashMap<(u32, u32), Vec<String>> = HashMap::new();
    for (sector, from_n, to_n) in &raw {
        gate_map
            .entry((*from_n, *to_n))
            .or_default()
            .push(sector.clone());
    }

    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut connections = Vec::new();

    for (sector_a, from_n, to_n) in &raw {
        let sector_b = gate_map
            .get(&(*to_n, *from_n))
            .and_then(|v| v.first())
            .map(String::as_str)
            .or_else(|| {
                let dest_cluster = format!("cluster_{:02}_macro", to_n);
                cluster_first.get(&dest_cluster).map(String::as_str)
            });

        if let Some(sb) = sector_b {
            let key = if sector_a.as_str() <= sb {
                (sector_a.clone(), sb.to_string())
            } else {
                (sb.to_string(), sector_a.clone())
            };
            if seen.insert(key) {
                connections.push((sector_a.clone(), sb.to_string()));
            }
        }
    }

    connections
}

/// One jumpgate parsed from a `zones.xml` zone macro.
#[derive(Debug, Clone, PartialEq)]
struct ParsedGate {
    x: f32,
    y: f32,
    z: f32,
    conn_name: String,
    rot: (f32, f32, f32),
    /// `false` if `<state active="false" />` (or `active="0"`) was nested under
    /// `<macro><properties>` for this gate connection.
    static_active_attr: bool,
}

/// Legacy fallback: extract `(sector_macro_lowercase, gate_conn_name_lowercase)` from a
/// `galaxy.xml` gate destination path following Egosoft `Cluster_XX_SectorYYY_connection`
/// naming conventions.
fn parse_galaxy_gate_path(path: &str) -> Option<(String, String)> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let gate_conn = segments.last()?.to_lowercase();
    if gate_conn.is_empty() || gate_conn == ".." {
        return None;
    }

    for &seg in segments.iter().rev().skip(1) {
        let low = seg.to_lowercase();
        if low.starts_with("cluster_")
            && low.contains("_sector")
            && let Some(stem) = low.strip_suffix("_connection")
        {
            return Some((format!("{stem}_macro"), gate_conn));
        }
    }

    for &seg in segments.iter().rev().skip(1) {
        let low = seg.to_lowercase();
        if let Some(start) = low.find("cluster_")
            && low[start..].contains("_sector")
            && let Some(stem) = low[start..].strip_suffix("_connection")
        {
            return Some((format!("{stem}_macro"), gate_conn));
        }
    }

    None
}

/// Standalone `galaxy.xml` gate-link parser (legacy fallback & unit tests).
#[cfg(test)]
fn parse_galaxy_gate_links_xml(xml: &str) -> Vec<((String, String), (String, String))> {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);

    let mut out = Vec::new();
    let mut conn_depth: u32 = 0;
    let mut dest_depth: Option<u32> = None;
    let mut current_from: Option<(String, String)> = None;
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) if e.name().as_ref() == "connection" => {
                conn_depth += 1;
                if dest_depth.is_none() && attr_value(e, "ref").as_deref() == Some("destination") {
                    dest_depth = Some(conn_depth);
                    current_from = attr_value(e, "path")
                        .as_deref()
                        .and_then(parse_galaxy_gate_path);
                }
            }
            Ok(Event::Empty(ref e)) | Ok(Event::Start(ref e))
                if e.name().as_ref() == "macro" && current_from.is_some() =>
            {
                if attr_value(e, "connection").as_deref() == Some("destination")
                    && let Some(to) = attr_value(e, "path")
                        .as_deref()
                        .and_then(parse_galaxy_gate_path)
                    && let Some(from) = current_from.clone()
                {
                    out.push((from, to));
                }
            }
            Ok(Event::End(ref e)) if e.name().as_ref() == "connection" => {
                if dest_depth == Some(conn_depth) {
                    dest_depth = None;
                    current_from = None;
                }
                conn_depth = conn_depth.saturating_sub(1);
            }
            Err(e) => {
                eprintln!(
                    "[map] parse_galaxy_gate_links_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }

    out
}

/// zones.xml: `sector_macro_lowercase` -> list of gates (`ParsedGate`) with
/// sector-relative positions (km), Euler rotations (deg), connection names, and
/// static active flags. Resolves owning sector via `UniverseGraph::resolve_zone_sector`
/// (authoritative `zone_to_sector` first, `zone_name_to_sector_macro` fallback).
fn parse_gate_positions_xml_with_graph(
    xml: &str,
    zone_positions: &HashMap<String, (f32, f32, f32)>,
    graph: &UniverseGraph,
    gate_dest_map: &HashMap<(String, String), (String, String)>,
) -> HashMap<String, Vec<ParsedGate>> {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);

    let mut result: HashMap<String, Vec<ParsedGate>> = HashMap::new();
    let mut current_sector: Option<String> = None;
    let mut current_zone_off: (f32, f32, f32) = (0.0, 0.0, 0.0);

    let mut macro_depth: u32 = 0;
    let mut zone_macro_depth: Option<u32> = None;
    let mut conn_depth: u32 = 0;
    let mut gate_conn_depth: Option<u32> = None;
    let mut offset_depth: u32 = 0;

    let mut gate_dest: Option<String> = None;
    let mut gate_pos: (f32, f32, f32) = (0.0, 0.0, 0.0);
    let mut gate_rot: (f32, f32, f32) = (0.0, 0.0, 0.0);
    let mut gate_static_active = true;
    let mut gate_pos_set = false;
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "macro" => {
                    macro_depth += 1;
                    if zone_macro_depth.is_none()
                        && attr_value(e, "class").as_deref() == Some("zone")
                    {
                        let name = attr_value(e, "name").unwrap_or_default();
                        current_sector = graph.resolve_zone_sector(&name);
                        current_zone_off = zone_positions
                            .get(&name.trim().to_lowercase())
                            .copied()
                            .unwrap_or((0.0, 0.0, 0.0));
                        zone_macro_depth = Some(macro_depth);
                    }
                }
                "connection" if current_sector.is_some() => {
                    conn_depth += 1;
                    if gate_conn_depth.is_none() {
                        let conn_ref = attr_value(e, "ref").unwrap_or_default();
                        let conn_name = attr_value(e, "name").unwrap_or_default();
                        let sec_lc = current_sector.as_deref().unwrap_or("");
                        let is_gate = conn_ref == "gates"
                            || parse_gate_cluster_nums(&conn_name).is_some()
                            || gate_dest_map
                                .contains_key(&(sec_lc.to_string(), conn_name.to_lowercase()));
                        if is_gate {
                            gate_conn_depth = Some(conn_depth);
                            gate_pos = (0.0, 0.0, 0.0);
                            gate_rot = (0.0, 0.0, 0.0);
                            gate_static_active = true;
                            gate_pos_set = false;
                            offset_depth = 0;
                            gate_dest = Some(conn_name);
                        }
                    }
                }
                "offset" if gate_conn_depth.is_some() => {
                    offset_depth += 1;
                }
                "state" if gate_conn_depth.is_some() => {
                    if let Some(active) = attr_value(e, "active")
                        && (active.eq_ignore_ascii_case("false") || active.trim() == "0")
                    {
                        gate_static_active = false;
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => {
                if gate_conn_depth.is_some() && e.name().as_ref() == "state" {
                    if let Some(active) = attr_value(e, "active")
                        && (active.eq_ignore_ascii_case("false") || active.trim() == "0")
                    {
                        gate_static_active = false;
                    }
                } else if gate_conn_depth.is_some() && offset_depth > 0 && !gate_pos_set {
                    match e.name().as_ref() {
                        "position" => {
                            gate_pos.0 = parse_finite_f32(attr_value(e, "x"), 0.0);
                            gate_pos.1 = parse_finite_f32(attr_value(e, "y"), 0.0);
                            gate_pos.2 = parse_finite_f32(attr_value(e, "z"), 0.0);
                        }
                        "quaternion" => {
                            let qx = parse_finite_f32(attr_value(e, "qx"), 0.0);
                            let qy = parse_finite_f32(attr_value(e, "qy"), 0.0);
                            let qz = parse_finite_f32(attr_value(e, "qz"), 0.0);
                            let qw = parse_finite_f32(attr_value(e, "qw"), 1.0);
                            let raw_q = glam::Quat::from_xyzw(qx, qy, qz, qw);
                            let q = if raw_q.length_squared() > 1e-12 {
                                raw_q.normalize()
                            } else {
                                glam::Quat::IDENTITY
                            };
                            let (yaw, pitch, roll) = q.to_euler(glam::EulerRot::YXZ);
                            gate_rot = (pitch.to_degrees(), yaw.to_degrees(), roll.to_degrees());
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(ref e)) => match e.name().as_ref() {
                "offset" if gate_conn_depth.is_some() && offset_depth > 0 => {
                    offset_depth -= 1;
                    if offset_depth == 0 {
                        gate_pos_set = true;
                    }
                }
                "connection" if current_sector.is_some() => {
                    if gate_conn_depth == Some(conn_depth) {
                        if let (Some(sector), Some(conn_name)) = (&current_sector, gate_dest.take())
                        {
                            result.entry(sector.clone()).or_default().push(ParsedGate {
                                x: (gate_pos.0 + current_zone_off.0) / 1000.0,
                                y: (gate_pos.1 + current_zone_off.1) / 1000.0,
                                z: (gate_pos.2 + current_zone_off.2) / 1000.0,
                                conn_name,
                                rot: gate_rot,
                                static_active_attr: gate_static_active,
                            });
                        }
                        gate_conn_depth = None;
                        offset_depth = 0;
                    }
                    conn_depth = conn_depth.saturating_sub(1);
                }
                "macro" => {
                    if zone_macro_depth == Some(macro_depth) {
                        current_sector = None;
                        current_zone_off = (0.0, 0.0, 0.0);
                        zone_macro_depth = None;
                        conn_depth = 0;
                        gate_conn_depth = None;
                        offset_depth = 0;
                    }
                    macro_depth = macro_depth.saturating_sub(1);
                }
                _ => {}
            },
            Err(e) => {
                eprintln!(
                    "[map] parse_gate_positions_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    result
}

#[cfg(test)]
fn parse_gate_positions_xml(
    xml: &str,
    zone_positions: &HashMap<String, (f32, f32, f32)>,
) -> HashMap<String, Vec<ParsedGate>> {
    let graph = UniverseGraph::default();
    let dest = HashMap::new();
    parse_gate_positions_xml_with_graph(xml, zone_positions, &graph, &dest)
}

/// `Zone003_Cluster_01_Sector001_macro` -> `Cluster_01_Sector001_macro`
pub fn zone_name_to_sector_macro(name: &str) -> Option<String> {
    if !name.starts_with("Zone") {
        return None;
    }
    let start = name.find("Cluster_")?;
    let s = &name[start..];
    if s.ends_with("_macro") {
        Some(s.to_string())
    } else {
        None
    }
}

/// Extract sector macro (lowercase) from a zone macro name.
/// `"zone001_cluster_05_sector001_macro"` -> `"cluster_05_sector001_macro"`
fn zone_macro_to_sector_lower(mac: &str) -> Option<String> {
    let lower = mac.to_lowercase();
    lower.find("cluster_").map(|pos| lower[pos..].to_string())
}

/// Extract sector macro (lowercase) from a SHCon zone macro name.
/// `"tzoneCluster_01_Sector002SHCon5_GateZone_macro"` -> `"cluster_01_sector002_macro"`
fn shcon_zone_to_sector_macro_lower(zm: &str) -> Option<String> {
    let lower = zm.to_lowercase();
    let start = lower.find("cluster_")?;
    let rest = &lower[start..];
    let end = rest.find("shcon")?;
    Some(format!("{}_macro", &rest[..end]))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShRole {
    Entry,
    Exit,
}

/// god.xml: fixed object placements.
/// Returns `(sector_macro_lowercase, x_km, y_km, z_km, kind, display_name, raw_macro_ref)`.
/// Tracks explicit `<object>` nesting depth and adds `zone_positions[zone]` when
/// `<location class="zone"/>`.
fn parse_god_xml_with_graph(
    xml: &str,
    graph: &UniverseGraph,
    zone_positions: &HashMap<String, (f32, f32, f32)>,
) -> Vec<(String, f32, f32, f32, StaticObjectKind, String, String)> {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);

    let mut result = Vec::new();
    let mut obj_depth: u32 = 0;
    let mut entry_obj_depth: Option<u32> = None;
    let mut loc_sec: Option<String> = None;
    let mut loc_zone_off: (f32, f32, f32) = (0.0, 0.0, 0.0);
    let mut obj_pos: Option<(f32, f32, f32)> = None;
    let mut obj_mac: Option<String> = None;
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "object" => {
                    obj_depth += 1;
                    if entry_obj_depth.is_none() && attr_value(e, "id").is_some() {
                        entry_obj_depth = Some(obj_depth);
                        loc_sec = None;
                        loc_zone_off = (0.0, 0.0, 0.0);
                        obj_pos = None;
                        obj_mac = None;
                    } else if entry_obj_depth.is_some() && obj_mac.is_none() {
                        obj_mac = attr_value(e, "macro");
                    }
                }
                "location" if entry_obj_depth.is_some() => {
                    let cls = attr_value(e, "class").unwrap_or_default();
                    let mac = attr_value(e, "macro").unwrap_or_default();
                    let mac_lc = mac.trim().to_lowercase();
                    if cls.eq_ignore_ascii_case("sector") {
                        loc_sec = (!mac_lc.is_empty()).then_some(mac_lc);
                        loc_zone_off = (0.0, 0.0, 0.0);
                    } else if cls.eq_ignore_ascii_case("zone") {
                        loc_sec = graph.resolve_zone_sector(&mac);
                        loc_zone_off = zone_positions
                            .get(&mac_lc)
                            .copied()
                            .unwrap_or((0.0, 0.0, 0.0));
                    } else {
                        loc_sec = graph.resolve_zone_sector(&mac);
                        loc_zone_off = (0.0, 0.0, 0.0);
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) if entry_obj_depth.is_some() => match e.name().as_ref() {
                "location" => {
                    let cls = attr_value(e, "class").unwrap_or_default();
                    let mac = attr_value(e, "macro").unwrap_or_default();
                    let mac_lc = mac.trim().to_lowercase();
                    if cls.eq_ignore_ascii_case("sector") {
                        loc_sec = (!mac_lc.is_empty()).then_some(mac_lc);
                        loc_zone_off = (0.0, 0.0, 0.0);
                    } else if cls.eq_ignore_ascii_case("zone") {
                        loc_sec = graph.resolve_zone_sector(&mac);
                        loc_zone_off = zone_positions
                            .get(&mac_lc)
                            .copied()
                            .unwrap_or((0.0, 0.0, 0.0));
                    } else {
                        loc_sec = graph.resolve_zone_sector(&mac);
                        loc_zone_off = (0.0, 0.0, 0.0);
                    }
                }
                "position" => {
                    let x = parse_finite_f32(attr_value(e, "x"), 0.0);
                    let y = parse_finite_f32(attr_value(e, "y"), 0.0);
                    let z = parse_finite_f32(attr_value(e, "z"), 0.0);
                    obj_pos = Some((x, y, z));
                }
                "object" if obj_mac.is_none() => {
                    obj_mac = attr_value(e, "macro");
                }
                _ => {}
            },
            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == "object" {
                    if entry_obj_depth == Some(obj_depth) {
                        if let (Some(sec), Some((x, y, z)), Some(mac)) =
                            (loc_sec.take(), obj_pos.take(), obj_mac.take())
                            && !crate::save_parser::sector_chunk::is_vault_macro(&mac)
                        {
                            let kind = classify_static_object(&mac);
                            let name = macro_to_display_name(&mac);
                            result.push((
                                sec,
                                (x + loc_zone_off.0) / 1000.0,
                                (y + loc_zone_off.1) / 1000.0,
                                (z + loc_zone_off.2) / 1000.0,
                                kind,
                                name,
                                mac,
                            ));
                        }
                        entry_obj_depth = None;
                        loc_zone_off = (0.0, 0.0, 0.0);
                    }
                    obj_depth = obj_depth.saturating_sub(1);
                }
            }
            Err(e) => {
                eprintln!(
                    "[map] parse_god_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    result
}

/// Classify a static object by its macro reference name.
fn classify_static_object(macro_ref: &str) -> StaticObjectKind {
    let lower = macro_ref.to_lowercase();
    if lower.contains("station")
        || lower.contains("dock")
        || lower.contains("platform")
        || lower.contains("_hq")
    {
        StaticObjectKind::Station
    } else if lower.contains("resource")
        || lower.contains("asteroid")
        || lower.contains("gas")
        || lower.contains("field")
        || lower.contains("debris")
    {
        StaticObjectKind::ResourceZone
    } else {
        StaticObjectKind::Anomaly
    }
}

/// zones.xml: `sector_macro_lowercase` -> non-gate object positions
/// `(x, y, z in km, kind, display name, raw macro ref)`.
fn parse_non_gate_objects_xml_with_graph(
    xml: &str,
    zone_positions: &HashMap<String, (f32, f32, f32)>,
    graph: &UniverseGraph,
    gate_dest_map: &HashMap<(String, String), (String, String)>,
) -> NonGateObjectMap {
    let input = strip_bom_str(xml);
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(true);

    let mut result: NonGateObjectMap = HashMap::new();
    let mut current_sector: Option<String> = None;
    let mut current_zone_off: (f32, f32, f32) = (0.0, 0.0, 0.0);

    let mut macro_depth: u32 = 0;
    let mut zone_macro_depth: Option<u32> = None;
    let mut conn_depth: u32 = 0;
    let mut obj_conn_depth: Option<u32> = None;
    let mut offset_depth: u32 = 0;
    let mut obj_pos_set = false;
    let mut obj_pos: (f32, f32, f32) = (0.0, 0.0, 0.0);
    let mut obj_macro: Option<String> = None;
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "macro" => {
                    macro_depth += 1;
                    if zone_macro_depth.is_none()
                        && attr_value(e, "class").as_deref() == Some("zone")
                    {
                        let name = attr_value(e, "name").unwrap_or_default();
                        current_sector = graph.resolve_zone_sector(&name);
                        current_zone_off = zone_positions
                            .get(&name.trim().to_lowercase())
                            .copied()
                            .unwrap_or((0.0, 0.0, 0.0));
                        zone_macro_depth = Some(macro_depth);
                    } else if obj_conn_depth.is_some() && obj_macro.is_none() {
                        obj_macro = attr_value(e, "ref");
                    }
                }
                "connection" if current_sector.is_some() => {
                    conn_depth += 1;
                    if obj_conn_depth.is_none() {
                        let conn_ref = attr_value(e, "ref").unwrap_or_default();
                        let conn_name = attr_value(e, "name").unwrap_or_default();
                        let sec_lc = current_sector.as_deref().unwrap_or("");
                        let is_gate = conn_ref == "gates"
                            || conn_ref.ends_with("_gate")
                            || parse_gate_cluster_nums(&conn_name).is_some()
                            || gate_dest_map
                                .contains_key(&(sec_lc.to_string(), conn_name.to_lowercase()));
                        if !is_gate && !conn_ref.is_empty() {
                            obj_conn_depth = Some(conn_depth);
                            obj_pos = (0.0, 0.0, 0.0);
                            obj_pos_set = false;
                            offset_depth = 0;
                            obj_macro = None;
                        }
                    }
                }
                "offset" if obj_conn_depth.is_some() => {
                    offset_depth += 1;
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "position" if obj_conn_depth.is_some() && offset_depth > 0 && !obj_pos_set => {
                    obj_pos.0 = parse_finite_f32(attr_value(e, "x"), 0.0);
                    obj_pos.1 = parse_finite_f32(attr_value(e, "y"), 0.0);
                    obj_pos.2 = parse_finite_f32(attr_value(e, "z"), 0.0);
                }
                "macro" if obj_conn_depth.is_some() && obj_macro.is_none() => {
                    obj_macro = attr_value(e, "ref");
                }
                _ => {}
            },
            Ok(Event::End(ref e)) => match e.name().as_ref() {
                "offset" if obj_conn_depth.is_some() && offset_depth > 0 => {
                    offset_depth -= 1;
                    if offset_depth == 0 {
                        obj_pos_set = true;
                    }
                }
                "connection" if current_sector.is_some() => {
                    if obj_conn_depth == Some(conn_depth) {
                        if let (Some(sector), Some(macro_ref)) = (&current_sector, obj_macro.take())
                        {
                            let kind = classify_static_object(&macro_ref);
                            let name = macro_to_display_name(&macro_ref);
                            result.entry(sector.clone()).or_default().push((
                                (obj_pos.0 + current_zone_off.0) / 1000.0,
                                (obj_pos.1 + current_zone_off.1) / 1000.0,
                                (obj_pos.2 + current_zone_off.2) / 1000.0,
                                kind,
                                name,
                                macro_ref,
                            ));
                        }
                        obj_conn_depth = None;
                        offset_depth = 0;
                    }
                    conn_depth = conn_depth.saturating_sub(1);
                }
                "macro" => {
                    if zone_macro_depth == Some(macro_depth) {
                        current_sector = None;
                        current_zone_off = (0.0, 0.0, 0.0);
                        zone_macro_depth = None;
                        conn_depth = 0;
                        obj_conn_depth = None;
                        offset_depth = 0;
                    }
                    macro_depth = macro_depth.saturating_sub(1);
                }
                _ => {}
            },
            Err(e) => {
                eprintln!(
                    "[map] parse_non_gate_objects_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    result
}

/// `connection_ClusterGate001To004` -> `(1, 4)`
/// `connection_ClusterGate031To601b` -> `(31, 601)`
/// `connection_ClusterGate009to015` -> `(9, 15)` (case-insensitive `to`).
fn parse_gate_cluster_nums(name: &str) -> Option<(u32, u32)> {
    let lower = name.to_lowercase();
    let inner = lower.strip_prefix("connection_clustergate")?;
    let sep = inner.find("to")?;
    let from = leading_digits_u32(&inner[..sep])?;
    let to = leading_digits_u32(&inner[sep + 2..])?;
    Some((from, to))
}

/// Parse the leading ASCII-digit run of `s` (e.g. `"601b"` -> `601`, `"031"` -> `31`).
fn leading_digits_u32(s: &str) -> Option<u32> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Derive `(page_id=20004, text_id)` from macro name pattern `Cluster_N_SectorM_macro`.
/// Uses checked arithmetic so huge modded cluster numbers never overflow.
fn derive_sector_text_id(macro_name: &str) -> Option<(u32, u32)> {
    let lower = macro_name.to_lowercase();
    let rest = lower.strip_prefix("cluster_")?;
    let sep = rest.find("_sector")?;
    let cluster_num: u32 = rest[..sep].parse().ok()?;
    let after_sector = &rest[sep + 7..];
    let sector_part = after_sector.trim_end_matches("_macro");
    let sector_num: u32 = sector_part.parse().ok()?;
    let text_id = cluster_num
        .checked_mul(10_000)?
        .checked_add(sector_num.checked_mul(10)?)?
        .checked_add(1)?;
    Some((20004, text_id))
}

/// Fallback: convert `Cluster_01_Sector001_macro` -> `"Cluster 01 Sector001"`.
fn macro_to_display_name(s: &str) -> String {
    s.trim_end_matches("_macro").replace('_', " ")
}

/// Resolve a translation lookup into a clean display name via `x4_display_name`.
fn resolve_display_name(raw: &str, translations: &HashMap<(u32, u32), String>) -> String {
    map_domain::translations::x4_display_name(raw, translations)
}

/// Resolve a static object's display name from its macro's `<identification>` ref.
fn resolve_static_object_name(
    macro_ref: &str,
    macro_identifications: &HashMap<String, String>,
    translations: &HashMap<(u32, u32), String>,
    fallback: &str,
) -> String {
    if let Some(id_ref) = macro_identifications.get(&macro_ref.to_lowercase()) {
        let display = resolve_display_name(id_ref, translations);
        if !display.is_empty() && !display.starts_with('{') {
            return display;
        }
    }
    fallback.to_string()
}

// ============================================================================
// Single-file test fixture parsers (`parse_galaxy`, `parse_sector_objects`)
// ============================================================================

/// Parse a combined single-file galaxy XML (fixture format used in tests).
pub fn parse_galaxy(path: &Path) -> Result<Universe, ParseError> {
    let xml_str = std::fs::read_to_string(path)?;
    parse_galaxy_str(&xml_str)
}

fn parse_galaxy_str(xml_str: &str) -> Result<Universe, ParseError> {
    let input = strip_bom_str(xml_str);
    let mut xml = Reader::from_str(input);
    xml.config_mut().trim_text(true);

    let mut cluster_positions: HashMap<String, (f32, f32)> = HashMap::new();
    let mut sector_to_cluster: HashMap<String, String> = HashMap::new();
    let mut sector_props: HashMap<String, (String, Option<String>)> = HashMap::new();

    #[derive(Debug, Clone, PartialEq)]
    enum MacroCtx {
        None,
        Galaxy,
        Cluster(String),
        Sector(String),
        Other,
    }

    let mut ctx = MacroCtx::None;
    let mut in_galaxy_conn = false;
    let mut gconn_cluster_ref: Option<String> = None;
    let mut gconn_position: Option<(f32, f32)> = None;
    let mut in_offset = false;
    let mut buf = Vec::new();

    loop {
        buf.clear();
        let ev = xml.read_event_into(&mut buf)?;
        match ev {
            Event::Eof => break,

            Event::Start(ref e) => {
                let tag = e.name();
                match tag.as_ref() {
                    "macro" => match attr_value(e, "class").as_deref() {
                        Some("galaxy") => ctx = MacroCtx::Galaxy,
                        Some("cluster") => {
                            ctx = MacroCtx::Cluster(attr_value(e, "name").unwrap_or_default())
                        }
                        Some("sector") => {
                            ctx = MacroCtx::Sector(attr_value(e, "name").unwrap_or_default())
                        }
                        Some(_) => ctx = MacroCtx::Other,
                        None => {}
                    },
                    "connection" => {
                        if ctx == MacroCtx::Galaxy {
                            in_galaxy_conn = true;
                            gconn_cluster_ref = None;
                            gconn_position = None;
                        }
                    }
                    "offset" => {
                        in_offset = true;
                    }
                    "identification" => {
                        if let MacroCtx::Sector(ref mname) = ctx
                            && let Some(name) = attr_value(e, "name")
                        {
                            sector_props
                                .entry(mname.clone())
                                .or_insert_with(|| (String::new(), None))
                                .0 = name;
                        }
                    }
                    "owner" => {
                        if let MacroCtx::Sector(ref mname) = ctx
                            && let Some(faction) = attr_value(e, "exact")
                        {
                            sector_props
                                .entry(mname.clone())
                                .or_insert_with(|| (String::new(), None))
                                .1 = Some(faction);
                        }
                    }
                    _ => {}
                }
            }

            Event::Empty(ref e) => {
                let tag = e.name();
                match tag.as_ref() {
                    "macro" => {
                        let conn = attr_value(e, "connection");
                        let mref = attr_value(e, "ref");
                        match conn.as_deref() {
                            Some("cluster") if in_galaxy_conn => {
                                gconn_cluster_ref = mref;
                            }
                            Some("sector") => {
                                if let MacroCtx::Cluster(ref cname) = ctx
                                    && let Some(sref) = mref
                                {
                                    sector_to_cluster.insert(sref, cname.clone());
                                }
                            }
                            _ => {}
                        }
                    }
                    "position" if in_offset && in_galaxy_conn => {
                        let x = parse_finite_f32(attr_value(e, "x"), 0.0);
                        let z = parse_finite_f32(attr_value(e, "z"), 0.0);
                        gconn_position = Some((x, z));
                    }
                    "identification" => {
                        if let MacroCtx::Sector(ref mname) = ctx
                            && let Some(name) = attr_value(e, "name")
                        {
                            sector_props
                                .entry(mname.clone())
                                .or_insert_with(|| (String::new(), None))
                                .0 = name;
                        }
                    }
                    "owner" => {
                        if let MacroCtx::Sector(ref mname) = ctx
                            && let Some(faction) = attr_value(e, "exact")
                        {
                            sector_props
                                .entry(mname.clone())
                                .or_insert_with(|| (String::new(), None))
                                .1 = Some(faction);
                        }
                    }
                    _ => {}
                }
            }

            Event::End(ref e) => {
                let tag = e.name();
                match tag.as_ref() {
                    "offset" => {
                        in_offset = false;
                    }
                    "connection" if in_galaxy_conn && ctx == MacroCtx::Galaxy => {
                        if let (Some(cref), Some(pos)) =
                            (gconn_cluster_ref.take(), gconn_position.take())
                        {
                            cluster_positions.insert(cref, pos);
                        }
                        in_galaxy_conn = false;
                    }
                    "macro" => {
                        ctx = MacroCtx::None;
                        in_galaxy_conn = false;
                    }
                    _ => {}
                }
            }

            _ => {}
        }
    }

    let mut sectors = Vec::new();
    let mut id_counter = 0u32;
    let mut faction_ids: HashMap<String, FactionId> = HashMap::new();
    let mut next_faction_id: u32 = 0;

    for (sector_macro, cluster_name) in &sector_to_cluster {
        let (name, faction_str) = sector_props.get(sector_macro).cloned().unwrap_or_default();

        let (x, z) = cluster_positions
            .get(cluster_name)
            .copied()
            .unwrap_or((0.0, 0.0));

        let map_position = Vec2::new(x / 1_000_000.0, z / 1_000_000.0);

        id_counter += 1;
        let faction = faction_str.map(|name| {
            *faction_ids.entry(name).or_insert_with(|| {
                next_faction_id += 1;
                FactionId(next_faction_id)
            })
        });

        sectors.push(Sector {
            id: SectorId(id_counter),
            name,
            faction,
            map_position,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
    }

    Ok(Universe {
        sectors,
        current_locale: 44,
        ..Universe::default()
    })
}

/// Parse a sector XML file and return all static objects in the zone connections.
pub fn parse_sector_objects(path: &Path) -> Result<Vec<StaticObject>, ParseError> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut xml = Reader::from_reader(reader);
    xml.config_mut().trim_text(true);

    let mut objects: Vec<StaticObject> = Vec::new();
    let mut id_counter = 0u32;
    let mut faction_ids: HashMap<String, FactionId> = HashMap::new();
    let mut next_faction_id: u32 = 0;

    let mut in_zone_macro = false;
    let mut in_object_conn = false;
    let mut in_offset = false;

    let mut pending_pos: Option<Vec3> = None;
    let mut pending_name: Option<String> = None;
    let mut pending_faction: Option<String> = None;
    let mut pending_kind: Option<StaticObjectKind> = None;

    let mut buf = Vec::new();

    loop {
        buf.clear();
        let ev = xml.read_event_into(&mut buf)?;
        match ev {
            Event::Eof => break,

            Event::Start(ref e) => {
                let tag = e.name();
                match tag.as_ref() {
                    "macro" => {
                        if attr_value(e, "class").as_deref() == Some("zone") {
                            in_zone_macro = true;
                        }
                    }
                    "connection" if in_zone_macro => {
                        if attr_value(e, "ref").as_deref() == Some("object") {
                            in_object_conn = true;
                            pending_pos = None;
                            pending_name = None;
                            pending_faction = None;
                            pending_kind = None;
                        }
                    }
                    "offset" if in_object_conn => {
                        in_offset = true;
                    }
                    _ => {}
                }
            }

            Event::Empty(ref e) => {
                let tag = e.name();
                match tag.as_ref() {
                    "position" if in_offset && in_object_conn => {
                        let x = parse_finite_f32(attr_value(e, "x"), 0.0);
                        let y = parse_finite_f32(attr_value(e, "y"), 0.0);
                        let z = parse_finite_f32(attr_value(e, "z"), 0.0);
                        pending_pos = Some(Vec3::new(x, y, z));
                    }
                    "identification" if in_object_conn => {
                        pending_name = attr_value(e, "name");
                    }
                    "owner" if in_object_conn => {
                        pending_faction = attr_value(e, "exact");
                    }
                    "type" if in_object_conn => {
                        pending_kind = attr_value(e, "class").map(|c| match c.as_str() {
                            "station" => StaticObjectKind::Station,
                            "gate" => StaticObjectKind::Gate,
                            "resourcezone" => StaticObjectKind::ResourceZone,
                            _ => StaticObjectKind::Anomaly,
                        });
                    }
                    _ => {}
                }
            }

            Event::End(ref e) => {
                let tag = e.name();
                match tag.as_ref() {
                    "offset" => {
                        in_offset = false;
                    }
                    "connection" if in_object_conn => {
                        if let (Some(pos), Some(name), Some(kind)) =
                            (pending_pos.take(), pending_name.take(), pending_kind.take())
                        {
                            id_counter += 1;
                            let faction = pending_faction.take().map(|name| {
                                *faction_ids.entry(name).or_insert_with(|| {
                                    next_faction_id += 1;
                                    FactionId(next_faction_id)
                                })
                            });
                            objects.push(StaticObject {
                                id: ObjectId(id_counter),
                                kind,
                                position: pos,
                                faction,
                                name,
                                rotation: None,
                                is_inactive: false,
                                details: vec![],
                            });
                        }
                        in_object_conn = false;
                    }
                    "macro" if in_zone_macro => {
                        in_zone_macro = false;
                    }
                    _ => {}
                }
            }

            _ => {}
        }
    }

    Ok(objects)
}

// ============================================================================
// Library XML parsers (wares, waregroups, jobs, production wares)
// ============================================================================

/// Parse `libraries/wares.xml`. Returns `ware_id (lowercase) -> display name`.
/// Runs every name through `x4_display_name` (fixing raw `{p,t}` and `(hint)` leaks);
/// unknown pure `{p,t}` refs fall back to the raw ware id so the UI is never empty.
pub fn parse_ware_names_xml(
    xml: &[u8],
    translations: &HashMap<(u32, u32), String>,
) -> HashMap<String, String> {
    let input = strip_bom_bytes(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, String> = HashMap::new();
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) if e.name().as_ref() == "ware" => {
                let Some(id) = attr_value(e, "id") else {
                    continue;
                };
                let id_lc = id.trim().to_lowercase();
                if id_lc.is_empty() {
                    continue;
                }
                let name_attr = attr_value(e, "name").unwrap_or_default();
                let display = resolve_raw_or_fallback(&name_attr, translations, &id_lc);
                out.insert(id_lc, display);
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_ware_names_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    out
}

/// Parse `libraries/wares.xml` `factoryname=` refs into `ware_id -> display name`.
pub fn parse_ware_factory_names_xml(
    xml: &[u8],
    translations: &HashMap<(u32, u32), String>,
) -> HashMap<String, String> {
    let input = strip_bom_bytes(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, String> = HashMap::new();
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) if e.name().as_ref() == "ware" => {
                let Some(id) = attr_value(e, "id") else {
                    continue;
                };
                let Some(fname) = attr_value(e, "factoryname") else {
                    continue;
                };
                let display = resolve_raw_or_fallback(&fname, translations, "");
                if display.is_empty() {
                    continue;
                }
                out.insert(id.trim().to_lowercase(), display);
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_ware_factory_names_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    out
}

/// Parse `libraries/wares.xml` `group=` attribute into `ware_id (lowercase) -> group_id (lowercase)`.
pub fn parse_ware_to_group_xml(xml: &[u8]) -> HashMap<String, String> {
    let input = strip_bom_bytes(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, String> = HashMap::new();
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) if e.name().as_ref() == "ware" => {
                if let (Some(id), Some(group)) = (attr_value(e, "id"), attr_value(e, "group"))
                    && !group.trim().is_empty()
                {
                    out.insert(id.trim().to_lowercase(), group.trim().to_lowercase());
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_ware_to_group_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    out
}

/// Parse a non-negative whole-credit price attribute (`u64`), falling back to
/// rounded `f64` (clamping negative values to `0`) when mods author decimals.
fn parse_u64_price(val: Option<String>) -> Option<u64> {
    let s = val?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(v) = trimmed.parse::<u64>() {
        return Some(v);
    }
    if let Ok(v) = trimmed.parse::<i64>() {
        return Some(v.max(0) as u64);
    }
    if let Ok(f) = trimmed.parse::<f64>()
        && f.is_finite()
    {
        return Some(if f <= 0.0 { 0 } else { f.round() as u64 });
    }
    None
}

/// Parse `libraries/wares.xml` reference price bands (`<price min="..." average="..." max="..."/>`)
/// into `ware_id (lowercase) -> WarePrice`.
///
/// Tracks XML element depth so ONLY a direct `<price>` child of a top-level
/// `<ware id="...">` is captured, never confused by nested
/// `<production><primary><ware ware="..."/></primary></production>` elements.
pub fn parse_ware_prices_xml(xml: &[u8]) -> HashMap<String, WarePrice> {
    let input = strip_bom_bytes(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, WarePrice> = HashMap::new();
    let mut buf = Vec::new();
    let mut xml_depth: u32 = 0;
    let mut active_ware: Option<(u32, String)> = None;

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                xml_depth += 1;
                match e.name().as_ref() {
                    "ware" if active_ware.is_none() => {
                        if let Some(id) = attr_value(e, "id") {
                            let id_lc = id.trim().to_lowercase();
                            if !id_lc.is_empty() {
                                active_ware = Some((xml_depth, id_lc));
                            }
                        }
                    }
                    "price" => {
                        if let Some((ware_depth, ref ware_id)) = active_ware
                            && xml_depth == ware_depth + 1
                            && let Some(average) = parse_u64_price(attr_value(e, "average"))
                        {
                            let min = parse_u64_price(attr_value(e, "min"))
                                .unwrap_or(average)
                                .min(average);
                            let max = parse_u64_price(attr_value(e, "max"))
                                .unwrap_or(average)
                                .max(average);
                            out.insert(ware_id.clone(), WarePrice { min, average, max });
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) => {
                let elem_depth = xml_depth + 1;
                if e.name().as_ref() == "price"
                    && let Some((ware_depth, ref ware_id)) = active_ware
                    && elem_depth == ware_depth + 1
                    && let Some(average) = parse_u64_price(attr_value(e, "average"))
                {
                    let min = parse_u64_price(attr_value(e, "min"))
                        .unwrap_or(average)
                        .min(average);
                    let max = parse_u64_price(attr_value(e, "max"))
                        .unwrap_or(average)
                        .max(average);
                    out.insert(ware_id.clone(), WarePrice { min, average, max });
                }
            }
            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == "ware"
                    && active_ware.as_ref().is_some_and(|(d, _)| *d == xml_depth)
                {
                    active_ware = None;
                }
                xml_depth = xml_depth.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_ware_prices_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    out
}

/// Parse `libraries/wares.xml` unit cargo volumes (`volume="..."`) into
/// `ware_id (lowercase) -> volume (m³)`.
pub fn parse_ware_volumes_xml(xml: &[u8]) -> HashMap<String, u64> {
    let input = strip_bom_bytes(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, u64> = HashMap::new();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) if e.name().as_ref() == "ware" => {
                if let Some(id) = attr_value(e, "id")
                    && let Some(vol) = parse_u64_price(attr_value(e, "volume"))
                    && vol > 0
                {
                    let id_lc = id.trim().to_lowercase();
                    if !id_lc.is_empty() {
                        out.insert(id_lc, vol);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_ware_volumes_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    out
}

/// Parse `libraries/wares.xml` build-resource costs per `<component ref="..."/>`
/// macro, returning `macro_name (lowercase) -> build_value_cr (u64)`.
///
/// Prefers `<production method="default">` when multiple production methods are
/// defined, falling back to the first `<production>` block.
pub fn parse_macro_build_values_xml(
    xml: &[u8],
    ware_prices: &HashMap<String, WarePrice>,
) -> HashMap<String, u64> {
    let input = strip_bom_bytes(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, u64> = HashMap::new();
    let mut buf = Vec::new();

    let mut xml_depth: u32 = 0;
    let mut ware_depth: Option<u32> = None;
    let mut component_ref: Option<String> = None;
    let mut best_value_cr: Option<u64> = None;
    let mut best_is_default = false;

    let mut prod_depth: Option<u32> = None;
    let mut prod_is_default = false;
    let mut prod_value_cr: u64 = 0;
    let mut primary_depth: Option<u32> = None;

    let finish_ware = |comp_ref: &mut Option<String>,
                       best_val: &mut Option<u64>,
                       best_def: &mut bool,
                       out: &mut HashMap<String, u64>| {
        if let (Some(mac), Some(val)) = (comp_ref.take(), best_val.take())
            && val > 0
        {
            out.insert(mac, val);
        }
        *best_def = false;
    };

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                xml_depth += 1;
                match e.name().as_ref() {
                    "ware" if ware_depth.is_none() => {
                        ware_depth = Some(xml_depth);
                        component_ref = None;
                        best_value_cr = None;
                        best_is_default = false;
                    }
                    "production" if ware_depth.is_some_and(|wd| xml_depth == wd + 1) => {
                        prod_depth = Some(xml_depth);
                        prod_is_default = attr_value(e, "method")
                            .as_deref()
                            .is_some_and(|m| m.eq_ignore_ascii_case("default"));
                        prod_value_cr = 0;
                    }
                    "primary" if prod_depth.is_some_and(|pd| xml_depth == pd + 1) => {
                        primary_depth = Some(xml_depth);
                    }
                    "ware" if primary_depth.is_some_and(|prd| xml_depth == prd + 1) => {
                        if let Some(rw) = attr_value(e, "ware")
                            && let Some(amt) = parse_u64_price(attr_value(e, "amount"))
                            && let Some(wp) = ware_prices.get(&rw.trim().to_lowercase())
                        {
                            prod_value_cr =
                                prod_value_cr.saturating_add(amt.saturating_mul(wp.average));
                        }
                    }
                    "component" if ware_depth.is_some_and(|wd| xml_depth == wd + 1) => {
                        if let Some(r) = attr_value(e, "ref") {
                            let r_lc = r.trim().to_lowercase();
                            if !r_lc.is_empty() {
                                component_ref = Some(r_lc);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) => {
                let elem_depth = xml_depth + 1;
                match e.name().as_ref() {
                    "ware" if primary_depth.is_some_and(|prd| elem_depth == prd + 1) => {
                        if let Some(rw) = attr_value(e, "ware")
                            && let Some(amt) = parse_u64_price(attr_value(e, "amount"))
                            && let Some(wp) = ware_prices.get(&rw.trim().to_lowercase())
                        {
                            prod_value_cr =
                                prod_value_cr.saturating_add(amt.saturating_mul(wp.average));
                        }
                    }
                    "component" if ware_depth.is_some_and(|wd| elem_depth == wd + 1) => {
                        if let Some(r) = attr_value(e, "ref") {
                            let r_lc = r.trim().to_lowercase();
                            if !r_lc.is_empty() {
                                component_ref = Some(r_lc);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => {
                match e.name().as_ref() {
                    "primary" if primary_depth == Some(xml_depth) => {
                        primary_depth = None;
                    }
                    "production" if prod_depth == Some(xml_depth) => {
                        if prod_value_cr > 0
                            && (best_value_cr.is_none() || (prod_is_default && !best_is_default))
                        {
                            best_value_cr = Some(prod_value_cr);
                            best_is_default = prod_is_default;
                        }
                        prod_depth = None;
                        primary_depth = None;
                    }
                    "ware" if ware_depth == Some(xml_depth) => {
                        finish_ware(
                            &mut component_ref,
                            &mut best_value_cr,
                            &mut best_is_default,
                            &mut out,
                        );
                        ware_depth = None;
                        prod_depth = None;
                        primary_depth = None;
                    }
                    _ => {}
                }
                xml_depth = xml_depth.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_macro_build_values_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    out
}

/// Parse `libraries/parameters.xml` `<scrap><hull ware="..." factor="..."/></scrap>`
/// factors into `ware_id (lowercase) -> factor`.
pub fn parse_scrap_hull_factors_xml(xml: &[u8]) -> HashMap<String, f32> {
    let input = strip_bom_bytes(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, f32> = HashMap::new();
    let mut buf = Vec::new();
    let mut in_scrap: u32 = 0;

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "scrap" => in_scrap += 1,
                "hull" if in_scrap > 0 => {
                    if let Some(ware) = attr_value(e, "ware")
                        && let Some(factor) = attr_value(e, "factor")
                            .and_then(|s| s.trim().parse::<f32>().ok())
                            .filter(|v| v.is_finite() && *v > 0.0)
                    {
                        let ware_lc = ware.trim().to_lowercase();
                        if !ware_lc.is_empty() {
                            out.insert(ware_lc, factor);
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) if in_scrap > 0 && e.name().as_ref() == "hull" => {
                if let Some(ware) = attr_value(e, "ware")
                    && let Some(factor) = attr_value(e, "factor")
                        .and_then(|s| s.trim().parse::<f32>().ok())
                        .filter(|v| v.is_finite() && *v > 0.0)
                {
                    let ware_lc = ware.trim().to_lowercase();
                    if !ware_lc.is_empty() {
                        out.insert(ware_lc, factor);
                    }
                }
            }
            Ok(Event::End(ref e)) if e.name().as_ref() == "scrap" => {
                in_scrap = in_scrap.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_scrap_hull_factors_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    out
}

/// Parse `libraries/waregroups.xml` into `group_id (lowercase) -> WareGroupMeta`.
pub fn parse_ware_groups_xml(
    xml: &[u8],
    translations: &HashMap<(u32, u32), String>,
) -> HashMap<String, WareGroupMeta> {
    let input = strip_bom_bytes(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, WareGroupMeta> = HashMap::new();
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) if e.name().as_ref() == "group" => {
                let Some(id) = attr_value(e, "id") else {
                    continue;
                };
                let priority = attr_value(e, "priority")
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(0);
                let raw_name = attr_value(e, "factoryname")
                    .or_else(|| attr_value(e, "name"))
                    .unwrap_or_default();
                let factory_name = resolve_raw_or_fallback(&raw_name, translations, "");
                out.insert(
                    id.trim().to_lowercase(),
                    WareGroupMeta {
                        priority,
                        factory_name,
                    },
                );
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_ware_groups_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    out
}

/// Parse the ware id produced by a production-module macro file, from its
/// `<production wares="..."/>` (or `ware="..."`) element.
pub fn parse_macro_production_ware(xml: &[u8]) -> Option<String> {
    let input = strip_bom_bytes(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e))
                if e.name().as_ref() == "production" =>
            {
                if let Some(wares) = attr_value(e, "wares").or_else(|| attr_value(e, "ware")) {
                    let first = wares.split([',', ' ']).find(|s| !s.is_empty());
                    return first.map(|s| s.to_lowercase());
                }
            }
            Ok(Event::Eof) => return None,
            Err(e) => {
                eprintln!(
                    "[map] parse_macro_production_ware: XML error at byte {}: {e}",
                    reader.error_position()
                );
                return None;
            }
            _ => {}
        }
    }
}

/// Parse `libraries/jobs.xml` into `job_id -> display name`.
pub fn parse_jobs_xml(
    xml: &[u8],
    translations: &HashMap<(u32, u32), String>,
) -> HashMap<String, String> {
    let input = strip_bom_bytes(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, String> = HashMap::new();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) if e.name().as_ref() == "job" => {
                let Some(id) = attr_value(e, "id") else {
                    continue;
                };
                let Some(name_attr) = attr_value(e, "name") else {
                    continue;
                };
                let display = resolve_raw_or_fallback(&name_attr, translations, "");
                if display.is_empty() {
                    continue;
                }
                out.insert(id.trim().to_lowercase(), display);
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_jobs_xml: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    #[test]
    fn parse_resource_areas_extracts_ware_tier_amount() {
        use map_domain::resources::ResourceTier;
        let xml = r#"<?xml version="1.0"?>
<defaults>
  <dataset macro="Cluster_01_Sector001_macro">
    <properties>
      <resourceareas>
        <resourcearea amount="4" ref="sphere_large_ore_high_slow" />
        <resourcearea amount="3" ref="sphere_tiny_ore_low_fast" />
        <resourcearea amount="1" ref="sphere_small_nividium_verylow_slow" />
        <resourcearea amount="2" ref="sphere_large_raw_scrap_medium_slow" />
        <resourcearea amount="2" ref="garbage_ref" />
      </resourceareas>
    </properties>
  </dataset>
</defaults>"#;
        let map = super::parse_resource_areas_xml(xml);
        let areas = &map["cluster_01_sector001_macro"];
        assert_eq!(areas.len(), 4);
        assert!(areas.contains(&map_domain::resources::SectorResource {
            ware: "ore".into(),
            tier: ResourceTier::High,
            amount: 4,
        }));
        assert!(areas.contains(&map_domain::resources::SectorResource {
            ware: "nividium".into(),
            tier: ResourceTier::VeryLow,
            amount: 1,
        }));
        assert!(areas.contains(&map_domain::resources::SectorResource {
            ware: "raw_scrap".into(),
            tier: ResourceTier::Medium,
            amount: 2,
        }));
    }

    #[test]
    fn parse_resource_areas_prefers_resourceareas_xml_defs() {
        use map_domain::resources::ResourceTier;
        let defs_xml = r#"<resourceareas>
          <resourcearea id="mod_custom_kyber_field">
            <resource ware="Kyber_Crystals" yield="veryhigh"/>
          </resourcearea>
        </resourceareas>"#;
        let defs = super::parse_resourceareas_library_xml(defs_xml);
        let mapdefaults_xml = r#"<defaults>
          <dataset macro="mod_sec_alpha_macro">
            <properties>
              <resourceareas>
                <resourcearea amount="5" ref="mod_custom_kyber_field"/>
              </resourceareas>
            </properties>
          </dataset>
        </defaults>"#;
        let map = super::parse_resource_areas_xml_with_defs(mapdefaults_xml, &defs);
        assert_eq!(
            map["mod_sec_alpha_macro"],
            vec![map_domain::resources::SectorResource {
                ware: "kyber_crystals".into(),
                tier: ResourceTier::VeryHigh,
                amount: 5,
            }]
        );
    }

    #[test]
    fn parse_translations_xml_includes_wares_page_20201() {
        let xml = r#"<?xml version="1.0"?>
<language id="44">
  <page id="20201">
    <t id="1101">Energy Cells</t>
    <t id="1102">Medical Supplies</t>
  </page>
</language>"#;
        let map = super::parse_translations_xml(xml).unwrap();
        assert_eq!(
            map.get(&(20201, 1101)).map(String::as_str),
            Some("Energy Cells")
        );
        assert_eq!(
            map.get(&(20201, 1102)).map(String::as_str),
            Some("Medical Supplies")
        );
    }

    #[test]
    fn parse_translations_xml_accumulates_entities_and_cdata_without_truncation() {
        let xml = "\u{FEFF}<?xml version=\"1.0\"?>
<language id=\"44\">
  <page id=\"20004\">
    <t id=\"1\">Hatikvah&apos;s Choice &amp; Beyond</t>
    <t id=\"2\"><![CDATA[Outer <Rim> ]]>&quot;Alpha&quot;</t>
    <t id=\"3\">Numeric &#39;Quote&#39; &#x2192; Arrow</t>
  </page>
</language>";
        let map = super::parse_translations_xml(xml).unwrap();
        assert_eq!(
            map.get(&(20004, 1)).map(String::as_str),
            Some("Hatikvah's Choice & Beyond")
        );
        assert_eq!(
            map.get(&(20004, 2)).map(String::as_str),
            Some("Outer <Rim> \"Alpha\"")
        );
        assert_eq!(
            map.get(&(20004, 3)).map(String::as_str),
            Some("Numeric 'Quote' → Arrow")
        );
    }

    #[test]
    fn parse_translations_xml_skips_empty_ware_entry() {
        let xml = r#"<?xml version="1.0"?>
<language id="44">
  <page id="20201">
    <t id="9999"></t>
  </page>
</language>"#;
        let map = super::parse_translations_xml(xml).unwrap();
        assert!(!map.contains_key(&(20201, 9999)));
    }

    #[test]
    fn parse_ware_names_resolves_translations_literals_and_falls_back() {
        let xml = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wares_mini.xml"),
        )
        .unwrap();
        let mut translations: HashMap<(u32, u32), String> = HashMap::new();
        translations.insert((20201, 1101), "Energy Cells(ware hint)".into());
        translations.insert((20201, 1102), "Medical Supplies".into());

        let names = super::parse_ware_names_xml(&xml, &translations);

        assert_eq!(
            names.get("energycells").map(String::as_str),
            Some("Energy Cells")
        );
        assert_eq!(
            names.get("medicalsupplies").map(String::as_str),
            Some("Medical Supplies")
        );
        assert_eq!(
            names.get("literalwell").map(String::as_str),
            Some("Hand-Written Name")
        );
        assert_eq!(
            names.get("unknownware").map(String::as_str),
            Some("unknownware")
        );
        assert!(!names.contains_key("missingid"));
    }

    #[test]
    fn parse_ware_prices_extracts_direct_prices_ignores_nested_and_applies_mod_diff() {
        use map_domain::universe::WarePrice;

        let xml = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wares_mini.xml"),
        )
        .unwrap();

        let prices = super::parse_ware_prices_xml(&xml);
        assert_eq!(
            prices.get("energycells"),
            Some(&WarePrice {
                min: 10,
                average: 16,
                max: 22,
            })
        );
        assert_eq!(
            prices.get("medicalsupplies"),
            Some(&WarePrice {
                min: 43,
                average: 66,
                max: 89,
            })
        );
        assert!(!prices.contains_key("literalwell"));
        assert!(!prices.contains_key("unknownware"));

        // Verify nested <production><primary><ware ware="..."/> with bogus nested <price>
        // never interferes with the enclosing ware's direct <price>, and test float/negative
        // fallback + uppercase ware ID lowercasing.
        let tricky = br#"<wares>
          <ware id="HullParts" name="Hull Parts">
            <production time="900" amount="294">
              <primary>
                <ware ware="energycells" amount="80">
                  <price min="1" average="2" max="3"/>
                </ware>
              </primary>
            </production>
            <price min="146" average="209" max="272"/>
          </ware>
          <ware id="mod_decimal_ware">
            <price min="-5.2" average="12.6" max="25.4"/>
          </ware>
        </wares>"#;
        let tricky_prices = super::parse_ware_prices_xml(tricky);
        assert_eq!(
            tricky_prices.get("hullparts"),
            Some(&WarePrice {
                min: 146,
                average: 209,
                max: 272,
            })
        );
        assert!(
            !tricky_prices.contains_key("energycells"),
            "nested <production><primary><ware> must never emit a ware price"
        );
        assert_eq!(
            tricky_prices.get("mod_decimal_ware"),
            Some(&WarePrice {
                min: 0,
                average: 13,
                max: 25,
            })
        );

        // Verify mod <diff> patching /wares/ware[@id='energycells']/price/@max flows through.
        let diff = br#"<?xml version="1.0" encoding="utf-8"?>
        <diff>
          <replace sel="/wares/ware[@id='energycells']/price/@max">35</replace>
        </diff>"#;
        let merged = crate::xml_diff::apply_xml_diffs(&xml, &[diff.as_slice()]);
        let patched_prices = super::parse_ware_prices_xml(&merged);
        assert_eq!(
            patched_prices.get("energycells"),
            Some(&WarePrice {
                min: 10,
                average: 16,
                max: 35,
            })
        );

        // Inverted min > average or max < average (seen in official DLC typos / mods)
        // must be normalized to min <= average <= max.
        let inverted = br#"<wares>
          <ware id="shield_spl_m_standard_02_mk1">
            <price min="1536515365" average="17072" max="18780"/>
          </ware>
          <ware id="mod_low_max">
            <price min="50" average="100" max="80"/>
          </ware>
        </wares>"#;
        let norm = super::parse_ware_prices_xml(inverted);
        assert_eq!(
            norm.get("shield_spl_m_standard_02_mk1"),
            Some(&WarePrice {
                min: 17072,
                average: 17072,
                max: 18780,
            })
        );
        assert_eq!(
            norm.get("mod_low_max"),
            Some(&WarePrice {
                min: 50,
                average: 100,
                max: 100,
            })
        );

        let vols = super::parse_ware_volumes_xml(
            br#"<wares>
              <ware id="hullparts" volume="12"/>
              <ware id="energycells" volume="1"/>
              <ware id="virtual" volume="0"/>
            </wares>"#,
        );
        assert_eq!(vols.get("hullparts"), Some(&12));
        assert_eq!(vols.get("energycells"), Some(&1));
        assert!(!vols.contains_key("virtual"));

        // Verify build-resource value calculation prefers method="default"
        let mut ref_prices = HashMap::new();
        ref_prices.insert(
            "energycells".into(),
            WarePrice {
                min: 10,
                average: 16,
                max: 22,
            },
        );
        ref_prices.insert(
            "hullparts".into(),
            WarePrice {
                min: 146,
                average: 209,
                max: 272,
            },
        );
        let build_vals = super::parse_macro_build_values_xml(
            br#"<wares>
              <ware id="ship_arg_s_fighter_01_a">
                <production method="closedloop">
                  <primary><ware ware="energycells" amount="999"/></primary>
                </production>
                <production method="default">
                  <primary>
                    <ware ware="energycells" amount="56"/>
                    <ware ware="hullparts" amount="122"/>
                  </primary>
                </production>
                <component ref="ship_arg_s_fighter_01_a_macro"/>
              </ware>
            </wares>"#,
            &ref_prices,
        );
        assert_eq!(
            build_vals.get("ship_arg_s_fighter_01_a_macro"),
            Some(&(56 * 16 + 122 * 209))
        );

        let scrap_factors = super::parse_scrap_hull_factors_xml(
            br#"<parameters><economy><scrap buffer="2000"><hull ware="rawkhaakscrap" factor="500"/></scrap></economy></parameters>"#,
        );
        assert_eq!(scrap_factors.get("rawkhaakscrap"), Some(&500.0));
    }

    #[test]
    fn parse_ware_factory_names_resolves_factoryname_ref() {
        let xml = br#"<wares>
            <ware id="energycells" name="{20201,701}" factoryname="{20201,704}"/>
            <ware id="hullparts" name="{20201,1201}" factoryname="{20201,1204}"/>
            <ware id="nofactory" name="{20201,9001}"/>
        </wares>"#;
        let mut t: HashMap<(u32, u32), String> = HashMap::new();
        t.insert((20201, 704), "Solar Power Plant".into());
        t.insert((20201, 1204), "Hull Parts Factory".into());
        let m = super::parse_ware_factory_names_xml(xml, &t);
        assert_eq!(
            m.get("energycells").map(String::as_str),
            Some("Solar Power Plant")
        );
        assert_eq!(
            m.get("hullparts").map(String::as_str),
            Some("Hull Parts Factory")
        );
        assert!(!m.contains_key("nofactory"));
    }

    #[test]
    fn parse_macro_production_ware_extracts_first_ware() {
        let xml = br#"<macros><macro name="prod_gen_energycells_macro" class="production">
            <properties><identification name="{20104,10801}"/></properties>
            <production wares="energycells"><queue ware="energycells"/></production>
        </macro></macros>"#;
        assert_eq!(
            super::parse_macro_production_ware(xml).as_deref(),
            Some("energycells")
        );
        let no_prod = br#"<macros><macro name="x" class="ship_s"><properties/></macro></macros>"#;
        assert_eq!(super::parse_macro_production_ware(no_prod), None);
    }

    #[test]
    fn parse_jobs_resolves_job_name_ref() {
        let xml = br#"<jobs>
            <job id="argon_construction_vessel_xl_focused" name="{20204,5101}"/>
            <job id="noname"/>
        </jobs>"#;
        let mut t: HashMap<(u32, u32), String> = HashMap::new();
        t.insert((20204, 5101), "Builder Ship".into());
        let m = super::parse_jobs_xml(xml, &t);
        assert_eq!(
            m.get("argon_construction_vessel_xl_focused")
                .map(String::as_str),
            Some("Builder Ship")
        );
        assert!(!m.contains_key("noname"));
    }

    #[test]
    fn parse_translations_xml_retains_all_pages_with_correct_branch() {
        let xml = r#"<?xml version="1.0"?>
<language id="44">
  <page id="20003">
    <t id="1">{20003,2} {20004,1}(Argon Prime Cluster)</t>
  </page>
  <page id="20004">
    <t id="10011">{20004,10012} {20004,10013}(Argon Prime)</t>
  </page>
  <page id="20101">
    <t id="122701">Cerberus Vanguard</t>
  </page>
  <page id="10000">
    <t id="500">Some Lore Snippet</t>
  </page>
</language>"#;
        let map = super::parse_translations_xml(xml).unwrap();
        assert_eq!(
            map.get(&(20003, 1)).map(String::as_str),
            Some("{20003,2} {20004,1}(Argon Prime Cluster)")
        );
        assert_eq!(
            map.get(&(20004, 10011)).map(String::as_str),
            Some("{20004,10012} {20004,10013}(Argon Prime)")
        );
        assert_eq!(
            map.get(&(20101, 122701)).map(String::as_str),
            Some("Cerberus Vanguard")
        );
        assert_eq!(
            map.get(&(10000, 500)).map(String::as_str),
            Some("Some Lore Snippet")
        );
    }

    #[test]
    fn parse_gate_cluster_nums_is_case_insensitive_for_to() {
        assert_eq!(
            super::parse_gate_cluster_nums("connection_ClusterGate001To004"),
            Some((1, 4))
        );
        assert_eq!(
            super::parse_gate_cluster_nums("connection_ClusterGate031To601b"),
            Some((31, 601))
        );
        assert_eq!(
            super::parse_gate_cluster_nums("connection_ClusterGate009to015"),
            Some((9, 15))
        );
        assert_eq!(
            super::parse_gate_cluster_nums("connection_ClusterGate604to048"),
            Some((604, 48))
        );
        assert_eq!(
            super::parse_gate_cluster_nums("connection_ClusterGate50To"),
            None
        );
    }

    #[test]
    fn parse_galaxy_gate_links_extracts_exact_sector_and_gate_pairs() {
        let xml = r#"<diff><add sel="/macros/macro[@name='xu_ep2_universe_macro']/connections">
          <connection name="ClusterGate001To004" ref="destination" path="../Cluster_01_connection/Cluster_01_Sector001_connection/Zone003_Cluster_01_Sector001_connection/connection_ClusterGate001To004">
            <macro connection="destination" path="../../../../../Cluster_04_connection/Cluster_04_Sector002_connection/Zone001_Cluster_04_Sector002_connection/connection_ClusterGate004To001" />
          </connection>
          <connection name="ClusterGate048To604" ref="destination" path="../Cluster_48_connection/Cluster_48_Sector001_connection/Zone002_Cluster_48_Sector001_connection/connection_ClusterGate048To604">
            <macro connection="destination" path="../../../../../Cluster_604_connection/Cluster_604_Sector001_connection/Zone001_Cluster_604_Sector001_connection/connection_ClusterGate604to048" />
          </connection>
        </add></diff>"#;
        let links = super::parse_galaxy_gate_links_xml(xml);
        assert_eq!(links.len(), 2);
        assert_eq!(
            links[0],
            (
                (
                    "cluster_01_sector001_macro".to_string(),
                    "connection_clustergate001to004".to_string()
                ),
                (
                    "cluster_04_sector002_macro".to_string(),
                    "connection_clustergate004to001".to_string()
                )
            )
        );
        assert_eq!(
            links[1],
            (
                (
                    "cluster_48_sector001_macro".to_string(),
                    "connection_clustergate048to604".to_string()
                ),
                (
                    "cluster_604_sector001_macro".to_string(),
                    "connection_clustergate604to048".to_string()
                )
            )
        );
    }

    #[test]
    fn parse_gate_positions_captures_inactive_state_and_dead_end_gates() {
        let xml = r#"<macros>
          <macro name="Zone001_Cluster_31_Sector001_macro" class="zone">
            <connections>
              <connection name="connection_ClusterGate031To601b" ref="gates">
                <offset><position x="10000" y="0" z="-20000" /></offset>
                <macro ref="props_gates_anc_gate_anim_macro" connection="space">
                  <properties><state active="false" /></properties>
                </macro>
              </connection>
              <connection name="connection_ClusterGate50To" ref="gates">
                <offset><position x="-5000" y="0" z="5000" /></offset>
                <macro ref="props_gates_anc_gate_macro" connection="space" />
              </connection>
              <connection name="ClusterGateInactive" ref="gates">
                <offset><position x="0" y="1000" z="0" /></offset>
                <macro ref="props_gates_anc_gate_macro" connection="space" />
              </connection>
              <connection name="connection_ClusterGate009to015" ref="gates">
                <offset><position x="3000" y="0" z="4000" /></offset>
                <macro ref="props_gates_anc_gate_macro" connection="space" />
              </connection>
            </connections>
          </macro>
        </macros>"#;
        let zp = HashMap::new();
        let map = super::parse_gate_positions_xml(xml, &zp);
        let gates = &map["cluster_31_sector001_macro"];
        assert_eq!(gates.len(), 4);
        assert_eq!(gates[0].conn_name, "connection_ClusterGate031To601b");
        assert!(
            !gates[0].static_active_attr,
            "state active=false must be captured"
        );
        assert_eq!(gates[1].conn_name, "connection_ClusterGate50To");
        assert!(gates[1].static_active_attr);
        assert_eq!(gates[2].conn_name, "ClusterGateInactive");
        assert_eq!(gates[3].conn_name, "connection_ClusterGate009to015");
    }

    #[test]
    fn parse_ware_groups_and_ware_to_group() {
        let wg_xml = br#"<groups>
            <group id="hightech" name="{20205,100}" factoryname="{20205,101}" priority="11"/>
            <group id="energy" name="{20205,200}" factoryname="{20205,201}" priority="1"/>
        </groups>"#;
        let mut t: HashMap<(u32, u32), String> = HashMap::new();
        t.insert((20205, 101), "High Tech Factory".into());
        t.insert((20205, 201), "Energy Complex".into());
        let groups = super::parse_ware_groups_xml(wg_xml, &t);
        assert_eq!(groups["hightech"].priority, 11);
        assert_eq!(groups["hightech"].factory_name, "High Tech Factory");
        assert_eq!(groups["energy"].priority, 1);
        assert_eq!(groups["energy"].factory_name, "Energy Complex");

        let wares_xml = br#"<wares>
            <ware id="microchips" group="hightech"/>
            <ware id="energycells" group="energy"/>
        </wares>"#;
        let w2g = super::parse_ware_to_group_xml(wares_xml);
        assert_eq!(w2g.get("microchips").map(String::as_str), Some("hightech"));
        assert_eq!(w2g.get("energycells").map(String::as_str), Some("energy"));
    }

    #[test]
    fn derive_sector_text_id_handles_overflow_safely() {
        assert_eq!(
            super::derive_sector_text_id("Cluster_01_Sector001_macro"),
            Some((20004, 10011))
        );
        assert_eq!(
            super::derive_sector_text_id("Cluster_999999999_Sector001_macro"),
            None
        );
    }

    #[test]
    fn parse_god_xml_adds_zone_position_offset_and_tracks_nested_objects() {
        let mut graph = super::UniverseGraph::default();
        graph
            .zone_to_sector
            .insert("mod_zone_alpha".into(), "mod_sec_alpha_macro".into());
        let mut zp = HashMap::new();
        zp.insert("mod_zone_alpha".into(), (10_000.0, 2_000.0, -5_000.0));

        let god_xml = r#"<god>
          <objects>
            <object id="mod_station_1">
              <location class="zone" macro="mod_zone_alpha"/>
              <position x="1500" y="500" z="2000"/>
              <object macro="mod_dock_station_macro">
                <properties/>
              </object>
            </object>
          </objects>
        </god>"#;
        let objs = super::parse_god_xml_with_graph(god_xml, &graph, &zp);
        assert_eq!(objs.len(), 1);
        assert_eq!(objs[0].0, "mod_sec_alpha_macro");
        assert!((objs[0].1 - 11.5).abs() < 1e-4);
        assert!((objs[0].2 - 2.5).abs() < 1e-4);
        assert!((objs[0].3 - (-3.0)).abs() < 1e-4);
        assert_eq!(objs[0].6, "mod_dock_station_macro");
    }

    #[test]
    fn parse_god_xml_skips_vault_macros() {
        let graph = super::UniverseGraph::default();
        let zp = HashMap::new();

        let god_xml = r#"<god>
          <objects>
            <object id="erlking_blueprint_1">
              <location class="sector" macro="cluster_504_sector001_macro"/>
              <position max="250000"/>
              <object macro="landmarks_erlking_vault_01_macro"/>
            </object>
            <object id="data_vault_01">
              <location class="sector" macro="cluster_01_sector001_macro"/>
              <position max="150000"/>
              <object macro="landmarks_vault_01_macro"/>
            </object>
            <object id="timelines_vault_01">
              <location class="sector" macro="cluster_700_sector001_macro"/>
              <position x="1000" y="0" z="2000"/>
              <object macro="landmarks_timelines_datavault_01_macro"/>
            </object>
            <object id="real_anomaly">
              <location class="sector" macro="cluster_01_sector001_macro"/>
              <position x="5000" y="0" z="5000"/>
              <object macro="props_anomaly_01_macro"/>
            </object>
          </objects>
        </god>"#;

        let objs = super::parse_god_xml_with_graph(god_xml, &graph, &zp);
        assert_eq!(objs.len(), 1);
        assert_eq!(objs[0].6, "props_anomaly_01_macro");
        assert_eq!(objs[0].4, map_domain::objects::StaticObjectKind::Anomaly);
    }

    #[test]
    fn should_load_macro_file_allows_satellites_and_lasertowers_under_weaponsystems() {
        assert!(super::should_load_macro_file(
            "assets/props/weaponsystems/standard/macros/eq_arg_satellite_01_macro.xml"
        ));
        assert!(super::should_load_macro_file(
            "assets/props/weapon_systems/macros/ship_gen_xs_lasertower_01_a_macro.xml"
        ));
        assert!(super::should_load_macro_file(
            "extensions/ego_dlc_terran/assets/props/weaponsystems/macros/eq_ter_satellite_02_macro.xml"
        ));
        assert!(!super::should_load_macro_file(
            "assets/props/weaponsystems/standard/macros/weapon_arg_s_laser_01_mk1_macro.xml"
        ));
        assert!(!super::should_load_macro_file(
            "assets/props/weapon_systems/macros/missile_dumbfire_light_mk1_macro.xml"
        ));
        assert!(super::should_load_macro_file(
            "assets/units/size_l/macros/ship_arg_l_destroyer_01_a_macro.xml"
        ));
    }
}

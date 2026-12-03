//! Mod-aware X4: Foundations 3D model loader (`ModelLoader`).
//!
//! Resolves macro names through the full X4 asset chain:
//! `macro_name` → merged `index/macros.xml` → macro XML (`<component ref>` +
//! optional depth-1 structural child `<connection><macro ref/>` for preset
//! stations) → merged `index/components.xml` → component XML (`<source geometry>`,
//! `<connections>` transform hierarchy, visual `<parts>`) → preferred LOD
//! `[1, 0, 2, 3]` `.xmf` files via [`VfsIndex::read_latest_file`] →
//! [`crate::xmf::parse_xmf`] → transformed merged [`ModelMesh`] with exact AABB.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use glam::{EulerRot, Mat4, Quat, Vec3};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::macro_index::MacroIndex;
use crate::vfs::{VfsIndex, VfsLayerFile, normalize_vfs_path};
use crate::xmf::{compute_bounds, parse_xmf};
use crate::xml_parser::load_merged_xml_layers;

pub use crate::xmf::{ModelMesh, ModelVertex};

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// Preferred LOD lookup order for fast 3D preview loading (`lod1` is 5–10× smaller
/// than `lod0` while visually indistinguishable in the preview card).
const PREFERRED_LODS: [u32; 4] = [1, 0, 2, 3];

/// Cycle guard for component `<connection parent="...">` chains.
const MAX_HIERARCHY_DEPTH: usize = 16;

/// Station preset fallback caps (depth-1 child modules).
const MAX_STATION_CHILD_MODULES: usize = 16;
const MAX_STATION_TOTAL_VERTS: usize = 200_000;

/// General cap on merged vertices for any single loaded model.
const MAX_MERGED_VERTICES: usize = 500_000;

/// Lazy, mod-aware 3D model loader backed by a models+XML [`VfsIndex`].
pub struct ModelLoader {
    vfs: VfsIndex,
    macro_index: MacroIndex,
    component_index: MacroIndex,
}

impl ModelLoader {
    /// Build a new `ModelLoader` for the given X4 installation and extension config.
    ///
    /// Indexes only `.xml` and non-collision `.xmf` files via
    /// [`VfsIndex::build_for_models`] and loads the diff-merged `index/macros.xml`
    /// and `index/components.xml` tables. Intended to run on a background worker
    /// thread rather than the UI thread.
    pub fn new(
        game_dir: &Path,
        profile_dir: Option<&Path>,
        active_extensions: Option<&[String]>,
    ) -> Self {
        let vfs = VfsIndex::build_for_models(game_dir, profile_dir, active_extensions);

        let wanted: HashSet<String> = [
            "index/macros.xml".to_string(),
            "index/components.xml".to_string(),
        ]
        .into_iter()
        .collect();
        let mut index_files = vfs.read_files_with_layers(&wanted);

        let macro_layers = index_files.remove("index/macros.xml").unwrap_or_default();
        let comp_layers = index_files
            .remove("index/components.xml")
            .unwrap_or_default();

        let macro_index = build_index_from_layers(&macro_layers);
        let component_index = build_index_from_layers(&comp_layers);

        Self {
            vfs,
            macro_index,
            component_index,
        }
    }

    /// Try candidate macro names in order; returns the first resolved non-empty mesh.
    pub fn load_model_for_macros(&mut self, macros: &[String]) -> Result<ModelMesh, String> {
        let mut last_err = String::from("no candidate macros provided");
        for candidate in macros {
            let trimmed = candidate.trim();
            if trimmed.is_empty() {
                continue;
            }
            match self.load_single_macro(trimmed, 0) {
                Ok(mesh) if !mesh.vertices.is_empty() && !mesh.indices.is_empty() => {
                    return Ok(mesh);
                }
                Ok(_) => {
                    last_err = format!("macro '{trimmed}' resolved to an empty mesh");
                }
                Err(e) => {
                    last_err = format!("macro '{trimmed}': {e}");
                }
            }
        }
        Err(last_err)
    }

    fn load_single_macro(&self, macro_name: &str, depth: usize) -> Result<ModelMesh, String> {
        let macro_path = self
            .macro_index
            .resolve(macro_name)
            .ok_or_else(|| format!("macro '{macro_name}' not found in index/macros.xml"))?;

        let layers = self.vfs.read_layers(macro_path);
        if layers.is_empty() {
            return Err(format!("macro XML '{macro_path}' not found in VFS"));
        }
        let merged_docs = load_merged_xml_layers(&layers);
        let macro_info = parse_macro_docs(&merged_docs, macro_name).ok_or_else(|| {
            format!("macro '{macro_name}' definition not found in '{macro_path}'")
        })?;

        // 1. Primary path: resolve `<component ref="..."/>` into visual parts.
        let comp_err = if let Some(ref comp_ref) = macro_info.component_ref {
            match self.load_component_mesh(comp_ref) {
                Ok(mesh) if !mesh.vertices.is_empty() && !mesh.indices.is_empty() => {
                    return Ok(mesh);
                }
                Ok(_) => format!("component '{comp_ref}' has no visual geometry"),
                Err(e) => e,
            }
        } else {
            format!("macro '{macro_name}' has no <component ref>")
        };

        // 2. Depth-1 fallback for fixed/preset stations whose root component has 0 visual parts:
        //    compose structural child `<connection><macro ref="..."/>` modules.
        if depth == 0
            && !macro_info.child_connections.is_empty()
            && let Ok(station_mesh) = self.load_station_child_modules(&macro_info.child_connections)
        {
            return Ok(station_mesh);
        }

        Err(comp_err)
    }

    fn load_station_child_modules(
        &self,
        children: &[ChildMacroConnection],
    ) -> Result<ModelMesh, String> {
        let mut merged_vertices: Vec<ModelVertex> = Vec::new();
        let mut merged_indices: Vec<u32> = Vec::new();
        let mut loaded_modules = 0usize;

        for child in children {
            if loaded_modules >= MAX_STATION_CHILD_MODULES
                || merged_vertices.len() >= MAX_STATION_TOTAL_VERTS
            {
                break;
            }
            let child_lc = child.macro_ref.to_ascii_lowercase();
            if is_skipped_station_child_macro(&child_lc) {
                continue;
            }
            let Ok(child_mesh) = self.load_single_macro(&child.macro_ref, 1) else {
                continue;
            };
            if child_mesh.vertices.is_empty() || child_mesh.indices.is_empty() {
                continue;
            }
            if merged_vertices.len() + child_mesh.vertices.len() > MAX_STATION_TOTAL_VERTS {
                continue;
            }

            let mat = Mat4::from_rotation_translation(child.offset_rot, child.offset_pos);
            append_transformed_mesh(
                &mut merged_vertices,
                &mut merged_indices,
                &child_mesh,
                mat,
                child.offset_rot,
            );
            loaded_modules += 1;
        }

        if merged_vertices.is_empty() || merged_indices.is_empty() {
            return Err("station preset child fallback produced 0 visual modules".to_string());
        }

        let (bounds_min, bounds_max) = compute_bounds(&merged_vertices);
        Ok(ModelMesh {
            vertices: merged_vertices,
            indices: merged_indices,
            bounds_min,
            bounds_max,
        })
    }

    fn load_component_mesh(&self, component_ref: &str) -> Result<ModelMesh, String> {
        let comp_path = self.component_index.resolve(component_ref).ok_or_else(|| {
            format!("component '{component_ref}' not found in index/components.xml")
        })?;

        let layers = self.vfs.read_layers(comp_path);
        if layers.is_empty() {
            return Err(format!("component XML '{comp_path}' not found in VFS"));
        }
        let merged_docs = load_merged_xml_layers(&layers);
        let parsed =
            parse_component_docs(&merged_docs, component_ref, comp_path).ok_or_else(|| {
                format!("component '{component_ref}' definition not found in '{comp_path}'")
            })?;

        let ext_prefix = extract_extension_prefix(comp_path);
        let world_transforms = resolve_connection_transforms(&parsed.connections);

        // First try strict visual filtering; if 0 visual parts load, retry allowing decal/fx.
        if let Some(mesh) = self.assemble_component_parts(
            &parsed,
            &world_transforms,
            ext_prefix,
            /* allow_decal_fx */ false,
        ) {
            return Ok(mesh);
        }
        if let Some(mesh) = self.assemble_component_parts(
            &parsed,
            &world_transforms,
            ext_prefix,
            /* allow_decal_fx */ true,
        ) {
            return Ok(mesh);
        }

        Err(format!(
            "component '{component_ref}' resolved 0 visual .xmf parts"
        ))
    }

    fn assemble_component_parts(
        &self,
        comp: &ParsedComponent,
        world_transforms: &[(Mat4, Quat)],
        ext_prefix: Option<&str>,
        allow_decal_fx: bool,
    ) -> Option<ModelMesh> {
        let mut merged_vertices: Vec<ModelVertex> = Vec::new();
        let mut merged_indices: Vec<u32> = Vec::new();

        for (conn_idx, conn) in comp.connections.iter().enumerate() {
            if is_skipped_connection_tags(&conn.tags, allow_decal_fx) {
                continue;
            }
            let (world_mat, world_rot) = world_transforms[conn_idx];

            for part in &conn.parts {
                if part.lods.is_empty() {
                    continue;
                }
                let part_lc = part.name.to_ascii_lowercase();
                if is_skipped_part_name(&part_lc, allow_decal_fx) {
                    continue;
                }

                let Some(part_mesh) =
                    self.load_part_mesh(&comp.source_geometry, ext_prefix, &part_lc, &part.lods)
                else {
                    continue;
                };
                if part_mesh.vertices.is_empty() || part_mesh.indices.is_empty() {
                    continue;
                }
                if merged_vertices.len() + part_mesh.vertices.len() > MAX_MERGED_VERTICES {
                    continue;
                }

                append_transformed_mesh(
                    &mut merged_vertices,
                    &mut merged_indices,
                    &part_mesh,
                    world_mat,
                    world_rot,
                );
            }
        }

        if merged_vertices.is_empty() || merged_indices.is_empty() {
            return None;
        }

        let (bounds_min, bounds_max) = compute_bounds(&merged_vertices);
        Some(ModelMesh {
            vertices: merged_vertices,
            indices: merged_indices,
            bounds_min,
            bounds_max,
        })
    }

    fn load_part_mesh(
        &self,
        source_geometry: &str,
        ext_prefix: Option<&str>,
        part_name_lc: &str,
        available_lods: &[u32],
    ) -> Option<ModelMesh> {
        // Preferred order `[1, 0, 2, 3]`, then any remaining declared LODs ascending.
        let mut candidate_lods: Vec<u32> = Vec::with_capacity(available_lods.len());
        for &lod in &PREFERRED_LODS {
            if available_lods.contains(&lod) {
                candidate_lods.push(lod);
            }
        }
        let mut extra: Vec<u32> = available_lods
            .iter()
            .copied()
            .filter(|lod| !PREFERRED_LODS.contains(lod))
            .collect();
        extra.sort_unstable();
        extra.dedup();
        candidate_lods.extend(extra);

        for lod in candidate_lods {
            let rel_xmf = format!("{source_geometry}/{part_name_lc}-lod{lod}.xmf");

            // If component came from `extensions/<mod>/...` and `source_geometry` was
            // unprefixed, try the extension-qualified path first to avoid cross-mod
            // collisions, then fall back to the unprefixed VFS path.
            let bytes = if let Some(prefix) = ext_prefix
                && !source_geometry.starts_with("extensions/")
            {
                let qualified = format!("{prefix}/{rel_xmf}");
                self.vfs
                    .read_latest_file(&qualified)
                    .or_else(|| self.vfs.read_latest_file(&rel_xmf))
            } else {
                self.vfs.read_latest_file(&rel_xmf)
            };

            let Some(raw) = bytes else {
                continue;
            };
            match parse_xmf(&raw) {
                Ok(mesh) if !mesh.vertices.is_empty() && !mesh.indices.is_empty() => {
                    return Some(mesh);
                }
                Ok(_) | Err(_) => {
                    // Try next available LOD if this file was empty or malformed.
                    continue;
                }
            }
        }
        None
    }
}

// ============================================================================
// Index Building Helper
// ============================================================================

fn build_index_from_layers(layers: &[VfsLayerFile]) -> MacroIndex {
    if layers.is_empty() {
        return MacroIndex::new();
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
        MacroIndex::from_layers(&layers[p_idx].data, &overlays)
    } else {
        let mut idx = MacroIndex::new();
        for layer in layers {
            idx.merge(MacroIndex::parse(&layer.data));
        }
        idx
    }
}

// ============================================================================
// XML Parsing Helpers
// ============================================================================

#[derive(Debug, Clone)]
struct ChildMacroConnection {
    macro_ref: String,
    offset_pos: Vec3,
    offset_rot: Quat,
}

#[derive(Debug, Clone, Default)]
struct ParsedMacroInfo {
    name_lc: String,
    component_ref: Option<String>,
    child_connections: Vec<ChildMacroConnection>,
}

#[derive(Debug, Clone)]
struct ParsedPart {
    name: String,
    lods: Vec<u32>,
}

#[derive(Debug, Clone)]
struct ParsedConnection {
    name: String,
    parent: Option<String>,
    tags: Vec<String>,
    offset_pos: Vec3,
    offset_rot: Quat,
    parts: Vec<ParsedPart>,
}

#[derive(Debug, Clone)]
struct ParsedComponent {
    name_lc: String,
    source_geometry: String,
    connections: Vec<ParsedConnection>,
}

fn attr_unescaped(e: &BytesStart<'_>, target: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref().eq_ignore_ascii_case(target) {
            let val = quick_xml::escape::unescape(attr.value.as_ref())
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| attr.value.into_owned());
            return Some(val);
        }
    }
    None
}

fn parse_finite_f32(val: Option<String>, default: f32) -> f32 {
    val.and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn parse_position_elem(e: &BytesStart<'_>) -> Vec3 {
    Vec3::new(
        parse_finite_f32(attr_unescaped(e, "x"), 0.0),
        parse_finite_f32(attr_unescaped(e, "y"), 0.0),
        parse_finite_f32(attr_unescaped(e, "z"), 0.0),
    )
}

fn parse_quaternion_elem(e: &BytesStart<'_>) -> Quat {
    let qx = parse_finite_f32(attr_unescaped(e, "qx"), 0.0);
    let qy = parse_finite_f32(attr_unescaped(e, "qy"), 0.0);
    let qz = parse_finite_f32(attr_unescaped(e, "qz"), 0.0);
    let qw = parse_finite_f32(attr_unescaped(e, "qw"), 1.0);
    let q = Quat::from_xyzw(qx, qy, qz, qw);
    if q.length_squared() > 1e-12 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

fn parse_rotation_elem(e: &BytesStart<'_>) -> Quat {
    let yaw = parse_finite_f32(attr_unescaped(e, "yaw"), 0.0).to_radians();
    let pitch = parse_finite_f32(attr_unescaped(e, "pitch"), 0.0).to_radians();
    let roll = parse_finite_f32(attr_unescaped(e, "roll"), 0.0).to_radians();
    Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll).normalize()
}

/// Parse macro XML documents to find the target `<macro name="...">` (case-insensitive)
/// with fallback to the first `<macro>` definition.
fn parse_macro_docs(docs: &[Vec<u8>], target_macro: &str) -> Option<ParsedMacroInfo> {
    let target_lc = target_macro.trim().to_ascii_lowercase();
    let mut exact_match: Option<ParsedMacroInfo> = None;
    let mut first_fallback: Option<ParsedMacroInfo> = None;

    for doc in docs {
        for info in parse_macros_in_xml(doc) {
            if info.name_lc == target_lc {
                exact_match = Some(info);
            } else if first_fallback.is_none() {
                first_fallback = Some(info);
            }
        }
    }

    exact_match.or(first_fallback)
}

fn parse_macros_in_xml(xml: &[u8]) -> Vec<ParsedMacroInfo> {
    let input = xml.strip_prefix(UTF8_BOM).unwrap_or(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);

    let mut out = Vec::new();
    let mut macro_stack: Vec<Option<ParsedMacroInfo>> = Vec::new();
    let mut conn_depth: usize = 0;
    let mut offset_depth: usize = 0;

    // State for the current depth-1 `<connection>` inside a top-level `<macro>`.
    let mut cur_conn_ref: Option<String> = None;
    let mut cur_conn_pos = Vec3::ZERO;
    let mut cur_conn_rot = Quat::IDENTITY;
    let mut cur_conn_has_quat = false;

    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let tag = e.name();
                let name = tag.as_ref();
                if name.eq_ignore_ascii_case("macro") {
                    if macro_stack.is_empty() {
                        let m_name = attr_unescaped(e, "name")
                            .map(|s| s.trim().to_ascii_lowercase())
                            .unwrap_or_default();
                        macro_stack.push(Some(ParsedMacroInfo {
                            name_lc: m_name,
                            component_ref: None,
                            child_connections: Vec::new(),
                        }));
                    } else {
                        // Nested `<macro ref="..."/>` inside a depth-1 `<connection>`.
                        if macro_stack.len() == 1
                            && conn_depth == 1
                            && let Some(mref) = attr_unescaped(e, "ref")
                        {
                            let trimmed = mref.trim();
                            if !trimmed.is_empty() {
                                cur_conn_ref = Some(trimmed.to_string());
                            }
                        }
                        macro_stack.push(None);
                    }
                } else if macro_stack.len() == 1 {
                    if name.eq_ignore_ascii_case("component") && conn_depth == 0 {
                        if let Some(cref) = attr_unescaped(e, "ref") {
                            let trimmed = cref.trim();
                            if !trimmed.is_empty()
                                && let Some(Some(cur)) = macro_stack.last_mut()
                            {
                                cur.component_ref = Some(trimmed.to_string());
                            }
                        }
                    } else if name.eq_ignore_ascii_case("connection") {
                        conn_depth += 1;
                        if conn_depth == 1 {
                            cur_conn_ref = None;
                            cur_conn_pos = Vec3::ZERO;
                            cur_conn_rot = Quat::IDENTITY;
                            cur_conn_has_quat = false;
                        }
                    } else if name.eq_ignore_ascii_case("offset") && conn_depth == 1 {
                        offset_depth += 1;
                    } else if conn_depth == 1 && offset_depth == 1 {
                        if name.eq_ignore_ascii_case("position") {
                            cur_conn_pos = parse_position_elem(e);
                        } else if name.eq_ignore_ascii_case("quaternion") {
                            cur_conn_rot = parse_quaternion_elem(e);
                            cur_conn_has_quat = true;
                        } else if name.eq_ignore_ascii_case("rotation") && !cur_conn_has_quat {
                            cur_conn_rot = parse_rotation_elem(e);
                        }
                    }
                }
            }
            Ok(Event::Empty(ref e)) => {
                let tag = e.name();
                let name = tag.as_ref();
                if macro_stack.len() == 1 {
                    if name.eq_ignore_ascii_case("component") && conn_depth == 0 {
                        if let Some(cref) = attr_unescaped(e, "ref") {
                            let trimmed = cref.trim();
                            if !trimmed.is_empty()
                                && let Some(Some(cur)) = macro_stack.last_mut()
                            {
                                cur.component_ref = Some(trimmed.to_string());
                            }
                        }
                    } else if name.eq_ignore_ascii_case("macro") && conn_depth == 1 {
                        if let Some(mref) = attr_unescaped(e, "ref") {
                            let trimmed = mref.trim();
                            if !trimmed.is_empty() {
                                cur_conn_ref = Some(trimmed.to_string());
                            }
                        }
                    } else if conn_depth == 1 && offset_depth == 1 {
                        if name.eq_ignore_ascii_case("position") {
                            cur_conn_pos = parse_position_elem(e);
                        } else if name.eq_ignore_ascii_case("quaternion") {
                            cur_conn_rot = parse_quaternion_elem(e);
                            cur_conn_has_quat = true;
                        } else if name.eq_ignore_ascii_case("rotation") && !cur_conn_has_quat {
                            cur_conn_rot = parse_rotation_elem(e);
                        }
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = e.name();
                let name = tag.as_ref();
                if name.eq_ignore_ascii_case("macro") {
                    if let Some(Some(finished)) = macro_stack.pop() {
                        out.push(finished);
                    }
                } else if macro_stack.len() == 1 {
                    if name.eq_ignore_ascii_case("offset") && conn_depth == 1 {
                        offset_depth = offset_depth.saturating_sub(1);
                    } else if name.eq_ignore_ascii_case("connection") && conn_depth > 0 {
                        if conn_depth == 1
                            && let Some(mref) = cur_conn_ref.take()
                            && let Some(Some(cur)) = macro_stack.last_mut()
                        {
                            cur.child_connections.push(ChildMacroConnection {
                                macro_ref: mref,
                                offset_pos: cur_conn_pos,
                                offset_rot: cur_conn_rot,
                            });
                        }
                        conn_depth -= 1;
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    out
}

/// Parse merged component XML documents for `target_component` (fallback to first `<component>`).
fn parse_component_docs(
    docs: &[Vec<u8>],
    target_component: &str,
    comp_vfs_path: &str,
) -> Option<ParsedComponent> {
    let target_lc = target_component.trim().to_ascii_lowercase();
    let fallback_geometry = fallback_source_geometry(comp_vfs_path);

    let mut exact_match: Option<ParsedComponent> = None;
    let mut first_fallback: Option<ParsedComponent> = None;

    for doc in docs {
        for comp in parse_components_in_xml(doc, &fallback_geometry) {
            if comp.name_lc == target_lc {
                exact_match = Some(comp);
            } else if first_fallback.is_none() {
                first_fallback = Some(comp);
            }
        }
    }

    exact_match.or(first_fallback)
}

fn fallback_source_geometry(comp_vfs_path: &str) -> String {
    let norm = normalize_vfs_path(comp_vfs_path);
    let without_ext = norm.strip_suffix(".xml").unwrap_or(&norm);
    format!("{without_ext}_data")
}

fn extract_extension_prefix(vfs_path: &str) -> Option<&str> {
    let rest = vfs_path.strip_prefix("extensions/")?;
    let slash = rest.find('/')?;
    if slash == 0 {
        return None;
    }
    Some(&vfs_path[.."extensions/".len() + slash])
}

fn parse_components_in_xml(xml: &[u8], fallback_geometry: &str) -> Vec<ParsedComponent> {
    let input = xml.strip_prefix(UTF8_BOM).unwrap_or(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);

    let mut out = Vec::new();
    let mut comp_depth: usize = 0;
    let mut cur_comp: Option<ParsedComponent> = None;

    let mut conn_depth: usize = 0;
    let mut cur_conn: Option<ParsedConnection> = None;
    let mut cur_conn_has_quat = false;

    let mut offset_depth: usize = 0;
    let mut parts_depth: usize = 0;
    let mut part_depth: usize = 0;
    let mut cur_part: Option<ParsedPart> = None;
    let mut lods_depth: usize = 0;

    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let tag = e.name();
                let name = tag.as_ref();
                if name.eq_ignore_ascii_case("component") {
                    comp_depth += 1;
                    if comp_depth == 1 {
                        let c_name = attr_unescaped(e, "name")
                            .map(|s| s.trim().to_ascii_lowercase())
                            .unwrap_or_default();
                        cur_comp = Some(ParsedComponent {
                            name_lc: c_name,
                            source_geometry: fallback_geometry.to_string(),
                            connections: Vec::new(),
                        });
                    }
                } else if comp_depth == 1 {
                    if name.eq_ignore_ascii_case("source") && conn_depth == 0 {
                        if let Some(geom) = attr_unescaped(e, "geometry")
                            && let Some(ref mut comp) = cur_comp
                        {
                            let norm = normalize_vfs_path(&geom);
                            let trimmed = norm.trim_end_matches('/');
                            if !trimmed.is_empty() {
                                comp.source_geometry = trimmed.to_string();
                            }
                        }
                    } else if name.eq_ignore_ascii_case("connection") {
                        conn_depth += 1;
                        if conn_depth == 1 {
                            let cname = attr_unescaped(e, "name")
                                .map(|s| s.trim().to_string())
                                .unwrap_or_default();
                            let parent = attr_unescaped(e, "parent")
                                .map(|s| s.trim().to_ascii_lowercase())
                                .filter(|s| !s.is_empty());
                            let tags = attr_unescaped(e, "tags")
                                .map(|s| {
                                    s.split_whitespace()
                                        .map(|t| t.to_ascii_lowercase())
                                        .collect::<Vec<_>>()
                                })
                                .unwrap_or_default();
                            cur_conn = Some(ParsedConnection {
                                name: cname,
                                parent,
                                tags,
                                offset_pos: Vec3::ZERO,
                                offset_rot: Quat::IDENTITY,
                                parts: Vec::new(),
                            });
                            cur_conn_has_quat = false;
                        }
                    } else if conn_depth == 1 {
                        if name.eq_ignore_ascii_case("offset") && parts_depth == 0 {
                            offset_depth += 1;
                        } else if offset_depth == 1 && parts_depth == 0 {
                            if let Some(ref mut conn) = cur_conn {
                                if name.eq_ignore_ascii_case("position") {
                                    conn.offset_pos = parse_position_elem(e);
                                } else if name.eq_ignore_ascii_case("quaternion") {
                                    conn.offset_rot = parse_quaternion_elem(e);
                                    cur_conn_has_quat = true;
                                } else if name.eq_ignore_ascii_case("rotation")
                                    && !cur_conn_has_quat
                                {
                                    conn.offset_rot = parse_rotation_elem(e);
                                }
                            }
                        } else if name.eq_ignore_ascii_case("parts") {
                            parts_depth += 1;
                        } else if parts_depth == 1 && name.eq_ignore_ascii_case("part") {
                            part_depth += 1;
                            if part_depth == 1 {
                                let has_ref =
                                    attr_unescaped(e, "ref").is_some_and(|r| !r.trim().is_empty());
                                if !has_ref && let Some(pname) = attr_unescaped(e, "name") {
                                    let trimmed = pname.trim();
                                    if !trimmed.is_empty() {
                                        cur_part = Some(ParsedPart {
                                            name: trimmed.to_string(),
                                            lods: Vec::new(),
                                        });
                                    }
                                }
                            }
                        } else if part_depth == 1 && name.eq_ignore_ascii_case("lods") {
                            lods_depth += 1;
                        } else if part_depth == 1
                            && lods_depth == 1
                            && name.eq_ignore_ascii_case("lod")
                            && let Some(ref mut part) = cur_part
                            && let Some(idx_str) = attr_unescaped(e, "index")
                            && let Ok(idx) = idx_str.trim().parse::<u32>()
                            && !part.lods.contains(&idx)
                        {
                            part.lods.push(idx);
                        }
                    }
                }
            }
            Ok(Event::Empty(ref e)) => {
                let tag = e.name();
                let name = tag.as_ref();
                if comp_depth == 1 {
                    if name.eq_ignore_ascii_case("source") && conn_depth == 0 {
                        if let Some(geom) = attr_unescaped(e, "geometry")
                            && let Some(ref mut comp) = cur_comp
                        {
                            let norm = normalize_vfs_path(&geom);
                            let trimmed = norm.trim_end_matches('/');
                            if !trimmed.is_empty() {
                                comp.source_geometry = trimmed.to_string();
                            }
                        }
                    } else if conn_depth == 1 {
                        if offset_depth == 1 && parts_depth == 0 {
                            if let Some(ref mut conn) = cur_conn {
                                if name.eq_ignore_ascii_case("position") {
                                    conn.offset_pos = parse_position_elem(e);
                                } else if name.eq_ignore_ascii_case("quaternion") {
                                    conn.offset_rot = parse_quaternion_elem(e);
                                    cur_conn_has_quat = true;
                                } else if name.eq_ignore_ascii_case("rotation")
                                    && !cur_conn_has_quat
                                {
                                    conn.offset_rot = parse_rotation_elem(e);
                                }
                            }
                        } else if part_depth == 1
                            && lods_depth == 1
                            && name.eq_ignore_ascii_case("lod")
                            && let Some(ref mut part) = cur_part
                            && let Some(idx_str) = attr_unescaped(e, "index")
                            && let Ok(idx) = idx_str.trim().parse::<u32>()
                            && !part.lods.contains(&idx)
                        {
                            part.lods.push(idx);
                        }
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = e.name();
                let name = tag.as_ref();
                if name.eq_ignore_ascii_case("component") && comp_depth > 0 {
                    if comp_depth == 1
                        && let Some(finished) = cur_comp.take()
                    {
                        out.push(finished);
                    }
                    comp_depth -= 1;
                } else if comp_depth == 1 {
                    if name.eq_ignore_ascii_case("lods") && part_depth == 1 {
                        lods_depth = lods_depth.saturating_sub(1);
                    } else if name.eq_ignore_ascii_case("part")
                        && parts_depth == 1
                        && part_depth > 0
                    {
                        if part_depth == 1
                            && let Some(part) = cur_part.take()
                            && let Some(ref mut conn) = cur_conn
                        {
                            conn.parts.push(part);
                        }
                        part_depth -= 1;
                    } else if name.eq_ignore_ascii_case("parts") && conn_depth == 1 {
                        parts_depth = parts_depth.saturating_sub(1);
                    } else if name.eq_ignore_ascii_case("offset")
                        && conn_depth == 1
                        && parts_depth == 0
                    {
                        offset_depth = offset_depth.saturating_sub(1);
                    } else if name.eq_ignore_ascii_case("connection") && conn_depth > 0 {
                        if conn_depth == 1
                            && let Some(conn) = cur_conn.take()
                            && let Some(ref mut comp) = cur_comp
                        {
                            comp.connections.push(conn);
                        }
                        conn_depth -= 1;
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    out
}

// ============================================================================
// Hierarchy Transform & Filtering Helpers
// ============================================================================

/// Resolve each connection's world `(Mat4, Quat)` by walking its `parent` chain
/// up to [`MAX_HIERARCHY_DEPTH`] with cycle protection.
///
/// X4 component connections may specify `parent="..."` referring to either a
/// parent `<connection name="...">` or a parent `<part name="...">`; both are
/// indexed.
fn resolve_connection_transforms(connections: &[ParsedConnection]) -> Vec<(Mat4, Quat)> {
    let mut name_to_idx: HashMap<String, usize> = HashMap::with_capacity(connections.len() * 2);
    for (idx, conn) in connections.iter().enumerate() {
        let cname_lc = conn.name.to_ascii_lowercase();
        if !cname_lc.is_empty() {
            name_to_idx.entry(cname_lc).or_insert(idx);
        }
    }
    for (idx, conn) in connections.iter().enumerate() {
        for part in &conn.parts {
            let pname_lc = part.name.to_ascii_lowercase();
            if !pname_lc.is_empty() {
                name_to_idx.entry(pname_lc).or_insert(idx);
            }
        }
    }

    let local_mats: Vec<(Mat4, Quat)> = connections
        .iter()
        .map(|c| {
            let q = if c.offset_rot.length_squared() > 1e-12 {
                c.offset_rot.normalize()
            } else {
                Quat::IDENTITY
            };
            (Mat4::from_rotation_translation(q, c.offset_pos), q)
        })
        .collect();

    let mut world = Vec::with_capacity(connections.len());
    let mut chain: Vec<usize> = Vec::with_capacity(MAX_HIERARCHY_DEPTH);

    for idx in 0..connections.len() {
        chain.clear();
        let mut cur = idx;
        for _ in 0..MAX_HIERARCHY_DEPTH {
            if chain.contains(&cur) {
                break;
            }
            chain.push(cur);
            let Some(ref parent_name) = connections[cur].parent else {
                break;
            };
            let Some(&parent_idx) = name_to_idx.get(parent_name) else {
                break;
            };
            cur = parent_idx;
        }

        let mut mat = Mat4::IDENTITY;
        let mut rot = Quat::IDENTITY;
        for &node_idx in chain.iter().rev() {
            let (l_mat, l_rot) = local_mats[node_idx];
            mat *= l_mat;
            rot = (rot * l_rot).normalize();
        }
        world.push((mat, rot));
    }

    world
}

fn is_skipped_connection_tags(tags: &[String], allow_decal_fx: bool) -> bool {
    for tag in tags {
        match tag.as_str() {
            "collision" | "wreck" | "nocam" => return true,
            "decal" if !allow_decal_fx => return true,
            _ => {}
        }
    }
    false
}

fn is_skipped_part_name(part_name_lc: &str, allow_decal_fx: bool) -> bool {
    if part_name_lc.ends_with("_wreck") || part_name_lc.ends_with("_collision") {
        return true;
    }
    if !allow_decal_fx && (part_name_lc.starts_with("fx_") || part_name_lc.starts_with("decal_")) {
        return true;
    }
    false
}

fn is_skipped_station_child_macro(macro_ref_lc: &str) -> bool {
    macro_ref_lc.contains("control_room")
        || macro_ref_lc.starts_with("props_tradeoffer_")
        || macro_ref_lc.starts_with("room_")
        || macro_ref_lc.starts_with("interior_")
}

fn append_transformed_mesh(
    out_vertices: &mut Vec<ModelVertex>,
    out_indices: &mut Vec<u32>,
    part_mesh: &ModelMesh,
    world_mat: Mat4,
    world_rot: Quat,
) {
    let base_vertex = out_vertices.len() as u32;
    out_vertices.reserve(part_mesh.vertices.len());
    out_indices.reserve(part_mesh.indices.len());

    for v in &part_mesh.vertices {
        let pos = world_mat.transform_point3(Vec3::from_array(v.pos));
        let rot_n = (world_rot * Vec3::from_array(v.normal)).normalize_or_zero();
        let normal = if rot_n.length_squared() > 0.0 {
            rot_n.to_array()
        } else {
            [0.0, 1.0, 0.0]
        };
        out_vertices.push(ModelVertex {
            pos: pos.to_array(),
            normal,
        });
    }

    for &idx in &part_mesh.indices {
        out_indices.push(base_vertex + idx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xmf::test_util::build_simple_triangle_xmf;

    fn write_cat_dat(dir: &Path, cat_name: &str, dat_name: &str, files: &[(&str, &[u8])]) {
        std::fs::create_dir_all(dir).unwrap();
        let mut cat = String::new();
        let mut dat = Vec::new();
        for (path, data) in files {
            cat.push_str(&format!(
                "{path} {} 1700000000 0123456789abcdef\n",
                data.len()
            ));
            dat.extend_from_slice(data);
        }
        std::fs::write(dir.join(cat_name), cat.as_bytes()).unwrap();
        std::fs::write(dir.join(dat_name), &dat).unwrap();
    }

    fn write_extension(ext_dir: &Path, content_xml: &str) {
        std::fs::create_dir_all(ext_dir).unwrap();
        std::fs::write(ext_dir.join("content.xml"), content_xml.as_bytes()).unwrap();
    }

    #[test]
    fn loads_multi_part_ship_with_hierarchy_lod_preference_and_part_filtering() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        let main_lod0 =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]], false);
        let main_lod1 =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]], true);
        let wing_lod0 =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], false);
        let decal_lod0 = build_simple_triangle_xmf(
            [[99.0, 0.0, 0.0], [100.0, 0.0, 0.0], [99.0, 1.0, 0.0]],
            false,
        );

        let macros_xml = br#"<index>
  <entry name="ship_test_s_fighter_macro" value="assets\units\size_s\macros\ship_test_s_fighter_macro"/>
</index>"#;
        let components_xml = br#"<index>
  <entry name="ship_test_s_fighter" value="assets\units\size_s\ship_test_s_fighter"/>
</index>"#;
        let ship_macro_xml = br#"<macros>
  <macro name="ship_test_s_fighter_macro" class="ship_s">
    <component ref="ship_test_s_fighter"/>
  </macro>
</macros>"#;
        // Main hull has lod0 & lod1 (should prefer lod1!); wing is parented to `anim_main`
        // and rotated +90 deg yaw and translated +5 on X, only has lod0; decal/wreck/collision skipped.
        let ship_comp_xml = br#"<components>
  <component name="ship_test_s_fighter" class="ship_s">
    <source geometry="assets\units\size_s\ship_test_s_fighter_data"/>
    <connections>
      <connection name="Connection01" tags="part animation">
        <offset>
          <position x="1.0" y="0.0" z="0.0"/>
        </offset>
        <parts>
          <part name="anim_main">
            <lods>
              <lod index="0"/>
              <lod index="1"/>
            </lods>
          </part>
        </parts>
      </connection>
      <connection name="Connection02" parent="anim_main" tags="part">
        <offset>
          <position x="5.0" y="0.0" z="0.0"/>
          <quaternion qx="0.0" qy="0.0" qz="0.0" qw="1.0"/>
        </offset>
        <parts>
          <part name="part_wing">
            <lods>
              <lod index="0"/>
            </lods>
          </part>
        </parts>
      </connection>
      <connection name="Connection03" tags="part decal">
        <parts>
          <part name="decal_logo">
            <lods><lod index="0"/></lods>
          </part>
        </parts>
      </connection>
      <connection name="Connection04" tags="part collision">
        <parts>
          <part name="part_main_collision">
            <lods><lod index="0"/></lods>
          </part>
        </parts>
      </connection>
    </connections>
  </component>
</components>"#;

        write_cat_dat(
            game,
            "01.cat",
            "01.dat",
            &[
                ("index/macros.xml", macros_xml),
                ("index/components.xml", components_xml),
                (
                    "assets/units/size_s/macros/ship_test_s_fighter_macro.xml",
                    ship_macro_xml,
                ),
                ("assets/units/size_s/ship_test_s_fighter.xml", ship_comp_xml),
                (
                    "assets/units/size_s/ship_test_s_fighter_data/anim_main-lod0.xmf",
                    &main_lod0,
                ),
                (
                    "assets/units/size_s/ship_test_s_fighter_data/anim_main-lod1.xmf",
                    &main_lod1,
                ),
                (
                    "assets/units/size_s/ship_test_s_fighter_data/part_wing-lod0.xmf",
                    &wing_lod0,
                ),
                (
                    "assets/units/size_s/ship_test_s_fighter_data/decal_logo-lod0.xmf",
                    &decal_lod0,
                ),
            ],
        );

        let mut loader = ModelLoader::new(game, None, None);
        let mesh = loader
            .load_model_for_macros(&[
                "nonexistent_macro".to_string(),
                "ship_test_s_fighter_macro".to_string(),
            ])
            .unwrap();

        // Should have 3 verts from anim_main-lod1 + 3 verts from part_wing-lod0 = 6 verts
        // (decal_logo and collision were skipped!).
        assert_eq!(mesh.vertices.len(), 6);
        assert_eq!(mesh.indices, vec![0, 1, 2, 3, 4, 5]);
        // anim_main-lod1 had X in [0, 2] shifted by +1 -> [1, 3].
        // part_wing-lod0 had X in [0, 1] shifted by parent +1 and local +5 -> [6, 7].
        // (If lod0 had been picked instead of lod1, max X would have been 11!)
        assert!((mesh.bounds_min[0] - 1.0).abs() < 1e-5);
        assert!((mesh.bounds_max[0] - 7.0).abs() < 1e-5);
        assert!((mesh.bounds_max[1] - 2.0).abs() < 1e-5);
    }

    #[test]
    fn honors_subst_ext_and_loose_mod_overrides_plus_xml_diffs() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        let base_xmf =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], false);
        let subst_xmf =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]], false);
        let ext_xmf =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [8.0, 0.0, 0.0], [0.0, 8.0, 0.0]], false);
        let loose_xmf =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [15.0, 0.0, 0.0], [0.0, 15.0, 0.0]], true);

        let base_macros = br#"<index>
  <entry name="ship_a_macro" value="assets\ship_a_macro"/>
  <entry name="ship_b_macro" value="assets\ship_b_macro"/>
</index>"#;
        let base_comps = br#"<index>
  <entry name="ship_a" value="assets\ship_a"/>
  <entry name="ship_b" value="assets\ship_b"/>
</index>"#;
        let ship_a_macro =
            br#"<macros><macro name="ship_a_macro"><component ref="ship_a"/></macro></macros>"#;
        let ship_b_macro =
            br#"<macros><macro name="ship_b_macro"><component ref="ship_b"/></macro></macros>"#;
        let ship_a_comp = br#"<components><component name="ship_a"><source geometry="assets\ship_a_data"/><connections><connection name="c1"><parts><part name="part_main"><lods><lod index="1"/></lods></part></parts></connection></connections></component></components>"#;
        let ship_b_comp = br#"<components><component name="ship_b"><source geometry="assets\ship_b_data"/><connections><connection name="c1"><parts><part name="part_main"><lods><lod index="1"/></lods></part></parts></connection></connections></component></components>"#;

        write_cat_dat(
            game,
            "01.cat",
            "01.dat",
            &[
                ("index/macros.xml", base_macros),
                ("index/components.xml", base_comps),
                ("assets/ship_a_macro.xml", ship_a_macro),
                ("assets/ship_b_macro.xml", ship_b_macro),
                ("assets/ship_a.xml", ship_a_comp),
                ("assets/ship_b.xml", ship_b_comp),
                ("assets/ship_a_data/part_main-lod1.xmf", &base_xmf),
                ("assets/ship_b_data/part_main-lod1.xmf", &base_xmf),
            ],
        );

        // Mod with subst_01 (overrides ship_a), ext_01 (overrides ship_b + adds ship_c via diff),
        // and loose file (overrides ship_b over ext_01).
        let mod_dir = game.join("extensions/my_ship_mod");
        write_extension(&mod_dir, r#"<content id="my_ship_mod"/>"#);

        write_cat_dat(
            &mod_dir,
            "subst_01.cat",
            "subst_01.dat",
            &[("assets/ship_a_data/part_main-lod1.xmf", &subst_xmf)],
        );

        let diff_macros = br#"<diff>
  <add sel="/index">
    <entry name="ship_c_macro" value="extensions\my_ship_mod\assets\ship_c_macro"/>
  </add>
</diff>"#;
        let diff_comps = br#"<diff>
  <add sel="/index">
    <entry name="ship_c" value="extensions\my_ship_mod\assets\ship_c"/>
  </add>
</diff>"#;
        let ship_c_macro =
            br#"<macros><macro name="ship_c_macro"><component ref="ship_c"/></macro></macros>"#;
        let ship_c_comp = br#"<components><component name="ship_c"><source geometry="extensions\my_ship_mod\assets\ship_c_data"/><connections><connection name="c1"><parts><part name="part_main"><lods><lod index="1"/></lods></part></parts></connection></connections></component></components>"#;

        write_cat_dat(
            &mod_dir,
            "ext_01.cat",
            "ext_01.dat",
            &[
                ("index/macros.xml", diff_macros),
                ("index/components.xml", diff_comps),
                ("assets/ship_b_data/part_main-lod1.xmf", &ext_xmf),
                ("assets/ship_c_macro.xml", ship_c_macro),
                ("assets/ship_c.xml", ship_c_comp),
                ("assets/ship_c_data/part_main-lod1.xmf", &ext_xmf),
            ],
        );

        // Loose override for ship_b wins over ext_01.cat!
        std::fs::create_dir_all(mod_dir.join("assets/ship_b_data")).unwrap();
        std::fs::write(
            mod_dir.join("assets/ship_b_data/part_main-lod1.xmf"),
            &loose_xmf,
        )
        .unwrap();

        let mut loader = ModelLoader::new(game, None, None);

        // ship_a comes from subst_01 (max X = 4.0)
        let mesh_a = loader
            .load_model_for_macros(&["ship_a_macro".to_string()])
            .unwrap();
        assert!((mesh_a.bounds_max[0] - 4.0).abs() < 1e-5);

        // ship_b comes from loose file in mod (max X = 15.0)
        let mesh_b = loader
            .load_model_for_macros(&["ship_b_macro".to_string()])
            .unwrap();
        assert!((mesh_b.bounds_max[0] - 15.0).abs() < 1e-5);

        // ship_c was added via `<diff>` to index/macros.xml & index/components.xml (max X = 8.0)
        let mesh_c = loader
            .load_model_for_macros(&["ship_c_macro".to_string()])
            .unwrap();
        assert!((mesh_c.bounds_max[0] - 8.0).abs() < 1e-5);
    }

    #[test]
    fn station_preset_composes_depth_1_child_macros_and_skips_interiors() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        let module_xmf =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]], false);
        let room_xmf = build_simple_triangle_xmf(
            [[500.0, 0.0, 0.0], [501.0, 0.0, 0.0], [500.0, 1.0, 0.0]],
            false,
        );

        let macros_xml = br#"<index>
  <entry name="station_preset_macro" value="assets\station_preset_macro"/>
  <entry name="station_empty_proc_macro" value="assets\station_empty_proc_macro"/>
  <entry name="dock_module_macro" value="assets\dock_module_macro"/>
  <entry name="room_bar_macro" value="assets\room_bar_macro"/>
  <entry name="props_tradeoffer_01_macro" value="assets\room_bar_macro"/>
</index>"#;
        let comps_xml = br#"<index>
  <entry name="station_empty_comp" value="assets\station_empty_comp"/>
  <entry name="dock_module" value="assets\dock_module"/>
  <entry name="room_bar" value="assets\room_bar"/>
</index>"#;

        let station_preset_macro = br#"<macros>
  <macro name="station_preset_macro" class="station">
    <component ref="station_empty_comp"/>
    <connections>
      <connection ref="con_dock_a">
        <offset><position x="0" y="0" z="0"/></offset>
        <macro ref="dock_module_macro" connection="space"/>
      </connection>
      <connection ref="con_dock_b">
        <offset><position x="20" y="0" z="0"/></offset>
        <macro ref="dock_module_macro" connection="space"/>
      </connection>
      <connection ref="con_room">
        <macro ref="room_bar_macro" connection="space"/>
      </connection>
      <connection ref="con_trade">
        <macro ref="props_tradeoffer_01_macro" connection="space"/>
      </connection>
    </connections>
  </macro>
</macros>"#;

        let station_empty_proc_macro = br#"<macros>
  <macro name="station_empty_proc_macro" class="station">
    <component ref="station_empty_comp"/>
  </macro>
</macros>"#;

        let station_empty_comp = br#"<components>
  <component name="station_empty_comp" class="station">
    <connections/>
  </component>
</components>"#;

        let dock_macro =
            br#"<macros><macro name="dock_module_macro"><component ref="dock_module"/></macro></macros>"#;
        let dock_comp = br#"<components>
  <component name="dock_module">
    <connections>
      <connection name="c1">
        <parts><part name="part_dock"><lods><lod index="1"/></lods></part></parts>
      </connection>
    </connections>
  </component>
</components>"#;

        let room_macro =
            br#"<macros><macro name="room_bar_macro"><component ref="room_bar"/></macro></macros>"#;
        let room_comp = br#"<components>
  <component name="room_bar">
    <connections>
      <connection name="c1">
        <parts><part name="part_room"><lods><lod index="1"/></lods></part></parts>
      </connection>
    </connections>
  </component>
</components>"#;

        write_cat_dat(
            game,
            "01.cat",
            "01.dat",
            &[
                ("index/macros.xml", macros_xml),
                ("index/components.xml", comps_xml),
                ("assets/station_preset_macro.xml", station_preset_macro),
                (
                    "assets/station_empty_proc_macro.xml",
                    station_empty_proc_macro,
                ),
                ("assets/station_empty_comp.xml", station_empty_comp),
                ("assets/dock_module_macro.xml", dock_macro),
                ("assets/dock_module.xml", dock_comp),
                ("assets/dock_module_data/part_dock-lod1.xmf", &module_xmf),
                ("assets/room_bar_macro.xml", room_macro),
                ("assets/room_bar.xml", room_comp),
                ("assets/room_bar_data/part_room-lod1.xmf", &room_xmf),
            ],
        );

        let mut loader = ModelLoader::new(game, None, None);

        // 1. Fixed/preset station composes the two dock modules (6 verts, X in [0, 22])
        //    and skips `room_bar_macro` and `props_tradeoffer_01_macro`.
        let preset_mesh = loader
            .load_model_for_macros(&["station_preset_macro".to_string()])
            .unwrap();
        assert_eq!(preset_mesh.vertices.len(), 6);
        assert!((preset_mesh.bounds_min[0] - 0.0).abs() < 1e-5);
        assert!((preset_mesh.bounds_max[0] - 22.0).abs() < 1e-5);

        // 2. Procedural station with empty component & no static connections falls through
        //    to candidate 1 (`dock_module_macro`) cleanly!
        let proc_mesh = loader
            .load_model_for_macros(&[
                "station_empty_proc_macro".to_string(),
                "dock_module_macro".to_string(),
            ])
            .unwrap();
        assert_eq!(proc_mesh.vertices.len(), 3);
        assert!((proc_mesh.bounds_max[0] - 2.0).abs() < 1e-5);

        // 3. Empty candidate list or missing macros return Err cleanly.
        assert!(loader.load_model_for_macros(&[]).is_err());
        assert!(
            loader
                .load_model_for_macros(&["station_empty_proc_macro".to_string()])
                .is_err()
        );
    }

    #[test]
    fn connection_hierarchy_handles_cycles_safely_and_retries_decal_when_no_hull_parts() {
        // Cycle guard test
        let conns = vec![
            ParsedConnection {
                name: "a".to_string(),
                parent: Some("b".to_string()),
                tags: Vec::new(),
                offset_pos: Vec3::new(1.0, 0.0, 0.0),
                offset_rot: Quat::IDENTITY,
                parts: Vec::new(),
            },
            ParsedConnection {
                name: "b".to_string(),
                parent: Some("a".to_string()),
                tags: Vec::new(),
                offset_pos: Vec3::new(0.0, 2.0, 0.0),
                offset_rot: Quat::IDENTITY,
                parts: Vec::new(),
            },
        ];
        let world = resolve_connection_transforms(&conns);
        assert_eq!(world.len(), 2);
        assert!(world[0].0.is_finite());
        assert!(world[1].0.is_finite());

        // Decal-only component retry test
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();
        let decal_xmf =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [0.0, 3.0, 0.0]], false);
        write_cat_dat(
            game,
            "01.cat",
            "01.dat",
            &[
                (
                    "index/macros.xml",
                    br#"<index><entry name="decal_only_macro" value="assets\decal_only_macro"/></index>"#,
                ),
                (
                    "index/components.xml",
                    br#"<index><entry name="decal_only" value="assets\decal_only"/></index>"#,
                ),
                (
                    "assets/decal_only_macro.xml",
                    br#"<macros><macro name="decal_only_macro"><component ref="decal_only"/></macro></macros>"#,
                ),
                (
                    "assets/decal_only.xml",
                    br#"<components><component name="decal_only"><connections><connection name="c1" tags="part decal"><parts><part name="decal_sign"><lods><lod index="0"/></lods></part></parts></connection></connections></component></components>"#,
                ),
                ("assets/decal_only_data/decal_sign-lod0.xmf", &decal_xmf),
            ],
        );

        let mut loader = ModelLoader::new(game, None, None);
        let mesh = loader
            .load_model_for_macros(&["decal_only_macro".to_string()])
            .unwrap();
        assert_eq!(mesh.vertices.len(), 3);
        assert!((mesh.bounds_max[0] - 3.0).abs() < 1e-5);
    }

    #[test]
    fn euler_rotation_and_multi_macro_bundle_resolve_accurately() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        // Triangle along +X: (0,0,0), (2,0,0), (0,1,0)
        let part_xmf =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 1.0, 0.0]], false);

        // Wildcard macro index pointing to a multi-macro XML bundle
        let macros_xml = br#"<index>
  <entry name="bundle_*" value="assets\bundle_macros"/>
</index>"#;
        let comps_xml = br#"<index>
  <entry name="rotated_comp" value="assets\rotated_comp"/>
</index>"#;
        let bundle_xml = br#"<macros>
  <macro name="bundle_first_macro"><component ref="missing_comp"/></macro>
  <macro name="bundle_second_macro"><component ref="rotated_comp"/></macro>
</macros>"#;
        // 90 deg yaw rotates (2,0,0) -> (0,0,-2) under glam YXZ Euler
        let comp_xml = br#"<components>
  <component name="rotated_comp">
    <connections>
      <connection name="c_rot">
        <offset>
          <position x="10.0" y="0.0" z="0.0"/>
          <rotation yaw="90" pitch="0" roll="0"/>
        </offset>
        <parts>
          <part name="part_rot"><lods><lod index="0"/></lods></part>
        </parts>
      </connection>
    </connections>
  </component>
</components>"#;

        write_cat_dat(
            game,
            "01.cat",
            "01.dat",
            &[
                ("index/macros.xml", macros_xml),
                ("index/components.xml", comps_xml),
                ("assets/bundle_macros.xml", bundle_xml),
                ("assets/rotated_comp.xml", comp_xml),
                ("assets/rotated_comp_data/part_rot-lod0.xmf", &part_xmf),
            ],
        );

        let mut loader = ModelLoader::new(game, None, None);
        let mesh = loader
            .load_model_for_macros(&["bundle_second_macro".to_string()])
            .unwrap();
        assert_eq!(mesh.vertices.len(), 3);
        // After 90 deg yaw + translate (10, 0, 0): (2,0,0) becomes (10, 0, -2)
        assert!((mesh.vertices[1].pos[0] - 10.0).abs() < 1e-4);
        assert!((mesh.vertices[1].pos[2] - (-2.0)).abs() < 1e-4);
    }
}

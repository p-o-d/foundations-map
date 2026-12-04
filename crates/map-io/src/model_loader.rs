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
use map_domain::world::{ShipModuleAttachment, StationModulePlacement};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::macro_index::MacroIndex;
use crate::vfs::{VfsIndex, VfsLayerFile, normalize_vfs_path};
use crate::xmf::{compute_bounds, parse_xmf_filtered};
use crate::xml_parser::load_merged_xml_layers;

pub use crate::xmf::{ModelMesh, ModelVertex};

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// Preferred LOD lookup order for single objects (`lod1` is 5–10× smaller than
/// `lod0` while visually crisp in the preview card).
const PREFERRED_LODS: [u32; 4] = [1, 0, 2, 3];
/// Lighter LOD preference for medium multi-module stations (2–40 modules).
const STATION_MED_LODS: [u32; 4] = [2, 3, 1, 0];
/// Lightest LOD preference for huge multi-module complexes (> 40 modules).
const STATION_LARGE_LODS: [u32; 4] = [3, 2, 1, 0];

/// Cycle guard for component `<connection parent="...">` chains.
const MAX_HIERARCHY_DEPTH: usize = 16;

/// Station preset fallback caps (depth-1 child modules).
const MAX_STATION_CHILD_MODULES: usize = 16;
const MAX_STATION_TOTAL_VERTS: usize = 200_000;

/// Multi-module station assembly vertex budgets and per-module cache cap.
/// Above `STATION_SIMPLIFY_THRESHOLD_VERTS`, unique modules are lightly grid-welded
/// so 100% of modules in 400+ module mega-complexes render without dropping wings.
const STATION_SIMPLIFY_THRESHOLD_VERTS: usize = 900_000;
const STATION_SIMPLIFY_TARGET_VERTS: f32 = 650_000.0;
const MAX_STATION_ASSEMBLY_VERTS: usize = 2_500_000;
const MAX_CACHED_STATION_MODULES: usize = 256;

/// General cap on merged vertices for any single loaded model.
const MAX_MERGED_VERTICES: usize = 500_000;
/// Cap on merged vertices for a ship assembled with installed equipment modules
/// (engines, weapons, turrets, shields, dockareas, bridge).
const MAX_SHIP_ASSEMBLY_VERTS: usize = 1_000_000;
/// Preferred LOD order for equipment modules on large capital ships (> 20 attachments).
const SHIP_LARGE_MODULE_LODS: [u32; 4] = [1, 2, 0, 3];
/// Bounded cache cap for decoded ship equipment modules.
const MAX_CACHED_SHIP_MODULES: usize = 256;

type ConnectionTransformMap = HashMap<String, (Mat4, Quat)>;

#[derive(Debug, Clone)]
struct CachedShipModule {
    mesh: ModelMesh,
    /// Lowercase connection name -> world `(Mat4, Quat)` inside the module component.
    connections: ConnectionTransformMap,
}

/// Lazy, mod-aware 3D model loader backed by a models+XML [`VfsIndex`].
pub struct ModelLoader {
    vfs: VfsIndex,
    macro_index: MacroIndex,
    component_index: MacroIndex,
    /// Bounded cache of decoded station module meshes keyed by `(macro_lc, lod_tier)`.
    module_cache: HashMap<(String, u8), Option<ModelMesh>>,
    /// Bounded cache of decoded ship equipment modules + connection socket transforms
    /// keyed by `(macro_lc, lod_tier)`.
    ship_module_cache: HashMap<(String, u8), Option<CachedShipModule>>,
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
            module_cache: HashMap::new(),
            ship_module_cache: HashMap::new(),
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
            match self.load_single_macro(trimmed, 0, &PREFERRED_LODS, false) {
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

    /// Load a ship hull together with its installed equipment/modules (engines,
    /// weapons, turrets, shield generators, external dockareas, bridges, buildmodules).
    ///
    /// Each attachment is positioned at the parent ship component's exact resolved
    /// `<connection name="...">` socket transform (using native component XML
    /// quaternions and parent hierarchy chains) and aligned by the inverse of the
    /// child module's own attachment connection offset. Repeated equipment macros
    /// (e.g. 20 identical turrets on a carrier) are decoded once and cached.
    pub fn load_ship_assembly(
        &mut self,
        ship_macros: &[String],
        attachments: &[ShipModuleAttachment],
    ) -> Result<ModelMesh, String> {
        let mut last_err = String::from("no candidate ship macros provided");
        for candidate in ship_macros {
            let trimmed = candidate.trim();
            if trimmed.is_empty() {
                continue;
            }
            match self.load_ship_assembly_for_macro(trimmed, attachments) {
                Ok(mesh) if !mesh.vertices.is_empty() && !mesh.indices.is_empty() => {
                    return Ok(mesh);
                }
                Ok(_) => {
                    last_err = format!("ship macro '{trimmed}' resolved to an empty mesh");
                }
                Err(e) => {
                    last_err = format!("ship macro '{trimmed}': {e}");
                }
            }
        }
        Err(last_err)
    }

    fn load_ship_assembly_for_macro(
        &mut self,
        macro_name: &str,
        attachments: &[ShipModuleAttachment],
    ) -> Result<ModelMesh, String> {
        let macro_info = self.load_parsed_macro(macro_name)?;
        let Some(ref comp_ref) = macro_info.component_ref else {
            return self.load_single_macro(macro_name, 0, &PREFERRED_LODS, false);
        };

        let (mut hull_mesh, parent_conns) =
            self.load_component_with_connections(comp_ref, &PREFERRED_LODS, false)?;

        // Collect all attachments: live savegame equipment first, then any structural
        // ship-macro dockarea/bridge connections not already covered by the savegame.
        let mut covered_sockets: HashSet<String> = HashSet::with_capacity(attachments.len() + 4);
        let mut resolved_attachments: Vec<ShipModuleAttachment> =
            Vec::with_capacity(attachments.len() + 4);

        for att in attachments {
            let pconn = att.parent_connection.trim().to_ascii_lowercase();
            let mac = att.macro_name.trim().to_ascii_lowercase();
            if pconn.is_empty() || mac.is_empty() || mac.contains("_virtual_") {
                continue;
            }
            covered_sockets.insert(pconn.clone());
            resolved_attachments.push(ShipModuleAttachment {
                parent_connection: pconn,
                macro_name: mac,
                child_connection: att.child_connection.trim().to_ascii_lowercase(),
            });
        }

        for child in &macro_info.child_connections {
            let Some(ref pconn) = child.parent_connection else {
                continue;
            };
            if covered_sockets.contains(pconn) {
                continue;
            }
            let mac_lc = child.macro_ref.trim().to_ascii_lowercase();
            if mac_lc.is_empty()
                || mac_lc.contains("_virtual_")
                || !is_structural_ship_child_macro(&mac_lc)
            {
                continue;
            }
            covered_sockets.insert(pconn.clone());
            resolved_attachments.push(ShipModuleAttachment {
                parent_connection: pconn.clone(),
                macro_name: mac_lc,
                child_connection: child.child_connection.clone().unwrap_or_default(),
            });
        }

        if resolved_attachments.is_empty() {
            return Ok(hull_mesh);
        }

        let (lod_tier, preferred_lods): (u8, &[u32; 4]) = if resolved_attachments.len() > 20 {
            (1, &SHIP_LARGE_MODULE_LODS)
        } else {
            (0, &PREFERRED_LODS)
        };

        let mut merged_vertices = std::mem::take(&mut hull_mesh.vertices);
        let mut merged_indices = std::mem::take(&mut hull_mesh.indices);

        for att in &resolved_attachments {
            let Some(&(parent_mat, parent_rot)) = parent_conns.get(&att.parent_connection) else {
                continue;
            };
            let Some(child_mod) =
                self.load_cached_ship_module(&att.macro_name, lod_tier, preferred_lods)
            else {
                continue;
            };
            if merged_vertices.len() + child_mod.mesh.vertices.len() > MAX_SHIP_ASSEMBLY_VERTS {
                continue;
            }

            let (child_conn_mat, child_conn_rot) = if !att.child_connection.is_empty() {
                child_mod
                    .connections
                    .get(&att.child_connection)
                    .copied()
                    .unwrap_or((Mat4::IDENTITY, Quat::IDENTITY))
            } else {
                (Mat4::IDENTITY, Quat::IDENTITY)
            };

            let attach_mat = parent_mat * child_conn_mat.inverse();
            let attach_rot = (parent_rot * child_conn_rot.conjugate()).normalize();
            append_transformed_mesh(
                &mut merged_vertices,
                &mut merged_indices,
                &child_mod.mesh,
                attach_mat,
                attach_rot,
            );
        }

        let (bounds_min, bounds_max) = compute_bounds(&merged_vertices);
        Ok(ModelMesh {
            vertices: merged_vertices,
            indices: merged_indices,
            bounds_min,
            bounds_max,
        })
    }

    fn load_cached_ship_module(
        &mut self,
        macro_lc: &str,
        lod_tier: u8,
        preferred_lods: &[u32; 4],
    ) -> Option<CachedShipModule> {
        let key = (macro_lc.to_string(), lod_tier);
        if !self.ship_module_cache.contains_key(&key) {
            if self.ship_module_cache.len() >= MAX_CACHED_SHIP_MODULES {
                self.ship_module_cache.clear();
            }
            let loaded = self.decode_ship_module(macro_lc, preferred_lods);
            self.ship_module_cache.insert(key.clone(), loaded);
        }
        self.ship_module_cache.get(&key).and_then(Clone::clone)
    }

    fn decode_ship_module(
        &self,
        macro_name: &str,
        preferred_lods: &[u32; 4],
    ) -> Option<CachedShipModule> {
        let macro_info = self.load_parsed_macro(macro_name).ok()?;
        let comp_ref = macro_info.component_ref.as_deref()?;
        let (base_mesh_opt, connections) = self
            .load_component_connections_and_optional_mesh(comp_ref, preferred_lods, false)
            .ok()?;

        let mut mesh = base_mesh_opt.unwrap_or_else(|| ModelMesh {
            vertices: Vec::new(),
            indices: Vec::new(),
            bounds_min: [0.0; 3],
            bounds_max: [0.0; 3],
        });

        // Dockarea modules (e.g. `dockarea_arg_s_ship_03_macro`,
        // `dockarea_spl_xl_carrier_01_macro`) declare their physical landing pad
        // decks as child `dockingbay_*` macro connections — even when the dockarea's
        // own `part_main` is `collisiononly` (0 root visual parts).
        if macro_name.contains("dockarea") && !macro_info.child_connections.is_empty() {
            let bay_children: Vec<&ChildMacroConnection> = macro_info
                .child_connections
                .iter()
                .filter(|c| c.macro_ref.to_ascii_lowercase().contains("dockingbay"))
                .collect();
            let skip_bay_details = bay_children.len() > 4;
            let mut bay_cache: HashMap<String, Option<(ModelMesh, ConnectionTransformMap)>> =
                HashMap::new();

            for child in bay_children {
                let child_lc = child.macro_ref.trim().to_ascii_lowercase();
                let Some((parent_mat, parent_rot)) = child
                    .parent_connection
                    .as_deref()
                    .and_then(|c| connections.get(c))
                    .copied()
                else {
                    continue;
                };

                let entry = bay_cache.entry(child_lc.clone()).or_insert_with(|| {
                    let bay_info = self.load_parsed_macro(&child_lc).ok()?;
                    let bay_comp = bay_info.component_ref.as_deref()?;
                    let (bay_mesh, bay_conns) = self
                        .load_component_with_connections(bay_comp, preferred_lods, skip_bay_details)
                        .ok()?;
                    Some((weld_exact_vertices(bay_mesh), bay_conns))
                });
                let Some((bay_mesh, bay_conns)) = entry.as_ref() else {
                    continue;
                };
                if mesh.vertices.len() + bay_mesh.vertices.len() > MAX_SHIP_ASSEMBLY_VERTS {
                    continue;
                }
                let (bay_conn_mat, bay_conn_rot) = child
                    .child_connection
                    .as_deref()
                    .and_then(|c| bay_conns.get(c))
                    .copied()
                    .unwrap_or((Mat4::IDENTITY, Quat::IDENTITY));
                let attach_mat = parent_mat * bay_conn_mat.inverse();
                let attach_rot = (parent_rot * bay_conn_rot.conjugate()).normalize();
                append_transformed_mesh(
                    &mut mesh.vertices,
                    &mut mesh.indices,
                    bay_mesh,
                    attach_mat,
                    attach_rot,
                );
            }
            if !mesh.vertices.is_empty() {
                let (bounds_min, bounds_max) = compute_bounds(&mesh.vertices);
                mesh.bounds_min = bounds_min;
                mesh.bounds_max = bounds_max;
            }
        }

        if mesh.vertices.is_empty() || mesh.indices.is_empty() {
            return None;
        }
        Some(CachedShipModule {
            mesh: weld_exact_vertices(mesh),
            connections,
        })
    }

    fn load_parsed_macro(&self, macro_name: &str) -> Result<ParsedMacroInfo, String> {
        let macro_path = self
            .macro_index
            .resolve(macro_name)
            .ok_or_else(|| format!("macro '{macro_name}' not found in index/macros.xml"))?;

        let layers = self.vfs.read_layers(macro_path);
        if layers.is_empty() {
            return Err(format!("macro XML '{macro_path}' not found in VFS"));
        }
        let merged_docs = load_merged_xml_layers(&layers);
        parse_macro_docs(&merged_docs, macro_name)
            .ok_or_else(|| format!("macro '{macro_name}' definition not found in '{macro_path}'"))
    }

    /// Assemble a complete multi-module station mesh from savegame module placements
    /// (macro + station-local position/rotation in metres). Repeated module macros
    /// are decoded once and cached internally so large complexes assemble quickly.
    /// Falls back to [`Self::load_model_for_macros`] when `modules` is empty or
    /// resolves zero visual geometry.
    pub fn load_station_assembly(
        &mut self,
        modules: &[StationModulePlacement],
        fallback_macros: &[String],
    ) -> Result<ModelMesh, String> {
        if modules.is_empty() {
            return self.load_model_for_macros(fallback_macros);
        }

        let (lod_tier, preferred_lods, skip_details): (u8, &[u32; 4], bool) = if modules.len() == 1
        {
            (0, &PREFERRED_LODS, false)
        } else if modules.len() <= 5 {
            (1, &STATION_MED_LODS, true)
        } else {
            (2, &STATION_LARGE_LODS, true)
        };

        // Pass 1: resolve & cache every unique module macro (exact-welding UV-split
        // duplicate vertices) and compute total vertex count across all placements.
        let mut estimated_verts: usize = 0;
        let mut active_placements: Vec<(&StationModulePlacement, String)> =
            Vec::with_capacity(modules.len());

        for placement in modules {
            let trimmed = placement.macro_name.trim();
            if trimmed.is_empty() {
                continue;
            }
            let macro_lc = trimmed.to_ascii_lowercase();
            if is_skipped_station_child_macro(&macro_lc) {
                continue;
            }

            let cache_key = (macro_lc.clone(), lod_tier);
            if !self.module_cache.contains_key(&cache_key) {
                if self.module_cache.len() >= MAX_CACHED_STATION_MODULES {
                    self.module_cache.clear();
                }
                let loaded = self
                    .load_single_macro(trimmed, 1, preferred_lods, skip_details)
                    .ok()
                    .filter(|m| !m.vertices.is_empty() && !m.indices.is_empty())
                    .map(weld_exact_vertices);
                self.module_cache.insert(cache_key.clone(), loaded);
            }

            if let Some(Some(mod_mesh)) = self.module_cache.get(&cache_key) {
                estimated_verts = estimated_verts.saturating_add(mod_mesh.vertices.len());
                active_placements.push((placement, macro_lc));
            }
        }

        // Pass 2: for huge mega-complexes (e.g. 400+ modules) exceeding the vertex
        // threshold, lightly cluster-simplify each unique module ONCE so every single
        // module in the complex stays visible instead of truncating later wings.
        let simplified_map: Option<HashMap<String, ModelMesh>> = if estimated_verts
            > STATION_SIMPLIFY_THRESHOLD_VERTS
        {
            let ratio = (estimated_verts as f32 / STATION_SIMPLIFY_TARGET_VERTS).sqrt();
            let cell_fraction = (0.014 * ratio).clamp(0.014, 0.065);
            let mut map = HashMap::new();
            for (_, macro_lc) in &active_placements {
                if map.contains_key(macro_lc) {
                    continue;
                }
                if let Some(Some(base_mesh)) = self.module_cache.get(&(macro_lc.clone(), lod_tier))
                {
                    map.insert(
                        macro_lc.clone(),
                        simplify_module_mesh(base_mesh, cell_fraction),
                    );
                }
            }
            Some(map)
        } else {
            None
        };

        // Pass 3: transform and merge every module placement.
        let mut merged_vertices: Vec<ModelVertex> = Vec::new();
        let mut merged_indices: Vec<u32> = Vec::new();

        for (placement, macro_lc) in &active_placements {
            let mod_mesh = if let Some(ref smap) = simplified_map {
                smap.get(macro_lc)
            } else {
                self.module_cache
                    .get(&(macro_lc.clone(), lod_tier))
                    .and_then(Option::as_ref)
            };
            let Some(mod_mesh) = mod_mesh else {
                continue;
            };
            if merged_vertices.len() + mod_mesh.vertices.len() > MAX_STATION_ASSEMBLY_VERTS {
                continue;
            }

            let rot = if placement.rotation.length_squared() > 1e-12 {
                placement.rotation.normalize()
            } else {
                Quat::IDENTITY
            };
            let mat = Mat4::from_rotation_translation(rot, placement.position);
            append_transformed_mesh(
                &mut merged_vertices,
                &mut merged_indices,
                mod_mesh,
                mat,
                rot,
            );
        }

        if !merged_vertices.is_empty() && !merged_indices.is_empty() {
            let (bounds_min, bounds_max) = compute_bounds(&merged_vertices);
            return Ok(ModelMesh {
                vertices: merged_vertices,
                indices: merged_indices,
                bounds_min,
                bounds_max,
            });
        }

        if !fallback_macros.is_empty() {
            return self.load_model_for_macros(fallback_macros);
        }

        Err("station assembly resolved 0 visual modules".to_string())
    }

    fn load_single_macro(
        &self,
        macro_name: &str,
        depth: usize,
        preferred_lods: &[u32; 4],
        skip_details: bool,
    ) -> Result<ModelMesh, String> {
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
            match self.load_component_mesh(comp_ref, preferred_lods, skip_details) {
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
            let Ok(child_mesh) =
                self.load_single_macro(&child.macro_ref, 1, &STATION_MED_LODS, true)
            else {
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

    fn load_component_mesh(
        &self,
        component_ref: &str,
        preferred_lods: &[u32; 4],
        skip_details: bool,
    ) -> Result<ModelMesh, String> {
        self.load_component_with_connections(component_ref, preferred_lods, skip_details)
            .map(|(mesh, _)| mesh)
    }

    fn load_component_with_connections(
        &self,
        component_ref: &str,
        preferred_lods: &[u32; 4],
        skip_details: bool,
    ) -> Result<(ModelMesh, ConnectionTransformMap), String> {
        let (mesh_opt, conn_map) = self.load_component_connections_and_optional_mesh(
            component_ref,
            preferred_lods,
            skip_details,
        )?;
        match mesh_opt {
            Some(mesh) => Ok((mesh, conn_map)),
            None => Err(format!(
                "component '{component_ref}' resolved 0 visual .xmf parts"
            )),
        }
    }

    fn load_component_connections_and_optional_mesh(
        &self,
        component_ref: &str,
        preferred_lods: &[u32; 4],
        skip_details: bool,
    ) -> Result<(Option<ModelMesh>, ConnectionTransformMap), String> {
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
        let conn_map = build_connection_transform_map(&parsed.connections, &world_transforms);

        // When assembling multi-module stations or large multi-pad dockareas, first
        // try skipping close-up greeble `detail_*` parts (which only have lod0) so
        // every module fits inside the vertex budget. Fall back automatically if a
        // component only declares `detail_*` parts.
        if skip_details
            && let Some(mesh) = self.assemble_component_parts(
                &parsed,
                &world_transforms,
                ext_prefix,
                preferred_lods,
                /* allow_decal_fx */ false,
                /* skip_details */ true,
            )
        {
            return Ok((Some(mesh), conn_map));
        }

        // Strict exterior solid filtering; if 0 visual parts load (e.g. a pure FX/
        // hologram object), retry relaxing non-exhaust decals/interior parts.
        if let Some(mesh) = self.assemble_component_parts(
            &parsed,
            &world_transforms,
            ext_prefix,
            preferred_lods,
            /* allow_decal_fx */ false,
            /* skip_details */ false,
        ) {
            return Ok((Some(mesh), conn_map));
        }
        if let Some(mesh) = self.assemble_component_parts(
            &parsed,
            &world_transforms,
            ext_prefix,
            preferred_lods,
            /* allow_decal_fx */ true,
            /* skip_details */ false,
        ) {
            return Ok((Some(mesh), conn_map));
        }

        Ok((None, conn_map))
    }

    fn assemble_component_parts(
        &self,
        comp: &ParsedComponent,
        world_transforms: &[(Mat4, Quat)],
        ext_prefix: Option<&str>,
        preferred_lods: &[u32; 4],
        allow_decal_fx: bool,
        skip_details: bool,
    ) -> Option<ModelMesh> {
        let mut merged_vertices: Vec<ModelVertex> = Vec::new();
        let mut merged_indices: Vec<u32> = Vec::new();

        // Detect whether this component already supplies an exterior cockpit glass
        // part so we can skip redundant coplanar `glass_inside` shells (avoiding
        // double-sided Z-fighting) while still keeping `glass_inside` on ships that
        // have no separate exterior glass mesh.
        let has_exterior_glass = comp.connections.iter().any(|conn| {
            if is_hard_skipped_connection_tags(&conn.tags) {
                return false;
            }
            conn.parts.iter().any(|part| {
                !part.lods.is_empty()
                    && is_exterior_cockpit_glass_part(
                        &part.name.to_ascii_lowercase(),
                        &part.materials,
                    )
            })
        });

        // Detect docking bay elevator floors (`anim_floor`, closed deck flush at y=0).
        // When present, skip the stowed underground vertical shaft blast doors
        // (`anim_door_01`/`anim_door_02`) hidden underneath `anim_floor`.
        let has_dock_floor = comp.connections.iter().any(|conn| {
            if is_hard_skipped_connection_tags(&conn.tags) {
                return false;
            }
            conn.parts
                .iter()
                .any(|part| !part.lods.is_empty() && part.name.eq_ignore_ascii_case("anim_floor"))
        });

        for (conn_idx, conn) in comp.connections.iter().enumerate() {
            if is_hard_skipped_connection_tags(&conn.tags) {
                continue;
            }
            let soft_skipped_conn =
                is_soft_skipped_connection_tags(&conn.tags, allow_decal_fx, skip_details);
            let (world_mat, world_rot) = world_transforms[conn_idx];

            for part in &conn.parts {
                if part.lods.is_empty() {
                    continue;
                }
                let part_lc = part.name.to_ascii_lowercase();
                if has_dock_floor
                    && matches!(
                        part_lc.as_str(),
                        "anim_door_01" | "anim_door_02" | "detail_s_door_01" | "detail_s_door_02"
                    )
                {
                    continue;
                }
                let is_glass = is_cockpit_glass_part(&part_lc, &part.materials);

                if is_glass {
                    // Cockpit glass is kept as solid hull geometry even if tagged `fx`
                    // or `visible_inside` or named `fx_glass*`; skip only redundant
                    // inside-only shells when an exterior shell is already present, and
                    // skip close-up detail glass in multi-module station assembly mode.
                    if skip_details && part_lc.starts_with("detail_") {
                        continue;
                    }
                    if has_exterior_glass
                        && is_interior_only_cockpit_glass_part(&part_lc, &part.materials)
                    {
                        continue;
                    }
                } else {
                    if soft_skipped_conn {
                        continue;
                    }
                    if is_skipped_part_name(&part_lc, allow_decal_fx) {
                        continue;
                    }
                    if skip_details && part_lc.starts_with("detail_") {
                        continue;
                    }
                    if is_skipped_part_materials(&part.materials, allow_decal_fx) {
                        continue;
                    }
                }

                let Some(part_mesh) = self.load_part_mesh(
                    &comp.source_geometry,
                    ext_prefix,
                    &part_lc,
                    &part.lods,
                    preferred_lods,
                    /* strip_fx_materials */ !allow_decal_fx,
                ) else {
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
        preferred_lods: &[u32; 4],
        strip_fx_materials: bool,
    ) -> Option<ModelMesh> {
        // Preferred LOD order, then any remaining declared LODs ascending.
        let mut candidate_lods: Vec<u32> = Vec::with_capacity(available_lods.len());
        for &lod in preferred_lods {
            if available_lods.contains(&lod) {
                candidate_lods.push(lod);
            }
        }
        let mut extra: Vec<u32> = available_lods
            .iter()
            .copied()
            .filter(|lod| !preferred_lods.contains(lod))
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
            match parse_xmf_filtered(&raw, strip_fx_materials) {
                Ok(mesh) if !mesh.vertices.is_empty() && !mesh.indices.is_empty() => {
                    return Some(mesh);
                }
                Ok(_) | Err(_) => {
                    // Try next available LOD if this file was empty, FX-only, or malformed.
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
    parent_connection: Option<String>,
    macro_ref: String,
    child_connection: Option<String>,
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
    materials: Vec<String>,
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
    let mut cur_conn_parent_ref: Option<String> = None;
    let mut cur_conn_ref: Option<String> = None;
    let mut cur_conn_child_conn: Option<String> = None;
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
                                cur_conn_child_conn = attr_unescaped(e, "connection")
                                    .map(|s| s.trim().to_ascii_lowercase())
                                    .filter(|s| !s.is_empty());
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
                            cur_conn_parent_ref = attr_unescaped(e, "ref")
                                .map(|s| s.trim().to_ascii_lowercase())
                                .filter(|s| !s.is_empty());
                            cur_conn_ref = None;
                            cur_conn_child_conn = None;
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
                                cur_conn_child_conn = attr_unescaped(e, "connection")
                                    .map(|s| s.trim().to_ascii_lowercase())
                                    .filter(|s| !s.is_empty());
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
                                parent_connection: cur_conn_parent_ref.take(),
                                macro_ref: mref,
                                child_connection: cur_conn_child_conn.take(),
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
                                            materials: Vec::new(),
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
                        } else if part_depth == 1
                            && lods_depth == 1
                            && name.eq_ignore_ascii_case("material")
                            && let Some(ref mut part) = cur_part
                            && let Some(mref) = attr_unescaped(e, "ref")
                        {
                            let m_lc = mref.trim().to_ascii_lowercase();
                            if !m_lc.is_empty() && !part.materials.contains(&m_lc) {
                                part.materials.push(m_lc);
                            }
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
                    } else if name.eq_ignore_ascii_case("connection") && conn_depth == 0 {
                        if let Some(ref mut comp) = cur_comp {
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
                            comp.connections.push(ParsedConnection {
                                name: cname,
                                parent,
                                tags,
                                offset_pos: Vec3::ZERO,
                                offset_rot: Quat::IDENTITY,
                                parts: Vec::new(),
                            });
                        }
                    } else if conn_depth == 1 {
                        if parts_depth == 1 && part_depth == 0 && name.eq_ignore_ascii_case("part")
                        {
                            let has_ref =
                                attr_unescaped(e, "ref").is_some_and(|r| !r.trim().is_empty());
                            if !has_ref
                                && let Some(pname) = attr_unescaped(e, "name")
                                && let Some(ref mut conn) = cur_conn
                            {
                                let trimmed = pname.trim();
                                if !trimmed.is_empty() {
                                    conn.parts.push(ParsedPart {
                                        name: trimmed.to_string(),
                                        lods: Vec::new(),
                                        materials: Vec::new(),
                                    });
                                }
                            }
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
                        } else if part_depth == 1
                            && lods_depth == 1
                            && name.eq_ignore_ascii_case("lod")
                            && let Some(ref mut part) = cur_part
                            && let Some(idx_str) = attr_unescaped(e, "index")
                            && let Ok(idx) = idx_str.trim().parse::<u32>()
                            && !part.lods.contains(&idx)
                        {
                            part.lods.push(idx);
                        } else if part_depth == 1
                            && lods_depth == 1
                            && name.eq_ignore_ascii_case("material")
                            && let Some(ref mut part) = cur_part
                            && let Some(mref) = attr_unescaped(e, "ref")
                        {
                            let m_lc = mref.trim().to_ascii_lowercase();
                            if !m_lc.is_empty() && !part.materials.contains(&m_lc) {
                                part.materials.push(m_lc);
                            }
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

fn build_connection_transform_map(
    connections: &[ParsedConnection],
    world_transforms: &[(Mat4, Quat)],
) -> ConnectionTransformMap {
    let mut map = HashMap::with_capacity(connections.len());
    for (conn, &xf) in connections.iter().zip(world_transforms.iter()) {
        let name_lc = conn.name.trim().to_ascii_lowercase();
        if !name_lc.is_empty() {
            map.entry(name_lc).or_insert(xf);
        }
    }
    map
}

fn is_structural_ship_child_macro(macro_lc: &str) -> bool {
    macro_lc.contains("dockarea")
        || macro_lc.starts_with("bridge_")
        || macro_lc.contains("_bridge_")
        || macro_lc.contains("buildmodule")
}

/// Hard-excluded connection tags that are NEVER rendered (even for cockpit glass
/// or fallback passes): invisible collision-only volumes, wrecks, camera-culled
/// helpers, trigger volumes, export-skipped placeholders, and velocity-scaled
/// exhaust plumes. Note: plain `"collision"` (without `"collisiononly"`) marks
/// regular visual parts that also have physics collision — most importantly
/// docking bay `anim_floor` pad decks — so it is NOT excluded here.
fn is_hard_skipped_connection_tags(tags: &[String]) -> bool {
    for tag in tags {
        match tag.as_str() {
            "collisiononly" | "collisionbox" | "geometryinvisible" | "wreck" | "nocam"
            | "speedscale" | "speedscale_forward" | "skipexport" | "triggerpart" | "areadamage" => {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Soft-excluded connection tags skipped for non-glass parts in strict exterior
/// mode or multi-module station detail-skip mode.
fn is_soft_skipped_connection_tags(
    tags: &[String],
    allow_decal_fx: bool,
    skip_details: bool,
) -> bool {
    for tag in tags {
        match tag.as_str() {
            "fx" | "decal" | "textureanimation" | "visible_inside" | "trigger_inside"
            | "trigger_interact" | "elevator_button"
                if !allow_decal_fx =>
            {
                return true;
            }
            "detail_xs" | "detail_s" | "detail_m" | "detail_l" | "detail_xl" | "anim_cockpit"
            | "envmap_cockpit" | "walk_stairway"
                if skip_details =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn is_glass_overlay_fx_name(part_name_lc: &str) -> bool {
    part_name_lc.contains("glass_dirt")
        || part_name_lc.contains("glass_mode")
        || part_name_lc.contains("glass_trim")
        || part_name_lc.contains("glass_frame")
        || part_name_lc.contains("windowtrim")
        || part_name_lc.contains("modetrim")
        || part_name_lc.contains("screenborder")
        || part_name_lc.contains("screeneffect")
        || part_name_lc.contains("window_border")
        || part_name_lc.contains("window_modes")
}

fn is_cockpit_glass_material(mat_lc: &str) -> bool {
    mat_lc.contains("cockpitglass")
        || mat_lc.contains("cockpit_glass")
        || mat_lc.contains("glass_outside")
        || mat_lc.contains("glass_inside")
        || mat_lc.contains("glassinterior")
        || mat_lc.contains("glass_interior")
}

/// Returns true when a part represents solid cockpit/bridge canopy glass geometry
/// (excluding flat dirt/mode/HUD trim overlays) so it is rendered with the same
/// solid hull material instead of leaving a hole in the cockpit.
fn is_cockpit_glass_part(part_name_lc: &str, materials: &[String]) -> bool {
    if is_glass_overlay_fx_name(part_name_lc) {
        return false;
    }
    if materials.iter().any(|m| is_cockpit_glass_material(m)) {
        return true;
    }
    if materials.is_empty() {
        return part_name_lc.contains("cockpitglass")
            || part_name_lc.contains("cockpit_glass")
            || part_name_lc.contains("glass_outside")
            || part_name_lc.contains("glassoutside")
            || part_name_lc.contains("glas_outside")
            || part_name_lc.contains("glass_inside")
            || part_name_lc.contains("glas_inside")
            || part_name_lc.starts_with("fx_glass")
            || part_name_lc == "anim_glass";
    }
    false
}

fn is_exterior_cockpit_glass_part(part_name_lc: &str, materials: &[String]) -> bool {
    if !is_cockpit_glass_part(part_name_lc, materials) {
        return false;
    }
    if materials.iter().any(|m| m.contains("outside")) {
        return true;
    }
    if !materials.is_empty() && materials.iter().all(|m| m.contains("inside")) {
        return false;
    }
    !part_name_lc.contains("inside")
}

fn is_interior_only_cockpit_glass_part(part_name_lc: &str, materials: &[String]) -> bool {
    is_cockpit_glass_part(part_name_lc, materials)
        && !is_exterior_cockpit_glass_part(part_name_lc, materials)
}

fn is_skipped_part_name(part_name_lc: &str, allow_decal_fx: bool) -> bool {
    // Always skip collision volumes, wrecks, helper/anchor dummies, IK lookat
    // targets, engine exhaust cones, and headlight cones.
    if part_name_lc.ends_with("_wreck")
        || part_name_lc.ends_with("_collision")
        || part_name_lc.ends_with("_collisiononly")
        || part_name_lc.starts_with("collisionsphere")
        || part_name_lc.starts_with("bounding_box")
        || part_name_lc.starts_with("damagearea")
        || part_name_lc.starts_with("dummy_")
        || part_name_lc.contains("_dummy")
        || part_name_lc.contains("lookat_target")
        || part_name_lc.contains("lightcone")
        || part_name_lc.contains("light_cone")
        || part_name_lc.contains("exhaust")
        || part_name_lc.starts_with("anim_flame")
        || part_name_lc.starts_with("flame_")
        || part_name_lc.contains("_flame_")
        || part_name_lc.ends_with("_flame")
        || part_name_lc.starts_with("anim_thruster")
        || part_name_lc.starts_with("fx_thruster")
        || part_name_lc == "part_shadow_box"
    {
        return true;
    }

    if !allow_decal_fx
        && (part_name_lc.starts_with("fx_")
            || part_name_lc.starts_with("part_fx_")
            || part_name_lc.starts_with("decal_")
            || part_name_lc.contains("_decals")
            || part_name_lc.ends_with("_decal")
            || part_name_lc.contains("poslight")
            || is_glass_overlay_fx_name(part_name_lc))
    {
        return true;
    }
    false
}

/// Returns true when a part declares XML materials and EVERY material belongs to
/// non-solid FX, exhaust, lightcone, HUD overlay, interior glass, or floating decals.
/// Multi-material hull parts (like `part_main` mixing hull + tiny emissive strips)
/// are never skipped here.
fn is_skipped_part_materials(materials: &[String], allow_decal_fx: bool) -> bool {
    if materials.is_empty() {
        return false;
    }
    // Always exclude pure exhaust / thruster / lightcone parts even on fallback.
    if materials.iter().all(|m| {
        m.contains("thruster")
            || m.contains("engine_fx")
            || m.contains("enginefx")
            || m.contains("exhaust")
            || m.contains("lightcone")
            || m.contains("light_cone")
    }) {
        return true;
    }
    if allow_decal_fx {
        return false;
    }
    materials.iter().all(|m| is_non_solid_part_material(m))
}

fn is_non_solid_part_material(mat_lc: &str) -> bool {
    mat_lc.starts_with("p2fx.")
        || mat_lc.starts_with("p1effects.")
        || mat_lc.starts_with("effects.")
        || mat_lc.starts_with("enginefx")
        || crate::xmf::is_xmf_excluded_fx_material(mat_lc)
        || mat_lc.contains("gradientcolour")
        || mat_lc.contains("gradient_colour")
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

/// Deduplicate vertices that share identical `(position, normal)` (split only by
/// UVs or material seams in X4 `.xmf` buffers, which the untextured preview ignores).
fn weld_exact_vertices(mesh: ModelMesh) -> ModelMesh {
    if mesh.vertices.is_empty() || mesh.indices.is_empty() {
        return mesh;
    }

    let mut map: HashMap<[u32; 6], u32> = HashMap::with_capacity(mesh.vertices.len());
    let mut new_verts: Vec<ModelVertex> = Vec::with_capacity(mesh.vertices.len());
    let mut remap: Vec<u32> = Vec::with_capacity(mesh.vertices.len());

    let canonical_bits = |f: f32| -> u32 {
        if f == 0.0 {
            0.0f32.to_bits()
        } else {
            f.to_bits()
        }
    };

    for v in &mesh.vertices {
        let key = [
            canonical_bits(v.pos[0]),
            canonical_bits(v.pos[1]),
            canonical_bits(v.pos[2]),
            canonical_bits(v.normal[0]),
            canonical_bits(v.normal[1]),
            canonical_bits(v.normal[2]),
        ];
        let idx = *map.entry(key).or_insert_with(|| {
            let next = new_verts.len() as u32;
            new_verts.push(*v);
            next
        });
        remap.push(idx);
    }

    let mut new_indices = Vec::with_capacity(mesh.indices.len());
    for tri in mesh.indices.as_chunks::<3>().0 {
        let a = remap[tri[0] as usize];
        let b = remap[tri[1] as usize];
        let c = remap[tri[2] as usize];
        if a != b && b != c && a != c {
            new_indices.push(a);
            new_indices.push(b);
            new_indices.push(c);
        }
    }

    if new_verts.is_empty() || new_indices.is_empty() {
        return mesh;
    }

    ModelMesh {
        vertices: new_verts,
        indices: new_indices,
        bounds_min: mesh.bounds_min,
        bounds_max: mesh.bounds_max,
    }
}

/// Lightweight spatial-grid vertex clustering for huge multi-module mega-complexes.
/// Merges nearby vertices within `cell_fraction` of the module's bounding diagonal,
/// drops degenerate triangles, and preserves the module's 3D silhouette.
fn simplify_module_mesh(mesh: &ModelMesh, cell_fraction: f32) -> ModelMesh {
    if mesh.vertices.len() < 120 || mesh.indices.len() < 360 || cell_fraction <= 0.0 {
        return mesh.clone();
    }

    let min = Vec3::from_array(mesh.bounds_min);
    let max = Vec3::from_array(mesh.bounds_max);
    let diag = (max - min).length();
    if !diag.is_finite() || diag < 1e-4 {
        return mesh.clone();
    }
    let cell = (diag * cell_fraction).max(0.25);
    let inv_cell = 1.0 / cell;

    // Cluster by `(cell_x, cell_y, cell_z, normal_octant)` so sharp corners stay crisp.
    struct Accum {
        pos_sum: Vec3,
        norm_sum: Vec3,
        count: u32,
        out_idx: u32,
    }

    let mut cells: HashMap<(i32, i32, i32, u8), usize> =
        HashMap::with_capacity(mesh.vertices.len() / 2);
    let mut accums: Vec<Accum> = Vec::with_capacity(mesh.vertices.len() / 2);
    let mut vert_to_cell: Vec<u32> = Vec::with_capacity(mesh.vertices.len());

    for v in &mesh.vertices {
        let p = Vec3::from_array(v.pos);
        let n = Vec3::from_array(v.normal);
        let cx = ((p.x - min.x) * inv_cell).floor() as i32;
        let cy = ((p.y - min.y) * inv_cell).floor() as i32;
        let cz = ((p.z - min.z) * inv_cell).floor() as i32;
        let oct =
            (u8::from(n.x >= 0.0)) | (u8::from(n.y >= 0.0) << 1) | (u8::from(n.z >= 0.0) << 2);
        let key = (cx, cy, cz, oct);
        let slot = if let Some(&existing) = cells.get(&key) {
            existing
        } else {
            let next = accums.len();
            cells.insert(key, next);
            accums.push(Accum {
                pos_sum: Vec3::ZERO,
                norm_sum: Vec3::ZERO,
                count: 0,
                out_idx: next as u32,
            });
            next
        };
        accums[slot].pos_sum += p;
        accums[slot].norm_sum += n;
        accums[slot].count += 1;
        vert_to_cell.push(accums[slot].out_idx);
    }

    let mut new_indices = Vec::with_capacity(mesh.indices.len() / 2);
    for tri in mesh.indices.as_chunks::<3>().0 {
        let a = vert_to_cell[tri[0] as usize];
        let b = vert_to_cell[tri[1] as usize];
        let c = vert_to_cell[tri[2] as usize];
        if a != b && b != c && a != c {
            new_indices.push(a);
            new_indices.push(b);
            new_indices.push(c);
        }
    }

    if new_indices.is_empty() {
        return mesh.clone();
    }

    let new_vertices: Vec<ModelVertex> = accums
        .into_iter()
        .map(|a| {
            let pos = (a.pos_sum / (a.count.max(1) as f32)).to_array();
            let unit = a.norm_sum.normalize_or_zero();
            let normal = if unit.length_squared() > 0.0 {
                unit.to_array()
            } else {
                [0.0, 1.0, 0.0]
            };
            ModelVertex { pos, normal }
        })
        .collect();

    let (bounds_min, bounds_max) = compute_bounds(&new_vertices);
    ModelMesh {
        vertices: new_vertices,
        indices: new_indices,
        bounds_min,
        bounds_max,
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

    #[test]
    fn skips_exhaust_lightcone_dummy_and_decal_parts_while_keeping_dummy_parent_transforms() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        let hull =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 2.0, 0.0]], false);
        let thruster_housing = build_simple_triangle_xmf(
            [[0.0, 0.0, -2.0], [1.0, 0.0, -2.0], [0.0, 1.0, -2.0]],
            false,
        );
        let gear_child =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], false);
        // Huge stray geometry for parts that MUST be excluded.
        let stray = build_simple_triangle_xmf(
            [[0.0, 0.0, 200.0], [50.0, 0.0, 200.0], [-50.0, 0.0, -200.0]],
            false,
        );

        let macros_xml = br#"<index>
  <entry name="ship_pe_test_macro" value="assets\ship_pe_test_macro"/>
</index>"#;
        let comps_xml = br#"<index>
  <entry name="ship_pe_test" value="assets\ship_pe_test"/>
</index>"#;
        let macro_xml = br#"<macros>
  <macro name="ship_pe_test_macro"><component ref="ship_pe_test"/></macro>
</macros>"#;
        let comp_xml = br#"<components>
  <component name="ship_pe_test">
    <source geometry="assets\ship_pe_test_data"/>
    <connections>
      <connection name="c_main" tags="engineeffect part">
        <parts>
          <part name="part_main">
            <lods><lod index="0"><materials><material id="1" ref="p2generic.gen_p2_hulltexture_02_a"/></materials></lod></lods>
          </part>
        </parts>
      </connection>
      <connection name="c_thruster_housing" tags="part">
        <parts>
          <part name="detail_l_thrusters">
            <lods><lod index="0"><materials><material id="1" ref="p2generic.gen_p2_hulltexture_01"/></materials></lod></lods>
          </part>
        </parts>
      </connection>
      <connection name="c_dummy" tags="animation nocollision part">
        <offset><position x="10.0" y="0.0" z="0.0"/></offset>
        <parts>
          <part name="dummy_rear_landinggear"><lods><lod index="0"/></lods></part>
        </parts>
      </connection>
      <connection name="c_gear" parent="dummy_rear_landinggear" tags="animation part">
        <offset><position x="0.0" y="3.0" z="0.0"/></offset>
        <parts>
          <part name="part_rear_foot">
            <lods><lod index="0"><materials><material id="1" ref="p2generic.gen_p2_hulltexture_02_a"/></materials></lod></lods>
          </part>
        </parts>
      </connection>
      <connection name="c_lightcone" tags="animation detail_l fx nocollision part textureanimation visible_inside">
        <parts>
          <part name="anim_lightcone_01001">
            <lods><lod index="0"><materials><material id="1" ref="p2fx.fx_p2_lightcones_01_a"/></materials></lod></lods>
          </part>
        </parts>
      </connection>
      <connection name="c_flame" tags="animation detail_l engineeffect fx nocollision part speedscale_forward textureanimation">
        <parts>
          <part name="anim_flame_01">
            <lods><lod index="0"><materials><material id="1" ref="p2fx.fx_p2_thruster_01"/></materials></lod></lods>
          </part>
        </parts>
      </connection>
      <connection name="c_decal_only" tags="detail_l nocollision part">
        <parts>
          <part name="detail_l_engines">
            <lods><lod index="0"><materials><material id="1" ref="p2generic.gen_p2_decal_01"/></materials></lod></lods>
          </part>
        </parts>
      </connection>
      <connection name="c_lookat" tags="animation detail_xs nocollision part">
        <parts>
          <part name="detail_xs_lookat_target">
            <lods><lod index="0"><materials><material id="1" ref="p2generic.gen_p2_hullpattern_01"/></materials></lod></lods>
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
                ("index/components.xml", comps_xml),
                ("assets/ship_pe_test_macro.xml", macro_xml),
                ("assets/ship_pe_test.xml", comp_xml),
                ("assets/ship_pe_test_data/part_main-lod0.xmf", &hull),
                (
                    "assets/ship_pe_test_data/detail_l_thrusters-lod0.xmf",
                    &thruster_housing,
                ),
                (
                    "assets/ship_pe_test_data/dummy_rear_landinggear-lod0.xmf",
                    &stray,
                ),
                (
                    "assets/ship_pe_test_data/part_rear_foot-lod0.xmf",
                    &gear_child,
                ),
                (
                    "assets/ship_pe_test_data/anim_lightcone_01001-lod0.xmf",
                    &stray,
                ),
                ("assets/ship_pe_test_data/anim_flame_01-lod0.xmf", &stray),
                ("assets/ship_pe_test_data/detail_l_engines-lod0.xmf", &stray),
                (
                    "assets/ship_pe_test_data/detail_xs_lookat_target-lod0.xmf",
                    &stray,
                ),
            ],
        );

        let mut loader = ModelLoader::new(game, None, None);
        let mesh = loader
            .load_model_for_macros(&["ship_pe_test_macro".to_string()])
            .unwrap();

        // Exactly 3 solid parts kept (part_main, detail_l_thrusters, part_rear_foot) = 9 vertices.
        assert_eq!(mesh.vertices.len(), 9);
        // Bounds stay tightly within solid hull + gear child (x: 0..11, y: 0..4, z: -2..0),
        // proving lightcone / flame / dummy / decal / lookat_target were all excluded AND
        // part_rear_foot inherited dummy_rear_landinggear's x=+10 parent offset.
        assert!((mesh.bounds_min[2] - (-2.0)).abs() < 1e-4);
        assert!((mesh.bounds_max[2] - 0.0).abs() < 1e-4);
        assert!((mesh.bounds_max[0] - 11.0).abs() < 1e-4);
        assert!((mesh.bounds_max[1] - 4.0).abs() < 1e-4);
    }

    #[test]
    fn load_station_assembly_places_and_caches_multiple_modules() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        let mod_a_lod2 =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]], false);
        let mod_b_lod2 =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [0.0, 0.0, 20.0], [0.0, 5.0, 0.0]], false);

        let macros_xml = br#"<index>
  <entry name="mod_a_macro" value="assets\mod_a_macro"/>
  <entry name="mod_b_macro" value="assets\mod_b_macro"/>
</index>"#;
        let comps_xml = br#"<index>
  <entry name="mod_a" value="assets\mod_a"/>
  <entry name="mod_b" value="assets\mod_b"/>
</index>"#;
        let mac_a =
            br#"<macros><macro name="mod_a_macro"><component ref="mod_a"/></macro></macros>"#;
        let mac_b =
            br#"<macros><macro name="mod_b_macro"><component ref="mod_b"/></macro></macros>"#;
        let comp_a = br#"<components><component name="mod_a"><source geometry="assets\mod_a_data"/><connections><connection name="c0" tags="part"><parts><part name="part_main"><lods><lod index="0"/><lod index="2"/></lods></part></parts></connection></connections></component></components>"#;
        let comp_b = br#"<components><component name="mod_b"><source geometry="assets\mod_b_data"/><connections><connection name="c0" tags="part"><parts><part name="part_main"><lods><lod index="2"/></lods></part></parts></connection></connections></component></components>"#;

        write_cat_dat(
            game,
            "01.cat",
            "01.dat",
            &[
                ("index/macros.xml", macros_xml),
                ("index/components.xml", comps_xml),
                ("assets/mod_a_macro.xml", mac_a),
                ("assets/mod_b_macro.xml", mac_b),
                ("assets/mod_a.xml", comp_a),
                ("assets/mod_b.xml", comp_b),
                ("assets/mod_a_data/part_main-lod2.xmf", &mod_a_lod2),
                ("assets/mod_b_data/part_main-lod2.xmf", &mod_b_lod2),
            ],
        );

        let mut loader = ModelLoader::new(game, None, None);
        let placements = vec![
            StationModulePlacement {
                macro_name: "mod_a_macro".to_string(),
                position: Vec3::new(0.0, 0.0, 0.0),
                rotation: Quat::IDENTITY,
            },
            StationModulePlacement {
                macro_name: "mod_a_macro".to_string(),
                position: Vec3::new(100.0, 0.0, 0.0),
                rotation: Quat::IDENTITY,
            },
            StationModulePlacement {
                macro_name: "mod_b_macro".to_string(),
                position: Vec3::new(-50.0, 0.0, 0.0),
                rotation: Quat::from_euler(EulerRot::YXZ, 90.0f32.to_radians(), 0.0, 0.0),
            },
        ];

        let mesh = loader.load_station_assembly(&placements, &[]).unwrap();
        // 3 placed modules × 3 vertices each = 9 vertices.
        assert_eq!(mesh.vertices.len(), 9);
        assert_eq!(mesh.indices.len(), 9);
        // Second mod_a at x=100 reaches x=110; mod_b at x=-50 rotated +90 deg yaw maps +Z(20) to +X(20) -> -30.
        assert!((mesh.bounds_min[0] - (-50.0)).abs() < 1e-3);
        assert!((mesh.bounds_max[0] - 110.0).abs() < 1e-3);
        // Only 2 unique module macros cached.
        assert_eq!(loader.module_cache.len(), 2);
    }

    #[test]
    fn weld_exact_vertices_and_simplify_module_mesh_reduce_duplicate_and_dense_geometry() {
        // Duplicate vertices with identical (pos, normal) collapse cleanly.
        let dup_mesh = ModelMesh {
            vertices: vec![
                ModelVertex {
                    pos: [0.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                },
                ModelVertex {
                    pos: [10.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                },
                ModelVertex {
                    pos: [0.0, 0.0, 10.0],
                    normal: [0.0, 1.0, 0.0],
                },
                // Exact duplicate of vertex 0 & 1 (e.g. UV seam split)
                ModelVertex {
                    pos: [0.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                },
                ModelVertex {
                    pos: [10.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                },
                ModelVertex {
                    pos: [10.0, 0.0, 10.0],
                    normal: [0.0, 1.0, 0.0],
                },
            ],
            indices: vec![0, 1, 2, 3, 4, 5],
            bounds_min: [0.0, 0.0, 0.0],
            bounds_max: [10.0, 0.0, 10.0],
        };
        let welded = weld_exact_vertices(dup_mesh);
        assert_eq!(welded.vertices.len(), 4);
        assert_eq!(welded.indices.len(), 6);

        // Dense grid (> 120 verts, > 360 indices) simplifies cleanly while preserving bounds.
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        let n = 15usize;
        for z in 0..n {
            for x in 0..n {
                vertices.push(ModelVertex {
                    pos: [x as f32 * 2.0, 0.0, z as f32 * 2.0],
                    normal: [0.0, 1.0, 0.0],
                });
            }
        }
        for z in 0..(n - 1) {
            for x in 0..(n - 1) {
                let i0 = (z * n + x) as u32;
                let i1 = i0 + 1;
                let i2 = i0 + n as u32;
                let i3 = i2 + 1;
                indices.extend_from_slice(&[i0, i1, i2, i1, i3, i2]);
            }
        }
        let (bounds_min, bounds_max) = compute_bounds(&vertices);
        let dense = ModelMesh {
            vertices,
            indices,
            bounds_min,
            bounds_max,
        };
        let simplified = simplify_module_mesh(&dense, 0.12);
        assert!(simplified.vertices.len() < dense.vertices.len());
        assert!(!simplified.indices.is_empty());
        assert!(simplified.bounds_max[0] > 20.0);
        assert!(simplified.bounds_max[2] > 20.0);
    }

    #[test]
    fn cockpit_glass_parts_are_retained_without_overlays_or_inside_duplicates() {
        let outside_mat = vec!["p2generic.gen_p2_cockpitglassoutside_01".to_string()];
        let inside_mat = vec!["p2generic.gen_p2_cockpitglassinside_01".to_string()];
        let mixed_mat = vec![
            "p2generic.gen_p2_cockpitglassinside_01".to_string(),
            "p2generic.gen_p2_cockpitglassoutside_01".to_string(),
        ];
        let trim_mat = vec!["p2fx.fx_p2_windowtrim_01".to_string()];
        let mode_mat = vec!["p2fx.fx_p2_modetrim_01".to_string()];

        // Exterior glass (even when named `fx_glass*` or `fx_cockpitglass`) is kept.
        assert!(is_cockpit_glass_part("fx_glass", &outside_mat));
        assert!(is_exterior_cockpit_glass_part("fx_glass", &outside_mat));
        assert!(is_cockpit_glass_part("fx_glass_outside", &outside_mat));
        assert!(is_exterior_cockpit_glass_part(
            "fx_glass_outside",
            &outside_mat
        ));
        assert!(is_cockpit_glass_part("fx_cockpitglass", &mixed_mat));
        assert!(is_exterior_cockpit_glass_part(
            "fx_cockpitglass",
            &mixed_mat
        ));
        assert!(is_exterior_cockpit_glass_part(
            "detail_xl_glass_inside_2",
            &mixed_mat
        ));

        // Inside-only glass is classified as cockpit glass (so it renders when no
        // exterior glass exists) AND as interior-only (so it is skipped when an
        // exterior shell is already present to avoid Z-fighting).
        assert!(is_cockpit_glass_part("detail_s_glass_inside", &inside_mat));
        assert!(is_interior_only_cockpit_glass_part(
            "detail_s_glass_inside",
            &inside_mat
        ));

        // Dirt/mode/trim overlays are never treated as solid canopy glass.
        assert!(!is_cockpit_glass_part("fx_glass_dirt", &trim_mat));
        assert!(!is_cockpit_glass_part("fx_glass_mode", &mode_mat));
        assert!(!is_cockpit_glass_part("glass_trim_01", &trim_mat));
        assert!(!is_cockpit_glass_part("fx_glass_frame", &trim_mat));
    }

    #[test]
    fn load_ship_assembly_attaches_equipment_with_socket_alignment_and_retains_fx_glass() {
        let ship_macro = br#"<macros>
            <macro name="ship_test_fighter_macro" class="ship_s">
                <component ref="ship_test_fighter" />
            </macro>
        </macros>"#;
        let ship_comp = br#"<components>
            <component name="ship_test_fighter">
                <source geometry="assets/ship_test_data" />
                <connections>
                    <connection name="ConnectionHull" tags="part">
                        <parts>
                            <part name="part_main">
                                <lods><lod index="0"><materials><material id="1" ref="p2generic.gen_p2_hulltexture_01"/></materials></lod></lods>
                            </part>
                        </parts>
                    </connection>
                    <connection name="ConnectionGlass" tags="fx part">
                        <parts>
                            <part name="fx_glass">
                                <lods><lod index="0"><materials><material id="1" ref="p2generic.gen_p2_cockpitglassoutside_01"/></materials></lod></lods>
                            </part>
                        </parts>
                    </connection>
                    <connection name="ConnectionGlassIn" tags="part">
                        <parts>
                            <part name="detail_s_glass_inside">
                                <lods><lod index="0"><materials><material id="1" ref="p2generic.gen_p2_cockpitglassinside_01"/></materials></lod></lods>
                            </part>
                        </parts>
                    </connection>
                    <connection name="ConnectionRotator" tags="part">
                        <offset><position x="10.0" y="0.0" z="0.0"/></offset>
                        <parts><part name="detail_xl_rotator_r"/></parts>
                    </connection>
                    <connection name="con_engine_01" parent="detail_xl_rotator_r" tags="engine">
                        <offset><position x="5.0" y="0.0" z="-2.0"/></offset>
                    </connection>
                    <connection name="con_cockpit" tags="cockpit">
                        <offset><position x="0.0" y="10.0" z="0.0"/></offset>
                    </connection>
                </connections>
            </component>
        </components>"#;
        let engine_macro = br#"<macros>
            <macro name="engine_test_macro" class="engine">
                <component ref="engine_test" />
            </macro>
        </macros>"#;
        let engine_comp = br#"<components>
            <component name="engine_test">
                <source geometry="assets/engine_test_data" />
                <connections>
                    <connection name="conn_engine01" tags="engine component"/>
                    <connection name="Connection01" tags="part">
                        <parts>
                            <part name="part_main"><lods><lod index="0"/></lods></part>
                        </parts>
                    </connection>
                </connections>
            </component>
        </components>"#;
        let bridge_macro = br#"<macros>
            <macro name="bridge_test_macro" class="cockpit">
                <component ref="bridge_test" />
            </macro>
        </macros>"#;
        let bridge_comp = br#"<components>
            <component name="bridge_test">
                <source geometry="assets/bridge_test_data" />
                <connections>
                    <connection name="con_cockpit" tags="cockpit component">
                        <offset><position x="0.0" y="2.0" z="0.0"/></offset>
                    </connection>
                    <connection name="Connection01" tags="part">
                        <parts>
                            <part name="part_window"><lods><lod index="0"/></lods></part>
                        </parts>
                    </connection>
                </connections>
            </component>
        </components>"#;

        let hull_xmf =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]], false);
        let glass_xmf =
            build_simple_triangle_xmf([[0.0, 3.0, 0.0], [1.0, 3.0, 0.0], [0.0, 4.0, 0.0]], false);
        let inside_xmf = build_simple_triangle_xmf(
            [[0.0, 99.0, 0.0], [1.0, 99.0, 0.0], [0.0, 98.0, 0.0]],
            false,
        );
        let engine_xmf =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -3.0]], false);
        let bridge_xmf =
            build_simple_triangle_xmf([[0.0, 2.0, 0.0], [1.0, 2.0, 0.0], [0.0, 3.0, 0.0]], false);

        let macros_xml = br#"<index>
            <entry name="ship_test_fighter_macro" value="assets/ship_test_fighter_macro"/>
            <entry name="engine_test_macro" value="assets/engine_test_macro"/>
            <entry name="bridge_test_macro" value="assets/bridge_test_macro"/>
        </index>"#;
        let comps_xml = br#"<index>
            <entry name="ship_test_fighter" value="assets/ship_test_fighter"/>
            <entry name="engine_test" value="assets/engine_test"/>
            <entry name="bridge_test" value="assets/bridge_test"/>
        </index>"#;

        let dir = tempfile::tempdir().unwrap();
        write_cat_dat(
            dir.path(),
            "01.cat",
            "01.dat",
            &[
                ("index/macros.xml", macros_xml.as_slice()),
                ("index/components.xml", comps_xml.as_slice()),
                ("assets/ship_test_fighter_macro.xml", ship_macro.as_slice()),
                ("assets/ship_test_fighter.xml", ship_comp.as_slice()),
                ("assets/engine_test_macro.xml", engine_macro.as_slice()),
                ("assets/engine_test.xml", engine_comp.as_slice()),
                ("assets/bridge_test_macro.xml", bridge_macro.as_slice()),
                ("assets/bridge_test.xml", bridge_comp.as_slice()),
                ("assets/ship_test_data/part_main-lod0.xmf", &hull_xmf),
                ("assets/ship_test_data/fx_glass-lod0.xmf", &glass_xmf),
                (
                    "assets/ship_test_data/detail_s_glass_inside-lod0.xmf",
                    &inside_xmf,
                ),
                ("assets/engine_test_data/part_main-lod0.xmf", &engine_xmf),
                ("assets/bridge_test_data/part_window-lod0.xmf", &bridge_xmf),
            ],
        );

        let mut loader = ModelLoader::new(dir.path(), None, None);
        let attachments = vec![
            ShipModuleAttachment {
                parent_connection: "con_engine_01".into(),
                macro_name: "engine_test_macro".into(),
                child_connection: "conn_engine01".into(),
            },
            ShipModuleAttachment {
                parent_connection: "con_cockpit".into(),
                macro_name: "bridge_test_macro".into(),
                child_connection: "con_cockpit".into(),
            },
        ];
        let mesh = loader
            .load_ship_assembly(&["ship_test_fighter_macro".into()], &attachments)
            .unwrap();

        // 4 triangles total: hull + fx_glass + engine + bridge (inside_xmf skipped due to exterior fx_glass).
        assert_eq!(mesh.vertices.len(), 12);
        // Engine attaches at rotator(10,0,0) + con_engine_01(5,0,-2) = (15,0,-2), extending to x=16, z=-5.
        assert!((mesh.bounds_max[0] - 16.0).abs() < 1e-3);
        assert!((mesh.bounds_min[2] - (-5.0)).abs() < 1e-3);
        // Bridge socket con_cockpit at child y=2 aligns to parent y=10 => bridge y=[2..3] lands at y=[10..11] (NOT y=12..13, and inside_xmf y=99 was skipped).
        assert!((mesh.bounds_max[1] - 11.0).abs() < 1e-3);
    }

    #[test]
    fn ship_dockarea_with_collisiononly_root_attaches_closed_dockingbay_floor_and_skips_stowed_doors()
     {
        let ship_macro = br#"<macros>
            <macro name="ship_test_carrier_macro" class="ship_xl">
                <component ref="ship_test_carrier" />
                <connections>
                    <connection ref="con_dockarea_01">
                        <macro ref="dockarea_test_carrier_macro" connection="space" />
                    </connection>
                </connections>
            </macro>
        </macros>"#;
        let ship_comp = br#"<components>
            <component name="ship_test_carrier">
                <source geometry="assets/ship_carrier_data" />
                <connections>
                    <connection name="ConnectionHull" tags="part">
                        <parts><part name="part_main"><lods><lod index="0"/></lods></part></parts>
                    </connection>
                    <connection name="con_dockarea_01" tags="dockarea">
                        <offset><position x="0.0" y="20.0" z="0.0"/></offset>
                    </connection>
                </connections>
            </component>
        </components>"#;
        // Carrier dockarea whose own `part_main` is `collisiononly` (just like Raptor/Tokyo/Zeus).
        let dockarea_macro = br#"<macros>
            <macro name="dockarea_test_carrier_macro" class="dockarea">
                <component ref="dockarea_test_carrier" />
                <connections>
                    <connection ref="ConnectionFor_bay_01">
                        <macro ref="dockingbay_test_s_macro" connection="position" />
                    </connection>
                    <connection ref="ConnectionFor_bay_02">
                        <macro ref="dockingbay_test_s_macro" connection="position" />
                    </connection>
                </connections>
            </macro>
        </macros>"#;
        let dockarea_comp = br#"<components>
            <component name="dockarea_test_carrier">
                <source geometry="assets/dockarea_data" />
                <connections>
                    <connection name="Connection01" tags="part dockarea component collisiononly platformcollision">
                        <parts><part name="part_main"><lods><lod index="0"/></lods></part></parts>
                    </connection>
                    <connection name="ConnectionFor_bay_01" tags="dockingbay">
                        <offset><position x="0.0" y="0.0" z="10.0"/></offset>
                    </connection>
                    <connection name="ConnectionFor_bay_02" tags="dockingbay">
                        <offset><position x="0.0" y="0.0" z="-10.0"/></offset>
                    </connection>
                </connections>
            </component>
        </components>"#;
        let bay_macro = br#"<macros>
            <macro name="dockingbay_test_s_macro" class="dockingbay">
                <component ref="dockingbay_test_s" />
            </macro>
        </macros>"#;
        // Docking bay with `anim_floor` tagged `collision` (closed pad surface) and stowed pit doors below.
        let bay_comp = br#"<components>
            <component name="dockingbay_test_s">
                <source geometry="assets/bay_data" />
                <connections>
                    <connection name="ConnectionFloor" tags="part animation walk_dockingbay anim_floor collision">
                        <parts><part name="anim_floor"><lods><lod index="0"/></lods></part></parts>
                    </connection>
                    <connection name="ConnectionDoor1" tags="part animation nocollision">
                        <offset><position x="19.0" y="-19.0" z="0.0"/></offset>
                        <parts><part name="anim_door_01"><lods><lod index="0"/></lods></part></parts>
                    </connection>
                    <connection name="ConnectionDoor2" tags="part animation nocollision">
                        <offset><position x="-19.0" y="-19.0" z="0.0"/></offset>
                        <parts><part name="anim_door_02"><lods><lod index="0"/></lods></part></parts>
                    </connection>
                </connections>
            </component>
        </components>"#;

        let hull_xmf =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]], false);
        let floor_xmf = build_simple_triangle_xmf(
            [[-5.0, 0.0, -5.0], [5.0, 0.0, -5.0], [0.0, 0.0, 5.0]],
            false,
        );
        let door_xmf = build_simple_triangle_xmf(
            [[0.0, -50.0, 0.0], [1.0, -50.0, 0.0], [0.0, -49.0, 0.0]],
            false,
        );

        let macros_xml = br#"<index>
            <entry name="ship_test_carrier_macro" value="assets/ship_test_carrier_macro"/>
            <entry name="dockarea_test_carrier_macro" value="assets/dockarea_test_carrier_macro"/>
            <entry name="dockingbay_test_s_macro" value="assets/dockingbay_test_s_macro"/>
        </index>"#;
        let comps_xml = br#"<index>
            <entry name="ship_test_carrier" value="assets/ship_test_carrier"/>
            <entry name="dockarea_test_carrier" value="assets/dockarea_test_carrier"/>
            <entry name="dockingbay_test_s" value="assets/dockingbay_test_s"/>
        </index>"#;

        let dir = tempfile::tempdir().unwrap();
        write_cat_dat(
            dir.path(),
            "01.cat",
            "01.dat",
            &[
                ("index/macros.xml", macros_xml.as_slice()),
                ("index/components.xml", comps_xml.as_slice()),
                ("assets/ship_test_carrier_macro.xml", ship_macro.as_slice()),
                ("assets/ship_test_carrier.xml", ship_comp.as_slice()),
                (
                    "assets/dockarea_test_carrier_macro.xml",
                    dockarea_macro.as_slice(),
                ),
                ("assets/dockarea_test_carrier.xml", dockarea_comp.as_slice()),
                ("assets/dockingbay_test_s_macro.xml", bay_macro.as_slice()),
                ("assets/dockingbay_test_s.xml", bay_comp.as_slice()),
                ("assets/ship_carrier_data/part_main-lod0.xmf", &hull_xmf),
                ("assets/bay_data/anim_floor-lod0.xmf", &floor_xmf),
                ("assets/bay_data/anim_door_01-lod0.xmf", &door_xmf),
                ("assets/bay_data/anim_door_02-lod0.xmf", &door_xmf),
            ],
        );

        let mut loader = ModelLoader::new(dir.path(), None, None);
        let mesh = loader
            .load_ship_assembly(&["ship_test_carrier_macro".into()], &[])
            .unwrap();

        // 3 triangles total: hull + 2 closed anim_floor pads (collisiononly dockarea root and stowed anim_door_01/02 skipped).
        assert_eq!(mesh.vertices.len(), 9);
        // Pads sit at y=20, z in [-15..+15]; stowed doors at y=-69 must NOT appear.
        assert!((mesh.bounds_max[1] - 20.0).abs() < 1e-3);
        assert!(mesh.bounds_min[1] >= -1e-3);
        assert!((mesh.bounds_max[2] - 15.0).abs() < 1e-3);
        assert!((mesh.bounds_min[2] - (-15.0)).abs() < 1e-3);
    }
}

//! Asynchronous 3D model preview manager (`ModelPreviewManager`).
//!
//! Bridges UI selection state (`ObjectId` / `EntityId`) to `map_io::model_loader::ModelLoader`
//! without ever blocking the main UI or 3D holotable thread:
//! - Lazy background `"model-preview-loader"` thread spawned on the first preview request.
//! - Latest-wins `Mutex + Condvar` coalescing slot so rapid clicking skips stale loads.
//! - Bounded mesh LRU cache (32 entries / 48 MiB) + separate negative LRU cache (256 keys).
//! - Generation-tagged responses (`config_generation`) so game/save/mod switches cleanly
//!   invalidate caches and discard stale in-flight worker replies.
//! - Immediate `egui::Context::request_repaint()` wakeup from the worker on completion.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Instant;

use egui::Color32;
use glam::Vec3;
use map_domain::ids::{ObjectId, SectorId};
use map_domain::objects::{StaticObject, StaticObjectKind};
use map_domain::universe::{Sector, Universe};
use map_domain::world::{
    EntityId, LiveObjectKind, ShipModuleAttachment, StationModulePlacement, World,
};
use map_io::model_loader::{ModelLoader, ModelMesh};

use crate::i18n::{Tr, UiLang};
use crate::renderer::preview_gpu::{PreviewCamera, PreviewMeshData, PreviewVertex};
use crate::theme;

/// Maximum number of decoded preview meshes retained in CPU RAM.
pub const MAX_MESH_CACHE_ENTRIES: usize = 32;
/// Soft byte budget (vertex + index buffers) for the decoded preview mesh LRU.
pub const MAX_MESH_CACHE_BYTES: usize = 96 * 1024 * 1024;
/// Maximum number of unavailable macro keys retained in the negative LRU.
pub const MAX_NEGATIVE_CACHE_ENTRIES: usize = 256;
/// Upper bound on a single turntable spin step (seconds) so focus resumes or
/// frame stalls never cause an abrupt rotational jump.
const MAX_SPIN_DT_SECS: f32 = 0.1;

/// Fallback macro candidates for static jumpgates when `"Macro"` detail is absent.
const FALLBACK_GATE_MACROS: &[&str] = &["props_gates_anc_gate_macro"];
/// Fallback macro candidates for static superhighways / accelerators when `"Macro"` detail is absent.
const FALLBACK_HIGHWAY_MACROS: &[&str] = &[
    "props_gates_orb_accelerator_01_macro",
    "props_gates_orb_accelerator_02_macro",
];

/// VFS / extension configuration used by the background `ModelLoader`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewConfig {
    pub game_dir: PathBuf,
    pub profile_dir: Option<PathBuf>,
    pub active_extensions: Option<Vec<String>>,
}

/// Identifies the currently selected object in the 3D sector view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PreviewSelection {
    Static(ObjectId),
    Entity(EntityId),
}

/// Resolved UI display metadata and model macro lookup candidates for a selection.
#[derive(Clone, Debug)]
pub struct SelectedObjectInfo {
    pub selection: PreviewSelection,
    pub display_name: String,
    pub accent_color: Color32,
    pub faction_tint: [f32; 3],
    pub is_wreck: bool,
    pub macro_candidates: Vec<String>,
    pub station_modules: Vec<StationModulePlacement>,
    pub ship_modules: Vec<ShipModuleAttachment>,
    pub macro_key: String,
}

/// Deterministic cache key for a ship hull + installed equipment loadout so two
/// ships with identical hull and modules share one cached mesh while ships with
/// different weapons/engines/turrets/shields get distinct previews.
pub fn ship_assembly_cache_key(candidates: &[String], modules: &[ShipModuleAttachment]) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    };
    let base_key = canonical_macro_key(candidates);
    mix(base_key.as_bytes());
    mix(&[0xFE]);
    mix(&(modules.len() as u64).to_le_bytes());
    let mut sorted: Vec<(&str, &str, &str)> = modules
        .iter()
        .map(|m| {
            (
                m.parent_connection.as_str(),
                m.macro_name.as_str(),
                m.child_connection.as_str(),
            )
        })
        .collect();
    sorted.sort_unstable();
    for (pconn, mac, cconn) in sorted {
        mix(pconn.as_bytes());
        mix(&[0xFD]);
        mix(mac.as_bytes());
        mix(&[0xFC]);
        mix(cconn.as_bytes());
        mix(&[0xFF]);
    }
    format!("ship:{base_key}:{hash:016x}:{}", modules.len())
}

/// Deterministic cache key for a multi-module station assembly layout so two
/// stations with identical module plans share a cached mesh while distinct
/// station layouts never collide.
pub fn station_assembly_cache_key(modules: &[StationModulePlacement]) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    };
    mix(&(modules.len() as u64).to_le_bytes());
    for m in modules {
        mix(m.macro_name.trim().to_ascii_lowercase().as_bytes());
        mix(&[0xFF]);
        let px = (m.position.x * 100.0).round() as i64;
        let py = (m.position.y * 100.0).round() as i64;
        let pz = (m.position.z * 100.0).round() as i64;
        mix(&px.to_le_bytes());
        mix(&py.to_le_bytes());
        mix(&pz.to_le_bytes());
        // Canonicalize quaternion hemisphere (q and -q represent the same rotation).
        let q = if m.rotation.w < 0.0 {
            -m.rotation
        } else {
            m.rotation
        };
        let qx = (q.x * 1000.0).round() as i32;
        let qy = (q.y * 1000.0).round() as i32;
        let qz = (q.z * 1000.0).round() as i32;
        let qw = (q.w * 1000.0).round() as i32;
        mix(&qx.to_le_bytes());
        mix(&qy.to_le_bytes());
        mix(&qz.to_le_bytes());
        mix(&qw.to_le_bytes());
    }
    format!("station:{hash:016x}:{}", modules.len())
}

/// Current preview readiness for the active selection.
#[derive(Clone, Debug)]
pub enum PreviewState {
    Loading,
    Ready {
        mesh_id: u64,
        mesh: Arc<PreviewMeshData>,
    },
    Unavailable,
}

/// Canonical cache key from ordered macro candidates (lowercased, trimmed, `|`-joined).
pub fn canonical_macro_key(candidates: &[String]) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(candidates.len());
    for raw in candidates {
        let norm = raw.trim().to_ascii_lowercase();
        if !norm.is_empty() && !parts.contains(&norm) {
            parts.push(norm);
        }
    }
    parts.join("|")
}

/// Normalize & deduplicate candidate macro names while preserving priority order.
fn normalize_candidates(raw: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(raw.len());
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Resolve ordered candidate macro names for a static sector object.
pub fn macro_candidates_for_static(obj: &StaticObject) -> Vec<String> {
    if let Some((_, val)) = obj
        .details
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("Macro"))
    {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return vec![trimmed.to_string()];
        }
    }

    match obj.kind {
        StaticObjectKind::Gate => FALLBACK_GATE_MACROS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        StaticObjectKind::Highway => FALLBACK_HIGHWAY_MACROS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        StaticObjectKind::ResourceZone | StaticObjectKind::Anomaly | StaticObjectKind::Station => {
            Vec::new()
        }
    }
}

/// Resolve ordered candidate macro names for a live savegame entity.
///
/// - Ships: `[macro_name]`.
/// - Stations: `[macro_name]` plus the first entry of `world.production_modules`
///   (when present) so procedural stations using a geometry-less plot macro still
///   render a representative station module.
pub fn macro_candidates_for_entity(world: &World, eid: EntityId) -> Vec<String> {
    let mut candidates = Vec::new();
    if let Some(macro_name) = world.names.get(&eid) {
        let trimmed = macro_name.trim();
        if !trimmed.is_empty() {
            candidates.push(trimmed.to_string());
        }
    }
    if matches!(world.kinds.get(&eid), Some(LiveObjectKind::Station))
        && let Some(first_mod) = world.production_modules.get(&eid).and_then(|v| v.first())
    {
        let trimmed = first_mod.trim();
        if !trimmed.is_empty() {
            candidates.push(trimmed.to_string());
        }
    }
    normalize_candidates(candidates)
}

#[inline]
fn color32_to_rgb_f32(c: Color32) -> [f32; 3] {
    [
        c.r() as f32 / 255.0,
        c.g() as f32 / 255.0,
        c.b() as f32 / 255.0,
    ]
}

/// Resolve display metadata, tint, and macro lookup candidates for the active selection.
pub fn resolve_selected_object(
    sector: Option<&Sector>,
    world: Option<&World>,
    universe: &Universe,
    selected_obj: Option<ObjectId>,
    selected_entity: Option<EntityId>,
    tr: Tr,
) -> Option<SelectedObjectInfo> {
    if let Some(eid) = selected_entity {
        let world = world?;
        if !world.names.contains_key(&eid) {
            return None;
        }
        let mut display_name =
            crate::colors::resolve_entity_label_without_code_tr(world, universe, eid, tr);
        if display_name.trim().is_empty() {
            display_name = tr.fallback_selected_object.to_string();
        }
        let is_wreck = world.wreck_entities.contains(&eid);
        let vault_state = world.vault_state_of(eid);
        let is_vault =
            matches!(world.kinds.get(&eid), Some(LiveObjectKind::Vault)) || vault_state.is_some();
        let faction_color = if is_vault {
            if vault_state.is_some_and(|v| v.is_opened) {
                theme::VAULT_OPENED
            } else {
                theme::VAULT_CLOSED
            }
        } else {
            world
                .factions
                .get(&eid)
                .copied()
                .map(|fid| crate::colors::faction_color(universe, fid))
                .unwrap_or(theme::ACCENT)
        };
        let accent_color = if is_wreck {
            theme::WRECK_SLATE
        } else {
            faction_color
        };
        let macro_candidates = macro_candidates_for_entity(world, eid);
        let is_station = matches!(world.kinds.get(&eid), Some(LiveObjectKind::Station));
        let is_ship = world.kinds.get(&eid).is_some_and(LiveObjectKind::is_ship);
        let station_modules = if is_station {
            world.station_modules_of(eid).to_vec()
        } else {
            Vec::new()
        };
        let ship_modules = if is_ship {
            world.ship_modules_of(eid).to_vec()
        } else {
            Vec::new()
        };
        let macro_key = if !station_modules.is_empty() {
            station_assembly_cache_key(&station_modules)
        } else if !ship_modules.is_empty() {
            ship_assembly_cache_key(&macro_candidates, &ship_modules)
        } else {
            canonical_macro_key(&macro_candidates)
        };

        return Some(SelectedObjectInfo {
            selection: PreviewSelection::Entity(eid),
            display_name,
            accent_color,
            faction_tint: color32_to_rgb_f32(faction_color),
            is_wreck,
            macro_candidates,
            station_modules,
            ship_modules,
            macro_key,
        });
    }

    if let Some(oid) = selected_obj {
        let sector = sector?;
        let obj = sector.static_objects.iter().find(|o| o.id == oid)?;
        let display_name = if !obj.name.trim().is_empty() {
            tr.format_static_object_name(&obj.name)
        } else {
            tr.static_kind(&obj.kind).to_string()
        };
        let accent_color = match obj.kind {
            StaticObjectKind::Gate => {
                if obj.is_inactive() {
                    theme::WRECK_SLATE
                } else {
                    theme::GATE_BLUE
                }
            }
            StaticObjectKind::Highway => {
                if obj.is_inactive() {
                    theme::WRECK_SLATE
                } else {
                    theme::GATE_GREEN
                }
            }
            StaticObjectKind::Anomaly => Color32::from_rgb(168, 132, 248),
            StaticObjectKind::Station | StaticObjectKind::ResourceZone => obj
                .faction
                .map(|fid| crate::colors::faction_color(universe, fid))
                .unwrap_or(theme::ACCENT),
        };
        let macro_candidates = macro_candidates_for_static(obj);
        let macro_key = canonical_macro_key(&macro_candidates);

        return Some(SelectedObjectInfo {
            selection: PreviewSelection::Static(oid),
            display_name,
            accent_color,
            faction_tint: color32_to_rgb_f32(accent_color),
            is_wreck: false,
            macro_candidates,
            station_modules: Vec::new(),
            ship_modules: Vec::new(),
            macro_key,
        });
    }

    None
}

/// Convert a `map_io` [`ModelMesh`] into GPU-ready [`PreviewMeshData`].
pub fn model_mesh_to_preview(mesh: ModelMesh) -> PreviewMeshData {
    let vertices = mesh
        .vertices
        .into_iter()
        .map(|v| PreviewVertex {
            pos: v.pos,
            normal: v.normal,
        })
        .collect();
    PreviewMeshData {
        vertices,
        indices: mesh.indices,
        bounds_min: Vec3::from_array(mesh.bounds_min),
        bounds_max: Vec3::from_array(mesh.bounds_max),
    }
}

/// Compute the approximate CPU buffer size in bytes for a [`PreviewMeshData`].
pub fn preview_mesh_bytes(mesh: &PreviewMeshData) -> usize {
    mesh.vertices
        .len()
        .saturating_mul(std::mem::size_of::<PreviewVertex>())
        .saturating_add(
            mesh.indices
                .len()
                .saturating_mul(std::mem::size_of::<u32>()),
        )
}

// ── Bounded LRU Caches ──────────────────────────────────────────────────────

#[derive(Clone, Debug)]
struct CachedMeshEntry {
    mesh_id: u64,
    mesh: Arc<PreviewMeshData>,
    bytes: usize,
    last_used: u64,
}

struct MeshLruCache {
    max_entries: usize,
    max_bytes: usize,
    total_bytes: usize,
    clock: u64,
    entries: HashMap<String, CachedMeshEntry>,
}

impl MeshLruCache {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
            total_bytes: 0,
            clock: 0,
            entries: HashMap::new(),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1).max(1);
        self.clock
    }

    fn get(&mut self, key: &str) -> Option<(u64, Arc<PreviewMeshData>)> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(key)?;
        entry.last_used = tick;
        Some((entry.mesh_id, Arc::clone(&entry.mesh)))
    }

    fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    fn insert(&mut self, key: String, mesh_id: u64, mesh: Arc<PreviewMeshData>) {
        let bytes = preview_mesh_bytes(&mesh);
        if let Some(old) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }

        while !self.entries.is_empty()
            && (self.entries.len() >= self.max_entries
                || self.total_bytes.saturating_add(bytes) > self.max_bytes)
        {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes);
            }
        }

        let tick = self.next_tick();
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.entries.insert(
            key,
            CachedMeshEntry {
                mesh_id,
                mesh,
                bytes,
                last_used: tick,
            },
        );
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

struct NegativeLruCache {
    max_entries: usize,
    clock: u64,
    entries: HashMap<String, u64>,
}

impl NegativeLruCache {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            clock: 0,
            entries: HashMap::new(),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1).max(1);
        self.clock
    }

    fn contains_and_touch(&mut self, key: &str) -> bool {
        let tick = self.next_tick();
        if let Some(last_used) = self.entries.get_mut(key) {
            *last_used = tick;
            true
        } else {
            false
        }
    }

    fn insert(&mut self, key: String) {
        let tick = self.next_tick();
        if let Some(existing) = self.entries.get_mut(&key) {
            *existing = tick;
            return;
        }
        while self.entries.len() >= self.max_entries {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, used)| **used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.entries.remove(&oldest_key);
        }
        self.entries.insert(key, tick);
    }

    fn clear(&mut self) {
        self.entries.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

// ── Async Worker Protocol ───────────────────────────────────────────────────

struct LoadRequest {
    config_generation: u64,
    config: PreviewConfig,
    macro_key: String,
    candidates: Vec<String>,
    station_modules: Vec<StationModulePlacement>,
    ship_modules: Vec<ShipModuleAttachment>,
}

struct PendingSlot {
    pending: Option<LoadRequest>,
    shutdown: bool,
}

enum ModelLoadOutcome {
    Loaded(Arc<PreviewMeshData>),
    Unavailable,
}

struct ModelLoadResponse {
    config_generation: u64,
    macro_key: String,
    outcome: ModelLoadOutcome,
}

type FullLoaderCallback = Box<
    dyn FnMut(
            u64,
            &PreviewConfig,
            &[String],
            &[StationModulePlacement],
            &[ShipModuleAttachment],
        ) -> Result<PreviewMeshData, String>
        + Send
        + 'static,
>;

#[cfg(test)]
type LoaderCallback = Box<
    dyn FnMut(u64, &PreviewConfig, &[String]) -> Result<PreviewMeshData, String> + Send + 'static,
>;

fn make_default_loader() -> FullLoaderCallback {
    let mut loader_slot: Option<(u64, ModelLoader)> = None;
    Box::new(
        move |config_gen, config, candidates, station_modules, ship_modules| {
            let needs_rebuild = loader_slot.as_ref().is_none_or(|(g, _)| *g != config_gen);
            if needs_rebuild {
                let loader = ModelLoader::new(
                    &config.game_dir,
                    config.profile_dir.as_deref(),
                    config.active_extensions.as_deref(),
                );
                loader_slot = Some((config_gen, loader));
            }
            let (_, loader) = loader_slot
                .as_mut()
                .expect("model loader initialized for current config generation");
            let is_ship_macro = candidates
                .iter()
                .any(|c| c.trim().to_ascii_lowercase().starts_with("ship_"));
            let res = if !station_modules.is_empty() {
                loader.load_station_assembly(station_modules, candidates)
            } else if !ship_modules.is_empty() || is_ship_macro {
                loader.load_ship_assembly(candidates, ship_modules)
            } else {
                loader.load_model_for_macros(candidates)
            };
            res.map(model_mesh_to_preview)
        },
    )
}

// ── ModelPreviewManager ─────────────────────────────────────────────────────

/// Cache key governing reuse of [`SelectedObjectInfo`] across frames.
/// Invalidates immediately whenever selection, active sector, snapshot revision,
/// or world presence/entity count changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SelectionCacheKey {
    selected_obj: Option<ObjectId>,
    selected_entity: Option<EntityId>,
    sector_id: Option<SectorId>,
    snapshot_revision: u64,
    world_entity_count: Option<usize>,
    ui_lang: UiLang,
}

/// Non-blocking manager owning the lazy model loader worker, bounded LRU caches,
/// and per-selection preview card camera/collapse state.
pub struct ModelPreviewManager {
    egui_ctx: Option<egui::Context>,
    config: Option<PreviewConfig>,
    config_generation: u64,
    snapshot_revision: u64,
    next_mesh_id: u64,
    mesh_cache: MeshLruCache,
    negative_cache: NegativeLruCache,
    /// Tracks the currently requested `(config_generation, macro_key)` to avoid
    /// enqueueing duplicate loads while the worker is busy on the same object.
    in_flight: Option<(u64, String)>,
    /// Shared latest-wins request slot + condvar for the background worker.
    pending_slot: Arc<(Mutex<PendingSlot>, Condvar)>,
    resp_tx: mpsc::Sender<ModelLoadResponse>,
    resp_rx: mpsc::Receiver<ModelLoadResponse>,
    /// Lazily moved into the `"model-preview-loader"` thread on the first load request.
    loader_fn: Option<FullLoaderCallback>,
    worker_handle: Option<JoinHandle<()>>,
    /// Per-card preview orbit camera (reset to hero 3/4 view whenever selection changes).
    pub camera: PreviewCamera,
    /// Sticky collapsed/expanded state preserved across selections.
    pub collapsed: bool,
    /// Sticky user pause toggle for automatic turntable rotation (default `false`).
    /// Manual drag-orbiting and scroll-zoom remain active while paused.
    pub spin_paused: bool,
    /// Optional user-enlarged `(card_width, viewport_height)` preserved across selections.
    /// `None` uses the default (and minimum) compact preview size.
    pub custom_size: Option<egui::Vec2>,
    /// Last active selection seen by the preview card, used to detect selection changes.
    last_selection: Option<PreviewSelection>,
    /// Cached resolved object metadata (including precomputed `macro_key` and
    /// station module list) for the active `(selection, sector, snapshot_revision)`.
    selection_cache: Option<(SelectionCacheKey, Option<Arc<SelectedObjectInfo>>)>,
    /// Wall-clock instant of the previous active turntable tick; reset on focus
    /// loss, pause, drag, collapse, or selection change so resuming never jumps.
    last_spin_instant: Option<Instant>,
    /// Whether the expanded 3D preview card was rendered during the most recent frame.
    /// Allows the host app to release offscreen preview GPU targets when hidden/collapsed.
    last_frame_rendered_preview: bool,
    /// Number of times `resolve_selected_object` executed (unit-test cache telemetry).
    #[cfg(test)]
    selection_resolve_count: usize,
}

impl ModelPreviewManager {
    pub fn new(egui_ctx: Option<egui::Context>, config: Option<PreviewConfig>) -> Self {
        Self::with_full_loader(
            egui_ctx,
            config,
            make_default_loader(),
            MAX_MESH_CACHE_ENTRIES,
            MAX_MESH_CACHE_BYTES,
            MAX_NEGATIVE_CACHE_ENTRIES,
        )
    }

    #[cfg(test)]
    fn with_custom_loader(
        egui_ctx: Option<egui::Context>,
        config: Option<PreviewConfig>,
        mut loader_fn: LoaderCallback,
        max_mesh_entries: usize,
        max_mesh_bytes: usize,
        max_negative_entries: usize,
    ) -> Self {
        Self::with_full_loader(
            egui_ctx,
            config,
            Box::new(move |g, c, candidates, _station_modules, _ship_modules| {
                (loader_fn)(g, c, candidates)
            }),
            max_mesh_entries,
            max_mesh_bytes,
            max_negative_entries,
        )
    }

    fn with_full_loader(
        egui_ctx: Option<egui::Context>,
        config: Option<PreviewConfig>,
        loader_fn: FullLoaderCallback,
        max_mesh_entries: usize,
        max_mesh_bytes: usize,
        max_negative_entries: usize,
    ) -> Self {
        let (resp_tx, resp_rx) = mpsc::channel();
        Self {
            egui_ctx,
            config,
            config_generation: 1,
            snapshot_revision: 0,
            next_mesh_id: 1,
            mesh_cache: MeshLruCache::new(max_mesh_entries, max_mesh_bytes),
            negative_cache: NegativeLruCache::new(max_negative_entries),
            in_flight: None,
            pending_slot: Arc::new((
                Mutex::new(PendingSlot {
                    pending: None,
                    shutdown: false,
                }),
                Condvar::new(),
            )),
            resp_tx,
            resp_rx,
            loader_fn: Some(loader_fn),
            worker_handle: None,
            camera: PreviewCamera::default(),
            collapsed: false,
            spin_paused: false,
            custom_size: None,
            last_selection: None,
            selection_cache: None,
            last_spin_instant: None,
            last_frame_rendered_preview: false,
            #[cfg(test)]
            selection_resolve_count: 0,
        }
    }

    /// Update the active X4 game/profile/extensions configuration used for future loads.
    pub fn set_config(&mut self, config: Option<PreviewConfig>) {
        self.config = config;
    }

    /// Update the active live-world snapshot revision, invalidating the cached
    /// selection metadata whenever the revision changes.
    #[allow(dead_code)]
    pub fn set_snapshot_revision(&mut self, rev: u64) {
        if self.snapshot_revision != rev {
            self.snapshot_revision = rev;
            self.selection_cache = None;
        }
    }

    /// Current live-world snapshot revision tracked by the selection cache.
    #[allow(dead_code)]
    pub fn snapshot_revision(&self) -> u64 {
        self.snapshot_revision
    }

    /// Bump `config_generation`, clear both mesh and negative caches, and discard
    /// any pending/in-flight responses from earlier game, save, or mod configs.
    pub fn invalidate_config(&mut self) {
        self.config_generation = self.config_generation.wrapping_add(1).max(1);
        self.mesh_cache.clear();
        self.negative_cache.clear();
        self.in_flight = None;
        self.selection_cache = None;
        let mut guard = match self.pending_slot.0.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.pending = None;
    }

    /// Clear tracked selection when nothing is selected in the 3D viewport so the
    /// next selection resets the preview camera to the hero 3/4 view.
    pub fn clear_selection(&mut self) {
        self.last_selection = None;
        self.selection_cache = None;
        self.last_spin_instant = None;
        self.last_frame_rendered_preview = false;
        self.poll_responses();
    }

    /// Sync active selection; resets [`PreviewCamera`] to hero 3/4 view whenever
    /// the selected object changes (even on cache hits), while preserving `collapsed`
    /// and `spin_paused`.
    pub fn sync_selection(&mut self, selection: PreviewSelection) {
        if self.last_selection != Some(selection) {
            self.last_selection = Some(selection);
            self.camera.reset();
            self.last_spin_instant = None;
        }
    }

    /// Resolve display metadata, tint, and precomputed `macro_key` / station modules
    /// for the active selection, reusing the cached `Arc<SelectedObjectInfo>` across
    /// frames while `(selection, sector, snapshot_revision, world_entity_count)` is
    /// unchanged. Avoids per-frame station-module clones and FNV re-hashing.
    pub fn resolve_selected_object_cached(
        &mut self,
        sector: Option<&Sector>,
        world: Option<&World>,
        universe: &Universe,
        selected_obj: Option<ObjectId>,
        selected_entity: Option<EntityId>,
        tr: Tr,
    ) -> Option<Arc<SelectedObjectInfo>> {
        let key = SelectionCacheKey {
            selected_obj,
            selected_entity,
            sector_id: sector.map(|s| s.id),
            snapshot_revision: self.snapshot_revision,
            world_entity_count: world.map(|w| w.names.len()),
            ui_lang: tr.lang(),
        };

        if let Some((cached_key, cached_info)) = &self.selection_cache
            && *cached_key == key
        {
            return cached_info.as_ref().map(Arc::clone);
        }

        #[cfg(test)]
        {
            self.selection_resolve_count += 1;
        }
        let resolved =
            resolve_selected_object(sector, world, universe, selected_obj, selected_entity, tr)
                .map(Arc::new);
        self.selection_cache = Some((key, resolved.as_ref().map(Arc::clone)));
        resolved
    }

    /// Returns `true` when automatic turntable rotation is currently paused
    /// (either via the user's Play/Pause toggle or because a manual drag-orbit
    /// stopped `camera.auto_spin`).
    pub fn is_turntable_paused(&self) -> bool {
        self.spin_paused || !self.camera.auto_spin
    }

    /// Toggle automatic turntable rotation. Resuming also re-enables
    /// `camera.auto_spin` from the current orbit angle without resetting the view,
    /// and resets the spin clock so the first frame after resuming never jumps.
    pub fn toggle_spin_paused(&mut self) {
        if self.is_turntable_paused() {
            self.spin_paused = false;
            self.camera.auto_spin = true;
        } else {
            self.spin_paused = true;
        }
        self.last_spin_instant = None;
    }

    /// Reset the turntable frame timestamp so the next focused tick starts with
    /// zero delta instead of jumping across an unfocused/paused/dragged gap.
    pub fn reset_spin_clock(&mut self) {
        self.last_spin_instant = None;
    }

    /// Advance automatic turntable rotation when `focused` is true, `!self.spin_paused`,
    /// and `self.camera.auto_spin` is enabled.
    ///
    /// Returns `true` when turntable animation is active and the caller should
    /// schedule the next repaint tick (`request_repaint_after`).
    /// When unfocused or paused, resets `last_spin_instant` so returning focus
    /// never causes a rotational jump.
    pub fn tick_turntable(&mut self, focused: bool) -> bool {
        self.tick_turntable_at(Instant::now(), focused)
    }

    /// Deterministic core of [`Self::tick_turntable`] accepting an explicit `now`
    /// timestamp (enabling unit tests to verify focus-gap clamping without sleeping).
    pub fn tick_turntable_at(&mut self, now: Instant, focused: bool) -> bool {
        if !focused || self.spin_paused || !self.camera.auto_spin {
            self.last_spin_instant = None;
            return false;
        }
        let dt = match self.last_spin_instant {
            Some(prev) => now
                .saturating_duration_since(prev)
                .as_secs_f32()
                .min(MAX_SPIN_DT_SECS),
            None => 0.0,
        };
        self.last_spin_instant = Some(now);
        self.camera.tick(dt)
    }

    /// Record whether the expanded 3D preview card was rendered during the current frame.
    pub fn set_rendered_last_frame(&mut self, rendered: bool) {
        self.last_frame_rendered_preview = rendered;
    }

    /// Returns `true` if the expanded 3D preview card rendered during the most recent frame.
    #[allow(dead_code)]
    pub fn was_rendered_last_frame(&self) -> bool {
        self.last_frame_rendered_preview
    }

    /// Returns `true` when the preview card currently has an active selection, is
    /// expanded, and was rendered on the last frame (i.e. offscreen GPU targets are
    /// actively in use).
    #[allow(dead_code)]
    pub fn is_preview_visible(&self) -> bool {
        self.last_frame_rendered_preview && self.last_selection.is_some() && !self.collapsed
    }

    /// Non-blocking drain of completed worker responses into the LRU caches.
    pub fn poll_responses(&mut self) {
        while let Ok(resp) = self.resp_rx.try_recv() {
            if resp.config_generation != self.config_generation {
                // Drop stale responses from earlier game/save/mod configurations.
                continue;
            }
            if self
                .in_flight
                .as_ref()
                .is_some_and(|(g, k)| *g == resp.config_generation && *k == resp.macro_key)
            {
                self.in_flight = None;
            }
            match resp.outcome {
                ModelLoadOutcome::Loaded(mesh) => {
                    if !self.mesh_cache.contains(&resp.macro_key) {
                        let mesh_id = self.next_mesh_id;
                        self.next_mesh_id = self.next_mesh_id.wrapping_add(1).max(1);
                        self.mesh_cache.insert(resp.macro_key, mesh_id, mesh);
                    }
                }
                ModelLoadOutcome::Unavailable => {
                    self.negative_cache.insert(resp.macro_key);
                }
            }
        }
    }

    /// Non-blocking state lookup (and optional background load dispatch) for a
    /// canonical `macro_key` and ordered `candidates`.
    ///
    /// - When `candidates` is empty or `macro_key` is empty: returns `Unavailable`
    ///   immediately without spawning or waking the background worker.
    /// - When `allow_dispatch` is `false` (e.g. preview card is collapsed): checks
    ///   caches without starting new disk I/O.
    pub fn lookup_or_request(
        &mut self,
        macro_key: &str,
        candidates: &[String],
        allow_dispatch: bool,
    ) -> PreviewState {
        self.lookup_or_request_with_modules(macro_key, candidates, &[], allow_dispatch)
    }

    /// Non-blocking state lookup (and optional background load dispatch) supporting
    /// both single-macro candidates and multi-module station assemblies.
    pub fn lookup_or_request_with_modules(
        &mut self,
        macro_key: &str,
        candidates: &[String],
        station_modules: &[StationModulePlacement],
        allow_dispatch: bool,
    ) -> PreviewState {
        self.lookup_or_request_full(macro_key, candidates, station_modules, &[], allow_dispatch)
    }

    /// Non-blocking state lookup (and optional background load dispatch) supporting
    /// single-macro candidates, multi-module station assemblies, and equipped ships.
    pub fn lookup_or_request_full(
        &mut self,
        macro_key: &str,
        candidates: &[String],
        station_modules: &[StationModulePlacement],
        ship_modules: &[ShipModuleAttachment],
        allow_dispatch: bool,
    ) -> PreviewState {
        self.poll_responses();

        if macro_key.is_empty() || (candidates.is_empty() && station_modules.is_empty()) {
            return PreviewState::Unavailable;
        }

        if let Some((mesh_id, mesh)) = self.mesh_cache.get(macro_key) {
            return PreviewState::Ready { mesh_id, mesh };
        }

        if self.negative_cache.contains_and_touch(macro_key) {
            return PreviewState::Unavailable;
        }

        let Some(config) = self.config.clone() else {
            return PreviewState::Unavailable;
        };

        if !allow_dispatch {
            return PreviewState::Loading;
        }

        let already_in_flight = self
            .in_flight
            .as_ref()
            .is_some_and(|(g, k)| *g == self.config_generation && k == macro_key);
        if !already_in_flight {
            if !self.ensure_worker_started() {
                return PreviewState::Unavailable;
            }
            let req = LoadRequest {
                config_generation: self.config_generation,
                config,
                macro_key: macro_key.to_string(),
                candidates: candidates.to_vec(),
                station_modules: station_modules.to_vec(),
                ship_modules: ship_modules.to_vec(),
            };
            let mut guard = match self.pending_slot.0.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.pending = Some(req);
            self.pending_slot.1.notify_one();
            self.in_flight = Some((self.config_generation, macro_key.to_string()));
        }

        PreviewState::Loading
    }

    fn ensure_worker_started(&mut self) -> bool {
        if self.worker_handle.is_some() {
            return true;
        }
        let Some(mut load_fn) = self.loader_fn.take() else {
            return false;
        };
        let shared = Arc::clone(&self.pending_slot);
        let resp_tx = self.resp_tx.clone();
        let egui_ctx = self.egui_ctx.clone();

        match std::thread::Builder::new()
            .name("model-preview-loader".to_string())
            .spawn(move || {
                loop {
                    let req = {
                        let mut guard = match shared.0.lock() {
                            Ok(g) => g,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                        while guard.pending.is_none() && !guard.shutdown {
                            guard = match shared.1.wait(guard) {
                                Ok(g) => g,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                        }
                        if guard.shutdown {
                            break;
                        }
                        guard.pending.take()
                    };
                    let Some(req) = req else {
                        continue;
                    };

                    let outcome = match (load_fn)(
                        req.config_generation,
                        &req.config,
                        &req.candidates,
                        &req.station_modules,
                        &req.ship_modules,
                    ) {
                        Ok(mesh) if !mesh.vertices.is_empty() && !mesh.indices.is_empty() => {
                            ModelLoadOutcome::Loaded(Arc::new(mesh))
                        }
                        Ok(_) => {
                            eprintln!(
                                "[model-preview] Empty mesh for candidates {:?}",
                                req.candidates
                            );
                            ModelLoadOutcome::Unavailable
                        }
                        Err(err) => {
                            eprintln!(
                                "[model-preview] Model unavailable for {:?}: {err}",
                                req.candidates
                            );
                            ModelLoadOutcome::Unavailable
                        }
                    };

                    let _ = resp_tx.send(ModelLoadResponse {
                        config_generation: req.config_generation,
                        macro_key: req.macro_key,
                        outcome,
                    });
                    if let Some(ref ctx) = egui_ctx {
                        ctx.request_repaint();
                    }
                }
            }) {
            Ok(handle) => {
                self.worker_handle = Some(handle);
                true
            }
            Err(err) => {
                eprintln!("[model-preview] Failed to spawn model-preview-loader thread: {err}");
                false
            }
        }
    }

    #[cfg(test)]
    fn worker_spawned(&self) -> bool {
        self.worker_handle.is_some()
    }

    #[cfg(test)]
    pub(crate) fn insert_test_mesh(&mut self, macro_key: &str, mesh: PreviewMeshData) {
        let mesh_id = self.next_mesh_id;
        self.next_mesh_id = self.next_mesh_id.wrapping_add(1).max(1);
        self.mesh_cache
            .insert(macro_key.to_string(), mesh_id, Arc::new(mesh));
    }
}

impl Drop for ModelPreviewManager {
    fn drop(&mut self) {
        {
            let mut guard = match self.pending_slot.0.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.shutdown = true;
            guard.pending = None;
            self.pending_slot.1.notify_one();
        }
        if let Some(handle) = self.worker_handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use map_domain::ids::FactionId;
    use map_domain::universe::FactionMeta;

    fn dummy_config() -> PreviewConfig {
        PreviewConfig {
            game_dir: PathBuf::from("/tmp/x4-dummy"),
            profile_dir: None,
            active_extensions: None,
        }
    }

    fn make_mesh(vertex_count: usize) -> PreviewMeshData {
        let vertices = (0..vertex_count)
            .map(|i| PreviewVertex {
                pos: [i as f32, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
            })
            .collect();
        let indices = vec![0, 1, 2];
        PreviewMeshData {
            vertices,
            indices,
            bounds_min: Vec3::new(-1.0, -1.0, -1.0),
            bounds_max: Vec3::new(1.0, 1.0, 1.0),
        }
    }

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn selection_to_candidates_covers_ships_stations_gates_highways_and_anomalies() {
        let mut universe = Universe::default();
        universe.faction_table.insert(
            FactionId(1),
            FactionMeta {
                display_name: "Argon Federation".into(),
                short_name: "ARG".into(),
                color: [60, 140, 255, 255],
            },
        );

        let sector = Sector {
            id: SectorId(1),
            name: "Argon Prime".into(),
            faction: Some(FactionId(1)),
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![
                StaticObject {
                    id: ObjectId(1),
                    kind: StaticObjectKind::Gate,
                    position: Vec3::ZERO,
                    faction: None,
                    name: "North Gate".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![],
                },
                StaticObject {
                    id: ObjectId(2),
                    kind: StaticObjectKind::Gate,
                    position: Vec3::ZERO,
                    faction: None,
                    name: "Custom Gate".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![("Macro".into(), "custom_mod_gate_macro".into())],
                },
                StaticObject {
                    id: ObjectId(3),
                    kind: StaticObjectKind::Highway,
                    position: Vec3::ZERO,
                    faction: None,
                    name: "Superhighway".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![],
                },
                StaticObject {
                    id: ObjectId(4),
                    kind: StaticObjectKind::Anomaly,
                    position: Vec3::ZERO,
                    faction: None,
                    name: "Spatial Anomaly".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![],
                },
                StaticObject {
                    id: ObjectId(5),
                    kind: StaticObjectKind::ResourceZone,
                    position: Vec3::ZERO,
                    faction: None,
                    name: "Ore Belt".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![],
                },
            ],
        };

        let mut world = World::new();
        // Live ship
        world.insert_entity(
            10,
            "ship_arg_s_fighter_01_a_macro".into(),
            LiveObjectKind::ShipSmall,
            Some(FactionId(1)),
            Vec3::ZERO,
            SectorId(1),
            None,
            Some("ARG-001".into()),
        );
        // Live station with production modules
        world.insert_entity(
            20,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            Some(FactionId(1)),
            Vec3::ZERO,
            SectorId(1),
            None,
            Some("STN-001".into()),
        );
        world.production_modules.insert(
            20,
            vec![
                "prod_gen_energycells_macro".into(),
                "prod_gen_hullparts_macro".into(),
            ],
        );
        // Live wreck ship
        world.insert_entity(
            30,
            "ship_xen_xl_battleship_01_a_macro".into(),
            LiveObjectKind::ShipExtraLarge,
            None,
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        world.wreck_entities.insert(30);

        let tr = Tr::for_lang(UiLang::En);
        // Ship: [macro_name]
        let ship =
            resolve_selected_object(Some(&sector), Some(&world), &universe, None, Some(10), tr)
                .expect("ship resolves");
        assert_eq!(ship.macro_candidates, vec!["ship_arg_s_fighter_01_a_macro"]);
        assert_eq!(ship.macro_key, "ship_arg_s_fighter_01_a_macro");
        assert!(!ship.is_wreck);

        // Station: [macro_name, first production module]
        let stn =
            resolve_selected_object(Some(&sector), Some(&world), &universe, None, Some(20), tr)
                .expect("station resolves");
        assert_eq!(
            stn.macro_candidates,
            vec![
                "station_gen_factory_base_01_macro",
                "prod_gen_energycells_macro"
            ]
        );
        assert_eq!(
            stn.macro_key,
            "station_gen_factory_base_01_macro|prod_gen_energycells_macro"
        );

        // Wreck flag propagated
        let wreck =
            resolve_selected_object(Some(&sector), Some(&world), &universe, None, Some(30), tr)
                .expect("wreck resolves");
        assert!(wreck.is_wreck);
        assert_eq!(wreck.accent_color, theme::WRECK_SLATE);

        // Gate without Macro detail -> fallback gate macro
        let gate = resolve_selected_object(
            Some(&sector),
            Some(&world),
            &universe,
            Some(ObjectId(1)),
            None,
            tr,
        )
        .expect("gate resolves");
        assert_eq!(gate.macro_candidates, vec!["props_gates_anc_gate_macro"]);

        // Gate WITH explicit Macro detail -> uses explicit detail
        let custom_gate = resolve_selected_object(
            Some(&sector),
            Some(&world),
            &universe,
            Some(ObjectId(2)),
            None,
            tr,
        )
        .expect("custom gate resolves");
        assert_eq!(custom_gate.macro_candidates, vec!["custom_mod_gate_macro"]);

        // Highway without Macro detail -> accelerator fallback macros
        let hw = resolve_selected_object(
            Some(&sector),
            Some(&world),
            &universe,
            Some(ObjectId(3)),
            None,
            tr,
        )
        .expect("highway resolves");
        assert_eq!(
            hw.macro_candidates,
            vec![
                "props_gates_orb_accelerator_01_macro",
                "props_gates_orb_accelerator_02_macro"
            ]
        );

        // Anomaly & ResourceZone with no Macro detail -> empty candidates
        let anom = resolve_selected_object(
            Some(&sector),
            Some(&world),
            &universe,
            Some(ObjectId(4)),
            None,
            tr,
        )
        .expect("anomaly resolves");
        assert!(anom.macro_candidates.is_empty());
        assert!(anom.macro_key.is_empty());

        let res = resolve_selected_object(
            Some(&sector),
            Some(&world),
            &universe,
            Some(ObjectId(5)),
            None,
            tr,
        )
        .expect("resource zone resolves");
        assert!(res.macro_candidates.is_empty());
        assert!(res.macro_key.is_empty());
    }

    #[test]
    fn empty_candidates_return_unavailable_without_spawning_worker() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_bg = Arc::clone(&calls);
        let mut mgr = ModelPreviewManager::with_custom_loader(
            None,
            Some(dummy_config()),
            Box::new(move |_, _, _| {
                calls_bg.fetch_add(1, Ordering::SeqCst);
                Ok(make_mesh(3))
            }),
            4,
            1024 * 1024,
            8,
        );

        let state = mgr.lookup_or_request("", &[], true);
        assert!(matches!(state, PreviewState::Unavailable));
        assert!(
            !mgr.worker_spawned(),
            "empty candidates must not spawn the background worker"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn mesh_lru_enforces_entry_cap_byte_cap_and_lru_order() {
        // 1. Entry count eviction with LRU touch
        let mut cache = MeshLruCache::new(2, 1024 * 1024);
        cache.insert("a".into(), 1, Arc::new(make_mesh(3)));
        cache.insert("b".into(), 2, Arc::new(make_mesh(3)));
        // Touch "a" so "b" becomes least-recently used
        assert!(cache.get("a").is_some());
        cache.insert("c".into(), 3, Arc::new(make_mesh(3)));
        assert_eq!(cache.len(), 2);
        assert!(cache.contains("a"), "'a' was touched and must stay");
        assert!(cache.contains("c"), "'c' was just inserted");
        assert!(!cache.contains("b"), "'b' should have been evicted");

        // 2. Byte budget eviction
        let one_mesh = make_mesh(10); // 10 * 24 + 3 * 4 = 252 bytes
        let one_bytes = preview_mesh_bytes(&one_mesh);
        let mut byte_cache = MeshLruCache::new(32, one_bytes * 2);
        byte_cache.insert("m1".into(), 1, Arc::new(one_mesh.clone()));
        byte_cache.insert("m2".into(), 2, Arc::new(one_mesh.clone()));
        assert_eq!(byte_cache.len(), 2);
        assert_eq!(byte_cache.total_bytes(), one_bytes * 2);

        byte_cache.insert("m3".into(), 3, Arc::new(one_mesh));
        assert_eq!(byte_cache.len(), 2);
        assert!(byte_cache.total_bytes() <= one_bytes * 2);
        assert!(
            !byte_cache.contains("m1"),
            "oldest mesh evicted by byte cap"
        );
        assert!(byte_cache.contains("m2"));
        assert!(byte_cache.contains("m3"));
    }

    #[test]
    fn negative_cache_prevents_repeated_disk_loads_and_respects_cap() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_bg = Arc::clone(&calls);
        let mut mgr = ModelPreviewManager::with_custom_loader(
            None,
            Some(dummy_config()),
            Box::new(move |_, _, _| {
                calls_bg.fetch_add(1, Ordering::SeqCst);
                Err("missing xmf".to_string())
            }),
            4,
            1024 * 1024,
            2, // tiny negative cache cap for eviction testing
        );

        let cands = vec!["missing_a_macro".to_string()];
        assert!(matches!(
            mgr.lookup_or_request("missing_a_macro", &cands, true),
            PreviewState::Loading
        ));
        assert!(wait_until(Duration::from_secs(2), || {
            matches!(
                mgr.lookup_or_request("missing_a_macro", &cands, true),
                PreviewState::Unavailable
            )
        }));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Repeated queries hit negative cache without re-invoking loader
        for _ in 0..5 {
            assert!(matches!(
                mgr.lookup_or_request("missing_a_macro", &cands, true),
                PreviewState::Unavailable
            ));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Verify negative LRU cap (max 2)
        let mut neg = NegativeLruCache::new(2);
        neg.insert("k1".into());
        neg.insert("k2".into());
        assert!(neg.contains_and_touch("k1"));
        neg.insert("k3".into());
        assert_eq!(neg.len(), 2);
        assert!(neg.contains_and_touch("k1"));
        assert!(neg.contains_and_touch("k3"));
        assert!(!neg.contains_and_touch("k2"));
    }

    #[test]
    fn latest_wins_coalescing_skips_stale_intermediate_requests() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let first_started = Arc::new((Mutex::new(false), Condvar::new()));
        let executed = Arc::new(Mutex::new(Vec::<String>::new()));

        let gate_bg = Arc::clone(&gate);
        let started_bg = Arc::clone(&first_started);
        let exec_bg = Arc::clone(&executed);

        let mut mgr = ModelPreviewManager::with_custom_loader(
            None,
            Some(dummy_config()),
            Box::new(move |_, _, cands| {
                let name = cands[0].clone();
                exec_bg.lock().unwrap().push(name.clone());
                if name == "ship_1" {
                    {
                        let mut s = started_bg.0.lock().unwrap();
                        *s = true;
                        started_bg.1.notify_all();
                    }
                    let mut open = gate_bg.0.lock().unwrap();
                    while !*open {
                        open = gate_bg.1.wait(open).unwrap();
                    }
                }
                Ok(make_mesh(3))
            }),
            8,
            1024 * 1024,
            16,
        );

        // Kick off ship_1 and wait until worker has dequeued it and is blocked inside loader.
        assert!(matches!(
            mgr.lookup_or_request("ship_1", &["ship_1".into()], true),
            PreviewState::Loading
        ));
        {
            let mut s = first_started.0.lock().unwrap();
            while !*s {
                s = first_started.1.wait(s).unwrap();
            }
        }

        // Rapidly queue ship_2, ship_3, ship_4, ship_5 while worker is busy with ship_1.
        for name in ["ship_2", "ship_3", "ship_4", "ship_5"] {
            assert!(matches!(
                mgr.lookup_or_request(name, &[name.into()], true),
                PreviewState::Loading
            ));
        }

        // Unblock ship_1; worker should jump straight to ship_5 and skip 2, 3, 4.
        {
            let mut open = gate.0.lock().unwrap();
            *open = true;
            gate.1.notify_all();
        }

        assert!(wait_until(Duration::from_secs(2), || {
            matches!(
                mgr.lookup_or_request("ship_5", &["ship_5".into()], true),
                PreviewState::Ready { .. }
            )
        }));

        let ran = executed.lock().unwrap().clone();
        assert_eq!(ran, vec!["ship_1".to_string(), "ship_5".to_string()]);
    }

    #[test]
    fn config_invalidation_clears_caches_and_drops_stale_in_flight_responses() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let seen_gens = Arc::new(Mutex::new(Vec::<u64>::new()));

        let gate_bg = Arc::clone(&gate);
        let started_bg = Arc::clone(&started);
        let gens_bg = Arc::clone(&seen_gens);

        let mut mgr = ModelPreviewManager::with_custom_loader(
            None,
            Some(dummy_config()),
            Box::new(move |cfg_gen, _, _| {
                gens_bg.lock().unwrap().push(cfg_gen);
                if cfg_gen == 1 {
                    {
                        let mut s = started_bg.0.lock().unwrap();
                        *s = true;
                        started_bg.1.notify_all();
                    }
                    let mut open = gate_bg.0.lock().unwrap();
                    while !*open {
                        open = gate_bg.1.wait(open).unwrap();
                    }
                }
                Ok(make_mesh(3 + cfg_gen as usize))
            }),
            8,
            1024 * 1024,
            16,
        );

        let cands = vec!["ship_stale_macro".to_string()];
        assert!(matches!(
            mgr.lookup_or_request("ship_stale_macro", &cands, true),
            PreviewState::Loading
        ));
        {
            let mut s = started.0.lock().unwrap();
            while !*s {
                s = started.1.wait(s).unwrap();
            }
        }

        // Invalidate config while gen=1 request is still in-flight!
        mgr.invalidate_config();
        assert_eq!(mgr.config_generation, 2);

        // Release gen=1 worker; its response must be silently discarded.
        {
            let mut open = gate.0.lock().unwrap();
            *open = true;
            gate.1.notify_all();
        }
        std::thread::sleep(Duration::from_millis(50));
        mgr.poll_responses();
        assert!(
            !mgr.mesh_cache.contains("ship_stale_macro"),
            "stale gen=1 response must not populate gen=2 cache"
        );

        // Requesting again under gen=2 triggers a fresh gen=2 load with 5 vertices.
        assert!(matches!(
            mgr.lookup_or_request("ship_stale_macro", &cands, true),
            PreviewState::Loading
        ));
        let mut loaded_verts = 0usize;
        assert!(wait_until(Duration::from_secs(2), || {
            if let PreviewState::Ready { mesh, .. } =
                mgr.lookup_or_request("ship_stale_macro", &cands, true)
            {
                loaded_verts = mesh.vertices.len();
                true
            } else {
                false
            }
        }));
        assert_eq!(loaded_verts, 5);
        assert_eq!(*seen_gens.lock().unwrap(), vec![1, 2]);
    }

    #[test]
    fn drop_shuts_down_worker_thread_cleanly() {
        let loader_dropped = Arc::new(AtomicBool::new(false));
        struct DropSentinel(Arc<AtomicBool>);
        impl Drop for DropSentinel {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let sentinel = DropSentinel(Arc::clone(&loader_dropped));

        let mut mgr = ModelPreviewManager::with_custom_loader(
            None,
            Some(dummy_config()),
            Box::new(move |_, _, _| {
                let _keep = &sentinel;
                Ok(make_mesh(3))
            }),
            4,
            1024 * 1024,
            8,
        );

        let cands = vec!["ship_drop_test".to_string()];
        assert!(matches!(
            mgr.lookup_or_request("ship_drop_test", &cands, true),
            PreviewState::Loading
        ));
        assert!(wait_until(Duration::from_secs(2), || {
            matches!(
                mgr.lookup_or_request("ship_drop_test", &cands, true),
                PreviewState::Ready { .. }
            )
        }));
        assert!(mgr.worker_spawned());
        assert!(!loader_dropped.load(Ordering::SeqCst));

        // Dropping manager signals shutdown and joins the worker thread cleanly.
        drop(mgr);
        assert!(
            loader_dropped.load(Ordering::SeqCst),
            "worker thread closure must be dropped after clean shutdown"
        );
    }

    #[test]
    fn selection_change_resets_camera_but_preserves_collapsed_state() {
        let mut mgr = ModelPreviewManager::new(None, None);
        mgr.sync_selection(PreviewSelection::Entity(1));
        mgr.camera.orbit(0.8, 0.2);
        mgr.camera.zoom_by(0.6);
        mgr.collapsed = true;
        assert!(!mgr.camera.auto_spin);

        // Same selection preserves camera
        mgr.sync_selection(PreviewSelection::Entity(1));
        assert!(!mgr.camera.auto_spin);
        assert!(mgr.collapsed);

        // Switching selection resets camera to hero 3/4 view while keeping collapsed sticky
        mgr.sync_selection(PreviewSelection::Entity(2));
        assert_eq!(mgr.camera, PreviewCamera::default());
        assert!(mgr.collapsed);
    }

    #[test]
    fn multi_module_station_selection_populates_modules_and_distinct_cache_keys() {
        let universe = Universe::default();
        let mut world = World::new();
        world.insert_entity(
            10,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            None,
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        world.insert_entity(
            11,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            None,
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        let mods_a = vec![
            StationModulePlacement {
                macro_name: "pier_spl_harbor_01_macro".into(),
                position: Vec3::ZERO,
                rotation: glam::Quat::IDENTITY,
            },
            StationModulePlacement {
                macro_name: "prod_gen_energycells_macro".into(),
                position: Vec3::new(300.0, 0.0, 0.0),
                rotation: glam::Quat::IDENTITY,
            },
        ];
        let mods_b = vec![
            StationModulePlacement {
                macro_name: "pier_spl_harbor_01_macro".into(),
                position: Vec3::ZERO,
                rotation: glam::Quat::IDENTITY,
            },
            StationModulePlacement {
                macro_name: "defence_spl_disc_01_macro".into(),
                position: Vec3::new(0.0, 0.0, -400.0),
                rotation: glam::Quat::IDENTITY,
            },
        ];
        world.station_modules.insert(10, mods_a.clone());
        world.station_modules.insert(11, mods_b);

        let tr = Tr::for_lang(UiLang::En);
        let info_a = resolve_selected_object(None, Some(&world), &universe, None, Some(10), tr)
            .expect("station A");
        let info_b = resolve_selected_object(None, Some(&world), &universe, None, Some(11), tr)
            .expect("station B");
        assert_eq!(info_a.station_modules.len(), 2);
        assert_eq!(info_b.station_modules.len(), 2);
        assert!(info_a.macro_key.starts_with("station:"));
        assert_ne!(
            info_a.macro_key, info_b.macro_key,
            "distinct station layouts must not collide in mesh cache"
        );

        // Verify worker receives full station_modules slice.
        let received_count = Arc::new(AtomicUsize::new(0));
        let received_clone = Arc::clone(&received_count);
        let mut mgr = ModelPreviewManager::with_full_loader(
            None,
            Some(dummy_config()),
            Box::new(move |_, _, _, modules, _ship_modules| {
                received_clone.store(modules.len(), Ordering::SeqCst);
                Ok(make_mesh(6))
            }),
            4,
            1024 * 1024,
            8,
        );
        assert!(matches!(
            mgr.lookup_or_request_with_modules(
                &info_a.macro_key,
                &info_a.macro_candidates,
                &mods_a,
                true,
            ),
            PreviewState::Loading
        ));
        assert!(wait_until(Duration::from_secs(2), || {
            matches!(
                mgr.lookup_or_request_with_modules(
                    &info_a.macro_key,
                    &info_a.macro_candidates,
                    &mods_a,
                    true,
                ),
                PreviewState::Ready { .. }
            )
        }));
        assert_eq!(received_count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn ship_modules_generate_order_independent_cache_key_and_dispatch_to_worker() {
        let mut world = World::new();
        let eid = 0x5555u64;
        world.insert_entity(
            eid,
            "ship_arg_s_fighter_01_a_macro".into(),
            LiveObjectKind::ShipSmall,
            None,
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        let mods_a = vec![
            ShipModuleAttachment {
                parent_connection: "con_primaryweapon_01".into(),
                macro_name: "weapon_gen_s_laser_01_mk2_macro".into(),
                child_connection: "weaponcon_01".into(),
            },
            ShipModuleAttachment {
                parent_connection: "con_engine_01".into(),
                macro_name: "engine_xen_s_combat_01_mk1_macro".into(),
                child_connection: "conn_engine01".into(),
            },
        ];
        let mods_a_reordered = vec![mods_a[1].clone(), mods_a[0].clone()];
        let mods_b = vec![ShipModuleAttachment {
            parent_connection: "con_primaryweapon_01".into(),
            macro_name: "weapon_gen_s_plasma_01_mk2_macro".into(),
            child_connection: "weaponcon_01".into(),
        }];

        let candidates = vec!["ship_arg_s_fighter_01_a_macro".to_string()];
        assert_eq!(
            ship_assembly_cache_key(&candidates, &mods_a),
            ship_assembly_cache_key(&candidates, &mods_a_reordered),
            "reordered identical ship loadouts must share one cache key"
        );
        assert_ne!(
            ship_assembly_cache_key(&candidates, &mods_a),
            ship_assembly_cache_key(&candidates, &mods_b),
            "different ship loadouts must not collide in mesh cache"
        );

        world.ship_modules.insert(eid, mods_a.clone());
        let universe = Universe::default();
        let info = resolve_selected_object(
            None,
            Some(&world),
            &universe,
            None,
            Some(eid),
            Tr::for_lang(UiLang::En),
        )
        .unwrap();
        assert_eq!(info.ship_modules.len(), 2);
        assert!(info.macro_key.starts_with("ship:"));

        let received = Arc::new(AtomicUsize::new(0));
        let received_clone = Arc::clone(&received);
        let mut mgr = ModelPreviewManager::with_full_loader(
            None,
            Some(dummy_config()),
            Box::new(move |_, _, _, _station_mods, ship_mods| {
                received_clone.store(ship_mods.len(), Ordering::SeqCst);
                Ok(make_mesh(6))
            }),
            4,
            1024 * 1024,
            8,
        );
        assert!(matches!(
            mgr.lookup_or_request_full(
                &info.macro_key,
                &info.macro_candidates,
                &info.station_modules,
                &info.ship_modules,
                true,
            ),
            PreviewState::Loading
        ));
        assert!(wait_until(Duration::from_secs(2), || {
            matches!(
                mgr.lookup_or_request_full(
                    &info.macro_key,
                    &info.macro_candidates,
                    &info.station_modules,
                    &info.ship_modules,
                    true,
                ),
                PreviewState::Ready { .. }
            )
        }));
        assert_eq!(received.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn selected_object_cache_hits_on_repeated_frames_and_invalidates_on_changes() {
        let universe = Universe::default();
        let make_sector = |sid: u32, gate_name: &str| Sector {
            id: SectorId(sid),
            name: format!("Sector {sid}"),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![StaticObject {
                id: ObjectId(1),
                kind: StaticObjectKind::Gate,
                position: Vec3::ZERO,
                faction: None,
                name: gate_name.into(),
                rotation: None,
                is_inactive: false,
                details: vec![],
            }],
        };
        let sector_a = make_sector(1, "Gate Alpha");
        let sector_b = make_sector(2, "Gate Beta");

        let mut world = World::new();
        world.insert_entity(
            10,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            None,
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        world.station_modules.insert(
            10,
            vec![StationModulePlacement {
                macro_name: "pier_spl_harbor_01_macro".into(),
                position: Vec3::ZERO,
                rotation: glam::Quat::IDENTITY,
            }],
        );
        world.insert_entity(
            20,
            "ship_arg_s_fighter_01_a_macro".into(),
            LiveObjectKind::ShipSmall,
            None,
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );

        let mut mgr = ModelPreviewManager::new(None, None);
        let tr = Tr::for_lang(UiLang::En);
        assert_eq!(mgr.snapshot_revision(), 0);

        // 1. First resolve populates cache; repeated frames hit cache with zero re-resolve & Arc reuse.
        let first = mgr
            .resolve_selected_object_cached(
                Some(&sector_a),
                Some(&world),
                &universe,
                None,
                Some(10),
                tr,
            )
            .expect("station resolves");
        assert_eq!(mgr.selection_resolve_count, 1);
        for _ in 0..5 {
            let hit = mgr
                .resolve_selected_object_cached(
                    Some(&sector_a),
                    Some(&world),
                    &universe,
                    None,
                    Some(10),
                    tr,
                )
                .expect("station cache hit");
            assert!(
                Arc::ptr_eq(&first, &hit),
                "cache hit must reuse cached Arc<SelectedObjectInfo> without cloning modules"
            );
        }
        assert_eq!(mgr.selection_resolve_count, 1);

        // 2. snapshot_revision change invalidates cache immediately.
        world
            .station_modules
            .get_mut(&10)
            .unwrap()
            .push(StationModulePlacement {
                macro_name: "prod_gen_energycells_macro".into(),
                position: Vec3::new(100.0, 0.0, 0.0),
                rotation: glam::Quat::IDENTITY,
            });
        mgr.set_snapshot_revision(1);
        assert_eq!(mgr.snapshot_revision(), 1);
        let refreshed = mgr
            .resolve_selected_object_cached(
                Some(&sector_a),
                Some(&world),
                &universe,
                None,
                Some(10),
                tr,
            )
            .expect("refreshed station");
        assert_eq!(mgr.selection_resolve_count, 2);
        assert_eq!(refreshed.station_modules.len(), 2);
        assert_ne!(first.macro_key, refreshed.macro_key);

        // 3. Selection change invalidates cache.
        let ship = mgr
            .resolve_selected_object_cached(
                Some(&sector_a),
                Some(&world),
                &universe,
                None,
                Some(20),
                tr,
            )
            .expect("ship resolves");
        assert_eq!(mgr.selection_resolve_count, 3);
        assert_eq!(ship.selection, PreviewSelection::Entity(20));

        // 4. World entity count change invalidates cache even without snapshot_revision bump.
        world.insert_entity(
            30,
            "ship_arg_m_corvette_01_a_macro".into(),
            LiveObjectKind::ShipMedium,
            None,
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        let _ = mgr
            .resolve_selected_object_cached(
                Some(&sector_a),
                Some(&world),
                &universe,
                None,
                Some(20),
                tr,
            )
            .expect("re-resolved after world size change");
        assert_eq!(mgr.selection_resolve_count, 4);

        // 5. Sector ID change invalidates cache even when static ObjectId matches.
        let gate_a = mgr
            .resolve_selected_object_cached(
                Some(&sector_a),
                Some(&world),
                &universe,
                Some(ObjectId(1)),
                None,
                tr,
            )
            .expect("gate in sector A");
        assert_eq!(gate_a.display_name, "Gate Alpha");
        assert_eq!(mgr.selection_resolve_count, 5);

        let gate_b = mgr
            .resolve_selected_object_cached(
                Some(&sector_b),
                Some(&world),
                &universe,
                Some(ObjectId(1)),
                None,
                tr,
            )
            .expect("gate in sector B");
        assert_eq!(gate_b.display_name, "Gate Beta");
        assert_eq!(mgr.selection_resolve_count, 6);

        // 6. clear_selection() invalidates cache immediately.
        mgr.clear_selection();
        let gate_b_again = mgr
            .resolve_selected_object_cached(
                Some(&sector_b),
                Some(&world),
                &universe,
                Some(ObjectId(1)),
                None,
                tr,
            )
            .expect("gate in sector B after clear");
        assert_eq!(gate_b_again.display_name, "Gate Beta");
        assert_eq!(mgr.selection_resolve_count, 7);

        // 7. UiLang change invalidates cache immediately.
        let _ = mgr
            .resolve_selected_object_cached(
                Some(&sector_b),
                Some(&world),
                &universe,
                Some(ObjectId(1)),
                None,
                Tr::for_lang(UiLang::De),
            )
            .expect("gate in sector B in DE");
        assert_eq!(mgr.selection_resolve_count, 8);
    }

    #[test]
    fn spin_paused_toggle_gates_turntable_while_preserving_manual_orbit_and_zoom() {
        let mut mgr = ModelPreviewManager::new(None, None);
        assert!(!mgr.spin_paused);
        assert!(!mgr.is_turntable_paused());

        // Toggle to paused -> turntable stops ticking.
        mgr.toggle_spin_paused();
        assert!(mgr.spin_paused);
        assert!(mgr.is_turntable_paused());

        let t0 = Instant::now();
        let yaw_before = mgr.camera.yaw;
        assert!(!mgr.tick_turntable_at(t0, true));
        assert!(!mgr.tick_turntable_at(t0 + Duration::from_millis(50), true));
        assert_eq!(mgr.camera.yaw, yaw_before);

        // Manual drag-orbit and zoom continue working smoothly while paused.
        let pitch_before = mgr.camera.pitch;
        let zoom_before = mgr.camera.zoom;
        mgr.camera.orbit(0.45, 0.15);
        mgr.camera.zoom_by(0.8);
        assert!((mgr.camera.yaw - (yaw_before + 0.45)).abs() < 1e-5);
        assert!((mgr.camera.pitch - (pitch_before + 0.15)).abs() < 1e-5);
        assert!((mgr.camera.zoom - (zoom_before * 0.8)).abs() < 1e-5);
        assert!(mgr.spin_paused);

        // Switching selection resets camera to hero view while preserving sticky spin_paused.
        mgr.sync_selection(PreviewSelection::Entity(42));
        assert_eq!(mgr.camera, PreviewCamera::default());
        assert!(mgr.spin_paused);
        assert!(!mgr.tick_turntable_at(t0 + Duration::from_millis(100), true));

        // Toggling back resumes turntable smoothly from current angle (even after manual orbit).
        mgr.camera.orbit(0.3, 0.0);
        let orbited_yaw = mgr.camera.yaw;
        mgr.toggle_spin_paused();
        assert!(!mgr.spin_paused);
        assert!(mgr.camera.auto_spin);
        assert!(!mgr.is_turntable_paused());
        assert!(mgr.tick_turntable_at(t0 + Duration::from_millis(150), true));
        assert!(mgr.tick_turntable_at(t0 + Duration::from_millis(183), true));
        assert!(mgr.camera.yaw > orbited_yaw);
    }

    #[test]
    fn focus_gated_spin_pauses_when_unfocused_and_never_jumps_after_long_gap() {
        let mut mgr = ModelPreviewManager::new(None, None);
        let t0 = Instant::now();
        let start_yaw = mgr.camera.yaw;

        // First focused frame initializes spin clock with zero delta (no jump).
        assert!(mgr.tick_turntable_at(t0, true));
        assert_eq!(mgr.camera.yaw, start_yaw);

        // Second focused frame 33ms later advances yaw cleanly.
        assert!(mgr.tick_turntable_at(t0 + Duration::from_millis(33), true));
        let yaw_after_33ms = mgr.camera.yaw;
        let expected_step = crate::renderer::preview_gpu::AUTO_SPIN_RAD_PER_SEC * 0.033;
        assert!(
            ((yaw_after_33ms - start_yaw) - expected_step).abs() < 1e-4,
            "expected ~{expected_step} rad step, got {}",
            yaw_after_33ms - start_yaw
        );

        // Window loses focus (e.g. user switched back to X4): no spin, no repaint scheduled.
        assert!(!mgr.tick_turntable_at(t0 + Duration::from_millis(66), false));
        assert_eq!(mgr.camera.yaw, yaw_after_33ms);

        // Window regains focus 5 minutes later: clock was reset -> ZERO jump on first frame back!
        let t_return = t0 + Duration::from_secs(300);
        assert!(mgr.tick_turntable_at(t_return, true));
        assert_eq!(
            mgr.camera.yaw, yaw_after_33ms,
            "returning focus after long gap must not jump turntable angle"
        );

        // Subsequent focused frame advances smoothly by ~33ms.
        assert!(mgr.tick_turntable_at(t_return + Duration::from_millis(33), true));
        let step_after_return = mgr.camera.yaw - yaw_after_33ms;
        assert!((step_after_return - expected_step).abs() < 1e-4);

        // Even a sudden 10s frame stall while focused is strictly clamped to MAX_SPIN_DT_SECS.
        let yaw_before_stall = mgr.camera.yaw;
        assert!(mgr.tick_turntable_at(t_return + Duration::from_secs(10), true));
        let clamped_step = mgr.camera.yaw - yaw_before_stall;
        let max_allowed = crate::renderer::preview_gpu::AUTO_SPIN_RAD_PER_SEC * MAX_SPIN_DT_SECS;
        assert!(
            (clamped_step - max_allowed).abs() < 1e-4,
            "stall dt must clamp to {MAX_SPIN_DT_SECS}s ({max_allowed} rad), got {clamped_step}"
        );
    }

    #[test]
    fn resolve_selected_object_tints_vaults_and_excludes_ship_modules() {
        use map_domain::world::{ShipModuleAttachment, VaultKind, VaultState};

        let mut u = Universe::default();
        u.faction_strings.insert("ownerless".into(), FactionId(9));
        let mut w = World::new();
        w.insert_entity(
            801,
            "landmarks_vault_01_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("VLT-101".into()),
        );
        w.vault_states.insert(
            801,
            VaultState {
                kind: VaultKind::DataVault,
                is_opened: false,
                has_unlocked_tag: false,
                known_to_player: true,
                remaining_pickups: 1,
                has_data_leak: false,
                blueprint_ids: Vec::new(),
            },
        );
        w.ship_modules.insert(
            801,
            vec![ShipModuleAttachment {
                parent_connection: "con_engine_01".into(),
                macro_name: "engine_arg_l_allround_01_mk1_macro".into(),
                child_connection: "engineconnection01".into(),
            }],
        );
        w.insert_entity(
            802,
            "landmarks_erlking_vault_02_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("VLT-102".into()),
        );
        w.vault_states.insert(
            802,
            VaultState {
                kind: VaultKind::ErlkingVault,
                is_opened: true,
                has_unlocked_tag: true,
                known_to_player: true,
                remaining_pickups: 0,
                has_data_leak: false,
                blueprint_ids: Vec::new(),
            },
        );

        let tr = Tr::for_lang(UiLang::En);
        let closed = resolve_selected_object(None, Some(&w), &u, None, Some(801), tr).unwrap();
        assert_eq!(closed.accent_color, theme::VAULT_CLOSED);
        assert_eq!(closed.faction_tint, color32_to_rgb_f32(theme::VAULT_CLOSED));
        assert!(closed.ship_modules.is_empty());
        assert_eq!(closed.macro_candidates, vec!["landmarks_vault_01_macro"]);

        let opened = resolve_selected_object(None, Some(&w), &u, None, Some(802), tr).unwrap();
        assert_eq!(opened.accent_color, theme::VAULT_OPENED);
        assert_eq!(opened.faction_tint, color32_to_rgb_f32(theme::VAULT_OPENED));
        assert!(opened.ship_modules.is_empty());
    }
}

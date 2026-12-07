use std::collections::HashMap;

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use glam::{Mat4, Vec3};
use map_domain::ids::{FactionId, ObjectId, SectorId};
use map_domain::objects::{StaticObject, StaticObjectKind};
use map_domain::universe::{Sector, Universe};
use map_domain::world::{EntityId, LiveObjectKind, World};

use crate::i18n::Tr;
use crate::renderer::atlas::{IconId, SuperCategory, classify_live_entity, classify_static};
use crate::renderer::camera::{OrbitCamera, content_bounds};
use crate::renderer::gpu::{
    FootInstance, GateMeshInstance, HaloInstance, PortalInstance, SceneCallback, SceneParams,
    StemInstance, radar_ring_radii,
};
use crate::renderer::icons;
use crate::settings::AppSettings;
use crate::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickedTarget {
    Static(ObjectId),
    Entity(EntityId),
}

pub struct SectorViewResponse {
    pub close_clicked: bool,
    pub clicked: Option<ClickedTarget>,
    /// True when the user clicked in the canvas but hit no target.
    pub clicked_empty: bool,
    /// Set when the user double-clicks a jumpgate or superhighway to jump to
    /// the destination sector.
    pub jump_to_sector: Option<SectorId>,
    /// True when the user clicked the Fit All button inside the 3D HUD
    /// or double-clicked empty canvas space.
    pub fit_all_clicked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SectorCacheKey {
    sector_id: SectorId,
    snapshot_revision: u64,
    galaxy_revision: u64,
    has_world: bool,
    entity_count: usize,
}

#[derive(Debug, Clone)]
struct CachedLiveEntity {
    id: EntityId,
    pos: Vec3,
    kind: LiveObjectKind,
    icon: IconId,
    color: Color32,
    is_wreck: bool,
    docked_count: usize,
}

struct CachedSectorData {
    key: SectorCacheKey,
    sector_center: Vec3,
    sector_radius: f32,
    faction_tint: [f32; 3],
    header_station_count: usize,
    header_ship_count: usize,
    header_vault_closed_count: usize,
    header_vault_opened_count: usize,
    has_unopened_vaults: bool,
    has_anomalies: bool,
    has_any_active_gates: bool,
    live_entities: Vec<CachedLiveEntity>,
    /// Index into `live_entities` by `EntityId` for O(1) hover-card lookup.
    live_entity_index: HashMap<EntityId, usize>,
    /// Pre-resolved gate/highway destination `(SectorId, name)` by static `ObjectId`.
    gate_destinations: HashMap<ObjectId, (SectorId, String)>,
    /// Pre-classified `ResourceZone` halo RGB colors by static `ObjectId`.
    resource_halo_colors: HashMap<ObjectId, [f32; 3]>,
}

impl CachedSectorData {
    fn build(
        key: SectorCacheKey,
        sector: &Sector,
        world: Option<&World>,
        universe: &Universe,
    ) -> Self {
        let frame_pts = sector_frame_positions(sector, world);
        let (sector_center, sector_radius) = content_bounds(&frame_pts);

        let faction_tint = sector
            .faction
            .map(|fid| {
                let c = crate::colors::faction_color(universe, fid);
                [
                    c.r() as f32 / 255.0,
                    c.g() as f32 / 255.0,
                    c.b() as f32 / 255.0,
                ]
            })
            .unwrap_or([0.22, 0.74, 0.97]);

        let sector_resources = universe.sector_resources.get(&sector.id).map(Vec::as_slice);
        let mut has_anomalies = false;
        let mut has_any_active_gates = false;
        let mut gate_destinations = HashMap::new();
        let mut resource_halo_colors = HashMap::new();

        for obj in &sector.static_objects {
            match obj.kind {
                StaticObjectKind::Anomaly => {
                    has_anomalies = true;
                }
                StaticObjectKind::Gate | StaticObjectKind::Highway => {
                    if !is_gate_inactive(obj) {
                        has_any_active_gates = true;
                    }
                    if let Some(dest) = resolve_gate_destination(obj, sector, universe) {
                        gate_destinations.insert(obj.id, dest);
                    }
                }
                StaticObjectKind::ResourceZone => {
                    let col = classify_resource_halo_color(obj, sector_resources);
                    resource_halo_colors.insert(obj.id, col);
                }
                StaticObjectKind::Station => {}
            }
        }

        let mut header_station_count = 0usize;
        let mut header_ship_count = 0usize;
        let mut header_vault_closed_count = 0usize;
        let mut header_vault_opened_count = 0usize;
        let mut has_unopened_vaults = false;
        let mut live_entities = Vec::new();
        let mut live_entity_index = HashMap::new();

        if let Some(world) = world {
            let mut fid_to_str: HashMap<FactionId, &str> =
                HashMap::with_capacity(universe.faction_strings.len());
            for (k, v) in &universe.faction_strings {
                fid_to_str.insert(*v, k.as_str());
            }

            let eids = world.entities_in_sector(sector.id);
            live_entities.reserve(eids.len());
            live_entity_index.reserve(eids.len());

            for &eid in eids {
                if world.parent_of(eid).is_some() {
                    continue;
                }
                let is_wreck = world.wreck_entities.contains(&eid);
                let kind_opt = world.kinds.get(&eid);
                if !is_wreck {
                    match kind_opt {
                        Some(LiveObjectKind::Station) => header_station_count += 1,
                        Some(LiveObjectKind::Vault) => {
                            if world.vault_state_of(eid).is_some_and(|v| v.is_opened) {
                                header_vault_opened_count += 1;
                            } else {
                                header_vault_closed_count += 1;
                                has_unopened_vaults = true;
                            }
                        }
                        Some(k) if k.is_ship() => header_ship_count += 1,
                        Some(_) | None => {}
                    }
                }
                let Some(&pos) = world.positions.get(&eid) else {
                    continue;
                };
                let Some(kind) = kind_opt.cloned() else {
                    continue;
                };
                let is_station = matches!(kind, LiveObjectKind::Station);
                let macro_name = world.names.get(&eid).map(String::as_str).unwrap_or("");
                let faction_id = world.factions.get(&eid).copied();
                let owner_str = faction_id.and_then(|f| fid_to_str.get(&f).copied());
                let docked_count = if !is_wreck
                    && (is_station
                        || matches!(
                            kind,
                            LiveObjectKind::ShipExtraLarge | LiveObjectKind::ShipLarge
                        )) {
                    world.children_of(eid).len()
                } else {
                    0
                };
                let icon =
                    classify_live_entity(world, universe, eid, kind.clone(), macro_name, owner_str);
                let color = if kind.is_vault() {
                    if icon == IconId::VaultOpened {
                        theme::VAULT_OPENED
                    } else {
                        theme::VAULT_CLOSED
                    }
                } else {
                    faction_id
                        .map(|f| crate::colors::faction_color(universe, f))
                        .unwrap_or(theme::TEXT_MUTED)
                };

                let idx = live_entities.len();
                live_entity_index.insert(eid, idx);
                live_entities.push(CachedLiveEntity {
                    id: eid,
                    pos,
                    kind,
                    icon,
                    color,
                    is_wreck,
                    docked_count,
                });
            }
        }

        Self {
            key,
            sector_center,
            sector_radius,
            faction_tint,
            header_station_count,
            header_ship_count,
            header_vault_closed_count,
            header_vault_opened_count,
            has_unopened_vaults,
            has_anomalies,
            has_any_active_gates,
            live_entities,
            live_entity_index,
            gate_destinations,
            resource_halo_colors,
        }
    }

    fn live_entity(&self, eid: EntityId) -> Option<&CachedLiveEntity> {
        self.live_entity_index
            .get(&eid)
            .and_then(|&idx| self.live_entities.get(idx))
    }
}

#[derive(Default)]
pub struct SectorView3D {
    /// Cached screen rect of the floating bottom HUD toolbar from the previous
    /// frame so clicks/drags/scrolls on the HUD frame padding never leak through
    /// to the 3D canvas beneath it.
    last_hud_rect: Option<Rect>,
    /// Cached screen rect of the floating top-left 3D model preview card from
    /// the previous frame (cleared immediately when nothing is selected) so
    /// pointer events never leak to the main 3D camera/picking and 2D labels
    /// route cleanly around the card.
    last_preview_rect: Option<Rect>,
    /// Revision counter of the loaded savegame snapshot.
    snapshot_revision: u64,
    /// Revision counter of the static galaxy/universe layout.
    galaxy_revision: u64,
    /// Per-sector precomputed display table invalidated on cache-key mismatch.
    cached_sector: Option<CachedSectorData>,
    #[cfg(test)]
    cache_build_count: usize,
}

/// Collect representative 3D positions for framing & sector boundary calculation:
/// all static objects plus top-level live stations (falling back to top-level
/// live ships when a sector has no stations or static objects).
pub fn sector_frame_positions(sector: &Sector, world: Option<&World>) -> Vec<Vec3> {
    let mut pts: Vec<Vec3> = sector.static_objects.iter().map(|o| o.position).collect();
    if let Some(world) = world {
        for &eid in world.entities_in_sector(sector.id) {
            if world.parent_of(eid).is_some() {
                continue;
            }
            if matches!(world.kinds.get(&eid), Some(LiveObjectKind::Station))
                && let Some(&pos) = world.positions.get(&eid)
            {
                pts.push(pos);
            }
        }
        // Fallback: if a sector has no static landmarks and no stations, prefer
        // live ships first before falling back to satellites/vaults.
        if pts.is_empty() {
            for &eid in world.entities_in_sector(sector.id) {
                if world.parent_of(eid).is_some() {
                    continue;
                }
                if world.kinds.get(&eid).is_some_and(LiveObjectKind::is_ship)
                    && let Some(&pos) = world.positions.get(&eid)
                {
                    pts.push(pos);
                }
            }
        }
        if pts.is_empty() {
            for &eid in world.entities_in_sector(sector.id) {
                if world.parent_of(eid).is_some() {
                    continue;
                }
                if let Some(&pos) = world.positions.get(&eid) {
                    pts.push(pos);
                }
            }
        }
    }
    pts
}

/// Returns `true` when a gate or superhighway is marked inactive/dormant via
/// its typed `is_inactive` flag or its `details` metadata.
fn is_gate_inactive(obj: &StaticObject) -> bool {
    obj.is_inactive()
}

/// Resolve the destination sector for a gate or superhighway `StaticObject`.
///
/// Precedence:
/// 1. Exact ID lookup via `Universe.gate_object_keys` → `Universe.gate_connections`.
/// 2. Explicit `"Destination"` / `"Target"` detail entry (exact non-empty match
///    across all sectors first, then longest non-empty substring match).
/// 3. Connected neighbour sector names appearing in `obj.name` (exact match
///    first, then longest non-empty substring match).
pub(crate) fn resolve_gate_destination(
    obj: &StaticObject,
    sector: &Sector,
    universe: &Universe,
) -> Option<(SectorId, String)> {
    // 1. Authoritative exact-ID lookup via `gate_object_keys` -> `gate_connections`.
    if let Some(&(sec_id, ref gate_conn)) = universe.gate_object_keys.get(&obj.id) {
        for link in &universe.gate_connections {
            let dest_id = if link.from == sec_id && link.from_gate == *gate_conn {
                Some(link.to)
            } else if link.to == sec_id && link.to_gate == *gate_conn {
                Some(link.from)
            } else {
                None
            };
            if let Some(did) = dest_id
                && let Some(sec) = universe.sector(did)
            {
                return Some((sec.id, sec.name.clone()));
            }
        }
    }

    // 2. Explicit "Destination" / "Target" detail entry: exact-match-all BEFORE
    //    longest non-empty substring match.
    if let Some((_, dest)) = obj
        .details
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("Destination") || k.eq_ignore_ascii_case("Target"))
    {
        let dest_lc = dest.trim().to_lowercase();
        if !dest_lc.is_empty() {
            if let Some(sec) = universe
                .sectors
                .iter()
                .find(|s| !s.name.is_empty() && s.name.to_lowercase() == dest_lc)
            {
                return Some((sec.id, sec.name.clone()));
            }
            if let Some(sec) = universe
                .sectors
                .iter()
                .filter(|s| !s.name.is_empty() && dest_lc.contains(&s.name.to_lowercase()))
                .max_by_key(|s| s.name.len())
            {
                return Some((sec.id, sec.name.clone()));
            }
        }
    }

    // 3. Connected neighbour names appearing in `obj.name`: exact match first,
    //    then longest non-empty substring match.
    let obj_lc = obj.name.trim().to_lowercase();
    if obj_lc.is_empty() {
        return None;
    }
    let stripped_lc = obj_lc
        .rsplit_once('→')
        .or_else(|| obj_lc.rsplit_once('⇒'))
        .or_else(|| obj_lc.rsplit_once('⇐'))
        .map(|(_, rhs)| rhs.trim())
        .unwrap_or(obj_lc.as_str());

    let mut neighbours: Vec<&Sector> = Vec::new();
    for conn in universe.connections_for(sector.id) {
        let other = if conn.from == sector.id {
            conn.to
        } else {
            conn.from
        };
        if let Some(sec) = universe.sector(other)
            && !sec.name.is_empty()
        {
            neighbours.push(sec);
        }
    }
    if let Some(sec) = neighbours
        .iter()
        .find(|s| s.name.to_lowercase() == stripped_lc || s.name.to_lowercase() == obj_lc)
    {
        return Some((sec.id, sec.name.clone()));
    }
    neighbours
        .into_iter()
        .filter(|s| obj_lc.contains(&s.name.to_lowercase()))
        .max_by_key(|s| s.name.len())
        .map(|sec| (sec.id, sec.name.clone()))
}

fn project_point(vp: Mat4, view_rect: Rect, world: Vec3, margin: f32) -> Option<Pos2> {
    let clip = vp * world.extend(1.0);
    if clip.w <= 0.0 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    if ndc.x.abs() > margin || ndc.y.abs() > margin {
        return None;
    }
    Some(Pos2::new(
        (ndc.x * 0.5 + 0.5) * view_rect.width() + view_rect.left(),
        (1.0 - (ndc.y * 0.5 + 0.5)) * view_rect.height() + view_rect.top(),
    ))
}

impl SectorView3D {
    /// Update the live snapshot and static galaxy revision counters used to
    /// invalidate the per-sector cached display table.
    pub fn set_revisions(&mut self, snapshot_revision: u64, galaxy_revision: u64) {
        self.snapshot_revision = snapshot_revision;
        self.galaxy_revision = galaxy_revision;
    }

    fn ensure_sector_cache(
        &mut self,
        sector: &Sector,
        world: Option<&World>,
        universe: &Universe,
    ) -> &CachedSectorData {
        let key = SectorCacheKey {
            sector_id: sector.id,
            snapshot_revision: self.snapshot_revision,
            galaxy_revision: self.galaxy_revision,
            has_world: world.is_some(),
            entity_count: world.map_or(0, |w| w.entities_in_sector(sector.id).len()),
        };
        let hit = self
            .cached_sector
            .as_ref()
            .is_some_and(|cached| cached.key == key);
        if !hit {
            self.cached_sector = Some(CachedSectorData::build(key, sector, world, universe));
            #[cfg(test)]
            {
                self.cache_build_count += 1;
            }
        }
        self.cached_sector.as_ref().expect("sector cache populated")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        sector: Option<&Sector>,
        camera: &mut OrbitCamera,
        selected_obj: Option<ObjectId>,
        selected_entity: Option<EntityId>,
        world: Option<&World>,
        universe: &Universe,
        settings: &mut AppSettings,
        model_preview: &mut crate::model_preview::ModelPreviewManager,
        tr: Tr,
    ) -> SectorViewResponse {
        let mut close_clicked = false;
        let mut fit_all_clicked = false;
        let mut jump_to_sector: Option<SectorId> = None;

        if let Some(s) = sector {
            self.ensure_sector_cache(s, world, universe);
        }
        let cached_sector = if sector.is_some() {
            self.cached_sector.as_ref()
        } else {
            None
        };

        let available = ui.available_rect_before_wrap();
        let header_h = 38.0;
        let header_rect =
            Rect::from_min_size(available.min, Vec2::new(available.width(), header_h));
        let view_rect = Rect::from_min_size(
            available.min + Vec2::new(0.0, header_h),
            Vec2::new(available.width(), (available.height() - header_h).max(1.0)),
        );

        let dt = ui.input(|i| i.unstable_dt).min(0.1);
        let time = ui.input(|i| i.time) as f32;

        // Smooth keyboard WASD / Arrow-key ecliptic panning (when no text box has focus)
        if !ui.ctx().egui_wants_keyboard_input() {
            let (rx, fz, fast) = ui.input(|i| {
                if i.modifiers.command || i.modifiers.ctrl || i.modifiers.alt {
                    return (0.0_f32, 0.0_f32, false);
                }
                let mut rx = 0.0_f32;
                let mut fz = 0.0_f32;
                if i.key_down(egui::Key::D) || i.key_down(egui::Key::ArrowRight) {
                    rx += 1.0;
                }
                if i.key_down(egui::Key::A) || i.key_down(egui::Key::ArrowLeft) {
                    rx -= 1.0;
                }
                if i.key_down(egui::Key::W) || i.key_down(egui::Key::ArrowUp) {
                    fz += 1.0;
                }
                if i.key_down(egui::Key::S) || i.key_down(egui::Key::ArrowDown) {
                    fz -= 1.0;
                }
                (rx, fz, i.modifiers.shift)
            });
            if rx != 0.0 || fz != 0.0 {
                camera.pan_keyboard(rx, fz, dt, fast);
                ui.ctx().request_repaint();
            }
        }

        // Smooth camera damping tick + gentle 50ms shimmer only when active portals, anomalies,
        // or unopened vaults are present AND the window has OS focus (avoids 20Hz background wakeups while playing X4).
        let has_anomalies = cached_sector.is_some_and(|c| c.has_anomalies);
        let has_active_gates =
            settings.show_3d_gates && cached_sector.is_some_and(|c| c.has_any_active_gates);
        let has_unopened_vaults =
            settings.show_3d_vaults && cached_sector.is_some_and(|c| c.has_unopened_vaults);
        if camera.tick(dt) {
            ui.ctx().request_repaint();
        } else if (has_anomalies || has_active_gates || has_unopened_vaults)
            && ui.ctx().input(|i| i.focused)
        {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }

        // ── 1. Sleek Responsive 3D Viewport Header Bar ────────────────────
        ui.painter().rect_filled(header_rect, 0.0, theme::BG_PANEL);
        ui.painter().line_segment(
            [header_rect.left_bottom(), header_rect.right_bottom()],
            Stroke::new(1.0, theme::BORDER_SUBTLE),
        );

        let vw = view_rect.width();
        let show_cluster_crumb = vw >= 620.0;
        let show_faction_pill = vw >= 520.0;
        let show_header_counts = vw >= 580.0;

        let header_inner = header_rect.shrink2(Vec2::new(12.0, 4.0));
        let mut header_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(header_inner)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let back_label = if vw < 480.0 {
            tr.sector3d_back_map
        } else {
            tr.sector3d_back_universe
        };
        if header_ui
            .add(
                egui::Button::new(
                    egui::RichText::new(back_label)
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                )
                .fill(theme::BG_WIDGET)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(6)),
            )
            .on_hover_text(tr.sector3d_back_tip)
            .clicked()
        {
            close_clicked = true;
        }

        if let Some(s) = sector {
            // Breadcrumb: Cluster › Sector (cluster hidden on narrow widths)
            if show_cluster_crumb
                && let Some(cid) = s.cluster_id
                && let Some(cl) = universe.clusters.iter().find(|c| c.id == cid)
                && !cl.name.is_empty()
                && cl.name != s.name
            {
                header_ui.label(egui::RichText::new("›").size(13.0).color(theme::TEXT_FAINT));
                header_ui.label(
                    egui::RichText::new(&cl.name)
                        .size(12.0)
                        .color(theme::TEXT_MUTED),
                );
            }
            header_ui.label(egui::RichText::new("›").size(13.0).color(theme::TEXT_FAINT));
            header_ui.add(
                egui::Label::new(
                    egui::RichText::new(&s.name)
                        .size(14.0)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                )
                .truncate(),
            );

            if show_faction_pill && let Some(fid) = s.faction {
                let f_name = crate::colors::faction_name(universe, fid, tr);
                let f_col = crate::colors::faction_color(universe, fid);
                header_ui.add_space(4.0);
                theme::pill_badge(&mut header_ui, f_name, f_col);
            }

            // Right side of header: live sector counts (on wide viewports) + close pill
            header_ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("✕").size(12.0).color(theme::TEXT_MUTED),
                        )
                        .fill(theme::BG_WIDGET)
                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(26.0, 24.0)),
                    )
                    .on_hover_text(tr.sector3d_close_tip)
                    .clicked()
                {
                    close_clicked = true;
                }

                if show_header_counts
                    && world.is_some()
                    && let Some(cache) = cached_sector
                {
                    let stations = cache.header_station_count;
                    let ships = cache.header_ship_count;
                    let vaults_closed = cache.header_vault_closed_count;
                    let vaults_opened = cache.header_vault_opened_count;
                    ui.add_space(8.0);
                    if vaults_opened > 0 {
                        theme::pill_badge(
                            ui,
                            &tr.fmt1(tr.sector3d_header_opened, vaults_opened),
                            theme::VAULT_OPENED,
                        );
                    }
                    if vaults_closed > 0 {
                        theme::pill_badge(
                            ui,
                            &format!("◆ {}", tr.plural_vaults_lower(vaults_closed)),
                            theme::VAULT_CLOSED,
                        );
                    }
                    ui.label(
                        egui::RichText::new(tr.fmt2(tr.map_sector_counts, stations, ships))
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                }
            });
        }

        // ── 2. Precompute Floating Chrome Regions & Canvas Interaction ────
        let compass_r = 34.0;
        let compass_center = Pos2::new(
            view_rect.left() + 18.0 + compass_r,
            view_rect.bottom() - 18.0 - compass_r,
        );
        let compass_rect = Rect::from_center_size(compass_center, Vec2::splat(compass_r * 2.0));

        let hud_left = view_rect.left() + 100.0;
        let hud_right = view_rect.right() - 14.0;
        let hud_avail_w = (hud_right - hud_left).max(0.0);
        let hud_two_row = hud_avail_w < 750.0;
        let hud_h = if hud_two_row { 74.0 } else { 44.0 };
        let hud_area_rect = Rect::from_min_max(
            Pos2::new(hud_left, view_rect.bottom() - 12.0 - hud_h),
            Pos2::new(hud_right, view_rect.bottom() - 12.0),
        );
        if selected_obj.is_none() && selected_entity.is_none() {
            self.last_preview_rect = None;
        }
        let prev_hud_rect = self.last_hud_rect;
        let prev_preview_rect = self.last_preview_rect;
        let in_prev_chrome = |p: Pos2| {
            compass_rect.contains(p)
                || prev_hud_rect.is_some_and(|r| r.contains(p))
                || prev_preview_rect.is_some_and(|r| r.contains(p))
        };

        let canvas_resp = ui.allocate_rect(view_rect, Sense::click_and_drag());
        let ptr_pos = ui.ctx().pointer_latest_pos();
        let ptr_in_chrome = ptr_pos.is_some_and(in_prev_chrome);

        if canvas_resp.dragged_by(egui::PointerButton::Primary) {
            let delta = canvas_resp.drag_delta();
            camera.rotate(delta.x * 0.0055, -delta.y * 0.0055);
        }
        if canvas_resp.dragged_by(egui::PointerButton::Secondary)
            || canvas_resp.dragged_by(egui::PointerButton::Middle)
        {
            let delta = canvas_resp.drag_delta();
            camera.pan_screen(delta.x, delta.y, view_rect.height());
        }
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if canvas_resp.hovered() && !ptr_in_chrome && scroll != 0.0 {
            camera.zoom(scroll * 0.015);
        }

        // ── 3. Shared Camera Matrices & Bounds ────────────────────────────
        let aspect = view_rect.width() / view_rect.height().max(1.0);
        let view = camera.view_matrix();
        let proj = camera.proj_matrix(aspect);
        let vp = proj * view;
        let vp_rev_z = camera.proj_matrix_reversed_z(aspect) * view;
        let cam_eye = camera.eye();
        let (cam_right, cam_up, cam_forward) = camera.basis();

        let (sector_center, sector_radius) = cached_sector
            .map(|c| (c.sector_center, c.sector_radius))
            .unwrap_or_else(|| content_bounds(&[]));
        camera.set_sector_radius(sector_radius);

        // Sector owning faction tint for nebula & boundary hex
        let faction_tint = cached_sector
            .map(|c| c.faction_tint)
            .unwrap_or([0.22, 0.74, 0.97]);

        // Resolve selected world position (for 3D ecliptic holo-beacon ring)
        let selected_pos = selected_obj
            .and_then(|oid| {
                sector.and_then(|s| {
                    s.static_objects
                        .iter()
                        .find(|o| o.id == oid)
                        .map(|o| o.position)
                })
            })
            .or_else(|| {
                selected_entity.and_then(|eid| world.and_then(|w| w.positions.get(&eid).copied()))
            });

        // ── 4. Hover Hit Testing (strictly excluding HUD & compass chrome)
        // Computed before GPU stem/gate upload so hovered elements illuminate on the same frame.
        let hover_pick_pos = canvas_resp.hover_pos().filter(|pos| !in_prev_chrome(*pos));
        let hovered = hover_pick_pos.and_then(|pos| {
            sector.zip(cached_sector).and_then(|(sec, cache)| {
                pick_target(
                    pos,
                    view_rect,
                    vp,
                    cam_eye,
                    cam_forward,
                    sector_radius,
                    sec,
                    cache,
                    selected_obj,
                    selected_entity,
                    settings,
                )
            })
        });

        if hovered.is_some() && !canvas_resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        // ── 5. Build GPU Stems, Foot Anchors, Landmark Halos, & Real 3D Gates ─
        let (stems, feet) = if let (Some(sec), Some(cache)) = (sector, cached_sector) {
            build_stems_and_feet(
                sec,
                cache,
                universe,
                selected_obj,
                selected_entity,
                hovered,
                cam_eye,
                camera.distance,
                view_rect.height(),
                settings,
            )
        } else {
            (Vec::new(), Vec::new())
        };
        let halos = sector
            .zip(cached_sector)
            .map(|(sec, cache)| {
                build_halos(
                    sec,
                    cache,
                    sector_radius,
                    camera.distance,
                    view_rect.height(),
                )
            })
            .unwrap_or_default();
        let (jumpgate_instances, superhighway_instances, chevron_instances, portals) = if settings
            .show_3d_gates
            && let Some(sec) = sector
        {
            build_gates_3d(
                sec,
                sector_center,
                sector_radius,
                cam_eye,
                view_rect.height(),
                selected_obj,
                hovered,
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new(), Vec::new())
        };

        let ppp = ui.ctx().pixels_per_point();
        let viewport_px = [
            (view_rect.width() * ppp).round().max(1.0) as u32,
            (view_rect.height() * ppp).round().max(1.0) as u32,
        ];

        let cb = eframe::egui_wgpu::Callback::new_paint_callback(
            view_rect,
            SceneCallback {
                params: SceneParams {
                    vp_rev_z,
                    eye: cam_eye,
                    distance: camera.distance,
                    cam_right,
                    cam_up,
                    cam_forward,
                    aspect,
                    time,
                    sector_center,
                    sector_radius,
                    faction_tint,
                    show_starfield: settings.show_3d_starfield,
                    show_grid: settings.show_3d_grid,
                    selected_pos,
                    stems,
                    feet,
                    halos,
                    jumpgate_instances,
                    superhighway_instances,
                    chevron_instances,
                    portals,
                    viewport_px,
                    view_height_px: view_rect.height(),
                },
            },
        );
        ui.painter().add(cb);

        // ── 6. Clipped 2D-Over-3D Tactical Overlays ───────────────────────
        let view_painter = ui.painter_at(view_rect);
        let hud_guard_rect = prev_hud_rect.unwrap_or(hud_area_rect);

        // Projected radar range ring distance labels (e.g. 50 km, 100 km, 200 km)
        if settings.show_3d_grid {
            draw_range_ring_labels(
                &view_painter,
                view_rect,
                vp,
                sector_center,
                sector_radius,
                compass_rect,
                hud_guard_rect,
                prev_preview_rect,
            );
        }

        // 2D Gate hover/selection reticles & anti-overlap destination pill tags
        if settings.show_3d_gates
            && let (Some(sec), Some(cache)) = (sector, cached_sector)
        {
            draw_gate_overlays_2d(
                &view_painter,
                view_rect,
                vp,
                cam_eye,
                sector_radius,
                sec,
                cache,
                selected_obj,
                hovered,
                settings.show_3d_gate_labels,
                compass_rect,
                hud_guard_rect,
                prev_preview_rect,
                tr,
            );
        }

        // Depth-sorted Stations, Ships, and Static Objects (with anomaly pulse + docked pills)
        if let (Some(sec), Some(cache)) = (sector, cached_sector) {
            draw_icons_2d(
                &view_painter,
                view_rect,
                vp,
                cam_eye,
                cam_forward,
                sec,
                cache,
                universe,
                selected_obj,
                selected_entity,
                hovered,
                settings,
                time,
            );
        }

        // Hover Tooltip Card (clamped cleanly inside view_rect, above HUD bar & clear of preview).
        // Drawn before stem altitude pills so pills can flip cleanly away from it.
        let hover_card_rect =
            if let (Some(target), Some(sec), Some(cache)) = (hovered, sector, cached_sector) {
                draw_hover_card(
                    &view_painter,
                    view_rect,
                    vp,
                    sec,
                    cache,
                    world,
                    universe,
                    target,
                    hud_guard_rect,
                    prev_preview_rect,
                    tr,
                )
            } else {
                None
            };

        // Stem-midpoint altitude callout pills for selected & hovered objects (when |Y| >= 1.0 km)
        if settings.show_3d_stems
            && let Some(sec) = sector
        {
            draw_stem_altitude_callouts(
                &view_painter,
                view_rect,
                vp,
                sec,
                world,
                selected_obj,
                selected_entity,
                hovered,
                settings,
                compass_rect,
                hud_guard_rect,
                prev_preview_rect,
                hover_card_rect,
            );
        }

        // Subtle controls hint (top-right inside 3D viewport, responsive to width)
        if vw >= 360.0 {
            let hint = if vw >= 620.0 {
                tr.sector3d_controls_wide
            } else {
                tr.sector3d_controls_compact
            };
            view_painter.text(
                Pos2::new(view_rect.right() - 12.0, view_rect.top() + 10.0),
                egui::Align2::RIGHT_TOP,
                hint,
                FontId::proportional(10.5),
                theme::with_alpha(theme::TEXT_MUTED, 165),
            );
        }

        // ── 7. Bottom-Left Interactive 3D Orientation Compass ─────────────
        let compass_resp = ui
            .interact(
                compass_rect,
                ui.scope_id().with("sector_3d_compass"),
                Sense::click_and_drag(),
            )
            .on_hover_text(tr.sector3d_compass_tip);
        if compass_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let mut chrome_interacted = compass_resp.clicked() || compass_resp.dragged();
        if compass_resp.clicked() {
            camera.animate_to_preset(std::f32::consts::PI, 1.15);
        }
        draw_orientation_compass(
            &view_painter,
            compass_center,
            compass_r,
            camera,
            compass_resp.hovered(),
        );

        // ── 8. Floating Bottom-Center 3D Tactical HUD Toolbar ─────────────
        if hud_avail_w > 220.0 {
            // Register an interactive backdrop shield on the HUD frame rect BEFORE
            // painting buttons so padding/gaps never leak clicks or drags to canvas_resp.
            if let Some(prev_r) = self.last_hud_rect {
                let bg_resp = ui.interact(
                    prev_r,
                    ui.scope_id().with("sector_3d_hud_bg"),
                    Sense::click_and_drag(),
                );
                chrome_interacted |= bg_resp.clicked() || bg_resp.dragged();
            }

            let mut hud_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(hud_area_rect)
                    .layout(egui::Layout::bottom_up(egui::Align::Center)),
            );
            let mut hud_btn_clicked = false;
            let frame_resp = theme::hud_frame().show(&mut hud_ui, |ui| {
                if hud_two_row {
                    ui.vertical_centered(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            hud_btn_clicked |=
                                draw_hud_cam_buttons(ui, camera, &mut fit_all_clicked, tr);
                            ui.separator();
                            hud_btn_clicked |= draw_hud_layer_group_a(ui, settings, tr);
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            hud_btn_clicked |= draw_hud_layer_group_b(ui, settings, tr);
                        });
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        hud_btn_clicked |=
                            draw_hud_cam_buttons(ui, camera, &mut fit_all_clicked, tr);
                        ui.separator();
                        hud_btn_clicked |= draw_hud_layer_group_a(ui, settings, tr);
                        hud_btn_clicked |= draw_hud_layer_group_b(ui, settings, tr);
                    });
                }
            });
            chrome_interacted |= hud_btn_clicked;
            self.last_hud_rect = Some(frame_resp.response.rect);
        } else {
            self.last_hud_rect = None;
        }

        // ── 8b. Floating Top-Left 3D Selected Object Model Preview Card ───
        if settings.show_3d_model_preview && (selected_obj.is_some() || selected_entity.is_some()) {
            // Register an interactive backdrop shield on the previous preview card
            // rect (above canvas_resp, below the Order::Middle Area) so clicks or
            // drags on the card's frame margin or header never leak to the 3D canvas.
            if let Some(prev_pr) = prev_preview_rect {
                let bg_resp = ui.interact(
                    prev_pr,
                    ui.scope_id().with("sector_3d_preview_bg"),
                    Sense::click_and_drag(),
                );
                chrome_interacted |= bg_resp.clicked() || bg_resp.dragged();
            }

            let preview_resp = crate::ui::model_preview_card::show(
                ui.ctx(),
                view_rect,
                sector,
                world,
                universe,
                selected_obj,
                selected_entity,
                model_preview,
                tr,
            );
            self.last_preview_rect = preview_resp.rect;
            chrome_interacted |= preview_resp.interacted;
        } else {
            model_preview.clear_selection();
            self.last_preview_rect = None;
        }

        // ── 9. Finalize Canvas Click & Double-Click (strictly after chrome) ─
        let in_chrome_now = |p: Pos2| {
            compass_rect.contains(p)
                || self.last_hud_rect.is_some_and(|r| r.contains(p))
                || self.last_preview_rect.is_some_and(|r| r.contains(p))
        };
        let pick_at = |pos: Pos2, sec: &Sector, cache: &CachedSectorData| {
            if hover_pick_pos == Some(pos) {
                hovered
            } else {
                pick_target(
                    pos,
                    view_rect,
                    vp,
                    cam_eye,
                    cam_forward,
                    sector_radius,
                    sec,
                    cache,
                    selected_obj,
                    selected_entity,
                    settings,
                )
            }
        };
        let mut clicked: Option<ClickedTarget> = None;
        let mut clicked_empty = false;
        if !chrome_interacted {
            if canvas_resp.double_clicked()
                && let (Some(pos), Some(sec), Some(cache)) =
                    (canvas_resp.interact_pointer_pos(), sector, cached_sector)
                && !in_chrome_now(pos)
            {
                match pick_at(pos, sec, cache) {
                    Some(ClickedTarget::Static(oid)) => {
                        if let Some(obj) = sec.static_objects.iter().find(|o| o.id == oid)
                            && matches!(
                                obj.kind,
                                StaticObjectKind::Gate | StaticObjectKind::Highway
                            )
                            && !is_gate_inactive(obj)
                            && let Some(&(dest_id, _)) = cache.gate_destinations.get(&oid)
                        {
                            jump_to_sector = Some(dest_id);
                        }
                    }
                    None => {
                        // Double-clicking empty space smoothly frames the entire sector
                        fit_all_clicked = true;
                    }
                    Some(ClickedTarget::Entity(_)) => {}
                }
            } else if canvas_resp.clicked()
                && let (Some(pos), Some(sec), Some(cache)) =
                    (canvas_resp.interact_pointer_pos(), sector, cached_sector)
                && !in_chrome_now(pos)
            {
                clicked = pick_at(pos, sec, cache);
                if clicked.is_none() {
                    clicked_empty = true;
                }
            }
        }

        SectorViewResponse {
            close_clicked,
            clicked,
            clicked_empty,
            jump_to_sector,
            fit_all_clicked,
        }
    }
}

/// Format a radar range ring distance in km cleanly (e.g. `50 km`, `12.5 km`).
fn format_ring_km(km: f32) -> String {
    if (km - km.round()).abs() < 0.05 {
        format!("{} km", km.round() as i64)
    } else {
        format!("{km:.1} km")
    }
}

/// Project crisp distance labels (e.g. `50 km`, `100 km`, `200 km`) onto the
/// 3D ecliptic radar range rings along the North (+Z) axis, falling back to
/// East (+X) when offscreen or colliding with HUD/compass chrome.
#[allow(clippy::too_many_arguments)]
fn draw_range_ring_labels(
    painter: &egui::Painter,
    view_rect: Rect,
    vp: Mat4,
    sector_center: Vec3,
    sector_radius: f32,
    compass_rect: Rect,
    hud_rect: Rect,
    preview_rect: Option<Rect>,
) {
    let radii = radar_ring_radii(sector_radius);
    let safe_rect = view_rect.shrink(10.0);
    let mut placed: Vec<Rect> = vec![compass_rect.expand(6.0), hud_rect.expand(6.0)];
    if let Some(pr) = preview_rect {
        placed.push(pr.expand(6.0));
    }
    let font = FontId::monospace(9.5);
    let text_col = theme::with_alpha(
        theme::lerp_color(theme::TEXT_MUTED, theme::ACCENT, 0.50),
        220,
    );
    let bg_col = theme::with_alpha(theme::BG_VOID, 185);
    let border_col = theme::with_alpha(theme::ACCENT, 65);

    for r in radii {
        let label = format_ring_km(r);
        let galley = painter.layout_no_wrap(label, font.clone(), text_col);
        let sz = galley.rect.size() + Vec2::new(8.0, 3.0);

        // Prefer North (+Z) ring crossing, fall back to East (+X)
        let candidates = [
            sector_center + Vec3::new(0.0, 0.0, r),
            sector_center + Vec3::new(r, 0.0, 0.0),
        ];
        for world_pt in candidates {
            let Some(sp) = project_point(vp, view_rect, world_pt, 1.0) else {
                continue;
            };
            let pill_rect = Rect::from_center_size(sp + Vec2::new(0.0, -1.0), sz);
            if !safe_rect.contains_rect(pill_rect) {
                continue;
            }
            if placed.iter().any(|p| p.expand(3.0).intersects(pill_rect)) {
                continue;
            }
            painter.rect_filled(pill_rect, CornerRadius::same(4), bg_col);
            painter.rect_stroke(
                pill_rect,
                CornerRadius::same(4),
                Stroke::new(0.8, border_col),
                egui::StrokeKind::Inside,
            );
            painter.galley(pill_rect.min + Vec2::new(4.0, 1.5), galley, text_col);
            placed.push(pill_rect);
            break;
        }
    }

    // Subtle North cardinal marker just outside the sector hex on +Z
    let north_pt = sector_center + Vec3::new(0.0, 0.0, sector_radius.max(40.0) * 1.24);
    if let Some(sp) = project_point(vp, view_rect, north_pt, 1.0) {
        let n_rect = Rect::from_center_size(sp, Vec2::new(16.0, 14.0));
        if safe_rect.contains_rect(n_rect) && !placed.iter().any(|p| p.intersects(n_rect)) {
            painter.text(
                sp,
                egui::Align2::CENTER_CENTER,
                "N",
                FontId::monospace(10.0),
                theme::with_alpha(theme::ACCENT, 210),
            );
        }
    }
}

/// Build GPU instanced 3D ecliptic landmark halos:
/// - Soft translucent volumetric mineral/gas aura discs around `ResourceZone`s
/// - Pulsing violet energy rings around `Anomaly` objects
///
/// Scales cleanly with both `sector_radius` and `world_per_px` (no tight
/// 56/26 km ceiling) so halos remain visible at 2,000+ km overview distances.
fn build_halos(
    sector: &Sector,
    cached: &CachedSectorData,
    sector_radius: f32,
    cam_distance: f32,
    view_height_px: f32,
) -> Vec<HaloInstance> {
    let mut halos = Vec::with_capacity(sector.static_objects.len());
    let fov_factor = 2.0 * 30.0_f32.to_radians().tan();
    let world_per_px = cam_distance.max(10.0) * fov_factor / view_height_px.max(300.0);
    let res_radius = (sector_radius * 0.145).max(26.0 * world_per_px).max(14.0);
    let anom_radius = (sector_radius * 0.075).max(14.0 * world_per_px).max(7.0);

    for (idx, obj) in sector.static_objects.iter().enumerate() {
        let phase = (idx as f32 * 0.37) % 1.0;
        match obj.kind {
            StaticObjectKind::ResourceZone => {
                let col = cached
                    .resource_halo_colors
                    .get(&obj.id)
                    .copied()
                    .unwrap_or([0.92, 0.68, 0.28]);
                halos.push(HaloInstance {
                    pos: [obj.position.x, 0.0, obj.position.z],
                    radius: res_radius,
                    color: [col[0], col[1], col[2], 0.30],
                    kind: 0.0,
                    phase,
                    _pad: [0.0; 2],
                });
            }
            StaticObjectKind::Anomaly => {
                // Main pulsing violet energy rings centered on the anomaly
                halos.push(HaloInstance {
                    pos: [obj.position.x, obj.position.y, obj.position.z],
                    radius: anom_radius,
                    color: [0.66, 0.52, 0.97, 0.78],
                    kind: 1.0,
                    phase,
                    _pad: [0.0; 2],
                });
                // Subtle ecliptic shadow echo if elevated off the XZ plane
                if obj.position.y.abs() > 2.0 {
                    halos.push(HaloInstance {
                        pos: [obj.position.x, 0.0, obj.position.z],
                        radius: anom_radius * 0.72,
                        color: [0.66, 0.52, 0.97, 0.34],
                        kind: 1.0,
                        phase: (phase + 0.25) % 1.0,
                        _pad: [0.0; 2],
                    });
                }
            }
            _ => {}
        }
    }
    halos
}

/// Map a canonical lowercase ware ID / macro token to a subtle resource aura RGB tint.
fn tint_for_ware_id(ware_id_lc: &str) -> Option<[f32; 3]> {
    if ware_id_lc.contains("helium")
        || ware_id_lc.contains("hydrogen")
        || ware_id_lc.contains("methane")
        || ware_id_lc.contains("gas")
        || ware_id_lc.contains("nebula")
    {
        Some([0.20, 0.82, 0.72]) // soft emerald-teal gas cloud
    } else if ware_id_lc.contains("ice") || ware_id_lc.contains("water") {
        Some([0.36, 0.80, 0.98]) // glacial cyan ice field
    } else if ware_id_lc.contains("nividium") {
        Some([0.80, 0.64, 0.98]) // luminous crystalline violet
    } else if ware_id_lc.contains("ore")
        || ware_id_lc.contains("silicon")
        || ware_id_lc.contains("scrap")
        || ware_id_lc.contains("asteroid")
    {
        Some([0.92, 0.68, 0.28]) // warm amber-copper ore/silicon belt
    } else {
        None
    }
}

/// Choose a subtle, atmospheric mineral/gas tint for a `ResourceZone` aura
/// using canonical ware IDs (`"Ware"` / `"Resource"` / `"Macro"` details and
/// `Universe.sector_resources`) rather than locale-dependent English display text.
pub(crate) fn classify_resource_halo_color(
    obj: &StaticObject,
    sector_resources: Option<&[map_domain::resources::SectorResource]>,
) -> [f32; 3] {
    // 1. Canonical ware / resource / macro detail IDs on the object itself.
    for (k, v) in &obj.details {
        if (k.eq_ignore_ascii_case("ware")
            || k.eq_ignore_ascii_case("resource")
            || k.eq_ignore_ascii_case("macro"))
            && let Some(col) = tint_for_ware_id(&v.to_ascii_lowercase())
        {
            return col;
        }
    }
    // 2. Dominant canonical ware ID from `Universe.sector_resources` (locale-independent).
    if let Some(resources) = sector_resources
        && let Some(dom) = resources.iter().max_by_key(|r| (r.tier, r.amount))
        && let Some(col) = tint_for_ware_id(&dom.ware.to_ascii_lowercase())
    {
        return col;
    }
    // 3. Final fallback for synthetic fixtures with no details/resources.
    if let Some(col) = tint_for_ware_id(&obj.name.to_ascii_lowercase()) {
        return col;
    }
    [0.92, 0.68, 0.28]
}

fn draw_hud_cam_buttons(
    ui: &mut egui::Ui,
    camera: &mut OrbitCamera,
    fit_all_clicked: &mut bool,
    tr: Tr,
) -> bool {
    let mut clicked = false;
    if hud_btn(ui, tr.map_fit, false)
        .on_hover_text(tr.sector3d_hud_fit_tip)
        .clicked()
    {
        *fit_all_clicked = true;
        clicked = true;
    }
    if hud_btn(ui, tr.sector3d_hud_top, false)
        .on_hover_text(tr.sector3d_hud_top_tip)
        .clicked()
    {
        camera.animate_top_down();
        clicked = true;
    }
    if hud_btn(ui, tr.sector3d_hud_iso, false)
        .on_hover_text(tr.sector3d_hud_iso_tip)
        .clicked()
    {
        camera.animate_isometric();
        clicked = true;
    }
    clicked
}

fn draw_hud_layer_group_a(ui: &mut egui::Ui, settings: &mut AppSettings, tr: Tr) -> bool {
    let mut clicked = false;
    if hud_btn(ui, tr.sector3d_hud_grid, settings.show_3d_grid)
        .on_hover_text(tr.sector3d_hud_grid_tip)
        .clicked()
    {
        settings.show_3d_grid = !settings.show_3d_grid;
        clicked = true;
    }
    if hud_btn(ui, tr.sector3d_hud_stems, settings.show_3d_stems)
        .on_hover_text(tr.sector3d_hud_stems_tip)
        .clicked()
    {
        settings.show_3d_stems = !settings.show_3d_stems;
        clicked = true;
    }
    if hud_btn(ui, tr.sector3d_hud_gates, settings.show_3d_gates)
        .on_hover_text(tr.sector3d_hud_gates_tip)
        .clicked()
    {
        settings.show_3d_gates = !settings.show_3d_gates;
        clicked = true;
    }
    clicked
}

fn draw_hud_layer_group_b(ui: &mut egui::Ui, settings: &mut AppSettings, tr: Tr) -> bool {
    let mut clicked = false;
    if hud_btn(ui, tr.sector3d_hud_labels, settings.show_3d_gate_labels)
        .on_hover_text(tr.sector3d_hud_labels_tip)
        .clicked()
    {
        settings.show_3d_gate_labels = !settings.show_3d_gate_labels;
        clicked = true;
    }
    if hud_btn(ui, tr.sector3d_hud_stations, settings.show_3d_stations)
        .on_hover_text(tr.sector3d_hud_stations_tip)
        .clicked()
    {
        settings.show_3d_stations = !settings.show_3d_stations;
        clicked = true;
    }
    if hud_btn(ui, tr.sector3d_hud_ships, settings.show_3d_ships)
        .on_hover_text(tr.sector3d_hud_ships_tip)
        .clicked()
    {
        settings.show_3d_ships = !settings.show_3d_ships;
        clicked = true;
    }
    if hud_btn(ui, tr.sector3d_hud_wrecks, settings.show_3d_wrecks)
        .on_hover_text(tr.sector3d_hud_wrecks_tip)
        .clicked()
    {
        settings.show_3d_wrecks = !settings.show_3d_wrecks;
        clicked = true;
    }
    if hud_btn(ui, tr.sector3d_hud_vaults, settings.show_3d_vaults)
        .on_hover_text(tr.sector3d_hud_vaults_tip)
        .clicked()
    {
        settings.show_3d_vaults = !settings.show_3d_vaults;
        clicked = true;
    }
    if hud_btn(ui, tr.sector3d_hud_satellites, settings.show_3d_satellites)
        .on_hover_text(tr.sector3d_hud_satellites_tip)
        .clicked()
    {
        settings.show_3d_satellites = !settings.show_3d_satellites;
        clicked = true;
    }
    clicked
}

/// Centralized 3D visibility filter for live savegame entities so stations,
/// ships, vaults, satellites, and wrecks respect independent HUD layer toggles.
fn is_live_entity_visible(kind: &LiveObjectKind, is_wreck: bool, settings: &AppSettings) -> bool {
    if is_wreck && !settings.show_3d_wrecks {
        return false;
    }
    match kind {
        LiveObjectKind::Station => settings.show_3d_stations,
        LiveObjectKind::Vault => settings.show_3d_vaults,
        LiveObjectKind::Satellite => settings.show_3d_satellites,
        _ => settings.show_3d_ships,
    }
}

fn hud_btn(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    let (fill, stroke, text_col) = if active {
        (theme::ACCENT_SOFT, theme::ACCENT, theme::ACCENT)
    } else {
        (
            theme::BG_WIDGET,
            theme::BORDER_SUBTLE,
            theme::TEXT_SECONDARY,
        )
    };
    ui.add(
        egui::Button::new(egui::RichText::new(label).size(11.0).color(text_col))
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .corner_radius(CornerRadius::same(5))
            .min_size(Vec2::new(0.0, 22.0)),
    )
}

/// Build GPU volumetric camera-facing elevation ribbon beams and upgraded
/// ecliptic foot anchors so vertical `+Y` / `-Y` placement and object tier
/// are immediately readable at any zoom level.
#[allow(clippy::too_many_arguments)]
fn build_stems_and_feet(
    sector: &Sector,
    cached: &CachedSectorData,
    universe: &Universe,
    selected_obj: Option<ObjectId>,
    selected_entity: Option<EntityId>,
    hovered: Option<ClickedTarget>,
    cam_eye: Vec3,
    cam_distance: f32,
    view_height_px: f32,
    settings: &AppSettings,
) -> (Vec<StemInstance>, Vec<FootInstance>) {
    if !settings.show_3d_stems {
        return (Vec::new(), Vec::new());
    }
    let est = sector.static_objects.len() + cached.live_entities.len();
    let mut stems = Vec::with_capacity(est);
    let mut feet = Vec::with_capacity(est);

    let fov_factor = 2.0 * 30.0_f32.to_radians().tan();
    let safe_vh = view_height_px.max(300.0);
    // Scale-adaptive foot anchor radii via `world_per_px` so markers remain
    // clearly legible across 2,000+ km modded sectors (no tight 8.0/5.2 km cap).
    let base_world_per_px = cam_distance.max(4.0) * fov_factor / safe_vh;
    let foot_r_major = (6.5 * base_world_per_px).max(0.55);
    let foot_r_minor = (4.3 * base_world_per_px).max(0.35);

    #[allow(clippy::too_many_arguments)]
    let mut push_stem_and_foot = |pos: Vec3,
                                  col: Color32,
                                  stem_style: f32,
                                  is_major_foot: bool,
                                  is_sel: bool,
                                  is_hov: bool,
                                  mut alpha_top: f32,
                                  mut alpha_bot: f32,
                                  mut foot_r: f32,
                                  mut half_w_px: f32| {
        if !is_sel && !is_hov && pos.y.abs() < 0.35 {
            return;
        }
        let col = if is_hov && !is_sel {
            alpha_top = alpha_top.max(0.86);
            alpha_bot = alpha_bot.max(0.42);
            half_w_px += 0.55;
            foot_r *= 1.18;
            theme::lerp_color(col, Color32::WHITE, 0.25)
        } else {
            col
        };
        let rgb = [
            col.r() as f32 / 255.0,
            col.g() as f32 / 255.0,
            col.b() as f32 / 255.0,
        ];
        if pos.y.abs() >= 0.15 {
            let stem_mid = Vec3::new(pos.x, pos.y * 0.5, pos.z);
            let dist_to_mid = (stem_mid - cam_eye).length().max(4.0);
            let persp_scale = (cam_distance / dist_to_mid).clamp(0.70, 1.35).powf(0.35);
            let world_per_px = dist_to_mid * fov_factor / safe_vh;
            let width = (half_w_px * world_per_px * persp_scale).max(0.04);

            stems.push(StemInstance {
                top_pos: [pos.x, pos.y, pos.z],
                width,
                bot_pos: [pos.x, 0.0, pos.z],
                style: stem_style,
                color: [rgb[0], rgb[1], rgb[2], 1.0],
                alpha_top,
                alpha_bot,
                elevation_km: pos.y,
                _pad: 0.0,
            });
        }

        let foot_style = if pos.y < 0.0 {
            if is_sel {
                -3.0
            } else if is_major_foot {
                -2.0
            } else {
                -1.0
            }
        } else if is_sel {
            2.0
        } else if is_major_foot {
            1.0
        } else {
            0.0
        };

        feet.push(FootInstance {
            pos: [pos.x, 0.0, pos.z],
            radius: foot_r,
            color: [rgb[0], rgb[1], rgb[2], alpha_top.max(0.52)],
            style: foot_style,
            _pad: [0.0; 3],
        });
    };

    // Static objects (gates, highways, anomalies, resource zones, static stations)
    for obj in &sector.static_objects {
        let is_gate = matches!(obj.kind, StaticObjectKind::Gate | StaticObjectKind::Highway);
        if is_gate && !settings.show_3d_gates {
            continue;
        }
        let is_sel = selected_obj == Some(obj.id);
        let is_hov = hovered == Some(ClickedTarget::Static(obj.id));
        let is_inactive_gate = is_gate && is_gate_inactive(obj);
        let is_static_station = matches!(obj.kind, StaticObjectKind::Station);
        let is_anomaly = matches!(obj.kind, StaticObjectKind::Anomaly);

        let col = if is_sel {
            theme::SELECTION
        } else if is_inactive_gate {
            theme::WRECK_SLATE
        } else if matches!(obj.kind, StaticObjectKind::Highway) {
            theme::GATE_GREEN
        } else if matches!(obj.kind, StaticObjectKind::Gate) {
            theme::GATE_BLUE
        } else if is_anomaly {
            Color32::from_rgb(168, 132, 248)
        } else if let Some(fid) = obj.faction {
            crate::colors::faction_color(universe, fid)
        } else {
            theme::TEXT_MUTED
        };

        let (style, is_major, a_top, a_bot, fr, half_w_px) = if is_sel {
            (3.0, true, 0.92, 0.50, foot_r_major * 1.15, 2.35)
        } else if is_inactive_gate {
            (1.0, false, 0.50, 0.20, foot_r_minor * 1.12, 1.45)
        } else if is_gate || is_static_station {
            (2.0, true, 0.78, 0.36, foot_r_major, 2.1)
        } else if is_anomaly {
            (1.0, false, 0.64, 0.24, foot_r_minor * 1.18, 1.55)
        } else {
            (0.0, false, 0.44, 0.16, foot_r_minor * 0.88, 1.15)
        };

        push_stem_and_foot(
            obj.position,
            col,
            style,
            is_major,
            is_sel,
            is_hov,
            a_top,
            a_bot,
            fr,
            half_w_px,
        );
    }

    // Live entities (iterated directly from the pre-classified cache)
    for ent in &cached.live_entities {
        if !is_live_entity_visible(&ent.kind, ent.is_wreck, settings) {
            continue;
        }
        let is_station = matches!(ent.kind, LiveObjectKind::Station);
        let is_closed_vault = ent.icon == IconId::VaultClosed;
        let is_sel = selected_entity == Some(ent.id);
        let is_hov = hovered == Some(ClickedTarget::Entity(ent.id));
        let col = if is_sel {
            theme::SELECTION
        } else if ent.is_wreck {
            theme::WRECK_SLATE
        } else {
            ent.color
        };

        let (style, is_major, a_top, a_bot, fr, half_w_px) = if is_sel {
            (3.0, true, 0.92, 0.50, foot_r_major * 1.15, 2.35)
        } else if is_station || is_closed_vault {
            (2.0, true, 0.78, 0.36, foot_r_major, 2.1)
        } else if !ent.is_wreck && ent.icon == IconId::XlCombat {
            (1.0, false, 0.68, 0.26, foot_r_minor * 1.24, 1.75)
        } else if !ent.is_wreck
            && matches!(
                ent.kind,
                LiveObjectKind::ShipExtraLarge | LiveObjectKind::ShipLarge
            )
        {
            (1.0, false, 0.64, 0.24, foot_r_minor * 1.18, 1.55)
        } else if ent.icon.super_category() == SuperCategory::Deployable {
            (0.0, false, 0.36, 0.14, foot_r_minor * 0.78, 1.0)
        } else {
            (0.0, false, 0.44, 0.16, foot_r_minor * 0.88, 1.15)
        };

        push_stem_and_foot(
            ent.pos, col, style, is_major, is_sel, is_hov, a_top, a_bot, fr, half_w_px,
        );
    }

    // Layer minor stems beneath major stations/gates and render selected target cleanly on top.
    stems.sort_by(|a, b| {
        a.style
            .partial_cmp(&b.style)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    feet.sort_by(|a, b| {
        a.style
            .abs()
            .partial_cmp(&b.style.abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    (stems, feet)
}

/// Format a crisp altitude callout string for an elevated stem (`|y| >= 1.0 km`).
fn format_altitude_callout(y_km: f32) -> String {
    if y_km >= 0.0 {
        format!("▲ +{y_km:.1} km")
    } else {
        format!("▼ {y_km:.1} km")
    }
}

/// Resolve the 3D world position for a selected or hovered target if it is
/// currently visible under `settings`.
fn resolve_visible_target_pos(
    target: ClickedTarget,
    sector: &Sector,
    world: Option<&World>,
    settings: &AppSettings,
) -> Option<Vec3> {
    match target {
        ClickedTarget::Static(oid) => {
            let obj = sector.static_objects.iter().find(|o| o.id == oid)?;
            let is_gate = matches!(obj.kind, StaticObjectKind::Gate | StaticObjectKind::Highway);
            if is_gate && !settings.show_3d_gates {
                return None;
            }
            Some(obj.position)
        }
        ClickedTarget::Entity(eid) => {
            let w = world?;
            if w.parent_of(eid).is_some() {
                return None;
            }
            let kind = w.kinds.get(&eid)?;
            let is_wreck = w.wreck_entities.contains(&eid);
            if !is_live_entity_visible(kind, is_wreck, settings) {
                return None;
            }
            w.positions.get(&eid).copied()
        }
    }
}

/// Project sleek micro altitude callout pills (`▲ +26.0 km` / `▼ -14.2 km`)
/// beside the stem midpoints of the selected and hovered objects when
/// `|pos.y| >= 1.0 km`.
#[allow(clippy::too_many_arguments)]
fn draw_stem_altitude_callouts(
    painter: &egui::Painter,
    view_rect: Rect,
    vp: Mat4,
    sector: &Sector,
    world: Option<&World>,
    selected_obj: Option<ObjectId>,
    selected_entity: Option<EntityId>,
    hovered: Option<ClickedTarget>,
    settings: &AppSettings,
    compass_rect: Rect,
    hud_guard_rect: Rect,
    preview_guard_rect: Option<Rect>,
    hover_card_rect: Option<Rect>,
) {
    let selected_target = selected_obj
        .map(ClickedTarget::Static)
        .or_else(|| selected_entity.map(ClickedTarget::Entity));

    let mut targets: Vec<(ClickedTarget, bool)> = Vec::with_capacity(2);
    if let Some(sel) = selected_target {
        targets.push((sel, true));
    }
    if let Some(hov) = hovered
        && Some(hov) != selected_target
    {
        targets.push((hov, false));
    }
    if targets.is_empty() {
        return;
    }

    let safe_rect = view_rect.shrink(8.0);
    let mut occupied: Vec<Rect> = vec![compass_rect.expand(6.0), hud_guard_rect.expand(6.0)];
    if let Some(pr) = preview_guard_rect {
        occupied.push(pr.expand(6.0));
    }
    if let Some(hc) = hover_card_rect {
        occupied.push(hc.expand(6.0));
    }
    let font = FontId::monospace(9.5);
    let bg_col = theme::with_alpha(theme::BG_VOID, 232);

    for (target, is_selected) in targets {
        let Some(pos) = resolve_visible_target_pos(target, sector, world, settings) else {
            continue;
        };
        if pos.y.abs() < 1.0 {
            continue;
        }
        let mid_world = Vec3::new(pos.x, pos.y * 0.5, pos.z);
        let Some(s_mid) = project_point(vp, view_rect, mid_world, 1.05) else {
            continue;
        };

        // Measure projected stem height so near-top-down views offset slightly wider past the icon
        let stem_px = project_point(vp, view_rect, pos, 1.4)
            .zip(project_point(
                vp,
                view_rect,
                Vec3::new(pos.x, 0.0, pos.z),
                1.4,
            ))
            .map(|(t, b)| t.distance(b))
            .unwrap_or(20.0);
        let offset_x = if stem_px < 10.0 { 16.0 } else { 11.0 };

        let is_above = pos.y >= 0.0;
        let (text_col, border_col) = if is_above {
            if is_selected {
                (theme::SELECTION, theme::with_alpha(theme::SELECTION, 185))
            } else {
                (theme::ACCENT, theme::with_alpha(theme::ACCENT, 175))
            }
        } else {
            // Cool indigo-cyan palette for objects below the ecliptic plane
            let cool = if is_selected {
                Color32::from_rgb(154, 184, 255)
            } else {
                Color32::from_rgb(132, 168, 252)
            };
            (
                cool,
                theme::with_alpha(cool, if is_selected { 205 } else { 165 }),
            )
        };

        let label = format_altitude_callout(pos.y);
        let galley = painter.layout_no_wrap(label, font.clone(), text_col);
        let sz = galley.rect.size() + Vec2::new(10.0, 4.0);

        let right_cand =
            Rect::from_min_size(Pos2::new(s_mid.x + offset_x, s_mid.y - sz.y * 0.5), sz);
        let left_cand = Rect::from_min_size(
            Pos2::new(s_mid.x - offset_x - sz.x, s_mid.y - sz.y * 0.5),
            sz,
        );

        let fits = |r: Rect| {
            safe_rect.contains_rect(r) && !occupied.iter().any(|o| o.expand(3.0).intersects(r))
        };

        let (pill_rect, on_right) = if fits(right_cand) {
            (right_cand, true)
        } else if fits(left_cand) {
            (left_cand, false)
        } else {
            // Clamp preferred side inside safe_rect
            let use_right = s_mid.x + offset_x + sz.x <= safe_rect.right();
            let base = if use_right { right_cand } else { left_cand };
            let max_x = (safe_rect.right() - sz.x).max(safe_rect.left());
            let max_y = (safe_rect.bottom() - sz.y).max(safe_rect.top());
            let clamped = Rect::from_min_size(
                Pos2::new(
                    base.left().clamp(safe_rect.left(), max_x),
                    base.top().clamp(safe_rect.top(), max_y),
                ),
                sz,
            );
            if occupied.iter().any(|o| o.intersects(clamped)) {
                continue;
            }
            (clamped, use_right)
        };

        // Crisp hairline connector tick between the volumetric stem and the callout pill
        let (tick_a, tick_b) = if on_right {
            (
                Pos2::new(s_mid.x + 3.0, pill_rect.center().y),
                Pos2::new(pill_rect.left(), pill_rect.center().y),
            )
        } else {
            (
                Pos2::new(s_mid.x - 3.0, pill_rect.center().y),
                Pos2::new(pill_rect.right(), pill_rect.center().y),
            )
        };
        if (tick_b.x - tick_a.x).abs() >= 2.0 {
            painter.line_segment([tick_a, tick_b], Stroke::new(1.0, border_col));
        }

        // Subtle drop shadow + obsidian pill surface + luminous hairline border
        painter.rect_filled(
            pill_rect.translate(Vec2::new(0.0, 1.5)),
            CornerRadius::same(4),
            Color32::from_rgba_unmultiplied(0, 0, 0, 110),
        );
        painter.rect_filled(pill_rect, CornerRadius::same(4), bg_col);
        painter.rect_stroke(
            pill_rect,
            CornerRadius::same(4),
            Stroke::new(if is_selected { 1.1 } else { 0.9 }, border_col),
            egui::StrokeKind::Inside,
        );
        painter.galley(pill_rect.min + Vec2::new(5.0, 2.0), galley, text_col);
        occupied.push(pill_rect);
    }
}

struct ProjectedIcon {
    screen: Pos2,
    cam_depth: f32,
    icon: IconId,
    color: Color32,
    selected: bool,
    hovered: bool,
    wreck: bool,
    docked_count: usize,
}

#[allow(clippy::too_many_arguments)]
fn draw_icons_2d(
    painter: &egui::Painter,
    view_rect: Rect,
    vp: Mat4,
    cam_eye: Vec3,
    cam_forward: Vec3,
    sector: &Sector,
    cached: &CachedSectorData,
    universe: &Universe,
    selected_obj: Option<ObjectId>,
    selected_entity: Option<EntityId>,
    hovered: Option<ClickedTarget>,
    settings: &AppSettings,
    time: f32,
) {
    let mut normal_deployables: Vec<ProjectedIcon> = Vec::new();
    let mut normal_ships: Vec<ProjectedIcon> = Vec::with_capacity(cached.live_entities.len());
    let mut normal_statics: Vec<ProjectedIcon> = Vec::with_capacity(sector.static_objects.len());
    let mut normal_stations: Vec<ProjectedIcon> =
        Vec::with_capacity(cached.header_station_count + 4);
    let mut normal_vaults_opened: Vec<ProjectedIcon> =
        Vec::with_capacity(cached.header_vault_opened_count);
    let mut normal_vaults_closed: Vec<ProjectedIcon> =
        Vec::with_capacity(cached.header_vault_closed_count);
    let mut hovered_items: Vec<ProjectedIcon> = Vec::with_capacity(2);
    let mut selected_items: Vec<ProjectedIcon> = Vec::with_capacity(2);

    let mut push_item = |item: ProjectedIcon| {
        if item.selected {
            selected_items.push(item);
        } else if item.hovered {
            hovered_items.push(item);
        } else if item.icon == IconId::VaultClosed {
            normal_vaults_closed.push(item);
        } else if item.icon == IconId::VaultOpened {
            normal_vaults_opened.push(item);
        } else {
            match item.icon.super_category() {
                SuperCategory::Deployable => normal_deployables.push(item),
                SuperCategory::Ship => normal_ships.push(item),
                SuperCategory::Static => normal_statics.push(item),
                SuperCategory::Station => normal_stations.push(item),
            }
        }
    };

    // Static objects (anomalies, resource zones, static stations)
    for obj in &sector.static_objects {
        let Some(icon) = classify_static(&obj.kind) else {
            continue;
        };
        let Some(screen) = project_point(vp, view_rect, obj.position, 1.35) else {
            continue;
        };
        let cam_depth = (obj.position - cam_eye).dot(cam_forward);
        let color = obj
            .faction
            .map(|f| crate::colors::faction_color(universe, f))
            .unwrap_or(theme::TEXT_MUTED);
        push_item(ProjectedIcon {
            screen,
            cam_depth,
            icon,
            color,
            selected: selected_obj == Some(obj.id),
            hovered: hovered == Some(ClickedTarget::Static(obj.id)),
            wreck: false,
            docked_count: 0,
        });
    }

    // Live entities (pre-classified top-level cache; settings applied cheaply here)
    for ent in &cached.live_entities {
        if !is_live_entity_visible(&ent.kind, ent.is_wreck, settings) {
            continue;
        }
        let Some(screen) = project_point(vp, view_rect, ent.pos, 1.35) else {
            continue;
        };
        let cam_depth = (ent.pos - cam_eye).dot(cam_forward);
        push_item(ProjectedIcon {
            screen,
            cam_depth,
            icon: ent.icon,
            color: ent.color,
            selected: selected_entity == Some(ent.id),
            hovered: hovered == Some(ClickedTarget::Entity(ent.id)),
            wreck: ent.is_wreck,
            docked_count: ent.docked_count,
        });
    }

    let sort_far_to_near = |list: &mut [ProjectedIcon]| {
        list.sort_by(|a, b| {
            b.cam_depth
                .partial_cmp(&a.cam_depth)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    };
    let ship_draw_tier = |icon: IconId| -> u8 {
        match icon {
            IconId::XlCombat => 2,
            IconId::XlNonCombat | IconId::LargeCombat | IconId::LargeNonCombat => 1,
            _ => 0,
        }
    };
    sort_far_to_near(&mut normal_deployables);
    normal_ships.sort_by(|a, b| {
        ship_draw_tier(a.icon)
            .cmp(&ship_draw_tier(b.icon))
            .then_with(|| {
                b.cam_depth
                    .partial_cmp(&a.cam_depth)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    sort_far_to_near(&mut normal_statics);
    sort_far_to_near(&mut normal_stations);
    sort_far_to_near(&mut normal_vaults_opened);
    sort_far_to_near(&mut normal_vaults_closed);
    sort_far_to_near(&mut hovered_items);
    sort_far_to_near(&mut selected_items);

    // 1. Batched normal deployables (Satellite, Turret, Drone) beneath ships
    //    so dense laser-tower rings & drone swarms never obscure ships/stations.
    if !normal_deployables.is_empty() {
        let mut dep_fill_mesh = egui::Mesh::default();
        dep_fill_mesh
            .vertices
            .reserve(normal_deployables.len() * 32);
        dep_fill_mesh.indices.reserve(normal_deployables.len() * 72);
        for item in &normal_deployables {
            let half = icons::icon_half_extent(item.icon, false, false);
            icons::append_ship_fills(
                &mut dep_fill_mesh,
                item.icon,
                item.screen,
                half,
                item.color,
                item.wreck,
            );
        }
        if !dep_fill_mesh.is_empty() {
            painter.add(egui::Shape::mesh(dep_fill_mesh));
        }
        for item in &normal_deployables {
            let half = icons::icon_half_extent(item.icon, false, false);
            icons::draw_ship_strokes(
                painter,
                item.icon,
                item.screen,
                half,
                item.color,
                item.wreck,
            );
        }
    }

    // 2. Batched normal ships (sorted by tier so XlCombat pops above escorts):
    //    merge all pretriangulated hull/glow/highlight fills into a single
    //    `egui::Mesh` (1 draw call), then draw contour strokes & badges.
    if !normal_ships.is_empty() {
        let mut ship_fill_mesh = egui::Mesh::default();
        ship_fill_mesh.vertices.reserve(normal_ships.len() * 44);
        ship_fill_mesh.indices.reserve(normal_ships.len() * 102);
        for item in &normal_ships {
            let half = icons::icon_half_extent(item.icon, false, false);
            icons::append_ship_fills(
                &mut ship_fill_mesh,
                item.icon,
                item.screen,
                half,
                item.color,
                item.wreck,
            );
        }
        if !ship_fill_mesh.is_empty() {
            painter.add(egui::Shape::mesh(ship_fill_mesh));
        }
        for item in &normal_ships {
            let half = icons::icon_half_extent(item.icon, false, false);
            icons::draw_ship_strokes(
                painter,
                item.icon,
                item.screen,
                half,
                item.color,
                item.wreck,
            );
            if item.docked_count > 0 {
                icons::draw_docked_badge(
                    painter,
                    item.screen,
                    half,
                    item.docked_count,
                    item.color,
                    false,
                );
            }
        }
    }

    let draw_single = |item: &ProjectedIcon| {
        let half = icons::icon_half_extent(item.icon, item.selected, item.hovered);
        let stroke = if item.selected {
            icons::STROKE_SELECTED
        } else if item.hovered {
            icons::STROKE_NORMAL + 0.2
        } else {
            icons::STROKE_NORMAL
        };

        let frame_color = if item.selected {
            icons::SELECTION_COLOR
        } else if item.hovered {
            theme::lerp_color(item.color, Color32::WHITE, 0.35)
        } else {
            item.color
        };

        if item.icon == IconId::Anomaly {
            icons::draw_anomaly_pulse(painter, item.screen, half, time, item.selected);
        } else if item.icon == IconId::VaultClosed {
            icons::draw_vault_beacon(painter, item.screen, half, time, item.selected);
        }

        if item.selected {
            icons::draw_selection_reticle(painter, item.screen, half, icons::SELECTION_COLOR, 0.0);
        } else if item.hovered {
            icons::draw_hover_ring(painter, item.screen, half, frame_color);
        }

        icons::draw_icon_frame(
            painter,
            item.icon,
            item.screen,
            half,
            stroke,
            frame_color,
            item.selected,
            item.wreck,
        );
        icons::draw_glyph(
            painter,
            item.icon,
            item.screen,
            half,
            frame_color,
            item.wreck,
        );
        if item.docked_count > 0 {
            icons::draw_docked_badge(
                painter,
                item.screen,
                half,
                item.docked_count,
                frame_color,
                item.selected,
            );
        }
    };

    // 2. Normal static landmarks, 3. Normal stations, 4. Vaults (opened then closed),
    // 5. Hovered, 6. Selected on top.
    for item in &normal_statics {
        draw_single(item);
    }
    for item in &normal_stations {
        draw_single(item);
    }
    for item in &normal_vaults_opened {
        draw_single(item);
    }
    for item in &normal_vaults_closed {
        draw_single(item);
    }
    for item in &hovered_items {
        draw_single(item);
    }
    for item in &selected_items {
        draw_single(item);
    }
}

/// Exact squared-distance equivalent of `|sqrt(d_sq) - sqrt(b_sq)| <= band`
/// (zero `sqrt`/`hypot` calls).
#[inline]
fn within_overlap_band_sq(d_sq: f32, b_sq: f32, band: f32) -> bool {
    let lhs = d_sq + b_sq - band * band;
    lhs <= 0.0 || lhs * lhs <= 4.0 * d_sq * b_sq
}

#[allow(clippy::too_many_arguments)]
fn pick_target(
    ptr: Pos2,
    rect: Rect,
    vp: Mat4,
    cam_eye: Vec3,
    cam_forward: Vec3,
    sector_radius: f32,
    sector: &Sector,
    cached: &CachedSectorData,
    selected_obj: Option<ObjectId>,
    selected_entity: Option<EntityId>,
    settings: &AppSettings,
) -> Option<ClickedTarget> {
    struct HitCandidate {
        dist_sq: f32,
        rank: u8,
        cam_depth: f32,
        target: ClickedTarget,
    }
    let mut best: Option<HitCandidate> = None;
    let fov_factor = 2.0 * 30.0_f32.to_radians().tan();
    let safe_vh = rect.height().max(1.0);
    const OVERLAP_BAND_PX: f32 = 7.0;
    const XL_COMBAT_HIT_R_SQ: f32 = 24.0 * 24.0;
    const DEFAULT_HIT_R_SQ: f32 = 22.0 * 22.0;
    const DEPLOYABLE_HIT_R_SQ: f32 = 16.0 * 16.0;

    let consider = |sp: Pos2,
                    hit_radius_sq: f32,
                    rank: u8,
                    cam_depth: f32,
                    target: ClickedTarget,
                    best: &mut Option<HitCandidate>| {
        let dx = sp.x - ptr.x;
        let dy = sp.y - ptr.y;
        let dist_sq = dx * dx + dy * dy;
        if dist_sq > hit_radius_sq {
            return;
        }
        let wins = best.as_ref().is_none_or(|b| {
            // When two icons overlap closely on screen (within 7px), match
            // `draw_icons_2d` layering priority (selected > vault > station/gate >
            // XlCombat > other ships > deployables/statics, then nearer).
            if within_overlap_band_sq(dist_sq, b.dist_sq, OVERLAP_BAND_PX) {
                if rank != b.rank {
                    rank > b.rank
                } else {
                    cam_depth < b.cam_depth
                }
            } else {
                dist_sq < b.dist_sq
            }
        });
        if wins {
            *best = Some(HitCandidate {
                dist_sq,
                rank,
                cam_depth,
                target,
            });
        }
    };

    for obj in &sector.static_objects {
        let is_gate = matches!(obj.kind, StaticObjectKind::Gate | StaticObjectKind::Highway);
        if is_gate && !settings.show_3d_gates {
            continue;
        }
        if let Some(sp) = project_point(vp, rect, obj.position, 1.2) {
            let depth = (obj.position - cam_eye).dot(cam_forward);
            let rank = if selected_obj == Some(obj.id) {
                5
            } else if is_gate || matches!(obj.kind, StaticObjectKind::Station) {
                3
            } else {
                0
            };
            let hit_r_sq = if is_gate {
                let dist = (obj.position - cam_eye).length().max(1.0);
                let world_per_px = dist * fov_factor / safe_vh;
                let gate_px = gate_world_radius(obj.position, cam_eye, safe_vh, sector_radius)
                    / world_per_px.max(1e-4);
                let hit_r = (gate_px * 1.40).clamp(26.0, 78.0);
                hit_r * hit_r
            } else {
                DEFAULT_HIT_R_SQ
            };
            consider(
                sp,
                hit_r_sq,
                rank,
                depth,
                ClickedTarget::Static(obj.id),
                &mut best,
            );
        }
    }
    for ent in &cached.live_entities {
        if !is_live_entity_visible(&ent.kind, ent.is_wreck, settings) {
            continue;
        }
        let is_station = matches!(ent.kind, LiveObjectKind::Station);
        if let Some(sp) = project_point(vp, rect, ent.pos, 1.2) {
            let depth = (ent.pos - cam_eye).dot(cam_forward);
            let rank = if selected_entity == Some(ent.id) {
                5
            } else if ent.kind.is_vault() {
                4
            } else if is_station {
                3
            } else if ent.icon == IconId::XlCombat {
                2
            } else if ent.icon.super_category() == SuperCategory::Ship {
                1
            } else {
                0
            };
            let hit_r_sq = if ent.icon == IconId::XlCombat {
                XL_COMBAT_HIT_R_SQ
            } else if ent.icon.super_category() == SuperCategory::Deployable {
                DEPLOYABLE_HIT_R_SQ
            } else {
                DEFAULT_HIT_R_SQ
            };
            consider(
                sp,
                hit_r_sq,
                rank,
                depth,
                ClickedTarget::Entity(ent.id),
                &mut best,
            );
        }
    }
    best.map(|b| b.target)
}

/// Sleek bottom-left 3D orientation compass widget rotating in sync with `camera`.
fn draw_orientation_compass(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    camera: &OrbitCamera,
    hovered: bool,
) {
    // High-opacity obsidian backing so gate tags/grid never bleed through
    painter.circle_filled(center, radius, theme::with_alpha(theme::BG_PANEL, 250));
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(
            1.0,
            if hovered {
                theme::ACCENT
            } else {
                theme::BORDER
            },
        ),
    );
    // Subtle inner reference ring
    painter.circle_stroke(
        center,
        radius * 0.62,
        Stroke::new(0.8, theme::with_alpha(theme::BORDER_SUBTLE, 180)),
    );

    let (right, up, forward) = camera.basis();
    let arm = radius * 0.62;

    struct AxisArm {
        label: &'static str,
        dir: Vec3,
        color: Color32,
        major: bool,
        label_prio: u8,
    }
    let arms = [
        AxisArm {
            label: "N",
            dir: Vec3::Z,
            color: theme::ACCENT,
            major: true,
            label_prio: 3,
        },
        AxisArm {
            label: "S",
            dir: -Vec3::Z,
            color: theme::TEXT_FAINT,
            major: false,
            label_prio: 0,
        },
        AxisArm {
            label: "E",
            dir: Vec3::X,
            color: Color32::from_rgb(248, 128, 128),
            major: true,
            label_prio: 2,
        },
        AxisArm {
            label: "W",
            dir: -Vec3::X,
            color: theme::TEXT_FAINT,
            major: false,
            label_prio: 0,
        },
        AxisArm {
            label: "U",
            dir: Vec3::Y,
            color: theme::SUCCESS_GREEN,
            major: true,
            label_prio: 1,
        },
        AxisArm {
            label: "D",
            dir: -Vec3::Y,
            color: theme::TEXT_FAINT,
            major: false,
            label_prio: 0,
        },
    ];

    // Project each unit axis into camera-space (x = right, y = -up, z = depth)
    let mut projected: Vec<(&AxisArm, Vec2, f32)> = arms
        .iter()
        .map(|a| {
            let sx = a.dir.dot(right) * arm;
            let sy = -a.dir.dot(up) * arm;
            let depth = a.dir.dot(forward);
            (a, Vec2::new(sx, sy), depth)
        })
        .collect();
    // Draw far arms first so near arms layer cleanly on top
    projected.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));

    for &(a, offset, depth) in &projected {
        let end = center + offset;
        let alpha = if depth < 0.0 { 245 } else { 130 };
        let col = theme::with_alpha(a.color, alpha);
        painter.line_segment(
            [center, end],
            Stroke::new(if a.major { 1.7 } else { 1.0 }, col),
        );
        if a.major {
            painter.circle_filled(end, 2.3, col);
        }
    }

    // Place major axis labels (N > E > U priority) with overlap avoidance so
    // `N` and `U` never collide on the same vertical ray at default pitch.
    let mut major_labels: Vec<(&AxisArm, Vec2, f32)> =
        projected.into_iter().filter(|(a, _, _)| a.major).collect();
    major_labels.sort_by_key(|a| std::cmp::Reverse(a.0.label_prio));

    let mut placed_labels: Vec<Pos2> = Vec::with_capacity(3);
    for (a, offset, depth) in major_labels {
        let len = offset.length();
        if len < 4.0 {
            continue;
        }
        let dir2 = offset / len;
        let base_pos = center + dir2 * (len + 7.5).min(radius - 6.0);
        let mut lbl_pos = base_pos;
        if placed_labels.iter().any(|p| p.distance(lbl_pos) < 11.0) {
            // Try gentle perpendicular nudge left/right so U stays legible next to N
            let perp = Vec2::new(-dir2.y, dir2.x);
            let cand_a = base_pos + perp * 10.5;
            let cand_b = base_pos - perp * 10.5;
            if cand_a.distance(center) <= radius - 4.0
                && placed_labels.iter().all(|p| p.distance(cand_a) >= 10.0)
            {
                lbl_pos = cand_a;
            } else if cand_b.distance(center) <= radius - 4.0
                && placed_labels.iter().all(|p| p.distance(cand_b) >= 10.0)
            {
                lbl_pos = cand_b;
            } else {
                continue;
            }
        }
        let alpha = if depth < 0.0 { 245 } else { 160 };
        painter.text(
            lbl_pos,
            egui::Align2::CENTER_CENTER,
            a.label,
            FontId::monospace(9.5),
            theme::with_alpha(a.color, alpha),
        );
        placed_labels.push(lbl_pos);
    }

    painter.circle_filled(center, 2.2, theme::TEXT_SECONDARY);
}

#[allow(clippy::too_many_arguments)]
fn draw_hover_card(
    painter: &egui::Painter,
    view_rect: Rect,
    vp: Mat4,
    sector: &Sector,
    cached: &CachedSectorData,
    world: Option<&World>,
    universe: &Universe,
    target: ClickedTarget,
    hud_guard_rect: Rect,
    preview_guard_rect: Option<Rect>,
    tr: Tr,
) -> Option<Rect> {
    let mut lines: Vec<(String, Color32, bool)> = Vec::new();
    let anchor_pos: Option<Pos2> = match target {
        ClickedTarget::Static(obj_id) => {
            if let Some(obj) = sector.static_objects.iter().find(|o| o.id == obj_id) {
                lines.push((
                    tr.format_static_object_name(&obj.name),
                    theme::TEXT_PRIMARY,
                    true,
                ));
                let kind_str = tr.static_kind(&obj.kind);
                let elev = format!(" · Y {:+.1} km", obj.position.y);
                lines.push((format!("{kind_str}{elev}"), theme::TEXT_SECONDARY, false));
                if matches!(obj.kind, StaticObjectKind::Gate | StaticObjectKind::Highway) {
                    let dest = cached.gate_destinations.get(&obj.id);
                    if is_gate_inactive(obj) {
                        let status_line = dest
                            .map(|(_, dest_name)| {
                                tr.fmt1(tr.sector3d_hover_inactive_dest, dest_name)
                            })
                            .unwrap_or_else(|| tr.sector3d_hover_inactive_dormant.to_string());
                        lines.push((status_line, theme::TEXT_MUTED, false));
                    } else if let Some((_, dest_name)) = dest {
                        lines.push((
                            tr.fmt1(tr.sector3d_hover_gate_jump, dest_name),
                            theme::ACCENT,
                            false,
                        ));
                    }
                }
                project_point(vp, view_rect, obj.position, 1.3)
            } else {
                None
            }
        }
        ClickedTarget::Entity(eid) => {
            if let Some(world) = world {
                let name =
                    crate::colors::resolve_entity_label_without_code_tr(world, universe, eid, tr);
                if !name.is_empty() {
                    lines.push((name, theme::TEXT_PRIMARY, true));
                }
                let code_part = world.codes.get(&eid).cloned().unwrap_or_default();
                let cached_ent = cached.live_entity(eid);
                let is_vault = cached_ent.is_some_and(|e| e.kind.is_vault())
                    || world.kinds.get(&eid).is_some_and(LiveObjectKind::is_vault)
                    || world.vault_state_of(eid).is_some();
                let is_wreck =
                    cached_ent.map_or_else(|| world.wreck_entities.contains(&eid), |e| e.is_wreck);

                if is_vault {
                    let vs = world.vault_state_of(eid);
                    let is_opened = vs.is_some_and(|v| v.is_opened);
                    let subtype = vs.map(|v| tr.vault_kind(&v.kind)).unwrap_or(tr.vault_data);
                    let state_tag = if is_opened {
                        tr.vault_badge_opened
                    } else {
                        tr.vault_badge_closed
                    };
                    let state_col = if is_wreck {
                        theme::DANGER_RED
                    } else if is_opened {
                        theme::VAULT_OPENED
                    } else {
                        theme::VAULT_CLOSED
                    };
                    let sub = if code_part.is_empty() {
                        format!("{subtype} · {state_tag}")
                    } else {
                        format!("{code_part} · {subtype} · {state_tag}")
                    };
                    lines.push((sub, state_col, true));

                    if let Some(vs) = vs {
                        let mut details = Vec::new();
                        if vs.remaining_pickups > 0 {
                            details.push(tr.plural_pickups(u64::from(vs.remaining_pickups)));
                        }
                        if vs.has_data_leak {
                            details.push(tr.panel_vault_field_data_leak.to_string());
                        }
                        if !vs.blueprint_ids.is_empty() {
                            details.push(tr.plural_blueprints(vs.blueprint_ids.len()));
                        }
                        if !details.is_empty() {
                            let detail_col = if is_opened {
                                theme::VAULT_CLOSED
                            } else {
                                theme::TEXT_SECONDARY
                            };
                            lines.push((details.join(" · "), detail_col, false));
                        } else if is_opened {
                            lines.push((
                                tr.sector3d_hover_vault_looted.to_string(),
                                theme::TEXT_MUTED,
                                false,
                            ));
                        }
                    }

                    let alt_part = cached_ent
                        .map(|e| e.pos)
                        .or_else(|| world.positions.get(&eid).copied())
                        .map(|p| format!("Y {:+.1} km", p.y));
                    let disc_part = vs.map(|v| {
                        if v.known_to_player {
                            tr.vault_discovered
                        } else {
                            tr.vault_undiscovered
                        }
                    });
                    match (disc_part, alt_part) {
                        (Some(d), Some(a)) => {
                            lines.push((format!("{d}  ·  {a}"), theme::TEXT_MUTED, false));
                        }
                        (Some(d), None) => lines.push((d.to_string(), theme::TEXT_MUTED, false)),
                        (None, Some(a)) => lines.push((a, theme::TEXT_MUTED, false)),
                        (None, None) => {}
                    }
                } else {
                    let kind_part = if let Some(ent) = cached_ent {
                        tr.icon_role(ent.icon)
                    } else {
                        world
                            .kinds
                            .get(&eid)
                            .map(|k| tr.live_kind(k))
                            .unwrap_or(tr.fallback_object)
                    };
                    let wreck_tag = if is_wreck {
                        format!(" · {}", tr.search_badge_wreck)
                    } else {
                        String::new()
                    };
                    let sub = if code_part.is_empty() {
                        format!("{kind_part}{wreck_tag}")
                    } else {
                        format!("{code_part} · {kind_part}{wreck_tag}")
                    };
                    lines.push((
                        sub,
                        if is_wreck {
                            theme::DANGER_RED
                        } else {
                            theme::TEXT_SECONDARY
                        },
                        false,
                    ));

                    if let Some(&fid) = world.factions.get(&eid) {
                        let f_name = crate::colors::faction_name(universe, fid, tr);
                        let f_color = crate::colors::faction_color(universe, fid);
                        let alt = cached_ent
                            .map(|e| e.pos)
                            .or_else(|| world.positions.get(&eid).copied())
                            .map(|p| format!("  ·  Y {:+.1} km", p.y))
                            .unwrap_or_default();
                        lines.push((format!("● {f_name}{alt}"), f_color, false));
                    }

                    // Compact trade / docked summary line
                    let trades = world.trade_offers.get(&eid).map(Vec::len).unwrap_or(0);
                    let docked = world.children_of(eid).len();
                    if trades > 0 || docked > 0 {
                        let mut parts = Vec::new();
                        if trades > 0 {
                            parts.push(tr.plural_trade_offers(trades));
                        }
                        if docked > 0 {
                            parts.push(tr.fmt1(tr.sector3d_hover_docked, docked));
                        }
                        lines.push((parts.join(" · "), theme::TEXT_MUTED, false));
                    }
                }

                cached_ent
                    .map(|e| e.pos)
                    .or_else(|| world.positions.get(&eid).copied())
                    .and_then(|p| project_point(vp, view_rect, p, 1.3))
            } else {
                None
            }
        }
    };

    let anchor = anchor_pos?;
    if lines.is_empty() {
        return None;
    }

    let pad_x = 10.0;
    let pad_y = 7.0;
    let line_h = 15.5;
    let max_text_w = (view_rect.width() * 0.42).clamp(180.0, 340.0);
    let fitted_lines: Vec<(std::sync::Arc<egui::Galley>, Color32)> = lines
        .into_iter()
        .map(|(t, col, bold)| {
            let font = FontId::proportional(if bold { 12.0 } else { 11.0 });
            let galley = theme::layout_truncated_text(painter, &t, font, col, max_text_w);
            (galley, col)
        })
        .collect();
    let max_w = fitted_lines
        .iter()
        .map(|(g, _)| g.rect.width())
        .fold(0.0_f32, f32::max);
    let card_w = max_w + pad_x * 2.0;
    let card_h = pad_y * 2.0 + line_h * fitted_lines.len() as f32;

    // Prefer top-right of anchor, clamped neatly inside view_rect, above the bottom HUD,
    // and clear of the floating top-left 3D model preview card when visible.
    let mut x = anchor.x + 14.0;
    let mut y = anchor.y - card_h - 10.0;
    if x + card_w > view_rect.right() - 8.0 {
        x = (anchor.x - card_w - 14.0).max(view_rect.left() + 8.0);
    }
    let max_bottom = (hud_guard_rect.top() - 8.0).max(view_rect.top() + card_h + 16.0);
    if y < view_rect.top() + 8.0 {
        y = (anchor.y + 14.0).min(max_bottom - card_h);
    }
    y = y.clamp(
        view_rect.top() + 8.0,
        (max_bottom - card_h).max(view_rect.top() + 8.0),
    );
    let mut card_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(card_w, card_h));
    if let Some(pr) = preview_guard_rect {
        let guard = pr.expand(6.0);
        if card_rect.intersects(guard) {
            let right_x = pr.right() + 8.0;
            let below_y = pr.bottom() + 8.0;
            if right_x + card_w <= view_rect.right() - 8.0 {
                card_rect = Rect::from_min_size(Pos2::new(right_x, y), Vec2::new(card_w, card_h));
            } else if below_y + card_h <= max_bottom {
                card_rect = Rect::from_min_size(Pos2::new(x, below_y), Vec2::new(card_w, card_h));
            }
        }
    }

    // Drop shadow + solid obsidian card surface
    painter.rect_filled(
        card_rect.translate(Vec2::new(0.0, 3.0)),
        CornerRadius::same(7),
        Color32::from_rgba_unmultiplied(0, 0, 0, 125),
    );
    painter.rect_filled(
        card_rect,
        CornerRadius::same(7),
        theme::with_alpha(theme::BG_PANEL, 248),
    );
    painter.rect_stroke(
        card_rect,
        CornerRadius::same(7),
        Stroke::new(1.0, theme::BORDER_STRONG),
        egui::StrokeKind::Inside,
    );

    for (i, (galley, color)) in fitted_lines.into_iter().enumerate() {
        let p = card_rect.min + Vec2::new(pad_x, pad_y + i as f32 * line_h);
        painter.galley(p, galley, color);
    }
    Some(card_rect)
}

struct GateTagPlacement {
    anchor: Pos2,
    ring_px: f32,
    size: Vec2,
    galley: std::sync::Arc<egui::Galley>,
    color: Color32,
    priority: u8,
}

/// Resolve non-overlapping screen rects for gate destination tags, avoiding
/// previously placed tags, all gate portal rings, the orientation compass, and
/// the bottom HUD toolbar.
fn resolve_tag_rects(tags: &[(Pos2, f32, Vec2)], view_rect: Rect, obstacles: &[Rect]) -> Vec<Rect> {
    let safe = view_rect.shrink(6.0);
    let mut occupied: Vec<Rect> = obstacles.to_vec();
    let mut results: Vec<Rect> = Vec::with_capacity(tags.len());

    let clamp_to_safe = |r: Rect| -> Rect {
        let max_x = (safe.right() - r.width()).max(safe.left());
        let max_y = (safe.bottom() - r.height()).max(safe.top());
        let x = r.left().clamp(safe.left(), max_x);
        let y = r.top().clamp(safe.top(), max_y);
        Rect::from_min_size(Pos2::new(x, y), r.size())
    };

    for &(anchor, ring_px, sz) in tags {
        let gap = ring_px + 7.0;
        let step_y = sz.y + 5.0;
        let candidates = [
            // 1. Directly below portal
            Pos2::new(anchor.x - sz.x * 0.5, anchor.y + gap),
            // 2. Directly above portal
            Pos2::new(anchor.x - sz.x * 0.5, anchor.y - gap - sz.y),
            // 3. Right of portal
            Pos2::new(anchor.x + gap + 3.0, anchor.y - sz.y * 0.5),
            // 4. Left of portal
            Pos2::new(anchor.x - gap - 3.0 - sz.x, anchor.y - sz.y * 0.5),
            // 5. Stepped below & above (for tightly paired superhighways)
            Pos2::new(anchor.x - sz.x * 0.5, anchor.y + gap + step_y),
            Pos2::new(anchor.x - sz.x * 0.5, anchor.y - gap - sz.y - step_y),
            Pos2::new(anchor.x + gap + 3.0, anchor.y + gap),
            Pos2::new(anchor.x - gap - 3.0 - sz.x, anchor.y + gap),
            Pos2::new(anchor.x + gap + 3.0, anchor.y - gap - sz.y),
            Pos2::new(anchor.x - gap - 3.0 - sz.x, anchor.y - gap - sz.y),
            Pos2::new(anchor.x - sz.x * 0.5, anchor.y + gap + step_y * 2.0),
            Pos2::new(anchor.x - sz.x * 0.5, anchor.y - gap - sz.y - step_y * 2.0),
        ];

        let mut chosen: Option<Rect> = None;
        for cand_min in candidates {
            let rect = clamp_to_safe(Rect::from_min_size(cand_min, sz));
            if !occupied.iter().any(|o| o.expand(3.0).intersects(rect)) {
                chosen = Some(rect);
                break;
            }
        }
        let rect = chosen.unwrap_or_else(|| {
            // Fallback: pick candidate with minimum overlap area
            let mut best_r = clamp_to_safe(Rect::from_min_size(candidates[0], sz));
            let mut best_overlap = f32::INFINITY;
            for cand_min in candidates {
                let r = clamp_to_safe(Rect::from_min_size(cand_min, sz));
                let overlap: f32 = occupied
                    .iter()
                    .map(|o| {
                        let inter = o.intersect(r);
                        if inter.is_positive() {
                            inter.width() * inter.height()
                        } else {
                            0.0
                        }
                    })
                    .sum();
                if overlap < best_overlap {
                    best_overlap = overlap;
                    best_r = r;
                }
            }
            best_r
        });

        occupied.push(rect);
        results.push(rect);
    }

    results
}

/// Compute a gate's orthonormal 3D basis `(right, up, forward)` in X4
/// left-handed world space so the portal ring lies in the XY plane facing
/// horizontally inward toward `sector_center`.
fn gate_orthonormal_basis(pos: Vec3, sector_center: Vec3) -> (Vec3, Vec3, Vec3) {
    let mut forward = sector_center - pos;
    forward.y = 0.0;
    if forward.length_squared() < 1e-6 {
        forward = Vec3::Z;
    } else {
        forward = forward.normalize();
    }
    let up = Vec3::Y;
    let right = up.cross(forward).normalize_or_zero();
    (right, up, forward)
}

/// Hybrid world-space radius (in km) for a 3D sculpted gate so its ring,
/// pylons, and twin-ring accelerator silhouette remain unmistakably legible
/// across 200–450 km X4 sectors at overview zoom as well as close up.
fn gate_world_radius(pos: Vec3, cam_eye: Vec3, view_h: f32, sector_radius: f32) -> f32 {
    let fov_factor = 2.0 * 30.0_f32.to_radians().tan();
    let dist_to_cam = (pos - cam_eye).length().max(1.0);
    let max_r = (sector_radius * 0.20).max(10.0);
    (dist_to_cam * fov_factor / view_h.max(1.0) * 22.0).clamp(3.2, max_r)
}

type Gate3DBatch = (
    Vec<GateMeshInstance>,
    Vec<GateMeshInstance>,
    Vec<GateMeshInstance>,
    Vec<PortalInstance>,
);

/// Build GPU instanced 3D sculpted Jumpgates, twin-ring Superhighway
/// accelerators, 3D directional transit chevrons, swirling event-horizon
/// portal vortex discs, and horizontal 3D approach-lane ribbons.
///
/// Inactive/dormant gates (flagged via `("Status", "Inactive")`) render as
/// unpowered dark-slate rings without event-horizon membranes, transit
/// chevrons, or approach-lane ribbons.
#[allow(clippy::too_many_arguments)]
fn build_gates_3d(
    sector: &Sector,
    sector_center: Vec3,
    sector_radius: f32,
    cam_eye: Vec3,
    view_h: f32,
    selected_obj: Option<ObjectId>,
    hovered: Option<ClickedTarget>,
) -> Gate3DBatch {
    let mut jumpgates = Vec::new();
    let mut superhighways = Vec::new();
    let mut chevrons = Vec::new();
    let mut portals = Vec::new();

    for (idx, obj) in sector.static_objects.iter().enumerate() {
        if !matches!(obj.kind, StaticObjectKind::Gate | StaticObjectKind::Highway) {
            continue;
        }
        let (right, up, forward) = gate_orthonormal_basis(obj.position, sector_center);
        let is_superhighway = matches!(obj.kind, StaticObjectKind::Highway);
        let is_inactive = is_gate_inactive(obj);
        let is_outbound = is_superhighway
            && obj
                .details
                .iter()
                .any(|(k, v)| k == "Direction" && v == "Outbound");
        let is_selected = selected_obj == Some(obj.id);
        let is_hovered = hovered == Some(ClickedTarget::Static(obj.id));

        let highlight = if is_selected {
            1.0
        } else if is_hovered {
            0.5
        } else {
            0.0
        };
        let scale_boost = if is_selected {
            1.04
        } else if is_hovered {
            1.02
        } else {
            1.0
        };
        let gate_r = gate_world_radius(obj.position, cam_eye, view_h, sector_radius) * scale_boost;

        let natural_col = if is_inactive {
            if is_hovered {
                theme::TEXT_SECONDARY
            } else {
                Color32::from_rgb(104, 118, 142)
            }
        } else if is_superhighway {
            if is_hovered {
                theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.35)
            } else {
                theme::GATE_GREEN
            }
        } else {
            let cobalt = theme::lerp_color(theme::GATE_BLUE, theme::ACCENT, 0.32);
            if is_hovered {
                theme::lerp_color(cobalt, Color32::WHITE, 0.35)
            } else {
                cobalt
            }
        };
        let ring_col = if is_selected {
            theme::SELECTION
        } else {
            natural_col
        };
        let to_rgb = |c: Color32| {
            [
                c.r() as f32 / 255.0,
                c.g() as f32 / 255.0,
                c.b() as f32 / 255.0,
            ]
        };
        let ring_tint_rgb = to_rgb(ring_col);
        let portal_tint_rgb = to_rgb(natural_col);
        let chev_tint_rgb = to_rgb(if is_selected {
            theme::lerp_color(natural_col, theme::SELECTION, 0.38)
        } else {
            natural_col
        });
        let emissive_mul = if is_inactive {
            0.0
        } else if is_selected {
            1.12
        } else if is_hovered {
            1.08
        } else {
            1.04
        };

        // 1. Main sculpted 3D Jumpgate ring or twin-ring Superhighway accelerator
        let ring_inst = GateMeshInstance {
            pos: obj.position.to_array(),
            scale: gate_r,
            basis_x: right.to_array(),
            kind: if is_superhighway { 1.0 } else { 0.0 },
            basis_y: up.to_array(),
            highlight,
            basis_z: forward.to_array(),
            emissive_mul,
            tint: [ring_tint_rgb[0], ring_tint_rgb[1], ring_tint_rgb[2], 1.0],
        };
        if is_superhighway {
            superhighways.push(ring_inst);
        } else {
            jumpgates.push(ring_inst);
        }

        // Dormant / inactive gates render strictly as unpowered dark-slate rings:
        // no event-horizon portal membrane, no 3D transit chevrons, no approach lane.
        if is_inactive {
            continue;
        }

        // 2. Sculpted 3D transit chevron(s) indicating bidirectional vs directional flow
        let chev_scale = gate_r * 0.44;
        let chev_offset = gate_r * 1.44;
        let chev_emissive = if is_selected {
            1.14
        } else if is_hovered {
            1.12
        } else {
            1.08
        };
        if is_superhighway {
            // Single directional 3D chevron positioned on the outer approach side:
            // Outbound points -forward (exiting sector), Inbound points +forward (entering sector)
            let chev_pos = obj.position - forward * chev_offset;
            let (cx, cz) = if is_outbound {
                (-right, -forward)
            } else {
                (right, forward)
            };
            chevrons.push(GateMeshInstance {
                pos: chev_pos.to_array(),
                scale: chev_scale,
                basis_x: cx.to_array(),
                kind: 2.0,
                basis_y: up.to_array(),
                highlight,
                basis_z: cz.to_array(),
                emissive_mul: chev_emissive,
                tint: [chev_tint_rgb[0], chev_tint_rgb[1], chev_tint_rgb[2], 1.0],
            });
        } else {
            // Two opposing 3D chevrons (inward + outward) for bidirectional Jumpgate
            let in_pos = obj.position + forward * chev_offset;
            chevrons.push(GateMeshInstance {
                pos: in_pos.to_array(),
                scale: chev_scale,
                basis_x: right.to_array(),
                kind: 2.0,
                basis_y: up.to_array(),
                highlight,
                basis_z: forward.to_array(),
                emissive_mul: chev_emissive,
                tint: [chev_tint_rgb[0], chev_tint_rgb[1], chev_tint_rgb[2], 1.0],
            });
            let out_pos = obj.position - forward * chev_offset;
            chevrons.push(GateMeshInstance {
                pos: out_pos.to_array(),
                scale: chev_scale,
                basis_x: (-right).to_array(),
                kind: 2.0,
                basis_y: up.to_array(),
                highlight,
                basis_z: (-forward).to_array(),
                emissive_mul: chev_emissive,
                tint: [chev_tint_rgb[0], chev_tint_rgb[1], chev_tint_rgb[2], 1.0],
            });
        }

        // 3. Swirling 3D event-horizon portal vortex disc seated inside the ring opening
        let phase_seed = (idx as f32 * 0.37) % 1.0;
        let portal_phase = if is_superhighway {
            if is_outbound {
                1.0 + phase_seed
            } else {
                -(1.0 + phase_seed)
            }
        } else {
            phase_seed
        };
        let portal_r = gate_r * if is_superhighway { 0.87 } else { 0.86 };
        portals.push(PortalInstance {
            pos: obj.position.to_array(),
            radius: portal_r,
            basis_x: right.to_array(),
            kind: if is_superhighway { 1.0 } else { 0.0 },
            basis_y: up.to_array(),
            phase: portal_phase,
            tint: [
                portal_tint_rgb[0],
                portal_tint_rgb[1],
                portal_tint_rgb[2],
                if is_selected {
                    0.82
                } else if is_hovered {
                    0.80
                } else {
                    0.78
                },
            ],
            highlight,
            _pad: [0.0; 3],
        });

        // 4. Crisp 3D horizontal approach-lane ribbon extending outward toward sector boundary
        let lane_dir_phase = if is_superhighway {
            if is_outbound { 1.0 } else { -1.0 }
        } else {
            0.0
        };
        portals.push(PortalInstance {
            pos: obj.position.to_array(),
            radius: gate_r,
            basis_x: right.to_array(),
            kind: 2.0,
            basis_y: (-forward).to_array(),
            phase: lane_dir_phase,
            tint: [
                portal_tint_rgb[0],
                portal_tint_rgb[1],
                portal_tint_rgb[2],
                if is_selected {
                    0.66
                } else if is_hovered {
                    0.64
                } else {
                    0.56
                },
            ],
            highlight,
            _pad: [0.0; 3],
        });
    }

    (jumpgates, superhighways, chevrons, portals)
}

/// Draw crisp 2D overlays over the GPU-rendered 3D gates & superhighways:
/// hover ring, golden selection reticle, and anti-overlap destination pill tags
/// with leader ticks.
#[allow(clippy::too_many_arguments)]
fn draw_gate_overlays_2d(
    painter: &egui::Painter,
    view_rect: Rect,
    vp: Mat4,
    cam_eye: Vec3,
    sector_radius: f32,
    sector: &Sector,
    cached: &CachedSectorData,
    selected_obj: Option<ObjectId>,
    hovered: Option<ClickedTarget>,
    show_labels: bool,
    compass_rect: Rect,
    hud_guard_rect: Rect,
    preview_guard_rect: Option<Rect>,
    tr: Tr,
) {
    let fov_factor = 2.0 * 30.0_f32.to_radians().tan();
    let safe_vh = view_rect.height().max(1.0);

    let mut pending_tags: Vec<GateTagPlacement> =
        Vec::with_capacity(cached.gate_destinations.len());
    let mut obstacles: Vec<Rect> = Vec::with_capacity(sector.static_objects.len() + 3);
    obstacles.push(compass_rect.expand(6.0));
    obstacles.push(hud_guard_rect.expand(6.0));
    if let Some(pr) = preview_guard_rect {
        obstacles.push(pr.expand(6.0));
    }

    for obj in &sector.static_objects {
        if !matches!(obj.kind, StaticObjectKind::Gate | StaticObjectKind::Highway) {
            continue;
        }
        let Some(s_center) = project_point(vp, view_rect, obj.position, 2.0) else {
            continue;
        };

        let is_superhighway = matches!(obj.kind, StaticObjectKind::Highway);
        let is_inactive = is_gate_inactive(obj);
        let is_outbound = is_superhighway
            && obj
                .details
                .iter()
                .any(|(k, v)| k == "Direction" && v == "Outbound");
        let is_selected = selected_obj == Some(obj.id);
        let is_hovered = hovered == Some(ClickedTarget::Static(obj.id));

        let tag_col = if is_selected {
            theme::SELECTION
        } else if is_inactive {
            if is_hovered {
                theme::TEXT_SECONDARY
            } else {
                theme::TEXT_MUTED
            }
        } else if is_superhighway {
            if is_hovered {
                theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.35)
            } else {
                theme::GATE_GREEN
            }
        } else if is_hovered {
            theme::lerp_color(theme::GATE_BLUE, Color32::WHITE, 0.35)
        } else {
            theme::GATE_BLUE
        };

        let dist = (obj.position - cam_eye).length().max(1.0);
        let world_per_px = dist * fov_factor / safe_vh;
        let scale_boost = if is_selected {
            1.04
        } else if is_hovered {
            1.02
        } else {
            1.0
        };
        let gate_world_r =
            gate_world_radius(obj.position, cam_eye, safe_vh, sector_radius) * scale_boost;
        let ring_px = (gate_world_r / world_per_px.max(1e-4)).clamp(14.0, 74.0);

        // Reserve the 3D gate's projected footprint so neighbouring gate tags never cover it
        obstacles.push(Rect::from_center_size(
            s_center,
            Vec2::splat((ring_px + 6.0) * 2.0),
        ));

        if is_selected {
            icons::draw_selection_reticle(painter, s_center, ring_px + 1.5, theme::SELECTION, 0.0);
        } else if is_hovered {
            icons::draw_hover_ring(painter, s_center, ring_px + 2.0, tag_col);
        }

        // Queue destination tag for anti-overlap layout
        if show_labels {
            let dest = cached.gate_destinations.get(&obj.id);
            let label = if is_inactive {
                dest.map(|(_, name)| format!("⊘ {name}"))
                    .unwrap_or_else(|| tr.sector3d_gate_pill_inactive.to_string())
            } else {
                dest.map(|(_, name)| {
                    if is_superhighway {
                        if is_outbound {
                            format!("⇒ {name}")
                        } else {
                            format!("⇐ {name}")
                        }
                    } else {
                        format!("→ {name}")
                    }
                })
                .unwrap_or_else(|| tr.format_static_object_name(&obj.name))
            };
            if !label.is_empty() && view_rect.contains(s_center) {
                let font = FontId::proportional(10.0);
                let max_pill_text_w = (view_rect.width() * 0.28).clamp(110.0, 190.0);
                let galley =
                    theme::layout_truncated_text(painter, &label, font, tag_col, max_pill_text_w);
                let sz = galley.rect.size() + Vec2::new(10.0, 4.0);
                let priority = if is_selected {
                    2
                } else if is_hovered {
                    1
                } else {
                    0
                };
                pending_tags.push(GateTagPlacement {
                    anchor: s_center,
                    ring_px,
                    size: sz,
                    galley,
                    color: tag_col,
                    priority,
                });
            }
        }
    }

    if pending_tags.is_empty() {
        return;
    }

    // Prioritize selected/hovered gates, then deterministic top-to-bottom order
    pending_tags.sort_by(|a, b| {
        b.priority.cmp(&a.priority).then_with(|| {
            a.anchor
                .y
                .partial_cmp(&b.anchor.y)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    });

    let tag_inputs: Vec<(Pos2, f32, Vec2)> = pending_tags
        .iter()
        .map(|t| (t.anchor, t.ring_px, t.size))
        .collect();
    let placed_rects = resolve_tag_rects(&tag_inputs, view_rect, &obstacles);

    for (tag, tag_rect) in pending_tags.into_iter().zip(placed_rects) {
        // Draw a subtle leader tick if anti-overlap had to displace this tag
        let closest = Pos2::new(
            tag.anchor.x.clamp(tag_rect.left(), tag_rect.right()),
            tag.anchor.y.clamp(tag_rect.top(), tag_rect.bottom()),
        );
        let gap_dist = closest.distance(tag.anchor);
        if gap_dist > tag.ring_px + 12.0 {
            let dir = (closest - tag.anchor).normalized();
            let rim = tag.anchor + dir * (tag.ring_px + 2.5);
            painter.line_segment(
                [rim, closest],
                Stroke::new(0.85, theme::with_alpha(tag.color, 115)),
            );
        }

        painter.rect_filled(
            tag_rect,
            CornerRadius::same(4),
            theme::with_alpha(theme::BG_VOID, 224),
        );
        painter.rect_stroke(
            tag_rect,
            CornerRadius::same(4),
            Stroke::new(0.9, theme::with_alpha(tag.color, 130)),
            egui::StrokeKind::Inside,
        );
        painter.galley(tag_rect.min + Vec2::new(5.0, 2.0), tag.galley, tag.color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_domain::objects::StaticObject;

    #[test]
    fn format_ring_km_handles_integers_and_halves() {
        assert_eq!(format_ring_km(50.0), "50 km");
        assert_eq!(format_ring_km(200.0), "200 km");
        assert_eq!(format_ring_km(12.5), "12.5 km");
    }

    #[test]
    fn format_altitude_callout_formats_above_and_below_signs() {
        assert_eq!(format_altitude_callout(26.0), "▲ +26.0 km");
        assert_eq!(format_altitude_callout(-14.2), "▼ -14.2 km");
    }

    #[test]
    fn build_stems_and_feet_distinguishes_above_below_and_tiers() {
        let sector = Sector {
            id: SectorId(1),
            name: "Argon Prime".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![
                StaticObject {
                    id: ObjectId(1),
                    kind: StaticObjectKind::Gate,
                    position: Vec3::new(80.0, 22.0, 0.0),
                    faction: None,
                    name: "North Gate".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![],
                },
                StaticObject {
                    id: ObjectId(2),
                    kind: StaticObjectKind::Highway,
                    position: Vec3::new(-40.0, -14.5, 10.0),
                    faction: None,
                    name: "South Superhighway".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![],
                },
                StaticObject {
                    id: ObjectId(3),
                    kind: StaticObjectKind::Anomaly,
                    position: Vec3::new(15.0, 12.0, -20.0),
                    faction: None,
                    name: "Anomaly".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![],
                },
                StaticObject {
                    id: ObjectId(4),
                    kind: StaticObjectKind::ResourceZone,
                    position: Vec3::new(-10.0, -6.0, -15.0),
                    faction: None,
                    name: "Ore Belt".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![],
                },
            ],
        };
        let universe = Universe::default();
        let settings = AppSettings::default();
        let cached = CachedSectorData::build(
            SectorCacheKey {
                sector_id: sector.id,
                snapshot_revision: 0,
                galaxy_revision: 0,
                has_world: false,
                entity_count: 0,
            },
            &sector,
            None,
            &universe,
        );
        let (stems, feet) = build_stems_and_feet(
            &sector,
            &cached,
            &universe,
            Some(ObjectId(1)),
            None,
            None,
            Vec3::new(0.0, 120.0, -200.0),
            240.0,
            800.0,
            &settings,
        );
        assert_eq!(stems.len(), 4);
        assert_eq!(feet.len(), 4);
        // Sorted by style tier ascending: 0.0 (resource) -> 1.0 (anomaly) -> 2.0 (highway) -> 3.0 (selected gate)
        assert_eq!(stems[0].style, 0.0);
        assert!(stems[0].elevation_km < 0.0);
        assert_eq!(stems[1].style, 1.0);
        assert!(stems[1].elevation_km > 0.0);
        assert_eq!(stems[2].style, 2.0);
        assert!(stems[2].elevation_km < 0.0);
        assert_eq!(stems[3].style, 3.0);
        assert!(stems[3].elevation_km > 0.0);
        // Width increases with tier hierarchy
        assert!(stems[3].width > stems[2].width);
        assert!(stems[2].width > stems[1].width);
        assert!(stems[1].width > stems[0].width);
        // Foot styles distinguish above (+) vs below (-) and major vs minor
        assert!(feet.iter().any(|f| f.style == 2.0)); // selected above gate
        assert!(feet.iter().any(|f| f.style == -2.0)); // below highway (major)
        assert!(feet.iter().any(|f| f.style == 0.0)); // above anomaly (minor)
        assert!(feet.iter().any(|f| f.style == -1.0)); // below resource zone (minor)
    }

    #[test]
    fn resolve_tag_rects_separates_paired_superhighway_tags_and_avoids_rings() {
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        // Two superhighway portals sitting very close on screen
        let a = Pos2::new(500.0, 300.0);
        let b = Pos2::new(518.0, 312.0);
        let sz = Vec2::new(128.0, 18.0);
        let ring_a = Rect::from_center_size(a, Vec2::splat(30.0));
        let ring_b = Rect::from_center_size(b, Vec2::splat(30.0));
        let rects = resolve_tag_rects(&[(a, 9.5, sz), (b, 9.5, sz)], view, &[ring_a, ring_b]);
        assert_eq!(rects.len(), 2);
        assert!(
            !rects[0].intersects(rects[1]),
            "paired gate tags must not overlap: {:?} vs {:?}",
            rects[0],
            rects[1]
        );
        for r in &rects {
            assert!(view.contains_rect(*r), "tag {:?} escaped view", r);
            assert!(!r.intersects(ring_a), "tag {:?} overlapped portal A", r);
            assert!(!r.intersects(ring_b), "tag {:?} overlapped portal B", r);
        }
    }

    #[test]
    fn build_halos_emits_resource_and_anomaly_instances() {
        let sector = Sector {
            id: SectorId(1),
            name: "Test".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![
                StaticObject {
                    id: ObjectId(1),
                    kind: StaticObjectKind::ResourceZone,
                    position: Vec3::new(40.0, 5.0, 20.0),
                    faction: None,
                    name: "Helium Cloud".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![],
                },
                StaticObject {
                    id: ObjectId(2),
                    kind: StaticObjectKind::Anomaly,
                    position: Vec3::new(-30.0, 10.0, -15.0),
                    faction: None,
                    name: "Spatial Anomaly".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![],
                },
            ],
        };
        let universe = Universe::default();
        let cached = CachedSectorData::build(
            SectorCacheKey {
                sector_id: sector.id,
                snapshot_revision: 0,
                galaxy_revision: 0,
                has_world: false,
                entity_count: 0,
            },
            &sector,
            None,
            &universe,
        );
        let halos = build_halos(&sector, &cached, 150.0, 240.0, 800.0);
        // 1 resource field on ecliptic + 1 anomaly ring at pos.y + 1 ecliptic shadow echo
        assert_eq!(halos.len(), 3);
        assert_eq!(halos[0].kind, 0.0);
        assert_eq!(halos[0].pos[1], 0.0);
        assert!(
            halos[0].color[1] > halos[0].color[0],
            "helium gas should tint emerald-teal"
        );
        assert_eq!(halos[1].kind, 1.0);
        assert_eq!(halos[2].kind, 1.0);
    }

    #[test]
    fn build_gates_3d_emits_sculpted_rings_portals_lanes_and_directional_chevrons() {
        let sector = Sector {
            id: SectorId(1),
            name: "Argon Prime".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![
                StaticObject {
                    id: ObjectId(10),
                    kind: StaticObjectKind::Gate,
                    position: Vec3::new(100.0, 0.0, 0.0),
                    faction: None,
                    name: "East Gate".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![],
                },
                StaticObject {
                    id: ObjectId(11),
                    kind: StaticObjectKind::Highway,
                    position: Vec3::new(-100.0, 4.0, 0.0),
                    faction: None,
                    name: "West Superhighway Out".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![("Direction".into(), "Outbound".into())],
                },
                StaticObject {
                    id: ObjectId(12),
                    kind: StaticObjectKind::Highway,
                    position: Vec3::new(0.0, -4.0, -100.0),
                    faction: None,
                    name: "South Superhighway In".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![("Direction".into(), "Inbound".into())],
                },
            ],
        };
        let (jg, sh, chev, portals) = build_gates_3d(
            &sector,
            Vec3::ZERO,
            140.0,
            Vec3::new(0.0, 120.0, -240.0),
            800.0,
            Some(ObjectId(10)),
            Some(ClickedTarget::Static(ObjectId(11))),
        );
        // 1 jumpgate, 2 superhighways
        assert_eq!(jg.len(), 1);
        assert_eq!(sh.len(), 2);
        // Jumpgate gets 2 opposing chevrons; each superhighway gets 1 directional chevron -> 4 total
        assert_eq!(chev.len(), 4);
        // Each gate/superhighway emits 1 portal vortex disc + 1 approach-lane ribbon -> 6 total
        assert_eq!(portals.len(), 6);

        // Selected jumpgate is highlighted and faces inward (-X)
        assert_eq!(jg[0].highlight, 1.0);
        assert!((jg[0].basis_z[0] - (-1.0)).abs() < 1e-4);
        // Jumpgate chevrons oppose each other (+forward and -forward)
        let dot_opposing = chev[0].basis_z[0] * chev[1].basis_z[0]
            + chev[0].basis_z[1] * chev[1].basis_z[1]
            + chev[0].basis_z[2] * chev[1].basis_z[2];
        assert!(
            (dot_opposing - (-1.0)).abs() < 1e-4,
            "jumpgate chevrons must oppose each other"
        );

        // Outbound superhighway at (-100, 4, 0): forward = +X, so Outbound chevron points -X (-forward)
        assert_eq!(sh[0].highlight, 0.5);
        assert!((chev[2].basis_z[0] - (-1.0)).abs() < 1e-4);
        // Inbound superhighway at (0, -4, -100): forward = +Z, so Inbound chevron points +Z (+forward)
        assert!((chev[3].basis_z[2] - 1.0).abs() < 1e-4);

        // Portal kinds: [jumpgate vortex (0), lane (2), sh aperture (1), outbound lane (2), sh aperture (1), inbound lane (2)]
        assert_eq!(portals[0].kind, 0.0);
        assert_eq!(portals[1].kind, 2.0);
        assert_eq!(portals[1].phase, 0.0);
        assert_eq!(portals[2].kind, 1.0);
        assert_eq!(portals[3].kind, 2.0);
        assert!(portals[3].phase > 0.5);
        assert_eq!(portals[4].kind, 1.0);
        assert_eq!(portals[5].kind, 2.0);
        assert!(portals[5].phase < -0.5);
    }

    #[test]
    fn build_gates_3d_renders_inactive_gate_as_dormant_ring_only() {
        let sector = Sector {
            id: SectorId(2),
            name: "Watchful Gaze".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![
                StaticObject {
                    id: ObjectId(20),
                    kind: StaticObjectKind::Gate,
                    position: Vec3::new(150.0, 0.0, 0.0),
                    faction: None,
                    name: "Active Gate".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![("Status".into(), "Active".into())],
                },
                StaticObject {
                    id: ObjectId(21),
                    kind: StaticObjectKind::Gate,
                    position: Vec3::new(-160.0, 5.0, 40.0),
                    faction: None,
                    name: "Dormant Gate".into(),
                    rotation: None,
                    is_inactive: true,
                    details: vec![("Status".into(), "Inactive".into())],
                },
            ],
        };
        assert!(!is_gate_inactive(&sector.static_objects[0]));
        assert!(is_gate_inactive(&sector.static_objects[1]));

        let (jg, sh, chev, portals) = build_gates_3d(
            &sector,
            Vec3::ZERO,
            200.0,
            Vec3::new(0.0, 180.0, -420.0),
            850.0,
            None,
            None,
        );
        // Both jumpgates emit physical 3D rings
        assert_eq!(jg.len(), 2);
        assert!(sh.is_empty());
        // Active gate has powered emitters; inactive gate has emissive_mul == 0.0
        assert!(jg[0].emissive_mul >= 1.0);
        assert_eq!(jg[1].emissive_mul, 0.0);
        // ONLY the active gate emits chevrons (2) and portal + approach lane (2)
        assert_eq!(chev.len(), 2);
        assert_eq!(portals.len(), 2);
    }

    #[test]
    fn gate_world_radius_keeps_gates_prominent_on_large_x4_sectors() {
        let fov_factor = 2.0 * 30.0_f32.to_radians().tan();
        let view_h = 850.0;
        let cam_eye = Vec3::new(0.0, 220.0, -460.0);
        let gate_pos = Vec3::new(180.0, 0.0, 0.0);
        let r = gate_world_radius(gate_pos, cam_eye, view_h, 200.0);
        let dist = (gate_pos - cam_eye).length();
        let px = r / (dist * fov_factor / view_h);
        assert!(
            (22.0..=26.0).contains(&px),
            "overview gate radius should target ~22-26px on 400km X4 sector, got {px:.2}px"
        );
    }

    #[test]
    fn resolve_gate_destination_prefers_exact_gate_id_and_guards_blank_sector_names() {
        use map_domain::universe::{Connection, GateConnectionLink, GateType};

        let mut u = Universe::default();
        u.sectors.push(Sector {
            id: SectorId(1),
            name: "Origin".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![],
        });
        // Blank-named modded sector must never match any substring query!
        u.sectors.push(Sector {
            id: SectorId(2),
            name: String::new(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![],
        });
        u.sectors.push(Sector {
            id: SectorId(3),
            name: "Sol".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![],
        });
        u.sectors.push(Sector {
            id: SectorId(4),
            name: "Solitude Prime".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![],
        });
        u.sectors.push(Sector {
            id: SectorId(5),
            name: "Exact Target".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![],
        });
        u.connections.push(Connection {
            from: SectorId(1),
            to: SectorId(2),
            gate_type: GateType::Standard,
            active: true,
        });
        u.connections.push(Connection {
            from: SectorId(1),
            to: SectorId(3),
            gate_type: GateType::Standard,
            active: true,
        });
        u.connections.push(Connection {
            from: SectorId(1),
            to: SectorId(4),
            gate_type: GateType::Standard,
            active: true,
        });

        // 1. Exact ID lookup via `gate_object_keys` -> `gate_connections` wins even if
        //    the gate's display name mentions another sector.
        u.gate_object_keys
            .insert(ObjectId(50), (SectorId(1), "zone001_gate_east".into()));
        u.gate_connections.push(GateConnectionLink {
            from: SectorId(1),
            from_gate: "zone001_gate_east".into(),
            to: SectorId(5),
            to_gate: "zone002_gate_west".into(),
            connection_index: 0,
        });
        let exact_id_gate = StaticObject {
            id: ObjectId(50),
            kind: StaticObjectKind::Gate,
            position: Vec3::ZERO,
            faction: None,
            name: "Gate to Sol".into(),
            rotation: None,
            is_inactive: false,
            details: vec![("Destination".into(), "Sol".into())],
        };
        let origin = u.sectors[0].clone();
        assert_eq!(
            resolve_gate_destination(&exact_id_gate, &origin, &u),
            Some((SectorId(5), "Exact Target".into()))
        );

        // 2. Fallback without gate_object_keys: ignores blank-named sector and prefers
        //    longest non-empty substring ("Solitude Prime" over "Sol").
        let name_gate = StaticObject {
            id: ObjectId(51),
            kind: StaticObjectKind::Gate,
            position: Vec3::ZERO,
            faction: None,
            name: "Jumpgate to Solitude Prime".into(),
            rotation: None,
            is_inactive: false,
            details: vec![],
        };
        assert_eq!(
            resolve_gate_destination(&name_gate, &origin, &u),
            Some((SectorId(4), "Solitude Prime".into()))
        );

        // 3. Unmatched gate returns None rather than accidentally matching blank sector.
        let unknown_gate = StaticObject {
            id: ObjectId(52),
            kind: StaticObjectKind::Gate,
            position: Vec3::ZERO,
            faction: None,
            name: "Mysterious Portal".into(),
            rotation: None,
            is_inactive: false,
            details: vec![("Destination".into(), "Unknown Region".into())],
        };
        assert_eq!(resolve_gate_destination(&unknown_gate, &origin, &u), None);
    }

    #[test]
    fn sector_frame_positions_falls_back_to_ships_and_resource_halo_uses_ware_id() {
        use map_domain::resources::{ResourceTier, SectorResource};

        let empty_sector = Sector {
            id: SectorId(9),
            name: "Empty Space".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![],
        };
        let mut world = World::new();
        world.insert_entity(
            1,
            "ship_scout".into(),
            LiveObjectKind::ShipSmall,
            None,
            Vec3::new(300.0, 12.0, -140.0),
            SectorId(9),
            None,
            None,
        );
        // Docked ship should not be included in fallback framing.
        world.insert_entity(
            2,
            "ship_docked".into(),
            LiveObjectKind::ShipSmall,
            None,
            Vec3::new(9000.0, 0.0, 0.0),
            SectorId(9),
            Some(1),
            None,
        );
        let pts = sector_frame_positions(&empty_sector, Some(&world));
        assert_eq!(pts, vec![Vec3::new(300.0, 12.0, -140.0)]);

        // Non-English localized display name still tints accurately via canonical ware ID.
        let german_ice = StaticObject {
            id: ObjectId(1),
            kind: StaticObjectKind::ResourceZone,
            position: Vec3::ZERO,
            faction: None,
            name: "Eisfeld".into(),
            rotation: None,
            is_inactive: false,
            details: vec![("Ware".into(), "ice".into())],
        };
        let ice_col = classify_resource_halo_color(&german_ice, None);
        assert!(
            ice_col[2] > 0.9 && ice_col[0] < 0.5,
            "expected glacial cyan for ice ware ID, got {ice_col:?}"
        );

        let localized_res = StaticObject {
            id: ObjectId(2),
            kind: StaticObjectKind::ResourceZone,
            position: Vec3::ZERO,
            faction: None,
            name: "Неизвестный ресурс".into(),
            rotation: None,
            is_inactive: false,
            details: vec![],
        };
        let sec_res = [SectorResource {
            ware: "helium".into(),
            tier: ResourceTier::High,
            amount: 500_000,
        }];
        let gas_col = classify_resource_halo_color(&localized_res, Some(&sec_res));
        assert!(
            gas_col[1] > gas_col[0],
            "expected emerald-teal for dominant helium ware ID, got {gas_col:?}"
        );
    }

    #[test]
    fn cached_sector_data_hits_on_same_key_and_invalidates_on_any_key_change() {
        let mut universe = Universe::default();
        let sector_a = Sector {
            id: SectorId(1),
            name: "Argon Prime".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![
                StaticObject {
                    id: ObjectId(10),
                    kind: StaticObjectKind::Gate,
                    position: Vec3::new(100.0, 0.0, 0.0),
                    faction: None,
                    name: "Gate to Second Contact".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![("Destination".into(), "Second Contact".into())],
                },
                StaticObject {
                    id: ObjectId(11),
                    kind: StaticObjectKind::ResourceZone,
                    position: Vec3::new(-40.0, 0.0, 20.0),
                    faction: None,
                    name: "Ice Field".into(),
                    rotation: None,
                    is_inactive: false,
                    details: vec![("Ware".into(), "ice".into())],
                },
            ],
        };
        let sector_b = Sector {
            id: SectorId(2),
            name: "Second Contact".into(),
            faction: None,
            map_position: glam::Vec2::new(100.0, 0.0),
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![],
        };
        universe.sectors.push(sector_a.clone());
        universe.sectors.push(sector_b.clone());

        let mut world = World::new();
        world.insert_entity(
            100,
            "station_arg_wharf_01_macro".into(),
            LiveObjectKind::Station,
            None,
            Vec3::new(10.0, 5.0, 15.0),
            SectorId(1),
            None,
            None,
        );
        world.insert_entity(
            101,
            "ship_arg_s_fighter_01_a_macro".into(),
            LiveObjectKind::ShipSmall,
            None,
            Vec3::new(20.0, -3.0, 12.0),
            SectorId(1),
            None,
            None,
        );
        // Docked ship under station 100
        world.insert_entity(
            102,
            "ship_arg_s_scout_01_a_macro".into(),
            LiveObjectKind::ShipSmall,
            None,
            Vec3::new(10.0, 5.0, 15.0),
            SectorId(1),
            Some(100),
            None,
        );

        let mut view = SectorView3D::default();
        assert_eq!(view.cache_build_count, 0);

        // 1. Initial miss builds cache with expected counts, gate destination, & halo color.
        {
            let c = view.ensure_sector_cache(&sector_a, Some(&world), &universe);
            assert_eq!(c.header_station_count, 1);
            assert_eq!(c.header_ship_count, 1);
            assert_eq!(c.live_entities.len(), 2);
            assert_eq!(c.live_entity(100).unwrap().docked_count, 1);
            assert_eq!(
                c.gate_destinations.get(&ObjectId(10)),
                Some(&(SectorId(2), "Second Contact".to_string()))
            );
            assert!(c.resource_halo_colors.get(&ObjectId(11)).unwrap()[2] > 0.9);
            assert!(c.has_any_active_gates);
            assert!(!c.has_anomalies);
        }
        assert_eq!(view.cache_build_count, 1);

        // 2. Repeated access with identical key hits cache without rebuilding.
        let _ = view.ensure_sector_cache(&sector_a, Some(&world), &universe);
        assert_eq!(view.cache_build_count, 1);

        // 3. snapshot_revision bump invalidates cache.
        view.set_revisions(1, 0);
        let _ = view.ensure_sector_cache(&sector_a, Some(&world), &universe);
        assert_eq!(view.cache_build_count, 2);

        // 4. galaxy_revision bump invalidates cache.
        view.set_revisions(1, 1);
        let _ = view.ensure_sector_cache(&sector_a, Some(&world), &universe);
        assert_eq!(view.cache_build_count, 3);

        // 5. entity_count change invalidates even without revision bump.
        world.insert_entity(
            103,
            "ship_arg_l_destroyer_01_a_macro".into(),
            LiveObjectKind::ShipLarge,
            None,
            Vec3::new(-30.0, 0.0, 0.0),
            SectorId(1),
            None,
            None,
        );
        {
            let c = view.ensure_sector_cache(&sector_a, Some(&world), &universe);
            assert_eq!(c.header_ship_count, 2);
            assert_eq!(c.live_entities.len(), 3);
        }
        assert_eq!(view.cache_build_count, 4);

        // 6. has_world flip (Some -> None) invalidates.
        {
            let c = view.ensure_sector_cache(&sector_a, None, &universe);
            assert_eq!(c.header_station_count, 0);
            assert_eq!(c.header_ship_count, 0);
            assert!(c.live_entities.is_empty());
        }
        assert_eq!(view.cache_build_count, 5);

        // 7. sector_id change invalidates.
        let _ = view.ensure_sector_cache(&sector_b, None, &universe);
        assert_eq!(view.cache_build_count, 6);
    }

    #[test]
    fn squared_distance_picking_matches_exact_distance_and_overlap_priority() {
        // Verify exact mathematical equivalence of `within_overlap_band_sq` across grid.
        for d_i in 0..=80 {
            for b_i in 0..=80 {
                let d = d_i as f32 * 0.5;
                let b = b_i as f32 * 0.5;
                let exact = (d - b).abs() <= 7.0;
                let sq = within_overlap_band_sq(d * d, b * b, 7.0);
                // Guard only far from the floating-point equality boundary 7.0 +/- 1e-4
                if ((d - b).abs() - 7.0).abs() > 1e-3 {
                    assert_eq!(sq, exact, "mismatch for d={d}, b={b}");
                }
            }
        }

        let sector = Sector {
            id: SectorId(1),
            name: "Pick Test".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![],
        };
        let universe = Universe::default();
        let mut world = World::new();
        // Station at origin, ship very slightly offset (projects within ~3px on screen),
        // and a far ship well outside the 22px hit radius.
        world.insert_entity(
            1,
            "station_generic".into(),
            LiveObjectKind::Station,
            None,
            Vec3::new(0.0, 0.0, 0.0),
            SectorId(1),
            None,
            None,
        );
        world.insert_entity(
            2,
            "ship_small".into(),
            LiveObjectKind::ShipSmall,
            None,
            Vec3::new(0.2, 0.0, 0.0),
            SectorId(1),
            None,
            None,
        );
        world.insert_entity(
            3,
            "ship_far".into(),
            LiveObjectKind::ShipSmall,
            None,
            Vec3::new(80.0, 0.0, 0.0),
            SectorId(1),
            None,
            None,
        );

        let cached = CachedSectorData::build(
            SectorCacheKey {
                sector_id: SectorId(1),
                snapshot_revision: 0,
                galaxy_revision: 0,
                has_world: true,
                entity_count: 3,
            },
            &sector,
            Some(&world),
            &universe,
        );
        let mut camera = OrbitCamera::default();
        camera.fit_all(&[Vec3::ZERO, Vec3::new(80.0, 0.0, 0.0)]);
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 800.0));
        let aspect = rect.width() / rect.height();
        let vp = camera.proj_matrix(aspect) * camera.view_matrix();
        let cam_eye = camera.eye();
        let (_, _, cam_forward) = camera.basis();
        let settings = AppSettings::default();

        let sp_station = project_point(vp, rect, Vec3::ZERO, 1.2).unwrap();
        let sp_ship = project_point(vp, rect, Vec3::new(0.2, 0.0, 0.0), 1.2).unwrap();
        assert!(
            sp_station.distance(sp_ship) < 7.0,
            "test setup expects station and ship within 7px overlap band"
        );

        // Station wins over ship within the 7px overlap band even when clicking directly on ship.
        assert_eq!(
            pick_target(
                sp_ship,
                rect,
                vp,
                cam_eye,
                cam_forward,
                cached.sector_radius,
                &sector,
                &cached,
                None,
                None,
                &settings,
            ),
            Some(ClickedTarget::Entity(1))
        );

        // Selected ship (rank 3) wins over station (rank 1) within the overlap band.
        assert_eq!(
            pick_target(
                sp_station,
                rect,
                vp,
                cam_eye,
                cam_forward,
                cached.sector_radius,
                &sector,
                &cached,
                None,
                Some(2),
                &settings,
            ),
            Some(ClickedTarget::Entity(2))
        );

        // Clicking well outside hit radius (> 22px from every icon) returns None.
        let empty_pt = sp_station + Vec2::new(0.0, 60.0);
        assert_eq!(
            pick_target(
                empty_pt,
                rect,
                vp,
                cam_eye,
                cam_forward,
                cached.sector_radius,
                &sector,
                &cached,
                None,
                None,
                &settings,
            ),
            None
        );

        // Hiding stations dynamically filters out entity 1 without rebuilding cache.
        let hidden_stations = AppSettings {
            show_3d_stations: false,
            ..Default::default()
        };
        assert_eq!(
            pick_target(
                sp_station,
                rect,
                vp,
                cam_eye,
                cam_forward,
                cached.sector_radius,
                &sector,
                &cached,
                None,
                None,
                &hidden_stations,
            ),
            Some(ClickedTarget::Entity(2))
        );
    }

    #[test]
    fn decorative_shimmer_repaint_is_gated_on_window_focus() {
        let sector = Sector {
            id: SectorId(1),
            name: "Gate Sector".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![StaticObject {
                id: ObjectId(1),
                kind: StaticObjectKind::Gate,
                position: Vec3::new(80.0, 0.0, 0.0),
                faction: None,
                name: "Active Gate".into(),
                rotation: None,
                is_inactive: false,
                details: vec![],
            }],
        };
        let universe = Universe::default();
        let mut settings = AppSettings::default();
        let mut preview = crate::model_preview::ModelPreviewManager::new(None, None);
        let mut camera = OrbitCamera::default();
        // Settle any initial camera smoothing so only decorative shimmer could request repaint.
        for _ in 0..120 {
            camera.tick(0.05);
        }
        assert!(!camera.tick(0.016));

        let mut view = SectorView3D::default();
        let ctx = egui::Context::default();

        let run_frame =
            |focused: bool,
             view: &mut SectorView3D,
             camera: &mut OrbitCamera,
             settings: &mut AppSettings,
             preview: &mut crate::model_preview::ModelPreviewManager| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                    focused,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    view.show(
                        ui,
                        Some(&sector),
                        camera,
                        None,
                        None,
                        None,
                        &universe,
                        settings,
                        preview,
                        Tr::for_lang(crate::i18n::UiLang::En),
                    );
                });
                out.textures_delta.clear();
                out.viewport_output
                    .get(&egui::ViewportId::ROOT)
                    .map(|o| o.repaint_delay)
                    .unwrap_or(std::time::Duration::MAX)
            };

        // Warm up initial egui layout-settlement frames (egui requests an immediate
        // second pass on first-frame widget sizing before becoming idle).
        for _ in 0..3 {
            let _ = run_frame(false, &mut view, &mut camera, &mut settings, &mut preview);
        }

        // Unfocused window: no 50ms decorative shimmer repaint scheduled.
        let unfocused_delay = run_frame(false, &mut view, &mut camera, &mut settings, &mut preview);
        assert!(
            unfocused_delay > std::time::Duration::from_millis(100),
            "unfocused window must not schedule 50ms shimmer repaint, got {unfocused_delay:?}"
        );

        // Focused window: schedules the ~50ms decorative shimmer repaint.
        let focused_delay = run_frame(true, &mut view, &mut camera, &mut settings, &mut preview);
        assert!(
            focused_delay <= std::time::Duration::from_millis(60),
            "focused window with active gate should schedule 50ms shimmer repaint, got {focused_delay:?}"
        );
    }

    #[test]
    fn vault_visibility_cache_counts_colors_and_pick_priority() {
        use map_domain::world::{VaultKind, VaultState};

        let hide_ships = AppSettings {
            show_3d_ships: false,
            show_3d_stations: true,
            show_3d_vaults: true,
            ..Default::default()
        };
        assert!(is_live_entity_visible(
            &LiveObjectKind::Vault,
            false,
            &hide_ships
        ));
        assert!(!is_live_entity_visible(
            &LiveObjectKind::ShipSmall,
            false,
            &hide_ships
        ));

        let hide_vaults = AppSettings {
            show_3d_ships: true,
            show_3d_stations: true,
            show_3d_vaults: false,
            ..Default::default()
        };
        assert!(!is_live_entity_visible(
            &LiveObjectKind::Vault,
            false,
            &hide_vaults
        ));
        assert!(is_live_entity_visible(
            &LiveObjectKind::ShipSmall,
            false,
            &hide_vaults
        ));

        let mut universe = Universe::default();
        universe
            .faction_strings
            .insert("ownerless".into(), FactionId(9));
        let sector = Sector {
            id: SectorId(1),
            name: "Vault Sector".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![],
        };
        let mut world = World::new();
        world.insert_entity(
            10,
            "station_arg_wharf_01_macro".into(),
            LiveObjectKind::Station,
            None,
            Vec3::new(0.0, 0.0, 0.0),
            SectorId(1),
            None,
            Some("STA-001".into()),
        );
        world.insert_entity(
            20,
            "landmarks_vault_01_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            Vec3::new(0.0, 12.0, 0.0),
            SectorId(1),
            None,
            Some("VLT-001".into()),
        );
        world.vault_states.insert(
            20,
            VaultState {
                kind: VaultKind::DataVault,
                is_opened: false,
                has_unlocked_tag: false,
                known_to_player: true,
                remaining_pickups: 2,
                has_data_leak: true,
                blueprint_ids: Vec::new(),
            },
        );
        world.insert_entity(
            21,
            "landmarks_erlking_vault_02_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            Vec3::new(40.0, 0.0, 0.0),
            SectorId(1),
            None,
            Some("VLT-002".into()),
        );
        world.vault_states.insert(
            21,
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

        let key = SectorCacheKey {
            sector_id: SectorId(1),
            snapshot_revision: 1,
            galaxy_revision: 1,
            has_world: true,
            entity_count: 3,
        };
        let cached = CachedSectorData::build(key, &sector, Some(&world), &universe);
        assert_eq!(cached.header_station_count, 1);
        assert_eq!(
            cached.header_ship_count, 0,
            "vaults must not inflate ship count"
        );
        assert_eq!(cached.header_vault_closed_count, 1);
        assert_eq!(cached.header_vault_opened_count, 1);
        assert!(cached.has_unopened_vaults);
        assert_eq!(cached.live_entity(20).unwrap().color, theme::VAULT_CLOSED);
        assert_eq!(cached.live_entity(20).unwrap().icon, IconId::VaultClosed);
        assert_eq!(cached.live_entity(21).unwrap().color, theme::VAULT_OPENED);
        assert_eq!(cached.live_entity(21).unwrap().icon, IconId::VaultOpened);

        // Vault (rank 2) beats overlapping station (rank 1) during pick_target.
        let mut cam = OrbitCamera::default();
        cam.target = Vec3::ZERO;
        cam.distance = 200.0;
        cam.yaw = 0.0;
        cam.pitch = 1.4;
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let aspect = rect.width() / rect.height();
        let vp = cam.proj_matrix(aspect) * cam.view_matrix();
        let cam_eye = cam.eye();
        let (_, _, cam_forward) = cam.basis();
        let sp_vault = project_point(vp, rect, Vec3::new(0.0, 12.0, 0.0), 1.2).unwrap();
        assert_eq!(
            pick_target(
                sp_vault,
                rect,
                vp,
                cam_eye,
                cam_forward,
                cached.sector_radius,
                &sector,
                &cached,
                None,
                None,
                &hide_ships,
            ),
            Some(ClickedTarget::Entity(20))
        );
        // When vaults are hidden, station underneath is picked instead.
        assert_eq!(
            pick_target(
                sp_vault,
                rect,
                vp,
                cam_eye,
                cam_forward,
                cached.sector_radius,
                &sector,
                &cached,
                None,
                None,
                &hide_vaults,
            ),
            Some(ClickedTarget::Entity(10))
        );
    }

    #[test]
    fn satellite_visibility_header_count_and_xl_combat_pick_priority() {
        let show_sats = AppSettings {
            show_3d_ships: false,
            show_3d_satellites: true,
            ..Default::default()
        };
        assert!(is_live_entity_visible(
            &LiveObjectKind::Satellite,
            false,
            &show_sats
        ));
        assert!(!is_live_entity_visible(
            &LiveObjectKind::ShipSmall,
            false,
            &show_sats
        ));

        let hide_sats = AppSettings {
            show_3d_ships: true,
            show_3d_satellites: false,
            ..Default::default()
        };
        assert!(!is_live_entity_visible(
            &LiveObjectKind::Satellite,
            false,
            &hide_sats
        ));
        assert!(is_live_entity_visible(
            &LiveObjectKind::ShipSmall,
            false,
            &hide_sats
        ));

        let mut universe = Universe::default();
        universe
            .faction_strings
            .insert("player".into(), FactionId(1));
        let sector = Sector {
            id: SectorId(2),
            name: "Sat Sector".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![],
        };
        let mut world = World::new();
        world.insert_entity(
            1,
            "eq_arg_satellite_01_macro".into(),
            LiveObjectKind::Satellite,
            Some(FactionId(1)),
            Vec3::new(0.0, 2.0, 0.0),
            SectorId(2),
            None,
            Some("SAT-001".into()),
        );
        world.insert_entity(
            2,
            "eq_arg_satellite_02_macro".into(),
            LiveObjectKind::Satellite,
            Some(FactionId(1)),
            Vec3::new(15.0, 0.0, 0.0),
            SectorId(2),
            None,
            Some("SAT-002".into()),
        );
        world.insert_entity(
            3,
            "ship_ter_xl_battleship_01_a_macro".into(),
            LiveObjectKind::ShipExtraLarge,
            Some(FactionId(1)),
            Vec3::new(0.0, 0.0, 0.0),
            SectorId(2),
            None,
            Some("ASG-001".into()),
        );
        world.insert_entity(
            4,
            "ship_gen_xs_lasertower_01_a_macro".into(),
            LiveObjectKind::ShipExtraSmall,
            Some(FactionId(1)),
            Vec3::new(0.0, 3.0, 0.0),
            SectorId(2),
            None,
            Some("LTW-001".into()),
        );

        let key = SectorCacheKey {
            sector_id: SectorId(2),
            snapshot_revision: 1,
            galaxy_revision: 1,
            has_world: true,
            entity_count: 4,
        };
        let cached = CachedSectorData::build(key, &sector, Some(&world), &universe);
        assert_eq!(cached.header_station_count, 0);
        // Satellites (1, 2) excluded; XL battleship (3) and lasertower ship_xs (4) counted.
        assert_eq!(cached.header_ship_count, 2);
        assert_eq!(cached.live_entity(1).unwrap().icon, IconId::Satellite);
        assert_eq!(cached.live_entity(2).unwrap().icon, IconId::Satellite);
        assert_eq!(cached.live_entity(3).unwrap().icon, IconId::XlCombat);
        assert_eq!(cached.live_entity(4).unwrap().icon, IconId::Turret);

        // XlCombat (rank 2) beats overlapping deployables (rank 0) during pick_target.
        let mut cam = OrbitCamera::default();
        cam.target = Vec3::ZERO;
        cam.distance = 200.0;
        cam.yaw = 0.0;
        cam.pitch = 1.4;
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let aspect = rect.width() / rect.height();
        let vp = cam.proj_matrix(aspect) * cam.view_matrix();
        let cam_eye = cam.eye();
        let (_, _, cam_forward) = cam.basis();
        let sp_center = project_point(vp, rect, Vec3::ZERO, 1.2).unwrap();
        let show_all = AppSettings::default();
        assert_eq!(
            pick_target(
                sp_center,
                rect,
                vp,
                cam_eye,
                cam_forward,
                cached.sector_radius,
                &sector,
                &cached,
                None,
                None,
                &show_all,
            ),
            Some(ClickedTarget::Entity(3))
        );
        // When ships are hidden, satellite at the same screen spot is picked instead.
        assert_eq!(
            pick_target(
                sp_center,
                rect,
                vp,
                cam_eye,
                cam_forward,
                cached.sector_radius,
                &sector,
                &cached,
                None,
                None,
                &show_sats,
            ),
            Some(ClickedTarget::Entity(1))
        );
    }
}

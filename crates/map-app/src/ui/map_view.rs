use std::collections::{HashMap, HashSet};

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Stroke, Vec2};
use glam::Vec2 as GVec2;
use map_domain::filter::{FilterHit, MapFilterMode};
use map_domain::ids::{ClusterId, FactionId, SectorId};
use map_domain::resources::ResourceTier;
use map_domain::universe::{GateType, Universe};
use map_domain::world::{LiveObjectKind, World};

use crate::settings::AppSettings;
use crate::theme;

/// Pixel-space layout offset for a sector inside its cluster.
fn hex_offset_pixels(index: u32, total: u32, r: f32) -> Vec2 {
    match (total, index) {
        (1, _) => Vec2::ZERO,
        (2, 0) => Vec2::new(-r * 0.5, 0.0),
        (2, 1) => Vec2::new(r * 0.5, 0.0),
        (3, 0) => Vec2::new(0.0, -r * 0.6),
        (3, 1) => Vec2::new(-r * 0.55, r * 0.4),
        (3, 2) => Vec2::new(r * 0.55, r * 0.4),
        (_, i) => {
            let theta = i as f32 / total as f32 * std::f32::consts::TAU;
            Vec2::new(r * theta.cos(), r * theta.sin())
        }
    }
}

fn faction_fill(universe: &Universe, id: FactionId) -> Color32 {
    let base = crate::colors::faction_color(universe, id);
    Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 74)
}

fn faction_border(universe: &Universe, id: FactionId) -> Color32 {
    let base = crate::colors::faction_color(universe, id);
    Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 175)
}

fn tier_color(tier: ResourceTier) -> Color32 {
    match tier {
        ResourceTier::VeryHigh | ResourceTier::High => theme::SUCCESS_GREEN,
        ResourceTier::Medium => theme::ACCENT,
        ResourceTier::Low => theme::WARN_AMBER,
        ResourceTier::VeryLow => theme::TEXT_MUTED,
    }
}

fn filter_tooltip_ui(
    ui: &mut egui::Ui,
    sector_name: &str,
    hits: &[FilterHit],
    universe: &Universe,
    world: Option<&World>,
    ownerless_fid: Option<FactionId>,
) {
    ui.label(
        egui::RichText::new(sector_name)
            .size(13.0)
            .strong()
            .color(theme::TEXT_PRIMARY),
    );
    for hit in hits.iter().take(12) {
        ui.separator();
        match hit {
            FilterHit::Entity(eid) => {
                let Some(world) = world else { continue };
                let name = crate::colors::resolve_entity_label_without_code(world, universe, *eid);
                if !name.is_empty() {
                    ui.label(
                        egui::RichText::new(name)
                            .size(12.0)
                            .color(theme::TEXT_PRIMARY),
                    );
                }
                ui.horizontal(|ui| {
                    if let Some(code) = world.codes.get(eid) {
                        ui.label(
                            egui::RichText::new(code)
                                .size(10.5)
                                .monospace()
                                .color(theme::TEXT_MUTED),
                        );
                    }
                    if let Some(fid) = world.factions.get(eid) {
                        if Some(*fid) != ownerless_fid {
                            let f_col = crate::colors::faction_color(universe, *fid);
                            let f_name = crate::colors::faction_name(universe, *fid);
                            ui.label(egui::RichText::new("·").color(theme::TEXT_FAINT));
                            ui.label(egui::RichText::new(f_name).size(11.0).color(f_col));
                        }
                    }
                });
            }
            FilterHit::Resource(res) => {
                let ware = universe
                    .ware_names
                    .get(&res.ware)
                    .cloned()
                    .unwrap_or_else(|| title_case(&res.ware));
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(ware)
                            .size(12.0)
                            .color(theme::TEXT_PRIMARY),
                    );
                    theme::pill_badge(ui, res.tier.label(), tier_color(res.tier));
                    ui.label(
                        egui::RichText::new(format!("×{}", res.amount))
                            .size(11.0)
                            .monospace()
                            .color(theme::TEXT_MUTED),
                    );
                });
            }
        }
    }
    if hits.len() > 12 {
        ui.separator();
        ui.label(
            egui::RichText::new(format!("+{} more matches", hits.len() - 12))
                .size(10.5)
                .color(theme::TEXT_MUTED),
        );
    }
}

fn normal_tooltip_ui(
    ui: &mut egui::Ui,
    sector: &map_domain::universe::Sector,
    universe: &Universe,
    world: Option<&World>,
    player_fid: Option<FactionId>,
    is_player_here: bool,
) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(&sector.name)
                .size(13.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        if is_player_here {
            theme::pill_badge(ui, "YOU", theme::PLAYER_CYAN);
        }
    });
    if let Some(cid) = sector.cluster_id {
        if let Some(cl) = universe.clusters.iter().find(|c| c.id == cid) {
            if !cl.name.is_empty() && cl.name != sector.name {
                ui.label(
                    egui::RichText::new(&cl.name)
                        .size(10.5)
                        .color(theme::TEXT_MUTED),
                );
            }
        }
    }
    if let Some(fid) = sector.faction {
        let f_col = crate::colors::faction_color(universe, fid);
        let f_name = crate::colors::faction_name(universe, fid);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("●").size(9.0).color(f_col));
            ui.label(egui::RichText::new(f_name).size(11.5).color(f_col));
        });
    } else {
        ui.label(
            egui::RichText::new("Unclaimed Space")
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
    }

    if let Some(w) = world {
        let (mut stations, mut ships, mut player_assets) = (0usize, 0usize, 0usize);
        let (mut has_wharf, mut has_shipyard, mut has_trade) = (false, false, false);
        for &eid in w.entities_in_sector(sector.id) {
            if w.wreck_entities.contains(&eid) {
                continue;
            }
            if player_fid.is_some() && w.factions.get(&eid).copied() == player_fid {
                player_assets += 1;
            }
            if w.parent_of(eid).is_some() {
                continue;
            }
            match w.kinds.get(&eid) {
                Some(LiveObjectKind::Station) => {
                    stations += 1;
                    if w.wharf_stations.contains(&eid) {
                        has_wharf = true;
                    }
                    if w.shipyard_stations.contains(&eid) {
                        has_shipyard = true;
                    }
                    if w.trade_stations.contains(&eid) {
                        has_trade = true;
                    }
                }
                Some(_) => ships += 1,
                None => {}
            }
        }
        if stations > 0 || ships > 0 || player_assets > 0 {
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new(format!(
                    "{stations} stations · {ships} ships{}",
                    if player_assets > 0 {
                        format!(" · {player_assets} player")
                    } else {
                        String::new()
                    }
                ))
                .size(11.0)
                .color(theme::TEXT_SECONDARY),
            );
        }
        if has_shipyard || has_wharf || has_trade {
            ui.horizontal(|ui| {
                if has_shipyard {
                    theme::pill_badge(ui, "Shipyard", theme::ACCENT);
                }
                if has_wharf {
                    theme::pill_badge(ui, "Wharf", theme::SUCCESS_GREEN);
                }
                if has_trade {
                    theme::pill_badge(ui, "Trade", theme::WARN_AMBER);
                }
            });
        }
    }

    ui.add_space(2.0);
    ui.label(
        egui::RichText::new("Double-click for 3D Sector View")
            .size(10.0)
            .color(theme::TEXT_FAINT),
    );
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Returns quadratic bezier control point in universe space, or None if straight.
fn route_ctrl_point(
    from: GVec2,
    to: GVec2,
    obstacles: &[GVec2],
    clearance: f32,
    from_id: u32,
    to_id: u32,
) -> Option<GVec2> {
    let line = to - from;
    let clearance_sq = clearance * clearance;

    let mut left: f32 = 0.0;
    let mut right: f32 = 0.0;
    for &obs in obstacles {
        let ab = line;
        let ap = obs - from;
        let len_sq = ab.dot(ab);
        let dist_sq = if len_sq < 1e-6 {
            ap.length_squared()
        } else {
            let t = (ap.dot(ab) / len_sq).clamp(0.0, 1.0);
            (obs - (from + ab * t)).length_squared()
        };
        if dist_sq < clearance_sq {
            if line.x * ap.y - line.y * ap.x >= 0.0 {
                left += 1.0;
            } else {
                right += 1.0;
            }
        }
    }

    if left == 0.0 && right == 0.0 {
        return None;
    }

    let line_len = line.length().max(1e-6);
    let perp = GVec2::new(-line.y, line.x) / line_len;
    let sign: f32 = if left != right {
        if left > right { -1.0 } else { 1.0 }
    } else if from_id < to_id {
        1.0
    } else {
        -1.0
    };
    let mid = (from + to) * 0.5;
    Some(mid + perp * (line_len * 0.25 * sign))
}

fn draw_connection(
    painter: &egui::Painter,
    fp: Pos2,
    tp: Pos2,
    ctrl_screen: Option<Pos2>,
    color: Color32,
    width: f32,
) {
    match ctrl_screen {
        None => {
            painter.line_segment([fp, tp], Stroke::new(width, color));
        }
        Some(ctrl) => {
            let pts: Vec<Pos2> = (0..=14)
                .map(|i| {
                    let t = i as f32 / 14.0;
                    let u = 1.0 - t;
                    Pos2::new(
                        u * u * fp.x + 2.0 * u * t * ctrl.x + t * t * tp.x,
                        u * u * fp.y + 2.0 * u * t * ctrl.y + t * t * tp.y,
                    )
                })
                .collect();
            painter.add(egui::Shape::line(pts, Stroke::new(width, color)));
        }
    }
}

fn draw_dotted_flow(
    painter: &egui::Painter,
    fp: Pos2,
    tp: Pos2,
    ctrl_screen: Option<Pos2>,
    color: Color32,
    time: f32,
    width: f32,
) {
    const NUM_DASHES: usize = 16;
    const DASH_LEN: f32 = 0.028;
    const SPEED: f32 = 0.055;

    let sample = |t: f32| -> Pos2 {
        match ctrl_screen {
            None => Pos2::new(fp.x + (tp.x - fp.x) * t, fp.y + (tp.y - fp.y) * t),
            Some(c) => {
                let u = 1.0 - t;
                Pos2::new(
                    u * u * fp.x + 2.0 * u * t * c.x + t * t * tp.x,
                    u * u * fp.y + 2.0 * u * t * c.y + t * t * tp.y,
                )
            }
        }
    };
    let phase = (time * SPEED).rem_euclid(1.0);
    for i in 0..NUM_DASHES {
        let t0 = ((i as f32 / NUM_DASHES as f32) + phase).rem_euclid(1.0);
        let t1 = (t0 + DASH_LEN).rem_euclid(1.0);
        if t1 < t0 || t0 < 0.04 || t1 > 0.96 {
            continue;
        }
        painter.line_segment([sample(t0), sample(t1)], Stroke::new(width, color));
    }
}

struct CachedRoute {
    from: SectorId,
    to: SectorId,
    gate_type: GateType,
    bidirectional_sh: bool,
    ctrl_u: Option<GVec2>,
}

pub struct MapView {
    pub pan: Vec2,
    pub zoom: f32,
    min_zoom: f32,
    fit_pending: bool,
    last_rect_size: Vec2,

    // Smooth animated navigation target (triggered by search / player locate / connection jump)
    anim_goal_pan: Option<Vec2>,
    anim_goal_zoom: Option<f32>,
    pending_focus_sector: Option<SectorId>,

    // Cached obstacle-avoiding connection routes in universe space
    route_cache_key: (usize, usize),
    cached_routes: Vec<CachedRoute>,
}

impl Default for MapView {
    fn default() -> Self {
        Self {
            pan: Vec2::ZERO,
            zoom: 4.0,
            min_zoom: 1.0,
            fit_pending: true,
            last_rect_size: Vec2::ZERO,
            anim_goal_pan: None,
            anim_goal_zoom: None,
            pending_focus_sector: None,
            route_cache_key: (0, 0),
            cached_routes: Vec::new(),
        }
    }
}

impl MapView {
    pub fn universe_to_screen(&self, rect: Rect, pos: GVec2) -> Pos2 {
        let center = rect.center();
        Pos2::new(
            center.x + self.pan.x + pos.x * self.zoom,
            center.y + self.pan.y - pos.y * self.zoom,
        )
    }

    /// Schedule a fit-to-universe reset on the next frame (used by `F` / `Fit` button).
    pub fn request_fit(&mut self) {
        self.fit_pending = true;
        self.anim_goal_pan = None;
        self.anim_goal_zoom = None;
        self.pending_focus_sector = None;
    }

    /// Smoothly glide the 2D map to center and zoom comfortably onto `sector_id`.
    pub fn focus_sector(&mut self, sector_id: SectorId) {
        self.pending_focus_sector = Some(sector_id);
        self.fit_pending = false;
    }

    /// Step zoom in (`factor > 1.0`) or out (`factor < 1.0`) around viewport center.
    pub fn zoom_by(&mut self, factor: f32) {
        let old = self.zoom;
        let next = (old * factor).clamp(self.min_zoom, 400.0);
        let scale = next / old;
        self.zoom = next;
        self.pan *= scale;
        self.anim_goal_pan = None;
        self.anim_goal_zoom = None;
    }

    fn fit_to(&mut self, universe: &Universe, rect: Rect) {
        if universe.sectors.is_empty() {
            return;
        }
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_z = f32::INFINITY;
        let mut max_z = f32::NEG_INFINITY;
        for s in &universe.sectors {
            min_x = min_x.min(s.map_position.x);
            max_x = max_x.max(s.map_position.x);
            min_z = min_z.min(s.map_position.y);
            max_z = max_z.max(s.map_position.y);
        }
        let span_x = (max_x - min_x).max(1.0);
        let span_z = (max_z - min_z).max(1.0);
        let margin = 0.14;
        self.zoom = ((rect.width() / span_x).min(rect.height() / span_z) * (1.0 - margin))
            .clamp(1.0, 400.0);
        self.min_zoom = (self.zoom * 0.75).max(0.5);
        let cx = (min_x + max_x) / 2.0;
        let cz = (min_z + max_z) / 2.0;
        self.pan = Vec2::new(-cx * self.zoom, cz * self.zoom);
    }

    fn ensure_route_cache(&mut self, universe: &Universe) {
        let key = (universe.sectors.len(), universe.connections.len());
        if self.route_cache_key == key && !self.cached_routes.is_empty() {
            return;
        }
        self.route_cache_key = key;
        self.cached_routes.clear();

        let sh_pairs: HashSet<(SectorId, SectorId)> = universe
            .connections
            .iter()
            .filter(|c| matches!(c.gate_type, GateType::Superhighway))
            .map(|c| (c.from, c.to))
            .collect();

        let all_positions: Vec<(SectorId, GVec2)> = universe
            .sectors
            .iter()
            .map(|s| (s.id, s.map_position))
            .collect();
        let obstacle_clearance_u = 3.0_f32;

        for conn in &universe.connections {
            let (Some(from_s), Some(to_s)) = (universe.sector(conn.from), universe.sector(conn.to))
            else {
                continue;
            };
            let is_sh = matches!(conn.gate_type, GateType::Superhighway);
            let reverse_exists = is_sh && sh_pairs.contains(&(conn.to, conn.from));
            if is_sh && reverse_exists && conn.from.0 > conn.to.0 {
                continue;
            }
            let obstacles_u: Vec<GVec2> = all_positions
                .iter()
                .filter(|(id, _)| *id != conn.from && *id != conn.to)
                .map(|(_, p)| *p)
                .collect();
            let ctrl_u = route_ctrl_point(
                from_s.map_position,
                to_s.map_position,
                &obstacles_u,
                obstacle_clearance_u,
                conn.from.0,
                conn.to.0,
            );
            self.cached_routes.push(CachedRoute {
                from: conn.from,
                to: conn.to,
                gate_type: conn.gate_type.clone(),
                bidirectional_sh: reverse_exists,
                ctrl_u,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        universe: &Universe,
        world: Option<&World>,
        selected: Option<SectorId>,
        player_sector: Option<SectorId>,
        filter_mode: MapFilterMode,
        filter: Option<&HashMap<SectorId, Vec<FilterHit>>>,
        settings: &AppSettings,
    ) -> MapViewResponse {
        let avail = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(avail, Sense::click_and_drag());

        // Fit ONLY on initial load (or explicit request_fit) — never wipe out
        // user pan/zoom when opening or closing the side inspector panel!
        if self.fit_pending && rect.width() > 10.0 && rect.height() > 10.0 {
            self.fit_to(universe, rect);
            self.fit_pending = false;
        }
        self.last_rect_size = rect.size();

        // Resolve pending focus_sector into smooth animation goals
        if let Some(target_sid) = self.pending_focus_sector.take() {
            if let Some(sec) = universe.sector(target_sid) {
                let target_zoom = self.zoom.max(11.0).clamp(self.min_zoom, 400.0);
                let hex_r = (target_zoom * 3.0).clamp(12.0, 80.0);
                let off =
                    hex_offset_pixels(sec.index_in_cluster, sec.cluster_sector_count, hex_r * 2.0);
                let goal_pan = Vec2::new(
                    -sec.map_position.x * target_zoom - off.x,
                    sec.map_position.y * target_zoom - off.y,
                );
                self.anim_goal_zoom = Some(target_zoom);
                self.anim_goal_pan = Some(goal_pan);
            }
        }

        // Smooth animated pan/zoom tick
        if let (Some(g_pan), Some(g_zoom)) = (self.anim_goal_pan, self.anim_goal_zoom) {
            let dt = ui.input(|i| i.unstable_dt).clamp(0.0, 0.1);
            let t = 1.0 - (-11.0 * dt).exp();
            self.pan += (g_pan - self.pan) * t;
            self.zoom += (g_zoom - self.zoom) * t;
            if (g_pan - self.pan).length() < 0.5 && (g_zoom - self.zoom).abs() < 0.02 {
                self.pan = g_pan;
                self.zoom = g_zoom;
                self.anim_goal_pan = None;
                self.anim_goal_zoom = None;
            } else {
                ui.ctx().request_repaint();
            }
        }

        let painter = ui.painter_at(rect);

        // ── 1. Deep-Space Background + Subtle Tactical Coordinate Grid ────
        painter.rect_filled(rect, 0.0, theme::BG_VOID);
        draw_tactical_grid(&painter, rect, self.pan, self.zoom);

        // Clean empty-state onboarding when no X4 installation was detected
        if universe.sectors.is_empty() {
            draw_empty_universe_overlay(ui, rect);
            return MapViewResponse {
                clicked_sector: None,
                double_clicked_sector: None,
                clicked_empty: false,
                clear_filter_clicked: false,
                response,
            };
        }

        self.ensure_route_cache(universe);

        let player_faction_id = universe.faction_strings.get("player").copied();
        let ownerless_fid = universe.faction_strings.get("ownerless").copied();

        let hex_r = (self.zoom * 3.0).clamp(12.0, 80.0);
        let sector_layout_r = hex_r * 2.0;

        // Precompute sector screen positions once in both Vec and O(1) HashMap
        let mut sector_pos_map: HashMap<SectorId, Pos2> =
            HashMap::with_capacity(universe.sectors.len());
        let sector_screens: Vec<(SectorId, Pos2)> = universe
            .sectors
            .iter()
            .map(|s| {
                let cluster_center = self.universe_to_screen(rect, s.map_position);
                let offset =
                    hex_offset_pixels(s.index_in_cluster, s.cluster_sector_count, sector_layout_r);
                let pos = Pos2::new(cluster_center.x + offset.x, cluster_center.y + offset.y);
                sector_pos_map.insert(s.id, pos);
                (s.id, pos)
            })
            .collect();

        // Hit detection (hover + click + double-click)
        let hit_r = hex_r + 3.0;
        let hovered_sector: Option<SectorId> = response.hover_pos().and_then(|ptr| {
            sector_screens
                .iter()
                .filter(|(_, p)| (*p - ptr).length() < hit_r)
                .min_by(|(_, a), (_, b)| {
                    (*a - ptr)
                        .length()
                        .partial_cmp(&(*b - ptr).length())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(id, _)| *id)
        });

        if hovered_sector.is_some() && !response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let clicked_pos = response
            .clicked()
            .then(|| response.interact_pointer_pos())
            .flatten();
        let dbl_clicked_pos = response
            .double_clicked()
            .then(|| response.interact_pointer_pos())
            .flatten();

        let pick_at = |ptr: Pos2| -> Option<SectorId> {
            sector_screens
                .iter()
                .filter(|(_, p)| (*p - ptr).length() < hit_r)
                .min_by(|(_, a), (_, b)| {
                    (*a - ptr)
                        .length()
                        .partial_cmp(&(*b - ptr).length())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(id, _)| *id)
        };
        let clicked_sector = clicked_pos.and_then(pick_at);
        let double_clicked_sector = dbl_clicked_pos.and_then(pick_at);

        // ── 2. Multi-Sector Cluster Hexagons ──────────────────────────────
        let mut cluster_sector_counts: HashMap<ClusterId, u32> = HashMap::new();
        for s in &universe.sectors {
            if let Some(cid) = s.cluster_id {
                cluster_sector_counts.insert(cid, s.cluster_sector_count);
            }
        }

        for cluster in &universe.clusters {
            let count = cluster_sector_counts.get(&cluster.id).copied().unwrap_or(0);
            if count < 2 {
                continue;
            }
            let center = self.universe_to_screen(rect, cluster.map_position);
            let count_scale = if count == 2 { 0.85 } else { 1.0 };
            let r_pixels = ((sector_layout_r + hex_r) / 0.866 + 4.0) * 0.8 * count_scale;
            if !rect.expand(r_pixels + 40.0).contains(center) {
                continue;
            }
            let pts: Vec<Pos2> = (0..6)
                .map(|i| {
                    let a = std::f32::consts::FRAC_PI_3 * i as f32;
                    Pos2::new(center.x + r_pixels * a.cos(), center.y + r_pixels * a.sin())
                })
                .collect();
            painter.add(egui::Shape::convex_polygon(
                pts,
                Color32::from_rgba_unmultiplied(30, 44, 74, 34),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(78, 102, 148, 76)),
            ));
            if settings.show_cluster_labels && hex_r >= 14.0 {
                painter.text(
                    Pos2::new(center.x, center.y - r_pixels - 4.0),
                    egui::Align2::CENTER_BOTTOM,
                    &cluster.name,
                    FontId::proportional(10.0),
                    theme::with_alpha(theme::TEXT_MUTED, 190),
                );
            }
        }

        // ── 3. Cached Gate & Superhighway Connections ─────────────────────
        let time = ui.input(|i| i.time) as f32;
        let mut has_animated_sh = false;
        let active_focus = hovered_sector.or(selected);

        for route in &self.cached_routes {
            let (Some(&fp), Some(&tp)) = (
                sector_pos_map.get(&route.from),
                sector_pos_map.get(&route.to),
            ) else {
                continue;
            };
            let ctrl_screen = route.ctrl_u.map(|cu| self.universe_to_screen(rect, cu));
            let is_highlighted = active_focus == Some(route.from) || active_focus == Some(route.to);

            match route.gate_type {
                GateType::Standard => {
                    let (col, width) = if is_highlighted {
                        (theme::with_alpha(theme::ACCENT, 220), 2.0)
                    } else if filter.is_some() {
                        (Color32::from_rgba_unmultiplied(64, 82, 118, 70), 1.0)
                    } else {
                        (theme::with_alpha(theme::GATE_BLUE, 125), 1.2)
                    };
                    draw_connection(&painter, fp, tp, ctrl_screen, col, width);
                }
                GateType::Superhighway if route.bidirectional_sh => {
                    let (col, width) = if is_highlighted {
                        (
                            theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.25),
                            3.0,
                        )
                    } else {
                        (theme::with_alpha(theme::GATE_GREEN, 200), 2.2)
                    };
                    draw_connection(&painter, fp, tp, ctrl_screen, col, width);
                }
                GateType::Superhighway => {
                    let col = if is_highlighted {
                        theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.25)
                    } else {
                        theme::GATE_GREEN
                    };
                    let t = if settings.animate_highways { time } else { 0.0 };
                    draw_dotted_flow(
                        &painter,
                        fp,
                        tp,
                        ctrl_screen,
                        col,
                        t,
                        if is_highlighted { 2.6 } else { 2.0 },
                    );
                    if settings.animate_highways {
                        has_animated_sh = true;
                    }
                }
            }
        }

        if has_animated_sh {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }

        // ── 4. Sector Hexagons, Beacons, Labels & Count Badges ────────────
        for (sector, &(_, screen_pos)) in universe.sectors.iter().zip(sector_screens.iter()) {
            if !rect.expand(hex_r + 60.0).contains(screen_pos) {
                continue;
            }
            let is_selected = selected == Some(sector.id);
            let is_hovered = hovered_sector == Some(sector.id);
            let is_player_here = player_sector == Some(sector.id);
            let filtered_out = filter.map(|f| !f.contains_key(&sector.id)).unwrap_or(false);
            let is_filter_match = filter.is_some() && !filtered_out;

            // Preserve faction or filter fill even when selected!
            let fill_color = if filtered_out {
                Color32::from_rgba_unmultiplied(20, 26, 38, 130)
            } else if is_filter_match {
                theme::with_alpha(theme::FILTER_MATCH, if is_hovered { 185 } else { 145 })
            } else if let Some(fid) = sector.faction {
                let c = faction_fill(universe, fid);
                if is_hovered {
                    theme::with_alpha(c, 120)
                } else {
                    c
                }
            } else if is_hovered {
                theme::BG_HOVER
            } else {
                theme::with_alpha(theme::BG_SURFACE, 210)
            };

            let (border_color, border_width) = if is_selected {
                (theme::SELECTION, 2.4)
            } else if is_hovered {
                (theme::ACCENT, 2.0)
            } else if is_filter_match {
                (theme::FILTER_MATCH, 1.8)
            } else if filtered_out {
                (theme::with_alpha(theme::BORDER_SUBTLE, 140), 1.0)
            } else if let Some(fid) = sector.faction {
                (faction_border(universe, fid), 1.3)
            } else {
                (theme::BORDER, 1.1)
            };

            // Outer glow ring for selected, filter-matched, or player sector
            if is_selected {
                let outer_r = hex_r + 4.5;
                let outer_pts: Vec<Pos2> = (0..6)
                    .map(|i| {
                        let a = std::f32::consts::FRAC_PI_3 * i as f32;
                        Pos2::new(
                            screen_pos.x + outer_r * a.cos(),
                            screen_pos.y + outer_r * a.sin(),
                        )
                    })
                    .collect();
                painter.add(egui::Shape::convex_polygon(
                    outer_pts,
                    theme::with_alpha(theme::SELECTION, 28),
                    Stroke::new(1.2, theme::with_alpha(theme::SELECTION, 145)),
                ));
            } else if is_player_here {
                let outer_r = hex_r + 4.0;
                let outer_pts: Vec<Pos2> = (0..6)
                    .map(|i| {
                        let a = std::f32::consts::FRAC_PI_3 * i as f32;
                        Pos2::new(
                            screen_pos.x + outer_r * a.cos(),
                            screen_pos.y + outer_r * a.sin(),
                        )
                    })
                    .collect();
                painter.add(egui::Shape::convex_polygon(
                    outer_pts,
                    theme::with_alpha(theme::PLAYER_CYAN, 26),
                    Stroke::new(1.4, theme::with_alpha(theme::PLAYER_CYAN, 210)),
                ));
            }

            // Sector flat-top hexagon
            let pts: Vec<Pos2> = (0..6)
                .map(|i| {
                    let a = std::f32::consts::FRAC_PI_3 * i as f32;
                    Pos2::new(
                        screen_pos.x + hex_r * a.cos(),
                        screen_pos.y + hex_r * a.sin(),
                    )
                })
                .collect();
            painter.add(egui::Shape::convex_polygon(
                pts,
                fill_color,
                Stroke::new(border_width, border_color),
            ));

            // Player indicator dot at top vertex of player's current sector
            if is_player_here {
                let beacon_pos = Pos2::new(screen_pos.x, screen_pos.y - hex_r - 1.0);
                painter.circle_filled(beacon_pos, 4.0, theme::BG_VOID);
                painter.circle_filled(beacon_pos, 2.8, theme::PLAYER_CYAN);
            }

            // Sector name label with subtle dark pill backing so routes don't obscure text
            let show_label =
                hex_r >= 13.5 || is_selected || is_hovered || is_filter_match || is_player_here;
            if show_label {
                let label_col = if is_selected {
                    theme::SELECTION
                } else if is_hovered {
                    Color32::WHITE
                } else if filtered_out {
                    theme::with_alpha(theme::TEXT_FAINT, 150)
                } else {
                    theme::TEXT_PRIMARY
                };
                let font_size = (hex_r * 0.42).clamp(9.0, 12.0);
                let galley = painter.layout_no_wrap(
                    sector.name.clone(),
                    FontId::proportional(font_size),
                    label_col,
                );
                let pill_sz = galley.size() + Vec2::new(6.0, 2.0);
                let pill_pos =
                    Pos2::new(screen_pos.x - pill_sz.x * 0.5, screen_pos.y + hex_r + 2.0);
                let pill_rect = Rect::from_min_size(pill_pos, pill_sz);
                painter.rect_filled(
                    pill_rect,
                    CornerRadius::same(3),
                    theme::with_alpha(theme::BG_VOID, 185),
                );
                painter.galley(pill_rect.min + Vec2::new(3.0, 1.0), galley, label_col);
            }

            // Count badges (collision-free spacing & LOD at low zoom)
            if settings.show_map_badges && (hex_r >= 14.5 || is_selected || is_hovered) {
                let total_count = world
                    .map(|w| {
                        w.entities_in_sector(sector.id)
                            .iter()
                            .filter(|eid| !w.wreck_entities.contains(*eid))
                            .count()
                    })
                    .unwrap_or(0);
                let player_count = world
                    .zip(player_faction_id)
                    .map(|(w, pid)| {
                        w.entities_in_sector(sector.id)
                            .iter()
                            .filter(|eid| w.factions.get(*eid).copied() == Some(pid))
                            .filter(|eid| !w.wreck_entities.contains(*eid))
                            .filter(|eid| {
                                !matches!(w.kinds.get(*eid), Some(LiveObjectKind::Station) | None)
                            })
                            .count()
                    })
                    .unwrap_or(0);

                let bx = (hex_r * 0.68).max(12.0);
                let by = -(hex_r * 0.60).max(9.0);
                if total_count > 0 {
                    draw_count_badge(
                        &painter,
                        screen_pos + Vec2::new(bx, by),
                        total_count,
                        theme::with_alpha(theme::BG_SURFACE, 235),
                        theme::TEXT_SECONDARY,
                        theme::BORDER_STRONG,
                    );
                }
                if player_count > 0 {
                    draw_count_badge(
                        &painter,
                        screen_pos + Vec2::new(-bx, by),
                        player_count,
                        theme::with_alpha(theme::PLAYER_CYAN, 225),
                        theme::contrast_text(theme::PLAYER_CYAN),
                        theme::PLAYER_CYAN,
                    );
                }
            }
        }

        // ── 5. Hover Tooltip (Filter Mode OR Rich Normal Mode) ────────────
        if let Some(hid) = hovered_sector {
            if let Some(sec) = universe.sector(hid) {
                let layer = ui.layer_id();
                if let Some(hits) = filter.and_then(|f| f.get(&hid)) {
                    egui::Tooltip::always_open(
                        ui.ctx().clone(),
                        layer,
                        egui::Id::new("sector_filter_tip"),
                        egui::PopupAnchor::Pointer,
                    )
                    .at_pointer()
                    .show(|ui| {
                        filter_tooltip_ui(ui, &sec.name, hits, universe, world, ownerless_fid);
                    });
                } else if filter.is_none() {
                    egui::Tooltip::always_open(
                        ui.ctx().clone(),
                        layer,
                        egui::Id::new("sector_normal_tip"),
                        egui::PopupAnchor::Pointer,
                    )
                    .at_pointer()
                    .show(|ui| {
                        normal_tooltip_ui(
                            ui,
                            sec,
                            universe,
                            world,
                            player_faction_id,
                            player_sector == Some(hid),
                        );
                    });
                }
            }
        }

        // ── 6. Pan & Pointer-Centered Zoom ────────────────────────────────
        if response.dragged() {
            self.pan += response.drag_delta();
            self.anim_goal_pan = None;
            self.anim_goal_zoom = None;
        }

        if let Some(hover_pos) = response.hover_pos() {
            let scroll_delta = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll_delta != 0.0 {
                let zoom_factor = (scroll_delta * 0.0012).exp();
                let old_zoom = self.zoom;
                self.zoom = (self.zoom * zoom_factor).clamp(self.min_zoom, 400.0);
                let center = rect.center();
                let mouse_offset = hover_pos - center;
                let scale_change = self.zoom / old_zoom;
                self.pan = mouse_offset + (self.pan - mouse_offset) * scale_change;
                self.anim_goal_pan = None;
                self.anim_goal_zoom = None;
            }
        }

        // ── 7. Floating Translucent Map HUD Overlays ──────────────────────
        let mut clear_filter_clicked = false;

        // Active Filter Banner (top-center of map)
        if let Some(fmap) = filter {
            let banner_rect = Rect::from_center_size(
                Pos2::new(rect.center().x, rect.top() + 26.0),
                Vec2::new(360.0, 32.0),
            );
            let mut banner_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(banner_rect)
                    .layout(egui::Layout::top_down(egui::Align::Center)),
            );
            theme::hud_frame().show(&mut banner_ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("●")
                            .size(9.0)
                            .color(theme::FILTER_MATCH),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "{} filter: {} matching sectors",
                            filter_mode.label(),
                            fmap.len()
                        ))
                        .size(11.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                    );
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("Clear").size(10.5).color(theme::ACCENT),
                            )
                            .fill(theme::ACCENT_SOFT)
                            .stroke(Stroke::new(1.0, theme::with_alpha(theme::ACCENT, 120)))
                            .corner_radius(CornerRadius::same(4))
                            .min_size(Vec2::new(0.0, 18.0)),
                        )
                        .clicked()
                    {
                        clear_filter_clicked = true;
                    }
                });
            });
        }

        // Bottom-left Zoom & Fit Controls
        let zoom_hud_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 14.0, rect.bottom() - 48.0),
            Pos2::new(rect.left() + 220.0, rect.bottom() - 12.0),
        );
        let mut zoom_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(zoom_hud_rect)
                .layout(egui::Layout::bottom_up(egui::Align::LEFT)),
        );
        theme::hud_frame().show(&mut zoom_ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("−").size(13.0).strong())
                            .fill(theme::BG_WIDGET)
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(24.0, 22.0)),
                    )
                    .on_hover_text("Zoom out (-)")
                    .clicked()
                {
                    self.zoom_by(1.0 / 1.25);
                }
                let zoom_pct = ((self.zoom / self.min_zoom.max(0.1)) * 100.0).round() as i32;
                ui.label(
                    egui::RichText::new(format!("{zoom_pct}%"))
                        .size(11.0)
                        .monospace()
                        .color(theme::TEXT_SECONDARY),
                );
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("+").size(13.0).strong())
                            .fill(theme::BG_WIDGET)
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(24.0, 22.0)),
                    )
                    .on_hover_text("Zoom in (+)")
                    .clicked()
                {
                    self.zoom_by(1.25);
                }
                ui.separator();
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("Fit")
                                .size(11.0)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_WIDGET)
                        .corner_radius(CornerRadius::same(5))
                        .min_size(Vec2::new(32.0, 22.0)),
                    )
                    .on_hover_text("Fit entire galaxy (F)")
                    .clicked()
                {
                    self.request_fit();
                }
            });
        });

        // Bottom-right Compact Legend Pill (hidden on narrow viewports)
        if rect.width() > 540.0 {
            let leg_rect = Rect::from_min_max(
                Pos2::new(rect.right() - 340.0, rect.bottom() - 48.0),
                Pos2::new(rect.right() - 14.0, rect.bottom() - 12.0),
            );
            let mut leg_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(leg_rect)
                    .layout(egui::Layout::bottom_up(egui::Align::RIGHT)),
            );
            theme::hud_frame().show(&mut leg_ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(
                        egui::RichText::new("━ Gate")
                            .size(10.5)
                            .color(theme::GATE_BLUE),
                    );
                    ui.label(
                        egui::RichText::new("━ Highway")
                            .size(10.5)
                            .color(theme::GATE_GREEN),
                    );
                    ui.label(
                        egui::RichText::new("■ Player")
                            .size(10.5)
                            .color(theme::PLAYER_CYAN),
                    );
                    ui.label(
                        egui::RichText::new("■ Assets")
                            .size(10.5)
                            .color(theme::TEXT_MUTED),
                    );
                });
            });
        }

        MapViewResponse {
            clicked_sector,
            double_clicked_sector,
            clicked_empty: clicked_pos.is_some() && clicked_sector.is_none(),
            clear_filter_clicked,
            response,
        }
    }
}

/// Draw a subtle deep-space tactical dot/grid lattice behind the 2D universe map.
fn draw_tactical_grid(painter: &egui::Painter, rect: Rect, pan: Vec2, zoom: f32) {
    let mut step = (zoom * 14.0).clamp(28.0, 96.0);
    while step < 32.0 {
        step *= 2.0;
    }
    let origin = rect.center() + pan;
    let start_x = rect.left() + ((origin.x - rect.left()).rem_euclid(step));
    let start_y = rect.top() + ((origin.y - rect.top()).rem_euclid(step));

    let line_col = Color32::from_rgba_unmultiplied(30, 44, 72, 34);
    let dot_col = Color32::from_rgba_unmultiplied(74, 102, 148, 56);

    let mut x = start_x;
    while x < rect.right() {
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(1.0, line_col),
        );
        x += step;
    }
    let mut y = start_y;
    while y < rect.bottom() {
        painter.line_segment(
            [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
            Stroke::new(1.0, line_col),
        );
        y += step;
    }

    // Subtle intersection cross dots
    let mut gx = start_x;
    while gx < rect.right() {
        let mut gy = start_y;
        while gy < rect.bottom() {
            painter.circle_filled(Pos2::new(gx, gy), 1.2, dot_col);
            gy += step;
        }
        gx += step;
    }
}

fn draw_empty_universe_overlay(ui: &mut egui::Ui, rect: Rect) {
    let card_rect = Rect::from_center_size(rect.center(), Vec2::new(430.0, 175.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(card_rect));
    theme::hud_frame()
        .inner_margin(egui::Margin::same(18))
        .show(&mut child, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(
                    egui::RichText::new("X4: Foundations Not Detected")
                        .size(16.0)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(
                        "Foundations Map reads universe data directly from your local X4: Foundations installation archives (01.cat–08.cat & DLCs).",
                    )
                    .size(12.5)
                    .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new(
                        "Install X4 via Steam in a standard library path, then restart Foundations Map.",
                    )
                    .size(11.5)
                    .color(theme::TEXT_MUTED),
                );
            });
        });
}

pub struct MapViewResponse {
    pub clicked_sector: Option<SectorId>,
    pub double_clicked_sector: Option<SectorId>,
    pub clicked_empty: bool,
    pub clear_filter_clicked: bool,
    pub response: Response,
}

fn draw_count_badge(
    painter: &egui::Painter,
    center: Pos2,
    count: usize,
    bg: Color32,
    fg: Color32,
    border: Color32,
) {
    let label = if count > 999 {
        format!("{}k", count / 1000)
    } else {
        count.to_string()
    };
    let font = FontId::monospace(9.0);
    let galley = painter.layout_no_wrap(label, font, fg);
    let pad = Vec2::new(4.5, 1.5);
    let badge_size = galley.size() + pad * 2.0;
    let badge_rect = Rect::from_center_size(center, badge_size);
    painter.rect_filled(badge_rect, CornerRadius::same(5), bg);
    painter.rect_stroke(
        badge_rect,
        CornerRadius::same(5),
        Stroke::new(0.8, border),
        egui::StrokeKind::Inside,
    );
    painter.galley(badge_rect.min + pad, galley, fg);
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2 as GVec2;

    #[test]
    fn default_zoom_is_positive() {
        let mv = MapView::default();
        assert!(mv.zoom > 0.0);
    }

    #[test]
    fn universe_to_screen_center_at_origin() {
        let mv = MapView::default();
        let rect = Rect::from_center_size(Pos2::new(400.0, 300.0), Vec2::new(800.0, 600.0));
        let screen = mv.universe_to_screen(rect, GVec2::ZERO);
        assert_eq!(screen, Pos2::new(400.0, 300.0));
    }

    #[test]
    fn universe_to_screen_applies_zoom() {
        let mv = MapView {
            pan: Vec2::ZERO,
            zoom: 100.0,
            fit_pending: false,
            ..Default::default()
        };
        let rect = Rect::from_center_size(Pos2::new(400.0, 300.0), Vec2::new(800.0, 600.0));
        let screen = mv.universe_to_screen(rect, GVec2::new(1.0, 0.0));
        assert_eq!(screen.x, 500.0);
    }

    #[test]
    fn universe_to_screen_applies_pan() {
        let mv = MapView {
            pan: Vec2::new(50.0, -30.0),
            zoom: 80.0,
            fit_pending: false,
            ..Default::default()
        };
        let rect = Rect::from_center_size(Pos2::new(400.0, 300.0), Vec2::new(800.0, 600.0));
        let screen = mv.universe_to_screen(rect, GVec2::ZERO);
        assert_eq!(screen, Pos2::new(450.0, 270.0));
    }
}

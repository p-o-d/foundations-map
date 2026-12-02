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
                    if let Some(fid) = world.factions.get(eid)
                        && Some(*fid) != ownerless_fid
                    {
                        let f_col = crate::colors::faction_color(universe, *fid);
                        let f_name = crate::colors::faction_name(universe, *fid);
                        ui.label(egui::RichText::new("·").color(theme::TEXT_FAINT));
                        ui.label(egui::RichText::new(f_name).size(11.0).color(f_col));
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
    if let Some(cid) = sector.cluster_id
        && let Some(cl) = universe.clusters.iter().find(|c| c.id == cid)
        && !cl.name.is_empty()
        && cl.name != sector.name
    {
        ui.label(
            egui::RichText::new(&cl.name)
                .size(10.5)
                .color(theme::TEXT_MUTED),
        );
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

const ROUTE_BEZIER_SEGMENTS: usize = 24;

#[inline]
fn scale_alpha(a: u8, factor: f32) -> u8 {
    ((a as f32) * factor).round().clamp(0.0, 255.0) as u8
}

/// Exact intersection of a ray starting at `center` in direction `dir` with a
/// flat-top regular hexagon of circumradius `hex_r` (vertices at angles `k * π/3`).
fn hex_perimeter_point(center: Pos2, dir: Vec2, hex_r: f32) -> Pos2 {
    let len = dir.length();
    if len < 1e-6 || hex_r <= 0.0 {
        return center;
    }
    let nx = dir.x / len;
    let ny = dir.y / len;
    let ux = nx.abs();
    let uy = ny.abs();
    let inv_sqrt3 = 1.0 / 3.0_f32.sqrt();
    // Flat-top hex half-spaces: |y| <= R * sqrt(3)/2  and  |x| + |y|/sqrt(3) <= R.
    let denom = (2.0 * uy * inv_sqrt3).max(ux + uy * inv_sqrt3);
    let dist = hex_r / denom;
    Pos2::new(center.x + nx * dist, center.y + ny * dist)
}

/// Sample a point on a straight segment (`ctrl == None`) or quadratic bezier (`ctrl == Some`).
#[inline]
fn sample_quad_bezier(p0: Pos2, ctrl: Option<Pos2>, p1: Pos2, t: f32) -> Pos2 {
    match ctrl {
        None => Pos2::new(p0.x + (p1.x - p0.x) * t, p0.y + (p1.y - p0.y) * t),
        Some(c) => {
            let u = 1.0 - t;
            Pos2::new(
                u * u * p0.x + 2.0 * u * t * c.x + t * t * p1.x,
                u * u * p0.y + 2.0 * u * t * c.y + t * t * p1.y,
            )
        }
    }
}

/// Sample the unit tangent vector pointing `p0 -> p1` along a straight segment or quadratic bezier.
#[inline]
fn sample_quad_bezier_tangent(p0: Pos2, ctrl: Option<Pos2>, p1: Pos2, t: f32) -> Vec2 {
    let raw = match ctrl {
        None => p1 - p0,
        Some(c) => {
            let u = 1.0 - t;
            let d0 = c - p0;
            let d1 = p1 - c;
            Vec2::new(2.0 * (u * d0.x + t * d1.x), 2.0 * (u * d0.y + t * d1.y))
        }
    };
    let len = raw.length();
    if len > 1e-6 {
        raw / len
    } else {
        let fallback = p1 - p0;
        let flen = fallback.length();
        if flen > 1e-6 {
            fallback / flen
        } else {
            Vec2::ZERO
        }
    }
}

fn sample_route_points(p0: Pos2, ctrl: Option<Pos2>, p1: Pos2) -> Vec<Pos2> {
    match ctrl {
        None => vec![p0, p1],
        Some(_) => (0..=ROUTE_BEZIER_SEGMENTS)
            .map(|i| {
                let t = i as f32 / ROUTE_BEZIER_SEGMENTS as f32;
                sample_quad_bezier(p0, ctrl, p1, t)
            })
            .collect(),
    }
}

fn polyline_length(pts: &[Pos2]) -> f32 {
    pts.windows(2).map(|w| (w[1] - w[0]).length()).sum()
}

fn stroke_route_path(painter: &egui::Painter, pts: &[Pos2], stroke: Stroke) {
    if pts.len() == 2 {
        painter.line_segment([pts[0], pts[1]], stroke);
    } else if pts.len() > 2 {
        painter.add(egui::Shape::line(pts.to_vec(), stroke));
    }
}

/// Stroke a polyline with crisp arc-length-parameterised dashes (used for
/// inactive/dormant jumpgate connections so they never read as active routes).
fn stroke_dashed_route_path(
    painter: &egui::Painter,
    pts: &[Pos2],
    stroke: Stroke,
    dash_len: f32,
    gap_len: f32,
) {
    if pts.len() < 2 || dash_len <= 0.0 {
        return;
    }
    let period = dash_len + gap_len.max(0.5);
    let mut dist = 0.0_f32;
    for seg in pts.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let d = b - a;
        let seg_len = d.length();
        if seg_len < 1e-4 {
            continue;
        }
        let dir = d / seg_len;
        let mut cursor = 0.0_f32;
        while cursor < seg_len {
            let phase = (dist + cursor) % period;
            if phase < dash_len {
                let take = (dash_len - phase).min(seg_len - cursor);
                let p0 = a + dir * cursor;
                let p1 = a + dir * (cursor + take);
                painter.line_segment([p0, p1], stroke);
                cursor += take;
            } else {
                cursor += (period - phase).min(seg_len - cursor);
            }
        }
        dist += seg_len;
    }
}

struct PreparedRoute {
    from: SectorId,
    to: SectorId,
    gate_type: GateType,
    active: bool,
    bidirectional_sh: bool,
    a_from: Pos2,
    a_to: Pos2,
    ctrl: Option<Pos2>,
    dir_from: Vec2,
    dir_to: Vec2,
    has_span: bool,
    show_pips: bool,
    is_highlighted: bool,
}

fn prepare_route(
    route: &CachedRoute,
    fp: Pos2,
    tp: Pos2,
    ctrl_screen: Option<Pos2>,
    hex_r: f32,
    is_highlighted: bool,
) -> PreparedRoute {
    // Only keep a bezier control point when it sits cleanly outside both sector hexes.
    let effective_ctrl = ctrl_screen
        .filter(|&c| (c - fp).length() > hex_r * 1.05 && (c - tp).length() > hex_r * 1.05);

    let dir_from = match effective_ctrl {
        Some(c) => c - fp,
        None => tp - fp,
    };
    let dir_to = match effective_ctrl {
        Some(c) => c - tp,
        None => fp - tp,
    };

    let mut a_from = hex_perimeter_point(fp, dir_from, hex_r);
    let mut a_to = hex_perimeter_point(tp, dir_to, hex_r);

    let (has_span, show_pips) = if effective_ctrl.is_none() {
        let chord = tp - fp;
        let chord_len = chord.length();
        let span = a_to - a_from;
        if span.dot(chord) <= 0.5 {
            // Hexes touch (e.g. 2-sector cluster) or overlap at extreme zoom-out.
            if chord_len >= hex_r * 1.5 {
                let mid = Pos2::new((fp.x + tp.x) * 0.5, (fp.y + tp.y) * 0.5);
                a_from = mid;
                a_to = mid;
                (false, true)
            } else {
                (false, false)
            }
        } else {
            (true, true)
        }
    } else {
        ((a_to - a_from).length() > 1.0, true)
    };

    PreparedRoute {
        from: route.from,
        to: route.to,
        gate_type: route.gate_type.clone(),
        active: route.active,
        bidirectional_sh: route.bidirectional_sh,
        a_from,
        a_to,
        ctrl: effective_ctrl,
        dir_from,
        dir_to,
        has_span,
        show_pips,
        is_highlighted,
    }
}

fn draw_jumpgate_route(painter: &egui::Painter, route: &PreparedRoute, hex_r: f32, dim: f32) {
    if !route.has_span {
        return;
    }
    let pts = sample_route_points(route.a_from, route.ctrl, route.a_to);
    let curve_len = polyline_length(&pts);

    if !route.active {
        let alpha = if route.is_highlighted {
            155
        } else {
            scale_alpha(78, dim)
        };
        stroke_dashed_route_path(
            painter,
            &pts,
            Stroke::new(
                if route.is_highlighted { 1.3 } else { 1.05 },
                theme::with_alpha(theme::WRECK_SLATE, alpha),
            ),
            4.5,
            4.5,
        );
        return;
    }

    if route.is_highlighted {
        // Subtle hairline lift on active/hovered jumpgates — crisp and understated
        stroke_route_path(
            painter,
            &pts,
            Stroke::new(3.8, theme::with_alpha(theme::ACCENT, 24)),
        );
        stroke_route_path(
            painter,
            &pts,
            Stroke::new(2.0, theme::with_alpha(theme::ACCENT, 234)),
        );
    } else {
        stroke_route_path(
            painter,
            &pts,
            Stroke::new(
                1.3,
                theme::with_alpha(theme::GATE_BLUE, scale_alpha(152, dim)),
            ),
        );
    }

    // Precision jump-gate diamond emblem at the curve midpoint
    if (route.is_highlighted || hex_r >= 22.0) && curve_len >= 16.0 {
        let mid = sample_quad_bezier(route.a_from, route.ctrl, route.a_to, 0.5);
        let tan = sample_quad_bezier_tangent(route.a_from, route.ctrl, route.a_to, 0.5);
        if tan.length_sq() > 0.5 {
            let perp = Vec2::new(-tan.y, tan.x);
            let (rx, ry) = if route.is_highlighted {
                (3.8, 2.6)
            } else {
                (2.9, 2.0)
            };
            let diamond = vec![
                mid + tan * rx,
                mid + perp * ry,
                mid - tan * rx,
                mid - perp * ry,
            ];
            let bg_alpha = if route.is_highlighted {
                245
            } else {
                scale_alpha(232, dim)
            };
            let stroke_col = if route.is_highlighted {
                theme::with_alpha(theme::ACCENT, 240)
            } else {
                theme::with_alpha(theme::GATE_BLUE, scale_alpha(196, dim))
            };
            painter.add(egui::Shape::convex_polygon(
                diamond,
                theme::with_alpha(theme::BG_VOID, bg_alpha),
                Stroke::new(if route.is_highlighted { 1.25 } else { 1.0 }, stroke_col),
            ));
            if route.is_highlighted {
                painter.circle_filled(
                    mid,
                    1.0,
                    theme::lerp_color(theme::ACCENT, Color32::WHITE, 0.35),
                );
            }
        }
    }
}

fn draw_bidirectional_superhighway(painter: &egui::Painter, route: &PreparedRoute, dim: f32) {
    if !route.has_span {
        return;
    }
    let pts = sample_route_points(route.a_from, route.ctrl, route.a_to);

    let (main_w, main_col, core_w, core_alpha) = if route.is_highlighted {
        (
            3.1,
            theme::with_alpha(
                theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.08),
                238,
            ),
            1.05,
            232u8,
        )
    } else {
        (
            2.5,
            theme::with_alpha(theme::GATE_GREEN, scale_alpha(198, dim)),
            0.9,
            scale_alpha(184, dim),
        )
    };

    let core_tint = theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.42);

    // Subtle hairline lift only when active/hovered (no heavy neon aura at rest)
    if route.is_highlighted {
        stroke_route_path(
            painter,
            &pts,
            Stroke::new(main_w + 2.4, theme::with_alpha(theme::GATE_GREEN, 28)),
        );
    }
    // Clean architectural emerald-teal conduit + razor-sharp inner rail filament
    stroke_route_path(painter, &pts, Stroke::new(main_w, main_col));
    stroke_route_path(
        painter,
        &pts,
        Stroke::new(core_w, theme::with_alpha(core_tint, core_alpha)),
    );
}

fn draw_oneway_superhighway(
    painter: &egui::Painter,
    route: &PreparedRoute,
    hex_r: f32,
    dim: f32,
    time: f32,
    animate: bool,
) {
    if !route.has_span {
        return;
    }
    let pts = sample_route_points(route.a_from, route.ctrl, route.a_to);
    let curve_len = polyline_length(&pts);

    // Clean dimmed emerald base conduit rail (subtle hairline lift only on active/hovered)
    let (base_w, base_alpha) = if route.is_highlighted {
        stroke_route_path(
            painter,
            &pts,
            Stroke::new(3.6, theme::with_alpha(theme::GATE_GREEN, 22)),
        );
        (1.65, 142u8)
    } else {
        (1.3, scale_alpha(88, dim))
    };

    stroke_route_path(
        painter,
        &pts,
        Stroke::new(base_w, theme::with_alpha(theme::GATE_GREEN, base_alpha)),
    );

    // Sharp directional chevrons (›) oriented strictly along the exact curve tangent (from -> to)
    if curve_len < 10.0 {
        return;
    }
    let spacing = (hex_r * 1.15).clamp(18.0, 32.0);
    let count = ((curve_len / spacing).floor() as usize).clamp(1, 14);
    let slot_offset = if animate {
        (time * 0.55).rem_euclid(1.0)
    } else {
        0.5
    };
    let margin = (6.0 / curve_len.max(12.0)).clamp(0.05, 0.16);
    let chev_len = if route.is_highlighted {
        4.0
    } else {
        (hex_r * 0.155).clamp(2.7, 3.6)
    };
    let chev_wing = chev_len * 0.86;
    let chev_stroke_w = if route.is_highlighted { 1.85 } else { 1.55 };
    let chev_tint = theme::lerp_color(
        theme::GATE_GREEN,
        Color32::WHITE,
        if route.is_highlighted { 0.42 } else { 0.25 },
    );

    for i in 0..count {
        let t = (i as f32 + slot_offset) / count as f32;
        if t < margin * 0.35 || t > 1.0 - margin * 0.35 {
            continue;
        }
        let fade_in = ((t - margin * 0.35) / (margin * 0.75)).clamp(0.0, 1.0);
        let fade_out = ((1.0 - margin * 0.35 - t) / (margin * 0.75)).clamp(0.0, 1.0);
        let edge_fade = fade_in.min(fade_out);
        if edge_fade <= 0.02 {
            continue;
        }

        let pos = sample_quad_bezier(route.a_from, route.ctrl, route.a_to, t);
        let tan = sample_quad_bezier_tangent(route.a_from, route.ctrl, route.a_to, t);
        if tan.length_sq() < 0.5 {
            continue;
        }
        let perp = Vec2::new(-tan.y, tan.x);

        let wing_l = pos - tan * chev_len + perp * chev_wing;
        let tip = pos + tan * (chev_len * 0.75);
        let wing_r = pos - tan * chev_len - perp * chev_wing;

        // Understated hairline lift behind active/hovered chevrons only
        if route.is_highlighted {
            let lift_alpha = scale_alpha(34, edge_fade);
            painter.add(egui::Shape::line(
                vec![wing_l, tip, wing_r],
                Stroke::new(
                    chev_stroke_w + 1.2,
                    theme::with_alpha(theme::GATE_GREEN, lift_alpha),
                ),
            ));
        }

        let chev_alpha = scale_alpha(
            if route.is_highlighted { 242 } else { 215 },
            if route.is_highlighted {
                edge_fade
            } else {
                dim * edge_fade
            },
        );
        painter.add(egui::Shape::line(
            vec![wing_l, tip, wing_r],
            Stroke::new(chev_stroke_w, theme::with_alpha(chev_tint, chev_alpha)),
        ));
    }
}

fn draw_gate_socket_pip(
    painter: &egui::Painter,
    pos: Pos2,
    outward_dir: Vec2,
    route: &PreparedRoute,
    hex_r: f32,
    is_active_sector_end: bool,
    dim: f32,
) {
    let is_highlighted = route.is_highlighted;
    let base_r = (hex_r * 0.085).clamp(2.0, 3.2);
    let pip_r = if is_highlighted {
        (base_r + 0.4).min(3.5)
    } else {
        base_r
    };
    let ring_alpha = if is_highlighted {
        245
    } else {
        scale_alpha(235, dim.max(0.55))
    };

    match route.gate_type {
        GateType::Standard if !route.active => {
            let slate_alpha = if is_highlighted {
                175
            } else {
                scale_alpha(105, dim)
            };
            painter.circle_filled(
                pos,
                pip_r + 0.8,
                theme::with_alpha(theme::BG_VOID, scale_alpha(200, dim.max(0.5))),
            );
            painter.circle_stroke(
                pos,
                pip_r * 0.9,
                Stroke::new(1.1, theme::with_alpha(theme::WRECK_SLATE, slate_alpha)),
            );
        }
        GateType::Standard => {
            let dot_col = if is_active_sector_end && is_highlighted {
                theme::SELECTION
            } else if is_highlighted {
                theme::ACCENT
            } else {
                theme::with_alpha(theme::GATE_BLUE, scale_alpha(220, dim))
            };
            if is_highlighted {
                painter.circle_filled(pos, pip_r + 1.9, theme::with_alpha(dot_col, 24));
            }
            painter.circle_filled(
                pos,
                pip_r + 1.2,
                theme::with_alpha(theme::BG_VOID, ring_alpha),
            );
            painter.circle_filled(pos, pip_r, dot_col);
            if is_highlighted {
                painter.circle_filled(
                    pos,
                    (pip_r * 0.38).max(0.9),
                    theme::lerp_color(dot_col, Color32::WHITE, 0.4),
                );
            }
        }
        GateType::Superhighway => {
            let tan = if outward_dir.length_sq() > 1e-6 {
                outward_dir.normalized()
            } else {
                Vec2::X
            };
            let perp = Vec2::new(-tan.y, tan.x);
            let outer_r = pip_r + 1.5;
            let inner_r = pip_r + 0.3;

            let diamond_pts =
                |r: f32| vec![pos + tan * r, pos + perp * r, pos - tan * r, pos - perp * r];

            let fill_col = if is_active_sector_end && is_highlighted {
                theme::SELECTION
            } else if is_highlighted {
                theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.18)
            } else {
                theme::with_alpha(theme::GATE_GREEN, scale_alpha(225, dim))
            };

            if is_highlighted {
                painter.circle_filled(pos, pip_r + 2.1, theme::with_alpha(fill_col, 26));
            }
            painter.add(egui::Shape::convex_polygon(
                diamond_pts(outer_r),
                theme::with_alpha(theme::BG_VOID, ring_alpha),
                Stroke::NONE,
            ));
            painter.add(egui::Shape::convex_polygon(
                diamond_pts(inner_r),
                fill_col,
                Stroke::NONE,
            ));
            if is_highlighted {
                let core_col = if is_active_sector_end {
                    theme::lerp_color(theme::SELECTION, Color32::WHITE, 0.35)
                } else {
                    theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.48)
                };
                painter.circle_filled(pos, (pip_r * 0.36).max(0.9), core_col);
            }
        }
    }
}

struct CachedRoute {
    from: SectorId,
    to: SectorId,
    gate_type: GateType,
    active: bool,
    bidirectional_sh: bool,
    ctrl_u: Option<GVec2>,
}

pub struct MapView {
    pub pan: Vec2,
    pub zoom: f32,
    min_zoom: f32,
    fit_zoom: f32,
    fit_pending: bool,
    last_rect_size: Vec2,

    // Smooth animated navigation target (triggered by search / player locate / connection jump)
    anim_goal_pan: Option<Vec2>,
    anim_goal_zoom: Option<f32>,
    pending_focus_sector: Option<SectorId>,

    // Cached obstacle-avoiding connection routes in universe space
    route_cache_key: (usize, usize, u64),
    cached_routes: Vec<CachedRoute>,

    // Screen rects occupied by floating HUD overlays on the previous frame,
    // used to block hover/drag/click-through onto the underlying map canvas.
    last_hud_rects: Vec<Rect>,
}

impl Default for MapView {
    fn default() -> Self {
        Self {
            pan: Vec2::ZERO,
            zoom: 4.0,
            min_zoom: 1.0,
            fit_zoom: 4.0,
            fit_pending: true,
            last_rect_size: Vec2::ZERO,
            anim_goal_pan: None,
            anim_goal_zoom: None,
            pending_focus_sector: None,
            route_cache_key: (0, 0, 0),
            cached_routes: Vec::new(),
            last_hud_rects: Vec::new(),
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
        self.fit_zoom = self.zoom;
        self.min_zoom = (self.zoom * 0.75).max(0.5);
        let cx = (min_x + max_x) / 2.0;
        let cz = (min_z + max_z) / 2.0;
        self.pan = Vec2::new(-cx * self.zoom, cz * self.zoom);
    }

    fn ensure_route_cache(&mut self, universe: &Universe) {
        let key = (
            universe.sectors.len(),
            universe.connections.len(),
            universe.route_revision,
        );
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
                active: conn.active,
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
        if let Some(target_sid) = self.pending_focus_sector.take()
            && let Some(sec) = universe.sector(target_sid)
        {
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

        // Hit detection helper (ignore pointer positions over floating HUD pills)
        let hit_r = hex_r + 3.0;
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
        let effective_hover_pos = response
            .hover_pos()
            .filter(|p| !self.last_hud_rects.iter().any(|r| r.contains(*p)));
        let hovered_sector: Option<SectorId> = effective_hover_pos.and_then(pick_at);

        if hovered_sector.is_some() && !response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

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

        // ── 3. Cached Gate & Superhighway Connections (Background + Highlighted Foreground) ──
        let time = ui.input(|i| i.time) as f32;
        let mut has_animated_sh = false;
        let active_focus = hovered_sector.or(selected);
        let bg_dim = if filter.is_some() {
            0.35
        } else if active_focus.is_some() {
            0.65
        } else {
            1.0
        };
        let route_cull_rect = rect.expand(hex_r + 28.0);

        let mut prepared_routes: Vec<PreparedRoute> = Vec::with_capacity(self.cached_routes.len());
        for route in &self.cached_routes {
            let (Some(&fp), Some(&tp)) = (
                sector_pos_map.get(&route.from),
                sector_pos_map.get(&route.to),
            ) else {
                continue;
            };
            let ctrl_screen = route.ctrl_u.map(|cu| self.universe_to_screen(rect, cu));

            // Viewport bounding-box cull (includes bezier control point)
            let mut min_x = fp.x.min(tp.x);
            let mut max_x = fp.x.max(tp.x);
            let mut min_y = fp.y.min(tp.y);
            let mut max_y = fp.y.max(tp.y);
            if let Some(c) = ctrl_screen {
                min_x = min_x.min(c.x);
                max_x = max_x.max(c.x);
                min_y = min_y.min(c.y);
                max_y = max_y.max(c.y);
            }
            let route_bounds = Rect::from_min_max(Pos2::new(min_x, min_y), Pos2::new(max_x, max_y));
            if !route_cull_rect.intersects(route_bounds) {
                continue;
            }

            let is_highlighted = active_focus == Some(route.from) || active_focus == Some(route.to);
            prepared_routes.push(prepare_route(
                route,
                fp,
                tp,
                ctrl_screen,
                hex_r,
                is_highlighted,
            ));
        }

        // Draw background routes first, then active-focus routes in a crisp foreground pass
        for pass_highlighted in [false, true] {
            for route in &prepared_routes {
                if route.is_highlighted != pass_highlighted {
                    continue;
                }
                let dim = if pass_highlighted { 1.0 } else { bg_dim };
                match route.gate_type {
                    GateType::Standard => {
                        draw_jumpgate_route(&painter, route, hex_r, dim);
                    }
                    GateType::Superhighway if route.bidirectional_sh => {
                        draw_bidirectional_superhighway(&painter, route, dim);
                    }
                    GateType::Superhighway => {
                        draw_oneway_superhighway(
                            &painter,
                            route,
                            hex_r,
                            dim,
                            time,
                            settings.animate_highways,
                        );
                        if settings.animate_highways && route.has_span {
                            has_animated_sh = true;
                        }
                    }
                }
            }
        }

        if has_animated_sh {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }

        // ── 4a. Sector Hexagons & Specular Bevels ─────────────────────────
        let cluster_names: HashMap<ClusterId, &str> = universe
            .clusters
            .iter()
            .map(|c| (c.id, c.name.as_str()))
            .collect();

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

            // Subtle inner hex bevel & upper-rim highlight for tactile depth
            if hex_r >= 14.0 && (is_selected || is_hovered || !filtered_out) {
                let inner_r = (hex_r - 2.4).max(6.0);
                let inner_pts: Vec<Pos2> = (0..6)
                    .map(|i| {
                        let a = std::f32::consts::FRAC_PI_3 * i as f32;
                        Pos2::new(
                            screen_pos.x + inner_r * a.cos(),
                            screen_pos.y + inner_r * a.sin(),
                        )
                    })
                    .collect();
                if is_selected || is_hovered {
                    let inner_col = if is_selected {
                        theme::with_alpha(theme::SELECTION, 90)
                    } else {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 58)
                    };
                    painter.add(egui::Shape::closed_line(
                        inner_pts.clone(),
                        Stroke::new(1.0, inner_col),
                    ));
                    // Crisp top-edge specular bevel (left → top-left → top-right → right)
                    let rim = vec![inner_pts[3], inner_pts[4], inner_pts[5], inner_pts[0]];
                    painter.add(egui::Shape::line(
                        rim,
                        Stroke::new(
                            1.1,
                            Color32::from_rgba_unmultiplied(
                                255,
                                255,
                                255,
                                if is_selected { 110 } else { 88 },
                            ),
                        ),
                    ));
                } else if hex_r >= 20.0 {
                    // Subtle resting bevel on larger zoomed-in tiles
                    let rim = vec![inner_pts[3], inner_pts[4], inner_pts[5], inner_pts[0]];
                    painter.add(egui::Shape::line(
                        rim,
                        Stroke::new(0.9, Color32::from_rgba_unmultiplied(255, 255, 255, 22)),
                    ));
                }
            }
        }

        // ── 4b. Hex-Perimeter Gate Socket Pips (Background then Highlighted) ──
        if hex_r >= 13.0 {
            let pip_cull = rect.expand(14.0);
            for pass_highlighted in [false, true] {
                for route in &prepared_routes {
                    if route.is_highlighted != pass_highlighted || !route.show_pips {
                        continue;
                    }
                    let dim = if pass_highlighted { 1.0 } else { bg_dim };
                    let from_active = active_focus == Some(route.from);
                    let to_active = active_focus == Some(route.to);

                    // Paint active-focus socket second so warm SELECTION pip wins on shared vertices
                    let endpoints = if from_active && !to_active {
                        [
                            (route.a_to, route.dir_to, to_active),
                            (route.a_from, route.dir_from, from_active),
                        ]
                    } else {
                        [
                            (route.a_from, route.dir_from, from_active),
                            (route.a_to, route.dir_to, to_active),
                        ]
                    };

                    for (pip_pos, outward_dir, is_active_end) in endpoints {
                        if pip_cull.contains(pip_pos) {
                            draw_gate_socket_pip(
                                &painter,
                                pip_pos,
                                outward_dir,
                                route,
                                hex_r,
                                is_active_end,
                                dim,
                            );
                        }
                    }
                }
            }
        }

        // ── 4c. Player Beacons, Sector Labels & Count Badges ──────────────
        for (sector, &(_, screen_pos)) in universe.sectors.iter().zip(sector_screens.iter()) {
            if !rect.expand(hex_r + 60.0).contains(screen_pos) {
                continue;
            }
            let is_selected = selected == Some(sector.id);
            let is_hovered = hovered_sector == Some(sector.id);
            let is_player_here = player_sector == Some(sector.id);
            let filtered_out = filter.map(|f| !f.contains_key(&sector.id)).unwrap_or(false);
            let is_filter_match = filter.is_some() && !filtered_out;

            // Player indicator dot at top vertex of player's current sector
            if is_player_here {
                let beacon_pos = Pos2::new(screen_pos.x, screen_pos.y - hex_r - 1.0);
                painter.circle_filled(beacon_pos, 4.0, theme::BG_VOID);
                painter.circle_filled(beacon_pos, 2.8, theme::PLAYER_CYAN);
            }

            // Sector name label with subtle dark pill backing so routes don't obscure text.
            // Multi-sector clusters strip the redundant cluster prefix (already drawn above
            // the cluster hex) and clamp width so adjacent sibling labels never collide.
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
                let cluster_name = sector
                    .cluster_id
                    .and_then(|cid| cluster_names.get(&cid).copied());
                let raw_label = if is_selected || is_hovered {
                    sector.name.clone()
                } else {
                    sector_display_label(
                        &sector.name,
                        cluster_name,
                        sector.cluster_sector_count,
                        hex_r,
                        settings.show_cluster_labels,
                    )
                };
                let max_label_w = if is_selected || is_hovered {
                    f32::INFINITY
                } else if sector.cluster_sector_count > 1 {
                    (hex_r * 1.95).max(46.0)
                } else {
                    (hex_r * 3.8).max(145.0)
                };
                let label_text = fit_label_width(
                    &painter,
                    raw_label,
                    FontId::proportional(font_size),
                    max_label_w,
                );
                let galley =
                    painter.layout_no_wrap(label_text, FontId::proportional(font_size), label_col);
                let pill_sz = galley.size() + Vec2::new(6.0, 2.0);
                let pill_pos =
                    Pos2::new(screen_pos.x - pill_sz.x * 0.5, screen_pos.y + hex_r + 2.0);
                let pill_rect = Rect::from_min_size(pill_pos, pill_sz);
                painter.rect_filled(
                    pill_rect,
                    CornerRadius::same(3),
                    theme::with_alpha(theme::BG_VOID, 195),
                );
                painter.galley(pill_rect.min + Vec2::new(3.0, 1.0), galley, label_col);
            }

            // Count badges (collision-free spacing, LOD at low zoom, hidden on filtered-out hexes)
            if settings.show_map_badges
                && (!filtered_out || is_selected || is_hovered)
                && (hex_r >= 14.5 || is_selected || is_hovered)
            {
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

        // ── 4b. Crisp Subtle Radial Edge Vignette around 2D Canvas ───────
        draw_canvas_vignette(&painter, rect);

        // ── 5. Hover Tooltip (Filter Mode OR Rich Normal Mode) ────────────
        if let Some(hid) = hovered_sector
            && let Some(sec) = universe.sector(hid)
        {
            let layer = ui.layer_id();
            if let Some(hits) = filter.and_then(|f| f.get(&hid)) {
                egui::Tooltip::always_open(
                    ui.ctx().clone(),
                    layer,
                    egui::Id::unique("sector_filter_tip"),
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
                    egui::Id::unique("sector_normal_tip"),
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

        // ── 6. Pan & Pointer-Centered Zoom ────────────────────────────────
        let drag_started_on_hud = ui
            .input(|i| i.pointer.press_origin())
            .is_some_and(|p| self.last_hud_rects.iter().any(|r| r.contains(p)));
        if response.dragged() && !drag_started_on_hud {
            self.pan += response.drag_delta();
            self.anim_goal_pan = None;
            self.anim_goal_zoom = None;
        }

        if let Some(hover_pos) = effective_hover_pos {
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
        let mut hud_button_clicked = false;
        let mut hud_rects: Vec<Rect> = Vec::with_capacity(3);

        // Active Filter Banner (top-center of map)
        if let Some(fmap) = filter {
            let banner_w = (rect.width() - 28.0).clamp(180.0, 380.0);
            let banner_rect = Rect::from_center_size(
                Pos2::new(rect.center().x, rect.top() + 26.0),
                Vec2::new(banner_w, 32.0),
            );
            let mut banner_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(banner_rect)
                    .layout(egui::Layout::top_down(egui::Align::Center)),
            );
            let hud_resp = theme::hud_frame().show(&mut banner_ui, |ui| {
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
                        hud_button_clicked = true;
                    }
                });
            });
            hud_rects.push(hud_resp.response.rect);
        }

        // Bottom-left Zoom & Fit Controls
        let zoom_hud_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 14.0, rect.bottom() - 48.0),
            Pos2::new(
                (rect.left() + 220.0).min(rect.right() - 14.0),
                rect.bottom() - 12.0,
            ),
        );
        let mut zoom_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(zoom_hud_rect)
                .layout(egui::Layout::bottom_up(egui::Align::LEFT)),
        );
        let zoom_resp = theme::hud_frame().show(&mut zoom_ui, |ui| {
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
                    hud_button_clicked = true;
                }
                let zoom_pct = ((self.zoom / self.fit_zoom.max(0.1)) * 100.0).round() as i32;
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
                    hud_button_clicked = true;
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
                    hud_button_clicked = true;
                }
            });
        });
        hud_rects.push(zoom_resp.response.rect);

        // Bottom-right Compact Legend Pill (compacts gracefully on narrower viewports,
        // and hides below 480px so it never collides with the Zoom HUD).
        if rect.width() >= 480.0 {
            let full_legend = rect.width() >= 680.0;
            let max_leg_w = if full_legend { 430.0 } else { 250.0 };
            let leg_rect = Rect::from_min_max(
                Pos2::new(rect.right() - max_leg_w, rect.bottom() - 48.0),
                Pos2::new(rect.right() - 14.0, rect.bottom() - 12.0),
            );
            let mut leg_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(leg_rect)
                    .layout(egui::Layout::bottom_up(egui::Align::RIGHT)),
            );
            let oneway_col = theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.35);
            let leg_resp = theme::hud_frame().show(&mut leg_ui, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        egui::RichText::new("─ Gate")
                            .size(10.5)
                            .color(theme::GATE_BLUE),
                    );
                    ui.label(egui::RichText::new("·").size(10.5).color(theme::TEXT_FAINT));
                    ui.label(
                        egui::RichText::new(if full_legend {
                            "═ Highway"
                        } else {
                            "═ Hwy"
                        })
                        .size(10.5)
                        .color(theme::GATE_GREEN),
                    );
                    ui.label(egui::RichText::new("·").size(10.5).color(theme::TEXT_FAINT));
                    ui.label(egui::RichText::new("› 1-Way").size(10.5).color(oneway_col));
                    if full_legend {
                        ui.label(egui::RichText::new("·").size(10.5).color(theme::TEXT_FAINT));
                        ui.label(
                            egui::RichText::new("■ Player")
                                .size(10.5)
                                .color(theme::PLAYER_CYAN),
                        );
                        ui.label(egui::RichText::new("·").size(10.5).color(theme::TEXT_FAINT));
                        ui.label(
                            egui::RichText::new("■ Assets")
                                .size(10.5)
                                .color(theme::TEXT_MUTED),
                        );
                    }
                });
            });
            hud_rects.push(leg_resp.response.rect);
        }

        // Compute map click actions AFTER HUD overlays so clicking Zoom/Fit/Clear/Legend
        // never leaks through to the canvas or accidentally deselects the current sector.
        let over_hud = |p: Pos2| {
            hud_rects.iter().any(|r| r.contains(p))
                || self.last_hud_rects.iter().any(|r| r.contains(p))
        };
        let clicked_pos = (!hud_button_clicked && response.clicked())
            .then(|| response.interact_pointer_pos())
            .flatten()
            .filter(|p| !over_hud(*p));
        let dbl_clicked_pos = (!hud_button_clicked && response.double_clicked())
            .then(|| response.interact_pointer_pos())
            .flatten()
            .filter(|p| !over_hud(*p));

        let clicked_sector = clicked_pos.and_then(pick_at);
        let double_clicked_sector = dbl_clicked_pos.and_then(pick_at);

        self.last_hud_rects = hud_rects;

        MapViewResponse {
            clicked_sector,
            double_clicked_sector,
            clicked_empty: clicked_pos.is_some() && clicked_sector.is_none(),
            clear_filter_clicked,
            response,
        }
    }
}

/// Choose a concise, collision-free display label for a sector on the 2D map.
/// When a sector belongs to a multi-sector cluster whose title is already rendered
/// above the cluster hex, strips the redundant cluster name prefix (e.g.
/// `"Hatikvah's Choice III"` -> `"III"`) at medium/low zoom.
fn sector_display_label(
    sector_name: &str,
    cluster_name: Option<&str>,
    cluster_sector_count: u32,
    hex_r: f32,
    show_cluster_labels: bool,
) -> String {
    if cluster_sector_count > 1
        && show_cluster_labels
        && hex_r < 68.0
        && let Some(cname) = cluster_name
        && !cname.is_empty()
        && let Some(rest) = sector_name.strip_prefix(cname)
    {
        let trimmed = rest.trim_start_matches([' ', '-', '·', ':']);
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    sector_name.to_string()
}

/// Truncate `text` with `"…"` so its rendered width fits within `max_width`.
fn fit_label_width(painter: &egui::Painter, text: String, font: FontId, max_width: f32) -> String {
    if !max_width.is_finite() {
        return text;
    }
    let full = painter.layout_no_wrap(text.clone(), font.clone(), Color32::WHITE);
    if full.size().x <= max_width {
        return text;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 1usize;
    let mut hi = chars.len();
    let mut best = String::from("…");
    while lo < hi {
        let mid = (lo + hi) / 2;
        let mut cand: String = chars[..mid].iter().collect();
        cand.push('…');
        let w = painter
            .layout_no_wrap(cand.clone(), font.clone(), Color32::WHITE)
            .size()
            .x;
        if w <= max_width {
            best = cand;
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    best
}

/// Build a smooth 16-vertex radial-style edge vignette mesh around `rect`.
fn build_vignette_mesh(rect: Rect) -> Option<egui::Mesh> {
    if rect.width() < 24.0 || rect.height() < 24.0 {
        return None;
    }
    let inset_x = (rect.width() * 0.14)
        .clamp(10.0, 140.0)
        .min(rect.width() * 0.4);
    let inset_y = (rect.height() * 0.16)
        .clamp(10.0, 120.0)
        .min(rect.height() * 0.4);
    let inner = rect.shrink2(Vec2::new(inset_x, inset_y));

    let corner_col = Color32::from_rgba_unmultiplied(2, 4, 10, 132);
    let edge_col = Color32::from_rgba_unmultiplied(2, 4, 10, 60);
    let clear = Color32::TRANSPARENT;

    let ring_pts = |r: Rect| -> [Pos2; 8] {
        let c = r.center();
        [
            r.left_top(),
            Pos2::new(c.x, r.top()),
            r.right_top(),
            Pos2::new(r.right(), c.y),
            r.right_bottom(),
            Pos2::new(c.x, r.bottom()),
            r.left_bottom(),
            Pos2::new(r.left(), c.y),
        ]
    };

    let outer = ring_pts(rect);
    let inner_pts = ring_pts(inner);
    let mut mesh = egui::Mesh::default();
    mesh.vertices.reserve(16);
    mesh.indices.reserve(48);

    for (i, pos) in outer.into_iter().enumerate() {
        let color = if i.is_multiple_of(2) {
            corner_col
        } else {
            edge_col
        };
        mesh.vertices.push(egui::epaint::Vertex {
            pos,
            uv: egui::epaint::WHITE_UV,
            color,
        });
    }
    for pos in inner_pts {
        mesh.vertices.push(egui::epaint::Vertex {
            pos,
            uv: egui::epaint::WHITE_UV,
            color: clear,
        });
    }

    for i in 0..8u32 {
        let next = (i + 1) % 8;
        mesh.add_triangle(i, next, 8 + next);
        mesh.add_triangle(i, 8 + next, 8 + i);
    }

    Some(mesh)
}

/// Draw a subtle radial-style dark vignette around the 2D canvas border so the
/// galaxy map feels framed like a recessed tactical display.
fn draw_canvas_vignette(painter: &egui::Painter, rect: Rect) {
    if let Some(mesh) = build_vignette_mesh(rect) {
        painter.add(egui::Shape::mesh(mesh));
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
    theme::popover_frame()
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

    #[test]
    fn build_vignette_mesh_produces_valid_ring() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mesh = build_vignette_mesh(rect).expect("valid vignette mesh");
        assert_eq!(mesh.vertices.len(), 16);
        assert_eq!(mesh.indices.len(), 48);
        // Inner ring vertices fade completely to transparent.
        for v in &mesh.vertices[8..] {
            assert_eq!(v.color, Color32::TRANSPARENT);
        }
        // Tiny rects skip vignette safely.
        assert!(build_vignette_mesh(Rect::from_min_size(Pos2::ZERO, Vec2::splat(10.0))).is_none());
    }

    #[test]
    fn sector_display_label_strips_redundant_cluster_prefix() {
        assert_eq!(
            sector_display_label(
                "Hatikvah's Choice III",
                Some("Hatikvah's Choice"),
                2,
                18.0,
                true
            ),
            "III"
        );
        // Keeps full name when single-sector cluster, cluster labels off, or zoomed way in.
        assert_eq!(
            sector_display_label("Argon Prime", Some("Argon Prime"), 1, 18.0, true),
            "Argon Prime"
        );
        assert_eq!(
            sector_display_label(
                "Hatikvah's Choice III",
                Some("Hatikvah's Choice"),
                2,
                18.0,
                false
            ),
            "Hatikvah's Choice III"
        );
        assert_eq!(
            sector_display_label(
                "Hatikvah's Choice III",
                Some("Hatikvah's Choice"),
                2,
                72.0,
                true
            ),
            "Hatikvah's Choice III"
        );
    }

    #[test]
    fn hex_perimeter_point_cardinal_and_diagonal_exact() {
        let center = Pos2::new(100.0, 200.0);
        let r = 40.0_f32;
        let apothem = r * 3.0_f32.sqrt() * 0.5;
        let eps = 1e-4;

        // East & West hit the left/right vertices at exact circumradius R
        let east = hex_perimeter_point(center, Vec2::new(10.0, 0.0), r);
        assert!((east.x - (center.x + r)).abs() < eps);
        assert!((east.y - center.y).abs() < eps);

        let west = hex_perimeter_point(center, Vec2::new(-5.0, 0.0), r);
        assert!((west.x - (center.x - r)).abs() < eps);
        assert!((west.y - center.y).abs() < eps);

        // North & South hit the top/bottom flat edges at exact apothem R * sqrt(3)/2
        let north = hex_perimeter_point(center, Vec2::new(0.0, -3.0), r);
        assert!((north.x - center.x).abs() < eps);
        assert!((north.y - (center.y - apothem)).abs() < eps);

        let south = hex_perimeter_point(center, Vec2::new(0.0, 7.0), r);
        assert!((south.x - center.x).abs() < eps);
        assert!((south.y - (center.y + apothem)).abs() < eps);

        // All 6 hex vertices (k * 60°) land at exact distance R
        for k in 0..6 {
            let a = std::f32::consts::FRAC_PI_3 * k as f32;
            let p = hex_perimeter_point(center, Vec2::new(a.cos(), a.sin()), r);
            assert!(
                (p.x - (center.x + r * a.cos())).abs() < eps
                    && (p.y - (center.y + r * a.sin())).abs() < eps,
                "vertex {k} mismatch: {p:?}"
            );
        }

        // All 6 edge midpoints (30° + k * 60°) land at exact apothem distance R * sqrt(3)/2
        for k in 0..6 {
            let a = std::f32::consts::FRAC_PI_6 + std::f32::consts::FRAC_PI_3 * k as f32;
            let p = hex_perimeter_point(center, Vec2::new(a.cos(), a.sin()), r);
            let dist = (p - center).length();
            assert!(
                (dist - apothem).abs() < eps,
                "edge midpoint {k} dist={dist} expected={apothem}"
            );
        }

        // 45° diagonal satisfies slanted edge equation |dx| + |dy| / sqrt(3) == R
        let diag = hex_perimeter_point(center, Vec2::new(1.0, 1.0), r);
        let dx = (diag.x - center.x).abs();
        let dy = (diag.y - center.y).abs();
        assert!((dx - dy).abs() < eps);
        assert!(((dx + dy / 3.0_f32.sqrt()) - r).abs() < eps);
        assert!(dy <= apothem + eps);

        // Degenerate inputs safely return center without NaN
        assert_eq!(hex_perimeter_point(center, Vec2::ZERO, r), center);
        assert_eq!(hex_perimeter_point(center, Vec2::X, 0.0), center);
    }

    #[test]
    fn bezier_sampling_and_tangents_match_analytic_derivatives() {
        let p0 = Pos2::new(0.0, 0.0);
        let ctrl = Pos2::new(50.0, -50.0);
        let p1 = Pos2::new(100.0, 0.0);
        let eps = 1e-4;

        // Straight segment tangent is constant unit chord
        let t_straight = sample_quad_bezier_tangent(p0, None, Pos2::new(30.0, 40.0), 0.35);
        assert!((t_straight.x - 0.6).abs() < eps);
        assert!((t_straight.y - 0.8).abs() < eps);

        // Quadratic bezier endpoints & midpoint
        assert_eq!(sample_quad_bezier(p0, Some(ctrl), p1, 0.0), p0);
        assert_eq!(sample_quad_bezier(p0, Some(ctrl), p1, 1.0), p1);
        let mid = sample_quad_bezier(p0, Some(ctrl), p1, 0.5);
        assert!((mid.x - 50.0).abs() < eps);
        assert!((mid.y - (-25.0)).abs() < eps);

        // Departure tangent at t=0 points along (ctrl - p0) = (1, -1) / sqrt(2)
        let t0 = sample_quad_bezier_tangent(p0, Some(ctrl), p1, 0.0);
        let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
        assert!((t0.x - inv_sqrt2).abs() < eps);
        assert!((t0.y - (-inv_sqrt2)).abs() < eps);

        // Apex tangent at t=0.5 is purely horizontal +X
        let t_mid = sample_quad_bezier_tangent(p0, Some(ctrl), p1, 0.5);
        assert!((t_mid.x - 1.0).abs() < eps);
        assert!(t_mid.y.abs() < eps);

        // Arrival tangent at t=1 points along (p1 - ctrl) = (1, 1) / sqrt(2)
        let t1 = sample_quad_bezier_tangent(p0, Some(ctrl), p1, 1.0);
        assert!((t1.x - inv_sqrt2).abs() < eps);
        assert!((t1.y - inv_sqrt2).abs() < eps);

        // Sampled curve uses 24 segments (25 vertices)
        let pts = sample_route_points(p0, Some(ctrl), p1);
        assert_eq!(pts.len(), ROUTE_BEZIER_SEGMENTS + 1);
        assert_eq!(pts.first().copied(), Some(p0));
        assert_eq!(pts.last().copied(), Some(p1));
    }

    #[test]
    fn route_cache_invalidates_when_route_revision_changes() {
        use map_domain::universe::{Connection, Sector};
        let mut u = Universe::default();
        u.sectors.push(Sector {
            id: SectorId(1),
            name: "A".into(),
            faction: None,
            map_position: GVec2::new(0.0, 0.0),
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        u.sectors.push(Sector {
            id: SectorId(2),
            name: "B".into(),
            faction: None,
            map_position: GVec2::new(20.0, 0.0),
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        u.connections.push(Connection {
            from: SectorId(1),
            to: SectorId(2),
            gate_type: GateType::Standard,
            active: true,
        });

        let mut mv = MapView::default();
        mv.ensure_route_cache(&u);
        assert_eq!(mv.cached_routes.len(), 1);
        assert!(mv.cached_routes[0].active);

        // Flip active state & bump route_revision (as apply_gate_overrides does).
        u.connections[0].active = false;
        u.route_revision += 1;
        mv.ensure_route_cache(&u);
        assert_eq!(mv.cached_routes.len(), 1);
        assert!(!mv.cached_routes[0].active);
    }
}

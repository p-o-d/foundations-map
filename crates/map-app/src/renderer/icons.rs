//! Hand-drawn vector icon set for the 3D sector view and inspector panel.
//!
//! Three super-category frames + 14 inner-glyph paint functions + tactical
//! hover/selection reticles. All drawing goes through `egui::Painter`.

use egui::{Color32, CornerRadius, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};

use crate::renderer::atlas::{IconId, SuperCategory};
use crate::theme;

pub const HALF_NORMAL: f32 = 10.5;
pub const HALF_SELECTED: f32 = 14.0;
pub const STROKE_NORMAL: f32 = 1.6;
pub const STROKE_SELECTED: f32 = 2.2;

pub const SELECTION_COLOR: Color32 = theme::SELECTION;
const STATIC_FRAME_COLOR: Color32 = Color32::from_rgb(138, 154, 182);

/// Square rounded frame with dark translucent backdrop for station icons.
pub fn draw_station_frame(painter: &Painter, center: Pos2, half: f32, stroke: f32, color: Color32) {
    let rect = Rect::from_center_size(center, Vec2::splat(half * 2.0));
    painter.rect_filled(rect, 2.5, theme::with_alpha(theme::BG_VOID, 200));
    painter.rect_stroke(rect, 2.5, Stroke::new(stroke, color), StrokeKind::Outside);
}

/// Square rounded frame with dark translucent backdrop for static icons
/// (anomaly, resource zone). Highlights with `SELECTION_COLOR` when selected.
pub fn draw_static_frame(painter: &Painter, center: Pos2, half: f32, stroke: f32, selected: bool) {
    let rect = Rect::from_center_size(center, Vec2::splat(half * 2.0));
    let col = if selected {
        SELECTION_COLOR
    } else {
        STATIC_FRAME_COLOR
    };
    painter.rect_filled(rect, 2.5, theme::with_alpha(theme::BG_VOID, 195));
    painter.rect_stroke(rect, 2.5, Stroke::new(stroke, col), StrokeKind::Outside);
}

/// Draw a sleek sci-fi tactical target reticle (4 corner brackets + soft glow)
/// around a selected 3D icon or gate.
pub fn draw_selection_reticle(
    painter: &Painter,
    center: Pos2,
    half: f32,
    color: Color32,
    pulse: f32,
) {
    let pad = half + 5.5 + pulse * 1.5;
    let arm = (half * 0.45).clamp(4.5, 8.0);
    // Soft halo behind the icon
    painter.circle_filled(center, pad + 3.0, theme::with_alpha(color, 26));
    painter.circle_stroke(
        center,
        pad + 2.0,
        Stroke::new(1.0, theme::with_alpha(color, 70)),
    );

    let stroke = Stroke::new(2.0, color);
    let corners = [
        (Pos2::new(center.x - pad, center.y - pad), 1.0_f32, 1.0_f32),
        (Pos2::new(center.x + pad, center.y - pad), -1.0, 1.0),
        (Pos2::new(center.x + pad, center.y + pad), -1.0, -1.0),
        (Pos2::new(center.x - pad, center.y + pad), 1.0, -1.0),
    ];
    for (c, dx, dy) in corners {
        painter.line_segment([c, Pos2::new(c.x + dx * arm, c.y)], stroke);
        painter.line_segment([c, Pos2::new(c.x, c.y + dy * arm)], stroke);
    }
}

/// Subtle bright outer ring when hovering a 3D target.
pub fn draw_hover_ring(painter: &Painter, center: Pos2, half: f32, color: Color32) {
    let r = half + 4.5;
    painter.circle_filled(center, r, theme::with_alpha(color, 24));
    painter.circle_stroke(center, r, Stroke::new(1.3, theme::with_alpha(color, 185)));
}

/// Soft pulsing violet halo ring drawn behind Anomaly icons in 3D view so
/// spatial anomalies remain distinct and atmospheric from any viewing angle.
pub fn draw_anomaly_pulse(painter: &Painter, center: Pos2, half: f32, time: f32, selected: bool) {
    let base_col = if selected {
        SELECTION_COLOR
    } else {
        Color32::from_rgb(168, 132, 248)
    };
    let wave = (time * 0.65).fract();
    let r_wave = half + 2.5 + wave * 11.0;
    let alpha_wave = ((1.0 - wave) * 145.0).round() as u8;
    painter.circle_filled(center, half + 3.0, theme::with_alpha(base_col, 22));
    painter.circle_stroke(
        center,
        r_wave,
        Stroke::new(1.2, theme::with_alpha(base_col, alpha_wave)),
    );
}

/// Clean tiny top-right corner pill showing the number of docked ships on a
/// station or capital ship in 3D view.
pub fn draw_docked_badge(
    painter: &Painter,
    center: Pos2,
    half: f32,
    count: usize,
    accent: Color32,
    selected: bool,
) {
    if count == 0 {
        return;
    }
    let text = if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    };
    let font = FontId::monospace(8.5);
    let fg = if selected {
        SELECTION_COLOR
    } else {
        theme::TEXT_PRIMARY
    };
    let border = if selected {
        SELECTION_COLOR
    } else {
        theme::with_alpha(theme::lerp_color(accent, theme::ACCENT, 0.45), 210)
    };
    let galley = painter.layout_no_wrap(text, font, fg);
    let pill_w = (galley.rect.width() + 6.0).max(13.5);
    let pill_h = 12.0;
    let anchor = Pos2::new(center.x + half + 1.0, center.y - half - 1.0);
    let rect = Rect::from_center_size(anchor, Vec2::new(pill_w, pill_h));
    let cr = CornerRadius::same(6);
    painter.rect_filled(rect, cr, theme::with_alpha(theme::BG_VOID, 236));
    painter.rect_stroke(rect, cr, Stroke::new(1.0, border), StrokeKind::Inside);
    let text_pos = Pos2::new(
        rect.center().x - galley.rect.width() * 0.5,
        rect.center().y - galley.rect.height() * 0.5,
    );
    painter.galley(text_pos, galley, fg);
}

/// Draw a compact inline vector icon inside the side inspector panel.
pub fn draw_mini_icon(
    painter: &Painter,
    icon: IconId,
    center: Pos2,
    half: f32,
    color: Color32,
    wreck: bool,
) {
    let glyph_half = match icon.super_category() {
        SuperCategory::Station => {
            draw_station_frame(painter, center, half, 1.2, color);
            half
        }
        SuperCategory::Static => {
            draw_static_frame(painter, center, half, 1.1, false);
            half
        }
        SuperCategory::Ship => {
            // Ships have no outer box frame; scale slightly up so small/medium
            // ship silhouettes stay legible in Inspector lists.
            half * 1.28
        }
    };
    draw_glyph(painter, icon, center, glyph_half, color, wreck);
}

/// Paint the inner glyph for `icon` at `center`.
pub fn draw_glyph(
    painter: &Painter,
    icon: IconId,
    center: Pos2,
    half: f32,
    frame_color: Color32,
    wreck: bool,
) {
    let s = half / 8.0;
    let white = Color32::WHITE;

    // Wreck stations: skip the detail glyph, hatch the frame interior instead.
    if wreck && icon.super_category() == SuperCategory::Station {
        hatched_square(painter, center, half, frame_color);
        return;
    }

    match icon {
        IconId::Factory => glyph_factory(painter, center, s, white, frame_color),
        IconId::WharfShipyard => glyph_wharf_shipyard(painter, center, s, white, frame_color),
        IconId::Defense => glyph_defense(painter, center, s, white, frame_color),
        IconId::Trading => glyph_trading(painter, center, s, white, frame_color),
        IconId::EquipDock => glyph_equip_dock(painter, center, s, white, frame_color),
        IconId::HQ => glyph_hq(painter, center, s, white, frame_color),
        IconId::PlayerStation => glyph_player_station(painter, center, s, white, frame_color),
        IconId::GenericStation => glyph_generic_station(painter, center, s, white, frame_color),

        IconId::Capital => glyph_capital(painter, center, s, frame_color, wreck),
        IconId::Medium => glyph_medium(painter, center, s, frame_color, wreck),
        IconId::Small => glyph_small(painter, center, s, frame_color, wreck),
        IconId::Transport => glyph_transport(painter, center, s, frame_color, wreck),

        IconId::Anomaly => glyph_anomaly(painter, center, s, frame_color),
        IconId::ResourceZone => glyph_resource_zone(painter, center, s, frame_color),
    }
}

// -------------------------------------------------------------------------
// Station glyphs
// -------------------------------------------------------------------------

fn glyph_factory(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    path_filled(
        p,
        c,
        s,
        white,
        &[
            (0.0, -5.9),
            (4.8, -3.2),
            (4.8, 3.2),
            (0.0, 5.9),
            (-4.8, 3.2),
            (-4.8, -3.2),
        ],
    );
    rect_fill(p, c, s, white, -1.4, -6.2, 2.8, 3.0);
    rect_fill(p, c, s, white, -1.4, 3.2, 2.8, 3.0);
    p.circle_filled(c, 1.9 * s, accent);
}

fn glyph_wharf_shipyard(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    rect_fill(p, c, s, white, -5.9, -5.8, 2.7, 11.6);
    rect_fill(p, c, s, white, 3.2, -5.8, 2.7, 11.6);
    rect_fill(p, c, s, white, -5.9, -5.8, 11.8, 2.7);
    path_filled(
        p,
        c,
        s,
        accent,
        &[(0.0, -2.6), (2.4, 2.6), (0.0, 5.2), (-2.4, 2.6)],
    );
}

fn glyph_trading(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    rect_fill(p, c, s, white, -5.7, -4.9, 4.0, 4.0);
    rect_fill(p, c, s, white, 1.7, -4.9, 4.0, 4.0);
    rect_fill(p, c, s, white, -2.0, 1.1, 4.0, 4.0);
    path_filled(
        p,
        c,
        s,
        accent,
        &[
            (-3.7, -0.9),
            (0.0, 1.1),
            (3.7, -0.9),
            (3.7, 1.2),
            (0.0, 3.2),
            (-3.7, 1.2),
        ],
    );
}

fn glyph_equip_dock(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    path_filled(
        p,
        c,
        s,
        white,
        &[
            (-5.9, -5.5),
            (-2.3, -5.5),
            (-2.3, -2.7),
            (-4.0, -2.7),
            (-4.0, 2.7),
            (-2.3, 2.7),
            (-2.3, 5.5),
            (-5.9, 5.5),
        ],
    );
    path_filled(
        p,
        c,
        s,
        white,
        &[
            (5.9, -5.5),
            (2.3, -5.5),
            (2.3, -2.7),
            (4.0, -2.7),
            (4.0, 2.7),
            (2.3, 2.7),
            (2.3, 5.5),
            (5.9, 5.5),
        ],
    );
    rect_fill(p, c, s, accent, -1.7, -1.7, 3.4, 3.4);
}

fn glyph_hq(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    path_filled(
        p,
        c,
        s,
        white,
        &[
            (0.0, -6.2),
            (3.1, -3.4),
            (2.0, -1.2),
            (5.7, 1.2),
            (3.8, 5.5),
            (0.0, 3.6),
            (-3.8, 5.5),
            (-5.7, 1.2),
            (-2.0, -1.2),
            (-3.1, -3.4),
        ],
    );
    p.circle_filled(c, 1.8 * s, accent);
}

fn glyph_player_station(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    rect_fill(p, c, s, accent, -5.8, -1.4, 3.1, 2.8);
    rect_fill(p, c, s, accent, 2.7, -1.4, 3.1, 2.8);
    rect_fill(p, c, s, accent, -1.4, -5.8, 2.8, 3.1);
    rect_fill(p, c, s, accent, -1.4, 2.7, 2.8, 3.1);
    path_filled(
        p,
        c,
        s,
        white,
        &[(0.0, -2.8), (2.1, 0.0), (0.0, 2.8), (-2.1, 0.0)],
    );
}

fn glyph_generic_station(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    rect_fill(p, c, s, white, -3.5, -3.5, 7.0, 7.0);
    rect_fill(p, c, s, white, -5.8, -1.9, 2.8, 3.8);
    rect_fill(p, c, s, white, 3.0, -1.9, 2.8, 3.8);
    rect_fill(p, c, s, white, -1.9, -5.8, 3.8, 2.8);
    p.circle_filled(c, 1.4 * s, accent);
}

fn glyph_defense(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    path_filled(
        p,
        c,
        s,
        white,
        &[
            (0.0, -6.1),
            (3.2, -1.6),
            (1.5, 0.2),
            (-1.5, 0.2),
            (-3.2, -1.6),
        ],
    );
    path_filled(
        p,
        c,
        s,
        white,
        &[(5.9, 4.7), (0.8, 4.7), (-0.1, 2.4), (1.6, 0.8), (4.8, 1.6)],
    );
    path_filled(
        p,
        c,
        s,
        white,
        &[
            (-5.9, 4.7),
            (-0.8, 4.7),
            (0.1, 2.4),
            (-1.6, 0.8),
            (-4.8, 1.6),
        ],
    );
    path_filled(
        p,
        c,
        s,
        accent,
        &[
            (0.0, -2.3),
            (2.4, -0.2),
            (1.5, 3.2),
            (0.0, 4.4),
            (-1.5, 3.2),
            (-2.4, -0.2),
        ],
    );
}

// -------------------------------------------------------------------------
// Ship glyphs — concave hulls in faction colour with subtle crisp rim.
// -------------------------------------------------------------------------

fn glyph_capital(p: &Painter, c: Pos2, s: f32, col: Color32, wreck: bool) {
    ship_hull(
        p,
        c,
        s,
        col,
        wreck,
        &[
            (0.0, -7.8),
            (5.6, -2.2),
            (6.7, 4.8),
            (3.4, 5.8),
            (0.0, 7.5),
            (-3.4, 5.8),
            (-6.7, 4.8),
            (-5.6, -2.2),
        ],
    );
}

fn glyph_medium(p: &Painter, c: Pos2, s: f32, col: Color32, wreck: bool) {
    ship_hull(
        p,
        c,
        s,
        col,
        wreck,
        &[
            (0.0, -7.4),
            (1.2, -4.1),
            (4.7, -1.6),
            (2.2, 0.4),
            (1.2, 6.5),
            (0.0, 5.5),
            (-1.2, 6.5),
            (-2.2, 0.4),
            (-4.7, -1.6),
            (-1.2, -4.1),
        ],
    );
}

fn glyph_small(p: &Painter, c: Pos2, s: f32, col: Color32, wreck: bool) {
    ship_hull(
        p,
        c,
        s,
        col,
        wreck,
        &[
            (0.0, -5.6),
            (2.6, -3.8),
            (1.3, -1.5),
            (3.7, 0.7),
            (1.2, 1.0),
            (0.0, 4.8),
            (-1.2, 1.0),
            (-3.7, 0.7),
            (-1.3, -1.5),
            (-2.6, -3.8),
        ],
    );
}

fn glyph_transport(p: &Painter, c: Pos2, s: f32, col: Color32, wreck: bool) {
    ship_hull(
        p,
        c,
        s,
        col,
        wreck,
        &[
            (0.0, -7.4),
            (2.2, -5.8),
            (2.8, -4.0),
            (5.8, -4.0),
            (6.5, -2.8),
            (6.5, 4.6),
            (4.7, 6.4),
            (-4.7, 6.4),
            (-6.5, 4.6),
            (-6.5, -2.8),
            (-5.8, -4.0),
            (-2.8, -4.0),
            (-2.2, -5.8),
        ],
    );
}

// -------------------------------------------------------------------------
// Static glyphs — slate/white, highlighted when selected.
// -------------------------------------------------------------------------

fn glyph_anomaly(p: &Painter, c: Pos2, s: f32, accent: Color32) {
    let ring_col = if accent == SELECTION_COLOR {
        SELECTION_COLOR
    } else {
        Color32::from_rgb(168, 132, 248) // soft violet anomaly ring
    };
    p.circle_stroke(c, 4.7 * s, Stroke::new(1.8 * s, ring_col));
    path_filled(
        p,
        c,
        s,
        Color32::WHITE,
        &[
            (-1.1, -5.8),
            (3.2, -0.8),
            (1.1, -0.8),
            (2.2, 5.8),
            (-3.2, 0.5),
            (-1.0, 0.5),
        ],
    );
}

fn glyph_resource_zone(p: &Painter, c: Pos2, s: f32, accent: Color32) {
    let rock_col = if accent == SELECTION_COLOR {
        SELECTION_COLOR
    } else {
        STATIC_FRAME_COLOR
    };
    path_filled(
        p,
        c,
        s,
        rock_col,
        &[
            (-5.7, -2.9),
            (-3.1, -5.8),
            (-0.7, -3.7),
            (-1.4, -0.9),
            (-4.7, 0.2),
        ],
    );
    path_filled(
        p,
        c,
        s,
        Color32::WHITE,
        &[(2.2, -5.5), (5.8, -2.9), (4.5, 0.5), (1.2, -0.7)],
    );
    path_filled(
        p,
        c,
        s,
        rock_col,
        &[(-1.9, 1.4), (1.5, 0.8), (4.8, 3.4), (2.7, 5.8), (-1.1, 5.4)],
    );
}

// -------------------------------------------------------------------------
// Drawing helpers
// -------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn rect_fill(p: &Painter, c: Pos2, s: f32, col: Color32, x: f32, y: f32, w: f32, h: f32) {
    p.rect_filled(
        Rect::from_min_size(Pos2::new(c.x + x * s, c.y + y * s), Vec2::new(w * s, h * s)),
        0.0,
        col,
    );
}

fn hatch_segments(points: &[Pos2], spacing: f32) -> Vec<[Pos2; 2]> {
    let mut out = Vec::new();
    if points.len() < 3 || spacing <= 0.0 {
        return out;
    }
    let ks: Vec<f32> = points.iter().map(|p| p.x - p.y).collect();
    let kmin = ks.iter().cloned().fold(f32::INFINITY, f32::min);
    let kmax = ks.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let dk = spacing * std::f32::consts::SQRT_2;
    let mut k = kmin + dk;
    while k < kmax {
        let mut hits: Vec<(f32, Pos2)> = Vec::new();
        for i in 0..points.len() {
            let a = points[i];
            let b = points[(i + 1) % points.len()];
            let fa = (a.x - a.y) - k;
            let fb = (b.x - b.y) - k;
            if (fa <= 0.0 && fb > 0.0) || (fa > 0.0 && fb <= 0.0) {
                let u = fa / (fa - fb);
                let p = Pos2::new(a.x + u * (b.x - a.x), a.y + u * (b.y - a.y));
                hits.push((p.x + p.y, p));
            }
        }
        hits.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut i = 0;
        while i + 1 < hits.len() {
            out.push([hits[i].1, hits[i + 1].1]);
            i += 2;
        }
        k += dk;
    }
    out
}

fn path_hatched(p: &Painter, c: Pos2, s: f32, col: Color32, pts: &[(f32, f32)]) {
    let points = pts
        .iter()
        .map(|(x, y)| Pos2::new(c.x + x * s, c.y + y * s))
        .collect::<Vec<_>>();
    let stroke = Stroke::new((0.9 * s).max(1.0), col);
    for seg in hatch_segments(&points, 2.4 * s) {
        p.line_segment(seg, stroke);
    }
    p.add(egui::Shape::Path(egui::epaint::PathShape {
        points,
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new((0.8 * s).max(1.0), col),
    }));
}

fn hatched_square(p: &Painter, c: Pos2, half: f32, col: Color32) {
    let pts = [
        Pos2::new(c.x - half, c.y - half),
        Pos2::new(c.x + half, c.y - half),
        Pos2::new(c.x + half, c.y + half),
        Pos2::new(c.x - half, c.y + half),
    ];
    let stroke = Stroke::new((0.11 * half).max(1.0), col);
    for seg in hatch_segments(&pts, 0.30 * half) {
        p.line_segment(seg, stroke);
    }
}

fn ship_hull(p: &Painter, c: Pos2, s: f32, col: Color32, wreck: bool, pts: &[(f32, f32)]) {
    if wreck {
        path_hatched(p, c, s, col, pts);
    } else {
        // Dark crisp rim under solid ship silhouette so overlapping ships read cleanly
        let points = pts
            .iter()
            .map(|(x, y)| Pos2::new(c.x + x * s, c.y + y * s))
            .collect::<Vec<_>>();
        p.add(egui::Shape::Path(egui::epaint::PathShape {
            points,
            closed: true,
            fill: col,
            stroke: egui::epaint::PathStroke::new(
                (0.75 * s).clamp(0.7, 1.3),
                theme::with_alpha(theme::BG_VOID, 210),
            ),
        }));
    }
}

fn path_filled(p: &Painter, c: Pos2, s: f32, col: Color32, pts: &[(f32, f32)]) {
    let points = pts
        .iter()
        .map(|(x, y)| Pos2::new(c.x + x * s, c.y + y * s))
        .collect::<Vec<_>>();
    p.add(egui::Shape::Path(egui::epaint::PathShape {
        points,
        closed: true,
        fill: col,
        stroke: egui::epaint::PathStroke::NONE,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hatch_segments_stay_inside_polygon_and_are_nonempty() {
        let sq = [
            Pos2::new(0.0, 0.0),
            Pos2::new(10.0, 0.0),
            Pos2::new(10.0, 10.0),
            Pos2::new(0.0, 10.0),
        ];
        let segs = hatch_segments(&sq, 3.0);
        assert!(!segs.is_empty(), "expected at least one hatch segment");
        let eps = 1e-3;
        for [a, b] in &segs {
            for p in [a, b] {
                assert!(
                    p.x >= -eps && p.x <= 10.0 + eps && p.y >= -eps && p.y <= 10.0 + eps,
                    "hatch point {:?} outside square",
                    p
                );
            }
        }
    }

    #[test]
    fn hatched_square_segments_cover_frame_interior() {
        let half = 11.0;
        let pts = [
            Pos2::new(-half, -half),
            Pos2::new(half, -half),
            Pos2::new(half, half),
            Pos2::new(-half, half),
        ];
        let segs = hatch_segments(&pts, 0.30 * half);
        assert!(
            !segs.is_empty(),
            "expected hatch segments for station wreck"
        );
        let eps = 1e-3;
        for [a, b] in &segs {
            for p in [a, b] {
                assert!(
                    p.x.abs() <= half + eps && p.y.abs() <= half + eps,
                    "hatch point {:?} outside frame square",
                    p
                );
            }
        }
    }

    #[test]
    fn selected_size_larger_than_normal() {
        const {
            assert!(HALF_SELECTED > HALF_NORMAL);
            assert!(STROKE_SELECTED > STROKE_NORMAL);
        }
    }
}

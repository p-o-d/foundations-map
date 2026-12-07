//! Hand-drawn vector icon set for the 3D sector view and inspector panel.
//!
//! Three super-category frames (chamfered octagonal station plates, faceted
//! hexagonal landmark badges, frameless ship hulls) + 14 precision inner-glyph
//! paint functions + tactical hover/selection reticles. All drawing goes
//! through `egui::Painter`.

use std::f32::consts::{FRAC_1_SQRT_2, PI};
use std::sync::OnceLock;

use egui::{
    Color32, CornerRadius, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2,
};

use crate::renderer::atlas::{IconId, SuperCategory};
use crate::theme;

pub const HALF_NORMAL: f32 = 10.5;
pub const HALF_SELECTED: f32 = 12.2;
pub const HALF_XL_COMBAT_NORMAL: f32 = 13.0;
pub const HALF_XL_COMBAT_SELECTED: f32 = 14.8;
pub const STROKE_NORMAL: f32 = 1.6;
pub const STROKE_SELECTED: f32 = 1.9;

/// Per-icon half-extent in logical pixels for 3D tactical view rendering,
/// reticles, hover rings, and docked-ship badges.
///
/// `XlCombat` (battleships/carriers/dreadnoughts) is deliberately larger than
/// all other ship classes so fleet flagships read immediately at a glance,
/// while deployables (`Satellite`, `Turret`, `Drone`) stay compact beneath
/// ships.
pub const fn icon_half_extent(icon: IconId, selected: bool, hovered: bool) -> f32 {
    match icon {
        IconId::XlCombat => {
            if selected {
                HALF_XL_COMBAT_SELECTED
            } else if hovered {
                13.9
            } else {
                HALF_XL_COMBAT_NORMAL
            }
        }
        IconId::XlNonCombat => {
            if selected {
                13.0
            } else if hovered {
                12.1
            } else {
                11.2
            }
        }
        IconId::LargeCombat | IconId::LargeNonCombat => {
            if selected {
                12.4
            } else if hovered {
                11.5
            } else {
                10.6
            }
        }
        IconId::Medium | IconId::Transport => {
            if selected {
                11.6
            } else if hovered {
                10.7
            } else {
                9.8
            }
        }
        IconId::Small | IconId::Satellite => {
            if selected {
                10.8
            } else if hovered {
                9.9
            } else {
                9.0
            }
        }
        IconId::Turret => {
            if selected {
                10.2
            } else if hovered {
                9.3
            } else {
                8.4
            }
        }
        IconId::Drone => {
            if selected {
                9.4
            } else if hovered {
                8.5
            } else {
                7.6
            }
        }
        IconId::Factory
        | IconId::WharfShipyard
        | IconId::Defense
        | IconId::Trading
        | IconId::EquipDock
        | IconId::HQ
        | IconId::PlayerStation
        | IconId::GenericStation
        | IconId::Anomaly
        | IconId::ResourceZone
        | IconId::VaultClosed
        | IconId::VaultOpened => {
            if selected {
                HALF_SELECTED
            } else if hovered {
                HALF_NORMAL + 0.9
            } else {
                HALF_NORMAL
            }
        }
    }
}

pub const SELECTION_COLOR: Color32 = theme::SELECTION;
const STATIC_FRAME_COLOR: Color32 = Color32::from_rgb(144, 158, 196);
const ANOMALY_VIOLET: Color32 = Color32::from_rgb(176, 132, 252);
const ANOMALY_CYAN: Color32 = Color32::from_rgb(76, 214, 248);
const RESOURCE_RIM_COLOR: Color32 = Color32::from_rgb(132, 168, 198);
const STATION_BEVEL_RATIO: f32 = 0.28;
const GLYPH_WHITE: Color32 = Color32::from_rgb(242, 247, 255);

/// Chamfered octagonal tactical badge with ambient glow, dark glass interior,
/// subtle inner faction wash, crisp rim, and luminous bevel highlight ticks.
pub fn draw_station_frame(painter: &Painter, center: Pos2, half: f32, stroke: f32, color: Color32) {
    // 1-3. Filled chamfered octagon layers (ambient glow, dark glass interior, tint wash).
    let mut mesh = Mesh::default();
    append_station_frame_fills(&mut mesh, center, half, color, false, false);
    painter.add(Shape::mesh(mesh));

    // 4-5. Inner bezel rim, outer stroke, and corner highlight ticks.
    draw_station_frame_strokes(painter, center, half, stroke, color, false, false);
}

/// Append a station frame's filled chamfered-octagon layers (ambient glow,
/// dark glass interior, inner faction wash, and optional wreck dim fill) into
/// a shared `egui::Mesh` so multiple stations can share one draw call.
pub fn append_station_frame_fills(
    mesh: &mut Mesh,
    center: Pos2,
    half: f32,
    color: Color32,
    selected: bool,
    wreck: bool,
) {
    let rim = if wreck && !selected {
        theme::lerp_color(color, theme::WRECK_SLATE, 0.55)
    } else {
        color
    };
    append_station_frame_fills_tinted(mesh, center, half, rim, wreck);
}

fn append_station_frame_fills_tinted(
    mesh: &mut Mesh,
    center: Pos2,
    half: f32,
    color: Color32,
    wreck_inner_dim: bool,
) {
    let is_mini = half < 7.0;
    let glow_pad = if is_mini { 1.0 } else { 2.2 };
    let glow_alpha = if is_mini { 18 } else { 26 };

    // 1. Soft outer ambient glow so stations lift cleanly off the dark holotable.
    append_chamfered_octagon(
        mesh,
        center,
        half + glow_pad,
        0.30,
        theme::with_alpha(color, glow_alpha),
    );
    // 2. Deep dark glass interior fill.
    append_chamfered_octagon(
        mesh,
        center,
        half,
        STATION_BEVEL_RATIO,
        theme::with_alpha(theme::BG_VOID, 225),
    );
    // 3. Subtle inner faction tint wash.
    append_chamfered_octagon(
        mesh,
        center,
        (half - 0.45).max(1.0),
        STATION_BEVEL_RATIO,
        theme::with_alpha(color, 22),
    );
    if wreck_inner_dim {
        append_chamfered_octagon(
            mesh,
            center,
            half * 0.87,
            STATION_BEVEL_RATIO,
            theme::with_alpha(theme::BG_VOID, 130),
        );
    }
}

/// Draw the non-filled stroke details of a station frame (inner bezel rim,
/// crisp chamfered outer stroke, and luminous corner highlight ticks).
pub fn draw_station_frame_strokes(
    painter: &Painter,
    center: Pos2,
    half: f32,
    stroke: f32,
    color: Color32,
    selected: bool,
    wreck: bool,
) {
    let rim = if wreck && !selected {
        theme::lerp_color(color, theme::WRECK_SLATE, 0.55)
    } else {
        color
    };
    draw_station_frame_strokes_tinted(painter, center, half, stroke, rim, half < 7.0);
}

fn draw_station_frame_strokes_tinted(
    painter: &Painter,
    center: Pos2,
    half: f32,
    stroke: f32,
    color: Color32,
    is_mini: bool,
) {
    let outer_pts = chamfered_octagon(center, half, STATION_BEVEL_RATIO);

    if !is_mini {
        let rim_pts =
            chamfered_octagon(center, (half - stroke * 0.85).max(1.0), STATION_BEVEL_RATIO);
        painter.add(Shape::Path(egui::epaint::PathShape {
            points: rim_pts,
            closed: true,
            fill: Color32::TRANSPARENT,
            stroke: egui::epaint::PathStroke::new(
                0.75,
                theme::with_alpha(theme::lerp_color(color, Color32::WHITE, 0.35), 42),
            ),
        }));
    }

    // 4. Crisp chamfered outer stroke.
    painter.add(Shape::Path(egui::epaint::PathShape {
        points: outer_pts.clone(),
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new(stroke, color),
    }));

    // 5. Tiny luminous specular corner highlight ticks on the chamfered bevels.
    if !is_mini {
        let top_hi = theme::with_alpha(theme::lerp_color(color, Color32::WHITE, 0.72), 225);
        let bot_hi = theme::with_alpha(theme::lerp_color(color, Color32::WHITE, 0.62), 165);
        let tick_w = (stroke * 0.78).max(1.0);
        // Vertices: 0=(-e,-h), 1=(e,-h), 2=(h,-e), 3=(h,e), 4=(e,h), 5=(-e,h), 6=(-h,e), 7=(-h,-e)
        painter.line_segment([outer_pts[7], outer_pts[0]], Stroke::new(tick_w, top_hi));
        painter.line_segment([outer_pts[1], outer_pts[2]], Stroke::new(tick_w, top_hi));
        painter.line_segment([outer_pts[3], outer_pts[4]], Stroke::new(tick_w, bot_hi));
        painter.line_segment([outer_pts[5], outer_pts[6]], Stroke::new(tick_w, bot_hi));
    }
}

/// Faceted hexagonal glass badge for static landmarks (anomaly, resource zone).
/// Highlights with `SELECTION_COLOR` when selected.
#[allow(dead_code)]
pub fn draw_static_frame(painter: &Painter, center: Pos2, half: f32, stroke: f32, selected: bool) {
    let col = if selected {
        SELECTION_COLOR
    } else {
        STATIC_FRAME_COLOR
    };
    draw_static_frame_tinted(painter, center, half, stroke, col);
}

/// Draw the category- and icon-appropriate tactical frame behind `icon`.
///
/// Stations receive the chamfered octagonal plate (desaturated for wrecks),
/// static landmarks receive the faceted hexagonal glass badge (violet-tinted
/// for anomalies, mineral-slate for resource zones), and ships remain
/// frameless so their silhouettes read directly against space.
#[allow(clippy::too_many_arguments)]
pub fn draw_icon_frame(
    painter: &Painter,
    icon: IconId,
    center: Pos2,
    half: f32,
    stroke: f32,
    color: Color32,
    selected: bool,
    wreck: bool,
) {
    match icon.super_category() {
        SuperCategory::Station => {
            let rim = if wreck && !selected {
                theme::lerp_color(color, theme::WRECK_SLATE, 0.55)
            } else {
                color
            };
            draw_station_frame(painter, center, half, stroke, rim);
        }
        SuperCategory::Static => {
            let rim = if selected {
                SELECTION_COLOR
            } else {
                match icon {
                    IconId::Anomaly => ANOMALY_VIOLET,
                    IconId::ResourceZone => RESOURCE_RIM_COLOR,
                    IconId::VaultClosed => theme::VAULT_CLOSED,
                    IconId::VaultOpened => theme::VAULT_OPENED,
                    _ => STATIC_FRAME_COLOR,
                }
            };
            let (glow_boost, dim_interior) = match icon {
                IconId::VaultClosed => (true, false),
                IconId::VaultOpened => (false, !selected),
                _ => (false, false),
            };
            draw_static_frame_tinted_styled(
                painter,
                center,
                half,
                stroke,
                rim,
                glow_boost,
                dim_interior,
            );
        }
        SuperCategory::Ship | SuperCategory::Deployable => {}
    }
}

fn draw_static_frame_tinted(
    painter: &Painter,
    center: Pos2,
    half: f32,
    stroke: f32,
    color: Color32,
) {
    draw_static_frame_tinted_styled(painter, center, half, stroke, color, false, false);
}

fn draw_static_frame_tinted_styled(
    painter: &Painter,
    center: Pos2,
    half: f32,
    stroke: f32,
    color: Color32,
    glow_boost: bool,
    dim_interior: bool,
) {
    let is_mini = half < 7.0;
    let radius = half * 1.07;

    // 1. Subtle outer ambient halo.
    let halo_pad = if is_mini {
        0.9
    } else if glow_boost {
        2.8
    } else {
        2.0
    };
    let halo_alpha = if is_mini {
        if glow_boost { 28 } else { 18 }
    } else if glow_boost {
        44
    } else if dim_interior {
        12
    } else {
        24
    };
    let glow_pts = point_top_hexagon(center, radius + halo_pad);
    painter.add(Shape::convex_polygon(
        glow_pts,
        theme::with_alpha(color, halo_alpha),
        Stroke::NONE,
    ));

    // 2. Deep dark glass fill + faint tinted wash.
    let hex_pts = point_top_hexagon(center, radius);
    painter.add(Shape::convex_polygon(
        hex_pts.clone(),
        theme::with_alpha(theme::BG_VOID, if dim_interior { 236 } else { 224 }),
        Stroke::NONE,
    ));
    let inner_pts = point_top_hexagon(center, (radius - 0.45).max(1.0));
    let wash_alpha = if glow_boost {
        36
    } else if dim_interior {
        10
    } else {
        20
    };
    painter.add(Shape::convex_polygon(
        inner_pts,
        theme::with_alpha(color, wash_alpha),
        Stroke::NONE,
    ));

    // 3. Crisp hexagonal rim stroke.
    let rim_col = if dim_interior {
        theme::with_alpha(color, 195)
    } else {
        color
    };
    painter.add(Shape::Path(egui::epaint::PathShape {
        points: hex_pts.clone(),
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new(stroke, rim_col),
    }));

    // 4. Luminous crown highlight along the upper two crystal edges.
    if !is_mini && !dim_interior {
        let crown_col = theme::with_alpha(theme::lerp_color(color, Color32::WHITE, 0.68), 205);
        let crown_stroke = Stroke::new((stroke * 0.72).max(0.95), crown_col);
        painter.line_segment([hex_pts[5], hex_pts[0]], crown_stroke);
        painter.line_segment([hex_pts[0], hex_pts[1]], crown_stroke);
    }
}

/// Draw a laconic tactical target reticle (4 razor-sharp minimal L-shaped
/// corner brackets with crisp 1px dark outer backing, zero glow haze) around
/// a selected 3D icon or gate.
pub fn draw_selection_reticle(
    painter: &Painter,
    center: Pos2,
    half: f32,
    color: Color32,
    _pulse: f32,
) {
    let pad = half + (half * 0.34).clamp(3.2, 4.8);
    let arm = (half * 0.42).clamp(4.0, 7.0);
    let back_arm = arm + 0.7;

    let back_stroke = egui::epaint::PathStroke::new(3.7, theme::with_alpha(theme::BG_VOID, 160));
    let bracket_stroke = egui::epaint::PathStroke::new(1.7, color);

    let corners = [
        (Pos2::new(center.x - pad, center.y - pad), 1.0_f32, 1.0_f32),
        (Pos2::new(center.x + pad, center.y - pad), -1.0, 1.0),
        (Pos2::new(center.x + pad, center.y + pad), -1.0, -1.0),
        (Pos2::new(center.x - pad, center.y + pad), 1.0, -1.0),
    ];

    for (c, dx, dy) in corners {
        painter.add(Shape::Path(egui::epaint::PathShape {
            points: vec![
                Pos2::new(c.x + dx * back_arm, c.y),
                c,
                Pos2::new(c.x, c.y + dy * back_arm),
            ],
            closed: false,
            fill: Color32::TRANSPARENT,
            stroke: back_stroke.clone(),
        }));
    }
    for (c, dx, dy) in corners {
        painter.add(Shape::Path(egui::epaint::PathShape {
            points: vec![
                Pos2::new(c.x + dx * arm, c.y),
                c,
                Pos2::new(c.x, c.y + dy * arm),
            ],
            closed: false,
            fill: Color32::TRANSPARENT,
            stroke: bracket_stroke.clone(),
        }));
    }
}

/// Clean laconic hairline circle when hovering a 3D target.
pub fn draw_hover_ring(painter: &Painter, center: Pos2, half: f32, color: Color32) {
    let r = half + (half * 0.32).clamp(2.8, 4.4);
    painter.circle_stroke(center, r, Stroke::new(1.15, theme::with_alpha(color, 185)));
}

/// Soft dual-harmonic pulsing violet halo rings drawn behind Anomaly icons in
/// 3D view so spatial anomalies remain atmospheric and unmistakable.
pub fn draw_anomaly_pulse(painter: &Painter, center: Pos2, half: f32, time: f32, selected: bool) {
    let base_col = if selected {
        SELECTION_COLOR
    } else {
        ANOMALY_VIOLET
    };
    let secondary_col = if selected {
        theme::lerp_color(SELECTION_COLOR, Color32::WHITE, 0.45)
    } else {
        ANOMALY_CYAN
    };
    let wave1 = (time * 0.65).fract();
    let wave2 = (time * 0.65 + 0.5).fract();
    let r1 = half + 2.5 + wave1 * 11.5;
    let r2 = half + 2.0 + wave2 * 10.5;
    let a1 = ((1.0 - wave1) * 145.0).round() as u8;
    let a2 = ((1.0 - wave2) * 80.0).round() as u8;

    painter.circle_filled(center, half + 3.2, theme::with_alpha(base_col, 22));
    painter.circle_stroke(
        center,
        r1,
        Stroke::new(1.2, theme::with_alpha(base_col, a1)),
    );
    painter.circle_stroke(
        center,
        r2,
        Stroke::new(0.95, theme::with_alpha(secondary_col, a2)),
    );
}

/// Slow warm amber-gold beacon pulse drawn behind closed Data/Erlking Vault
/// icons in 3D view so unopened vaults stand out immediately without clutter.
pub fn draw_vault_beacon(painter: &Painter, center: Pos2, half: f32, time: f32, selected: bool) {
    let base_col = if selected {
        SELECTION_COLOR
    } else {
        theme::VAULT_CLOSED
    };
    let highlight_col = theme::lerp_color(base_col, Color32::WHITE, 0.45);
    let wave = (time * 0.42).fract();
    let ring_r = half + 2.8 + wave * 12.0;
    let ring_alpha = ((1.0 - wave) * (1.0 - wave) * 160.0).round() as u8;
    let breath = 0.5 + 0.5 * (time * 2.1).sin();
    let glow_alpha = (20.0 + breath * 16.0).round() as u8;

    painter.circle_filled(center, half + 3.6, theme::with_alpha(base_col, glow_alpha));
    painter.circle_stroke(
        center,
        ring_r,
        Stroke::new(1.25, theme::with_alpha(base_col, ring_alpha)),
    );
    painter.circle_stroke(
        center,
        half + 2.2 + ((wave + 0.5).fract()) * 8.5,
        Stroke::new(
            0.85,
            theme::with_alpha(
                highlight_col,
                ((1.0 - (wave + 0.5).fract()) * 70.0).round() as u8,
            ),
        ),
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
    let nudge = if selected { 4.5 } else { 1.0 };
    let anchor = Pos2::new(center.x + half + nudge, center.y - half - nudge);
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
    let selected = color == SELECTION_COLOR;
    let stroke = match icon.super_category() {
        SuperCategory::Station => 1.2,
        SuperCategory::Static => 1.1,
        SuperCategory::Ship | SuperCategory::Deployable => 0.0,
    };
    draw_icon_frame(painter, icon, center, half, stroke, color, selected, wreck);

    let glyph_half = match icon {
        IconId::XlCombat => half * 1.32,
        _ => match icon.super_category() {
            SuperCategory::Station | SuperCategory::Static => half,
            SuperCategory::Ship => {
                // Ships have no outer badge frame; scale slightly up so ship
                // silhouettes stay crisp and legible in 14×14px Inspector rows.
                half * 1.28
            }
            SuperCategory::Deployable => {
                // Fits Satellite wings + comms wave arcs cleanly inside 14×14px.
                half * 1.22
            }
        },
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

    // Wreck stations: desaturated hazard-hatched chamfered octagon + hairline crack.
    if wreck && icon.super_category() == SuperCategory::Station {
        hatched_wreck_station(painter, center, half, frame_color);
        return;
    }

    match icon {
        IconId::Factory => glyph_factory(painter, center, s, GLYPH_WHITE, frame_color),
        IconId::WharfShipyard => glyph_wharf_shipyard(painter, center, s, GLYPH_WHITE, frame_color),
        IconId::Defense => glyph_defense(painter, center, s, GLYPH_WHITE, frame_color),
        IconId::Trading => glyph_trading(painter, center, s, GLYPH_WHITE, frame_color),
        IconId::EquipDock => glyph_equip_dock(painter, center, s, GLYPH_WHITE, frame_color),
        IconId::HQ => glyph_hq(painter, center, s, GLYPH_WHITE, frame_color),
        IconId::PlayerStation => glyph_player_station(painter, center, s, GLYPH_WHITE, frame_color),
        IconId::GenericStation => {
            glyph_generic_station(painter, center, s, GLYPH_WHITE, frame_color)
        }

        IconId::XlCombat
        | IconId::XlNonCombat
        | IconId::LargeCombat
        | IconId::LargeNonCombat
        | IconId::Medium
        | IconId::Small
        | IconId::Transport
        | IconId::Drone
        | IconId::Turret
        | IconId::Satellite => {
            draw_single_ship_icon(painter, icon, center, half, frame_color, wreck);
        }

        IconId::Anomaly => glyph_anomaly(painter, center, s, frame_color),
        IconId::ResourceZone => glyph_resource_zone(painter, center, s, frame_color),
        IconId::VaultClosed => glyph_vault_closed(painter, center, s, frame_color),
        IconId::VaultOpened => glyph_vault_opened(painter, center, s, frame_color),
    }
}

// -------------------------------------------------------------------------
// Station glyphs
// -------------------------------------------------------------------------

/// Crisp hexagonal industrial manifold with 6 radial precision spokes and a
/// glowing central core dot.
fn glyph_factory(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    let hex_pts = point_top_hexagon(c, 5.4 * s);
    let hi = theme::lerp_color(accent, Color32::WHITE, 0.58);

    // Subtle recessed manifold interior fill.
    p.add(Shape::convex_polygon(
        hex_pts.clone(),
        theme::with_alpha(white, 20),
        Stroke::NONE,
    ));

    // Six crisp radial precision spokes from hub out to every hex vertex.
    let spoke_stroke = Stroke::new((0.92 * s).max(0.85), theme::with_alpha(white, 215));
    for &v in &hex_pts {
        p.line_segment([c, v], spoke_stroke);
    }

    // Crisp hexagonal manifold rim (lean enough to showcase the 6 spokes clearly).
    p.add(Shape::Path(egui::epaint::PathShape {
        points: hex_pts,
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new((1.05 * s).max(0.95), white),
    }));

    // Compact top & bottom industrial coupler lugs.
    rect_fill(p, c, s, white, -0.95, -6.0, 1.9, 1.15);
    rect_fill(p, c, s, white, -0.95, 4.85, 1.9, 1.15);

    // Glowing central core dot framed by a sleek dark collar.
    p.circle_filled(c, 2.2 * s, theme::with_alpha(theme::BG_VOID, 238));
    p.circle_filled(c, 1.95 * s, theme::with_alpha(accent, 95));
    p.circle_filled(c, 1.48 * s, accent);
    p.circle_filled(c, 0.65 * s, hi);
}

/// Inner double-bracket drydock gantry frame + precision ship-keel silhouette
/// in luminous cyan/accent + white gantry pillars.
fn glyph_wharf_shipyard(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    let keel_col = if accent == SELECTION_COLOR {
        SELECTION_COLOR
    } else {
        theme::lerp_color(accent, theme::PLAYER_CYAN, 0.38)
    };
    let keel_hi = theme::lerp_color(keel_col, Color32::WHITE, 0.65);

    // Left & right white vertical drydock gantry pillars.
    rect_fill(p, c, s, white, -5.4, -4.9, 1.65, 9.8);
    rect_fill(p, c, s, white, 3.75, -4.9, 1.65, 9.8);
    // Double-bracket inward gantry arms (top & bottom claws) + subtle top crane beam.
    rect_fill(p, c, s, white, -5.4, -4.9, 3.3, 1.35);
    rect_fill(p, c, s, white, 2.1, -4.9, 3.3, 1.35);
    rect_fill(p, c, s, white, -5.4, 3.55, 3.1, 1.35);
    rect_fill(p, c, s, white, 2.3, 3.55, 3.1, 1.35);
    rect_fill(
        p,
        c,
        s,
        theme::with_alpha(white, 170),
        -2.2,
        -4.75,
        4.4,
        0.95,
    );
    // Mid-bay precision gantry clamps pointing toward the keel.
    rect_fill(
        p,
        c,
        s,
        theme::with_alpha(white, 210),
        -3.75,
        -0.55,
        1.15,
        1.1,
    );
    rect_fill(
        p,
        c,
        s,
        theme::with_alpha(white, 210),
        2.6,
        -0.55,
        1.15,
        1.1,
    );

    // Precision ship-keel silhouette centered in the drydock bay (pre-triangulated once).
    const WHARF_KEEL: &[(f32, f32)] = &[
        (0.0, -3.1),
        (2.25, 1.75),
        (1.1, 2.55),
        (0.0, 4.1),
        (-1.1, 2.55),
        (-2.25, 1.75),
    ];
    static WHARF_KEEL_TRIS: OnceLock<Vec<[u32; 3]>> = OnceLock::new();
    let keel_pts = scale_pts(c, s, WHARF_KEEL);
    fill_pretriangulated(
        p,
        &keel_pts,
        cached_hull_triangles(WHARF_KEEL, &WHARF_KEEL_TRIS),
        keel_col,
    );
    p.line_segment(
        [Pos2::new(c.x, c.y - 2.2 * s), Pos2::new(c.x, c.y + 3.0 * s)],
        Stroke::new((0.85 * s).max(0.8), keel_hi),
    );
}

/// Interlocked dual-diamond commerce emblem framed by a sleek orbital exchange ring.
fn glyph_trading(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    let hi = theme::lerp_color(accent, Color32::WHITE, 0.42);
    let ring_col = theme::with_alpha(hi, 145);

    // Subtle orbital exchange arcs framing top and bottom.
    let arc_w = (0.85 * s).max(0.85);
    stroke_arc(
        p,
        c,
        5.05 * s,
        -2.55,
        -0.58,
        14,
        Stroke::new(arc_w, ring_col),
    );
    stroke_arc(p, c, 5.05 * s, 0.58, 2.55, 14, Stroke::new(arc_w, ring_col));

    // Left commerce diamond (crisp white).
    let left_d = scale_pts(
        c,
        s,
        &[(-1.6, -3.55), (1.55, 0.0), (-1.6, 3.55), (-4.75, 0.0)],
    );
    p.add(Shape::convex_polygon(
        left_d.clone(),
        theme::with_alpha(white, 34),
        Stroke::NONE,
    ));
    p.add(Shape::Path(egui::epaint::PathShape {
        points: left_d,
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new((1.2 * s).max(1.0), white),
    }));

    // Right commerce diamond (luminous accent).
    let right_d = scale_pts(
        c,
        s,
        &[(1.6, -3.55), (4.75, 0.0), (1.6, 3.55), (-1.55, 0.0)],
    );
    p.add(Shape::convex_polygon(
        right_d.clone(),
        theme::with_alpha(accent, 48),
        Stroke::NONE,
    ));
    p.add(Shape::Path(egui::epaint::PathShape {
        points: right_d,
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new((1.2 * s).max(1.0), hi),
    }));

    // Crisp interlocked central lozenge + luminous exchange core pip.
    let center_d = scale_pts(c, s, &[(0.0, -1.8), (1.45, 0.0), (0.0, 1.8), (-1.45, 0.0)]);
    p.add(Shape::convex_polygon(center_d, white, Stroke::NONE));
    p.circle_filled(c, 0.72 * s, accent);
}

/// Symmetric repair/refit caliper bay + luminous dock core.
fn glyph_equip_dock(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    let hi = theme::lerp_color(accent, Color32::WHITE, 0.58);

    // Left caliper C-jaw (3 clean convex segments).
    rect_fill(p, c, s, white, -5.35, -4.6, 1.75, 9.2);
    path_convex(
        p,
        c,
        s,
        white,
        &[(-5.35, -4.6), (-1.45, -4.6), (-2.15, -2.95), (-5.35, -2.95)],
    );
    path_convex(
        p,
        c,
        s,
        white,
        &[(-5.35, 2.95), (-2.15, 2.95), (-1.45, 4.6), (-5.35, 4.6)],
    );

    // Right caliper C-jaw (mirror).
    rect_fill(p, c, s, white, 3.6, -4.6, 1.75, 9.2);
    path_convex(
        p,
        c,
        s,
        white,
        &[(1.45, -4.6), (5.35, -4.6), (5.35, -2.95), (2.15, -2.95)],
    );
    path_convex(
        p,
        c,
        s,
        white,
        &[(2.15, 2.95), (5.35, 2.95), (5.35, 4.6), (1.45, 4.6)],
    );

    // Precision horizontal alignment guide ticks into the dock bay.
    let guide_stroke = Stroke::new((0.85 * s).max(0.8), theme::with_alpha(hi, 185));
    p.line_segment(
        [Pos2::new(c.x - 3.6 * s, c.y), Pos2::new(c.x - 2.2 * s, c.y)],
        guide_stroke,
    );
    p.line_segment(
        [Pos2::new(c.x + 2.2 * s, c.y), Pos2::new(c.x + 3.6 * s, c.y)],
        guide_stroke,
    );

    // Luminous central dock core (ambient glow + chamfered octagon core + bright center).
    p.circle_filled(c, 2.35 * s, theme::with_alpha(accent, 68));
    let core_oct = chamfered_octagon(c, 1.75 * s, 0.30);
    p.add(Shape::convex_polygon(core_oct, accent, Stroke::NONE));
    rect_fill(p, c, s, hi, -0.62, -0.62, 1.24, 1.24);
}

/// Subtle outer crown diamond accent + radiant command starburst core.
fn glyph_hq(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    let hi = theme::lerp_color(accent, Color32::WHITE, 0.52);

    // Subtle outer crown diamond accent framing the starburst.
    let crown_d = scale_pts(c, s, &[(0.0, -5.9), (5.9, 0.0), (0.0, 5.9), (-5.9, 0.0)]);
    p.add(Shape::Path(egui::epaint::PathShape {
        points: crown_d,
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new((0.95 * s).max(0.85), theme::with_alpha(hi, 175)),
    }));

    // Secondary diagonal command rays.
    let diag_ray = (2.95_f32 * FRAC_1_SQRT_2) * s;
    let diag_stroke = Stroke::new((0.9 * s).max(0.85), theme::with_alpha(white, 175));
    p.line_segment(
        [
            Pos2::new(c.x - diag_ray, c.y - diag_ray),
            Pos2::new(c.x + diag_ray, c.y + diag_ray),
        ],
        diag_stroke,
    );
    p.line_segment(
        [
            Pos2::new(c.x + diag_ray, c.y - diag_ray),
            Pos2::new(c.x - diag_ray, c.y + diag_ray),
        ],
        diag_stroke,
    );

    // Primary razor-sharp 4-point command starburst (2 clean convex diamonds).
    path_convex(
        p,
        c,
        s,
        white,
        &[(0.0, -5.55), (1.35, 0.0), (0.0, 5.55), (-1.35, 0.0)],
    );
    path_convex(
        p,
        c,
        s,
        white,
        &[(-5.55, 0.0), (0.0, -1.35), (5.55, 0.0), (0.0, 1.35)],
    );

    // Radiant command core with dark separation collar.
    p.circle_filled(c, 2.25 * s, theme::with_alpha(theme::BG_VOID, 235));
    p.circle_filled(c, 1.65 * s, accent);
    p.circle_filled(c, 0.72 * s, Color32::WHITE);
}

/// Luminous cyan/accent double-diamond core + precision 4-wing station struts.
fn glyph_player_station(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    let wing_col = if accent == SELECTION_COLOR {
        SELECTION_COLOR
    } else {
        theme::lerp_color(accent, theme::PLAYER_CYAN, 0.45)
    };
    let wing_hi = theme::lerp_color(wing_col, Color32::WHITE, 0.55);

    // Subtle structural ring linking the 4 wing struts.
    p.circle_stroke(
        c,
        3.65 * s,
        Stroke::new((0.75 * s).max(0.75), theme::with_alpha(wing_col, 105)),
    );

    // 4 precision tapered station struts along N / S / E / W.
    path_convex(
        p,
        c,
        s,
        wing_col,
        &[(-1.15, -5.65), (1.15, -5.65), (0.8, -2.7), (-0.8, -2.7)],
    );
    path_convex(
        p,
        c,
        s,
        wing_col,
        &[(-0.8, 2.7), (0.8, 2.7), (1.15, 5.65), (-1.15, 5.65)],
    );
    path_convex(
        p,
        c,
        s,
        wing_col,
        &[(-5.65, -1.15), (-2.7, -0.8), (-2.7, 0.8), (-5.65, 1.15)],
    );
    path_convex(
        p,
        c,
        s,
        wing_col,
        &[(2.7, -0.8), (5.65, -1.15), (5.65, 1.15), (2.7, 0.8)],
    );

    // Crisp luminous outer diamond -> dark cutout -> glowing inner diamond.
    path_convex(
        p,
        c,
        s,
        white,
        &[(0.0, -3.45), (3.45, 0.0), (0.0, 3.45), (-3.45, 0.0)],
    );
    path_convex(
        p,
        c,
        s,
        theme::with_alpha(theme::BG_VOID, 238),
        &[(0.0, -2.2), (2.2, 0.0), (0.0, 2.2), (-2.2, 0.0)],
    );
    path_convex(
        p,
        c,
        s,
        wing_col,
        &[(0.0, -1.45), (1.45, 0.0), (0.0, 1.45), (-1.45, 0.0)],
    );
    p.circle_filled(c, 0.58 * s, wing_hi);
}

/// Clean modern modular cross-hub with central core ring.
fn glyph_generic_station(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    let hi = theme::lerp_color(accent, Color32::WHITE, 0.5);

    // Four symmetric modular docking arms radiating from the central hub.
    rect_fill(p, c, s, white, -1.05, -5.45, 2.1, 3.0);
    rect_fill(p, c, s, white, -1.05, 2.45, 2.1, 3.0);
    rect_fill(p, c, s, white, -5.45, -1.05, 3.0, 2.1);
    rect_fill(p, c, s, white, 2.45, -1.05, 3.0, 2.1);

    // Central circular hub ring with recessed dark interior + glowing core dot.
    p.circle_filled(c, 2.75 * s, theme::with_alpha(theme::BG_VOID, 235));
    p.circle_stroke(c, 2.55 * s, Stroke::new((1.2 * s).max(1.0), white));
    p.circle_filled(c, 1.3 * s, accent);
    p.circle_filled(c, 0.55 * s, hi);
}

/// Sharp tactical chevron shield plate with precision central turret reticle.
fn glyph_defense(p: &Painter, c: Pos2, s: f32, white: Color32, accent: Color32) {
    let hi = theme::lerp_color(accent, Color32::WHITE, 0.55);

    // Armored shield contour.
    let shield_pts = scale_pts(
        c,
        s,
        &[
            (0.0, -5.55),
            (4.75, -3.5),
            (4.3, 1.05),
            (0.0, 5.65),
            (-4.3, 1.05),
            (-4.75, -3.5),
        ],
    );
    p.add(Shape::convex_polygon(
        shield_pts.clone(),
        theme::with_alpha(accent, 34),
        Stroke::NONE,
    ));

    // Upper armored chevron brow (two clean convex halves).
    path_convex(
        p,
        c,
        s,
        white,
        &[(0.0, -5.55), (4.75, -3.5), (4.5, -1.85), (0.0, -3.55)],
    );
    path_convex(
        p,
        c,
        s,
        white,
        &[(0.0, -5.55), (0.0, -3.55), (-4.5, -1.85), (-4.75, -3.5)],
    );

    // Crisp outer shield rim.
    p.add(Shape::Path(egui::epaint::PathShape {
        points: shield_pts,
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new((1.22 * s).max(1.0), white),
    }));

    // Precision central turret reticle inside the shield (dark backing disc for
    // crisp laser-optic contrast against the shield wash).
    let tc = Pos2::new(c.x, c.y + 0.55 * s);
    let r_ret = 1.95 * s;
    let tick_out = 3.1 * s;
    let ret_col = theme::lerp_color(accent, Color32::WHITE, 0.35);
    let ret_stroke = Stroke::new((0.95 * s).max(0.85), ret_col);
    p.circle_filled(tc, r_ret + 0.35 * s, theme::with_alpha(theme::BG_VOID, 210));
    p.circle_stroke(tc, r_ret, ret_stroke);
    for (ux, uy) in [(0.0_f32, -1.0_f32), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)] {
        p.line_segment(
            [
                Pos2::new(
                    tc.x + ux * (r_ret - 0.25 * s),
                    tc.y + uy * (r_ret - 0.25 * s),
                ),
                Pos2::new(tc.x + ux * tick_out, tc.y + uy * tick_out),
            ],
            ret_stroke,
        );
    }
    p.circle_filled(tc, 0.88 * s, hi);
}

// -------------------------------------------------------------------------
// Ship & deployable glyphs — razor-sharp sci-fi tactical silhouettes
// -------------------------------------------------------------------------

/// Broad crowned super-dreadnought spearhead with armored forward shoulder
/// sponsons, flared broadside wings, and triple rear engine nacelles.
const XL_COMBAT_HULL: &[(f32, f32)] = &[
    (0.0, -8.0),
    (2.1, -5.6),
    (4.2, -4.6),
    (4.5, -2.5),
    (3.8, -1.7),
    (7.6, 2.2),
    (7.3, 4.9),
    (5.9, 7.0),
    (3.5, 7.0),
    (2.7, 5.2),
    (1.3, 5.2),
    (1.1, 7.2),
    (-1.1, 7.2),
    (-1.3, 5.2),
    (-2.7, 5.2),
    (-3.5, 7.0),
    (-5.9, 7.0),
    (-7.3, 4.9),
    (-7.6, 2.2),
    (-3.8, -1.7),
    (-4.5, -2.5),
    (-4.2, -4.6),
    (-2.1, -5.6),
];

/// Wide twin-pronged industrial catamaran / orbital gantry hull for XL
/// Construction Vessels and Auxiliary Resuppliers.
const XL_NON_COMBAT_HULL: &[(f32, f32)] = &[
    (2.3, -7.2),
    (5.8, -7.2),
    (7.2, -5.6),
    (7.2, 4.4),
    (5.8, 5.8),
    (4.8, 5.8),
    (4.5, 7.0),
    (2.1, 7.0),
    (1.8, 5.8),
    (-1.8, 5.8),
    (-2.1, 7.0),
    (-4.5, 7.0),
    (-4.8, 5.8),
    (-5.8, 5.8),
    (-7.2, 4.4),
    (-7.2, -5.6),
    (-5.8, -7.2),
    (-2.3, -7.2),
    (-2.3, -2.6),
    (2.3, -2.6),
];

/// Lean predatory dagger-wedge destroyer with swept battle wings and twin
/// rear engine pods.
const LARGE_COMBAT_HULL: &[(f32, f32)] = &[
    (0.0, -7.8),
    (1.55, -4.6),
    (2.85, -3.1),
    (5.8, 2.2),
    (5.6, 4.4),
    (4.6, 6.2),
    (2.3, 6.2),
    (1.75, 4.3),
    (0.0, 5.1),
    (-1.75, 4.3),
    (-2.3, 6.2),
    (-4.6, 6.2),
    (-5.6, 4.4),
    (-5.8, 2.2),
    (-2.85, -3.1),
    (-1.55, -4.6),
];

/// Elongated heavy bulk-carrier with chamfered forward command cab, neck,
/// and twin long cargo holds (L freighters, miners, Teuta).
const LARGE_NON_COMBAT_HULL: &[(f32, f32)] = &[
    (-2.1, -7.4),
    (2.1, -7.4),
    (2.95, -6.1),
    (2.2, -4.5),
    (5.1, -4.5),
    (5.8, -3.5),
    (5.8, 5.1),
    (4.9, 6.0),
    (2.25, 6.0),
    (2.25, 7.0),
    (-2.25, 7.0),
    (-2.25, 6.0),
    (-4.9, 6.0),
    (-5.8, 5.1),
    (-5.8, -3.5),
    (-5.1, -4.5),
    (-2.2, -4.5),
    (-2.95, -6.1),
];

const MEDIUM_HULL: &[(f32, f32)] = &[
    (0.0, -7.4),
    (1.75, -3.25),
    (6.25, 1.4),
    (5.45, 2.45),
    (2.5, 1.45),
    (2.95, 5.95),
    (1.35, 5.2),
    (0.0, 3.0),
    (-1.35, 5.2),
    (-2.95, 5.95),
    (-2.5, 1.45),
    (-5.45, 2.45),
    (-6.25, 1.4),
    (-1.75, -3.25),
];

const SMALL_HULL: &[(f32, f32)] = &[
    (0.0, -6.55),
    (5.15, 3.8),
    (1.85, 2.15),
    (0.0, 3.65),
    (-1.85, 2.15),
    (-5.15, 3.8),
];

const TRANSPORT_HULL: &[(f32, f32)] = &[
    (-2.25, -6.55),
    (2.25, -6.55),
    (2.95, -5.0),
    (2.25, -3.65),
    (5.85, -3.65),
    (6.4, -2.75),
    (6.4, 4.2),
    (5.55, 5.2),
    (2.3, 5.2),
    (2.3, 6.4),
    (-2.3, 6.4),
    (-2.3, 5.2),
    (-5.55, 5.2),
    (-6.4, 4.2),
    (-6.4, -2.75),
    (-5.85, -3.65),
    (-2.25, -3.65),
    (-2.95, -5.0),
];

/// Symmetric 12-vertex quad-fin X-frame micro-drone silhouette.
const DRONE_HULL: &[(f32, f32)] = &[
    (0.0, -2.35),
    (3.6, -5.6),
    (5.6, -3.6),
    (2.35, 0.0),
    (5.6, 3.6),
    (3.6, 5.6),
    (0.0, 2.35),
    (-3.6, 5.6),
    (-5.6, 3.6),
    (-2.35, 0.0),
    (-5.6, -3.6),
    (-3.6, -5.6),
];

/// Grounded armored octagonal weapon base topped by twin parallel vertical
/// laser emitter barrels (Laser Tower Mk1 / Mk2).
const TURRET_HULL: &[(f32, f32)] = &[
    (-3.2, -7.2),
    (-1.1, -7.2),
    (-1.1, -2.0),
    (1.1, -2.0),
    (1.1, -7.2),
    (3.2, -7.2),
    (3.2, -1.8),
    (5.6, 0.0),
    (5.6, 3.4),
    (3.5, 5.6),
    (-3.5, 5.6),
    (-5.6, 3.4),
    (-5.6, 0.0),
    (-3.2, -1.8),
];

/// Central octagonal probe bus + top antenna spire + twin vertical solar/sensor
/// wing panels joined by horizontal struts (shifted slightly down so the two
/// concentric comms wave arcs above the mast stay inside `[-8, +8]`).
const SATELLITE_HULL: &[(f32, f32)] = &[
    (0.0, -4.8),
    (0.75, -2.2),
    (1.75, -1.7),
    (2.35, -0.2),
    (3.15, -0.2),
    (3.15, -2.6),
    (7.2, -2.6),
    (7.2, 4.2),
    (3.15, 4.2),
    (3.15, 1.8),
    (2.35, 1.8),
    (1.75, 3.3),
    (0.75, 4.0),
    (-0.75, 4.0),
    (-1.75, 3.3),
    (-2.35, 1.8),
    (-3.15, 1.8),
    (-3.15, 4.2),
    (-7.2, 4.2),
    (-7.2, -2.6),
    (-3.15, -2.6),
    (-3.15, -0.2),
    (-2.35, -0.2),
    (-1.75, -1.7),
    (-0.75, -2.2),
];

static XL_COMBAT_HULL_TRIS: OnceLock<Vec<[u32; 3]>> = OnceLock::new();
static XL_NON_COMBAT_HULL_TRIS: OnceLock<Vec<[u32; 3]>> = OnceLock::new();
static LARGE_COMBAT_HULL_TRIS: OnceLock<Vec<[u32; 3]>> = OnceLock::new();
static LARGE_NON_COMBAT_HULL_TRIS: OnceLock<Vec<[u32; 3]>> = OnceLock::new();
static MEDIUM_HULL_TRIS: OnceLock<Vec<[u32; 3]>> = OnceLock::new();
static SMALL_HULL_TRIS: OnceLock<Vec<[u32; 3]>> = OnceLock::new();
static TRANSPORT_HULL_TRIS: OnceLock<Vec<[u32; 3]>> = OnceLock::new();
static DRONE_HULL_TRIS: OnceLock<Vec<[u32; 3]>> = OnceLock::new();
static TURRET_HULL_TRIS: OnceLock<Vec<[u32; 3]>> = OnceLock::new();
static SATELLITE_HULL_TRIS: OnceLock<Vec<[u32; 3]>> = OnceLock::new();

static WRECK_STATION_HATCH: OnceLock<Vec<[Pos2; 2]>> = OnceLock::new();
static XL_COMBAT_HULL_HATCH: OnceLock<Vec<[Pos2; 2]>> = OnceLock::new();
static XL_NON_COMBAT_HULL_HATCH: OnceLock<Vec<[Pos2; 2]>> = OnceLock::new();
static LARGE_COMBAT_HULL_HATCH: OnceLock<Vec<[Pos2; 2]>> = OnceLock::new();
static LARGE_NON_COMBAT_HULL_HATCH: OnceLock<Vec<[Pos2; 2]>> = OnceLock::new();
static MEDIUM_HULL_HATCH: OnceLock<Vec<[Pos2; 2]>> = OnceLock::new();
static SMALL_HULL_HATCH: OnceLock<Vec<[Pos2; 2]>> = OnceLock::new();
static TRANSPORT_HULL_HATCH: OnceLock<Vec<[Pos2; 2]>> = OnceLock::new();
static DRONE_HULL_HATCH: OnceLock<Vec<[Pos2; 2]>> = OnceLock::new();
static TURRET_HULL_HATCH: OnceLock<Vec<[Pos2; 2]>> = OnceLock::new();
static SATELLITE_HULL_HATCH: OnceLock<Vec<[Pos2; 2]>> = OnceLock::new();

const XL_COMBAT_SPINE: &[(f32, f32)] = &[
    (0.0, -6.5),
    (1.35, -2.2),
    (1.55, 2.6),
    (0.0, 4.3),
    (-1.55, 2.6),
    (-1.35, -2.2),
];

const XL_COMBAT_BRIDGE: &[(f32, f32)] = &[(-3.3, 0.2), (3.3, 0.2), (2.6, 1.75), (-2.6, 1.75)];

const LARGE_COMBAT_SPINE: &[(f32, f32)] = &[
    (0.0, -6.1),
    (0.95, -1.6),
    (1.05, 2.2),
    (0.0, 3.85),
    (-1.05, 2.2),
    (-0.95, -1.6),
];

const LARGE_COMBAT_BRIDGE: &[(f32, f32)] =
    &[(-2.2, 0.25), (2.2, 0.25), (1.65, 1.45), (-1.65, 1.45)];

const MEDIUM_COCKPIT: &[(f32, f32)] = &[(0.0, -5.6), (1.05, -2.05), (0.0, 0.55), (-1.05, -2.05)];

const SMALL_NOSE: &[(f32, f32)] = &[(0.0, -5.0), (0.92, -0.75), (0.0, 0.65), (-0.92, -0.75)];

const DRONE_OPTIC_RING: &[(f32, f32)] = &[
    (-0.9, -2.05),
    (0.9, -2.05),
    (2.05, -0.9),
    (2.05, 0.9),
    (0.9, 2.05),
    (-0.9, 2.05),
    (-2.05, 0.9),
    (-2.05, -0.9),
];

const DRONE_OPTIC_EYE: &[(f32, f32)] = &[(0.0, -1.2), (1.2, 0.0), (0.0, 1.2), (-1.2, 0.0)];

const TURRET_OPTIC_RING: &[(f32, f32)] = &[
    (-1.1, 0.35),
    (1.1, 0.35),
    (2.15, 1.4),
    (2.15, 2.75),
    (1.1, 3.8),
    (-1.1, 3.8),
    (-2.15, 2.75),
    (-2.15, 1.4),
];

const TURRET_OPTIC_DOT: &[(f32, f32)] = &[(0.0, 0.95), (1.15, 2.1), (0.0, 3.25), (-1.15, 2.1)];

/// Compute ear-clipping indices for a static hull polygon once and reuse them
/// across all frames and all ship instances (eliminating O(n²) per-ship work).
fn cached_hull_triangles<'a>(
    pts: &[(f32, f32)],
    cache: &'a OnceLock<Vec<[u32; 3]>>,
) -> &'a [[u32; 3]] {
    cache
        .get_or_init(|| {
            let unit_pts: Vec<Pos2> = pts.iter().map(|&(x, y)| Pos2::new(x, y)).collect();
            triangulate_polygon(&unit_pts)
        })
        .as_slice()
}

/// Compute diagonal wreck hatch segments in normalized unit space once per
/// icon shape and reuse them via fast scale + translate at draw time.
fn cached_unit_hatch<'a>(
    pts: &[(f32, f32)],
    spacing: f32,
    cache: &'a OnceLock<Vec<[Pos2; 2]>>,
) -> &'a [[Pos2; 2]] {
    cache
        .get_or_init(|| {
            let unit_pts: Vec<Pos2> = pts.iter().map(|&(x, y)| Pos2::new(x, y)).collect();
            hatch_segments(&unit_pts, spacing)
        })
        .as_slice()
}

fn cached_station_wreck_hatch() -> &'static [[Pos2; 2]] {
    WRECK_STATION_HATCH
        .get_or_init(|| {
            let unit_oct = chamfered_octagon(Pos2::ZERO, 0.87, STATION_BEVEL_RATIO);
            hatch_segments(&unit_oct, 0.31)
        })
        .as_slice()
}

struct ShipHullSpec {
    pts: &'static [(f32, f32)],
    tris: &'static [[u32; 3]],
    unit_hatch: &'static [[Pos2; 2]],
    glow_alpha: u8,
}

fn ship_hull_spec(icon: IconId) -> Option<ShipHullSpec> {
    match icon {
        IconId::XlCombat => Some(ShipHullSpec {
            pts: XL_COMBAT_HULL,
            tris: cached_hull_triangles(XL_COMBAT_HULL, &XL_COMBAT_HULL_TRIS),
            unit_hatch: cached_unit_hatch(XL_COMBAT_HULL, 2.25, &XL_COMBAT_HULL_HATCH),
            glow_alpha: 30,
        }),
        IconId::XlNonCombat => Some(ShipHullSpec {
            pts: XL_NON_COMBAT_HULL,
            tris: cached_hull_triangles(XL_NON_COMBAT_HULL, &XL_NON_COMBAT_HULL_TRIS),
            unit_hatch: cached_unit_hatch(XL_NON_COMBAT_HULL, 2.25, &XL_NON_COMBAT_HULL_HATCH),
            glow_alpha: 25,
        }),
        IconId::LargeCombat => Some(ShipHullSpec {
            pts: LARGE_COMBAT_HULL,
            tris: cached_hull_triangles(LARGE_COMBAT_HULL, &LARGE_COMBAT_HULL_TRIS),
            unit_hatch: cached_unit_hatch(LARGE_COMBAT_HULL, 2.25, &LARGE_COMBAT_HULL_HATCH),
            glow_alpha: 26,
        }),
        IconId::LargeNonCombat => Some(ShipHullSpec {
            pts: LARGE_NON_COMBAT_HULL,
            tris: cached_hull_triangles(LARGE_NON_COMBAT_HULL, &LARGE_NON_COMBAT_HULL_TRIS),
            unit_hatch: cached_unit_hatch(
                LARGE_NON_COMBAT_HULL,
                2.25,
                &LARGE_NON_COMBAT_HULL_HATCH,
            ),
            glow_alpha: 23,
        }),
        IconId::Medium => Some(ShipHullSpec {
            pts: MEDIUM_HULL,
            tris: cached_hull_triangles(MEDIUM_HULL, &MEDIUM_HULL_TRIS),
            unit_hatch: cached_unit_hatch(MEDIUM_HULL, 2.25, &MEDIUM_HULL_HATCH),
            glow_alpha: 22,
        }),
        IconId::Small => Some(ShipHullSpec {
            pts: SMALL_HULL,
            tris: cached_hull_triangles(SMALL_HULL, &SMALL_HULL_TRIS),
            unit_hatch: cached_unit_hatch(SMALL_HULL, 2.25, &SMALL_HULL_HATCH),
            glow_alpha: 18,
        }),
        IconId::Transport => Some(ShipHullSpec {
            pts: TRANSPORT_HULL,
            tris: cached_hull_triangles(TRANSPORT_HULL, &TRANSPORT_HULL_TRIS),
            unit_hatch: cached_unit_hatch(TRANSPORT_HULL, 2.25, &TRANSPORT_HULL_HATCH),
            glow_alpha: 22,
        }),
        IconId::Drone => Some(ShipHullSpec {
            pts: DRONE_HULL,
            tris: cached_hull_triangles(DRONE_HULL, &DRONE_HULL_TRIS),
            unit_hatch: cached_unit_hatch(DRONE_HULL, 2.25, &DRONE_HULL_HATCH),
            glow_alpha: 16,
        }),
        IconId::Turret => Some(ShipHullSpec {
            pts: TURRET_HULL,
            tris: cached_hull_triangles(TURRET_HULL, &TURRET_HULL_TRIS),
            unit_hatch: cached_unit_hatch(TURRET_HULL, 2.25, &TURRET_HULL_HATCH),
            glow_alpha: 18,
        }),
        IconId::Satellite => Some(ShipHullSpec {
            pts: SATELLITE_HULL,
            tris: cached_hull_triangles(SATELLITE_HULL, &SATELLITE_HULL_TRIS),
            unit_hatch: cached_unit_hatch(SATELLITE_HULL, 2.25, &SATELLITE_HULL_HATCH),
            glow_alpha: 20,
        }),
        _ => None,
    }
}

/// Append all filled triangle geometry for a ship or deployable icon (ambient
/// glow, solid hull silhouette, and inner luminous highlights — or hollow dark
/// glass fill for wrecks) into a shared `egui::Mesh`.
pub fn append_ship_fills(
    mesh: &mut Mesh,
    icon: IconId,
    center: Pos2,
    half: f32,
    col: Color32,
    wreck: bool,
) {
    let Some(spec) = ship_hull_spec(icon) else {
        return;
    };
    let s = half / 8.0;

    if wreck {
        // Subtle dark hollow glass fill so the wireframe wreck separates over bright grids.
        append_scaled_pretriangulated(
            mesh,
            center,
            s,
            spec.pts,
            spec.tris,
            theme::with_alpha(theme::BG_VOID, 150),
        );
        return;
    }

    // 1. Subtle soft ambient outer glow behind active hulls.
    let glow_scale = if s < 0.9 { 1.12 } else { 1.18 };
    let ga = if s < 0.9 {
        spec.glow_alpha.saturating_sub(6)
    } else {
        spec.glow_alpha
    };
    append_scaled_pretriangulated(
        mesh,
        center,
        s * glow_scale,
        spec.pts,
        spec.tris,
        theme::with_alpha(col, ga),
    );

    // 2. Solid exact pre-triangulated silhouette fill.
    append_scaled_pretriangulated(mesh, center, s, spec.pts, spec.tris, col);

    // 3. Inner luminous highlights strictly within the hull silhouette.
    match icon {
        IconId::XlCombat => {
            let spine_col = theme::lerp_color(col, Color32::WHITE, 0.56);
            let bridge_col = theme::lerp_color(col, Color32::WHITE, 0.82);
            let glint_col = theme::with_alpha(bridge_col, 200);
            append_scaled_convex(mesh, center, s, XL_COMBAT_SPINE, spine_col);
            append_scaled_convex(mesh, center, s, XL_COMBAT_BRIDGE, bridge_col);
            // Forward shoulder armor glints
            append_scaled_rect(mesh, center, s, glint_col, -3.65, -4.05, 1.15, 1.15);
            append_scaled_rect(mesh, center, s, glint_col, 2.5, -4.05, 1.15, 1.15);
            // Triple rear nacelle glints
            append_scaled_rect(mesh, center, s, glint_col, -5.35, 5.55, 1.35, 0.9);
            append_scaled_rect(mesh, center, s, glint_col, -0.65, 5.75, 1.3, 0.9);
            append_scaled_rect(mesh, center, s, glint_col, 4.0, 5.55, 1.35, 0.9);
        }
        IconId::XlNonCombat => {
            let cradle_col = theme::lerp_color(col, Color32::WHITE, 0.44);
            let beam_col = theme::lerp_color(col, Color32::WHITE, 0.78);
            let jaw_col = theme::with_alpha(theme::lerp_color(col, Color32::WHITE, 0.72), 210);
            append_scaled_rect(mesh, center, s, cradle_col, -1.6, -1.6, 3.2, 6.2);
            append_scaled_rect(mesh, center, s, beam_col, -4.4, -1.85, 8.8, 1.45);
            append_scaled_rect(mesh, center, s, jaw_col, -5.0, -6.35, 1.8, 1.05);
            append_scaled_rect(mesh, center, s, jaw_col, 3.2, -6.35, 1.8, 1.05);
        }
        IconId::LargeCombat => {
            let spine_col = theme::lerp_color(col, Color32::WHITE, 0.55);
            let bridge_col = theme::lerp_color(col, Color32::WHITE, 0.78);
            let pod_glint = theme::with_alpha(bridge_col, 195);
            append_scaled_convex(mesh, center, s, LARGE_COMBAT_SPINE, spine_col);
            append_scaled_convex(mesh, center, s, LARGE_COMBAT_BRIDGE, bridge_col);
            append_scaled_rect(mesh, center, s, pod_glint, -4.05, 4.75, 1.25, 0.8);
            append_scaled_rect(mesh, center, s, pod_glint, 2.8, 4.75, 1.25, 0.8);
        }
        IconId::LargeNonCombat => {
            let bridge_col = theme::lerp_color(col, Color32::WHITE, 0.74);
            let spine_col = theme::lerp_color(col, Color32::WHITE, 0.38);
            append_scaled_rect(mesh, center, s, spine_col, -0.7, -3.9, 1.4, 9.5);
            append_scaled_rect(mesh, center, s, bridge_col, -1.85, -6.6, 3.7, 1.15);
        }
        IconId::Medium => {
            let cockpit_col = theme::lerp_color(col, Color32::WHITE, 0.60);
            append_scaled_convex(mesh, center, s, MEDIUM_COCKPIT, cockpit_col);
        }
        IconId::Small => {
            let nose_col = theme::lerp_color(col, Color32::WHITE, 0.66);
            append_scaled_convex(mesh, center, s, SMALL_NOSE, nose_col);
        }
        IconId::Transport => {
            let bridge_col = theme::lerp_color(col, Color32::WHITE, 0.68);
            let spine_col = theme::lerp_color(col, Color32::WHITE, 0.36);
            append_scaled_rect(mesh, center, s, spine_col, -0.72, -3.0, 1.44, 7.6);
            append_scaled_rect(mesh, center, s, bridge_col, -2.0, -5.7, 4.0, 1.25);
        }
        IconId::Drone => {
            let ring_col = theme::with_alpha(theme::BG_VOID, 225);
            let eye_col = theme::lerp_color(col, Color32::WHITE, 0.85);
            let pip_col = theme::with_alpha(theme::lerp_color(col, Color32::WHITE, 0.72), 205);
            append_scaled_convex(mesh, center, s, DRONE_OPTIC_RING, ring_col);
            append_scaled_convex(mesh, center, s, DRONE_OPTIC_EYE, eye_col);
            for (rx, ry) in [(-4.4, -4.4), (3.5, -4.4), (3.5, 3.5), (-4.4, 3.5)] {
                append_scaled_rect(mesh, center, s, pip_col, rx, ry, 0.9, 0.9);
            }
        }
        IconId::Turret => {
            let muzzle_col = theme::lerp_color(col, Color32::WHITE, 0.85);
            let ring_col = theme::with_alpha(theme::BG_VOID, 220);
            let optic_col = theme::lerp_color(col, Color32::WHITE, 0.78);
            // Twin luminous muzzle emitter tips
            append_scaled_rect(mesh, center, s, muzzle_col, -2.85, -6.85, 1.4, 1.15);
            append_scaled_rect(mesh, center, s, muzzle_col, 1.45, -6.85, 1.4, 1.15);
            // Central targeting optic housing & dot
            append_scaled_convex(mesh, center, s, TURRET_OPTIC_RING, ring_col);
            append_scaled_convex(mesh, center, s, TURRET_OPTIC_DOT, optic_col);
        }
        IconId::Satellite => {
            let beacon_col = theme::lerp_color(col, Color32::WHITE, 0.85);
            let panel_hi = theme::with_alpha(theme::lerp_color(col, Color32::WHITE, 0.42), 185);
            // Bright central telemetry beacon
            append_scaled_rect(mesh, center, s, beacon_col, -0.95, -0.15, 1.9, 1.9);
            // Subtle solar panel upper glints
            append_scaled_rect(mesh, center, s, panel_hi, -6.5, -1.95, 2.7, 0.85);
            append_scaled_rect(mesh, center, s, panel_hi, 3.8, -1.95, 2.7, 0.85);
        }
        _ => {}
    }
}

/// Draw the non-filled stroke details for a ship or deployable icon (crisp
/// contour rim, deck seams / leading-edge wing glints / freighter bulkhead
/// ribs / satellite comms wave arcs, or cached wreck diagonal hatching +
/// wireframe outline). Pair with [`append_ship_fills`] for batched rendering.
pub fn draw_ship_strokes(p: &Painter, icon: IconId, c: Pos2, half: f32, col: Color32, wreck: bool) {
    let Some(spec) = ship_hull_spec(icon) else {
        return;
    };
    let s = half / 8.0;
    let points = scale_pts(c, s, spec.pts);

    if wreck {
        let wreck_col = if col == SELECTION_COLOR {
            theme::lerp_color(SELECTION_COLOR, theme::WRECK_SLATE, 0.28)
        } else {
            theme::lerp_color(col, theme::WRECK_SLATE, 0.70)
        };
        let hatch_stroke = Stroke::new(
            (0.78 * s).clamp(0.8, 1.3),
            theme::with_alpha(wreck_col, 165),
        );
        draw_scaled_hatch(p, c, s, spec.unit_hatch, hatch_stroke);

        p.add(Shape::Path(egui::epaint::PathShape {
            points,
            closed: true,
            fill: Color32::TRANSPARENT,
            stroke: egui::epaint::PathStroke::new((0.92 * s).clamp(0.95, 1.65), wreck_col),
        }));
        return;
    }

    // Dark crisp contour rim so overlapping fleet icons separate cleanly.
    p.add(Shape::Path(egui::epaint::PathShape {
        points,
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new(
            (0.78 * s).clamp(0.75, 1.35),
            theme::with_alpha(theme::BG_VOID, 225),
        ),
    }));

    match icon {
        IconId::XlCombat if s >= 0.95 => {
            let seam_col = theme::with_alpha(theme::BG_VOID, 165);
            let seam_stroke = Stroke::new((0.8 * s).max(0.75), seam_col);
            let wing_hi = theme::with_alpha(theme::lerp_color(col, Color32::WHITE, 0.58), 165);
            let glint_stroke = Stroke::new((0.75 * s).max(0.75), wing_hi);
            // Deck armor seams separating citadel from broadside wings
            for sign in [-1.0_f32, 1.0_f32] {
                p.line_segment(
                    [
                        Pos2::new(c.x + sign * 2.4 * s, c.y - 3.6 * s),
                        Pos2::new(c.x + sign * 3.1 * s, c.y + 4.4 * s),
                    ],
                    seam_stroke,
                );
                // Leading-edge broadside wing glint
                p.line_segment(
                    [
                        Pos2::new(c.x + sign * 3.9 * s, c.y - 1.3 * s),
                        Pos2::new(c.x + sign * 6.8 * s, c.y + 1.8 * s),
                    ],
                    glint_stroke,
                );
            }
        }
        IconId::XlNonCombat => {
            let seam_col = theme::with_alpha(theme::BG_VOID, 180);
            let chan_stroke = Stroke::new((0.88 * s).max(0.85), seam_col);
            for sign in [-1.0_f32, 1.0_f32] {
                p.line_segment(
                    [
                        Pos2::new(c.x + sign * 2.45 * s, c.y - 2.3 * s),
                        Pos2::new(c.x + sign * 2.45 * s, c.y + 5.3 * s),
                    ],
                    chan_stroke,
                );
            }
            if s >= 0.9 {
                let rib_col = theme::with_alpha(theme::BG_VOID, 130);
                let rib_stroke = Stroke::new((0.74 * s).max(0.7), rib_col);
                for y in [0.8_f32, 3.1_f32] {
                    p.line_segment(
                        [
                            Pos2::new(c.x - 6.7 * s, c.y + y * s),
                            Pos2::new(c.x - 2.85 * s, c.y + y * s),
                        ],
                        rib_stroke,
                    );
                    p.line_segment(
                        [
                            Pos2::new(c.x + 2.85 * s, c.y + y * s),
                            Pos2::new(c.x + 6.7 * s, c.y + y * s),
                        ],
                        rib_stroke,
                    );
                }
            }
        }
        IconId::LargeNonCombat => {
            let seam_col = theme::with_alpha(theme::BG_VOID, 180);
            let chan_stroke = Stroke::new((0.86 * s).max(0.82), seam_col);
            for sign in [-1.0_f32, 1.0_f32] {
                p.line_segment(
                    [
                        Pos2::new(c.x + sign * 2.15 * s, c.y - 4.1 * s),
                        Pos2::new(c.x + sign * 2.15 * s, c.y + 5.7 * s),
                    ],
                    chan_stroke,
                );
            }
            if s >= 0.9 {
                let rib_col = theme::with_alpha(theme::BG_VOID, 130);
                let rib_stroke = Stroke::new((0.72 * s).max(0.7), rib_col);
                // 3 horizontal container bulkhead ribs (clearly heavier than 2-bay S/M Transport)
                for y in [-1.6_f32, 0.9_f32, 3.4_f32] {
                    p.line_segment(
                        [
                            Pos2::new(c.x - 5.45 * s, c.y + y * s),
                            Pos2::new(c.x - 2.5 * s, c.y + y * s),
                        ],
                        rib_stroke,
                    );
                    p.line_segment(
                        [
                            Pos2::new(c.x + 2.5 * s, c.y + y * s),
                            Pos2::new(c.x + 5.45 * s, c.y + y * s),
                        ],
                        rib_stroke,
                    );
                }
            }
        }
        IconId::Medium if s >= 0.9 => {
            let wing_hi = theme::with_alpha(theme::lerp_color(col, Color32::WHITE, 0.52), 155);
            let glint_stroke = Stroke::new((0.72 * s).max(0.75), wing_hi);
            p.line_segment(
                [
                    Pos2::new(c.x + 1.75 * s, c.y - 2.95 * s),
                    Pos2::new(c.x + 4.8 * s, c.y + 0.65 * s),
                ],
                glint_stroke,
            );
            p.line_segment(
                [
                    Pos2::new(c.x - 1.75 * s, c.y - 2.95 * s),
                    Pos2::new(c.x - 4.8 * s, c.y + 0.65 * s),
                ],
                glint_stroke,
            );
        }
        IconId::Transport => {
            let seam_col = theme::with_alpha(theme::BG_VOID, 180);
            let chan_stroke = Stroke::new((0.88 * s).max(0.85), seam_col);
            p.line_segment(
                [
                    Pos2::new(c.x - 2.3 * s, c.y - 3.3 * s),
                    Pos2::new(c.x - 2.3 * s, c.y + 4.9 * s),
                ],
                chan_stroke,
            );
            p.line_segment(
                [
                    Pos2::new(c.x + 2.3 * s, c.y - 3.3 * s),
                    Pos2::new(c.x + 2.3 * s, c.y + 4.9 * s),
                ],
                chan_stroke,
            );

            if s >= 0.9 {
                let rib_col = theme::with_alpha(theme::BG_VOID, 125);
                let rib_stroke = Stroke::new((0.72 * s).max(0.7), rib_col);
                for y in [-0.7_f32, 2.0_f32] {
                    p.line_segment(
                        [
                            Pos2::new(c.x - 6.0 * s, c.y + y * s),
                            Pos2::new(c.x - 2.65 * s, c.y + y * s),
                        ],
                        rib_stroke,
                    );
                    p.line_segment(
                        [
                            Pos2::new(c.x + 2.65 * s, c.y + y * s),
                            Pos2::new(c.x + 6.0 * s, c.y + y * s),
                        ],
                        rib_stroke,
                    );
                }
            }
        }
        IconId::Turret if s >= 0.9 => {
            let collar_col = theme::with_alpha(theme::BG_VOID, 180);
            p.line_segment(
                [
                    Pos2::new(c.x - 4.7 * s, c.y - 0.35 * s),
                    Pos2::new(c.x + 4.7 * s, c.y - 0.35 * s),
                ],
                Stroke::new((0.8 * s).max(0.75), collar_col),
            );
        }
        IconId::Satellite => {
            if s >= 0.85 {
                let grid_col = theme::with_alpha(theme::BG_VOID, 145);
                let grid_stroke = Stroke::new((0.68 * s).max(0.65), grid_col);
                // Solar-cell vertical & horizontal dividers on both wing panels
                for sign in [-1.0_f32, 1.0_f32] {
                    p.line_segment(
                        [
                            Pos2::new(c.x + sign * 5.15 * s, c.y - 2.3 * s),
                            Pos2::new(c.x + sign * 5.15 * s, c.y + 3.9 * s),
                        ],
                        grid_stroke,
                    );
                    p.line_segment(
                        [
                            Pos2::new(c.x + sign * 3.45 * s, c.y + 0.8 * s),
                            Pos2::new(c.x + sign * 6.9 * s, c.y + 0.8 * s),
                        ],
                        grid_stroke,
                    );
                }
            }
            // 2 crisp thin concentric comms/radar wave arcs above the antenna mast
            let mast_top = Pos2::new(c.x, c.y - 4.8 * s);
            let wave_hi = theme::lerp_color(col, Color32::WHITE, 0.72);
            let w1 = (0.85 * s).clamp(0.75, 1.25);
            let w2 = (0.72 * s).clamp(0.65, 1.05);
            stroke_arc(
                p,
                mast_top,
                1.65 * s,
                -2.35,
                -0.79,
                8,
                Stroke::new(w1, theme::with_alpha(wave_hi, 225)),
            );
            stroke_arc(
                p,
                mast_top,
                3.05 * s,
                -2.35,
                -0.79,
                10,
                Stroke::new(w2, theme::with_alpha(wave_hi, 165)),
            );
        }
        _ => {}
    }
}

fn draw_single_ship_icon(p: &Painter, icon: IconId, c: Pos2, half: f32, col: Color32, wreck: bool) {
    let mut mesh = Mesh::default();
    append_ship_fills(&mut mesh, icon, c, half, col, wreck);
    if !mesh.is_empty() {
        p.add(Shape::mesh(mesh));
    }
    draw_ship_strokes(p, icon, c, half, col, wreck);
}

// -------------------------------------------------------------------------
// Static landmark glyphs
// -------------------------------------------------------------------------

/// Concentric luminous violet-cyan warp-vortex arcs + razor-sharp 4-point
/// central starburst.
fn glyph_anomaly(p: &Painter, c: Pos2, s: f32, accent: Color32) {
    let selected = accent == SELECTION_COLOR;
    let outer_col = if selected {
        SELECTION_COLOR
    } else {
        ANOMALY_VIOLET
    };
    let inner_col = if selected {
        theme::lerp_color(SELECTION_COLOR, Color32::WHITE, 0.55)
    } else {
        ANOMALY_CYAN
    };

    // Soft central warp aura.
    p.circle_filled(c, 3.0 * s, theme::with_alpha(outer_col, 48));

    // Outer opposing violet warp-vortex arcs.
    let outer_w = (1.12 * s).max(0.95);
    stroke_arc(
        p,
        c,
        5.15 * s,
        -0.55,
        1.75,
        14,
        Stroke::new(outer_w, outer_col),
    );
    stroke_arc(
        p,
        c,
        5.15 * s,
        PI - 0.55,
        PI + 1.75,
        14,
        Stroke::new(outer_w, outer_col),
    );

    // Inner opposing cyan counter-vortex arcs.
    let inner_w = (0.95 * s).max(0.85);
    stroke_arc(
        p,
        c,
        3.25 * s,
        0.50,
        2.75,
        12,
        Stroke::new(inner_w, inner_col),
    );
    stroke_arc(
        p,
        c,
        3.25 * s,
        PI + 0.50,
        PI + 2.75,
        12,
        Stroke::new(inner_w, inner_col),
    );

    // Razor-sharp 4-point central starburst (two convex elongated diamonds).
    path_convex(
        p,
        c,
        s,
        GLYPH_WHITE,
        &[(0.0, -4.85), (0.92, 0.0), (0.0, 4.85), (-0.92, 0.0)],
    );
    path_convex(
        p,
        c,
        s,
        GLYPH_WHITE,
        &[(-4.85, 0.0), (0.0, -0.92), (4.85, 0.0), (0.0, 0.92)],
    );
    p.circle_filled(c, 0.9 * s, inner_col);
    p.circle_filled(c, 0.42 * s, Color32::WHITE);
}

/// Faceted multi-tone crystalline mineral/asteroid cluster with explicit
/// light-top / mid / dark-facet shading.
fn glyph_resource_zone(p: &Painter, c: Pos2, s: f32, accent: Color32) {
    let selected = accent == SELECTION_COLOR;
    let light = if selected {
        theme::lerp_color(SELECTION_COLOR, Color32::WHITE, 0.58)
    } else {
        Color32::from_rgb(228, 243, 255)
    };
    let mid_hi = if selected {
        theme::lerp_color(SELECTION_COLOR, Color32::WHITE, 0.22)
    } else {
        Color32::from_rgb(162, 204, 236)
    };
    let mid = if selected {
        SELECTION_COLOR
    } else {
        Color32::from_rgb(112, 156, 196)
    };
    let dark = if selected {
        theme::lerp_color(SELECTION_COLOR, theme::BG_VOID, 0.42)
    } else {
        Color32::from_rgb(72, 108, 148)
    };

    // 1. Small lower-left accent crystal chip (2 facets).
    path_convex(
        p,
        c,
        s,
        mid_hi,
        &[(-5.3, 1.55), (-3.15, 0.55), (-3.55, 2.75), (-4.75, 3.8)],
    );
    path_convex(
        p,
        c,
        s,
        dark,
        &[(-3.15, 0.55), (-2.3, 4.15), (-4.75, 3.8), (-3.55, 2.75)],
    );

    // 2. Secondary right crystalline prism (3 facets: light-top / mid / dark).
    path_convex(
        p,
        c,
        s,
        light,
        &[(4.15, -3.25), (3.25, 0.55), (1.35, -0.55)],
    );
    path_convex(p, c, s, mid, &[(4.15, -3.25), (5.25, 1.35), (3.25, 0.55)]);
    path_convex(
        p,
        c,
        s,
        dark,
        &[(1.35, -0.55), (3.25, 0.55), (5.25, 1.35), (2.15, 4.3)],
    );

    // 3. Primary central-left tall crystal spire (4 explicit light/mid/dark facets).
    path_convex(
        p,
        c,
        s,
        light,
        &[(-0.95, -5.65), (-0.75, -0.7), (-4.15, -1.55)],
    );
    path_convex(
        p,
        c,
        s,
        mid_hi,
        &[(-0.95, -5.65), (1.95, -1.95), (-0.75, -0.7)],
    );
    path_convex(
        p,
        c,
        s,
        mid,
        &[(-4.15, -1.55), (-0.75, -0.7), (-0.45, 4.85), (-3.35, 3.55)],
    );
    path_convex(
        p,
        c,
        s,
        dark,
        &[(-0.75, -0.7), (1.95, -1.95), (2.05, 2.85), (-0.45, 4.85)],
    );

    // Specular ridge glint along the primary crystal spine.
    p.line_segment(
        [
            Pos2::new(c.x - 0.95 * s, c.y - 5.55 * s),
            Pos2::new(c.x - 0.75 * s, c.y - 0.7 * s),
        ],
        Stroke::new((0.75 * s).max(0.75), theme::with_alpha(Color32::WHITE, 215)),
    );
}

/// Solid locked padlock/vault silhouette (closed shackle + filled chamfered
/// vault body + keyhole pip) for unopened Data & Erlking Vaults.
fn glyph_vault_closed(p: &Painter, c: Pos2, s: f32, accent: Color32) {
    let selected = accent == SELECTION_COLOR;
    let primary = if selected {
        SELECTION_COLOR
    } else {
        theme::VAULT_CLOSED
    };
    let hi = theme::lerp_color(primary, Color32::WHITE, 0.58);

    // 1. Closed padlock shackle arch + vertical legs.
    let shackle_w = (1.15 * s).max(1.0);
    let shackle_stroke = Stroke::new(shackle_w, hi);
    let arch_center = Pos2::new(c.x, c.y - 2.35 * s);
    let arch_r = 2.05 * s;
    stroke_arc(p, arch_center, arch_r, -PI, 0.0, 10, shackle_stroke);
    p.line_segment(
        [
            Pos2::new(c.x - 2.05 * s, c.y - 2.35 * s),
            Pos2::new(c.x - 2.05 * s, c.y - 0.55 * s),
        ],
        shackle_stroke,
    );
    p.line_segment(
        [
            Pos2::new(c.x + 2.05 * s, c.y - 2.35 * s),
            Pos2::new(c.x + 2.05 * s, c.y - 0.55 * s),
        ],
        shackle_stroke,
    );

    // 2. Solid chamfered vault lock body.
    path_convex(
        p,
        c,
        s,
        primary,
        &[
            (-3.2, -0.8),
            (3.2, -0.8),
            (3.95, 0.0),
            (3.95, 3.85),
            (3.05, 4.75),
            (-3.05, 4.75),
            (-3.95, 3.85),
            (-3.95, 0.0),
        ],
    );

    // Subtle upper metallic bevel strip for crisp depth.
    p.line_segment(
        [
            Pos2::new(c.x - 2.9 * s, c.y - 0.45 * s),
            Pos2::new(c.x + 2.9 * s, c.y - 0.45 * s),
        ],
        Stroke::new((0.75 * s).max(0.75), theme::with_alpha(Color32::WHITE, 195)),
    );

    // 3. Dark recessed keyhole pip + vertical slot.
    let hole_col = theme::BG_VOID;
    p.circle_filled(Pos2::new(c.x, c.y + 1.45 * s), 1.05 * s, hole_col);
    rect_fill(p, c, s, hole_col, -0.46, 1.85, 0.92, 1.85);
}

/// Hollow unlocked vault silhouette (lifted open shackle + outlined vault body
/// + crisp check mark inside) for already-opened vaults.
fn glyph_vault_opened(p: &Painter, c: Pos2, s: f32, accent: Color32) {
    let selected = accent == SELECTION_COLOR;
    let primary = if selected {
        SELECTION_COLOR
    } else {
        theme::VAULT_OPENED
    };
    let check_col = if selected {
        Color32::WHITE
    } else {
        theme::lerp_color(primary, Color32::WHITE, 0.45)
    };

    // 1. Lifted/open shackle shifted to the right so the left leg is visibly unlatched.
    let shackle_w = (1.0 * s).max(0.9);
    let shackle_stroke = Stroke::new(shackle_w, check_col);
    let arch_center = Pos2::new(c.x + 1.25 * s, c.y - 2.85 * s);
    let arch_r = 1.95 * s;
    stroke_arc(p, arch_center, arch_r, -PI * 0.92, 0.0, 10, shackle_stroke);
    // Right leg anchored into the body; left leg intentionally ends above the body.
    p.line_segment(
        [
            Pos2::new(c.x + 3.20 * s, c.y - 2.85 * s),
            Pos2::new(c.x + 3.20 * s, c.y - 0.55 * s),
        ],
        shackle_stroke,
    );

    // 2. Hollow outlined chamfered vault body (faint fill + crisp outline).
    let body_pts = scale_pts(
        c,
        s,
        &[
            (-3.2, -0.7),
            (3.2, -0.7),
            (3.85, 0.05),
            (3.85, 3.85),
            (3.0, 4.65),
            (-3.0, 4.65),
            (-3.85, 3.85),
            (-3.85, 0.05),
        ],
    );
    p.add(Shape::convex_polygon(
        body_pts.clone(),
        theme::with_alpha(primary, 36),
        Stroke::NONE,
    ));
    p.add(Shape::Path(egui::epaint::PathShape {
        points: body_pts,
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new((1.05 * s).max(0.95), primary),
    }));

    // 3. Crisp checkmark inside the hollow vault body.
    let check_pts = vec![
        Pos2::new(c.x - 1.85 * s, c.y + 1.95 * s),
        Pos2::new(c.x - 0.35 * s, c.y + 3.35 * s),
        Pos2::new(c.x + 2.15 * s, c.y + 0.65 * s),
    ];
    p.add(Shape::line(
        check_pts,
        Stroke::new((1.15 * s).max(1.0), check_col),
    ));
}

// -------------------------------------------------------------------------
// Geometry & drawing helpers
// -------------------------------------------------------------------------

/// Regular-bevel chamfered octagon vertices clockwise from top-left bevel.
fn chamfered_octagon(center: Pos2, half: f32, bevel_ratio: f32) -> Vec<Pos2> {
    let e = half * (1.0 - bevel_ratio);
    vec![
        Pos2::new(center.x - e, center.y - half),
        Pos2::new(center.x + e, center.y - half),
        Pos2::new(center.x + half, center.y - e),
        Pos2::new(center.x + half, center.y + e),
        Pos2::new(center.x + e, center.y + half),
        Pos2::new(center.x - e, center.y + half),
        Pos2::new(center.x - half, center.y + e),
        Pos2::new(center.x - half, center.y - e),
    ]
}

/// Point-top regular hexagon vertices clockwise from top apex.
fn point_top_hexagon(center: Pos2, radius: f32) -> Vec<Pos2> {
    let dx = radius * 0.866_025_4; // sqrt(3) / 2
    let dy = radius * 0.5;
    vec![
        Pos2::new(center.x, center.y - radius),
        Pos2::new(center.x + dx, center.y - dy),
        Pos2::new(center.x + dx, center.y + dy),
        Pos2::new(center.x, center.y + radius),
        Pos2::new(center.x - dx, center.y + dy),
        Pos2::new(center.x - dx, center.y - dy),
    ]
}

fn scale_pts(c: Pos2, s: f32, pts: &[(f32, f32)]) -> Vec<Pos2> {
    pts.iter()
        .map(|(x, y)| Pos2::new(c.x + x * s, c.y + y * s))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn rect_fill(p: &Painter, c: Pos2, s: f32, col: Color32, x: f32, y: f32, w: f32, h: f32) {
    p.rect_filled(
        Rect::from_min_size(Pos2::new(c.x + x * s, c.y + y * s), Vec2::new(w * s, h * s)),
        0.0,
        col,
    );
}

fn path_convex(p: &Painter, c: Pos2, s: f32, col: Color32, pts: &[(f32, f32)]) {
    p.add(Shape::convex_polygon(
        scale_pts(c, s, pts),
        col,
        Stroke::NONE,
    ));
}

fn stroke_arc(
    p: &Painter,
    center: Pos2,
    radius: f32,
    start_rad: f32,
    end_rad: f32,
    segments: usize,
    stroke: Stroke,
) {
    let n = segments.max(2);
    let mut pts = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let t = i as f32 / n as f32;
        let a = start_rad + (end_rad - start_rad) * t;
        pts.push(Pos2::new(
            center.x + radius * a.cos(),
            center.y + radius * a.sin(),
        ));
    }
    p.add(Shape::line(pts, stroke));
}

fn cross2(a: Pos2, b: Pos2, c: Pos2) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

/// Ear-clipping triangulation for arbitrary simple (convex or concave) polygons.
/// Guarantees accurate fills without `PathShape` convex-fan spillover glitches.
fn triangulate_polygon(points: &[Pos2]) -> Vec<[u32; 3]> {
    let n = points.len();
    if n < 3 {
        return Vec::new();
    }
    if n == 3 {
        return vec![[0, 1, 2]];
    }

    // Determine winding via shoelace signed area (positive = clockwise in screen Y-down).
    let mut area2 = 0.0_f32;
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        area2 += a.x * b.y - b.x * a.y;
    }

    let mut indices: Vec<usize> = if area2 >= 0.0 {
        (0..n).collect()
    } else {
        (0..n).rev().collect()
    };

    let mut triangles = Vec::with_capacity(n - 2);
    let eps = 1e-5_f32;

    while indices.len() > 3 {
        let len = indices.len();
        let mut ear_found = false;

        for i in 0..len {
            let prev = indices[(i + len - 1) % len];
            let curr = indices[i];
            let next = indices[(i + 1) % len];
            let a = points[prev];
            let b = points[curr];
            let c = points[next];

            if cross2(a, b, c) <= eps {
                continue;
            }

            let mut contains_other = false;
            for &idx in &indices {
                if idx == prev || idx == curr || idx == next {
                    continue;
                }
                let q = points[idx];
                if cross2(a, b, q) >= -eps && cross2(b, c, q) >= -eps && cross2(c, a, q) >= -eps {
                    contains_other = true;
                    break;
                }
            }

            if !contains_other {
                triangles.push([prev as u32, curr as u32, next as u32]);
                indices.remove(i);
                ear_found = true;
                break;
            }
        }

        if !ear_found {
            // Fallback fan for nearly-collinear degenerate inputs; never loops forever.
            for i in 1..(indices.len() - 1) {
                triangles.push([indices[0] as u32, indices[i] as u32, indices[i + 1] as u32]);
            }
            return triangles;
        }
    }

    if indices.len() == 3 {
        triangles.push([indices[0] as u32, indices[1] as u32, indices[2] as u32]);
    }
    triangles
}

/// Append a pre-triangulated polygon into an existing `egui::Mesh` with
/// vertex-index offsetting so many icons can share a single draw call.
fn append_pretriangulated(mesh: &mut Mesh, points: &[Pos2], tris: &[[u32; 3]], col: Color32) {
    if tris.is_empty() {
        return;
    }
    let base = mesh.vertices.len() as u32;
    mesh.vertices.reserve(points.len());
    mesh.indices.reserve(tris.len() * 3);
    mesh.vertices
        .extend(points.iter().map(|&pos| egui::epaint::Vertex {
            pos,
            uv: egui::epaint::WHITE_UV,
            color: col,
        }));
    for &[i0, i1, i2] in tris {
        mesh.indices.push(base + i0);
        mesh.indices.push(base + i1);
        mesh.indices.push(base + i2);
    }
}

/// Append a scaled & translated pre-triangulated polygon directly into `mesh`
/// without allocating a temporary `Vec<Pos2>`.
fn append_scaled_pretriangulated(
    mesh: &mut Mesh,
    c: Pos2,
    s: f32,
    pts: &[(f32, f32)],
    tris: &[[u32; 3]],
    col: Color32,
) {
    if tris.is_empty() {
        return;
    }
    let base = mesh.vertices.len() as u32;
    mesh.vertices.reserve(pts.len());
    mesh.indices.reserve(tris.len() * 3);
    mesh.vertices
        .extend(pts.iter().map(|&(x, y)| egui::epaint::Vertex {
            pos: Pos2::new(c.x + x * s, c.y + y * s),
            uv: egui::epaint::WHITE_UV,
            color: col,
        }));
    for &[i0, i1, i2] in tris {
        mesh.indices.push(base + i0);
        mesh.indices.push(base + i1);
        mesh.indices.push(base + i2);
    }
}

/// Append a scaled & translated convex polygon (triangle fan) directly into `mesh`.
fn append_scaled_convex(mesh: &mut Mesh, c: Pos2, s: f32, pts: &[(f32, f32)], col: Color32) {
    let n = pts.len();
    if n < 3 {
        return;
    }
    let base = mesh.vertices.len() as u32;
    mesh.vertices.reserve(n);
    mesh.indices.reserve((n - 2) * 3);
    mesh.vertices
        .extend(pts.iter().map(|&(x, y)| egui::epaint::Vertex {
            pos: Pos2::new(c.x + x * s, c.y + y * s),
            uv: egui::epaint::WHITE_UV,
            color: col,
        }));
    for i in 1..(n as u32 - 1) {
        mesh.indices.push(base);
        mesh.indices.push(base + i);
        mesh.indices.push(base + i + 1);
    }
}

/// Append a scaled & translated axis-aligned rectangle (2 triangles) directly into `mesh`.
#[allow(clippy::too_many_arguments)]
fn append_scaled_rect(
    mesh: &mut Mesh,
    c: Pos2,
    s: f32,
    col: Color32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) {
    let x0 = c.x + x * s;
    let y0 = c.y + y * s;
    let x1 = x0 + w * s;
    let y1 = y0 + h * s;
    let base = mesh.vertices.len() as u32;
    mesh.vertices.reserve(4);
    mesh.indices.reserve(6);
    mesh.vertices.push(egui::epaint::Vertex {
        pos: Pos2::new(x0, y0),
        uv: egui::epaint::WHITE_UV,
        color: col,
    });
    mesh.vertices.push(egui::epaint::Vertex {
        pos: Pos2::new(x1, y0),
        uv: egui::epaint::WHITE_UV,
        color: col,
    });
    mesh.vertices.push(egui::epaint::Vertex {
        pos: Pos2::new(x1, y1),
        uv: egui::epaint::WHITE_UV,
        color: col,
    });
    mesh.vertices.push(egui::epaint::Vertex {
        pos: Pos2::new(x0, y1),
        uv: egui::epaint::WHITE_UV,
        color: col,
    });
    mesh.indices
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Append a chamfered octagon (8 vertices, 6 triangles) directly into `mesh`.
fn append_chamfered_octagon(
    mesh: &mut Mesh,
    center: Pos2,
    half: f32,
    bevel_ratio: f32,
    col: Color32,
) {
    let e = half * (1.0 - bevel_ratio);
    let verts = [
        Pos2::new(center.x - e, center.y - half),
        Pos2::new(center.x + e, center.y - half),
        Pos2::new(center.x + half, center.y - e),
        Pos2::new(center.x + half, center.y + e),
        Pos2::new(center.x + e, center.y + half),
        Pos2::new(center.x - e, center.y + half),
        Pos2::new(center.x - half, center.y + e),
        Pos2::new(center.x - half, center.y - e),
    ];
    let base = mesh.vertices.len() as u32;
    mesh.vertices.reserve(8);
    mesh.indices.reserve(18);
    for pos in verts {
        mesh.vertices.push(egui::epaint::Vertex {
            pos,
            uv: egui::epaint::WHITE_UV,
            color: col,
        });
    }
    for i in 1..7u32 {
        mesh.indices.push(base);
        mesh.indices.push(base + i);
        mesh.indices.push(base + i + 1);
    }
}

/// Fill a polygon using pre-computed triangle indices in O(n) with zero per-frame ear-clipping.
fn fill_pretriangulated(p: &Painter, points: &[Pos2], tris: &[[u32; 3]], col: Color32) {
    if tris.is_empty() {
        return;
    }
    let mut mesh = Mesh::default();
    append_pretriangulated(&mut mesh, points, tris, col);
    p.add(Shape::mesh(mesh));
}

fn draw_scaled_hatch(p: &Painter, c: Pos2, scale: f32, unit_segs: &[[Pos2; 2]], stroke: Stroke) {
    for &[a, b] in unit_segs {
        p.line_segment(
            [
                Pos2::new(c.x + a.x * scale, c.y + a.y * scale),
                Pos2::new(c.x + b.x * scale, c.y + b.y * scale),
            ],
            stroke,
        );
    }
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

/// Desaturated hazard-hatched chamfered octagon interior + subtle hairline
/// cracked slash for derelict / destroyed stations.
fn hatched_wreck_station(p: &Painter, c: Pos2, half: f32, frame_color: Color32) {
    let inner_oct = chamfered_octagon(c, half * 0.87, STATION_BEVEL_RATIO);
    let wreck_col = if frame_color == SELECTION_COLOR {
        theme::lerp_color(SELECTION_COLOR, theme::WRECK_SLATE, 0.26)
    } else {
        theme::lerp_color(frame_color, theme::WRECK_SLATE, 0.68)
    };

    // Dim the station interior tint wash so derelict stations feel cold & dormant.
    p.add(Shape::convex_polygon(
        inner_oct,
        theme::with_alpha(theme::BG_VOID, 130),
        Stroke::NONE,
    ));

    // Diagonal hazard hatching strictly clipped to the chamfered octagon interior
    // using precomputed unit-space segments (zero per-frame scanline clipping).
    let hatch_stroke = Stroke::new(
        (0.105 * half).clamp(0.85, 1.5),
        theme::with_alpha(wreck_col, 172),
    );
    draw_scaled_hatch(p, c, half, cached_station_wreck_hatch(), hatch_stroke);

    // Subtle hairline jagged fracture slash across the derelict badge.
    let crack_pts = [
        Pos2::new(c.x - 0.56 * half, c.y - 0.44 * half),
        Pos2::new(c.x - 0.14 * half, c.y - 0.04 * half),
        Pos2::new(c.x + 0.09 * half, c.y - 0.16 * half),
        Pos2::new(c.x + 0.54 * half, c.y + 0.46 * half),
    ];
    let shadow_pts: Vec<Pos2> = crack_pts
        .iter()
        .map(|pt| Pos2::new(pt.x + 0.65, pt.y + 0.65))
        .collect();
    p.add(Shape::line(
        shadow_pts,
        Stroke::new(
            (0.12 * half).clamp(0.9, 1.5),
            theme::with_alpha(theme::BG_VOID, 225),
        ),
    ));
    p.add(Shape::line(
        crack_pts.to_vec(),
        Stroke::new(
            (0.085 * half).clamp(0.75, 1.15),
            theme::with_alpha(theme::lerp_color(wreck_col, Color32::WHITE, 0.42), 215),
        ),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn polygon_area(pts: &[Pos2]) -> f32 {
        let mut sum = 0.0_f32;
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            sum += a.x * b.y - b.x * a.y;
        }
        (sum * 0.5).abs()
    }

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
    fn chamfered_octagon_hatch_stays_inside_bevels() {
        let half = 10.5_f32;
        let oct = chamfered_octagon(Pos2::ZERO, half, STATION_BEVEL_RATIO);
        let segs = hatch_segments(&oct, 0.31 * half);
        assert!(
            !segs.is_empty(),
            "expected hatch segments for chamfered octagon"
        );
        let diag_limit = half * (2.0 - STATION_BEVEL_RATIO);
        let eps = 1e-3;
        for [a, b] in &segs {
            for pt in [a, b] {
                assert!(
                    pt.x.abs() <= half + eps && pt.y.abs() <= half + eps,
                    "hatch point {:?} outside octagon bounds",
                    pt
                );
                assert!(
                    pt.x.abs() + pt.y.abs() <= diag_limit + eps,
                    "hatch point {:?} exceeds chamfer diagonal limit {}",
                    pt,
                    diag_limit
                );
            }
        }
    }

    #[test]
    fn concave_ship_hulls_triangulate_with_exact_area() {
        for (name, hull) in [
            ("xl_combat", XL_COMBAT_HULL),
            ("xl_non_combat", XL_NON_COMBAT_HULL),
            ("large_combat", LARGE_COMBAT_HULL),
            ("large_non_combat", LARGE_NON_COMBAT_HULL),
            ("medium", MEDIUM_HULL),
            ("small", SMALL_HULL),
            ("transport", TRANSPORT_HULL),
            ("drone", DRONE_HULL),
            ("turret", TURRET_HULL),
            ("satellite", SATELLITE_HULL),
        ] {
            let pts = scale_pts(Pos2::new(100.0, 200.0), 1.5, hull);
            let tris = triangulate_polygon(&pts);
            assert_eq!(
                tris.len(),
                pts.len() - 2,
                "{name} hull produced unexpected triangle count"
            );
            let tri_area: f32 = tris
                .iter()
                .map(|&[i0, i1, i2]| {
                    let a = pts[i0 as usize];
                    let b = pts[i1 as usize];
                    let c = pts[i2 as usize];
                    (cross2(a, b, c) * 0.5).abs()
                })
                .sum();
            let exact = polygon_area(&pts);
            assert!(
                (tri_area - exact).abs() < 1e-2,
                "{name} hull triangle area {tri_area} != polygon area {exact}"
            );
        }
    }

    #[test]
    fn selected_size_larger_than_normal() {
        const {
            assert!(HALF_SELECTED > HALF_NORMAL);
            assert!(HALF_XL_COMBAT_SELECTED > HALF_XL_COMBAT_NORMAL);
            assert!(HALF_XL_COMBAT_NORMAL > HALF_NORMAL);
            assert!(STROKE_SELECTED > STROKE_NORMAL);
        }
    }

    #[test]
    fn icon_half_extent_hierarchy_gives_xl_combat_largest_footprint() {
        let xl_c = icon_half_extent(IconId::XlCombat, false, false);
        let xl_nc = icon_half_extent(IconId::XlNonCombat, false, false);
        let l_c = icon_half_extent(IconId::LargeCombat, false, false);
        let l_nc = icon_half_extent(IconId::LargeNonCombat, false, false);
        let m = icon_half_extent(IconId::Medium, false, false);
        let s = icon_half_extent(IconId::Small, false, false);
        let sat = icon_half_extent(IconId::Satellite, false, false);
        let tur = icon_half_extent(IconId::Turret, false, false);
        let drn = icon_half_extent(IconId::Drone, false, false);

        assert!(xl_c > xl_nc);
        assert!(xl_c > l_c);
        assert!(xl_nc > l_c);
        assert_eq!(l_c, l_nc);
        assert!(l_c > m);
        assert!(m > s);
        assert_eq!(s, sat);
        assert!(sat > tur);
        assert!(tur > drn);

        for ic in [
            IconId::XlCombat,
            IconId::XlNonCombat,
            IconId::LargeCombat,
            IconId::LargeNonCombat,
            IconId::Medium,
            IconId::Small,
            IconId::Transport,
            IconId::Drone,
            IconId::Turret,
            IconId::Satellite,
            IconId::Factory,
            IconId::VaultClosed,
        ] {
            let n = icon_half_extent(ic, false, false);
            let h = icon_half_extent(ic, false, true);
            let sel = icon_half_extent(ic, true, false);
            assert!(
                sel > h && h > n,
                "ordering failed for {ic:?}: {n} < {h} < {sel}"
            );
        }
    }

    #[test]
    fn all_icons_tessellate_cleanly_across_states() {
        let all_icons = [
            IconId::Factory,
            IconId::WharfShipyard,
            IconId::Defense,
            IconId::Trading,
            IconId::EquipDock,
            IconId::HQ,
            IconId::PlayerStation,
            IconId::GenericStation,
            IconId::XlCombat,
            IconId::XlNonCombat,
            IconId::LargeCombat,
            IconId::LargeNonCombat,
            IconId::Medium,
            IconId::Small,
            IconId::Transport,
            IconId::Drone,
            IconId::Turret,
            IconId::Satellite,
            IconId::Anomaly,
            IconId::ResourceZone,
            IconId::VaultClosed,
            IconId::VaultOpened,
        ];
        let faction_colors = [
            Color32::from_rgb(56, 189, 248),  // Argon / Cyan
            Color32::from_rgb(52, 211, 153),  // Teladi / Emerald
            Color32::from_rgb(248, 113, 113), // Split / Crimson
            Color32::from_rgb(168, 132, 248), // Paranid / Violet
            Color32::from_rgb(245, 158, 11),  // Terran / Amber
            Color32::from_rgb(96, 165, 250),  // Antigone / Blue
            Color32::from_rgb(34, 211, 238),  // Player / Cyan
            Color32::from_rgb(148, 163, 184), // Neutral / Slate
            Color32::from_rgb(56, 189, 248),  // XlCombat
            Color32::from_rgb(245, 158, 11),  // XlNonCombat
            Color32::from_rgb(96, 165, 250),  // LargeCombat
            Color32::from_rgb(52, 211, 153),  // LargeNonCombat
            Color32::from_rgb(52, 211, 153),  // Medium
            Color32::from_rgb(248, 113, 113), // Small
            Color32::from_rgb(245, 158, 11),  // Transport
            Color32::from_rgb(148, 163, 184), // Drone
            Color32::from_rgb(248, 113, 113), // Turret
            Color32::from_rgb(34, 211, 238),  // Satellite
            Color32::from_rgb(176, 132, 252), // Anomaly
            Color32::from_rgb(132, 168, 198), // ResourceZone
            theme::VAULT_CLOSED,              // VaultClosed
            theme::VAULT_OPENED,              // VaultOpened
        ];
        assert_eq!(all_icons.len(), 22);
        assert_eq!(all_icons.len(), faction_colors.len());

        let ctx = egui::Context::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 260.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw_input, |ui| {
            let painter = ui.layer_painter(egui::LayerId::background());
            // Row 0: Normal 3D
            // Row 1: Selected 3D (reticle + frame + glyph + docked badge)
            // Row 2: Wreck / Hovered 3D
            // Row 3: Mini icons (Inspector scale half = 5.5)
            for (i, &ic) in all_icons.iter().enumerate() {
                let x = 36.0 + (i as f32) * 50.0;
                let col = faction_colors[i];
                let h_norm = icon_half_extent(ic, false, false);
                let h_sel = icon_half_extent(ic, true, false);
                let h_hov = icon_half_extent(ic, false, true);

                // Row 0: Normal
                let c0 = Pos2::new(x, 38.0);
                if ic == IconId::Anomaly {
                    draw_anomaly_pulse(&painter, c0, h_norm, 0.35, false);
                } else if ic == IconId::VaultClosed {
                    draw_vault_beacon(&painter, c0, h_norm, 0.35, false);
                }
                match ic.super_category() {
                    SuperCategory::Station => {
                        draw_station_frame(&painter, c0, h_norm, STROKE_NORMAL, col);
                    }
                    SuperCategory::Static => {
                        draw_icon_frame(&painter, ic, c0, h_norm, STROKE_NORMAL, col, false, false);
                    }
                    SuperCategory::Ship | SuperCategory::Deployable => {}
                }
                draw_glyph(&painter, ic, c0, h_norm, col, false);

                // Row 1: Selected
                let c1 = Pos2::new(x, 102.0);
                if ic == IconId::Anomaly {
                    draw_anomaly_pulse(&painter, c1, h_sel, 0.35, true);
                } else if ic == IconId::VaultClosed {
                    draw_vault_beacon(&painter, c1, h_sel, 0.35, true);
                }
                draw_selection_reticle(&painter, c1, h_sel, SELECTION_COLOR, 0.5);
                match ic.super_category() {
                    SuperCategory::Station => {
                        draw_station_frame(&painter, c1, h_sel, STROKE_SELECTED, SELECTION_COLOR);
                    }
                    SuperCategory::Static => {
                        draw_static_frame(&painter, c1, h_sel, STROKE_SELECTED, true);
                    }
                    SuperCategory::Ship | SuperCategory::Deployable => {}
                }
                draw_glyph(&painter, ic, c1, h_sel, SELECTION_COLOR, false);
                if i == 1 || i == 8 {
                    draw_docked_badge(&painter, c1, h_sel, 12, SELECTION_COLOR, true);
                }

                // Row 2: Wreck (for stations/ships/deployables) or Hovered (for statics)
                let c2 = Pos2::new(x, 168.0);
                let is_wreck = ic.super_category() != SuperCategory::Static;
                if !is_wreck {
                    draw_hover_ring(&painter, c2, h_hov, col);
                }
                draw_icon_frame(
                    &painter,
                    ic,
                    c2,
                    h_norm,
                    STROKE_NORMAL,
                    col,
                    false,
                    is_wreck,
                );
                draw_glyph(&painter, ic, c2, h_norm, col, is_wreck);

                // Row 3: Inspector mini icons (half = 5.5)
                let c3 = Pos2::new(x, 224.0);
                draw_mini_icon(&painter, ic, c3, 5.5, col, false);
            }
        });

        output.textures_delta.clear();
        let prims = ctx.tessellate(output.shapes, 2.0);
        let mut total_tris = 0usize;

        for p in &prims {
            if let egui::epaint::Primitive::Mesh(mesh) = &p.primitive {
                total_tris += mesh.indices.len() / 3;
                for v in &mesh.vertices {
                    assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
                    assert!(v.color.r() <= v.color.a(), "invalid premul r");
                    assert!(v.color.g() <= v.color.a(), "invalid premul g");
                    assert!(v.color.b() <= v.color.a(), "invalid premul b");
                }
            }
        }
        assert!(
            total_tris > 600,
            "expected rich tessellated geometry, got {total_tris} triangles"
        );
    }

    #[test]
    fn batched_ship_fill_mesh_matches_individual_fills_with_offset_indices() {
        let ships = [
            (
                IconId::XlCombat,
                Pos2::new(40.0, 50.0),
                icon_half_extent(IconId::XlCombat, false, false),
                Color32::from_rgb(56, 189, 248),
                false,
            ),
            (
                IconId::XlNonCombat,
                Pos2::new(80.0, 65.0),
                icon_half_extent(IconId::XlNonCombat, false, false),
                Color32::from_rgb(245, 158, 11),
                false,
            ),
            (
                IconId::LargeCombat,
                Pos2::new(120.0, 80.0),
                icon_half_extent(IconId::LargeCombat, false, false),
                Color32::from_rgb(96, 165, 250),
                false,
            ),
            (
                IconId::LargeNonCombat,
                Pos2::new(160.0, 95.0),
                icon_half_extent(IconId::LargeNonCombat, false, false),
                Color32::from_rgb(52, 211, 153),
                false,
            ),
            (
                IconId::Medium,
                Pos2::new(200.0, 110.0),
                icon_half_extent(IconId::Medium, false, false),
                Color32::from_rgb(52, 211, 153),
                false,
            ),
            (
                IconId::Small,
                Pos2::new(240.0, 125.0),
                icon_half_extent(IconId::Small, false, false),
                Color32::from_rgb(248, 113, 113),
                false,
            ),
            (
                IconId::Transport,
                Pos2::new(280.0, 140.0),
                icon_half_extent(IconId::Transport, false, false),
                Color32::from_rgb(245, 158, 11),
                false,
            ),
            (
                IconId::Drone,
                Pos2::new(310.0, 150.0),
                icon_half_extent(IconId::Drone, false, false),
                Color32::from_rgb(148, 163, 184),
                false,
            ),
            (
                IconId::Turret,
                Pos2::new(340.0, 160.0),
                icon_half_extent(IconId::Turret, false, false),
                Color32::from_rgb(248, 113, 113),
                false,
            ),
            (
                IconId::Satellite,
                Pos2::new(370.0, 170.0),
                icon_half_extent(IconId::Satellite, false, false),
                Color32::from_rgb(34, 211, 238),
                false,
            ),
            (
                IconId::XlCombat,
                Pos2::new(400.0, 180.0),
                icon_half_extent(IconId::XlCombat, false, false),
                Color32::from_rgb(148, 163, 184),
                true,
            ),
        ];

        let mut batched = Mesh::default();
        let mut expected_verts = Vec::new();
        let mut expected_indices = Vec::new();

        for &(icon, center, half, color, wreck) in &ships {
            append_ship_fills(&mut batched, icon, center, half, color, wreck);

            let mut single = Mesh::default();
            append_ship_fills(&mut single, icon, center, half, color, wreck);
            assert!(
                !single.is_empty(),
                "single ship fill mesh should be non-empty"
            );

            let base = expected_verts.len() as u32;
            expected_verts.extend_from_slice(&single.vertices);
            expected_indices.extend(single.indices.iter().map(|&idx| idx + base));
        }

        assert_eq!(batched.vertices, expected_verts);
        assert_eq!(batched.indices, expected_indices);
        assert_eq!(batched.indices.len() % 3, 0);
        for &idx in &batched.indices {
            assert!((idx as usize) < batched.vertices.len());
        }
        for v in &batched.vertices {
            assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
            assert!(v.color.r() <= v.color.a());
            assert!(v.color.g() <= v.color.a());
            assert!(v.color.b() <= v.color.a());
        }

        // Also verify batched station frame fills produce valid premultiplied triangles.
        let mut station_mesh = Mesh::default();
        append_station_frame_fills(
            &mut station_mesh,
            Pos2::new(50.0, 60.0),
            HALF_NORMAL,
            Color32::from_rgb(56, 189, 248),
            false,
            false,
        );
        append_station_frame_fills(
            &mut station_mesh,
            Pos2::new(150.0, 60.0),
            HALF_NORMAL,
            Color32::from_rgb(56, 189, 248),
            false,
            true,
        );
        // 3 octagons (24 verts, 18 tris) + 4 octagons for wreck (32 verts, 24 tris) = 56 verts, 42 tris
        assert_eq!(station_mesh.vertices.len(), 56);
        assert_eq!(station_mesh.indices.len(), 42 * 3);
    }

    #[test]
    fn cached_unit_wreck_hatch_segments_match_direct_scanline_clipping() {
        let center = Pos2::new(137.5, -42.25);

        // 1. Station wreck chamfered octagon hatch (cached pointer is reused across calls)
        let st_a = cached_station_wreck_hatch();
        let st_b = cached_station_wreck_hatch();
        assert!(std::ptr::eq(st_a.as_ptr(), st_b.as_ptr()));
        assert!(!st_a.is_empty());

        let half = HALF_NORMAL;
        let direct_oct = chamfered_octagon(center, half * 0.87, STATION_BEVEL_RATIO);
        let direct_st = hatch_segments(&direct_oct, 0.31 * half);
        assert_eq!(st_a.len(), direct_st.len());
        for (&[ua, ub], &[da, db]) in st_a.iter().zip(&direct_st) {
            let sa = Pos2::new(center.x + ua.x * half, center.y + ua.y * half);
            let sb = Pos2::new(center.x + ub.x * half, center.y + ub.y * half);
            assert!(
                sa.distance(da) < 1e-3,
                "station hatch start mismatch: {sa:?} vs {da:?}"
            );
            assert!(
                sb.distance(db) < 1e-3,
                "station hatch end mismatch: {sb:?} vs {db:?}"
            );
        }

        // 2. All ten ship & deployable hull shapes
        let s = HALF_NORMAL / 8.0;
        for icon in [
            IconId::XlCombat,
            IconId::XlNonCombat,
            IconId::LargeCombat,
            IconId::LargeNonCombat,
            IconId::Medium,
            IconId::Small,
            IconId::Transport,
            IconId::Drone,
            IconId::Turret,
            IconId::Satellite,
        ] {
            let spec_a = ship_hull_spec(icon).expect("ship hull spec");
            let spec_b = ship_hull_spec(icon).expect("ship hull spec");
            assert!(std::ptr::eq(
                spec_a.unit_hatch.as_ptr(),
                spec_b.unit_hatch.as_ptr()
            ));
            assert!(!spec_a.unit_hatch.is_empty());

            let scaled_pts = scale_pts(center, s, spec_a.pts);
            let direct = hatch_segments(&scaled_pts, 2.25 * s);
            assert_eq!(
                spec_a.unit_hatch.len(),
                direct.len(),
                "hatch segment count mismatch for {icon:?}"
            );
            for (&[ua, ub], &[da, db]) in spec_a.unit_hatch.iter().zip(&direct) {
                let sa = Pos2::new(center.x + ua.x * s, center.y + ua.y * s);
                let sb = Pos2::new(center.x + ub.x * s, center.y + ub.y * s);
                assert!(
                    sa.distance(da) < 1e-3 && sb.distance(db) < 1e-3,
                    "ship hatch mismatch for {icon:?}: [{sa:?},{sb:?}] vs [{da:?},{db:?}]"
                );
            }
        }
    }
}

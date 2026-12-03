//! Floating **3D Selected Object Model Preview** overlay card for the 3D Sector View.
//!
//! - Rendered exclusively when an object or live entity is selected and the
//!   viewport is large enough (`>= 360 × 280`).
//! - Hosted in `egui::Area` at `Order::Middle`, anchored top-left inside
//!   `view_rect` (`[+14, +14]`), strictly below `top_bar.rs` popovers.
//! - Provides interactive orbit / scroll-zoom / double-click reset / gentle
//!   turntable over an isolated `wgpu` `PreviewCallback`, an animated cyan
//!   tactical **Loading stub**, and a calm muted slate **Unavailable state**
//!   that never surfaces technical error details.

use std::f32::consts::TAU;
use std::time::Duration;

use egui::{Color32, CornerRadius, FontId, Margin, Pos2, Rect, Sense, Shape, Stroke, Vec2};
use map_domain::ids::ObjectId;
use map_domain::universe::{Sector, Universe};
use map_domain::world::{EntityId, World};

use crate::model_preview::{ModelPreviewManager, PreviewState, resolve_selected_object};
use crate::renderer::preview_gpu::{PreviewCallback, PreviewRenderParams};
use crate::theme;

const MIN_VIEWPORT_WIDTH: f32 = 360.0;
const MIN_VIEWPORT_HEIGHT: f32 = 280.0;
const CARD_MIN_WIDTH: f32 = 210.0;
const CARD_MAX_WIDTH: f32 = 264.0;
const CARD_ANCHOR_OFFSET: f32 = 14.0;
const VIEWPORT_HEIGHT_NORMAL: f32 = 188.0;
const VIEWPORT_HEIGHT_COMPACT: f32 = 132.0;
const COMPACT_VIEWPORT_THRESHOLD: f32 = 420.0;
const ANIM_TICK_MS: u64 = 33;

/// Layout and interaction result returned by [`show`] so `SectorView3D` can
/// shield the underlying 3D canvas and route 2D labels around the card.
#[derive(Clone, Copy, Debug, Default)]
pub struct PreviewCardResponse {
    /// Outer screen rect of the rendered preview card, or `None` when hidden.
    pub rect: Option<Rect>,
    /// True when the user clicked, double-clicked, or dragged inside the card.
    pub interacted: bool,
}

/// Render the floating 3D Selected Object Model Preview card when an object or
/// live entity is selected. Returns `PreviewCardResponse::default()` (rendering
/// nothing and emitting zero GPU callbacks) when nothing is selected or the
/// viewport is too small.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ctx: &egui::Context,
    view_rect: Rect,
    sector: Option<&Sector>,
    world: Option<&World>,
    universe: &Universe,
    selected_obj: Option<ObjectId>,
    selected_entity: Option<EntityId>,
    manager: &mut ModelPreviewManager,
) -> PreviewCardResponse {
    if selected_obj.is_none() && selected_entity.is_none() {
        manager.clear_selection();
        return PreviewCardResponse::default();
    }

    if view_rect.width() < MIN_VIEWPORT_WIDTH || view_rect.height() < MIN_VIEWPORT_HEIGHT {
        return PreviewCardResponse::default();
    }

    let Some(info) =
        resolve_selected_object(sector, world, universe, selected_obj, selected_entity)
    else {
        manager.clear_selection();
        return PreviewCardResponse::default();
    };

    manager.sync_selection(info.selection);
    let state = manager.lookup_or_request_with_modules(
        &info.macro_key,
        &info.macro_candidates,
        &info.station_modules,
        !manager.collapsed,
    );
    let is_ready = matches!(state, PreviewState::Ready { .. });

    let anchor = Pos2::new(
        view_rect.left() + CARD_ANCHOR_OFFSET,
        view_rect.top() + CARD_ANCHOR_OFFSET,
    );
    let card_w =
        (view_rect.width() - CARD_ANCHOR_OFFSET * 2.0).clamp(CARD_MIN_WIDTH, CARD_MAX_WIDTH);
    let inner_w = (card_w - 16.0).max(160.0);
    let vp_h = if view_rect.height() < COMPACT_VIEWPORT_THRESHOLD {
        VIEWPORT_HEIGHT_COMPACT
    } else {
        VIEWPORT_HEIGHT_NORMAL
    };

    let mut interacted = false;

    let area_resp = egui::Area::new(egui::Id::unique("sector_3d_model_preview"))
        .fixed_pos(anchor)
        .order(egui::Order::Middle)
        .constrain_to(view_rect)
        .interactable(true)
        .show(ctx, |ui| {
            theme::hud_frame()
                .stroke(Stroke::new(1.0, theme::with_alpha(theme::SELECTION, 115)))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 6.0);

                    // ── Header Bar (~22 px inner, ~34-38 px collapsed card) ──
                    let show_reset = !manager.collapsed && is_ready;
                    let right_btns_w = if show_reset { 46.0 } else { 22.0 };
                    let name_max_w = (inner_w - 14.0 - right_btns_w).max(60.0);

                    ui.horizontal(|ui| {
                        ui.set_min_height(20.0);
                        ui.spacing_mut().item_spacing.x = 6.0;

                        // 6 px solid semantic/faction dot
                        let (dot_rect, _) =
                            ui.allocate_exact_size(Vec2::new(8.0, 20.0), Sense::hover());
                        ui.painter()
                            .circle_filled(dot_rect.center(), 3.0, info.accent_color);

                        // Truncated display name
                        let title_font = FontId::proportional(12.0);
                        let fitted = theme::truncate_text_to_width(
                            ui.painter(),
                            &info.display_name,
                            title_font,
                            name_max_w,
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(fitted)
                                    .size(12.0)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .selectable(false),
                        );

                        // Right-aligned compact 20×20 action buttons
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;

                            let collapse_glyph = if manager.collapsed { "▸" } else { "▾" };
                            let collapse_tip = if manager.collapsed {
                                "Expand 3D model preview"
                            } else {
                                "Collapse 3D model preview"
                            };
                            if draw_header_icon_btn(ui, collapse_glyph, collapse_tip).clicked() {
                                manager.collapsed = !manager.collapsed;
                                interacted = true;
                            }

                            if show_reset
                                && draw_header_icon_btn(ui, "↺", "Reset view (double-click)")
                                    .clicked()
                            {
                                manager.camera.reset();
                                interacted = true;
                                ctx.request_repaint();
                            }
                        });
                    });

                    // ── Recessed 3D Viewport Well (expanded only) ────────────
                    if !manager.collapsed {
                        let (vp_rect, vp_resp) = ui
                            .allocate_exact_size(Vec2::new(inner_w, vp_h), Sense::click_and_drag());
                        interacted |=
                            vp_resp.clicked() || vp_resp.double_clicked() || vp_resp.dragged();

                        // Solid BG_VOID backing with zero corner radius so wgpu blit
                        // never produces sRGB alpha-corner clipping seams.
                        ui.painter()
                            .rect_filled(vp_rect, CornerRadius::ZERO, theme::BG_VOID);

                        match state {
                            PreviewState::Ready { mesh_id, mesh } => {
                                let mut user_moved = false;

                                if vp_resp.dragged_by(egui::PointerButton::Primary) {
                                    let delta = vp_resp.drag_delta();
                                    manager.camera.orbit(delta.x * 0.011, -delta.y * 0.011);
                                    user_moved = true;
                                }

                                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                                if vp_resp.hovered() && scroll != 0.0 {
                                    let factor = (-scroll * 0.003).exp();
                                    manager.camera.zoom_by(factor);
                                    user_moved = true;
                                }

                                if vp_resp.double_clicked() {
                                    manager.camera.reset();
                                    user_moved = true;
                                }

                                if vp_resp.dragged() {
                                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                                } else if vp_resp.hovered() {
                                    ctx.set_cursor_icon(egui::CursorIcon::Grab);
                                }

                                let dt = ui.input(|i| i.unstable_dt).min(0.1);
                                if user_moved {
                                    ctx.request_repaint();
                                } else if manager.camera.tick(dt) {
                                    ctx.request_repaint_after(Duration::from_millis(ANIM_TICK_MS));
                                }

                                let ppp = ctx.pixels_per_point();
                                let viewport_px = [
                                    (vp_rect.width() * ppp).round().max(1.0) as u32,
                                    (vp_rect.height() * ppp).round().max(1.0) as u32,
                                ];

                                let cb = eframe::egui_wgpu::Callback::new_paint_callback(
                                    vp_rect,
                                    PreviewCallback {
                                        params: PreviewRenderParams {
                                            mesh_id,
                                            mesh,
                                            camera: manager.camera,
                                            faction_tint: info.faction_tint,
                                            is_wreck: info.is_wreck,
                                            viewport_px,
                                        },
                                    },
                                );
                                ui.painter().add(cb);

                                if vp_resp.hovered() {
                                    ui.painter().text(
                                        Pos2::new(vp_rect.left() + 7.0, vp_rect.bottom() - 6.0),
                                        egui::Align2::LEFT_BOTTOM,
                                        "Drag orbit · Scroll zoom",
                                        FontId::proportional(9.5),
                                        theme::with_alpha(theme::TEXT_MUTED, 150),
                                    );
                                }
                            }
                            PreviewState::Loading => {
                                let time = ui.input(|i| i.time) as f32;
                                draw_loading_stub(ui.painter(), vp_rect, time);
                                ctx.request_repaint_after(Duration::from_millis(ANIM_TICK_MS));
                            }
                            PreviewState::Unavailable => {
                                draw_unavailable_stub(ui.painter(), vp_rect);
                            }
                        }

                        // 1px recessed bezel frame
                        ui.painter().rect_stroke(
                            vp_rect,
                            CornerRadius::ZERO,
                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                            egui::StrokeKind::Inside,
                        );
                    }
                });
        });

    interacted |= area_resp.response.clicked() || area_resp.response.dragged();

    PreviewCardResponse {
        rect: Some(area_resp.response.rect),
        interacted,
    }
}

/// Compact 20×20 header action button: transparent when idle, `BG_WIDGET` on hover.
fn draw_header_icon_btn(ui: &mut egui::Ui, glyph: &str, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
    let bg = if resp.is_pointer_button_down_on() {
        theme::BG_ACTIVE
    } else if resp.hovered() {
        theme::BG_WIDGET
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
    }
    let text_col = if resp.hovered() {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_MUTED
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(12.5),
        text_col,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tooltip)
}

/// Animated cyan 3-arc tactical spinner + crosshair reticle + centered status label.
fn draw_loading_stub(painter: &egui::Painter, vp_rect: Rect, time: f32) {
    let center = Pos2::new(vp_rect.center().x, vp_rect.center().y - 12.0);
    let reticle_stroke = Stroke::new(1.0, theme::BORDER_SUBTLE);

    // Subtle crosshair reticle around the spinner
    let inner_gap = 24.0;
    let outer_arm = 38.0;
    painter.line_segment(
        [
            Pos2::new(center.x - outer_arm, center.y),
            Pos2::new(center.x - inner_gap, center.y),
        ],
        reticle_stroke,
    );
    painter.line_segment(
        [
            Pos2::new(center.x + inner_gap, center.y),
            Pos2::new(center.x + outer_arm, center.y),
        ],
        reticle_stroke,
    );
    painter.line_segment(
        [
            Pos2::new(center.x, center.y - outer_arm),
            Pos2::new(center.x, center.y - inner_gap),
        ],
        reticle_stroke,
    );
    painter.line_segment(
        [
            Pos2::new(center.x, center.y + inner_gap),
            Pos2::new(center.x, center.y + outer_arm),
        ],
        reticle_stroke,
    );
    painter.circle_stroke(
        center,
        24.0,
        Stroke::new(0.8, theme::with_alpha(theme::BORDER_SUBTLE, 180)),
    );

    // Rotating 3-arc cyan tactical spinner (r = 18 px)
    let radius = 18.0;
    let base_angle = time * 2.1;
    let arc_span = 1.15_f32;
    let segments = 12usize;
    let alphas: [u8; 3] = [235, 175, 115];

    for (arc_idx, &alpha) in alphas.iter().enumerate() {
        let start = base_angle + (arc_idx as f32) * (TAU / 3.0);
        let mut pts = Vec::with_capacity(segments + 1);
        for s in 0..=segments {
            let a = start + arc_span * (s as f32 / segments as f32);
            pts.push(Pos2::new(
                center.x + a.cos() * radius,
                center.y + a.sin() * radius,
            ));
        }
        painter.add(Shape::line(
            pts,
            Stroke::new(2.0, theme::with_alpha(theme::ACCENT, alpha)),
        ));
    }

    // Center pip
    painter.circle_filled(center, 2.0, theme::with_alpha(theme::ACCENT, 190));

    painter.text(
        Pos2::new(vp_rect.center().x, center.y + 44.0),
        egui::Align2::CENTER_TOP,
        "Loading 3D preview…",
        FontId::proportional(11.5),
        theme::TEXT_SECONDARY,
    );
}

/// Calm muted slate empty state shown when no 3D mesh is available.
/// Intentionally surfaces ZERO technical error details, paths, or macro IDs.
fn draw_unavailable_stub(painter: &egui::Painter, vp_rect: Rect) {
    let center = Pos2::new(vp_rect.center().x, vp_rect.center().y - 20.0);
    let stroke = Stroke::new(1.2, theme::TEXT_FAINT);
    let r = 12.0; // 24 px diameter wireframe cube/hex emblem

    // 6 vertices of an isometric cube silhouette (pointy-top hexagon)
    let verts: [Pos2; 6] = std::array::from_fn(|i| {
        let angle = -std::f32::consts::FRAC_PI_2 + (i as f32) * (TAU / 6.0);
        Pos2::new(center.x + angle.cos() * r, center.y + angle.sin() * r)
    });

    // Outer dashed hexagonal boundary
    for i in 0..6 {
        draw_dashed_segment(painter, verts[i], verts[(i + 1) % 6], 3.5, 2.5, stroke);
    }
    // Inner isometric Y edges connecting center to top-left, top-right, and bottom
    for &idx in &[1usize, 3, 5] {
        draw_dashed_segment(painter, center, verts[idx], 3.0, 2.5, stroke);
    }

    let max_text_w = (vp_rect.width() - 16.0).max(80.0);
    let primary_font = FontId::proportional(12.0);
    let primary = theme::truncate_text_to_width(
        painter,
        "3D preview unavailable",
        primary_font.clone(),
        max_text_w,
    );
    painter.text(
        Pos2::new(vp_rect.center().x, center.y + 22.0),
        egui::Align2::CENTER_TOP,
        primary,
        primary_font,
        theme::TEXT_SECONDARY,
    );

    let secondary_font = FontId::proportional(10.5);
    let secondary = theme::truncate_text_to_width(
        painter,
        "No 3D model available for this object",
        secondary_font.clone(),
        max_text_w,
    );
    painter.text(
        Pos2::new(vp_rect.center().x, center.y + 40.0),
        egui::Align2::CENTER_TOP,
        secondary,
        secondary_font,
        theme::TEXT_MUTED,
    );
}

fn draw_dashed_segment(
    painter: &egui::Painter,
    a: Pos2,
    b: Pos2,
    dash_len: f32,
    gap_len: f32,
    stroke: Stroke,
) {
    let delta = b - a;
    let total = delta.length();
    if total < 1e-3 {
        return;
    }
    let dir = delta / total;
    let step = (dash_len + gap_len).max(1.0);
    let mut t = 0.0_f32;
    while t < total {
        let end = (t + dash_len).min(total);
        painter.line_segment([a + dir * t, a + dir * end], stroke);
        t += step;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_domain::ids::SectorId;
    use map_domain::objects::{StaticObject, StaticObjectKind};

    fn test_sector() -> Sector {
        Sector {
            id: SectorId(1),
            name: "Argon Prime".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
            static_objects: vec![StaticObject {
                id: ObjectId(7),
                kind: StaticObjectKind::Anomaly,
                position: glam::Vec3::ZERO,
                faction: None,
                name: "Spatial Anomaly".into(),
                rotation: None,
                is_inactive: false,
                details: vec![],
            }],
        }
    }

    #[test]
    fn preview_card_is_completely_hidden_when_nothing_selected() {
        let ctx = egui::Context::default();
        let sector = test_sector();
        let universe = Universe::default();
        let mut manager = ModelPreviewManager::new(None, None);
        let view_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));

        let mut resp = PreviewCardResponse::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            resp = show(
                ui.ctx(),
                view_rect,
                Some(&sector),
                None,
                &universe,
                None,
                None,
                &mut manager,
            );
        });
        out.textures_delta.clear();
        assert!(resp.rect.is_none());
        assert!(!resp.interacted);
    }

    #[test]
    fn preview_card_renders_within_responsive_width_and_collapses_cleanly() {
        let ctx = egui::Context::default();
        let sector = test_sector();
        let universe = Universe::default();
        let mut manager = ModelPreviewManager::new(None, None);
        let view_rect = Rect::from_min_size(Pos2::new(0.0, 40.0), Vec2::new(1000.0, 700.0));

        let mut expanded_rect = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            expanded_rect = show(
                ui.ctx(),
                view_rect,
                Some(&sector),
                None,
                &universe,
                Some(ObjectId(7)),
                None,
                &mut manager,
            )
            .rect;
        });
        out.textures_delta.clear();
        let exp = expanded_rect.expect("preview card should render when object selected");
        assert!(exp.width() >= CARD_MIN_WIDTH - 1.0 && exp.width() <= CARD_MAX_WIDTH + 4.0);
        assert!(exp.height() > 180.0);

        manager.collapsed = true;
        let mut collapsed_rect = None;
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            collapsed_rect = show(
                ui.ctx(),
                view_rect,
                Some(&sector),
                None,
                &universe,
                Some(ObjectId(7)),
                None,
                &mut manager,
            )
            .rect;
        });
        out2.textures_delta.clear();
        let col = collapsed_rect.expect("collapsed preview card should still show header");
        assert!(
            col.height() < 56.0,
            "collapsed height should be compact header only, got {}",
            col.height()
        );
    }
}

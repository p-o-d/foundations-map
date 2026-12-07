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

use crate::i18n::Tr;
use crate::model_preview::{ModelPreviewManager, PreviewState};
use crate::renderer::preview_gpu::{PreviewCallback, PreviewRenderParams};
use crate::theme;

const MIN_VIEWPORT_WIDTH: f32 = 360.0;
const MIN_VIEWPORT_HEIGHT: f32 = 280.0;
const CARD_MIN_WIDTH: f32 = 210.0;
const CARD_MAX_WIDTH: f32 = 264.0;
const CARD_ANCHOR_OFFSET: f32 = 14.0;
const CARD_FRAME_MARGIN: f32 = 8.0;
const CARD_H_PADDING: f32 = CARD_FRAME_MARGIN * 2.0;
const VIEWPORT_HEIGHT_NORMAL: f32 = 188.0;
const VIEWPORT_HEIGHT_COMPACT: f32 = 132.0;
const COMPACT_VIEWPORT_THRESHOLD: f32 = 420.0;
/// Preset enlarged card width / viewport height toggled by the header resize button
/// (50% larger than the original 460×340 expanded preset).
const EXPANDED_CARD_WIDTH: f32 = 690.0;
const EXPANDED_VIEWPORT_HEIGHT: f32 = 510.0;
/// Approximate vertical chrome overhead (frame margins + header + item spacing).
const CARD_CHROME_HEIGHT: f32 = 44.0;
/// Inner hit target size for the bottom corner drag-resize handles.
const RESIZE_GRIP_SIZE: f32 = 16.0;
const ANIM_TICK_MS: u64 = 33;

#[derive(Clone, Copy, Debug)]
struct CardDimensions {
    default_card_w: f32,
    default_vp_h: f32,
    max_card_w: f32,
    max_vp_h: f32,
    /// Locked 3D viewport aspect ratio (`inner_w / vp_h`) preserved across all sizes.
    vp_aspect: f32,
    card_w: f32,
    vp_h: f32,
}

impl CardDimensions {
    fn compute(view_rect: Rect, collapsed: bool, custom_size: Option<Vec2>) -> Self {
        let avail_w = (view_rect.width() - CARD_ANCHOR_OFFSET * 2.0).max(0.0);
        let default_card_w = avail_w.clamp(CARD_MIN_WIDTH, CARD_MAX_WIDTH);
        let default_vp_h = if view_rect.height() < COMPACT_VIEWPORT_THRESHOLD {
            VIEWPORT_HEIGHT_COMPACT
        } else {
            VIEWPORT_HEIGHT_NORMAL
        };
        let default_inner_w = (default_card_w - CARD_H_PADDING).max(160.0);
        let vp_aspect = default_inner_w / default_vp_h;

        let avail_max_card_w = (avail_w * 0.85).max(default_card_w);
        let avail_vp_h =
            (view_rect.height() - CARD_ANCHOR_OFFSET * 2.0 - CARD_CHROME_HEIGHT).max(0.0);
        let avail_max_vp_h = (avail_vp_h * 0.85).max(default_vp_h);
        let avail_max_inner_w = (avail_max_card_w - CARD_H_PADDING).max(default_inner_w);

        // Cap maximum size to the expanded preset (still bounded by 85% of smaller viewports)
        // while uniformly preserving `vp_aspect`.
        let expanded_vp_h =
            EXPANDED_VIEWPORT_HEIGHT.max((EXPANDED_CARD_WIDTH - CARD_H_PADDING) / vp_aspect);
        let max_vp_h = avail_max_vp_h
            .min(avail_max_inner_w / vp_aspect)
            .min(expanded_vp_h)
            .max(default_vp_h);
        let max_card_w = (max_vp_h * vp_aspect + CARD_H_PADDING).max(default_card_w);

        let mut dims = Self {
            default_card_w,
            default_vp_h,
            max_card_w,
            max_vp_h,
            vp_aspect,
            card_w: default_card_w,
            vp_h: default_vp_h,
        };

        if !collapsed && let Some(sz) = custom_size {
            let h_from_w = (sz.x - CARD_H_PADDING).max(0.0) / vp_aspect;
            let target_vp_h = if (h_from_w - sz.y).abs() <= 1.0 {
                sz.y
            } else {
                sz.y.min(h_from_w)
            };
            let fitted = dims.size_for_vp_height(target_vp_h);
            dims.card_w = fitted.x;
            dims.vp_h = fitted.y;
        }

        dims
    }

    fn size_for_vp_height(&self, target_vp_h: f32) -> Vec2 {
        let vp_h = target_vp_h.clamp(self.default_vp_h, self.max_vp_h);
        let card_w =
            (vp_h * self.vp_aspect + CARD_H_PADDING).clamp(self.default_card_w, self.max_card_w);
        Vec2::new(card_w, vp_h)
    }

    fn can_enlarge(&self) -> bool {
        self.max_card_w > self.default_card_w + 8.0 || self.max_vp_h > self.default_vp_h + 8.0
    }

    fn is_enlarged(&self) -> bool {
        self.card_w > self.default_card_w + 1.0 || self.vp_h > self.default_vp_h + 1.0
    }

    fn preset_expanded_size(&self) -> Vec2 {
        Vec2::new(self.max_card_w, self.max_vp_h)
    }
}

/// Convert outward corner drag deltas `(dx_grow, dy_grow)` into a single
/// ratio-preserving viewport height delta (`vp_h` units).
///
/// Continuous everywhere, zero sign-flip jitter on off-diagonal motion, and
/// tracks 1:1 along horizontal, vertical, and aspect-diagonal drags.
fn ratio_resize_delta_vp_h(dx_grow: f32, dy_grow: f32, vp_aspect: f32) -> f32 {
    let hx = dx_grow / vp_aspect.max(1e-3);
    let hy = dy_grow;
    if hx * hy >= 0.0 {
        if hx.abs() >= hy.abs() { hx } else { hy }
    } else {
        hx + hy
    }
}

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
    tr: Tr,
) -> PreviewCardResponse {
    if selected_obj.is_none() && selected_entity.is_none() {
        manager.clear_selection();
        return PreviewCardResponse::default();
    }

    if view_rect.width() < MIN_VIEWPORT_WIDTH || view_rect.height() < MIN_VIEWPORT_HEIGHT {
        manager.reset_spin_clock();
        manager.set_rendered_last_frame(false);
        return PreviewCardResponse::default();
    }

    let Some(info) = manager.resolve_selected_object_cached(
        sector,
        world,
        universe,
        selected_obj,
        selected_entity,
        tr,
    ) else {
        manager.clear_selection();
        return PreviewCardResponse::default();
    };

    manager.sync_selection(info.selection);
    let state = manager.lookup_or_request_full(
        &info.macro_key,
        &info.macro_candidates,
        &info.station_modules,
        &info.ship_modules,
        !manager.collapsed,
    );
    let is_ready = matches!(state, PreviewState::Ready { .. });

    let anchor = Pos2::new(
        view_rect.left() + CARD_ANCHOR_OFFSET,
        view_rect.top() + CARD_ANCHOR_OFFSET,
    );
    let dims = CardDimensions::compute(view_rect, manager.collapsed, manager.custom_size);
    let inner_w = (dims.card_w - CARD_H_PADDING).max(160.0);
    let vp_h = dims.vp_h;

    let mut interacted = false;

    let area_resp = egui::Area::new(egui::Id::unique("sector_3d_model_preview"))
        .fixed_pos(anchor)
        .order(egui::Order::Middle)
        .constrain_to(view_rect)
        .interactable(true)
        .show(ctx, |ui| {
            theme::hud_frame()
                .stroke(Stroke::new(1.0, theme::with_alpha(theme::SELECTION, 115)))
                .inner_margin(Margin::same(CARD_FRAME_MARGIN as i8))
                .show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 6.0);

                    // ── Header Bar (~22 px inner, ~34-38 px collapsed card) ──
                    let show_reset = !manager.collapsed && is_ready;
                    let show_spin_toggle = !manager.collapsed && is_ready;
                    let show_size_toggle = !manager.collapsed && dims.can_enlarge();
                    let btn_count = 1
                        + usize::from(show_reset)
                        + usize::from(show_spin_toggle)
                        + usize::from(show_size_toggle);
                    let right_btns_w = (btn_count as f32) * 24.0 - 2.0;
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
                                tr.preview_expand_tip
                            } else {
                                tr.preview_collapse_tip
                            };
                            if draw_header_icon_btn(ui, collapse_glyph, collapse_tip).clicked() {
                                manager.collapsed = !manager.collapsed;
                                interacted = true;
                                ctx.request_repaint();
                            }

                            if show_size_toggle {
                                let enlarged = dims.is_enlarged();
                                let tip = if enlarged {
                                    tr.preview_restore_size_tip
                                } else {
                                    tr.preview_enlarge_tip
                                };
                                if draw_resize_toggle_btn(ui, enlarged, tip).clicked() {
                                    manager.custom_size = if enlarged {
                                        None
                                    } else {
                                        Some(dims.preset_expanded_size())
                                    };
                                    interacted = true;
                                    ctx.request_repaint();
                                }
                            }

                            if show_spin_toggle {
                                let paused = manager.is_turntable_paused();
                                let tip = if paused {
                                    tr.preview_resume_spin_tip
                                } else {
                                    tr.preview_pause_spin_tip
                                };
                                if draw_spin_toggle_btn(ui, paused, tip).clicked() {
                                    manager.toggle_spin_paused();
                                    interacted = true;
                                    ctx.request_repaint();
                                }
                            }

                            if show_reset
                                && draw_header_icon_btn(ui, "↺", tr.preview_reset_view_tip)
                                    .clicked()
                            {
                                manager.camera.reset();
                                manager.reset_spin_clock();
                                interacted = true;
                                ctx.request_repaint();
                            }
                        });
                    });

                    // ── Recessed 3D Viewport Well (expanded only) ────────────
                    if !manager.collapsed {
                        let (vp_rect, _) =
                            ui.allocate_exact_size(Vec2::new(inner_w, vp_h), Sense::hover());

                        // Register viewport orbit interaction FIRST, then the corner drag-resize
                        // handles AFTER so the grips sit on top in egui's hit-test order and
                        // resizing never steals camera drag or orbits the 3D preview.
                        let vp_resp = ui.interact(
                            vp_rect,
                            ui.scope_id().with("preview_viewport"),
                            Sense::click_and_drag(),
                        );

                        // Each hit target spans both the inner viewport corner and the outer frame
                        // margin corner so grabbing the window corner directly always catches.
                        let (grip_bl_resp, grip_br_resp) = if dims.can_enlarge() {
                            let grip_bl_rect = Rect::from_min_max(
                                Pos2::new(
                                    vp_rect.left() - CARD_FRAME_MARGIN,
                                    vp_rect.bottom() - RESIZE_GRIP_SIZE,
                                ),
                                Pos2::new(
                                    vp_rect.left() + RESIZE_GRIP_SIZE,
                                    vp_rect.bottom() + CARD_FRAME_MARGIN,
                                ),
                            );
                            let grip_br_rect = Rect::from_min_max(
                                Pos2::new(
                                    vp_rect.right() - RESIZE_GRIP_SIZE,
                                    vp_rect.bottom() - RESIZE_GRIP_SIZE,
                                ),
                                Pos2::new(
                                    vp_rect.right() + CARD_FRAME_MARGIN,
                                    vp_rect.bottom() + CARD_FRAME_MARGIN,
                                ),
                            );
                            (
                                Some(ui.interact(
                                    grip_bl_rect,
                                    ui.scope_id().with("preview_resize_grip_bl"),
                                    Sense::click_and_drag(),
                                )),
                                Some(ui.interact(
                                    grip_br_rect,
                                    ui.scope_id().with("preview_resize_grip"),
                                    Sense::click_and_drag(),
                                )),
                            )
                        } else {
                            (None, None)
                        };

                        let mut grip_active = false;
                        let mut handle_resize_grip =
                            |g: &egui::Response, x_sign: f32, cursor: egui::CursorIcon| {
                                if g.dragged_by(egui::PointerButton::Primary) {
                                    let delta = g.drag_delta();
                                    let delta_vp_h = ratio_resize_delta_vp_h(
                                        delta.x * x_sign,
                                        delta.y,
                                        dims.vp_aspect,
                                    );
                                    let new_size = dims.size_for_vp_height(dims.vp_h + delta_vp_h);
                                    if new_size.y <= dims.default_vp_h + 0.5 {
                                        manager.custom_size = None;
                                    } else {
                                        manager.custom_size = Some(new_size);
                                    }
                                    ctx.request_repaint();
                                } else if g.double_clicked() {
                                    manager.custom_size = None;
                                    ctx.request_repaint();
                                }
                                if g.hovered() || g.dragged() {
                                    ctx.set_cursor_icon(cursor);
                                    grip_active = true;
                                }
                                interacted |= g.clicked() || g.double_clicked() || g.dragged();
                            };

                        if let Some(ref g) = grip_bl_resp {
                            handle_resize_grip(g, -1.0, egui::CursorIcon::ResizeNeSw);
                        }
                        if let Some(ref g) = grip_br_resp {
                            handle_resize_grip(g, 1.0, egui::CursorIcon::ResizeNwSe);
                        }

                        interacted |=
                            vp_resp.clicked() || vp_resp.double_clicked() || vp_resp.dragged();

                        // Solid BG_VOID backing with zero corner radius so wgpu blit
                        // never produces sRGB alpha-corner clipping seams.
                        ui.painter()
                            .rect_filled(vp_rect, CornerRadius::ZERO, theme::BG_VOID);

                        match state {
                            PreviewState::Ready { mesh_id, mesh } => {
                                let mut user_moved = false;

                                if !grip_active && vp_resp.dragged_by(egui::PointerButton::Primary)
                                {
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

                                if !grip_active && vp_resp.double_clicked() {
                                    manager.camera.reset();
                                    user_moved = true;
                                }

                                if !grip_active {
                                    if vp_resp.dragged() {
                                        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                                    } else if vp_resp.hovered() {
                                        ctx.set_cursor_icon(egui::CursorIcon::Grab);
                                    }
                                }

                                let focused = ctx.input(|i| i.focused);
                                if user_moved {
                                    manager.reset_spin_clock();
                                    ctx.request_repaint();
                                } else if manager.tick_turntable(focused) {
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

                                if vp_resp.hovered() && !grip_active {
                                    ui.painter().text(
                                        Pos2::new(vp_rect.center().x, vp_rect.bottom() - 6.0),
                                        egui::Align2::CENTER_BOTTOM,
                                        tr.preview_orbit_hint,
                                        FontId::proportional(9.5),
                                        theme::with_alpha(theme::TEXT_MUTED, 150),
                                    );
                                }
                            }
                            PreviewState::Loading => {
                                manager.reset_spin_clock();
                                let time = ui.input(|i| i.time) as f32;
                                draw_loading_stub(ui.painter(), vp_rect, time, tr);
                                if ctx.input(|i| i.focused) {
                                    ctx.request_repaint_after(Duration::from_millis(ANIM_TICK_MS));
                                }
                            }
                            PreviewState::Unavailable => {
                                manager.reset_spin_clock();
                                draw_unavailable_stub(ui.painter(), vp_rect, tr);
                            }
                        }

                        // 1px recessed bezel frame
                        ui.painter().rect_stroke(
                            vp_rect,
                            CornerRadius::ZERO,
                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                            egui::StrokeKind::Inside,
                        );

                        // Subtle bottom-left & bottom-right diagonal resize grip ticks
                        if let Some(g) = grip_bl_resp {
                            let grip_col = if g.dragged() || g.hovered() {
                                theme::ACCENT
                            } else {
                                theme::with_alpha(theme::TEXT_MUTED, 145)
                            };
                            draw_resize_grip_bottom_left(ui.painter(), vp_rect, grip_col);
                            g.on_hover_text(tr.preview_resize_grip_tip);
                        }
                        if let Some(g) = grip_br_resp {
                            let grip_col = if g.dragged() || g.hovered() {
                                theme::ACCENT
                            } else {
                                theme::with_alpha(theme::TEXT_MUTED, 145)
                            };
                            draw_resize_grip_bottom_right(ui.painter(), vp_rect, grip_col);
                            g.on_hover_text(tr.preview_resize_grip_tip);
                        }
                    } else {
                        manager.reset_spin_clock();
                    }
                });
        });

    manager.set_rendered_last_frame(!manager.collapsed);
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

/// Compact 20×20 vector-drawn expand/restore button (avoids font-glyph fallback issues).
fn draw_resize_toggle_btn(ui: &mut egui::Ui, enlarged: bool, tooltip: &str) -> egui::Response {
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
    let col = if resp.hovered() {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_MUTED
    };
    let stroke = Stroke::new(1.3, col);
    let c = rect.center();
    let d = 4.5_f32;
    let p = ui.painter();

    if !enlarged {
        // Outward arrows pointing toward top-right and bottom-left corners
        let tr = Pos2::new(c.x + d, c.y - d);
        let bl = Pos2::new(c.x - d, c.y + d);
        p.line_segment([bl, tr], stroke);
        p.line_segment([Pos2::new(tr.x - 3.5, tr.y), tr], stroke);
        p.line_segment([tr, Pos2::new(tr.x, tr.y + 3.5)], stroke);
        p.line_segment([Pos2::new(bl.x + 3.5, bl.y), bl], stroke);
        p.line_segment([bl, Pos2::new(bl.x, bl.y - 3.5)], stroke);
    } else {
        // Inward arrows pointing toward center (restore default size)
        let tr_outer = Pos2::new(c.x + d, c.y - d);
        let tr_tip = Pos2::new(c.x + 1.2, c.y - 1.2);
        let bl_outer = Pos2::new(c.x - d, c.y + d);
        let bl_tip = Pos2::new(c.x - 1.2, c.y + 1.2);
        p.line_segment([tr_outer, tr_tip], stroke);
        p.line_segment([Pos2::new(tr_tip.x + 3.2, tr_tip.y), tr_tip], stroke);
        p.line_segment([tr_tip, Pos2::new(tr_tip.x, tr_tip.y - 3.2)], stroke);
        p.line_segment([bl_outer, bl_tip], stroke);
        p.line_segment([Pos2::new(bl_tip.x - 3.2, bl_tip.y), bl_tip], stroke);
        p.line_segment([bl_tip, Pos2::new(bl_tip.x, bl_tip.y + 3.2)], stroke);
    }

    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tooltip)
}

/// Compact 20×20 vector-drawn Play/Pause turntable toggle button matching
/// [`draw_resize_toggle_btn`] tactical styling.
fn draw_spin_toggle_btn(ui: &mut egui::Ui, paused: bool, tooltip: &str) -> egui::Response {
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
    let col = if resp.hovered() {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_MUTED
    };
    let c = rect.center();
    let p = ui.painter();

    if paused {
        // Optically centered right-pointing Play triangle
        p.add(Shape::convex_polygon(
            vec![
                Pos2::new(c.x - 3.0, c.y - 4.5),
                Pos2::new(c.x - 3.0, c.y + 4.5),
                Pos2::new(c.x + 4.5, c.y),
            ],
            col,
            Stroke::NONE,
        ));
    } else {
        // Dual vertical Pause bars
        let left_bar = Rect::from_min_max(
            Pos2::new(c.x - 3.5, c.y - 4.5),
            Pos2::new(c.x - 1.2, c.y + 4.5),
        );
        let right_bar = Rect::from_min_max(
            Pos2::new(c.x + 1.2, c.y - 4.5),
            Pos2::new(c.x + 3.5, c.y + 4.5),
        );
        p.rect_filled(left_bar, CornerRadius::same(1), col);
        p.rect_filled(right_bar, CornerRadius::same(1), col);
    }

    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tooltip)
}

/// Draw 3 subtle diagonal grip ticks in the bottom-left corner of the viewport well.
fn draw_resize_grip_bottom_left(painter: &egui::Painter, vp_rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.15, color);
    let l = vp_rect.left() + 2.5;
    let b = vp_rect.bottom() - 2.5;
    for offset in [3.5_f32, 7.0, 10.5] {
        painter.line_segment([Pos2::new(l + offset, b), Pos2::new(l, b - offset)], stroke);
    }
}

/// Draw 3 subtle diagonal grip ticks in the bottom-right corner of the viewport well.
fn draw_resize_grip_bottom_right(painter: &egui::Painter, vp_rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.15, color);
    let r = vp_rect.right() - 2.5;
    let b = vp_rect.bottom() - 2.5;
    for offset in [3.5_f32, 7.0, 10.5] {
        painter.line_segment([Pos2::new(r - offset, b), Pos2::new(r, b - offset)], stroke);
    }
}

/// Animated cyan 3-arc tactical spinner + crosshair reticle + centered status label.
fn draw_loading_stub(painter: &egui::Painter, vp_rect: Rect, time: f32, tr: Tr) {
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
        tr.preview_loading,
        FontId::proportional(11.5),
        theme::TEXT_SECONDARY,
    );
}

/// Calm muted slate empty state shown when no 3D mesh is available.
/// Intentionally surfaces ZERO technical error details, paths, or macro IDs.
fn draw_unavailable_stub(painter: &egui::Painter, vp_rect: Rect, tr: Tr) {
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
    let primary_galley = theme::layout_truncated_text(
        painter,
        tr.preview_unavailable_title,
        FontId::proportional(12.0),
        theme::TEXT_SECONDARY,
        max_text_w,
    );
    let primary_pos = egui::Align2::CENTER_TOP
        .anchor_size(
            Pos2::new(vp_rect.center().x, center.y + 22.0),
            primary_galley.size(),
        )
        .min;
    painter.galley(primary_pos, primary_galley, theme::TEXT_SECONDARY);

    let secondary_galley = theme::layout_truncated_text(
        painter,
        tr.preview_unavailable_subtitle,
        FontId::proportional(10.5),
        theme::TEXT_MUTED,
        max_text_w,
    );
    let secondary_pos = egui::Align2::CENTER_TOP
        .anchor_size(
            Pos2::new(vp_rect.center().x, center.y + 40.0),
            secondary_galley.size(),
        )
        .min;
    painter.galley(secondary_pos, secondary_galley, theme::TEXT_MUTED);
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
                Tr::for_lang(crate::i18n::UiLang::En),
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
                Tr::for_lang(crate::i18n::UiLang::En),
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
                Tr::for_lang(crate::i18n::UiLang::En),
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

    #[test]
    fn preview_card_enlarges_above_default_and_clamps_minimum_to_default() {
        let view_rect = Rect::from_min_size(Pos2::new(0.0, 40.0), Vec2::new(1280.0, 800.0));

        // Default size when custom_size is None
        let def = CardDimensions::compute(view_rect, false, None);
        assert!((def.card_w - CARD_MAX_WIDTH).abs() < 1e-3);
        assert!((def.vp_h - VIEWPORT_HEIGHT_NORMAL).abs() < 1e-3);
        assert!(!def.is_enlarged());
        assert!(def.can_enlarge());

        // Attempting to shrink below default clamps strictly to the default (smallest) size
        let shrunk = CardDimensions::compute(view_rect, false, Some(Vec2::new(100.0, 80.0)));
        assert!((shrunk.card_w - def.default_card_w).abs() < 1e-3);
        assert!((shrunk.vp_h - def.default_vp_h).abs() < 1e-3);
        assert!(!shrunk.is_enlarged());

        // Preset expanded size grows cleanly above default and renders larger card
        let preset = def.preset_expanded_size();
        assert!(preset.x > def.default_card_w + 100.0);
        assert!(preset.y > def.default_vp_h + 100.0);

        // Oversized custom_size is clamped to the responsive viewport cap
        let huge = CardDimensions::compute(view_rect, false, Some(Vec2::new(5000.0, 5000.0)));
        assert!(huge.card_w <= view_rect.width());
        assert!(huge.vp_h <= view_rect.height());
        assert!(huge.is_enlarged());

        // Full UI render check with custom_size set
        let ctx = egui::Context::default();
        let sector = test_sector();
        let universe = Universe::default();
        let mut manager = ModelPreviewManager::new(None, None);
        manager.custom_size = Some(preset);

        let mut enlarged_rect = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            enlarged_rect = show(
                ui.ctx(),
                view_rect,
                Some(&sector),
                None,
                &universe,
                Some(ObjectId(7)),
                None,
                &mut manager,
                Tr::for_lang(crate::i18n::UiLang::En),
            )
            .rect;
        });
        out.textures_delta.clear();
        let rect = enlarged_rect.expect("enlarged preview card should render");
        assert!(
            rect.width() >= EXPANDED_CARD_WIDTH - 2.0,
            "expected enlarged width >= {}, got {}",
            EXPANDED_CARD_WIDTH,
            rect.width()
        );
        assert!(
            rect.height() >= EXPANDED_VIEWPORT_HEIGHT,
            "expected enlarged height >= {}, got {}",
            EXPANDED_VIEWPORT_HEIGHT,
            rect.height()
        );
    }

    #[test]
    fn was_rendered_last_frame_tracks_expanded_collapsed_hidden_and_unselected() {
        let ctx = egui::Context::default();
        let sector = test_sector();
        let universe = Universe::default();
        let mut manager = ModelPreviewManager::new(None, None);
        let normal_view = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        let tiny_view = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 200.0));

        // Fresh manager has not rendered a preview yet.
        assert!(!manager.was_rendered_last_frame());
        assert!(!manager.is_preview_visible());

        // Expanded card with selection -> rendered = true, visible = true.
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(
                ui.ctx(),
                normal_view,
                Some(&sector),
                None,
                &universe,
                Some(ObjectId(7)),
                None,
                &mut manager,
                Tr::for_lang(crate::i18n::UiLang::En),
            );
        });
        out.textures_delta.clear();
        assert!(manager.was_rendered_last_frame());
        assert!(manager.is_preview_visible());

        // Collapsed card -> viewport not rendered, so rendered = false, visible = false.
        manager.collapsed = true;
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(
                ui.ctx(),
                normal_view,
                Some(&sector),
                None,
                &universe,
                Some(ObjectId(7)),
                None,
                &mut manager,
                Tr::for_lang(crate::i18n::UiLang::En),
            );
        });
        out2.textures_delta.clear();
        assert!(!manager.was_rendered_last_frame());
        assert!(!manager.is_preview_visible());

        // Expanded again -> rendered = true.
        manager.collapsed = false;
        let mut out3 = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(
                ui.ctx(),
                normal_view,
                Some(&sector),
                None,
                &universe,
                Some(ObjectId(7)),
                None,
                &mut manager,
                Tr::for_lang(crate::i18n::UiLang::En),
            );
        });
        out3.textures_delta.clear();
        assert!(manager.was_rendered_last_frame());

        // Hidden due to tiny viewport -> rendered = false.
        let mut out4 = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(
                ui.ctx(),
                tiny_view,
                Some(&sector),
                None,
                &universe,
                Some(ObjectId(7)),
                None,
                &mut manager,
                Tr::for_lang(crate::i18n::UiLang::En),
            );
        });
        out4.textures_delta.clear();
        assert!(!manager.was_rendered_last_frame());
        assert!(!manager.is_preview_visible());

        // Re-render expanded, then clear selection -> rendered = false.
        let mut out5 = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(
                ui.ctx(),
                normal_view,
                Some(&sector),
                None,
                &universe,
                Some(ObjectId(7)),
                None,
                &mut manager,
                Tr::for_lang(crate::i18n::UiLang::En),
            );
        });
        out5.textures_delta.clear();
        assert!(manager.was_rendered_last_frame());

        let mut out6 = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(
                ui.ctx(),
                normal_view,
                Some(&sector),
                None,
                &universe,
                None,
                None,
                &mut manager,
                Tr::for_lang(crate::i18n::UiLang::En),
            );
        });
        out6.textures_delta.clear();
        assert!(!manager.was_rendered_last_frame());
        assert!(!manager.is_preview_visible());
    }

    #[test]
    fn ready_preview_gates_idle_repaint_on_focus_and_spin_paused() {
        use crate::renderer::preview_gpu::{PreviewMeshData, PreviewVertex};

        let ctx = egui::Context::default();
        let mut sector = test_sector();
        sector.static_objects.push(StaticObject {
            id: ObjectId(8),
            kind: StaticObjectKind::Gate,
            position: glam::Vec3::ZERO,
            faction: None,
            name: "North Gate".into(),
            rotation: None,
            is_inactive: false,
            details: vec![("Macro".into(), "test_gate_macro".into())],
        });
        let universe = Universe::default();
        let mut manager = ModelPreviewManager::new(None, None);
        manager.insert_test_mesh(
            "test_gate_macro",
            PreviewMeshData {
                vertices: vec![
                    PreviewVertex {
                        pos: [0.0, 0.0, 0.0],
                        normal: [0.0, 1.0, 0.0],
                    },
                    PreviewVertex {
                        pos: [1.0, 0.0, 0.0],
                        normal: [0.0, 1.0, 0.0],
                    },
                    PreviewVertex {
                        pos: [0.0, 1.0, 0.0],
                        normal: [0.0, 1.0, 0.0],
                    },
                ],
                indices: vec![0, 1, 2],
                bounds_min: glam::Vec3::new(-1.0, -1.0, -1.0),
                bounds_max: glam::Vec3::new(1.0, 1.0, 1.0),
            },
        );
        let view_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));

        // Helper: run enough frames (advancing simulated time past egui's Area
        // fade-in animation window) for layout and animations to settle, then
        // return the final frame's `repaint_delay`.
        let mut sim_time = 0.0_f64;
        let mut run_settled = |focused: bool, manager: &mut ModelPreviewManager| -> Duration {
            let mut delay = Duration::ZERO;
            for _ in 0..4 {
                sim_time += 0.5;
                let raw = egui::RawInput {
                    focused,
                    time: Some(sim_time),
                    screen_rect: Some(view_rect),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(raw, |ui| {
                    show(
                        ui.ctx(),
                        view_rect,
                        Some(&sector),
                        None,
                        &universe,
                        Some(ObjectId(8)),
                        None,
                        manager,
                        Tr::for_lang(crate::i18n::UiLang::En),
                    );
                });
                out.textures_delta.clear();
                delay = out
                    .viewport_output
                    .get(&egui::ViewportId::ROOT)
                    .expect("root viewport output")
                    .repaint_delay;
            }
            delay
        };

        // 1. Focused & unpaused -> schedules exact ~33ms repaint for turntable spin.
        let focused_delay = run_settled(true, &mut manager);
        assert!(
            focused_delay > Duration::ZERO && focused_delay <= Duration::from_millis(ANIM_TICK_MS),
            "focused spinning preview should schedule (0, {ANIM_TICK_MS}ms] repaint, got {focused_delay:?}, causes={:?}",
            ctx.repaint_causes()
        );

        // 2. Unfocused -> no 33ms repaint scheduled (~0% idle GPU when user switches to X4).
        let unfocused_delay = run_settled(false, &mut manager);
        assert!(
            unfocused_delay > Duration::from_secs(1),
            "unfocused preview must not schedule 33ms idle repaints, got {unfocused_delay:?}"
        );

        // 3. Focused & spin_paused -> no 33ms repaint scheduled.
        manager.spin_paused = true;
        let paused_delay = run_settled(true, &mut manager);
        assert!(
            paused_delay > Duration::from_secs(1),
            "paused preview must not schedule 33ms idle repaints, got {paused_delay:?}"
        );
    }

    #[test]
    fn collapse_and_expand_toggle_requests_immediate_repaint_when_paused() {
        let ctx = egui::Context::default();
        let sector = test_sector();
        let universe = Universe::default();
        let mut manager = ModelPreviewManager::new(None, None);
        manager.spin_paused = true;
        let view_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));

        // Settle layout and discover the rendered card rect.
        let mut sim_time = 0.0_f64;
        let mut card_rect = Rect::NOTHING;
        for _ in 0..4 {
            sim_time += 0.5;
            let raw = egui::RawInput {
                focused: true,
                time: Some(sim_time),
                screen_rect: Some(view_rect),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                card_rect = show(
                    ui.ctx(),
                    view_rect,
                    Some(&sector),
                    None,
                    &universe,
                    Some(ObjectId(7)),
                    None,
                    &mut manager,
                    Tr::for_lang(crate::i18n::UiLang::En),
                )
                .rect
                .expect("preview card should render");
            });
            out.textures_delta.clear();
        }
        assert!(!manager.collapsed);

        // The collapse/expand toggle button is the rightmost 20×20 icon inside the
        // top header row (inner margin = 8 px, so center is ~18 px from right & top).
        let collapse_btn_pos = Pos2::new(card_rect.right() - 18.0, card_rect.top() + 18.0);

        let click_at =
            |pos: Pos2, sim_time: &mut f64, manager: &mut ModelPreviewManager| -> Duration {
                // Press frame
                *sim_time += 0.05;
                let press = egui::RawInput {
                    focused: true,
                    time: Some(*sim_time),
                    screen_rect: Some(view_rect),
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                };
                let mut out_press = ctx.run_ui(press, |ui| {
                    show(
                        ui.ctx(),
                        view_rect,
                        Some(&sector),
                        None,
                        &universe,
                        Some(ObjectId(7)),
                        None,
                        manager,
                        Tr::for_lang(crate::i18n::UiLang::En),
                    );
                });
                out_press.textures_delta.clear();

                // Release frame (triggers `.clicked()`)
                *sim_time += 0.05;
                let release = egui::RawInput {
                    focused: true,
                    time: Some(*sim_time),
                    screen_rect: Some(view_rect),
                    events: vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                };
                let mut out_release = ctx.run_ui(release, |ui| {
                    show(
                        ui.ctx(),
                        view_rect,
                        Some(&sector),
                        None,
                        &universe,
                        Some(ObjectId(7)),
                        None,
                        manager,
                        Tr::for_lang(crate::i18n::UiLang::En),
                    );
                });
                out_release.textures_delta.clear();
                out_release
                    .viewport_output
                    .get(&egui::ViewportId::ROOT)
                    .expect("root viewport output")
                    .repaint_delay
            };

        // Clicking collapse must flip state AND request immediate repaint (delay == 0).
        let collapse_delay = click_at(collapse_btn_pos, &mut sim_time, &mut manager);
        assert!(manager.collapsed, "click should collapse preview card");
        assert_eq!(
            collapse_delay,
            Duration::ZERO,
            "collapsing preview card must request immediate repaint"
        );

        // Settle the collapsed layout before clicking expand.
        for _ in 0..3 {
            sim_time += 0.5;
            let raw = egui::RawInput {
                focused: true,
                time: Some(sim_time),
                screen_rect: Some(view_rect),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                card_rect = show(
                    ui.ctx(),
                    view_rect,
                    Some(&sector),
                    None,
                    &universe,
                    Some(ObjectId(7)),
                    None,
                    &mut manager,
                    Tr::for_lang(crate::i18n::UiLang::En),
                )
                .rect
                .expect("collapsed preview card should render");
            });
            out.textures_delta.clear();
        }

        let expand_btn_pos = Pos2::new(card_rect.right() - 18.0, card_rect.top() + 18.0);
        let expand_delay = click_at(expand_btn_pos, &mut sim_time, &mut manager);
        assert!(!manager.collapsed, "click should expand preview card");
        assert_eq!(
            expand_delay,
            Duration::ZERO,
            "expanding preview card must request immediate repaint"
        );
    }

    #[test]
    fn expanded_preset_and_clamping_preserve_viewport_aspect_ratio() {
        let wide_view = Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0));
        let def = CardDimensions::compute(wide_view, false, None);
        let expected_aspect = (def.default_card_w - CARD_H_PADDING) / def.default_vp_h;

        // Expanded preset is 50% larger than the original 460×340 (690×510+) and preserves ratio.
        let preset = def.preset_expanded_size();
        assert!(
            preset.x >= 690.0 - 1e-2,
            "expanded card width should be >= 690, got {}",
            preset.x
        );
        assert!(
            preset.y >= 510.0 - 1e-2,
            "expanded viewport height should be >= 510, got {}",
            preset.y
        );
        let preset_aspect = (preset.x - CARD_H_PADDING) / preset.y;
        assert!(
            (preset_aspect - expected_aspect).abs() < 1e-3,
            "preset aspect {} should match default aspect {}",
            preset_aspect,
            expected_aspect
        );

        // Oversized custom_size clamps to the exact expanded window size (max == expanded).
        let huge = CardDimensions::compute(wide_view, false, Some(Vec2::new(5000.0, 5000.0)));
        assert!((huge.card_w - preset.x).abs() < 1e-3);
        assert!((huge.vp_h - preset.y).abs() < 1e-3);

        // Width-limited narrow/tall viewport still preserves exact aspect ratio at max and preset.
        let narrow_view = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 900.0));
        let narrow_max =
            CardDimensions::compute(narrow_view, false, Some(Vec2::new(4000.0, 4000.0)));
        let narrow_expected =
            (narrow_max.default_card_w - CARD_H_PADDING) / narrow_max.default_vp_h;
        let narrow_actual = (narrow_max.card_w - CARD_H_PADDING) / narrow_max.vp_h;
        assert!(
            (narrow_actual - narrow_expected).abs() < 1e-3,
            "clamped narrow max aspect {} should match default aspect {}",
            narrow_actual,
            narrow_expected
        );

        // Non-proportional custom_size is projected back onto the locked aspect ratio.
        let skewed = CardDimensions::compute(wide_view, false, Some(Vec2::new(700.0, 260.0)));
        let skewed_aspect = (skewed.card_w - CARD_H_PADDING) / skewed.vp_h;
        assert!(
            (skewed_aspect - expected_aspect).abs() < 1e-3,
            "projected aspect {} should match default aspect {}",
            skewed_aspect,
            expected_aspect
        );
    }

    #[test]
    fn ratio_resize_delta_tracks_axes_and_diagonal_without_jitter() {
        let aspect = 248.0 / 188.0;
        // 1:1 vertical tracking
        assert!((ratio_resize_delta_vp_h(0.0, 40.0, aspect) - 40.0).abs() < 1e-4);
        assert!((ratio_resize_delta_vp_h(0.0, -30.0, aspect) + 30.0).abs() < 1e-4);
        // 1:1 horizontal tracking (converted to vp_h units)
        assert!((ratio_resize_delta_vp_h(aspect * 50.0, 0.0, aspect) - 50.0).abs() < 1e-4);
        // 1:1 aspect-diagonal tracking
        assert!((ratio_resize_delta_vp_h(aspect * 25.0, 25.0, aspect) - 25.0).abs() < 1e-4);
        // Perpendicular motion cancels cleanly to zero
        assert!(ratio_resize_delta_vp_h(-aspect * 20.0, 20.0, aspect).abs() < 1e-4);
    }

    #[test]
    fn dragging_bottom_left_corner_resizes_preserving_ratio_without_orbiting() {
        use crate::renderer::preview_gpu::{PreviewMeshData, PreviewVertex};

        let ctx = egui::Context::default();
        let mut sector = test_sector();
        sector.static_objects.push(StaticObject {
            id: ObjectId(9),
            kind: StaticObjectKind::Gate,
            position: glam::Vec3::ZERO,
            faction: None,
            name: "South Gate".into(),
            rotation: None,
            is_inactive: false,
            details: vec![("Macro".into(), "test_bl_resize_macro".into())],
        });
        let universe = Universe::default();
        let mut manager = ModelPreviewManager::new(None, None);
        manager.spin_paused = true;
        manager.insert_test_mesh(
            "test_bl_resize_macro",
            PreviewMeshData {
                vertices: vec![
                    PreviewVertex {
                        pos: [0.0, 0.0, 0.0],
                        normal: [0.0, 1.0, 0.0],
                    },
                    PreviewVertex {
                        pos: [1.0, 0.0, 0.0],
                        normal: [0.0, 1.0, 0.0],
                    },
                    PreviewVertex {
                        pos: [0.0, 1.0, 0.0],
                        normal: [0.0, 1.0, 0.0],
                    },
                ],
                indices: vec![0, 1, 2],
                bounds_min: glam::Vec3::new(-1.0, -1.0, -1.0),
                bounds_max: glam::Vec3::new(1.0, 1.0, 1.0),
            },
        );

        let view_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        let def = CardDimensions::compute(view_rect, false, None);
        let initial_camera = manager.camera;

        // Settle layout and get initial card rect.
        let mut sim_time = 0.0_f64;
        let mut card_rect = Rect::NOTHING;
        for _ in 0..4 {
            sim_time += 0.5;
            let raw = egui::RawInput {
                focused: true,
                time: Some(sim_time),
                screen_rect: Some(view_rect),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                card_rect = show(
                    ui.ctx(),
                    view_rect,
                    Some(&sector),
                    None,
                    &universe,
                    Some(ObjectId(9)),
                    None,
                    &mut manager,
                    Tr::for_lang(crate::i18n::UiLang::En),
                )
                .rect
                .expect("preview card should render");
            });
            out.textures_delta.clear();
        }

        // Grab bottom-left corner (right inside the outer bottom-left corner of the card).
        let start_pos = Pos2::new(card_rect.left() + 10.0, card_rect.bottom() - 10.0);
        let run_events = |events: Vec<egui::Event>,
                          sim_time: &mut f64,
                          manager: &mut ModelPreviewManager|
         -> Rect {
            *sim_time += 0.05;
            let raw = egui::RawInput {
                focused: true,
                time: Some(*sim_time),
                screen_rect: Some(view_rect),
                events,
                ..Default::default()
            };
            let mut rect = Rect::NOTHING;
            let mut out = ctx.run_ui(raw, |ui| {
                rect = show(
                    ui.ctx(),
                    view_rect,
                    Some(&sector),
                    None,
                    &universe,
                    Some(ObjectId(9)),
                    None,
                    manager,
                    Tr::for_lang(crate::i18n::UiLang::En),
                )
                .rect
                .expect("preview card should render");
            });
            out.textures_delta.clear();
            rect
        };

        // Press on bottom-left corner
        run_events(
            vec![
                egui::Event::PointerMoved(start_pos),
                egui::Event::PointerButton {
                    pos: start_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut sim_time,
            &mut manager,
        );

        // Drag downward by 100 px (grows card while preserving exact aspect ratio)
        let mid_pos = Pos2::new(start_pos.x, start_pos.y + 100.0);
        run_events(
            vec![egui::Event::PointerMoved(mid_pos)],
            &mut sim_time,
            &mut manager,
        );

        let grown = manager
            .custom_size
            .expect("dragging bottom-left corner down should set custom_size");
        assert!(
            (grown.y - (def.default_vp_h + 100.0)).abs() < 1.0,
            "expected vp_h ~ {}, got {}",
            def.default_vp_h + 100.0,
            grown.y
        );
        let grown_aspect = (grown.x - CARD_H_PADDING) / grown.y;
        assert!(
            (grown_aspect - def.vp_aspect).abs() < 1e-3,
            "resized aspect {} should preserve default aspect {}",
            grown_aspect,
            def.vp_aspect
        );
        assert_eq!(
            manager.camera, initial_camera,
            "dragging bottom-left resize grip must not orbit the 3D preview camera"
        );

        // Drag further down past max -> clamps cleanly at expanded size while preserving ratio
        let far_down = Pos2::new(start_pos.x, start_pos.y + 1500.0);
        run_events(
            vec![egui::Event::PointerMoved(far_down)],
            &mut sim_time,
            &mut manager,
        );
        let at_max = manager.custom_size.expect("clamped max size");
        let expanded = def.preset_expanded_size();
        assert!((at_max.y - expanded.y).abs() < 1e-2);
        assert!((at_max.x - expanded.x).abs() < 1e-2);

        // Drag all the way back up while held -> resets cleanly to default (min) size
        let far_up = Pos2::new(start_pos.x, start_pos.y - 1000.0);
        run_events(
            vec![egui::Event::PointerMoved(far_up)],
            &mut sim_time,
            &mut manager,
        );
        // Release pointer
        run_events(
            vec![egui::Event::PointerButton {
                pos: far_up,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut sim_time,
            &mut manager,
        );
        assert!(
            manager.custom_size.is_none(),
            "shrinking back to minimum should snap custom_size back to None"
        );
        assert_eq!(
            manager.camera, initial_camera,
            "full resize drag gesture must leave camera untouched"
        );

        // Also verify grabbing the outer bottom-left corner frame border and dragging
        // diagonally down-left grows the card proportionally without orbiting.
        let outer_bl = Pos2::new(card_rect.left() + 2.0, card_rect.bottom() - 2.0);
        run_events(
            vec![
                egui::Event::PointerMoved(outer_bl),
                egui::Event::PointerButton {
                    pos: outer_bl,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut sim_time,
            &mut manager,
        );
        let diag_bl = Pos2::new(outer_bl.x - 40.0 * def.vp_aspect, outer_bl.y + 40.0);
        run_events(
            vec![egui::Event::PointerMoved(diag_bl)],
            &mut sim_time,
            &mut manager,
        );
        run_events(
            vec![egui::Event::PointerButton {
                pos: diag_bl,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut sim_time,
            &mut manager,
        );
        let diag_grown = manager
            .custom_size
            .expect("dragging outer bottom-left corner should resize card");
        assert!(
            (diag_grown.y - (def.default_vp_h + 40.0)).abs() < 1.0,
            "expected vp_h ~ {}, got {}",
            def.default_vp_h + 40.0,
            diag_grown.y
        );
        let diag_aspect = (diag_grown.x - CARD_H_PADDING) / diag_grown.y;
        assert!((diag_aspect - def.vp_aspect).abs() < 1e-3);
        assert_eq!(manager.camera, initial_camera);
    }
}

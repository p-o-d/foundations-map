use std::collections::HashMap;

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use glam::{Mat4, Vec3};
use map_domain::ids::{FactionId, ObjectId, SectorId};
use map_domain::objects::{StaticObject, StaticObjectKind};
use map_domain::universe::{Sector, Universe};
use map_domain::world::{EntityId, LiveObjectKind, World};

use crate::renderer::atlas::{
    IconId, SuperCategory, classify_live_entity, classify_static, live_kind_label,
    static_kind_label,
};
use crate::renderer::camera::{OrbitCamera, content_bounds};
use crate::renderer::gpu::{FootInstance, SceneCallback, SceneParams, StemVertex};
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
    /// True when the user clicked the Fit All button inside the 3D HUD.
    pub fit_all_clicked: bool,
}

#[derive(Default)]
pub struct SectorView3D;

/// Collect representative 3D positions for framing & sector boundary calculation:
/// all static objects plus top-level live stations (so sectors with distant
/// stations frame cleanly).
pub fn sector_frame_positions(sector: &Sector, world: Option<&World>) -> Vec<Vec3> {
    let mut pts: Vec<Vec3> = sector.static_objects.iter().map(|o| o.position).collect();
    if let Some(world) = world {
        for &eid in world.entities_in_sector(sector.id) {
            if world.parent_of(eid).is_some() {
                continue;
            }
            if matches!(world.kinds.get(&eid), Some(LiveObjectKind::Station)) {
                if let Some(&pos) = world.positions.get(&eid) {
                    pts.push(pos);
                }
            }
        }
    }
    pts
}

/// Resolve the destination sector for a gate or superhighway `StaticObject`,
/// if it matches a connection from `sector` in `universe`.
fn resolve_gate_destination(
    obj: &StaticObject,
    sector: &Sector,
    universe: &Universe,
) -> Option<(SectorId, String)> {
    // Prefer explicit "Destination" detail entry if present.
    if let Some((_, dest)) = obj
        .details
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("Destination") || k.eq_ignore_ascii_case("Target"))
    {
        let dest_lc = dest.to_lowercase();
        if let Some(sec) = universe
            .sectors
            .iter()
            .find(|s| s.name.to_lowercase() == dest_lc || dest_lc.contains(&s.name.to_lowercase()))
        {
            return Some((sec.id, sec.name.clone()));
        }
    }
    // Otherwise match against connected neighbour sector names appearing in `obj.name`.
    let obj_lc = obj.name.to_lowercase();
    for conn in universe.connections_for(sector.id) {
        let other = if conn.from == sector.id {
            conn.to
        } else {
            conn.from
        };
        if let Some(sec) = universe.sector(other) {
            if !sec.name.is_empty() && obj_lc.contains(&sec.name.to_lowercase()) {
                return Some((sec.id, sec.name.clone()));
            }
        }
    }
    None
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
    ) -> SectorViewResponse {
        let mut close_clicked = false;
        let mut fit_all_clicked = false;
        let mut jump_to_sector: Option<SectorId> = None;

        // Smooth camera damping tick
        let dt = ui.input(|i| i.unstable_dt).min(0.1);
        let time = ui.input(|i| i.time) as f32;
        if camera.tick(dt) {
            ui.ctx().request_repaint();
        } else if selected_obj.is_some() || selected_entity.is_some() {
            // Gentle ~30fps pulse for the selected-entity holo-beacon ring
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }

        let available = ui.available_rect_before_wrap();
        let header_h = 38.0;
        let header_rect =
            Rect::from_min_size(available.min, Vec2::new(available.width(), header_h));
        let view_rect = Rect::from_min_size(
            available.min + Vec2::new(0.0, header_h),
            Vec2::new(available.width(), (available.height() - header_h).max(1.0)),
        );

        // ── 1. Sleek 3D Viewport Header Bar ───────────────────────────────
        ui.painter().rect_filled(header_rect, 0.0, theme::BG_PANEL);
        ui.painter().line_segment(
            [header_rect.left_bottom(), header_rect.right_bottom()],
            Stroke::new(1.0, theme::BORDER_SUBTLE),
        );

        let header_inner = header_rect.shrink2(Vec2::new(12.0, 4.0));
        let mut header_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(header_inner)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        if header_ui
            .add(
                egui::Button::new(
                    egui::RichText::new("← Universe")
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                )
                .fill(theme::BG_WIDGET)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(6)),
            )
            .on_hover_text("Return to 2D Universe Map (Esc)")
            .clicked()
        {
            close_clicked = true;
        }

        if let Some(s) = sector {
            // Breadcrumb: Cluster › Sector
            if let Some(cid) = s.cluster_id {
                if let Some(cl) = universe.clusters.iter().find(|c| c.id == cid) {
                    if !cl.name.is_empty() && cl.name != s.name {
                        header_ui
                            .label(egui::RichText::new("›").size(13.0).color(theme::TEXT_FAINT));
                        header_ui.label(
                            egui::RichText::new(&cl.name)
                                .size(12.0)
                                .color(theme::TEXT_MUTED),
                        );
                    }
                }
            }
            header_ui.label(egui::RichText::new("›").size(13.0).color(theme::TEXT_FAINT));
            header_ui.label(
                egui::RichText::new(&s.name)
                    .size(14.0)
                    .strong()
                    .color(theme::TEXT_PRIMARY),
            );

            if let Some(fid) = s.faction {
                let f_name = crate::colors::faction_name(universe, fid);
                let f_col = crate::colors::faction_color(universe, fid);
                header_ui.add_space(4.0);
                theme::pill_badge(&mut header_ui, f_name, f_col);
            }

            // Right side of header: live sector counts + close pill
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
                    .on_hover_text("Close 3D View (Esc)")
                    .clicked()
                {
                    close_clicked = true;
                }

                if let Some(w) = world {
                    let (mut stations, mut ships) = (0usize, 0usize);
                    for &eid in w.entities_in_sector(s.id) {
                        if w.parent_of(eid).is_some() || w.wreck_entities.contains(&eid) {
                            continue;
                        }
                        match w.kinds.get(&eid) {
                            Some(LiveObjectKind::Station) => stations += 1,
                            Some(_) => ships += 1,
                            None => {}
                        }
                    }
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(format!("{stations} stations · {ships} ships"))
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                }
            });
        }

        // ── 2. Camera Interaction on 3D Canvas ────────────────────────────
        let canvas_resp = ui.allocate_rect(view_rect, Sense::click_and_drag());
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
        if canvas_resp.contains_pointer() && scroll != 0.0 {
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

        let frame_pts = sector
            .map(|s| sector_frame_positions(s, world))
            .unwrap_or_default();
        let (sector_center, sector_radius) = content_bounds(&frame_pts);

        // Sector owning faction tint for nebula & boundary hex
        let faction_tint = sector
            .and_then(|s| s.faction)
            .map(|fid| {
                let c = crate::colors::faction_color(universe, fid);
                [
                    c.r() as f32 / 255.0,
                    c.g() as f32 / 255.0,
                    c.b() as f32 / 255.0,
                ]
            })
            .unwrap_or([0.22, 0.74, 0.97]);

        // Precompute faction_id -> lowercase string once per frame
        let mut fid_to_str: HashMap<FactionId, &str> =
            HashMap::with_capacity(universe.faction_strings.len());
        for (k, v) in &universe.faction_strings {
            fid_to_str.insert(*v, k.as_str());
        }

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

        // ── 4. Build GPU Stems & Ecliptic Foot Anchors ────────────────────
        let (stems, feet) = if let Some(sec) = sector {
            build_stems_and_feet(
                sec,
                world,
                universe,
                selected_obj,
                selected_entity,
                camera.distance,
                settings,
            )
        } else {
            (Vec::new(), Vec::new())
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
                    viewport_px,
                },
            },
        );
        ui.painter().add(cb);

        // ── 5. Hit Testing (computed before overlays so hover highlights work)
        let hovered = canvas_resp.hover_pos().and_then(|pos| {
            sector.and_then(|sec| pick_target(pos, view_rect, vp, sec, world, settings))
        });

        if hovered.is_some() && !canvas_resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let mut clicked: Option<ClickedTarget> = None;
        let mut clicked_empty = false;
        if canvas_resp.double_clicked() {
            if let (Some(pos), Some(sec)) = (canvas_resp.interact_pointer_pos(), sector) {
                if let Some(ClickedTarget::Static(oid)) =
                    pick_target(pos, view_rect, vp, sec, world, settings)
                {
                    if let Some(obj) = sec.static_objects.iter().find(|o| o.id == oid) {
                        if matches!(obj.kind, StaticObjectKind::Gate | StaticObjectKind::Highway) {
                            if let Some((dest_id, _)) = resolve_gate_destination(obj, sec, universe)
                            {
                                jump_to_sector = Some(dest_id);
                            }
                        }
                    }
                }
            }
        } else if canvas_resp.clicked() {
            if let (Some(pos), Some(sec)) = (canvas_resp.interact_pointer_pos(), sector) {
                clicked = pick_target(pos, view_rect, vp, sec, world, settings);
                if clicked.is_none() {
                    clicked_empty = true;
                }
            }
        }

        // ── 6. Clipped 2D-Over-3D Tactical Overlays ───────────────────────
        let view_painter = ui.painter_at(view_rect);
        let pulse = (time * 3.5).sin() * 0.5 + 0.5;

        // Gates & Superhighways
        if settings.show_3d_gates {
            if let Some(sec) = sector {
                draw_gates_2d(
                    &view_painter,
                    view_rect,
                    vp,
                    cam_eye,
                    sector_center,
                    sec,
                    universe,
                    selected_obj,
                    hovered,
                    settings.show_3d_gate_labels,
                    pulse,
                );
            }
        }

        // Depth-sorted Stations, Ships, and Static Objects
        if let Some(sec) = sector {
            draw_icons_2d(
                &view_painter,
                view_rect,
                vp,
                cam_eye,
                cam_forward,
                sec,
                world,
                universe,
                &fid_to_str,
                selected_obj,
                selected_entity,
                hovered,
                settings,
                pulse,
            );
        }

        // Hover Tooltip Card (clamped neatly inside view_rect)
        if let (Some(target), Some(sec)) = (hovered, sector) {
            draw_hover_card(
                &view_painter,
                view_rect,
                vp,
                sec,
                world,
                universe,
                &fid_to_str,
                target,
            );
        }

        // ── 7. Bottom-Left Interactive 3D Orientation Compass ─────────────
        let compass_r = 34.0;
        let compass_center = Pos2::new(
            view_rect.left() + 18.0 + compass_r,
            view_rect.bottom() - 18.0 - compass_r,
        );
        let compass_rect = Rect::from_center_size(compass_center, Vec2::splat(compass_r * 2.0));
        let compass_resp = ui
            .allocate_rect(compass_rect, Sense::click())
            .on_hover_text("3D Orientation Compass — click to align North-Up");
        if compass_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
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
        let hud_area_rect = Rect::from_min_max(
            Pos2::new(view_rect.left() + 100.0, view_rect.bottom() - 52.0),
            Pos2::new(view_rect.right() - 14.0, view_rect.bottom() - 12.0),
        );
        if hud_area_rect.width() > 260.0 {
            let mut hud_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(hud_area_rect)
                    .layout(egui::Layout::bottom_up(egui::Align::Center)),
            );
            theme::hud_frame().show(&mut hud_ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if hud_btn(ui, "Fit", false)
                        .on_hover_text("Frame entire sector (F)")
                        .clicked()
                    {
                        fit_all_clicked = true;
                    }
                    if hud_btn(ui, "Top", false)
                        .on_hover_text("Top-down tactical view (T)")
                        .clicked()
                    {
                        camera.animate_top_down();
                    }
                    if hud_btn(ui, "Iso", false)
                        .on_hover_text("3D isometric overview")
                        .clicked()
                    {
                        camera.animate_isometric();
                    }

                    ui.separator();

                    if hud_btn(ui, "Grid", settings.show_3d_grid)
                        .on_hover_text("Toggle tactical ecliptic grid & sector hex")
                        .clicked()
                    {
                        settings.show_3d_grid = !settings.show_3d_grid;
                    }
                    if hud_btn(ui, "Stems", settings.show_3d_stems)
                        .on_hover_text("Toggle vertical 3D elevation drop-lines")
                        .clicked()
                    {
                        settings.show_3d_stems = !settings.show_3d_stems;
                    }
                    if hud_btn(ui, "Gates", settings.show_3d_gates)
                        .on_hover_text("Toggle jumpgates & superhighways")
                        .clicked()
                    {
                        settings.show_3d_gates = !settings.show_3d_gates;
                    }
                    if hud_btn(ui, "Labels", settings.show_3d_gate_labels)
                        .on_hover_text("Toggle gate destination tags")
                        .clicked()
                    {
                        settings.show_3d_gate_labels = !settings.show_3d_gate_labels;
                    }
                    if hud_btn(ui, "Stations", settings.show_3d_stations)
                        .on_hover_text("Toggle live stations")
                        .clicked()
                    {
                        settings.show_3d_stations = !settings.show_3d_stations;
                    }
                    if hud_btn(ui, "Ships", settings.show_3d_ships)
                        .on_hover_text("Toggle live ships")
                        .clicked()
                    {
                        settings.show_3d_ships = !settings.show_3d_ships;
                    }
                    if hud_btn(ui, "Wrecks", settings.show_3d_wrecks)
                        .on_hover_text("Toggle destroyed ship & station wrecks")
                        .clicked()
                    {
                        settings.show_3d_wrecks = !settings.show_3d_wrecks;
                    }
                });
            });
        }

        // Subtle controls hint (top-right inside 3D viewport)
        view_painter.text(
            Pos2::new(view_rect.right() - 12.0, view_rect.top() + 10.0),
            egui::Align2::RIGHT_TOP,
            "L-Drag Orbit · R-Drag Pan · Scroll Zoom · Dbl-Click Gate Jump",
            FontId::proportional(10.5),
            theme::with_alpha(theme::TEXT_MUTED, 165),
        );

        SectorViewResponse {
            close_clicked,
            clicked,
            clicked_empty,
            jump_to_sector,
            fit_all_clicked,
        }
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

/// Build GPU elevation drop-lines (stems from `(x,y,z)` to `(x,0,z)`) and
/// ecliptic foot discs so vertical 3D placement is immediately clear.
fn build_stems_and_feet(
    sector: &Sector,
    world: Option<&World>,
    universe: &Universe,
    selected_obj: Option<ObjectId>,
    selected_entity: Option<EntityId>,
    cam_distance: f32,
    settings: &AppSettings,
) -> (Vec<StemVertex>, Vec<FootInstance>) {
    let mut stems = Vec::new();
    let mut feet = Vec::new();
    if !settings.show_3d_stems {
        return (stems, feet);
    }

    let foot_r_major = (cam_distance * 0.0085).clamp(0.45, 7.0);
    let foot_r_minor = (cam_distance * 0.0055).clamp(0.3, 4.5);

    let push_stem = |stems: &mut Vec<StemVertex>,
                     feet: &mut Vec<FootInstance>,
                     pos: Vec3,
                     col: Color32,
                     alpha_top: f32,
                     alpha_bot: f32,
                     foot_r: f32,
                     force: bool| {
        if !force && pos.y.abs() < 0.35 {
            return;
        }
        let rgb = [
            col.r() as f32 / 255.0,
            col.g() as f32 / 255.0,
            col.b() as f32 / 255.0,
        ];
        if pos.y.abs() >= 0.15 {
            stems.push(StemVertex {
                pos: [pos.x, pos.y, pos.z],
                color: [rgb[0], rgb[1], rgb[2], alpha_top],
            });
            stems.push(StemVertex {
                pos: [pos.x, 0.0, pos.z],
                color: [rgb[0], rgb[1], rgb[2], alpha_bot],
            });
        }
        feet.push(FootInstance {
            pos: [pos.x, 0.0, pos.z],
            radius: foot_r,
            color: [rgb[0], rgb[1], rgb[2], alpha_top.max(0.45)],
        });
    };

    // Static objects (gates, highways, anomalies, resource zones)
    for obj in &sector.static_objects {
        let is_gate = matches!(obj.kind, StaticObjectKind::Gate | StaticObjectKind::Highway);
        if is_gate && !settings.show_3d_gates {
            continue;
        }
        let is_sel = selected_obj == Some(obj.id);
        let col = if is_sel {
            theme::SELECTION
        } else if matches!(obj.kind, StaticObjectKind::Highway) {
            theme::GATE_GREEN
        } else if matches!(obj.kind, StaticObjectKind::Gate) {
            theme::GATE_BLUE
        } else {
            theme::TEXT_MUTED
        };
        push_stem(
            &mut stems,
            &mut feet,
            obj.position,
            col,
            if is_sel { 0.92 } else { 0.55 },
            if is_sel { 0.50 } else { 0.18 },
            if is_sel {
                foot_r_major * 1.4
            } else {
                foot_r_major
            },
            is_sel,
        );
    }

    // Live entities
    if let Some(world) = world {
        for &eid in world.entities_in_sector(sector.id) {
            if world.parent_of(eid).is_some() {
                continue;
            }
            let Some(&pos) = world.positions.get(&eid) else {
                continue;
            };
            let Some(kind) = world.kinds.get(&eid) else {
                continue;
            };
            let is_wreck = world.wreck_entities.contains(&eid);
            if is_wreck && !settings.show_3d_wrecks {
                continue;
            }
            let is_station = matches!(kind, LiveObjectKind::Station);
            if is_station && !settings.show_3d_stations {
                continue;
            }
            if !is_station && !settings.show_3d_ships {
                continue;
            }
            let is_sel = selected_entity == Some(eid);
            let col = if is_sel {
                theme::SELECTION
            } else {
                world
                    .factions
                    .get(&eid)
                    .copied()
                    .map(|f| crate::colors::faction_color(universe, f))
                    .unwrap_or(theme::TEXT_MUTED)
            };
            let (a_top, a_bot, fr) = if is_sel {
                (0.95, 0.55, foot_r_major * 1.5)
            } else if is_station {
                (0.55, 0.20, foot_r_major)
            } else if matches!(
                kind,
                LiveObjectKind::ShipExtraLarge | LiveObjectKind::ShipLarge
            ) {
                (0.42, 0.14, foot_r_minor * 1.1)
            } else {
                (0.24, 0.08, foot_r_minor * 0.8)
            };
            push_stem(&mut stems, &mut feet, pos, col, a_top, a_bot, fr, is_sel);
        }
    }

    (stems, feet)
}

struct ProjectedIcon {
    screen: Pos2,
    cam_depth: f32,
    icon: IconId,
    color: Color32,
    selected: bool,
    hovered: bool,
    wreck: bool,
}

#[allow(clippy::too_many_arguments)]
fn draw_icons_2d(
    painter: &egui::Painter,
    view_rect: Rect,
    vp: Mat4,
    cam_eye: Vec3,
    cam_forward: Vec3,
    sector: &Sector,
    world: Option<&World>,
    universe: &Universe,
    fid_to_str: &HashMap<FactionId, &str>,
    selected_obj: Option<ObjectId>,
    selected_entity: Option<EntityId>,
    hovered: Option<ClickedTarget>,
    settings: &AppSettings,
    pulse: f32,
) {
    let mut items: Vec<ProjectedIcon> = Vec::with_capacity(256);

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
        items.push(ProjectedIcon {
            screen,
            cam_depth,
            icon,
            color,
            selected: selected_obj == Some(obj.id),
            hovered: hovered == Some(ClickedTarget::Static(obj.id)),
            wreck: false,
        });
    }

    // Live entities (top-level only)
    if let Some(world) = world {
        for &eid in world.entities_in_sector(sector.id) {
            if world.parent_of(eid).is_some() {
                continue;
            }
            let Some(&pos) = world.positions.get(&eid) else {
                continue;
            };
            let Some(kind) = world.kinds.get(&eid).cloned() else {
                continue;
            };
            let wreck = world.wreck_entities.contains(&eid);
            if wreck && !settings.show_3d_wrecks {
                continue;
            }
            let is_station = matches!(kind, LiveObjectKind::Station);
            if is_station && !settings.show_3d_stations {
                continue;
            }
            if !is_station && !settings.show_3d_ships {
                continue;
            }
            let Some(screen) = project_point(vp, view_rect, pos, 1.35) else {
                continue;
            };
            let cam_depth = (pos - cam_eye).dot(cam_forward);
            let macro_name = world.names.get(&eid).map(String::as_str).unwrap_or("");
            let owner_str = world
                .factions
                .get(&eid)
                .and_then(|f| fid_to_str.get(f).copied());
            let icon = classify_live_entity(world, eid, kind, macro_name, owner_str);
            let color = world
                .factions
                .get(&eid)
                .copied()
                .map(|f| crate::colors::faction_color(universe, f))
                .unwrap_or(theme::TEXT_MUTED);
            items.push(ProjectedIcon {
                screen,
                cam_depth,
                icon,
                color,
                selected: selected_entity == Some(eid),
                hovered: hovered == Some(ClickedTarget::Entity(eid)),
                wreck,
            });
        }
    }

    // Depth sort: far → near, stations above small ships at similar depth,
    // hovered above normal, and selected ALWAYS on top.
    items.sort_by(|a, b| {
        let rank = |it: &ProjectedIcon| -> u8 {
            if it.selected {
                3
            } else if it.hovered {
                2
            } else if it.icon.super_category() == SuperCategory::Station {
                1
            } else {
                0
            }
        };
        rank(a).cmp(&rank(b)).then_with(|| {
            b.cam_depth
                .partial_cmp(&a.cam_depth)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    });

    for item in &items {
        let (half, stroke) = if item.selected {
            (icons::HALF_SELECTED, icons::STROKE_SELECTED)
        } else if item.hovered {
            (icons::HALF_NORMAL + 1.5, icons::STROKE_NORMAL + 0.3)
        } else {
            (icons::HALF_NORMAL, icons::STROKE_NORMAL)
        };

        let frame_color = if item.selected {
            icons::SELECTION_COLOR
        } else if item.hovered {
            theme::lerp_color(item.color, Color32::WHITE, 0.35)
        } else {
            item.color
        };

        if item.selected {
            icons::draw_selection_reticle(
                painter,
                item.screen,
                half,
                icons::SELECTION_COLOR,
                pulse,
            );
        } else if item.hovered {
            icons::draw_hover_ring(painter, item.screen, half, frame_color);
        }

        match item.icon.super_category() {
            SuperCategory::Station => {
                icons::draw_station_frame(painter, item.screen, half, stroke, frame_color);
            }
            SuperCategory::Ship => {}
            SuperCategory::Static => {
                icons::draw_static_frame(painter, item.screen, half, stroke, item.selected);
            }
        }
        icons::draw_glyph(
            painter,
            item.icon,
            item.screen,
            half,
            frame_color,
            item.wreck,
        );
    }
}

fn pick_target(
    ptr: Pos2,
    rect: Rect,
    vp: Mat4,
    sector: &Sector,
    world: Option<&World>,
    settings: &AppSettings,
) -> Option<ClickedTarget> {
    let mut best: Option<(f32, ClickedTarget)> = None;

    let consider = |sp: Pos2, target: ClickedTarget, best: &mut Option<(f32, ClickedTarget)>| {
        let d = sp.distance(ptr);
        if d < 22.0 && best.as_ref().map_or(true, |(b, _)| d < *b) {
            *best = Some((d, target));
        }
    };

    for obj in &sector.static_objects {
        let is_gate = matches!(obj.kind, StaticObjectKind::Gate | StaticObjectKind::Highway);
        if is_gate && !settings.show_3d_gates {
            continue;
        }
        if let Some(sp) = project_point(vp, rect, obj.position, 1.2) {
            consider(sp, ClickedTarget::Static(obj.id), &mut best);
        }
    }
    if let Some(world) = world {
        for &eid in world.entities_in_sector(sector.id) {
            if world.parent_of(eid).is_some() {
                continue;
            }
            let Some(&pos) = world.positions.get(&eid) else {
                continue;
            };
            let Some(kind) = world.kinds.get(&eid) else {
                continue;
            };
            let is_wreck = world.wreck_entities.contains(&eid);
            if is_wreck && !settings.show_3d_wrecks {
                continue;
            }
            let is_station = matches!(kind, LiveObjectKind::Station);
            if is_station && !settings.show_3d_stations {
                continue;
            }
            if !is_station && !settings.show_3d_ships {
                continue;
            }
            if let Some(sp) = project_point(vp, rect, pos, 1.2) {
                consider(sp, ClickedTarget::Entity(eid), &mut best);
            }
        }
    }
    best.map(|(_, t)| t)
}

/// Sleek bottom-left 3D orientation compass widget rotating in sync with `camera`.
fn draw_orientation_compass(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    camera: &OrbitCamera,
    hovered: bool,
) {
    // Glass circular backing
    painter.circle_filled(center, radius, theme::with_alpha(theme::BG_PANEL, 224));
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
    let arm = radius * 0.66;

    struct AxisArm {
        label: &'static str,
        dir: Vec3,
        color: Color32,
        major: bool,
    }
    let arms = [
        AxisArm {
            label: "N",
            dir: Vec3::Z,
            color: theme::ACCENT,
            major: true,
        },
        AxisArm {
            label: "S",
            dir: -Vec3::Z,
            color: theme::TEXT_FAINT,
            major: false,
        },
        AxisArm {
            label: "E",
            dir: Vec3::X,
            color: Color32::from_rgb(248, 128, 128),
            major: true,
        },
        AxisArm {
            label: "W",
            dir: -Vec3::X,
            color: theme::TEXT_FAINT,
            major: false,
        },
        AxisArm {
            label: "U",
            dir: Vec3::Y,
            color: theme::SUCCESS_GREEN,
            major: true,
        },
        AxisArm {
            label: "D",
            dir: -Vec3::Y,
            color: theme::TEXT_FAINT,
            major: false,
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

    for (a, offset, depth) in projected {
        let end = center + offset;
        let alpha = if depth < 0.0 { 245 } else { 125 };
        let col = theme::with_alpha(a.color, alpha);
        painter.line_segment(
            [center, end],
            Stroke::new(if a.major { 1.7 } else { 1.0 }, col),
        );
        if a.major {
            painter.circle_filled(end, 2.5, col);
            let lbl_pos = center + offset * 1.24;
            painter.text(
                lbl_pos,
                egui::Align2::CENTER_CENTER,
                a.label,
                FontId::monospace(9.5),
                col,
            );
        }
    }
    painter.circle_filled(center, 2.2, theme::TEXT_SECONDARY);
}

#[allow(clippy::too_many_arguments)]
fn draw_hover_card(
    painter: &egui::Painter,
    view_rect: Rect,
    vp: Mat4,
    sector: &Sector,
    world: Option<&World>,
    universe: &Universe,
    fid_to_str: &HashMap<FactionId, &str>,
    target: ClickedTarget,
) {
    let mut lines: Vec<(String, Color32, bool)> = Vec::new();
    let anchor_pos: Option<Pos2> = match target {
        ClickedTarget::Static(obj_id) => {
            if let Some(obj) = sector.static_objects.iter().find(|o| o.id == obj_id) {
                lines.push((obj.name.clone(), theme::TEXT_PRIMARY, true));
                let kind_str = static_kind_label(&obj.kind);
                let elev = format!(" · Y {:+.1} km", obj.position.y);
                lines.push((format!("{kind_str}{elev}"), theme::TEXT_SECONDARY, false));
                if matches!(obj.kind, StaticObjectKind::Gate | StaticObjectKind::Highway) {
                    if let Some((_, dest_name)) = resolve_gate_destination(obj, sector, universe) {
                        lines.push((
                            format!("→ {dest_name} (Double-click to jump)"),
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
                let name = crate::colors::resolve_entity_label_without_code(world, universe, eid);
                if !name.is_empty() {
                    lines.push((name, theme::TEXT_PRIMARY, true));
                }
                let code_part = world.codes.get(&eid).cloned().unwrap_or_default();
                let kind_part = world
                    .kinds
                    .get(&eid)
                    .map(|k| {
                        let macro_name = world.names.get(&eid).map(String::as_str).unwrap_or("");
                        let owner_str = world
                            .factions
                            .get(&eid)
                            .and_then(|f| fid_to_str.get(f).copied());
                        let icon =
                            classify_live_entity(world, eid, k.clone(), macro_name, owner_str);
                        if matches!(k, LiveObjectKind::Station) {
                            icon.role_label()
                        } else {
                            live_kind_label(k)
                        }
                    })
                    .unwrap_or("Object");
                let wreck_tag = if world.wreck_entities.contains(&eid) {
                    " · WRECK"
                } else {
                    ""
                };
                let sub = if code_part.is_empty() {
                    format!("{kind_part}{wreck_tag}")
                } else {
                    format!("{code_part} · {kind_part}{wreck_tag}")
                };
                lines.push((
                    sub,
                    if world.wreck_entities.contains(&eid) {
                        theme::DANGER_RED
                    } else {
                        theme::TEXT_SECONDARY
                    },
                    false,
                ));

                if let Some(&fid) = world.factions.get(&eid) {
                    let f_name = crate::colors::faction_name(universe, fid);
                    let f_color = crate::colors::faction_color(universe, fid);
                    let alt = world
                        .positions
                        .get(&eid)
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
                        parts.push(format!("{trades} trade offers"));
                    }
                    if docked > 0 {
                        parts.push(format!("{docked} docked"));
                    }
                    lines.push((parts.join(" · "), theme::TEXT_MUTED, false));
                }

                world
                    .positions
                    .get(&eid)
                    .copied()
                    .and_then(|p| project_point(vp, view_rect, p, 1.3))
            } else {
                None
            }
        }
    };

    let Some(anchor) = anchor_pos else {
        return;
    };
    if lines.is_empty() {
        return;
    }

    let pad_x = 10.0;
    let pad_y = 7.0;
    let line_h = 15.5;
    let max_w = lines
        .iter()
        .map(|(t, _, bold)| {
            let font = FontId::proportional(if *bold { 12.0 } else { 11.0 });
            painter
                .layout_no_wrap(t.clone(), font, Color32::WHITE)
                .rect
                .width()
        })
        .fold(0.0_f32, f32::max);
    let card_w = max_w + pad_x * 2.0;
    let card_h = pad_y * 2.0 + line_h * lines.len() as f32;

    // Prefer top-right of anchor, clamped neatly inside view_rect.
    let mut x = anchor.x + 14.0;
    let mut y = anchor.y - card_h - 10.0;
    if x + card_w > view_rect.right() - 8.0 {
        x = (anchor.x - card_w - 14.0).max(view_rect.left() + 8.0);
    }
    if y < view_rect.top() + 8.0 {
        y = (anchor.y + 14.0).min(view_rect.bottom() - card_h - 8.0);
    }
    let card_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(card_w, card_h));

    // Drop shadow + glass card surface
    painter.rect_filled(
        card_rect.translate(Vec2::new(0.0, 3.0)),
        CornerRadius::same(7),
        Color32::from_rgba_unmultiplied(0, 0, 0, 110),
    );
    painter.rect_filled(
        card_rect,
        CornerRadius::same(7),
        theme::with_alpha(theme::BG_PANEL, 242),
    );
    painter.rect_stroke(
        card_rect,
        CornerRadius::same(7),
        Stroke::new(1.0, theme::BORDER_STRONG),
        egui::StrokeKind::Inside,
    );

    for (i, (text, color, bold)) in lines.iter().enumerate() {
        let font = FontId::proportional(if *bold { 12.0 } else { 11.0 });
        let p = card_rect.min + Vec2::new(pad_x, pad_y + i as f32 * line_h);
        painter.text(p, egui::Align2::LEFT_TOP, text, font, *color);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_gates_2d(
    painter: &egui::Painter,
    view_rect: Rect,
    vp: Mat4,
    cam_eye: Vec3,
    content_center: Vec3,
    sector: &Sector,
    universe: &Universe,
    selected_obj: Option<ObjectId>,
    hovered: Option<ClickedTarget>,
    show_labels: bool,
    pulse: f32,
) {
    let fov_factor = 2.0 * 30.0_f32.to_radians().tan();

    const RING_PX: f32 = 9.5;
    const ARROW_PX: f32 = 16.5;
    const SEGMENTS: usize = 32;

    for obj in &sector.static_objects {
        if !matches!(obj.kind, StaticObjectKind::Gate | StaticObjectKind::Highway) {
            continue;
        }

        let mut dir = content_center - obj.position;
        dir.y = 0.0;
        if dir.length() < 0.001 {
            dir = Vec3::Z;
        } else {
            dir = dir.normalize();
        }

        let is_superhighway = matches!(obj.kind, StaticObjectKind::Highway);
        let is_entry = is_superhighway
            && obj
                .details
                .iter()
                .any(|(k, v)| k == "Direction" && v == "Outbound");
        let is_selected = selected_obj == Some(obj.id);
        let is_hovered = hovered == Some(ClickedTarget::Static(obj.id));

        let (ring_col, arrow_col) = if is_selected {
            (theme::SELECTION, theme::SELECTION)
        } else if is_superhighway {
            let c = if is_hovered {
                theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.35)
            } else {
                theme::GATE_GREEN
            };
            (c, c)
        } else {
            let c = if is_hovered {
                theme::lerp_color(theme::GATE_BLUE, Color32::WHITE, 0.35)
            } else {
                theme::GATE_BLUE
            };
            (c, theme::lerp_color(c, theme::ACCENT, 0.45))
        };

        let dist = (obj.position - cam_eye).length().max(1.0);
        let world_per_px = dist * fov_factor / view_rect.height().max(1.0);
        let ring_px = if is_selected { RING_PX + 2.5 } else { RING_PX };
        let radius = ring_px * world_per_px;
        let arrow_len = ARROW_PX * world_per_px;

        let axis_side = dir.cross(Vec3::Y).normalize_or_zero();
        let axis_up = Vec3::Y;

        let mut pts = Vec::with_capacity(SEGMENTS);
        let mut all_ok = true;
        for i in 0..SEGMENTS {
            let t = (i as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
            let p = obj.position + radius * (t.cos() * axis_side + t.sin() * axis_up);
            match project_point(vp, view_rect, p, 2.0) {
                Some(sp) => pts.push(sp),
                None => {
                    all_ok = false;
                    break;
                }
            }
        }
        if !all_ok {
            continue;
        }

        let Some(s_center) = project_point(vp, view_rect, obj.position, 2.0) else {
            continue;
        };

        if is_selected {
            icons::draw_selection_reticle(
                painter,
                s_center,
                ring_px + 2.0,
                theme::SELECTION,
                pulse,
            );
        } else if is_hovered {
            icons::draw_hover_ring(painter, s_center, ring_px + 1.5, ring_col);
        }

        // Single closed PathShape with subtle luminous portal interior fill
        painter.add(egui::Shape::Path(egui::epaint::PathShape {
            points: pts,
            closed: true,
            fill: theme::with_alpha(ring_col, if is_selected { 55 } else { 32 }),
            stroke: egui::epaint::PathStroke::new(
                if is_selected { 2.2 } else { 1.7 },
                theme::with_alpha(ring_col, 240),
            ),
        }));

        let arrow_stroke = Stroke::new(if is_selected { 2.0 } else { 1.5 }, arrow_col);
        if is_superhighway {
            let outer = obj.position - dir * arrow_len;
            if let Some(s_outer) = project_point(vp, view_rect, outer, 2.0) {
                painter.line_segment([s_center, s_outer], arrow_stroke);
                if is_entry {
                    draw_arrowhead(painter, s_outer, s_center, arrow_col);
                } else {
                    draw_arrowhead(painter, s_center, s_outer, arrow_col);
                }
            }
        } else {
            let tip_inward = obj.position + dir * arrow_len;
            let tip_outward = obj.position - dir * arrow_len;
            if let Some(s_inward) = project_point(vp, view_rect, tip_inward, 2.0) {
                painter.line_segment([s_center, s_inward], arrow_stroke);
                draw_arrowhead(painter, s_inward, s_center, arrow_col);
            }
            if let Some(s_outward) = project_point(vp, view_rect, tip_outward, 2.0) {
                painter.line_segment([s_center, s_outward], arrow_stroke);
                draw_arrowhead(painter, s_outward, s_center, arrow_col);
            }
        }

        // Subtle persistent destination tag pill near the gate
        if show_labels {
            let label = resolve_gate_destination(obj, sector, universe)
                .map(|(_, name)| {
                    if is_superhighway {
                        format!("⇒ {name}")
                    } else {
                        format!("→ {name}")
                    }
                })
                .unwrap_or_else(|| obj.name.clone());
            if !label.is_empty() && view_rect.contains(s_center) {
                let font = FontId::proportional(10.0);
                let galley = painter.layout_no_wrap(label, font, ring_col);
                let sz = galley.rect.size() + Vec2::new(10.0, 4.0);
                let tag_pos = Pos2::new(s_center.x - sz.x * 0.5, s_center.y + ring_px + 6.0);
                let tag_rect = Rect::from_min_size(tag_pos, sz);
                painter.rect_filled(
                    tag_rect,
                    CornerRadius::same(4),
                    theme::with_alpha(theme::BG_VOID, 200),
                );
                painter.rect_stroke(
                    tag_rect,
                    CornerRadius::same(4),
                    Stroke::new(0.8, theme::with_alpha(ring_col, 110)),
                    egui::StrokeKind::Inside,
                );
                painter.galley(tag_rect.min + Vec2::new(5.0, 2.0), galley, ring_col);
            }
        }
    }
}

fn draw_arrowhead(painter: &egui::Painter, tip: Pos2, tail: Pos2, color: Color32) {
    let dir = (tip - tail).normalized();
    let perp = Vec2::new(-dir.y, dir.x);
    painter.add(egui::Shape::convex_polygon(
        vec![
            tip,
            tip - dir * 7.5 + perp * 3.6,
            tip - dir * 7.5 - perp * 3.6,
        ],
        color,
        Stroke::NONE,
    ));
}

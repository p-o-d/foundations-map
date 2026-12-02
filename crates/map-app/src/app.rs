use std::sync::mpsc;

use egui::{Margin, Stroke};
use map_domain::filter::MapFilterMode;
use map_domain::ids::SectorId;
use map_domain::universe::Universe;
use map_domain::view::ViewMode;
use map_domain::world::{SnapshotMeta, World};

use crate::SnapshotMessage;
use crate::renderer::camera::OrbitCamera;
use crate::theme;
use crate::ui::{
    map_view::MapView,
    sector_panel::SectorPanel,
    sector_view::{ClickedTarget, SectorView3D, sector_frame_positions},
    top_bar::{SearchTarget, TopBar},
};

pub struct App {
    pub universe: Universe,
    pub view_mode: ViewMode,
    pub filter_mode: MapFilterMode,
    pub camera: OrbitCamera,
    pub snapshot: Option<(SnapshotMeta, World)>,
    pub snapshot_error: Option<String>,
    pub snapshot_loading: bool,
    pub snapshot_tx: mpsc::Sender<SnapshotMessage>,
    pub snapshot_rx: mpsc::Receiver<SnapshotMessage>,
    pub settings: crate::settings::AppSettings,
    top_bar: TopBar,
    map_view: MapView,
    sector_panel: SectorPanel,
    sector_view: SectorView3D,
    /// Keeps the save-dir watcher alive; dropping it would stop the watcher.
    _save_watcher: Option<map_io::save_watcher::RecommendedWatcher>,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        universe: Universe,
        snapshot_tx: mpsc::Sender<SnapshotMessage>,
        snapshot_rx: mpsc::Receiver<SnapshotMessage>,
        save_watcher: Option<map_io::save_watcher::RecommendedWatcher>,
    ) -> Self {
        crate::theme::apply(&cc.egui_ctx);

        if let Some(rs) = &cc.wgpu_render_state {
            let scene = crate::renderer::gpu::GpuScene::new(&rs.device, rs.target_format);
            rs.renderer.write().callback_resources.insert(scene);
        }

        let settings = crate::settings::load(cc.storage);
        eprintln!("[map] Loaded settings: locale={}", settings.locale);

        let mut app = Self {
            universe,
            view_mode: ViewMode::initial(),
            filter_mode: MapFilterMode::Normal,
            camera: OrbitCamera::default(),
            snapshot: None,
            snapshot_error: None,
            snapshot_loading: true,
            snapshot_tx,
            snapshot_rx,
            settings,
            top_bar: TopBar::default(),
            map_view: MapView::default(),
            sector_panel: SectorPanel::default(),
            #[allow(clippy::default_constructed_unit_structs)]
            sector_view: SectorView3D::default(),
            _save_watcher: save_watcher,
        };

        if app.settings.locale != 44
            && let Some(game_dir) = map_io::game_path::detect()
        {
            app.reload_galaxy(app.settings.locale, &game_dir);
        }

        app
    }

    pub fn reload_galaxy(&mut self, locale: u32, game_dir: &std::path::Path) {
        eprintln!("[map] Reloading universe with locale {}", locale);
        match map_io::xml_parser::parse_galaxy_from_game(game_dir, locale) {
            Ok(universe) => {
                self.universe = universe;
                self.settings.locale = locale;
                self.snapshot = None;
                self.snapshot_error = None;
                self.snapshot_loading = true;
                self.map_view.request_fit();
                crate::spawn_save_parse(
                    self.snapshot_tx.clone(),
                    self.universe.sector_macros.clone(),
                    self.universe.zone_positions.clone(),
                    self.universe.faction_strings.clone(),
                    (self.universe.faction_strings.len() as u32) + 1,
                );
            }
            Err(e) => {
                eprintln!("[map] Locale switch failed (parse error): {:?}", e);
                self.snapshot_error = Some(format!("Locale reload failed: {e:?}"));
            }
        }
    }

    fn trigger_refresh(&mut self) {
        if self.snapshot_loading {
            return;
        }
        self.snapshot_loading = true;
        self.snapshot_error = None;
        crate::spawn_save_parse(
            self.snapshot_tx.clone(),
            self.universe.sector_macros.clone(),
            self.universe.zone_positions.clone(),
            self.universe.faction_strings.clone(),
            (self.universe.faction_strings.len() as u32) + 1,
        );
    }

    /// Resolve the player's current sector from `SnapshotMeta.player_location_name`.
    fn player_sector_id(&self) -> Option<SectorId> {
        let loc = self
            .snapshot
            .as_ref()
            .map(|(m, _)| m.player_location_name.as_str())
            .filter(|s| !s.is_empty())?;
        find_player_sector_id(loc, &self.universe)
    }

    /// Collect framing points for `sector_id` (static objects + live stations).
    fn framing_points(&self, sector_id: SectorId) -> Vec<glam::Vec3> {
        let world = self.snapshot.as_ref().map(|(_, w)| w);
        self.universe
            .sector(sector_id)
            .map(|s| sector_frame_positions(s, world))
            .unwrap_or_default()
    }

    /// Open `sector_id` in 3D view and frame all its contents immediately.
    fn enter_sector_3d(&mut self, sector_id: SectorId) {
        let pts = self.framing_points(sector_id);
        self.camera.fit_all(&pts);
        self.view_mode = ViewMode::UniverseMap {
            selected: Some(sector_id),
        }
        .open_sector_3d();
    }

    /// Execute a global omni-search result selection.
    fn handle_search_target(&mut self, target: SearchTarget) {
        match target {
            SearchTarget::Sector(sid) => {
                self.view_mode = ViewMode::UniverseMap {
                    selected: Some(sid),
                };
                self.map_view.focus_sector(sid);
            }
            SearchTarget::StaticObject { sector, obj } => {
                self.enter_sector_3d(sector);
                self.view_mode = self.view_mode.clone().select_object(obj);
                if let Some(pos) = self
                    .universe
                    .sector(sector)
                    .and_then(|s| s.static_objects.iter().find(|o| o.id == obj))
                    .map(|o| o.position)
                {
                    self.camera.animate_focus_on(pos);
                }
            }
            SearchTarget::LiveEntity { sector, entity } => {
                self.enter_sector_3d(sector);
                self.view_mode = self.view_mode.clone().select_entity(entity);
                if let Some((_, world)) = &self.snapshot
                    && let Some(&pos) = world.positions.get(&entity)
                {
                    self.camera.animate_focus_on(pos);
                }
            }
        }
    }
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        crate::settings::save(storage, &self.settings);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        #[cfg(feature = "profiling")]
        puffin::GlobalProfiler::lock().new_frame();
        #[cfg(feature = "profiling")]
        puffin::profile_scope!("App::ui");

        // Drain any pending save-parse results.
        while let Ok(msg) = self.snapshot_rx.try_recv() {
            match msg {
                SnapshotMessage::Loading => {
                    self.snapshot_loading = true;
                    self.snapshot_error = None;
                    ui.ctx().request_repaint();
                }
                SnapshotMessage::Loaded {
                    meta,
                    world,
                    faction_overrides,
                } => {
                    crate::apply_faction_overrides(&mut self.universe, &faction_overrides);
                    self.universe.apply_gate_overrides(&world.gate_states);
                    self.snapshot = Some((meta, world));
                    self.snapshot_error = None;
                    self.snapshot_loading = false;
                    ui.ctx().request_repaint();
                }
                SnapshotMessage::None => {
                    eprintln!("[map] No save file found.");
                    self.snapshot_loading = false;
                }
                SnapshotMessage::Error(e) => {
                    eprintln!("[map] Save parse error: {}", e);
                    self.snapshot_error = Some(e);
                    self.snapshot_loading = false;
                    ui.ctx().request_repaint();
                }
            }
        }

        // Precompute map filter matches once per frame (used by both TopBar count & MapView).
        let in_3d = matches!(self.view_mode, ViewMode::SectorView { .. });
        let world_ref = self.snapshot.as_ref().map(|(_, w)| w);
        let active_filter = (!in_3d && self.filter_mode != MapFilterMode::Normal).then(|| {
            map_domain::filter::matched_sectors(self.filter_mode, &self.universe, world_ref)
        });
        let filter_match_count = active_filter.as_ref().map(|m| m.len());
        let player_sector = self.player_sector_id();

        // ── 1. Top Command Bar (44px, crisp bottom hairline) ──────────────
        let mut top_resp = crate::ui::top_bar::TopBarResponse::default();
        egui::Panel::top("top_bar")
            .exact_size(44.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(Margin::symmetric(12, 6))
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE)),
            )
            .show_inside(ui, |ui| {
                let meta = self.snapshot.as_ref().map(|(m, _)| m);
                let world = self.snapshot.as_ref().map(|(_, w)| w);
                let has_selected_sector = self.view_mode.selected_sector().is_some();
                top_resp = self.top_bar.show(
                    ui,
                    &self.universe,
                    world,
                    meta,
                    self.snapshot_error.as_deref(),
                    self.snapshot_loading,
                    in_3d,
                    has_selected_sector,
                    self.filter_mode,
                    filter_match_count,
                    &mut self.settings,
                );
            });

        if top_resp.switch_to_2d_clicked && in_3d {
            self.view_mode = self.view_mode.clone().close_sector_3d();
        }
        if top_resp.switch_to_3d_clicked
            && !in_3d
            && let Some(sid) = self.view_mode.selected_sector()
        {
            self.enter_sector_3d(sid);
        }
        if let Some(mode) = top_resp.filter_changed_to {
            self.filter_mode = mode;
        }
        if top_resp.refresh_clicked {
            self.trigger_refresh();
        }
        if let Some(new_locale) = top_resp.locale_changed_to
            && let Some(game_dir) = map_io::game_path::detect()
        {
            self.reload_galaxy(new_locale, &game_dir);
        }
        let search_just_selected = top_resp.search_selected.is_some();
        if let Some(target) = top_resp.search_selected {
            self.handle_search_target(target);
        }
        if top_resp.locate_player_clicked
            && let Some(psid) = player_sector
        {
            self.view_mode = ViewMode::UniverseMap {
                selected: Some(psid),
            };
            self.map_view.focus_sector(psid);
        }

        // ── 2. Global Keyboard Shortcuts ──────────────────────────────────
        let typing = ui.ctx().egui_wants_keyboard_input();
        let ctrl_f = ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F));
        let slash = !typing && ui.input(|i| i.key_pressed(egui::Key::Slash) && !i.modifiers.shift);
        let question = !typing
            && ui.input(|i| {
                i.key_pressed(egui::Key::Questionmark)
                    || (i.modifiers.shift && i.key_pressed(egui::Key::Slash))
            });

        if ctrl_f || slash {
            self.top_bar.focus_search_next_frame = true;
            self.top_bar.settings_open = false;
            self.top_bar.shortcuts_open = false;
        } else if question {
            self.top_bar.shortcuts_open = !self.top_bar.shortcuts_open;
            self.top_bar.settings_open = false;
        }

        if !typing {
            // Escape cascade (if not already consumed by TopBar popovers/search)
            if !top_resp.consumed_escape && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                match &self.view_mode {
                    ViewMode::SectorView {
                        sector,
                        selected_obj,
                        selected_entity,
                    } if selected_obj.is_some() || selected_entity.is_some() => {
                        let pts = self.framing_points(*sector);
                        self.camera.animate_fit_all(&pts, false);
                        self.view_mode = self.view_mode.clone().deselect_all_in_sector();
                    }
                    ViewMode::SectorView { .. } => {
                        self.view_mode = self.view_mode.clone().close_sector_3d();
                    }
                    ViewMode::UniverseMap { selected: Some(_) } => {
                        self.view_mode = self.view_mode.clone().deselect_sector();
                    }
                    _ => {}
                }
            }

            // Refresh (R or F5)
            if ui.input(|i| i.key_pressed(egui::Key::R) || i.key_pressed(egui::Key::F5)) {
                self.trigger_refresh();
            }

            // Fit view (F or 0)
            if ui.input(|i| {
                (!i.modifiers.command && i.key_pressed(egui::Key::F))
                    || i.key_pressed(egui::Key::Num0)
            }) {
                match self.view_mode {
                    ViewMode::SectorView { sector, .. } => {
                        let pts = self.framing_points(sector);
                        self.camera.animate_fit_all(&pts, true);
                    }
                    ViewMode::UniverseMap { .. } => {
                        self.map_view.request_fit();
                    }
                }
            }

            // 3D Top-Down preset (T)
            if matches!(self.view_mode, ViewMode::SectorView { .. })
                && ui.input(|i| i.key_pressed(egui::Key::T))
            {
                self.camera.animate_top_down();
            }

            // Enter opens 3D sector view when a sector is selected in 2D
            // (guarded so pressing Enter inside omni-search doesn't double-fire into 3D).
            if !search_just_selected
                && let ViewMode::UniverseMap {
                    selected: Some(sid),
                } = self.view_mode
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
            {
                self.enter_sector_3d(sid);
            }

            // Zoom shortcuts (+ / = and -)
            if ui.input(|i| i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)) {
                if matches!(self.view_mode, ViewMode::SectorView { .. }) {
                    self.camera.zoom(2.0);
                } else {
                    self.map_view.zoom_by(1.25);
                }
            }
            if ui.input(|i| i.key_pressed(egui::Key::Minus)) {
                if matches!(self.view_mode, ViewMode::SectorView { .. }) {
                    self.camera.zoom(-2.0);
                } else {
                    self.map_view.zoom_by(1.0 / 1.25);
                }
            }

            // Quick filter hotkeys 1–6 in 2D Universe Map mode
            if matches!(self.view_mode, ViewMode::UniverseMap { .. }) {
                let modes = MapFilterMode::all();
                let keys = [
                    egui::Key::Num1,
                    egui::Key::Num2,
                    egui::Key::Num3,
                    egui::Key::Num4,
                    egui::Key::Num5,
                    egui::Key::Num6,
                ];
                for (k, &mode) in keys.iter().zip(modes.iter()) {
                    if ui.input(|i| i.key_pressed(*k)) {
                        self.filter_mode = mode;
                    }
                }
            }
        }

        // Keep snapshot age fresh without burning CPU; animate spinner quickly while loading.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(30));
        if self.snapshot_loading {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(120));
        }

        // ── 3. Right Inspector Panel (shown whenever a sector is selected) ─
        if self.view_mode.selected_sector().is_some() {
            let mut panel_action_open_3d = false;
            let mut panel_action_back_map = false;
            let mut panel_action_deselect_sec = false;
            let mut panel_action_clear_sel = false;
            let mut panel_action_obj = None;
            let mut panel_action_entity = None;
            let mut panel_action_back_parent = false;
            let mut panel_action_jump_sector = None;

            let default_panel_w = (ui.available_width() * 0.36).clamp(260.0, 340.0);
            egui::Panel::right("sector_panel")
                .default_size(default_panel_w)
                .size_range(260.0..=560.0)
                .resizable(true)
                .frame(
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                        .inner_margin(Margin::symmetric(12, 8)),
                )
                .show_inside(ui, |ui| {
                    let selected = self.view_mode.selected_sector();
                    let sector = selected.and_then(|id| self.universe.sector(id));
                    let resp = self.sector_panel.show(
                        ui,
                        sector,
                        &self.universe,
                        &self.view_mode,
                        self.snapshot.as_ref().map(|(_, w)| w),
                    );
                    panel_action_open_3d = resp.open_3d_clicked;
                    panel_action_back_map = resp.back_to_map_clicked;
                    panel_action_deselect_sec = resp.deselect_sector_clicked;
                    panel_action_clear_sel = resp.clear_selection_clicked;
                    panel_action_obj = resp.object_clicked;
                    panel_action_entity = resp.entity_clicked;
                    panel_action_back_parent = resp.back_to_parent_clicked;
                    panel_action_jump_sector = resp.jump_to_sector;
                });

            if panel_action_open_3d && let Some(sid) = self.view_mode.selected_sector() {
                self.enter_sector_3d(sid);
            }
            if panel_action_back_map {
                self.view_mode = self.view_mode.clone().close_sector_3d();
            }
            if panel_action_deselect_sec {
                self.view_mode = self.view_mode.clone().deselect_sector();
            }
            if panel_action_clear_sel {
                if let ViewMode::SectorView { sector, .. } = self.view_mode {
                    let pts = self.framing_points(sector);
                    self.camera.animate_fit_all(&pts, false);
                }
                self.view_mode = self.view_mode.clone().deselect_all_in_sector();
            }
            if let Some(obj_id) = panel_action_obj {
                self.view_mode = self.view_mode.clone().select_object(obj_id);
                if let ViewMode::SectorView { sector, .. } = &self.view_mode
                    && let Some(pos) = self
                        .universe
                        .sector(*sector)
                        .and_then(|s| s.static_objects.iter().find(|o| o.id == obj_id))
                        .map(|o| o.position)
                {
                    self.camera.animate_focus_on(pos);
                }
            }
            if let Some(eid) = panel_action_entity {
                self.view_mode = self.view_mode.clone().select_entity(eid);
                if let Some((_, world)) = &self.snapshot
                    && let Some(&pos) = world.positions.get(&eid)
                {
                    self.camera.animate_focus_on(pos);
                }
            }
            if panel_action_back_parent
                && let (Some(eid), Some((_, world))) =
                    (self.view_mode.selected_entity(), self.snapshot.as_ref())
                && let Some(parent) = world.parent_of(eid)
            {
                self.view_mode = self.view_mode.clone().select_entity(parent);
                if let Some(&pos) = world.positions.get(&parent) {
                    self.camera.animate_focus_on(pos);
                }
            }
            if let Some(dest_sid) = panel_action_jump_sector {
                self.view_mode = ViewMode::UniverseMap {
                    selected: Some(dest_sid),
                };
                self.map_view.focus_sector(dest_sid);
            }
        }

        // ── 4. Central Viewport (2D Universe Map OR 3D Sector Holotable) ──
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG_VOID))
            .show_inside(ui, |ui| {
                let selected = self.view_mode.selected_sector();

                match self.view_mode.clone() {
                    ViewMode::SectorView { sector, .. } => {
                        #[cfg(feature = "profiling")]
                        puffin::profile_scope!("sector_view_3d");
                        let sec = self.universe.sector(sector);
                        let sv_resp = self.sector_view.show(
                            ui,
                            sec,
                            &mut self.camera,
                            self.view_mode.selected_object(),
                            self.view_mode.selected_entity(),
                            self.snapshot.as_ref().map(|(_, w)| w),
                            &self.universe,
                            &mut self.settings,
                        );
                        if sv_resp.close_clicked {
                            self.view_mode = self.view_mode.clone().close_sector_3d();
                        } else if let Some(dest_sid) = sv_resp.jump_to_sector {
                            self.enter_sector_3d(dest_sid);
                        } else if sv_resp.fit_all_clicked {
                            let pts = self.framing_points(sector);
                            self.camera.animate_fit_all(&pts, true);
                        } else {
                            match sv_resp.clicked {
                                Some(ClickedTarget::Static(obj_id)) => {
                                    self.view_mode = self.view_mode.clone().select_object(obj_id);
                                    if let Some(pos) = self
                                        .universe
                                        .sector(sector)
                                        .and_then(|s| {
                                            s.static_objects.iter().find(|o| o.id == obj_id)
                                        })
                                        .map(|obj| obj.position)
                                    {
                                        self.camera.animate_focus_on(pos);
                                    }
                                }
                                Some(ClickedTarget::Entity(eid)) => {
                                    self.view_mode = self.view_mode.clone().select_entity(eid);
                                    if let Some((_, world)) = &self.snapshot
                                        && let Some(&pos) = world.positions.get(&eid)
                                    {
                                        self.camera.animate_focus_on(pos);
                                    }
                                }
                                None => {}
                            }
                            if sv_resp.clicked_empty && !top_resp.dismissed_popover {
                                // Non-destructive deselect: keep camera orbit angle intact!
                                self.view_mode = self.view_mode.clone().deselect_all_in_sector();
                            }
                        }
                    }
                    ViewMode::UniverseMap { .. } => {
                        #[cfg(feature = "profiling")]
                        puffin::profile_scope!("map_view_2d");
                        let world = self.snapshot.as_ref().map(|(_, w)| w);
                        let mvr = self.map_view.show(
                            ui,
                            &self.universe,
                            world,
                            selected,
                            player_sector,
                            self.filter_mode,
                            active_filter.as_ref(),
                            &self.settings,
                        );
                        if mvr.clear_filter_clicked {
                            self.filter_mode = MapFilterMode::Normal;
                        }
                        if let Some(sector_id) = mvr.double_clicked_sector {
                            self.enter_sector_3d(sector_id);
                        } else if let Some(sector_id) = mvr.clicked_sector {
                            self.view_mode = self.view_mode.clone().select_sector(sector_id);
                        } else if mvr.clicked_empty && !top_resp.dismissed_popover {
                            self.view_mode = self.view_mode.clone().deselect_sector();
                        }
                    }
                }
            });
    }
}

/// Resolve a raw `SnapshotMeta.player_location_name` (which is typically an X4
/// translation reference like `"{20004,310011}"`) against `universe.translations`
/// and match it to a `SectorId`.
pub(crate) fn find_player_sector_id(raw_loc: &str, universe: &Universe) -> Option<SectorId> {
    if raw_loc.trim().is_empty() {
        return None;
    }
    let resolved = crate::colors::resolve_location_name(raw_loc, universe);
    let loc_lc = resolved.to_lowercase();
    universe
        .sectors
        .iter()
        .find(|s| s.name.to_lowercase() == loc_lc)
        .or_else(|| {
            universe
                .sectors
                .iter()
                .find(|s| !s.name.is_empty() && loc_lc.contains(&s.name.to_lowercase()))
        })
        .map(|s| s.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_domain::universe::Sector;

    #[test]
    fn find_player_sector_id_resolves_translation_ref() {
        let mut u = Universe::default();
        u.translations
            .insert((20004, 310011), "Heretic's End".into());
        u.sectors.push(Sector {
            id: SectorId(31),
            name: "Heretic's End".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        assert_eq!(
            find_player_sector_id("{20004,310011}", &u),
            Some(SectorId(31))
        );
        assert_eq!(
            find_player_sector_id("Heretic's End", &u),
            Some(SectorId(31))
        );
        assert_eq!(find_player_sector_id("", &u), None);
    }
}

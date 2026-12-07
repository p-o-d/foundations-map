use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};

use egui::{CornerRadius, Margin, Stroke, Vec2};
use map_domain::filter::{FilterHit, MapFilterMode, TradeHeatmap, TradeHeatmapQuery};
use map_domain::ids::SectorId;
use map_domain::universe::Universe;
use map_domain::view::ViewMode;
use map_domain::world::{SnapshotMeta, World};
use map_io::game_path::{self, ResolvedPath};

use crate::folder_picker::{self, FolderTarget};
use crate::i18n::{Tr, UiLang};
use crate::model_preview::{ModelPreviewManager, PreviewConfig};
use crate::renderer::camera::OrbitCamera;
use crate::settings::AppSettings;
use crate::theme;
use crate::ui::{
    map_view::MapView,
    sector_panel::SectorPanel,
    sector_view::{ClickedTarget, SectorView3D, sector_frame_positions},
    top_bar::{SearchTarget, TopBar},
};
use crate::{GameLoadError, SnapshotMessage, WatcherParseState};

/// Structured snapshot/reload error so UI language switches immediately
/// re-translate localized reload errors while preserving raw I/O errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    Raw(String),
    LocaleReloadFailed(GameLoadError),
}

impl SnapshotError {
    pub fn format(&self, tr: Tr) -> String {
        match self {
            Self::Raw(msg) => msg.clone(),
            Self::LocaleReloadFailed(err) => tr.fmt1(tr.err_locale_reload_failed, err.format(tr)),
        }
    }
}

pub struct App {
    pub universe: Universe,
    pub view_mode: ViewMode,
    pub filter_mode: MapFilterMode,
    pub camera: OrbitCamera,
    pub snapshot: Option<(SnapshotMeta, World)>,
    pub snapshot_error: Option<SnapshotError>,
    pub snapshot_loading: bool,
    pub snapshot_generation: u64,
    pub snapshot_revision: u64,
    pub galaxy_revision: u64,
    pub snapshot_tx: mpsc::Sender<SnapshotMessage>,
    pub snapshot_rx: mpsc::Receiver<SnapshotMessage>,
    pub settings: AppSettings,
    last_saved_settings: AppSettings,
    active_game_dir: Option<ResolvedPath>,
    active_save_dir: Option<ResolvedPath>,
    game_load_error: Option<GameLoadError>,
    setup_game_input: String,
    setup_save_input: String,
    setup_validation_cache: SetupValidationCache,
    save_banner_dismissed: bool,
    mod_warning_dismissed: bool,
    mod_warning_cache: ModWarningBannerCache,
    /// Last normalized `(sorted_patch_ids, galaxy_macro)` profile we reloaded
    /// the static `Universe` for, preventing infinite reload loops.
    applied_mod_profile: Option<(Vec<String>, Option<String>)>,
    /// Cached `filter::matched_sectors` keyed by `(filter_mode, snapshot_revision)`.
    filter_cache_key: Option<(MapFilterMode, u64)>,
    cached_filter_matches: HashMap<SectorId, Vec<FilterHit>>,
    /// Active ware profitability heat map overlay (mutually exclusive with non-Normal `filter_mode`).
    active_trade_heatmap: Option<TradeHeatmapQuery>,
    /// Cached `TradeHeatmap` keyed by `(query, snapshot_revision, galaxy_revision)`.
    trade_heatmap_cache_key: Option<(TradeHeatmapQuery, u64, u64)>,
    cached_trade_heatmap: Option<TradeHeatmap>,
    /// Cached `player_sector_id` keyed by `(snapshot_revision, galaxy_revision)`.
    player_sector_cache: PlayerSectorCache,
    /// Tracks whether `GpuScene` / `PreviewGpuScene` offscreen render targets
    /// were active on the previous frame so we only acquire a renderer write
    /// lock once on the active -> inactive transition.
    sector_targets_live: bool,
    preview_targets_live: bool,
    folder_picker_rx: Option<(FolderTarget, mpsc::Receiver<Option<PathBuf>>)>,
    top_bar: TopBar,
    map_view: MapView,
    sector_panel: SectorPanel,
    sector_view: SectorView3D,
    model_preview: ModelPreviewManager,
    /// Handle to the egui context so background save parses & the save watcher
    /// can wake unfocused windows immediately on new autosaves.
    egui_ctx: egui::Context,
    /// Shared parse context read by the background watcher thread.
    watcher_state: Arc<Mutex<WatcherParseState>>,
    /// Keeps the save-dir watcher alive; dropping it stops monitoring.
    save_watcher: Option<map_io::save_watcher::RecommendedWatcher>,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        universe: Universe,
        settings: AppSettings,
        active_game_dir: Option<ResolvedPath>,
        active_save_dir: Option<ResolvedPath>,
        game_load_error: Option<GameLoadError>,
        initial_loading: bool,
        initial_generation: u64,
        snapshot_tx: mpsc::Sender<SnapshotMessage>,
        snapshot_rx: mpsc::Receiver<SnapshotMessage>,
        watcher_state: Arc<Mutex<WatcherParseState>>,
        save_watcher: Option<map_io::save_watcher::RecommendedWatcher>,
    ) -> Self {
        let initial_ui_locale = settings.effective_ui_locale(settings.locale);
        crate::theme::apply_with_locale(&cc.egui_ctx, initial_ui_locale);

        // Populate the shared watcher state with egui_ctx immediately so background
        // autosave watcher events can wake an unfocused window without delay.
        match watcher_state.lock() {
            Ok(mut guard) => guard.egui_ctx = Some(cc.egui_ctx.clone()),
            Err(poisoned) => poisoned.into_inner().egui_ctx = Some(cc.egui_ctx.clone()),
        }

        if let Some(rs) = &cc.wgpu_render_state {
            let msaa_samples =
                crate::renderer::gpu::GpuScene::choose_msaa_samples(&rs.adapter, rs.target_format);
            let scene = crate::renderer::gpu::GpuScene::new_with_samples(
                &rs.device,
                rs.target_format,
                msaa_samples,
            );
            let preview_scene = crate::renderer::preview_gpu::PreviewGpuScene::new_with_samples(
                &rs.device,
                rs.target_format,
                msaa_samples,
            );
            let mut renderer = rs.renderer.write();
            renderer.callback_resources.insert(scene);
            renderer.callback_resources.insert(preview_scene);
        }

        let initial_preview_config = active_game_dir.as_ref().map(|resolved| PreviewConfig {
            game_dir: resolved.path.clone(),
            profile_dir: game_path::detect_profile_dir(
                active_save_dir.as_ref().map(|r| r.path.as_path()),
            ),
            active_extensions: None,
        });
        let model_preview =
            ModelPreviewManager::new(Some(cc.egui_ctx.clone()), initial_preview_config);

        let setup_game_input = active_game_dir
            .as_ref()
            .map(|r| r.path.to_string_lossy().into_owned())
            .or_else(|| {
                settings
                    .game_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        let setup_save_input = active_save_dir
            .as_ref()
            .map(|r| r.path.to_string_lossy().into_owned())
            .or_else(|| {
                settings
                    .save_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
            })
            .unwrap_or_default();

        let last_saved_settings = settings.clone();
        let mut top_bar = TopBar::default();
        top_bar.sync_path_drafts(
            active_game_dir
                .as_ref()
                .map(|r| r.path.as_path())
                .or(settings.game_dir.as_deref()),
            active_save_dir
                .as_ref()
                .map(|r| r.path.as_path())
                .or(settings.save_dir.as_deref()),
        );

        Self {
            universe,
            view_mode: ViewMode::initial(),
            filter_mode: MapFilterMode::Normal,
            camera: OrbitCamera::default(),
            snapshot: None,
            snapshot_error: None,
            snapshot_loading: initial_loading,
            snapshot_generation: initial_generation,
            snapshot_revision: 1,
            galaxy_revision: 1,
            snapshot_tx,
            snapshot_rx,
            settings,
            last_saved_settings,
            active_game_dir,
            active_save_dir,
            game_load_error,
            setup_game_input,
            setup_save_input,
            setup_validation_cache: SetupValidationCache::default(),
            save_banner_dismissed: false,
            mod_warning_dismissed: false,
            mod_warning_cache: ModWarningBannerCache::default(),
            applied_mod_profile: None,
            filter_cache_key: None,
            cached_filter_matches: HashMap::new(),
            active_trade_heatmap: None,
            trade_heatmap_cache_key: None,
            cached_trade_heatmap: None,
            player_sector_cache: PlayerSectorCache::default(),
            sector_targets_live: false,
            preview_targets_live: false,
            folder_picker_rx: None,
            top_bar,
            map_view: MapView::default(),
            sector_panel: SectorPanel::default(),
            #[allow(clippy::default_constructed_unit_structs)]
            sector_view: SectorView3D::default(),
            model_preview,
            egui_ctx: cc.egui_ctx.clone(),
            watcher_state,
            save_watcher,
        }
    }

    fn sync_watcher_state(&self) {
        let next = WatcherParseState::from_universe(
            &self.universe,
            self.snapshot_generation,
            Some(self.egui_ctx.clone()),
        );
        match self.watcher_state.lock() {
            Ok(mut guard) => *guard = next,
            Err(poisoned) => *poisoned.into_inner() = next,
        }
    }

    fn bump_generation(&mut self) -> u64 {
        self.snapshot_generation = self.snapshot_generation.wrapping_add(1).max(1);
        self.sync_watcher_state();
        self.snapshot_generation
    }

    fn bump_data_revision(&mut self) {
        self.snapshot_revision = self.snapshot_revision.wrapping_add(1).max(1);
        self.filter_cache_key = None;
    }

    fn bump_galaxy_revision(&mut self) {
        self.galaxy_revision = self.galaxy_revision.wrapping_add(1).max(1);
    }

    fn current_profile_dir(&self) -> Option<PathBuf> {
        game_path::detect_profile_dir(self.active_save_dir.as_ref().map(|r| r.path.as_path()))
    }

    fn current_preview_config(&self) -> Option<PreviewConfig> {
        let game_dir = self.active_game_dir.as_ref()?.path.clone();
        let profile_dir = self.current_profile_dir();
        let active_extensions = self
            .applied_mod_profile
            .as_ref()
            .map(|(exts, _)| exts.clone())
            .filter(|v| !v.is_empty());
        Some(PreviewConfig {
            game_dir,
            profile_dir,
            active_extensions,
        })
    }

    /// Validate that `self.view_mode` still points to an existing sector, static
    /// object, and live entity after a galaxy or save reload.
    fn validate_view_mode(&mut self) {
        let Some(sid) = self.view_mode.selected_sector() else {
            return;
        };
        let Some(sec) = self.universe.sector(sid) else {
            self.view_mode = ViewMode::initial();
            return;
        };
        if let ViewMode::SectorView {
            selected_obj,
            selected_entity,
            ..
        } = self.view_mode.clone()
        {
            if let Some(oid) = selected_obj
                && !sec.static_objects.iter().any(|o| o.id == oid)
            {
                self.view_mode = self.view_mode.clone().deselect_object();
            }
            if let Some(eid) = selected_entity
                && let Some((_, world)) = &self.snapshot
                && !world.names.contains_key(&eid)
            {
                self.view_mode = self.view_mode.clone().deselect_all_in_sector();
            }
        }
    }

    /// If `meta` specifies save patches or a `galaxy_macro` that differ from
    /// the currently loaded `self.universe` (and we haven't already reloaded
    /// for this exact profile), reload the static `Universe` with matching
    /// `GalaxyLoadOptions` and re-spawn the save parse once.
    fn maybe_reload_universe_for_save(&mut self, meta: &SnapshotMeta) -> bool {
        let Some(key) =
            save_mod_profile_reload_key(&self.universe, meta, self.applied_mod_profile.as_ref())
        else {
            return false;
        };
        let Some(game_dir) = self.active_game_dir.as_ref().map(|r| r.path.clone()) else {
            return false;
        };
        let ordered_patches: Vec<String> = meta
            .patches
            .iter()
            .map(|p| p.extension_id.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let galaxy_macro = key.1.clone();
        // Record attempted profile key BEFORE reload so we never loop even if
        // an extension is missing on disk or parsing fails.
        self.applied_mod_profile = Some(key);

        let profile_dir = self.current_profile_dir();
        eprintln!(
            "[map] Save specifies different mod profile (patches={}, galaxy={:?}) — reloading static universe",
            ordered_patches.len(),
            galaxy_macro
        );
        let (universe, err) = crate::load_universe_from_dir_with_options(
            &game_dir,
            self.settings.locale,
            profile_dir.as_deref(),
            (!ordered_patches.is_empty()).then_some(ordered_patches.as_slice()),
            galaxy_macro.as_deref(),
        );
        if universe.sectors.is_empty() {
            if let Some(e) = err {
                eprintln!(
                    "[map] Save-driven universe reload failed (keeping previous): {}",
                    e.format(Tr::for_lang(UiLang::En))
                );
            }
            return false;
        }

        self.universe = universe;
        self.game_load_error = None;
        self.mod_warning_dismissed = false;
        self.validate_view_mode();
        self.map_view.invalidate_universe_caches();
        self.bump_galaxy_revision();
        self.bump_data_revision();
        let generation = self.bump_generation();
        self.model_preview.set_config(self.current_preview_config());
        self.model_preview.invalidate_config();

        if let Some(ref save_res) = self.active_save_dir {
            self.snapshot_loading = true;
            crate::spawn_save_parse(
                self.snapshot_tx.clone(),
                generation,
                Some(save_res.path.clone()),
                self.universe.sector_macros.clone(),
                self.universe.zone_positions.clone(),
                self.universe.faction_strings.clone(),
                crate::next_faction_id(&self.universe),
                Some(self.egui_ctx.clone()),
            );
            true
        } else {
            false
        }
    }

    fn sync_all_path_drafts(&mut self) {
        let g = self
            .active_game_dir
            .as_ref()
            .map(|r| r.path.as_path())
            .or(self.settings.game_dir.as_deref());
        let s = self
            .active_save_dir
            .as_ref()
            .map(|r| r.path.as_path())
            .or(self.settings.save_dir.as_deref());
        self.setup_game_input = g
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.setup_save_input = s
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.setup_validation_cache.invalidate();
        self.top_bar.sync_path_drafts(g, s);
    }

    fn persist_settings_if_changed(&mut self) {
        if self.settings != self.last_saved_settings {
            if let Err(e) = crate::settings::save_to_disk(&self.settings) {
                eprintln!("[map] Failed to persist settings: {e}");
            } else {
                self.last_saved_settings = self.settings.clone();
            }
        }
    }

    fn restart_save_watcher(&mut self) {
        self.save_watcher = None;
        self.sync_watcher_state();
        if self.universe.sectors.is_empty() {
            return;
        }
        let Some(ref save_res) = self.active_save_dir else {
            return;
        };
        self.save_watcher = crate::start_save_watcher(
            &save_res.path,
            self.snapshot_tx.clone(),
            Arc::clone(&self.watcher_state),
        );
    }

    fn open_folder_picker(&mut self, target: FolderTarget, tr: Tr) {
        if self.folder_picker_rx.is_some() {
            return;
        }
        let (title, initial) = match target {
            FolderTarget::GameDir => (
                tr.picker_title_game_dir,
                self.active_game_dir
                    .as_ref()
                    .map(|r| r.path.clone())
                    .or_else(|| {
                        let p = PathBuf::from(self.setup_game_input.trim());
                        p.is_dir().then_some(p)
                    }),
            ),
            FolderTarget::SaveDir => (
                tr.picker_title_save_dir,
                self.active_save_dir
                    .as_ref()
                    .map(|r| r.path.clone())
                    .or_else(|| {
                        let p = PathBuf::from(self.setup_save_input.trim());
                        p.is_dir().then_some(p)
                    })
                    .or_else(dirs::document_dir),
            ),
        };
        let rx = folder_picker::spawn_pick_folder(title, initial);
        self.folder_picker_rx = Some((target, rx));
    }

    fn apply_game_dir(&mut self, manual_dir: Option<PathBuf>) {
        self.settings.game_dir = manual_dir.clone();
        self.active_game_dir = game_path::detect_game_dir(self.settings.game_dir.as_deref());
        self.applied_mod_profile = None;
        self.mod_warning_dismissed = false;
        match self.active_game_dir.clone() {
            Some(resolved) => {
                // Resolve save dir first so its sibling profile_dir is passed into galaxy load.
                self.active_save_dir =
                    game_path::detect_save_dir(self.settings.save_dir.as_deref());
                let profile_dir = self.current_profile_dir();
                let (universe, err) = crate::load_universe_from_dir_with_options(
                    &resolved.path,
                    self.settings.locale,
                    profile_dir.as_deref(),
                    None,
                    None,
                );
                self.universe = universe;
                self.game_load_error = err;
                self.view_mode = ViewMode::initial();
                self.snapshot = None;
                self.snapshot_error = None;
                self.map_view.invalidate_universe_caches();
                self.bump_galaxy_revision();
                self.bump_data_revision();
                let generation = self.bump_generation();
                self.restart_save_watcher();
                if !self.universe.sectors.is_empty() && self.active_save_dir.is_some() {
                    self.snapshot_loading = true;
                    crate::spawn_save_parse(
                        self.snapshot_tx.clone(),
                        generation,
                        self.active_save_dir.as_ref().map(|r| r.path.clone()),
                        self.universe.sector_macros.clone(),
                        self.universe.zone_positions.clone(),
                        self.universe.faction_strings.clone(),
                        crate::next_faction_id(&self.universe),
                        Some(self.egui_ctx.clone()),
                    );
                } else {
                    self.snapshot_loading = false;
                }
            }
            None => {
                self.universe = Universe::default();
                self.view_mode = ViewMode::initial();
                self.snapshot = None;
                self.snapshot_loading = false;
                self.save_watcher = None;
                self.map_view.invalidate_universe_caches();
                self.bump_galaxy_revision();
                self.bump_data_revision();
                self.bump_generation();
                self.game_load_error = manual_dir.map(GameLoadError::SelectedDirMissingArchives);
            }
        }
        self.model_preview.set_config(self.current_preview_config());
        self.model_preview.invalidate_config();
        self.sync_all_path_drafts();
        self.persist_settings_if_changed();
    }

    fn apply_save_dir(&mut self, manual_dir: Option<PathBuf>) {
        let normalized = manual_dir.and_then(|p| game_path::resolve_save_dir(&p).or(Some(p)));
        self.settings.save_dir = normalized;
        self.active_save_dir = game_path::detect_save_dir(self.settings.save_dir.as_deref());
        self.save_banner_dismissed = false;
        self.mod_warning_dismissed = false;
        self.applied_mod_profile = None;
        self.snapshot = None;
        self.snapshot_error = None;
        self.bump_data_revision();
        let generation = self.bump_generation();
        self.model_preview.set_config(self.current_preview_config());
        self.model_preview.invalidate_config();
        self.restart_save_watcher();
        if !self.universe.sectors.is_empty() && self.active_save_dir.is_some() {
            self.snapshot_loading = true;
            crate::spawn_save_parse(
                self.snapshot_tx.clone(),
                generation,
                self.active_save_dir.as_ref().map(|r| r.path.clone()),
                self.universe.sector_macros.clone(),
                self.universe.zone_positions.clone(),
                self.universe.faction_strings.clone(),
                crate::next_faction_id(&self.universe),
                Some(self.egui_ctx.clone()),
            );
        } else {
            self.snapshot_loading = false;
        }
        self.sync_all_path_drafts();
        self.persist_settings_if_changed();
    }

    pub fn reload_galaxy(&mut self, locale: u32, game_dir: &std::path::Path) {
        eprintln!("[map] Reloading universe with locale {}", locale);
        let profile_dir = self.current_profile_dir();
        let active_exts = self
            .applied_mod_profile
            .as_ref()
            .map(|(exts, _)| exts.as_slice())
            .filter(|s| !s.is_empty());
        let galaxy_macro = self
            .applied_mod_profile
            .as_ref()
            .and_then(|(_, gm)| gm.as_deref());
        let (universe, err) = crate::load_universe_from_dir_with_options(
            game_dir,
            locale,
            profile_dir.as_deref(),
            active_exts,
            galaxy_macro,
        );
        if let Some(load_err) = err {
            eprintln!(
                "[map] Locale switch failed (parse error): {}",
                load_err.format(Tr::for_lang(UiLang::En))
            );
            self.snapshot_error = Some(SnapshotError::LocaleReloadFailed(load_err));
            return;
        }
        self.universe = universe;
        self.settings.locale = locale;
        self.game_load_error = None;
        self.snapshot = None;
        self.snapshot_error = None;
        self.mod_warning_dismissed = false;
        self.validate_view_mode();
        self.map_view.invalidate_universe_caches();
        self.bump_galaxy_revision();
        self.bump_data_revision();
        let generation = self.bump_generation();
        self.restart_save_watcher();
        if self.active_save_dir.is_some() {
            self.snapshot_loading = true;
            crate::spawn_save_parse(
                self.snapshot_tx.clone(),
                generation,
                self.active_save_dir.as_ref().map(|r| r.path.clone()),
                self.universe.sector_macros.clone(),
                self.universe.zone_positions.clone(),
                self.universe.faction_strings.clone(),
                crate::next_faction_id(&self.universe),
                Some(self.egui_ctx.clone()),
            );
        } else {
            self.snapshot_loading = false;
        }
        self.persist_settings_if_changed();
    }

    fn trigger_refresh(&mut self) {
        if self.snapshot_loading || self.universe.sectors.is_empty() {
            return;
        }
        // Re-check auto-detection if no save dir was previously found
        if self.active_save_dir.is_none() {
            self.active_save_dir = game_path::detect_save_dir(self.settings.save_dir.as_deref());
            self.restart_save_watcher();
            self.sync_all_path_drafts();
        }
        let Some(ref save_res) = self.active_save_dir else {
            return;
        };
        let generation = self.snapshot_generation;
        self.snapshot_loading = true;
        self.snapshot_error = None;
        crate::spawn_save_parse(
            self.snapshot_tx.clone(),
            generation,
            Some(save_res.path.clone()),
            self.universe.sector_macros.clone(),
            self.universe.zone_positions.clone(),
            self.universe.faction_strings.clone(),
            crate::next_faction_id(&self.universe),
            Some(self.egui_ctx.clone()),
        );
    }

    /// Guided onboarding / recovery card shown in the central viewport when no
    /// valid X4 Foundations installation directory has been found yet.
    fn show_missing_game_setup(&mut self, ui: &mut egui::Ui, tr: Tr) {
        self.setup_validation_cache
            .ensure(&self.setup_game_input, &self.setup_save_input);
        let picker_busy = self.folder_picker_rx.is_some();
        let avail = ui.available_size();
        let card_w = 540.0_f32.min((avail.x - 40.0).max(320.0));

        ui.vertical_centered(|ui| {
            let top_pad = ((avail.y - 380.0) * 0.42).clamp(24.0, 140.0);
            ui.add_space(top_pad);

            ui.allocate_ui_with_layout(
                Vec2::new(card_w, 0.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(22))
                        .show(ui, |ui| {
                            ui.set_width(card_w - 44.0);

                            // Header with unified Dual-Facet Hex emblem
                            ui.horizontal(|ui| {
                                crate::ui::top_bar::draw_brand_emblem(ui);
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(tr.setup_title)
                                        .size(16.5)
                                        .strong()
                                        .color(theme::TEXT_PRIMARY),
                                );
                            });
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new(tr.setup_description)
                                    .size(12.0)
                                    .color(theme::TEXT_SECONDARY),
                            );

                            if let Some(ref err) = self.game_load_error {
                                ui.add_space(10.0);
                                egui::Frame::new()
                                    .fill(theme::with_alpha(theme::DANGER_RED, 22))
                                    .stroke(Stroke::new(
                                        1.0,
                                        theme::with_alpha(theme::DANGER_RED, 110),
                                    ))
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.label(
                                            egui::RichText::new(err.format(tr))
                                                .size(11.5)
                                                .color(theme::DANGER_RED),
                                        );
                                    });
                            }

                            ui.add_space(14.0);
                            theme::section_label(ui, tr.setup_game_dir_section);
                            ui.add_space(4.0);

                            let game_nonempty = self.setup_validation_cache.result.game_nonempty;
                            let game_valid = self.setup_validation_cache.result.game_valid;

                            ui.horizontal(|ui| {
                                let edit_w = (ui.available_width() - 84.0).max(160.0);
                                let game_edit = ui.add_sized(
                                    [edit_w, 28.0],
                                    egui::TextEdit::singleline(&mut self.setup_game_input)
                                        .hint_text(tr.setup_game_dir_hint)
                                        .font(egui::TextStyle::Monospace),
                                );
                                if game_edit.changed() {
                                    self.setup_validation_cache.invalidate();
                                }
                                if ui
                                    .add_enabled(
                                        !picker_busy,
                                        egui::Button::new(
                                            egui::RichText::new(tr.setup_browse).size(12.0),
                                        )
                                        .min_size(Vec2::new(76.0, 28.0)),
                                    )
                                    .clicked()
                                {
                                    self.open_folder_picker(FolderTarget::GameDir, tr);
                                }
                            });
                            ui.add_space(3.0);
                            if game_valid {
                                ui.label(
                                    egui::RichText::new(tr.setup_game_dir_valid)
                                        .size(11.0)
                                        .color(theme::SUCCESS_GREEN),
                                );
                            } else if game_nonempty {
                                ui.label(
                                    egui::RichText::new(tr.setup_game_dir_invalid)
                                        .size(11.0)
                                        .color(theme::WARN_AMBER),
                                );
                            }

                            ui.add_space(12.0);
                            theme::section_label(ui, tr.setup_save_dir_section);
                            ui.add_space(4.0);

                            let save_nonempty = self.setup_validation_cache.result.save_nonempty;
                            let save_dir_exists =
                                self.setup_validation_cache.result.save_dir_exists;

                            ui.horizontal(|ui| {
                                let edit_w = (ui.available_width() - 84.0).max(160.0);
                                let save_edit = ui.add_sized(
                                    [edit_w, 28.0],
                                    egui::TextEdit::singleline(&mut self.setup_save_input)
                                        .hint_text(tr.setup_save_dir_hint)
                                        .font(egui::TextStyle::Monospace),
                                );
                                if save_edit.changed() {
                                    self.setup_validation_cache.invalidate();
                                }
                                if ui
                                    .add_enabled(
                                        !picker_busy,
                                        egui::Button::new(
                                            egui::RichText::new(tr.setup_browse).size(12.0),
                                        )
                                        .min_size(Vec2::new(76.0, 28.0)),
                                    )
                                    .clicked()
                                {
                                    self.open_folder_picker(FolderTarget::SaveDir, tr);
                                }
                            });
                            ui.add_space(3.0);
                            if let Some(ref found_fname) =
                                self.setup_validation_cache.result.save_found_filename
                            {
                                ui.label(
                                    egui::RichText::new(tr.fmt1(tr.setup_save_found, found_fname))
                                        .size(11.0)
                                        .color(theme::SUCCESS_GREEN),
                                );
                            } else if save_nonempty && !save_dir_exists {
                                ui.label(
                                    egui::RichText::new(tr.setup_folder_not_exist)
                                        .size(11.0)
                                        .color(theme::WARN_AMBER),
                                );
                            } else {
                                ui.label(
                                    egui::RichText::new(tr.setup_save_optional_hint)
                                        .size(11.0)
                                        .color(theme::TEXT_MUTED),
                                );
                            }

                            ui.add_space(16.0);
                            ui.separator();
                            ui.add_space(10.0);

                            ui.horizontal(|ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(tr.setup_retry_autodetect)
                                                .size(12.0),
                                        )
                                        .min_size(Vec2::new(0.0, 30.0)),
                                    )
                                    .clicked()
                                {
                                    self.apply_game_dir(None);
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let load_btn = ui.add_enabled(
                                            game_valid,
                                            egui::Button::new(
                                                egui::RichText::new(tr.setup_load_universe)
                                                    .size(12.5)
                                                    .strong()
                                                    .color(if game_valid {
                                                        theme::BG_VOID
                                                    } else {
                                                        theme::TEXT_MUTED
                                                    }),
                                            )
                                            .fill(if game_valid {
                                                theme::ACCENT
                                            } else {
                                                theme::BG_WIDGET
                                            })
                                            .corner_radius(CornerRadius::same(6))
                                            .min_size(Vec2::new(124.0, 30.0)),
                                        );
                                        if load_btn.clicked() {
                                            let game_path_buf =
                                                PathBuf::from(self.setup_game_input.trim());
                                            let chosen_save =
                                                (!self.setup_save_input.trim().is_empty()).then(
                                                    || PathBuf::from(self.setup_save_input.trim()),
                                                );
                                            if chosen_save.is_some() {
                                                self.settings.save_dir =
                                                    chosen_save.and_then(|p| {
                                                        game_path::resolve_save_dir(&p).or(Some(p))
                                                    });
                                            }
                                            self.apply_game_dir(Some(game_path_buf));
                                        }
                                    },
                                );
                            });

                            if let Some(cfg) = crate::settings::settings_file_path() {
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(
                                        tr.fmt1(tr.setup_settings_saved_to, cfg.display()),
                                    )
                                    .size(10.5)
                                    .monospace()
                                    .color(theme::TEXT_FAINT),
                                );
                            }
                        });
                },
            );
        });
    }

    /// Resolve the player's current sector from `SnapshotMeta.player_location_name`,
    /// cached by `(snapshot_revision, galaxy_revision)`.
    fn player_sector_id(&mut self) -> Option<SectorId> {
        self.player_sector_cache.get_or_compute(
            self.snapshot_revision,
            self.galaxy_revision,
            self.snapshot.as_ref(),
            &self.universe,
        )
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
            SearchTarget::TradeHeatmap { ware_id, direction } => {
                self.active_trade_heatmap = Some(TradeHeatmapQuery { ware_id, direction });
                self.filter_mode = MapFilterMode::Normal;
                if matches!(self.view_mode, ViewMode::SectorView { .. }) {
                    self.view_mode = self.view_mode.clone().close_sector_3d();
                }
            }
        }
    }
}

impl eframe::App for App {
    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.persist_settings_if_changed();
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(feature = "profiling")]
        puffin::GlobalProfiler::lock().new_frame();
        #[cfg(feature = "profiling")]
        puffin::profile_scope!("App::ui");

        // Poll native OS folder picker result without blocking the UI thread.
        if let Some((target, rx)) = &self.folder_picker_rx {
            match rx.try_recv() {
                Ok(picked) => {
                    let target = *target;
                    self.folder_picker_rx = None;
                    if let Some(path) = picked {
                        if self.universe.sectors.is_empty() && !self.top_bar.settings_open {
                            // Guided setup screen: populate the field so user sees live validation
                            let s = path.to_string_lossy().into_owned();
                            match target {
                                FolderTarget::GameDir => self.setup_game_input = s,
                                FolderTarget::SaveDir => self.setup_save_input = s,
                            }
                            self.setup_validation_cache.invalidate();
                        } else {
                            match target {
                                FolderTarget::GameDir => self.apply_game_dir(Some(path)),
                                FolderTarget::SaveDir => self.apply_save_dir(Some(path)),
                            }
                        }
                    }
                    ui.ctx().request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.folder_picker_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(120));
                }
            }
        }

        // Drain any pending save-parse results, dropping stale responses from
        // older game/save/locale/mod-profile generations.
        while let Ok(msg) = self.snapshot_rx.try_recv() {
            if msg.generation() != self.snapshot_generation {
                eprintln!(
                    "[map] Dropping stale snapshot message (gen={} != current={})",
                    msg.generation(),
                    self.snapshot_generation
                );
                continue;
            }
            match msg {
                SnapshotMessage::Loading { .. } => {
                    self.snapshot_loading = true;
                    self.snapshot_error = None;
                    ui.ctx().request_repaint();
                }
                SnapshotMessage::Loaded {
                    meta,
                    world,
                    faction_overrides,
                    ..
                } => {
                    // Auto-match save extensions & galaxy macro against the static
                    // Universe (once per distinct patch set / galaxy) before merging.
                    if self.maybe_reload_universe_for_save(&meta) {
                        ui.ctx().request_repaint();
                        continue;
                    }
                    // Merge world.new_factions BEFORE apply_faction_overrides so
                    // FactionIds never alias, and sync watcher state if factions changed.
                    let mut factions_changed =
                        crate::sync_world_factions(&mut self.universe, &world.new_factions);
                    factions_changed |=
                        crate::apply_faction_overrides(&mut self.universe, &faction_overrides);
                    if factions_changed {
                        self.sync_watcher_state();
                    }
                    if world.live_gates.is_empty() {
                        self.universe.apply_gate_overrides(&world.gate_states);
                    } else {
                        self.universe.apply_live_gates(&world.live_gates);
                    }
                    // Auto-clear selected_entity if it no longer exists in the new snapshot.
                    if let Some(eid) = self.view_mode.selected_entity()
                        && !world.names.contains_key(&eid)
                    {
                        self.view_mode = self.view_mode.clone().deselect_all_in_sector();
                    }
                    self.snapshot = Some((meta, world));
                    self.bump_data_revision();
                    self.mod_warning_dismissed = false;
                    self.snapshot_error = None;
                    self.snapshot_loading = false;
                    ui.ctx().request_repaint();
                }
                SnapshotMessage::None { .. } => {
                    eprintln!("[map] No save file found.");
                    self.snapshot_loading = false;
                }
                SnapshotMessage::Error { message, .. } => {
                    eprintln!("[map] Save parse error: {}", message);
                    self.snapshot_error = Some(SnapshotError::Raw(message));
                    self.snapshot_loading = false;
                    ui.ctx().request_repaint();
                }
            }
        }

        // Compute effective UI locale, keep locale-bucket fonts active, and build Tr.
        let mut effective_ui_locale = self.settings.effective_ui_locale(self.settings.locale);
        crate::theme::apply_fonts_for_locale(ui.ctx(), effective_ui_locale);
        let mut tr = Tr::for_locale(effective_ui_locale);

        // Cached map filter matches keyed by `(filter_mode, snapshot_revision)`.
        let in_3d = matches!(self.view_mode, ViewMode::SectorView { .. });
        let world_ref = self.snapshot.as_ref().map(|(_, w)| w);
        let filter_active = !in_3d && self.filter_mode != MapFilterMode::Normal;
        if filter_active {
            let key = (self.filter_mode, self.snapshot_revision);
            if self.filter_cache_key != Some(key) {
                self.cached_filter_matches = map_domain::filter::matched_sectors(
                    self.filter_mode,
                    &self.universe,
                    world_ref,
                );
                self.filter_cache_key = Some(key);
            }
        }
        let filter_match_count = filter_active.then_some(self.cached_filter_matches.len());
        let player_sector = self.player_sector_id();

        // ── 1. Top Command Bar (44px, crisp bottom hairline) ──────────────
        let mut top_resp = crate::ui::top_bar::TopBarResponse::default();
        let picker_busy = self.folder_picker_rx.is_some();
        let snapshot_error_text = self.snapshot_error.as_ref().map(|e| e.format(tr));
        egui::Panel::top("top_bar")
            .exact_size(44.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(Margin::symmetric(12, 6))
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE)),
            )
            .show(ui, |ui| {
                let meta = self.snapshot.as_ref().map(|(m, _)| m);
                let world = self.snapshot.as_ref().map(|(_, w)| w);
                let has_selected_sector = self.view_mode.selected_sector().is_some();
                top_resp = self.top_bar.show(
                    ui,
                    &self.universe,
                    world,
                    meta,
                    self.snapshot_revision,
                    snapshot_error_text.as_deref(),
                    self.snapshot_loading,
                    in_3d,
                    has_selected_sector,
                    self.filter_mode,
                    filter_match_count,
                    &mut self.settings,
                    self.active_game_dir.as_ref(),
                    self.active_save_dir.as_ref(),
                    picker_busy,
                    tr,
                );
            });

        if top_resp.browse_game_dir_clicked {
            self.open_folder_picker(FolderTarget::GameDir, tr);
        }
        if top_resp.browse_save_dir_clicked {
            self.open_folder_picker(FolderTarget::SaveDir, tr);
        }
        if let Some(dir) = top_resp.apply_game_dir {
            self.apply_game_dir(Some(dir));
        }
        if let Some(dir) = top_resp.apply_save_dir {
            self.apply_save_dir(Some(dir));
        }
        if top_resp.reset_game_dir_clicked {
            self.apply_game_dir(None);
        }
        if top_resp.reset_save_dir_clicked {
            self.apply_save_dir(None);
        }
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
            self.active_trade_heatmap = None;
        }
        if top_resp.refresh_clicked {
            self.trigger_refresh();
        }
        if let Some(new_locale) = top_resp.locale_changed_to
            && let Some(game_dir) = self.active_game_dir.as_ref().map(|r| r.path.clone())
        {
            self.reload_galaxy(new_locale, &game_dir);
        }
        let next_effective_ui_locale = self.settings.effective_ui_locale(self.settings.locale);
        if next_effective_ui_locale != effective_ui_locale || top_resp.ui_locale_changed {
            effective_ui_locale = next_effective_ui_locale;
            crate::theme::apply_fonts_for_locale(ui.ctx(), effective_ui_locale);
            tr = Tr::for_locale(effective_ui_locale);
            ui.ctx().request_repaint();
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
                    ViewMode::UniverseMap { selected: None }
                        if self.active_trade_heatmap.is_some() =>
                    {
                        self.active_trade_heatmap = None;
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
                        self.map_view.reset_camera_fit();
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

            // Quick filter hotkeys 1–7 in 2D Universe Map mode
            if matches!(self.view_mode, ViewMode::UniverseMap { .. }) {
                let modes = MapFilterMode::all();
                let keys = [
                    egui::Key::Num1,
                    egui::Key::Num2,
                    egui::Key::Num3,
                    egui::Key::Num4,
                    egui::Key::Num5,
                    egui::Key::Num6,
                    egui::Key::Num7,
                ];
                for (k, &mode) in keys.iter().zip(modes.iter()) {
                    if ui.input(|i| i.key_pressed(*k)) {
                        self.filter_mode = mode;
                        self.active_trade_heatmap = None;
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
                .show(ui, |ui| {
                    let selected = self.view_mode.selected_sector();
                    let sector = selected.and_then(|id| self.universe.sector(id));
                    let resp = self.sector_panel.show(
                        ui,
                        sector,
                        &self.universe,
                        &self.view_mode,
                        self.snapshot.as_ref().map(|(_, w)| w),
                        self.snapshot_revision,
                        tr,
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

        // ── 4. Central Viewport (Guided Setup OR 2D Map / 3D Sector Holotable) ──
        let mut rendered_sector_3d = false;
        let mut rendered_preview_3d = false;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG_VOID))
            .show(ui, |ui| {
                if self.universe.sectors.is_empty() {
                    self.show_missing_game_setup(ui, tr);
                    return;
                }

                let selected = self.view_mode.selected_sector();
                let viewport_rect = ui.available_rect_before_wrap();

                match self.view_mode.clone() {
                    ViewMode::SectorView { sector, .. } => {
                        #[cfg(feature = "profiling")]
                        puffin::profile_scope!("sector_view_3d");
                        self.sector_view
                            .set_revisions(self.snapshot_revision, self.galaxy_revision);
                        self.model_preview
                            .set_snapshot_revision(self.snapshot_revision);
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
                            &mut self.model_preview,
                            tr,
                        );
                        if sec.is_some() {
                            rendered_sector_3d = true;
                            rendered_preview_3d = self.model_preview.is_preview_visible();
                        }
                        let mut post_render_mutated = false;
                        if sv_resp.close_clicked {
                            self.view_mode = self.view_mode.clone().close_sector_3d();
                            post_render_mutated = true;
                        } else if let Some(dest_sid) = sv_resp.jump_to_sector {
                            self.enter_sector_3d(dest_sid);
                            post_render_mutated = true;
                        } else if sv_resp.fit_all_clicked {
                            let pts = self.framing_points(sector);
                            self.camera.animate_fit_all(&pts, true);
                            post_render_mutated = true;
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
                                    post_render_mutated = true;
                                }
                                Some(ClickedTarget::Entity(eid)) => {
                                    self.view_mode = self.view_mode.clone().select_entity(eid);
                                    if let Some((_, world)) = &self.snapshot
                                        && let Some(&pos) = world.positions.get(&eid)
                                    {
                                        self.camera.animate_focus_on(pos);
                                    }
                                    post_render_mutated = true;
                                }
                                None => {}
                            }
                            if sv_resp.clicked_empty && !top_resp.dismissed_popover {
                                // Non-destructive deselect: keep camera orbit angle intact!
                                self.view_mode = self.view_mode.clone().deselect_all_in_sector();
                                post_render_mutated = true;
                            }
                        }
                        if post_render_mutated {
                            ui.ctx().request_repaint();
                        }
                    }
                    ViewMode::UniverseMap { .. } => {
                        #[cfg(feature = "profiling")]
                        puffin::profile_scope!("map_view_2d");
                        let world = self.snapshot.as_ref().map(|(_, w)| w);
                        let active_trade_heatmap = if let Some(query) =
                            self.active_trade_heatmap.as_ref()
                        {
                            let key = (query.clone(), self.snapshot_revision, self.galaxy_revision);
                            if self.trade_heatmap_cache_key.as_ref() != Some(&key) {
                                self.cached_trade_heatmap =
                                    Some(map_domain::filter::compute_trade_heatmap(
                                        query,
                                        &self.universe,
                                        world,
                                    ));
                                self.trade_heatmap_cache_key = Some(key);
                            }
                            self.cached_trade_heatmap.as_ref()
                        } else {
                            None
                        };
                        let active_filter = (active_trade_heatmap.is_none() && filter_active)
                            .then_some(&self.cached_filter_matches);
                        let mvr = self.map_view.show(
                            ui,
                            &self.universe,
                            world,
                            self.snapshot_revision,
                            selected,
                            player_sector,
                            self.filter_mode,
                            active_filter,
                            active_trade_heatmap,
                            &self.settings,
                            tr,
                        );
                        let mut post_render_mutated = false;
                        if mvr.clear_filter_clicked {
                            self.filter_mode = MapFilterMode::Normal;
                            post_render_mutated = true;
                        }
                        if mvr.clear_trade_heatmap_clicked {
                            self.active_trade_heatmap = None;
                            post_render_mutated = true;
                        } else if mvr.toggle_trade_heatmap_direction
                            && let Some(query) = self.active_trade_heatmap.as_ref()
                        {
                            self.active_trade_heatmap = Some(query.toggled());
                            post_render_mutated = true;
                        }
                        if let Some(sector_id) = mvr.double_clicked_sector {
                            self.enter_sector_3d(sector_id);
                            post_render_mutated = true;
                        } else if let Some(sector_id) = mvr.clicked_sector {
                            self.view_mode = self.view_mode.clone().select_sector(sector_id);
                            post_render_mutated = true;
                        } else if mvr.clicked_empty && !top_resp.dismissed_popover {
                            self.view_mode = self.view_mode.clone().deselect_sector();
                            post_render_mutated = true;
                        }
                        if post_render_mutated {
                            ui.ctx().request_repaint();
                        }

                        // Non-blocking notice when static galaxy is loaded but no savegame was found.
                        if self.snapshot.is_none()
                            && !self.snapshot_loading
                            && self.snapshot_error.is_none()
                            && !self.save_banner_dismissed
                        {
                            let mut pick_save = false;
                            let mut dismiss = false;
                            egui::Area::new(egui::Id::unique("missing-save-banner"))
                                .order(egui::Order::Middle)
                                .anchor(
                                    egui::Align2::CENTER_TOP,
                                    Vec2::new(
                                        viewport_rect.center().x
                                            - ui.ctx().content_rect().center().x,
                                        viewport_rect.top() + 10.0,
                                    ),
                                )
                                .show(ui.ctx(), |ui| {
                                    theme::hud_frame()
                                        .stroke(Stroke::new(
                                            1.0,
                                            theme::with_alpha(theme::WARN_AMBER, 110),
                                        ))
                                        .inner_margin(Margin::symmetric(12, 6))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 8.0;
                                                ui.label(
                                                    egui::RichText::new("●")
                                                        .size(9.0)
                                                        .color(theme::WARN_AMBER),
                                                );
                                                ui.label(
                                                    egui::RichText::new(tr.banner_no_save_message)
                                                        .size(11.5)
                                                        .color(theme::TEXT_SECONDARY),
                                                );
                                                if ui
                                                    .add_enabled(
                                                        self.folder_picker_rx.is_none(),
                                                        egui::Button::new(
                                                            egui::RichText::new(
                                                                tr.banner_select_save_folder,
                                                            )
                                                            .size(11.5)
                                                            .strong()
                                                            .color(theme::ACCENT),
                                                        )
                                                        .fill(theme::ACCENT_SOFT)
                                                        .stroke(Stroke::new(
                                                            1.0,
                                                            theme::with_alpha(theme::ACCENT, 130),
                                                        ))
                                                        .corner_radius(CornerRadius::same(5))
                                                        .min_size(Vec2::new(0.0, 22.0)),
                                                    )
                                                    .clicked()
                                                {
                                                    pick_save = true;
                                                }
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new("×")
                                                                .size(13.0)
                                                                .color(theme::TEXT_MUTED),
                                                        )
                                                        .fill(egui::Color32::TRANSPARENT)
                                                        .stroke(Stroke::NONE)
                                                        .min_size(Vec2::new(20.0, 20.0)),
                                                    )
                                                    .on_hover_text(tr.banner_dismiss_notice)
                                                    .clicked()
                                                {
                                                    dismiss = true;
                                                }
                                            });
                                        });
                                });
                            if pick_save {
                                self.open_folder_picker(FolderTarget::SaveDir, tr);
                            }
                            if dismiss {
                                self.save_banner_dismissed = true;
                            }
                        }
                    }
                }

                // Non-blocking dismissible mod-extension / unmapped-sector warning banner.
                if !self.mod_warning_dismissed
                    && let Some(banner) = self.mod_warning_cache.get_or_compute(
                        self.snapshot_revision,
                        self.galaxy_revision,
                        &self.universe,
                        self.snapshot.as_ref(),
                        tr,
                    )
                {
                    let banner_top = if rendered_sector_3d {
                        viewport_rect.top() + 48.0
                    } else if filter_active {
                        viewport_rect.top() + 52.0
                    } else {
                        viewport_rect.top() + 10.0
                    };
                    let mut dismiss_mod_warn = false;
                    egui::Area::new(egui::Id::unique("mod-warning-banner"))
                        .order(egui::Order::Middle)
                        .anchor(
                            egui::Align2::CENTER_TOP,
                            Vec2::new(
                                viewport_rect.center().x - ui.ctx().content_rect().center().x,
                                banner_top,
                            ),
                        )
                        .show(ui.ctx(), |ui| {
                            theme::hud_frame()
                                .stroke(Stroke::new(1.0, theme::with_alpha(theme::WARN_AMBER, 140)))
                                .inner_margin(Margin::symmetric(12, 6))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        ui.label(
                                            egui::RichText::new("⚠")
                                                .size(11.5)
                                                .color(theme::WARN_AMBER),
                                        );
                                        let lbl = ui.label(
                                            egui::RichText::new(&banner.summary)
                                                .size(11.5)
                                                .color(theme::TEXT_SECONDARY),
                                        );
                                        if !banner.hover_tip.is_empty() {
                                            lbl.on_hover_text(&banner.hover_tip);
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new("×")
                                                        .size(13.0)
                                                        .color(theme::TEXT_MUTED),
                                                )
                                                .fill(egui::Color32::TRANSPARENT)
                                                .stroke(Stroke::NONE)
                                                .min_size(Vec2::new(20.0, 20.0)),
                                            )
                                            .on_hover_text(tr.banner_dismiss_mod_warning)
                                            .clicked()
                                        {
                                            dismiss_mod_warn = true;
                                        }
                                    });
                                });
                        });
                    if dismiss_mod_warn {
                        self.mod_warning_dismissed = true;
                    }
                }
            });

        // Release offscreen 3D VRAM targets once on the active -> inactive transition
        // (zero write-lock overhead on steady 2D or 3D frames).
        if !rendered_sector_3d {
            self.model_preview.set_rendered_last_frame(false);
        }
        let release_sector = self.sector_targets_live && !rendered_sector_3d;
        let release_preview = self.preview_targets_live && !rendered_preview_3d;
        if (release_sector || release_preview)
            && let Some(rs) = frame.wgpu_render_state()
        {
            let mut renderer = rs.renderer.write();
            if release_sector
                && let Some(scene) = renderer
                    .callback_resources
                    .get_mut::<crate::renderer::gpu::GpuScene>()
            {
                scene.release_targets();
            }
            if release_preview
                && let Some(preview_scene) = renderer
                    .callback_resources
                    .get_mut::<crate::renderer::preview_gpu::PreviewGpuScene>(
                )
            {
                preview_scene.release_targets();
            }
        }
        self.sector_targets_live = rendered_sector_3d;
        self.preview_targets_live = rendered_preview_3d;

        // Persist any setting change immediately to the native settings.json file.
        self.persist_settings_if_changed();
    }
}

/// Cached `player_sector_id` lookup keyed by `(snapshot_revision, galaxy_revision)`.
#[derive(Default)]
struct PlayerSectorCache {
    key: Option<(u64, u64)>,
    sector: Option<SectorId>,
    #[cfg(test)]
    compute_count: usize,
}

impl PlayerSectorCache {
    fn get_or_compute(
        &mut self,
        snapshot_revision: u64,
        galaxy_revision: u64,
        snapshot: Option<&(SnapshotMeta, World)>,
        universe: &Universe,
    ) -> Option<SectorId> {
        let key = (snapshot_revision, galaxy_revision);
        if self.key != Some(key) {
            self.sector = snapshot
                .map(|(m, _)| m.player_location_name.as_str())
                .filter(|s| !s.is_empty())
                .and_then(|loc| find_player_sector_id(loc, universe));
            self.key = Some(key);
            #[cfg(test)]
            {
                self.compute_count += 1;
            }
        }
        self.sector
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SetupValidationResult {
    game_nonempty: bool,
    game_valid: bool,
    save_nonempty: bool,
    save_dir_exists: bool,
    save_found_filename: Option<String>,
}

/// Cached filesystem validation for the missing-game setup screen, keyed by
/// `(setup_game_input, setup_save_input)` to avoid per-frame `stat`/`read_dir` syscalls.
#[derive(Default)]
struct SetupValidationCache {
    key: Option<(String, String)>,
    result: SetupValidationResult,
    #[cfg(test)]
    compute_count: usize,
}

impl SetupValidationCache {
    fn invalidate(&mut self) {
        self.key = None;
    }

    fn ensure(&mut self, game_input: &str, save_input: &str) -> &SetupValidationResult {
        let hit = self
            .key
            .as_ref()
            .is_some_and(|(g, s)| g == game_input && s == save_input);
        if !hit {
            let game_trimmed = game_input.trim();
            let game_nonempty = !game_trimmed.is_empty();
            let game_valid =
                game_nonempty && game_path::is_valid_game_dir(std::path::Path::new(game_trimmed));

            let save_trimmed = save_input.trim();
            let save_nonempty = !save_trimmed.is_empty();
            let save_resolved = save_nonempty
                .then(|| game_path::resolve_save_dir(std::path::Path::new(save_trimmed)))
                .flatten();
            let save_dir_exists = save_resolved.is_some();
            let save_found_filename = save_resolved
                .as_deref()
                .and_then(game_path::find_latest_save_in_dir)
                .map(|file| {
                    file.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("save")
                        .to_owned()
                });

            self.result = SetupValidationResult {
                game_nonempty,
                game_valid,
                save_nonempty,
                save_dir_exists,
                save_found_filename,
            };
            self.key = Some((game_input.to_owned(), save_input.to_owned()));
            #[cfg(test)]
            {
                self.compute_count += 1;
            }
        }
        &self.result
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ModWarningBannerText {
    summary: String,
    hover_tip: String,
}

/// Cached mod-extension / unmapped-sector warning banner strings keyed by
/// `(snapshot_revision, galaxy_revision, ui_lang)`.
#[derive(Default)]
struct ModWarningBannerCache {
    key: Option<(u64, u64, UiLang)>,
    banner: Option<ModWarningBannerText>,
    #[cfg(test)]
    compute_count: usize,
}

impl ModWarningBannerCache {
    fn get_or_compute(
        &mut self,
        snapshot_revision: u64,
        galaxy_revision: u64,
        universe: &Universe,
        snapshot: Option<&(SnapshotMeta, World)>,
        tr: Tr,
    ) -> Option<&ModWarningBannerText> {
        let key = (snapshot_revision, galaxy_revision, tr.lang());
        if self.key != Some(key) {
            self.banner = format_mod_warning_banner(universe, snapshot, tr);
            self.key = Some(key);
            #[cfg(test)]
            {
                self.compute_count += 1;
            }
        }
        self.banner.as_ref()
    }
}

fn format_mod_warning_banner(
    universe: &Universe,
    snapshot: Option<&(SnapshotMeta, World)>,
    tr: Tr,
) -> Option<ModWarningBannerText> {
    let unmapped_entities = snapshot
        .map(|(_, w)| w.unmapped_sector_entities)
        .unwrap_or(0);
    let has_missing_exts = !universe.missing_extensions.is_empty();
    if !has_missing_exts && unmapped_entities == 0 {
        return None;
    }

    let mut parts: Vec<String> = Vec::new();
    let mut hover_lines: Vec<String> = Vec::new();
    if has_missing_exts {
        let preview: Vec<&str> = universe
            .missing_extensions
            .iter()
            .take(3)
            .map(String::as_str)
            .collect();
        let suffix = if universe.missing_extensions.len() > 3 {
            tr.fmt1(
                tr.banner_mod_more_suffix,
                universe.missing_extensions.len() - 3,
            )
        } else {
            String::new()
        };
        parts.push(tr.fmt1(
            tr.banner_mod_missing_exts,
            format!("{}{}", preview.join(", "), suffix),
        ));
        hover_lines.push(tr.fmt1(
            tr.banner_mod_missing_exts_hover,
            universe.missing_extensions.join(", "),
        ));
    }
    if unmapped_entities > 0 {
        let sector_cnt = snapshot
            .map(|(_, w)| w.unmapped_sector_macros.len())
            .unwrap_or(0);
        parts.push(
            tr.format_unmapped_skipped(theme::fmt_thousands(unmapped_entities as u64), sector_cnt),
        );
        if let Some((_, w)) = snapshot
            && !w.unmapped_sector_macros.is_empty()
        {
            let sample: Vec<&str> = w
                .unmapped_sector_macros
                .iter()
                .take(8)
                .map(String::as_str)
                .collect();
            hover_lines.push(tr.fmt1(tr.banner_mod_unmapped_hover, sample.join(", ")));
        }
    }

    Some(ModWarningBannerText {
        summary: theme::truncate_chars(&parts.join(" · "), 96),
        hover_tip: hover_lines.join("\n\n"),
    })
}

/// Determine whether a newly loaded save specifies extensions or a `galaxy_macro`
/// that differ from the currently loaded `universe` and have not yet been
/// attempted (`last_attempted`). Returns the normalized profile key
/// `(sorted_unique_patch_ids, galaxy_macro)` when a static reload is needed.
pub(crate) fn save_mod_profile_reload_key(
    universe: &Universe,
    meta: &SnapshotMeta,
    last_attempted: Option<&(Vec<String>, Option<String>)>,
) -> Option<(Vec<String>, Option<String>)> {
    let mut patch_ids: Vec<String> = meta
        .patches
        .iter()
        .map(|p| p.extension_id.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    patch_ids.sort();
    patch_ids.dedup();

    let save_galaxy = meta
        .galaxy_macro
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    if patch_ids.is_empty() && save_galaxy.is_none() {
        return None;
    }

    let key = (patch_ids.clone(), save_galaxy.clone());
    if last_attempted == Some(&key) {
        return None;
    }

    let active_set: HashSet<String> = universe
        .active_extensions
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let patch_set: HashSet<String> = patch_ids.iter().cloned().collect();
    let extensions_differ = !patch_set.is_empty() && active_set != patch_set;

    let loaded_galaxy = universe.galaxy_macro.trim().to_ascii_lowercase();
    let galaxy_differs = save_galaxy.as_deref().is_some_and(|sg| loaded_galaxy != sg);

    if extensions_differ || galaxy_differs {
        Some(key)
    } else {
        None
    }
}

/// Resolve a raw `SnapshotMeta.player_location_name` (which is typically an X4
/// translation reference like `"{20004,310011}"`) against `universe.translations`
/// and match it to a `SectorId`.
///
/// Always prefers an exact non-empty sector name match before falling back to
/// the longest non-empty substring match (so blank sector names never match
/// and `"Argon Prime"` beats `"Argon"`).
pub(crate) fn find_player_sector_id(raw_loc: &str, universe: &Universe) -> Option<SectorId> {
    if raw_loc.trim().is_empty() {
        return None;
    }
    let resolved = crate::colors::resolve_location_name(raw_loc, universe);
    let loc_lc = resolved.trim().to_lowercase();
    if loc_lc.is_empty() {
        return None;
    }
    universe
        .sectors
        .iter()
        .find(|s| !s.name.is_empty() && s.name.to_lowercase() == loc_lc)
        .or_else(|| {
            universe
                .sectors
                .iter()
                .filter(|s| !s.name.is_empty() && loc_lc.contains(&s.name.to_lowercase()))
                .max_by_key(|s| s.name.len())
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

    #[test]
    fn find_player_sector_id_guards_blank_names_and_prefers_exact_then_longest() {
        let mut u = Universe::default();
        u.sectors.push(Sector {
            id: SectorId(1),
            name: String::new(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        u.sectors.push(Sector {
            id: SectorId(2),
            name: "Argon".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        u.sectors.push(Sector {
            id: SectorId(3),
            name: "Argon Prime".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        assert_eq!(find_player_sector_id("Argon", &u), Some(SectorId(2)));
        assert_eq!(find_player_sector_id("Argon Prime", &u), Some(SectorId(3)));
        assert_eq!(
            find_player_sector_id("Argon Prime Sector", &u),
            Some(SectorId(3))
        );
        assert_eq!(find_player_sector_id("Unrelated Sector", &u), None);
    }

    #[test]
    fn save_mod_profile_reload_triggers_once_when_patches_or_galaxy_differ() {
        let u = Universe {
            active_extensions: vec!["ego_dlc_split".into()],
            galaxy_macro: "xu_ep2_universe_macro".into(),
            ..Default::default()
        };

        let meta_same = SnapshotMeta {
            path: "/tmp/save.xml.gz".into(),
            mtime: std::time::UNIX_EPOCH,
            game_time_seconds: 100.0,
            player_money: 1000,
            player_location_name: String::new(),
            game_version: "800".into(),
            patches: vec![map_domain::world::SavePatch {
                extension_id: "ego_dlc_split".into(),
                version: "800".into(),
                name: "Split Vendetta".into(),
            }],
            is_modified: false,
            galaxy_macro: Some("xu_ep2_universe_macro".into()),
        };
        assert_eq!(save_mod_profile_reload_key(&u, &meta_same, None), None);

        let mut meta_swi = meta_same.clone();
        meta_swi.patches.push(map_domain::world::SavePatch {
            extension_id: "swi".into(),
            version: "100".into(),
            name: "Star Wars Interworlds".into(),
        });
        meta_swi.galaxy_macro = Some("swi_galaxy_macro".into());

        let key = save_mod_profile_reload_key(&u, &meta_swi, None)
            .expect("different mod patches & galaxy macro should trigger reload");
        assert_eq!(key.1.as_deref(), Some("swi_galaxy_macro"));
        // Calling again with `last_attempted = Some(&key)` must NOT loop.
        assert_eq!(save_mod_profile_reload_key(&u, &meta_swi, Some(&key)), None);
    }

    fn make_test_meta(player_location_name: &str) -> SnapshotMeta {
        SnapshotMeta {
            path: "/tmp/save.xml.gz".into(),
            mtime: std::time::UNIX_EPOCH,
            game_time_seconds: 100.0,
            player_money: 1000,
            player_location_name: player_location_name.into(),
            game_version: "800".into(),
            patches: vec![],
            is_modified: false,
            galaxy_macro: None,
        }
    }

    fn make_test_sector(id: u32, name: &str) -> Sector {
        Sector {
            id: SectorId(id),
            name: name.into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        }
    }

    #[test]
    fn player_sector_cache_hits_and_invalidates_on_revision_bump() {
        let mut universe = Universe::default();
        universe.sectors.push(make_test_sector(10, "Argon Prime"));
        universe
            .sectors
            .push(make_test_sector(20, "Grand Exchange I"));

        let mut snap = Some((make_test_meta("Argon Prime"), World::default()));
        let mut cache = PlayerSectorCache::default();

        assert_eq!(
            cache.get_or_compute(1, 1, snap.as_ref(), &universe),
            Some(SectorId(10))
        );
        assert_eq!(cache.compute_count, 1);

        // Steady frame with unchanged revisions hits cache without rescanning.
        assert_eq!(
            cache.get_or_compute(1, 1, snap.as_ref(), &universe),
            Some(SectorId(10))
        );
        assert_eq!(cache.compute_count, 1);

        // Bumping snapshot_revision recomputes for the new player location.
        snap = Some((make_test_meta("Grand Exchange I"), World::default()));
        assert_eq!(
            cache.get_or_compute(2, 1, snap.as_ref(), &universe),
            Some(SectorId(20))
        );
        assert_eq!(cache.compute_count, 2);

        // Bumping galaxy_revision recomputes against the reloaded universe.
        universe.sectors[1].id = SectorId(99);
        assert_eq!(
            cache.get_or_compute(2, 2, snap.as_ref(), &universe),
            Some(SectorId(99))
        );
        assert_eq!(cache.compute_count, 3);
    }

    #[test]
    fn setup_validation_cache_hits_and_invalidates_on_input_change() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "foundations-map-setup-cache-{}-{}",
            std::process::id(),
            stamp
        ));
        let game_dir = root.join("x4-game");
        let save_dir = root.join("x4-save");
        std::fs::create_dir_all(&game_dir).expect("create temp game dir");
        std::fs::create_dir_all(&save_dir).expect("create temp save dir");
        std::fs::write(game_dir.join("01.cat"), b"").expect("write 01.cat");
        std::fs::write(game_dir.join("01.dat"), b"").expect("write 01.dat");
        std::fs::write(save_dir.join("save_001.xml.gz"), b"").expect("write save");

        let game_str = game_dir.to_string_lossy().into_owned();
        let save_str = save_dir.to_string_lossy().into_owned();
        let missing_str = root.join("does-not-exist").to_string_lossy().into_owned();

        let mut cache = SetupValidationCache::default();

        // Initial empty inputs.
        let r0 = cache.ensure("", "").clone();
        assert!(!r0.game_nonempty && !r0.game_valid);
        assert!(!r0.save_nonempty && !r0.save_dir_exists && r0.save_found_filename.is_none());
        assert_eq!(cache.compute_count, 1);

        // Steady frame with identical inputs hits cache (zero filesystem syscalls).
        let _ = cache.ensure("", "");
        assert_eq!(cache.compute_count, 1);

        // Changing game input invalidates cache and detects 01.cat + 01.dat.
        let r1 = cache.ensure(&game_str, &missing_str).clone();
        assert!(r1.game_nonempty && r1.game_valid);
        assert!(r1.save_nonempty && !r1.save_dir_exists && r1.save_found_filename.is_none());
        assert_eq!(cache.compute_count, 2);

        // Repeating same inputs hits cache.
        let _ = cache.ensure(&game_str, &missing_str);
        assert_eq!(cache.compute_count, 2);

        // Changing save input invalidates cache and finds save_001.xml.gz.
        let r2 = cache.ensure(&game_str, &save_str).clone();
        assert!(r2.game_valid && r2.save_dir_exists);
        assert_eq!(r2.save_found_filename.as_deref(), Some("save_001.xml.gz"));
        assert_eq!(cache.compute_count, 3);

        // Explicit invalidation forces re-check even when strings match.
        cache.invalidate();
        let _ = cache.ensure(&game_str, &save_str);
        assert_eq!(cache.compute_count, 4);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mod_warning_banner_cache_hits_and_invalidates_on_revision_bump() {
        let mut universe = Universe::default();
        let mut world = World::default();
        let meta = make_test_meta("");
        let mut cache = ModWarningBannerCache::default();
        let tr_en = Tr::for_lang(UiLang::En);
        let tr_de = Tr::for_lang(UiLang::De);

        // Clean universe and snapshot produce no banner and cache the negative result.
        let snap_clean = (meta.clone(), World::default());
        assert_eq!(
            cache.get_or_compute(1, 1, &universe, Some(&snap_clean), tr_en),
            None
        );
        assert_eq!(cache.compute_count, 1);

        // Same revision hits cache.
        assert_eq!(
            cache.get_or_compute(1, 1, &universe, Some(&snap_clean), tr_en),
            None
        );
        assert_eq!(cache.compute_count, 1);

        // Galaxy revision bump rebuilds banner for missing extensions.
        universe.missing_extensions = vec!["swi".into(), "vro".into()];
        let banner1 = cache
            .get_or_compute(1, 2, &universe, Some(&snap_clean), tr_en)
            .expect("missing extensions should produce banner")
            .clone();
        assert!(banner1.summary.contains("Missing mod extensions: swi, vro"));
        assert!(banner1.hover_tip.contains("swi, vro"));
        assert_eq!(cache.compute_count, 2);

        // Repeat frame with same revisions hits cache.
        assert_eq!(
            cache.get_or_compute(1, 2, &universe, Some(&snap_clean), tr_en),
            Some(&banner1)
        );
        assert_eq!(cache.compute_count, 2);

        // Snapshot revision bump rebuilds banner including unmapped sector entities.
        world.unmapped_sector_entities = 1234;
        world.unmapped_sector_macros = vec!["cluster_999_sector001_macro".into()];
        let snap_unmapped = (meta, world);
        let banner2 = cache
            .get_or_compute(2, 2, &universe, Some(&snap_unmapped), tr_en)
            .expect("unmapped entities should be included in banner")
            .clone();
        assert!(
            banner2
                .summary
                .contains("1,234 entities in 1 unmapped sector skipped")
        );
        assert!(banner2.hover_tip.contains("cluster_999_sector001_macro"));
        assert_eq!(cache.compute_count, 3);

        // Switching UI language invalidates cache and recomputes.
        let _ = cache
            .get_or_compute(2, 2, &universe, Some(&snap_unmapped), tr_de)
            .expect("localized banner should still be produced");
        assert_eq!(cache.compute_count, 4);
    }
}

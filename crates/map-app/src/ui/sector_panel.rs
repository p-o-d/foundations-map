use std::collections::HashMap;

use egui::{Color32, CornerRadius, Margin, Sense, Stroke, Vec2};
use map_domain::ids::{FactionId, ObjectId, SectorId};
use map_domain::objects::StaticObjectKind;
use map_domain::resources::{ResourceTier, combine_resources};
use map_domain::universe::{GateType, Sector, Universe, WarePrice};
use map_domain::view::ViewMode;
use map_domain::world::{
    DealEvaluation, EntityId, LiveObjectKind, ResolvedHealth, ResolvedShipCargo, TradeDirection,
    TradeOffer, World, WreckScrapEntry,
};

use crate::i18n::{Tr, UiLang};
use crate::renderer::atlas::{IconId, classify_live_entity, classify_static};
use crate::renderer::icons;
use crate::theme;

#[derive(Default)]
pub struct SectorPanelResponse {
    pub open_3d_clicked: bool,
    pub back_to_map_clicked: bool,
    pub deselect_sector_clicked: bool,
    pub clear_selection_clicked: bool,
    pub object_clicked: Option<ObjectId>,
    pub entity_clicked: Option<EntityId>,
    pub back_to_parent_clicked: bool,
    /// Clicked a neighbour sector in the 2D CONNECTIONS list.
    pub jump_to_sector: Option<SectorId>,
}

struct CachedEntityRow {
    eid: EntityId,
    label: String,
    faction_short: String,
    faction_color: Color32,
    icon: IconId,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum EntityGroupKind {
    Vaults,
    Stations,
    Capitals,
    MediumShips,
    SmallShips,
    Satellites,
    Wrecks,
}

impl EntityGroupKind {
    const fn stable_id(self) -> &'static str {
        match self {
            Self::Vaults => "vaults",
            Self::Stations => "stations",
            Self::Capitals => "capitals",
            Self::MediumShips => "medium-ships",
            Self::SmallShips => "small-ships",
            Self::Satellites => "satellites",
            Self::Wrecks => "wrecks",
        }
    }

    fn header_text(self, count: usize, tr: Tr) -> String {
        let tpl = match self {
            Self::Vaults => tr.panel_section_vaults,
            Self::Stations => tr.panel_group_stations,
            Self::Capitals => tr.panel_group_capitals,
            Self::MediumShips => tr.panel_group_medium_ships,
            Self::SmallShips => tr.panel_group_small_ships,
            Self::Satellites => tr.panel_group_satellites,
            Self::Wrecks => tr.panel_group_wrecks,
        };
        tr.fmt1(tpl, count)
    }
}

struct SectorEntityCache {
    key: (SectorId, String, bool, u64, UiLang),
    vaults: Vec<CachedEntityRow>,
    stations: Vec<CachedEntityRow>,
    capitals: Vec<CachedEntityRow>,
    mediums: Vec<CachedEntityRow>,
    smalls: Vec<CachedEntityRow>,
    satellites: Vec<CachedEntityRow>,
    wrecks: Vec<CachedEntityRow>,
}

#[derive(Default)]
pub struct SectorPanel {
    /// Quick-filter text for the 3D sector object browser.
    list_filter: String,
    /// When true, show only player-owned entities in the 3D browser.
    player_only: bool,
    /// Tracks the last displayed sector so `list_filter` resets cleanly on sector change.
    last_sector_id: Option<SectorId>,
    /// Cached sorted entity lists keyed by `(sector_id, filter_lc, player_only, snapshot_gen, ui_lang)`.
    entity_cache: Option<SectorEntityCache>,
}

impl SectorPanel {
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        sector: Option<&Sector>,
        universe: &Universe,
        view_mode: &ViewMode,
        world: Option<&World>,
        snapshot_gen: u64,
        tr: Tr,
    ) -> SectorPanelResponse {
        let mut resp = SectorPanelResponse::default();

        // Reset quick-filter whenever the inspected sector changes.
        let current_sid = sector.map(|s| s.id);
        if current_sid != self.last_sector_id {
            self.list_filter.clear();
            self.last_sector_id = current_sid;
            self.entity_cache = None;
        }

        let Some(sector) = sector else {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    egui::RichText::new(tr.panel_no_sector_title)
                        .size(14.0)
                        .strong()
                        .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(tr.panel_no_sector_hint)
                        .size(12.0)
                        .color(theme::TEXT_MUTED),
                );
            });
            return resp;
        };

        let in_3d = matches!(view_mode, ViewMode::SectorView { .. });

        // ── 1. Panel Header Card ──────────────────────────────────────────
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if let Some(cid) = sector.cluster_id
                    && let Some(cl) = universe.clusters.iter().find(|c| c.id == cid)
                    && !cl.name.is_empty()
                    && cl.name != sector.name
                {
                    ui.label(
                        egui::RichText::new(cl.name.to_uppercase())
                            .size(10.0)
                            .strong()
                            .color(theme::TEXT_MUTED),
                    );
                }
                ui.label(
                    egui::RichText::new(&sector.name)
                        .size(17.0)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                if !in_3d {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("✕").size(11.5).color(theme::TEXT_MUTED),
                            )
                            .fill(theme::BG_WIDGET)
                            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(6))
                            .min_size(Vec2::new(24.0, 24.0)),
                        )
                        .on_hover_text(tr.panel_close_inspector_tip)
                        .clicked()
                    {
                        resp.deselect_sector_clicked = true;
                    }
                } else if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(tr.sector3d_back_map)
                                .size(11.0)
                                .color(theme::TEXT_SECONDARY),
                        )
                        .fill(theme::BG_WIDGET)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(0.0, 24.0)),
                    )
                    .on_hover_text(tr.panel_back_to_map_tip)
                    .clicked()
                {
                    resp.back_to_map_clicked = true;
                }
            });
        });

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(fid) = sector.faction {
                let f_color = crate::colors::faction_color(universe, fid);
                let f_name = crate::colors::faction_name(universe, fid, tr);
                theme::pill_badge(ui, f_name, f_color);
            } else {
                theme::pill_badge(ui, tr.panel_unclaimed, theme::TEXT_MUTED);
            }
        });

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(6.0);

        // ── 2. Body Content (2D Dashboard vs 3D Inspector + Browser) ──────
        let bottom_reserve = if in_3d { 8.0 } else { 52.0 };
        let scroll_h = (ui.available_height() - bottom_reserve).max(100.0);

        egui::ScrollArea::vertical()
            .id_salt(if in_3d {
                "panel-scroll-3d"
            } else {
                "panel-scroll-2d"
            })
            .auto_shrink([false, false])
            .max_height(scroll_h)
            .show(ui, |ui| {
                if let ViewMode::SectorView {
                    selected_obj,
                    selected_entity,
                    ..
                } = view_mode
                {
                    self.show_3d_inspector(
                        ui,
                        sector,
                        universe,
                        world,
                        snapshot_gen,
                        *selected_obj,
                        *selected_entity,
                        &mut resp,
                        tr,
                    );
                } else {
                    show_2d_sector_dashboard(ui, sector, universe, world, &mut resp, tr);
                }
            });

        // ── 3. Primary CTA (only in 2D Universe Map mode) ─────────────────
        if !in_3d {
            ui.add_space(8.0);
            let cta = ui.add_sized(
                Vec2::new(ui.available_width(), 34.0),
                egui::Button::new(
                    egui::RichText::new(tr.panel_open_3d_cta)
                        .size(13.0)
                        .strong()
                        .color(theme::BG_VOID),
                )
                .fill(theme::ACCENT)
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(7)),
            );
            if cta.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if cta.on_hover_text(tr.panel_open_3d_tip).clicked() {
                resp.open_3d_clicked = true;
            }
        }

        resp
    }

    #[allow(clippy::too_many_arguments)]
    fn show_3d_inspector(
        &mut self,
        ui: &mut egui::Ui,
        sector: &Sector,
        universe: &Universe,
        world: Option<&World>,
        snapshot_gen: u64,
        selected_obj: Option<ObjectId>,
        selected_entity: Option<EntityId>,
        resp: &mut SectorPanelResponse,
        tr: Tr,
    ) {
        let mut fid_to_str: HashMap<FactionId, &str> =
            HashMap::with_capacity(universe.faction_strings.len());
        for (k, v) in &universe.faction_strings {
            fid_to_str.insert(*v, k.as_str());
        }

        // ── A. Pinned Selected Object / Entity Inspector Card (TOP!) ──────
        if let Some(eid) = selected_entity {
            if let Some(world) = world {
                render_selected_entity_card(ui, eid, world, universe, &fid_to_str, resp, tr);
                ui.add_space(10.0);
            }
        } else if let Some(obj) =
            selected_obj.and_then(|id| sector.static_objects.iter().find(|o| o.id == id))
        {
            render_selected_static_card(ui, obj, universe, resp, tr);
            ui.add_space(10.0);
        }

        // ── B. Quick-Filter Bar for Sector Objects Browser ────────────────
        ui.horizontal(|ui| {
            let has_filter = !self.list_filter.is_empty();
            let extra_w = if has_filter { 86.0 } else { 62.0 };
            let filter_w = (ui.available_width() - extra_w).max(80.0);
            let filter_out = ui.add(
                egui::TextEdit::singleline(&mut self.list_filter)
                    .hint_text(tr.panel_filter_placeholder)
                    .desired_width(filter_w)
                    .margin(Margin::symmetric(7, 3)),
            );
            if filter_out.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.list_filter.clear();
                ui.memory_mut(|m| m.surrender_focus(filter_out.id));
            }
            if has_filter
                && ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("✕").size(10.0).color(theme::TEXT_MUTED),
                        )
                        .fill(theme::BG_WIDGET)
                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(5))
                        .min_size(Vec2::new(20.0, 22.0)),
                    )
                    .on_hover_text(tr.panel_clear_filter_tip)
                    .clicked()
            {
                self.list_filter.clear();
            }
            let p_btn = ui.add(
                egui::Button::new(
                    egui::RichText::new(tr.panel_player_toggle)
                        .size(11.0)
                        .color(if self.player_only {
                            theme::PLAYER_CYAN
                        } else {
                            theme::TEXT_MUTED
                        }),
                )
                .fill(if self.player_only {
                    theme::with_alpha(theme::PLAYER_CYAN, 28)
                } else {
                    theme::BG_WIDGET
                })
                .stroke(Stroke::new(
                    1.0,
                    if self.player_only {
                        theme::PLAYER_CYAN
                    } else {
                        theme::BORDER_SUBTLE
                    },
                ))
                .corner_radius(CornerRadius::same(5))
                .min_size(Vec2::new(52.0, 22.0)),
            );
            if p_btn.on_hover_text(tr.panel_player_toggle_tip).clicked() {
                self.player_only = !self.player_only;
            }
        });
        ui.add_space(6.0);

        let q = self.list_filter.trim().to_lowercase();
        let player_fid = universe.faction_strings.get("player").copied();

        // ── C. Static Objects ─────────────────────────────────────────────
        if !self.player_only {
            let mut statics: Vec<(&map_domain::objects::StaticObject, String)> = sector
                .static_objects
                .iter()
                .filter_map(|o| {
                    let display_name = tr.format_static_object_name(&o.name);
                    if q.is_empty()
                        || o.name.to_lowercase().contains(&q)
                        || display_name.to_lowercase().contains(&q)
                    {
                        Some((o, display_name))
                    } else {
                        None
                    }
                })
                .collect();
            statics.sort_by(|a, b| a.1.cmp(&b.1));

            if !statics.is_empty() {
                egui::CollapsingHeader::new(
                    egui::RichText::new(tr.fmt1(tr.panel_group_landmarks, statics.len()))
                        .size(11.0)
                        .strong()
                        .color(theme::TEXT_SECONDARY),
                )
                .id_salt("group-static-objects")
                .default_open(true)
                .show(ui, |ui| {
                    for (obj, display_name) in statics {
                        let is_sel = selected_obj == Some(obj.id);
                        let is_inactive = obj.is_inactive();
                        let accent = if is_inactive {
                            theme::WRECK_SLATE
                        } else {
                            match obj.kind {
                                StaticObjectKind::Highway => theme::GATE_GREEN,
                                StaticObjectKind::Gate => theme::GATE_BLUE,
                                _ => theme::TEXT_MUTED,
                            }
                        };
                        let badge = if is_inactive {
                            tr.panel_tag_inact
                        } else {
                            match obj.kind {
                                StaticObjectKind::Gate => tr.panel_conn_gate,
                                StaticObjectKind::Highway => tr.panel_conn_hwy,
                                StaticObjectKind::Anomaly => tr.panel_tag_anom,
                                StaticObjectKind::ResourceZone => tr.panel_tag_res,
                                StaticObjectKind::Station => tr.panel_tag_stn,
                            }
                        };
                        if selectable_object_row(
                            ui,
                            &display_name,
                            badge,
                            accent,
                            is_sel,
                            classify_static(&obj.kind),
                            false,
                        ) {
                            resp.object_clicked = Some(obj.id);
                        }
                    }
                });
            }
        }

        // ── D. Live Entities (Cached, Sorted, Virtualized via `show_rows`) ─
        if let Some(world) = world {
            let cache_key = (
                sector.id,
                q.clone(),
                self.player_only,
                snapshot_gen,
                tr.lang(),
            );
            let needs_rebuild = self
                .entity_cache
                .as_ref()
                .is_none_or(|c| c.key != cache_key);
            if needs_rebuild {
                let mut vaults: Vec<CachedEntityRow> = Vec::new();
                let mut stations = Vec::new();
                let mut capitals = Vec::new();
                let mut mediums = Vec::new();
                let mut smalls = Vec::new();
                let mut satellites = Vec::new();
                let mut wrecks = Vec::new();

                let opened_tr_lc = tr.vault_badge_opened.to_lowercase();
                let closed_tr_lc = tr.vault_badge_closed.to_lowercase();
                let sub_opened_tr_lc = tr.search_sub_opened.to_lowercase();
                let sub_closed_tr_lc = tr.search_sub_closed.to_lowercase();

                for &eid in world.entities_in_sector(sector.id) {
                    if world.parent_of(eid).is_some() {
                        continue;
                    }
                    if self.player_only
                        && (player_fid.is_none() || world.factions.get(&eid).copied() != player_fid)
                    {
                        continue;
                    }
                    let label = crate::colors::resolve_entity_label_tr(world, universe, eid, tr);
                    let kind = world
                        .kinds
                        .get(&eid)
                        .cloned()
                        .unwrap_or(LiveObjectKind::ShipSmall);
                    let vault_state = world.vault_state_of(eid);
                    let is_vault = kind.is_vault() || vault_state.is_some();
                    if !q.is_empty() {
                        let label_hit = label.to_lowercase().contains(&q);
                        let is_opened = vault_state.is_some_and(|v| v.is_opened);
                        let vault_hit = is_vault && {
                            let vkind = vault_state
                                .map(|v| v.kind)
                                .unwrap_or(map_domain::world::VaultKind::DataVault);
                            let other_kinds: &[map_domain::world::VaultKind] = match vkind {
                                map_domain::world::VaultKind::DataVault => &[
                                    map_domain::world::VaultKind::ErlkingVault,
                                    map_domain::world::VaultKind::TimelinesVault,
                                ],
                                map_domain::world::VaultKind::ErlkingVault => &[
                                    map_domain::world::VaultKind::DataVault,
                                    map_domain::world::VaultKind::TimelinesVault,
                                ],
                                map_domain::world::VaultKind::TimelinesVault => &[
                                    map_domain::world::VaultKind::DataVault,
                                    map_domain::world::VaultKind::ErlkingVault,
                                ],
                            };
                            vault_state.is_some_and(|v| {
                                v.kind.label().to_lowercase().contains(&q)
                                    || tr.vault_kind(&v.kind).to_lowercase().contains(&q)
                            }) || "vault".contains(&q)
                                || tr.search_keywords_vault().iter().any(|kw| {
                                    let kw_lc = kw.to_lowercase();
                                    let is_other_kind = other_kinds.iter().any(|ok| {
                                        kw_lc == tr.vault_kind(ok).to_lowercase()
                                            || kw_lc == ok.label().to_lowercase()
                                    });
                                    !is_other_kind && kw_lc.contains(&q)
                                })
                                || (is_opened
                                    && ("opened".contains(&q)
                                        || opened_tr_lc.contains(&q)
                                        || sub_opened_tr_lc.contains(&q)))
                                || (!is_opened
                                    && ("closed".contains(&q)
                                        || closed_tr_lc.contains(&q)
                                        || sub_closed_tr_lc.contains(&q)))
                        };
                        if !label_hit && !vault_hit {
                            continue;
                        }
                    }
                    let macro_name = world.names.get(&eid).map(String::as_str).unwrap_or("");
                    let owner_str = world
                        .factions
                        .get(&eid)
                        .and_then(|f| fid_to_str.get(f).copied());
                    let icon = classify_live_entity(
                        world,
                        universe,
                        eid,
                        kind.clone(),
                        macro_name,
                        owner_str,
                    );
                    let (f_short, f_col) = if is_vault {
                        let is_opened = vault_state.is_some_and(|v| v.is_opened);
                        if is_opened {
                            (tr.vault_badge_opened.to_string(), theme::VAULT_OPENED)
                        } else {
                            (tr.vault_badge_closed.to_string(), theme::VAULT_CLOSED)
                        }
                    } else {
                        let f_meta = world
                            .factions
                            .get(&eid)
                            .and_then(|fid| universe.faction_table.get(fid));
                        let col = world
                            .factions
                            .get(&eid)
                            .copied()
                            .map(|fid| crate::colors::faction_color(universe, fid))
                            .unwrap_or(theme::TEXT_MUTED);
                        let short = f_meta
                            .map(|m| m.short_name.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or("")
                            .to_string();
                        (short, col)
                    };
                    let row = CachedEntityRow {
                        eid,
                        label,
                        faction_short: f_short,
                        faction_color: f_col,
                        icon,
                    };
                    if world.wreck_entities.contains(&eid) {
                        wrecks.push(row);
                        continue;
                    }
                    match kind {
                        LiveObjectKind::Vault => vaults.push(row),
                        LiveObjectKind::Station => stations.push(row),
                        LiveObjectKind::ShipExtraLarge | LiveObjectKind::ShipLarge => {
                            capitals.push(row)
                        }
                        LiveObjectKind::ShipMedium => mediums.push(row),
                        LiveObjectKind::ShipSmall | LiveObjectKind::ShipExtraSmall => {
                            smalls.push(row)
                        }
                        LiveObjectKind::Satellite => satellites.push(row),
                    }
                }

                vaults.sort_by(|a, b| {
                    let oa = a.icon == IconId::VaultOpened;
                    let ob = b.icon == IconId::VaultOpened;
                    oa.cmp(&ob)
                        .then_with(|| a.label.cmp(&b.label))
                        .then_with(|| a.eid.cmp(&b.eid))
                });
                for list in [
                    &mut stations,
                    &mut capitals,
                    &mut mediums,
                    &mut smalls,
                    &mut satellites,
                    &mut wrecks,
                ] {
                    list.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.eid.cmp(&b.eid)));
                }

                self.entity_cache = Some(SectorEntityCache {
                    key: cache_key,
                    vaults,
                    stations,
                    capitals,
                    mediums,
                    smalls,
                    satellites,
                    wrecks,
                });
            }

            if let Some(cache) = self.entity_cache.as_ref() {
                let groups: [(EntityGroupKind, &[CachedEntityRow], bool); 7] = [
                    (EntityGroupKind::Vaults, &cache.vaults, true),
                    (EntityGroupKind::Stations, &cache.stations, true),
                    (EntityGroupKind::Capitals, &cache.capitals, false),
                    (EntityGroupKind::MediumShips, &cache.mediums, false),
                    (EntityGroupKind::SmallShips, &cache.smalls, false),
                    (EntityGroupKind::Satellites, &cache.satellites, false),
                    (EntityGroupKind::Wrecks, &cache.wrecks, false),
                ];

                const VIRTUAL_ROW_H: f32 = 25.0;
                const VIRTUAL_MAX_H: f32 = 280.0;

                for (group_kind, items, default_open) in groups {
                    if items.is_empty() {
                        continue;
                    }
                    let is_wreck_group = group_kind == EntityGroupKind::Wrecks;
                    let header_color = if is_wreck_group {
                        theme::WRECK_SLATE
                    } else if group_kind == EntityGroupKind::Vaults {
                        if items.iter().any(|i| i.icon == IconId::VaultClosed) {
                            theme::VAULT_CLOSED
                        } else {
                            theme::VAULT_OPENED
                        }
                    } else {
                        theme::TEXT_SECONDARY
                    };
                    egui::CollapsingHeader::new(
                        egui::RichText::new(group_kind.header_text(items.len(), tr))
                            .size(11.0)
                            .strong()
                            .color(header_color),
                    )
                    .id_salt(("group", group_kind.stable_id()))
                    .default_open(default_open || !q.is_empty())
                    .show(ui, |ui| {
                        let list_h =
                            ((items.len() as f32) * (VIRTUAL_ROW_H + 3.0)).min(VIRTUAL_MAX_H);
                        egui::ScrollArea::vertical()
                            .id_salt(("vlist", sector.id, group_kind.stable_id()))
                            .max_height(list_h)
                            .auto_shrink([false, true])
                            .show_rows(ui, VIRTUAL_ROW_H, items.len(), |ui, row_range| {
                                for item in &items[row_range] {
                                    let is_sel = selected_entity == Some(item.eid);
                                    if selectable_object_row(
                                        ui,
                                        &item.label,
                                        &item.faction_short,
                                        item.faction_color,
                                        is_sel,
                                        Some(item.icon),
                                        is_wreck_group,
                                    ) {
                                        resp.entity_clicked = Some(item.eid);
                                    }
                                }
                            });
                    });
                }
            }
        }
    }
}

fn show_2d_sector_dashboard(
    ui: &mut egui::Ui,
    sector: &Sector,
    universe: &Universe,
    world: Option<&World>,
    resp: &mut SectorPanelResponse,
    tr: Tr,
) {
    // ── A. Live Activity KPI Cards ────────────────────────────────────────
    if let Some(w) = world {
        let player_fid = universe.faction_strings.get("player").copied();
        let (mut stations, mut ships, mut player_assets) = (0usize, 0usize, 0usize);
        let (mut wharfs, mut shipyards, mut trades) = (0usize, 0usize, 0usize);
        let (mut vaults_closed, mut vaults_opened) = (0usize, 0usize);
        let mut sector_vaults: Vec<(EntityId, bool)> = Vec::new();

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
                        wharfs += 1;
                    }
                    if w.shipyard_stations.contains(&eid) {
                        shipyards += 1;
                    }
                    if w.trade_stations.contains(&eid) {
                        trades += 1;
                    }
                }
                Some(LiveObjectKind::Vault) => {
                    let is_opened = w.vault_state_of(eid).is_some_and(|v| v.is_opened);
                    if is_opened {
                        vaults_opened += 1;
                    } else {
                        vaults_closed += 1;
                    }
                    sector_vaults.push((eid, is_opened));
                }
                Some(k) if k.is_ship() => ships += 1,
                Some(_) | None => {}
            }
        }

        ui.columns(3, |cols| {
            kpi_tile(
                &mut cols[0],
                tr.panel_kpi_stations,
                stations,
                theme::TEXT_PRIMARY,
            );
            kpi_tile(&mut cols[1], tr.panel_kpi_ships, ships, theme::TEXT_PRIMARY);
            kpi_tile(
                &mut cols[2],
                tr.panel_kpi_player,
                player_assets,
                if player_assets > 0 {
                    theme::PLAYER_CYAN
                } else {
                    theme::TEXT_MUTED
                },
            );
        });

        if shipyards > 0 || wharfs > 0 || trades > 0 || vaults_closed > 0 || vaults_opened > 0 {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if shipyards > 0 {
                    theme::pill_badge(
                        ui,
                        &format!(
                            "{}{}",
                            tr.map_badge_shipyard,
                            if shipyards > 1 {
                                format!(" ×{shipyards}")
                            } else {
                                String::new()
                            }
                        ),
                        theme::ACCENT,
                    );
                }
                if wharfs > 0 {
                    theme::pill_badge(
                        ui,
                        &format!(
                            "{}{}",
                            tr.map_badge_wharf,
                            if wharfs > 1 {
                                format!(" ×{wharfs}")
                            } else {
                                String::new()
                            }
                        ),
                        theme::SUCCESS_GREEN,
                    );
                }
                if trades > 0 {
                    theme::pill_badge(
                        ui,
                        &format!(
                            "{}{}",
                            tr.panel_badge_trade_station,
                            if trades > 1 {
                                format!(" ×{trades}")
                            } else {
                                String::new()
                            }
                        ),
                        theme::WARN_AMBER,
                    );
                }
                if vaults_closed > 0 {
                    theme::pill_badge(
                        ui,
                        &format!("◆ {}", tr.plural_vaults(vaults_closed)),
                        theme::VAULT_CLOSED,
                    );
                }
                if vaults_opened > 0 {
                    theme::pill_badge(
                        ui,
                        &tr.fmt1(tr.map_badge_opened_count, vaults_opened),
                        theme::VAULT_OPENED,
                    );
                }
            });
        }

        if !sector_vaults.is_empty() {
            sector_vaults.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
            ui.add_space(8.0);
            theme::card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                theme::section_label(ui, &tr.fmt1(tr.panel_section_vaults, sector_vaults.len()));
                ui.add_space(4.0);
                for &(eid, is_opened) in &sector_vaults {
                    let label = crate::colors::resolve_entity_label_tr(w, universe, eid, tr);
                    let remaining_pickups =
                        w.vault_state_of(eid).map_or(0, |v| v.remaining_pickups);
                    let (tag, col, icon) = if is_opened {
                        if remaining_pickups > 0 {
                            (
                                format!(
                                    "{} · {}",
                                    tr.vault_badge_opened,
                                    tr.plural_pickups(u64::from(remaining_pickups)),
                                ),
                                theme::VAULT_CLOSED,
                                IconId::VaultOpened,
                            )
                        } else {
                            (
                                tr.vault_badge_opened.to_string(),
                                theme::VAULT_OPENED,
                                IconId::VaultOpened,
                            )
                        }
                    } else {
                        (
                            tr.vault_badge_closed.to_string(),
                            theme::VAULT_CLOSED,
                            IconId::VaultClosed,
                        )
                    };
                    if selectable_object_row(ui, &label, &tag, col, false, Some(icon), false) {
                        resp.open_3d_clicked = true;
                        resp.entity_clicked = Some(eid);
                    }
                }
            });
        }
        ui.add_space(10.0);
    }

    // ── B. Sector Resources Card ──────────────────────────────────────────
    if let Some(raw_res) = universe.sector_resources.get(&sector.id) {
        let combined = combine_resources(raw_res);
        if !combined.is_empty() {
            theme::card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                theme::section_label(ui, tr.panel_section_resources);
                ui.add_space(4.0);
                for res in &combined {
                    let ware = crate::colors::resolve_ware_name(universe, &res.ware);
                    let tier_col = match res.tier {
                        ResourceTier::VeryHigh | ResourceTier::High => theme::SUCCESS_GREEN,
                        ResourceTier::Medium => theme::ACCENT,
                        ResourceTier::Low => theme::WARN_AMBER,
                        ResourceTier::VeryLow => theme::TEXT_MUTED,
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(ware)
                                .size(12.0)
                                .color(theme::TEXT_PRIMARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!("×{}", res.amount))
                                    .size(11.0)
                                    .monospace()
                                    .color(theme::TEXT_MUTED),
                            );
                            theme::pill_badge(ui, tr.resource_tier(&res.tier), tier_col);
                        });
                    });
                }
            });
            ui.add_space(10.0);
        }
    }

    // ── C. Clickable Jump Connections Card ────────────────────────────────
    theme::card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        let rows = classify_neighbour_connections(sector.id, universe);

        theme::section_label(ui, &tr.fmt1(tr.panel_section_connections, rows.len()));
        ui.add_space(4.0);

        if rows.is_empty() {
            ui.label(
                egui::RichText::new(tr.panel_no_connections)
                    .size(12.0)
                    .color(theme::TEXT_MUTED),
            );
        }

        for conn_row in &rows {
            if let Some(nb) = universe.sector(conn_row.neighbour_id) {
                let f_col = nb
                    .faction
                    .map(|fid| crate::colors::faction_color(universe, fid))
                    .unwrap_or(theme::TEXT_MUTED);
                let (arrow, arrow_col, tag, tag_col, name_col) = match conn_row.kind {
                    NeighbourConnKind::JumpgateActive => (
                        "→",
                        theme::GATE_BLUE,
                        tr.panel_conn_gate,
                        theme::TEXT_FAINT,
                        theme::TEXT_PRIMARY,
                    ),
                    NeighbourConnKind::JumpgateInactive => (
                        "⊘",
                        theme::WRECK_SLATE,
                        tr.panel_conn_inactive,
                        theme::WRECK_SLATE,
                        theme::TEXT_MUTED,
                    ),
                    NeighbourConnKind::SuperhighwayBidirectional => (
                        "⇔",
                        theme::GATE_GREEN,
                        tr.panel_conn_hwy,
                        theme::GATE_GREEN,
                        theme::TEXT_PRIMARY,
                    ),
                    NeighbourConnKind::SuperhighwayOutbound => (
                        "⇒",
                        theme::GATE_GREEN,
                        tr.panel_conn_hwy_out,
                        theme::GATE_GREEN,
                        theme::TEXT_PRIMARY,
                    ),
                    NeighbourConnKind::SuperhighwayInbound => (
                        "⇐",
                        theme::GATE_GREEN,
                        tr.panel_conn_hwy_in,
                        theme::GATE_GREEN,
                        theme::TEXT_PRIMARY,
                    ),
                };
                let is_active = conn_row.kind != NeighbourConnKind::JumpgateInactive;

                // Reserve a background shape slot BEFORE painting row text so the
                // hover fill renders cleanly behind the label and direction arrow.
                let bg_idx = ui.painter().add(egui::Shape::Noop);
                let row = egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(arrow)
                                    .size(12.0)
                                    .strong()
                                    .color(arrow_col),
                            );
                            ui.label(egui::RichText::new("●").size(8.5).color(if is_active {
                                f_col
                            } else {
                                theme::with_alpha(f_col, 110)
                            }));
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&nb.name).size(12.5).color(name_col),
                                )
                                .truncate()
                                .selectable(false),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(tag)
                                            .size(9.5)
                                            .monospace()
                                            .color(tag_col),
                                    );
                                },
                            );
                        });
                    });

                let interact = row.response.interact(Sense::click());
                if interact.hovered() {
                    ui.painter().set(
                        bg_idx,
                        egui::Shape::Rect(egui::epaint::RectShape::new(
                            row.response.rect,
                            CornerRadius::same(5),
                            theme::BG_HOVER,
                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                            egui::StrokeKind::Inside,
                        )),
                    );
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if interact.clicked() {
                    resp.jump_to_sector = Some(conn_row.neighbour_id);
                }
            }
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NeighbourConnKind {
    SuperhighwayBidirectional,
    SuperhighwayOutbound,
    SuperhighwayInbound,
    JumpgateActive,
    JumpgateInactive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NeighbourConnectionRow {
    pub neighbour_id: SectorId,
    pub kind: NeighbourConnKind,
}

/// Build distinct connection rows per neighbour sector, accurately distinguishing
/// outbound-only (`⇒`), inbound-only (`⇐`), and bidirectional (`⇔`) superhighways
/// as well as active vs inactive jumpgates.
pub(crate) fn classify_neighbour_connections(
    sector_id: SectorId,
    universe: &Universe,
) -> Vec<NeighbourConnectionRow> {
    let conns = universe.connections_for(sector_id);
    let mut neighbours: Vec<SectorId> = universe.neighbour_ids(sector_id);
    neighbours.sort_by_key(|id| id.0);
    neighbours.dedup();

    let mut rows = Vec::new();
    for nb_id in neighbours {
        let mut has_sh_out = false;
        let mut has_sh_in = false;
        let mut has_gate_active = false;
        let mut has_gate_inactive = false;

        for c in &conns {
            let matches_pair =
                (c.from == sector_id && c.to == nb_id) || (c.from == nb_id && c.to == sector_id);
            if !matches_pair {
                continue;
            }
            match c.gate_type {
                GateType::Superhighway => {
                    if c.from == sector_id && c.to == nb_id {
                        has_sh_out = true;
                    }
                    if c.from == nb_id && c.to == sector_id {
                        has_sh_in = true;
                    }
                }
                GateType::Standard => {
                    if c.active {
                        has_gate_active = true;
                    } else {
                        has_gate_inactive = true;
                    }
                }
            }
        }

        if has_sh_out && has_sh_in {
            rows.push(NeighbourConnectionRow {
                neighbour_id: nb_id,
                kind: NeighbourConnKind::SuperhighwayBidirectional,
            });
        } else if has_sh_out {
            rows.push(NeighbourConnectionRow {
                neighbour_id: nb_id,
                kind: NeighbourConnKind::SuperhighwayOutbound,
            });
        } else if has_sh_in {
            rows.push(NeighbourConnectionRow {
                neighbour_id: nb_id,
                kind: NeighbourConnKind::SuperhighwayInbound,
            });
        }

        if has_gate_active {
            rows.push(NeighbourConnectionRow {
                neighbour_id: nb_id,
                kind: NeighbourConnKind::JumpgateActive,
            });
        } else if has_gate_inactive {
            rows.push(NeighbourConnectionRow {
                neighbour_id: nb_id,
                kind: NeighbourConnKind::JumpgateInactive,
            });
        }
    }

    rows.sort_by_key(|r| {
        let is_inactive = r.kind == NeighbourConnKind::JumpgateInactive;
        (is_inactive, r.neighbour_id.0, r.kind)
    });
    rows
}

fn kpi_tile(ui: &mut egui::Ui, label: &str, value: usize, val_color: Color32) {
    theme::card_frame()
        .inner_margin(Margin::symmetric(8, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.label(
                    egui::RichText::new(theme::fmt_thousands(value as u64))
                        .size(16.0)
                        .monospace()
                        .strong()
                        .color(val_color),
                );
                ui.label(
                    egui::RichText::new(label)
                        .size(9.5)
                        .strong()
                        .color(theme::TEXT_MUTED),
                );
            });
        });
}

fn render_selected_entity_card(
    ui: &mut egui::Ui,
    eid: EntityId,
    world: &World,
    universe: &Universe,
    fid_to_str: &HashMap<FactionId, &str>,
    resp: &mut SectorPanelResponse,
    tr: Tr,
) {
    theme::selected_card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());

        // Top row: SELECTED tag + Clear button
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(tr.panel_selected_target)
                    .size(10.0)
                    .strong()
                    .color(theme::SELECTION),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("✕").size(10.0).color(theme::TEXT_MUTED),
                        )
                        .fill(theme::BG_WIDGET)
                        .corner_radius(CornerRadius::same(4))
                        .min_size(Vec2::new(20.0, 18.0)),
                    )
                    .on_hover_text(tr.panel_clear_selection_tip)
                    .clicked()
                {
                    resp.clear_selection_clicked = true;
                }
            });
        });

        // Parent back button if inspecting a docked ship
        if let Some(parent) = world.parent_of(eid) {
            let parent_label =
                crate::colors::resolve_entity_label_without_code_tr(world, universe, parent, tr);
            ui.add_space(4.0);
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(tr.fmt1(tr.panel_docked_at, &parent_label))
                            .size(11.5)
                            .color(theme::ACCENT),
                    )
                    .fill(theme::ACCENT_SOFT)
                    .stroke(Stroke::new(1.0, theme::with_alpha(theme::ACCENT, 110)))
                    .corner_radius(CornerRadius::same(5)),
                )
                .clicked()
            {
                resp.back_to_parent_clicked = true;
            }
        }

        ui.add_space(4.0);
        let name = crate::colors::resolve_entity_label_without_code_tr(world, universe, eid, tr);
        let code = world.codes.get(&eid).map(String::as_str);
        ui.label(
            egui::RichText::new(&name)
                .size(14.5)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );

        // Badges row: code + role/kind + wreck + vault status/discovery
        ui.add_space(3.0);
        let vault_state = world.vault_state_of(eid);
        let is_vault =
            matches!(world.kinds.get(&eid), Some(LiveObjectKind::Vault)) || vault_state.is_some();
        ui.horizontal_wrapped(|ui| {
            if let Some(c) = code {
                theme::pill_badge(ui, c, theme::TEXT_SECONDARY);
            }
            if is_vault {
                let is_opened = vault_state.is_some_and(|v| v.is_opened);
                theme::pill_badge(
                    ui,
                    if is_opened {
                        tr.vault_badge_opened
                    } else {
                        tr.vault_badge_closed
                    },
                    if is_opened {
                        theme::VAULT_OPENED
                    } else {
                        theme::VAULT_CLOSED
                    },
                );
                let subtype = vault_state
                    .map(|v| tr.vault_kind(&v.kind))
                    .unwrap_or(tr.vault_data);
                theme::pill_badge(ui, subtype, theme::ACCENT);
                if let Some(vs) = vault_state {
                    if vs.known_to_player {
                        theme::pill_badge(ui, tr.vault_discovered, theme::SUCCESS_GREEN);
                    } else {
                        theme::pill_badge(ui, tr.vault_undiscovered, theme::TEXT_MUTED);
                    }
                }
            } else if let Some(kind) = world.kinds.get(&eid) {
                let macro_name = world.names.get(&eid).map(String::as_str).unwrap_or("");
                let owner_str = world
                    .factions
                    .get(&eid)
                    .and_then(|f| fid_to_str.get(f).copied());
                let icon =
                    classify_live_entity(world, universe, eid, kind.clone(), macro_name, owner_str);
                theme::pill_badge(ui, tr.icon_role(icon), theme::ACCENT);
            }
            if world.wreck_entities.contains(&eid) {
                theme::pill_badge(ui, tr.search_badge_wreck, theme::DANGER_RED);
            }
        });

        ui.add_space(5.0);
        if !is_vault && let Some(&fid) = world.factions.get(&eid) {
            let f_col = crate::colors::faction_color(universe, fid);
            let f_name = crate::colors::faction_name(universe, fid, tr);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("●").size(9.0).color(f_col));
                ui.label(egui::RichText::new(f_name).size(12.0).color(f_col));
            });
        }
        if let Some(&pos) = world.positions.get(&eid) {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!(
                        "X {:+.1}  Y {:+.1}  Z {:+.1} km",
                        pos.x, pos.y, pos.z
                    ))
                    .size(11.0)
                    .monospace()
                    .color(theme::TEXT_MUTED),
                )
                .wrap(),
            );
        }

        // Vaults show their dedicated VAULT STATUS section; wrecks show salvageable
        // scrap; operational ships and stations show Shield & Hull bars (+ Cargo for ships).
        if is_vault {
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            render_vault_status_section(ui, vault_state, universe, tr);
        } else if world.wreck_entities.contains(&eid) {
            let scrap = world.resolve_wreck_scrap(eid, universe);
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            render_wreck_scrap_section(ui, &scrap, world.kinds.get(&eid), universe, tr);
        } else {
            if let Some(health) = world.resolve_health(eid, universe) {
                ui.add_space(7.0);
                render_health_bars(ui, health, tr);
            }

            if let Some(cargo) = world.resolve_ship_cargo(eid, universe) {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                render_ship_cargo_section(ui, &cargo, universe, tr);
            }
        }

        // Trade Offers (stations and auxiliary resupply ships)
        let offers = world.trade_offers_of(eid);
        if !offers.is_empty() {
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            theme::section_label(ui, &tr.fmt1(tr.panel_section_trade_offers, offers.len()));
            ui.add_space(3.0);
            render_trade_section(ui, offers, universe, tr);
        }

        // Docked children
        let kids = world.children_of(eid);
        if !kids.is_empty() {
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            egui::CollapsingHeader::new(
                egui::RichText::new(tr.fmt1(tr.panel_section_docked_ships, kids.len()))
                    .size(11.0)
                    .strong()
                    .color(theme::TEXT_SECONDARY),
            )
            .id_salt(("docked-list", eid))
            .default_open(kids.len() <= 8)
            .show(ui, |ui| {
                for &cid in kids {
                    let clabel = crate::colors::resolve_entity_label_tr(world, universe, cid, tr);
                    let f_col = world
                        .factions
                        .get(&cid)
                        .copied()
                        .map(|fid| crate::colors::faction_color(universe, fid))
                        .unwrap_or(theme::TEXT_MUTED);
                    let ckind = world
                        .kinds
                        .get(&cid)
                        .cloned()
                        .unwrap_or(LiveObjectKind::ShipSmall);
                    let cmacro = world.names.get(&cid).map(String::as_str).unwrap_or("");
                    let cowner = world
                        .factions
                        .get(&cid)
                        .and_then(|f| fid_to_str.get(f).copied());
                    let cicon = classify_live_entity(world, universe, cid, ckind, cmacro, cowner);
                    if selectable_object_row(ui, &clabel, "", f_col, false, Some(cicon), false) {
                        resp.entity_clicked = Some(cid);
                    }
                }
            });
        }
    });
}

fn render_selected_static_card(
    ui: &mut egui::Ui,
    obj: &map_domain::objects::StaticObject,
    universe: &Universe,
    resp: &mut SectorPanelResponse,
    tr: Tr,
) {
    theme::selected_card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(tr.panel_selected_object)
                    .size(10.0)
                    .strong()
                    .color(theme::SELECTION),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("✕").size(10.0).color(theme::TEXT_MUTED),
                        )
                        .fill(theme::BG_WIDGET)
                        .corner_radius(CornerRadius::same(4))
                        .min_size(Vec2::new(20.0, 18.0)),
                    )
                    .on_hover_text(tr.panel_clear_selection_tip)
                    .clicked()
                {
                    resp.clear_selection_clicked = true;
                }
            });
        });

        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(tr.format_static_object_name(&obj.name))
                .size(14.5)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            let kind_col = match obj.kind {
                StaticObjectKind::Highway => theme::GATE_GREEN,
                StaticObjectKind::Gate if obj.is_inactive() => theme::WRECK_SLATE,
                StaticObjectKind::Gate => theme::GATE_BLUE,
                _ => theme::ACCENT,
            };
            theme::pill_badge(ui, tr.static_kind(&obj.kind), kind_col);
            if obj.is_inactive() {
                theme::pill_badge(ui, tr.panel_conn_inactive, theme::WRECK_SLATE);
            }
            if let Some(f) = obj.faction {
                theme::pill_badge(
                    ui,
                    crate::colors::faction_name(universe, f, tr),
                    crate::colors::faction_color(universe, f),
                );
            }
        });

        ui.add_space(5.0);
        ui.label(
            egui::RichText::new(format!(
                "X {:+.1}   Y {:+.1}   Z {:+.1} km",
                obj.position.x, obj.position.y, obj.position.z
            ))
            .size(11.0)
            .monospace()
            .color(theme::TEXT_MUTED),
        );
        if let Some((pitch, yaw, roll)) = obj.rotation {
            ui.label(
                egui::RichText::new(tr.fmt3(
                    tr.panel_rotation,
                    format!("{pitch:.1}"),
                    format!("{yaw:.1}"),
                    format!("{roll:.1}"),
                ))
                .size(10.5)
                .monospace()
                .color(theme::TEXT_FAINT),
            );
        }
        if !obj.details.is_empty() {
            ui.add_space(4.0);
            for (k, v) in &obj.details {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!("{}:", tr.static_detail_key(k)))
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                    ui.label(
                        egui::RichText::new(tr.static_detail_value(v))
                            .size(11.5)
                            .color(theme::TEXT_SECONDARY),
                    );
                });
            }
        }
    });
}

/// Full-width clickable list row with inline vector mini-icon, clean truncation,
/// right-aligned tag, hover highlight, and amber-gold selected state.
fn selectable_object_row(
    ui: &mut egui::Ui,
    label: &str,
    tag: &str,
    accent: Color32,
    selected: bool,
    icon: Option<crate::renderer::atlas::IconId>,
    wreck: bool,
) -> bool {
    // Reserve a background shape slot BEFORE painting row contents so both
    // selected and hover fills render cleanly behind the icon and text.
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let frame = egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Inline crisp vector icon (14×14 px)
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                if let Some(ic) = icon {
                    let col = if selected { theme::SELECTION } else { accent };
                    icons::draw_mini_icon(ui.painter(), ic, icon_rect.center(), 5.5, col, wreck);
                } else {
                    ui.painter().circle_stroke(
                        icon_rect.center(),
                        4.5,
                        Stroke::new(1.5, if selected { theme::SELECTION } else { accent }),
                    );
                }

                let text_col = if selected {
                    theme::SELECTION
                } else if wreck {
                    theme::WRECK_SLATE
                } else {
                    theme::TEXT_PRIMARY
                };
                if !tag.is_empty() {
                    let rest_w = ui.available_width().max(1.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(rest_w, 16.0),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.label(
                                egui::RichText::new(tag)
                                    .size(9.5)
                                    .monospace()
                                    .strong()
                                    .color(theme::with_alpha(accent, 210)),
                            );
                            let label_w = ui.available_width().max(0.0);
                            ui.allocate_ui_with_layout(
                                Vec2::new(label_w, 16.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(label).size(12.0).color(text_col),
                                        )
                                        .truncate()
                                        .selectable(false),
                                    );
                                },
                            );
                        },
                    );
                } else {
                    ui.add(
                        egui::Label::new(egui::RichText::new(label).size(12.0).color(text_col))
                            .truncate()
                            .selectable(false),
                    );
                }
            });
        });

    let resp = frame.response.interact(Sense::click());
    if selected {
        ui.painter().set(
            bg_idx,
            egui::Shape::Rect(egui::epaint::RectShape::new(
                frame.response.rect,
                CornerRadius::same(5),
                theme::SELECTION_SOFT,
                Stroke::new(1.0, theme::with_alpha(theme::SELECTION, 140)),
                egui::StrokeKind::Inside,
            )),
        );
    } else if resp.hovered() {
        ui.painter().set(
            bg_idx,
            egui::Shape::Rect(egui::epaint::RectShape::new(
                frame.response.rect,
                CornerRadius::same(5),
                theme::BG_HOVER,
                Stroke::new(1.0, theme::BORDER_SUBTLE),
                egui::StrokeKind::Inside,
            )),
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked()
}

fn fmt_thousands(n: i64) -> String {
    let sign = if n < 0 { "-" } else { "" };
    format!("{sign}{}", theme::fmt_thousands(n.unsigned_abs()))
}

fn fmt_compact_stat(v: f32) -> String {
    let v = v.max(0.0);
    if v >= 1_000_000.0 {
        format!("{:.2}M", v / 1_000_000.0)
    } else if v >= 10_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else {
        theme::fmt_thousands(v.round() as u64)
    }
}

/// Shield bar accent — crisp cyan-blue matching X4's tactical HUD.
const SHIELD_BLUE: Color32 = Color32::from_rgb(76, 178, 255);

fn hull_bar_color(frac: f32) -> Color32 {
    if frac < 0.35 {
        theme::DANGER_RED
    } else if frac < 0.70 {
        theme::WARN_AMBER
    } else {
        theme::SUCCESS_GREEN
    }
}

fn render_integrity_bar(
    ui: &mut egui::Ui,
    label: &str,
    frac: f32,
    color: Color32,
    right_text: &str,
    tooltip: &str,
) {
    let frac = frac.clamp(0.0, 1.0);
    let inner = ui
        .vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.5;
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(label)
                        .size(9.5)
                        .strong()
                        .color(theme::TEXT_SECONDARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(right_text)
                            .size(10.0)
                            .monospace()
                            .strong()
                            .color(color),
                    );
                });
            });
            let bar_w = ui.available_width().max(40.0);
            let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 6.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(bar_rect, CornerRadius::same(3), theme::BG_DARK);
            painter.rect_stroke(
                bar_rect,
                CornerRadius::same(3),
                Stroke::new(0.75, theme::BORDER_SUBTLE),
                egui::StrokeKind::Inside,
            );
            if frac > 0.0 {
                let fill_w = (bar_rect.width() * frac).max(2.0).min(bar_rect.width());
                let fill_rect =
                    egui::Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_rect.height()));
                painter.rect_filled(
                    fill_rect,
                    CornerRadius::same(3),
                    theme::with_alpha(color, 220),
                );
            }
        })
        .response;
    inner.on_hover_text(tooltip);
}

fn render_health_bars(ui: &mut egui::Ui, health: ResolvedHealth, tr: Tr) {
    // Shield bar on top (matches X4 HUD), shown when entity has shield capacity.
    if let Some(s_frac) = health.shield_fraction() {
        let pct = (s_frac * 100.0).round() as i32;
        let right = format!(
            "{pct}% · {} / {}",
            fmt_compact_stat(health.shield_current),
            fmt_compact_stat(health.shield_max),
        );
        let tip = tr.fmt3(
            tr.panel_shield_tip,
            theme::fmt_thousands(health.shield_current.round().max(0.0) as u64),
            theme::fmt_thousands(health.shield_max.round().max(0.0) as u64),
            pct,
        );
        render_integrity_bar(ui, tr.panel_shield, s_frac, SHIELD_BLUE, &right, &tip);
        ui.add_space(5.0);
    }

    // Hull bar below shield.
    if let Some(h_frac) = health.hull_fraction() {
        let pct = (h_frac * 100.0).round() as i32;
        let col = hull_bar_color(h_frac);
        let right = format!(
            "{pct}% · {} / {}",
            fmt_compact_stat(health.hull_current),
            fmt_compact_stat(health.hull_max),
        );
        let tip = tr.fmt3(
            tr.panel_hull_tip,
            theme::fmt_thousands(health.hull_current.round().max(0.0) as u64),
            theme::fmt_thousands(health.hull_max.round().max(0.0) as u64),
            pct,
        );
        render_integrity_bar(ui, tr.panel_hull, h_frac, col, &right, &tip);
    }
}

fn render_vault_status_section(
    ui: &mut egui::Ui,
    vault_state: Option<&map_domain::world::VaultState>,
    universe: &Universe,
    tr: Tr,
) {
    theme::section_label(ui, tr.panel_vault_status);
    ui.add_space(4.0);

    let Some(vs) = vault_state else {
        ui.label(
            egui::RichText::new(tr.panel_vault_no_details)
                .size(11.5)
                .color(theme::TEXT_MUTED),
        );
        return;
    };

    let kv_row = |ui: &mut egui::Ui, key: &str, val: &str, val_col: Color32| {
        let row_w = ui.available_width().max(1.0);
        ui.allocate_ui_with_layout(
            Vec2::new(row_w, 17.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(val).size(11.0).strong().color(val_col))
                        .truncate()
                        .selectable(false),
                );
                let left_w = ui.available_width().max(0.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, 17.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(key).size(11.0).color(theme::TEXT_MUTED),
                            )
                            .truncate()
                            .selectable(false),
                        );
                    },
                );
            },
        );
    };

    let (state_txt, state_col) = if vs.is_opened {
        (
            if vs.has_unlocked_tag {
                tr.panel_vault_state_unlocked
            } else {
                tr.panel_vault_state_cleared
            },
            theme::VAULT_OPENED,
        )
    } else {
        (tr.panel_vault_state_sealed, theme::VAULT_CLOSED)
    };
    kv_row(ui, tr.panel_vault_field_state, state_txt, state_col);

    let pickups_txt = if vs.remaining_pickups == 0 {
        tr.panel_vault_pickups_none.to_string()
    } else {
        tr.fmt1(tr.panel_vault_pickups_remaining, vs.remaining_pickups)
    };
    kv_row(
        ui,
        tr.panel_vault_field_pickups,
        &pickups_txt,
        if vs.remaining_pickups > 0 {
            theme::VAULT_CLOSED
        } else {
            theme::TEXT_MUTED
        },
    );

    kv_row(
        ui,
        tr.panel_vault_field_data_leak,
        if vs.has_data_leak {
            tr.panel_vault_leak_active
        } else {
            tr.panel_vault_leak_cleared
        },
        if vs.has_data_leak {
            theme::ACCENT
        } else {
            theme::TEXT_MUTED
        },
    );

    if !vs.blueprint_ids.is_empty() {
        ui.add_space(5.0);
        ui.label(
            egui::RichText::new(tr.fmt1(tr.panel_vault_blueprints, vs.blueprint_ids.len()))
                .size(10.0)
                .strong()
                .color(theme::TEXT_MUTED),
        );
        ui.add_space(2.0);
        for bp_id in &vs.blueprint_ids {
            let bp_name = crate::colors::resolve_ware_name(universe, bp_id);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("◆ {bp_name}"))
                        .size(11.0)
                        .color(theme::VAULT_CLOSED),
                )
                .wrap(),
            );
        }
    }
}

fn render_wreck_scrap_section(
    ui: &mut egui::Ui,
    scrap: &[WreckScrapEntry],
    kind: Option<&LiveObjectKind>,
    universe: &Universe,
    tr: Tr,
) {
    let salvage_mode = kind.and_then(|k| match k {
        LiveObjectKind::ShipExtraSmall | LiveObjectKind::ShipSmall | LiveObjectKind::ShipMedium => {
            Some((
                tr.panel_scrap_towable,
                theme::SUCCESS_GREEN,
                tr.panel_scrap_towable_tip,
            ))
        }
        LiveObjectKind::ShipLarge | LiveObjectKind::ShipExtraLarge | LiveObjectKind::Station => {
            Some((
                tr.panel_scrap_dismantle,
                theme::WARN_AMBER,
                tr.panel_scrap_dismantle_tip,
            ))
        }
        LiveObjectKind::Vault | LiveObjectKind::Satellite => None,
    });

    ui.horizontal(|ui| {
        theme::section_label(ui, tr.panel_section_scrap);
        if let Some((badge, color, tip)) = salvage_mode
            && !scrap.is_empty()
        {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.scope(|ui| {
                    theme::pill_badge(ui, badge, color);
                })
                .response
                .on_hover_text(tip);
            });
        }
    });
    ui.add_space(4.0);

    if scrap.is_empty() {
        ui.label(
            egui::RichText::new(tr.panel_scrap_none)
                .size(11.0)
                .italics()
                .color(theme::TEXT_MUTED),
        );
        return;
    }

    for entry in scrap {
        let ware_name = crate::colors::resolve_ware_name(universe, &entry.ware_id);
        let amt_txt = theme::fmt_thousands(entry.amount);
        let bg_idx = ui.painter().add(egui::Shape::Noop);
        let frame_resp = egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(5, 3))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let right_reserve = ui.fonts_mut(|f| {
                        f.layout_no_wrap(
                            amt_txt.clone(),
                            egui::FontId::monospace(11.5),
                            theme::WARN_AMBER,
                        )
                        .size()
                        .x + 8.0
                    });
                    let name_max_w = (ui.available_width() - right_reserve).max(48.0);
                    let galley = theme::layout_truncated_text(
                        ui.painter(),
                        &ware_name,
                        egui::FontId::proportional(11.5),
                        theme::TEXT_PRIMARY,
                        name_max_w,
                    );
                    let galley_sz = galley.size();
                    let (name_rect, _) = ui.allocate_exact_size(
                        Vec2::new(name_max_w.min(galley_sz.x), galley_sz.y),
                        Sense::hover(),
                    );
                    ui.painter()
                        .galley(name_rect.min, galley, theme::TEXT_PRIMARY);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(&amt_txt)
                                .size(11.5)
                                .monospace()
                                .strong()
                                .color(theme::WARN_AMBER),
                        );
                    });
                });
            })
            .response;

        let hover_resp = frame_resp.interact(Sense::hover());
        if hover_resp.hovered() {
            ui.painter().set(
                bg_idx,
                egui::Shape::Rect(egui::epaint::RectShape::new(
                    frame_resp.rect,
                    CornerRadius::same(4),
                    theme::with_alpha(theme::BG_HOVER, 180),
                    Stroke::new(0.8, theme::BORDER_SUBTLE),
                    egui::StrokeKind::Inside,
                )),
            );
        }
        let unit_vol = universe
            .ware_volumes
            .get(&entry.ware_id)
            .copied()
            .unwrap_or(10);
        let total_vol = entry.amount.saturating_mul(unit_vol);
        let avg_val = lookup_ware_price(universe, &entry.ware_id)
            .filter(|wp| wp.average > 0)
            .map(|wp| {
                let total_cr = (entry.amount as u128).saturating_mul(wp.average as u128);
                let total_cr_i64 = total_cr.min(i64::MAX as u128) as i64;
                format!(
                    "\n{}",
                    tr.fmt1(tr.panel_est_value_avg, theme::format_credits(total_cr_i64))
                )
            })
            .unwrap_or_default();
        let method_line = salvage_mode
            .map(|(_, _, tip)| format!("\n{tip}"))
            .unwrap_or_default();
        let body = tr.fmt2(
            tr.panel_scrap_hover_body,
            theme::fmt_thousands(entry.amount),
            theme::fmt_thousands(total_vol),
        );
        hover_resp.on_hover_text(format!("{ware_name}\n{body}{avg_val}{method_line}"));
    }
}

fn render_ship_cargo_section(
    ui: &mut egui::Ui,
    cargo: &ResolvedShipCargo,
    universe: &Universe,
    tr: Tr,
) {
    ui.horizontal(|ui| {
        theme::section_label(
            ui,
            &if cargo.items.is_empty() {
                tr.panel_section_cargo.to_string()
            } else {
                tr.fmt1(tr.panel_section_cargo_count, cargo.items.len())
            },
        );
        if !cargo.storage_classes.is_empty() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for sc in cargo.storage_classes.iter().rev() {
                    theme::pill_badge(ui, tr.storage_class(*sc), theme::TEXT_SECONDARY);
                }
            });
        }
    });
    ui.add_space(4.0);

    if let Some(fill) = cargo.fill_fraction() {
        let pct = (fill * 100.0).round() as i32;
        let bar_col = if fill >= 0.90 {
            theme::WARN_AMBER
        } else {
            theme::ACCENT
        };
        let label = format!(
            "{} / {} m³",
            theme::fmt_thousands(cargo.used_volume),
            theme::fmt_thousands(cargo.max_volume),
        );
        let right = format!("{pct}%");
        let tip = tr.fmt3(
            tr.panel_cargo_space_tip,
            theme::fmt_thousands(cargo.used_volume),
            theme::fmt_thousands(cargo.max_volume),
            pct,
        );
        render_integrity_bar(ui, &label, fill, bar_col, &right, &tip);
        ui.add_space(5.0);
    }

    if cargo.items.is_empty() {
        ui.label(
            egui::RichText::new(tr.panel_cargo_empty)
                .size(11.0)
                .italics()
                .color(theme::TEXT_MUTED),
        );
        return;
    }

    let mut rows: Vec<(&map_domain::world::ResolvedCargoItem, String)> = cargo
        .items
        .iter()
        .map(|it| (it, crate::colors::resolve_ware_name(universe, &it.ware_id)))
        .collect();
    rows.sort_by(|a, b| {
        b.0.total_volume
            .cmp(&a.0.total_volume)
            .then_with(|| a.1.cmp(&b.1))
    });

    for (item, ware_name) in rows {
        let qty_txt = theme::fmt_thousands(item.amount);
        let vol_txt = format!("{} m³", theme::fmt_thousands(item.total_volume));
        let bg_idx = ui.painter().add(egui::Shape::Noop);
        let frame_resp = egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(5, 2))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    // Reserve right-hand space for amount + volume so ware name truncates cleanly.
                    let right_reserve = ui.fonts_mut(|f| {
                        let qw = f
                            .layout_no_wrap(
                                qty_txt.clone(),
                                egui::FontId::monospace(10.5),
                                theme::TEXT_PRIMARY,
                            )
                            .size()
                            .x;
                        let vw = f
                            .layout_no_wrap(
                                vol_txt.clone(),
                                egui::FontId::monospace(9.5),
                                theme::TEXT_MUTED,
                            )
                            .size()
                            .x;
                        qw + vw + 12.0
                    });
                    let name_max_w = (ui.available_width() - right_reserve).max(48.0);
                    let galley = theme::layout_truncated_text(
                        ui.painter(),
                        &ware_name,
                        egui::FontId::proportional(11.5),
                        theme::TEXT_PRIMARY,
                        name_max_w,
                    );
                    let galley_sz = galley.size();
                    let (name_rect, _) = ui.allocate_exact_size(
                        Vec2::new(name_max_w.min(galley_sz.x), galley_sz.y),
                        Sense::hover(),
                    );
                    ui.painter()
                        .galley(name_rect.min, galley, theme::TEXT_PRIMARY);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(
                            egui::RichText::new(&vol_txt)
                                .size(9.5)
                                .monospace()
                                .color(theme::TEXT_MUTED),
                        );
                        ui.label(
                            egui::RichText::new(&qty_txt)
                                .size(10.5)
                                .monospace()
                                .strong()
                                .color(theme::TEXT_PRIMARY),
                        );
                    });
                });
            })
            .response;

        let hover_resp = frame_resp.interact(Sense::hover());
        if hover_resp.hovered() {
            ui.painter().set(
                bg_idx,
                egui::Shape::Rect(egui::epaint::RectShape::new(
                    frame_resp.rect,
                    CornerRadius::same(4),
                    theme::with_alpha(theme::BG_HOVER, 180),
                    Stroke::new(0.8, theme::BORDER_SUBTLE),
                    egui::StrokeKind::Inside,
                )),
            );
        }
        let avg_val = lookup_ware_price(universe, &item.ware_id)
            .filter(|wp| wp.average > 0)
            .map(|wp| {
                let total_cr = (item.amount as u128).saturating_mul(wp.average as u128);
                let total_cr_i64 = total_cr.min(i64::MAX as u128) as i64;
                format!(
                    "\n{}",
                    tr.fmt1(tr.panel_est_value_avg, theme::format_credits(total_cr_i64))
                )
            })
            .unwrap_or_default();
        let body = tr.fmt3(
            tr.panel_cargo_hover_body,
            theme::fmt_thousands(item.amount),
            theme::fmt_thousands(item.total_volume),
            theme::fmt_thousands(item.unit_volume),
        );
        hover_resp.on_hover_text(format!("{ware_name}\n{body}{avg_val}"));
    }
}

struct PreparedTradeOffer<'a> {
    offer: &'a TradeOffer,
    ware_name: String,
    ware_price: Option<WarePrice>,
    eval: Option<DealEvaluation>,
}

fn lookup_ware_price(universe: &Universe, ware_id: &str) -> Option<WarePrice> {
    universe
        .ware_prices
        .get(ware_id)
        .or_else(|| universe.ware_prices.get(&ware_id.to_lowercase()))
        .copied()
}

/// Filter offers by direction, resolve display names & deal evaluations, and sort
/// so the best commercial deals for the player float to the top.
fn prepare_trade_offers<'a>(
    offers: &'a [TradeOffer],
    direction: TradeDirection,
    universe: &Universe,
) -> Vec<PreparedTradeOffer<'a>> {
    let mut list: Vec<PreparedTradeOffer<'a>> = offers
        .iter()
        .filter(|o| o.direction == direction)
        .map(|o| {
            let ware_name = crate::colors::resolve_ware_name(universe, &o.ware_id);
            let ware_price = lookup_ware_price(universe, &o.ware_id);
            let eval = ware_price.and_then(|wp| o.evaluate(wp));
            PreparedTradeOffer {
                offer: o,
                ware_name,
                ware_price,
                eval,
            }
        })
        .collect();

    list.sort_by(|a, b| match (a.eval, b.eval) {
        (Some(ea), Some(eb)) => eb
            .deal_score
            .total_cmp(&ea.deal_score)
            .then_with(|| eb.profit_pct.total_cmp(&ea.profit_pct))
            .then_with(|| a.ware_name.cmp(&b.ware_name))
            .then_with(|| a.offer.is_supply.cmp(&b.offer.is_supply)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a
            .ware_name
            .cmp(&b.ware_name)
            .then_with(|| a.offer.is_supply.cmp(&b.offer.is_supply)),
    });

    list
}

fn render_trade_section(ui: &mut egui::Ui, offers: &[TradeOffer], universe: &Universe, tr: Tr) {
    let buys = prepare_trade_offers(offers, TradeDirection::Buy, universe);
    let sells = prepare_trade_offers(offers, TradeDirection::Sell, universe);

    render_offer_group(ui, TradeDirection::Buy, theme::SUCCESS_GREEN, &buys, tr);
    render_offer_group(ui, TradeDirection::Sell, theme::WARN_AMBER, &sells, tr);
}

fn render_offer_group(
    ui: &mut egui::Ui,
    direction: TradeDirection,
    accent: Color32,
    offers: &[PreparedTradeOffer<'_>],
    tr: Tr,
) {
    if offers.is_empty() {
        return;
    }
    let (dir_id, header_tpl) = match direction {
        TradeDirection::Buy => ("buy", tr.panel_trade_buys),
        TradeDirection::Sell => ("sell", tr.panel_trade_sells),
    };
    egui::CollapsingHeader::new(
        egui::RichText::new(tr.fmt1(header_tpl, offers.len()))
            .size(11.0)
            .strong()
            .color(accent),
    )
    .id_salt(("trade-group", dir_id))
    .default_open(true)
    .show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        for (idx, item) in offers.iter().enumerate() {
            ui.push_id((dir_id, idx), |ui| {
                render_offer_row(ui, item, tr);
            });
        }
    });
}

fn render_offer_row(ui: &mut egui::Ui, item: &PreparedTradeOffer<'_>, tr: Tr) {
    let o = item.offer;
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let frame = egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(6, 4))
        .show(ui, |ui| {
            let row_w = ui.available_width().max(1.0);
            ui.set_width(row_w);
            ui.spacing_mut().item_spacing.y = 2.0;

            // Line 1: Ware name (+ optional SUP tag) on left, Unit Price + % Pill on right.
            // Lay out right-to-left first so the price & pill never clip at 260px panel width.
            ui.allocate_ui_with_layout(
                Vec2::new(row_w, 18.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;

                    if let Some(eval) = item.eval {
                        let tier_col = theme::deal_tier_color(eval.tier);
                        let pct_txt = theme::format_signed_pct_rounded(eval.price_delta_pct);
                        egui::Frame::new()
                            .fill(theme::with_alpha(tier_col, 28))
                            .stroke(Stroke::new(1.0, theme::with_alpha(tier_col, 95)))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(4, 1))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(pct_txt)
                                            .size(9.5)
                                            .monospace()
                                            .strong()
                                            .color(tier_col),
                                    )
                                    .selectable(false),
                                );
                            });
                    }

                    let price_col = item
                        .eval
                        .map(|e| theme::deal_tier_color(e.tier))
                        .unwrap_or(theme::TEXT_PRIMARY);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(theme::format_credits(o.price_cr_rounded()))
                                .size(11.0)
                                .monospace()
                                .strong()
                                .color(price_col),
                        )
                        .selectable(false),
                    );

                    let left_w = ui.available_width().max(0.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, 18.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let sup_reserve = if o.is_supply { 30.0 } else { 0.0 };
                            let name_max_w = (ui.available_width() - sup_reserve).max(16.0);
                            let name_galley = theme::layout_truncated_text(
                                ui.painter(),
                                &item.ware_name,
                                egui::FontId::proportional(11.5),
                                theme::TEXT_PRIMARY,
                                name_max_w,
                            );
                            ui.add(egui::Label::new(name_galley).selectable(false));

                            if o.is_supply {
                                egui::Frame::new()
                                    .fill(theme::with_alpha(theme::TEXT_MUTED, 24))
                                    .stroke(Stroke::new(
                                        1.0,
                                        theme::with_alpha(theme::TEXT_MUTED, 80),
                                    ))
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(Margin::symmetric(3, 0))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(tr.panel_trade_sup)
                                                    .size(8.5)
                                                    .monospace()
                                                    .strong()
                                                    .color(theme::TEXT_MUTED),
                                            )
                                            .selectable(false),
                                        );
                                    });
                            }
                        },
                    );
                },
            );

            // Line 2: Single clear quantity on left, compact player verdict on right.
            ui.allocate_ui_with_layout(
                Vec2::new(row_w, 15.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    if let Some(eval) = item.eval {
                        let verdict = format!(
                            "{} {}",
                            theme::deal_tier_glyph(eval.tier),
                            tr.deal_tier(&eval.tier),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(verdict)
                                    .size(10.0)
                                    .strong()
                                    .color(theme::deal_tier_color(eval.tier)),
                            )
                            .selectable(false),
                        );
                    }

                    let qty_left_w = ui.available_width().max(0.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(qty_left_w, 15.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let qty_txt = match o.direction {
                                TradeDirection::Buy => {
                                    tr.fmt1(tr.panel_trade_req_short, fmt_thousands(o.amount))
                                }
                                TradeDirection::Sell => {
                                    tr.fmt1(tr.panel_trade_avail_short, fmt_thousands(o.amount))
                                }
                            };
                            let qty_galley = theme::layout_truncated_text(
                                ui.painter(),
                                &qty_txt,
                                egui::FontId::monospace(10.5),
                                theme::TEXT_SECONDARY,
                                ui.available_width().max(16.0),
                            );
                            ui.add(egui::Label::new(qty_galley).selectable(false));
                        },
                    );
                },
            );
        });

    let resp = frame.response.interact(Sense::hover());
    let (bg_fill, bg_stroke) = if resp.hovered() {
        (theme::BG_HOVER, Stroke::new(1.0, theme::BORDER))
    } else {
        (theme::BG_PANEL, Stroke::new(1.0, theme::BORDER_SUBTLE))
    };
    ui.painter().set(
        bg_idx,
        egui::Shape::Rect(egui::epaint::RectShape::new(
            frame.response.rect,
            CornerRadius::same(5),
            bg_fill,
            bg_stroke,
            egui::StrokeKind::Inside,
        )),
    );
    resp.on_hover_ui(|ui| render_offer_tooltip(ui, item, tr));
}

fn render_offer_tooltip(ui: &mut egui::Ui, item: &PreparedTradeOffer<'_>, tr: Tr) {
    let o = item.offer;
    ui.set_max_width(280.0);
    ui.spacing_mut().item_spacing.y = 3.0;

    let title = if o.is_supply {
        tr.fmt1(tr.panel_trade_supply_title, &item.ware_name)
    } else {
        item.ware_name.clone()
    };
    ui.label(
        egui::RichText::new(title)
            .size(12.0)
            .strong()
            .color(theme::TEXT_PRIMARY),
    );

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(tr.panel_trade_unit_price)
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
        let price_col = item
            .eval
            .map(|e| theme::deal_tier_color(e.tier))
            .unwrap_or(theme::TEXT_PRIMARY);
        ui.label(
            egui::RichText::new(theme::format_credits_exact(o.price_cents))
                .size(11.0)
                .monospace()
                .strong()
                .color(price_col),
        );
    });

    if let Some(wp) = item.ware_price.filter(|wp| wp.average > 0) {
        ui.label(
            egui::RichText::new(tr.fmt3(
                tr.panel_trade_price_range,
                theme::fmt_thousands(wp.min),
                theme::fmt_thousands(wp.average),
                theme::fmt_thousands(wp.max),
            ))
            .size(10.5)
            .monospace()
            .color(theme::TEXT_SECONDARY),
        );

        if let Some(eval) = item.eval {
            let tier_col = theme::deal_tier_color(eval.tier);
            let is_shortage = o.direction == TradeDirection::Buy
                && wp.max > 0
                && o.price_cr() > wp.max as f64 + 0.01;
            let delta_tpl = if is_shortage {
                tr.panel_trade_vs_avg_shortage
            } else {
                tr.panel_trade_vs_avg
            };
            ui.label(
                egui::RichText::new(tr.fmt1(
                    delta_tpl,
                    theme::format_signed_pct_tenths(eval.price_delta_pct),
                ))
                .size(10.5)
                .monospace()
                .strong()
                .color(tier_col),
            );
            ui.label(
                egui::RichText::new(tr.deal_verdict(o.direction, eval.tier))
                    .size(11.0)
                    .color(tier_col),
            );
        }
    }

    let qty_tpl = match o.direction {
        TradeDirection::Buy => tr.panel_trade_required_total,
        TradeDirection::Sell => tr.panel_trade_available_total,
    };
    ui.label(
        egui::RichText::new(tr.fmt2(
            qty_tpl,
            fmt_thousands(o.amount),
            theme::format_credits(o.total_value_cr_rounded()),
        ))
        .size(10.5)
        .monospace()
        .color(theme::TEXT_SECONDARY),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_handles_no_selection() {
        let _panel = SectorPanel::default();
    }

    #[test]
    fn strip_macro_removes_suffix_and_underscores() {
        assert_eq!(
            crate::colors::strip_macro("cluster_709_sector001_macro"),
            "cluster 709 sector001"
        );
        assert_eq!(
            crate::colors::strip_macro("argon_prime_macro"),
            "argon prime"
        );
        assert_eq!(crate::colors::strip_macro("no_suffix"), "no suffix");
    }

    #[test]
    fn fmt_thousands_formats_with_separators() {
        assert_eq!(fmt_thousands(0), "0");
        assert_eq!(fmt_thousands(7), "7");
        assert_eq!(fmt_thousands(100), "100");
        assert_eq!(fmt_thousands(1_000), "1,000");
        assert_eq!(fmt_thousands(1_234), "1,234");
        assert_eq!(fmt_thousands(1_234_567), "1,234,567");
        assert_eq!(fmt_thousands(-1_000), "-1,000");
        assert_eq!(fmt_thousands(i64::MIN), "-9,223,372,036,854,775,808");
    }

    #[test]
    fn classify_neighbour_connections_distinguishes_one_way_sh_and_mixed_routes() {
        use map_domain::universe::{Connection, Sector};

        let mut u = Universe::default();
        for id in 1..=5u32 {
            u.sectors.push(Sector {
                id: SectorId(id),
                name: format!("S{id}"),
                faction: None,
                map_position: glam::Vec2::ZERO,
                static_objects: vec![],
                cluster_id: None,
                index_in_cluster: 0,
                cluster_sector_count: 1,
            });
        }
        // S2: inbound-only superhighway (S2 -> S1)
        u.connections.push(Connection {
            from: SectorId(2),
            to: SectorId(1),
            gate_type: GateType::Superhighway,
            active: true,
        });
        // S3: outbound-only superhighway (S1 -> S3) + active jumpgate
        u.connections.push(Connection {
            from: SectorId(1),
            to: SectorId(3),
            gate_type: GateType::Superhighway,
            active: true,
        });
        u.connections.push(Connection {
            from: SectorId(1),
            to: SectorId(3),
            gate_type: GateType::Standard,
            active: true,
        });
        // S4: bidirectional superhighway
        u.connections.push(Connection {
            from: SectorId(1),
            to: SectorId(4),
            gate_type: GateType::Superhighway,
            active: true,
        });
        u.connections.push(Connection {
            from: SectorId(4),
            to: SectorId(1),
            gate_type: GateType::Superhighway,
            active: true,
        });
        // S5: inactive jumpgate
        u.connections.push(Connection {
            from: SectorId(1),
            to: SectorId(5),
            gate_type: GateType::Standard,
            active: false,
        });

        let rows = classify_neighbour_connections(SectorId(1), &u);
        assert!(rows.contains(&NeighbourConnectionRow {
            neighbour_id: SectorId(2),
            kind: NeighbourConnKind::SuperhighwayInbound,
        }));
        assert!(!rows.contains(&NeighbourConnectionRow {
            neighbour_id: SectorId(2),
            kind: NeighbourConnKind::SuperhighwayOutbound,
        }));
        assert!(rows.contains(&NeighbourConnectionRow {
            neighbour_id: SectorId(3),
            kind: NeighbourConnKind::SuperhighwayOutbound,
        }));
        assert!(rows.contains(&NeighbourConnectionRow {
            neighbour_id: SectorId(3),
            kind: NeighbourConnKind::JumpgateActive,
        }));
        assert!(rows.contains(&NeighbourConnectionRow {
            neighbour_id: SectorId(4),
            kind: NeighbourConnKind::SuperhighwayBidirectional,
        }));
        assert!(rows.contains(&NeighbourConnectionRow {
            neighbour_id: SectorId(5),
            kind: NeighbourConnKind::JumpgateInactive,
        }));
    }

    #[test]
    fn prepare_trade_offers_sorts_best_deals_first_with_tie_breakers() {
        let mut u = Universe::default();
        u.ware_names
            .insert("energycells".into(), "Energy Cells".into());
        u.ware_names
            .insert("quantumtubes".into(), "Quantum Tubes".into());
        u.ware_names.insert("hullparts".into(), "Hull Parts".into());
        u.ware_names
            .insert("mysteryware".into(), "Mystery Ware".into());

        // Energy Cells: [10, 16, 22] (±37.5% band)
        u.ware_prices.insert(
            "energycells".into(),
            WarePrice {
                min: 10,
                average: 16,
                max: 22,
            },
        );
        // Quantum Tubes: [225, 300, 375] (±25% band; shortage at 412.50 Cr is +37.5%)
        u.ware_prices.insert(
            "quantumtubes".into(),
            WarePrice {
                min: 225,
                average: 300,
                max: 375,
            },
        );
        // Hull Parts: [146, 209, 272]
        u.ware_prices.insert(
            "hullparts".into(),
            WarePrice {
                min: 146,
                average: 209,
                max: 272,
            },
        );

        let offers = vec![
            // Unevaluated Buy (must sort last)
            TradeOffer {
                ware_id: "mysteryware".into(),
                direction: TradeDirection::Buy,
                price_cents: 50000,
                amount: 10,
                is_supply: false,
            },
            // Poor Buy (min price, score -1.0)
            TradeOffer {
                ware_id: "hullparts".into(),
                direction: TradeDirection::Buy,
                price_cents: 14600,
                amount: 100,
                is_supply: false,
            },
            // Max-price normal Buy (score +1.0, profit +25%, is_supply=true)
            TradeOffer {
                ware_id: "quantumtubes".into(),
                direction: TradeDirection::Buy,
                price_cents: 37500,
                amount: 10,
                is_supply: true,
            },
            // Max-price normal Buy (score +1.0, profit +25%, is_supply=false -> beats is_supply=true)
            TradeOffer {
                ware_id: "quantumtubes".into(),
                direction: TradeDirection::Buy,
                price_cents: 37500,
                amount: 50,
                is_supply: false,
            },
            // Shortage Buy (score +1.0, profit +37.5% -> beats +25%, and beats Energy Cells @ +37.5% or ties on name!)
            TradeOffer {
                ware_id: "quantumtubes".into(),
                direction: TradeDirection::Buy,
                price_cents: 41250,
                amount: 459,
                is_supply: false,
            },
            // Energy Cells max Buy (score +1.0, profit +37.5% -> ties Quantum Tubes shortage on score & profit, wins on name "Energy Cells" < "Quantum Tubes")
            TradeOffer {
                ware_id: "energycells".into(),
                direction: TradeDirection::Buy,
                price_cents: 2200,
                amount: 500,
                is_supply: false,
            },
            // Sell offers: cheap Sell must beat pricey Sell and unevaluated Sell
            TradeOffer {
                ware_id: "energycells".into(),
                direction: TradeDirection::Sell,
                price_cents: 2100,
                amount: 500,
                is_supply: false,
            },
            TradeOffer {
                ware_id: "mysteryware".into(),
                direction: TradeDirection::Sell,
                price_cents: 1000,
                amount: 100,
                is_supply: false,
            },
            TradeOffer {
                ware_id: "hullparts".into(),
                direction: TradeDirection::Sell,
                price_cents: 15000,
                amount: 2000,
                is_supply: false,
            },
        ];

        let buys = prepare_trade_offers(&offers, TradeDirection::Buy, &u);
        assert_eq!(buys.len(), 6);
        assert_eq!(buys[0].offer.ware_id, "energycells");
        assert_eq!(buys[1].offer.ware_id, "quantumtubes");
        assert_eq!(buys[1].offer.price_cents, 41250);
        assert_eq!(buys[2].offer.ware_id, "quantumtubes");
        assert_eq!(buys[2].offer.price_cents, 37500);
        assert!(!buys[2].offer.is_supply);
        assert_eq!(buys[3].offer.ware_id, "quantumtubes");
        assert!(buys[3].offer.is_supply);
        assert_eq!(buys[4].offer.ware_id, "hullparts");
        assert_eq!(buys[5].offer.ware_id, "mysteryware");
        assert!(buys[5].eval.is_none());

        let sells = prepare_trade_offers(&offers, TradeDirection::Sell, &u);
        assert_eq!(sells.len(), 3);
        // Hull Parts @ 150 Cr (near min 146 -> Great buy) floats above Energy Cells @ 21 Cr (Poor buy) and unknown ware
        assert_eq!(sells[0].offer.ware_id, "hullparts");
        assert_eq!(
            sells[0].eval.unwrap().tier,
            map_domain::world::DealTier::Great
        );
        assert_eq!(sells[1].offer.ware_id, "energycells");
        assert_eq!(
            sells[1].eval.unwrap().tier,
            map_domain::world::DealTier::Poor
        );
        assert_eq!(sells[2].offer.ware_id, "mysteryware");
        assert!(sells[2].eval.is_none());
    }

    #[test]
    fn render_trade_section_fits_narrow_204px_width_without_overflow() {
        let mut u = Universe::default();
        u.ware_names.insert(
            "computronicsubstrate".into(),
            "Computronic Substrate".into(),
        );
        u.ware_names
            .insert("advancedelectronics".into(), "Advanced Electronics".into());
        u.ware_prices.insert(
            "computronicsubstrate".into(),
            WarePrice {
                min: 7452,
                average: 8280,
                max: 9108,
            },
        );
        u.ware_prices.insert(
            "advancedelectronics".into(),
            WarePrice {
                min: 718,
                average: 1026,
                max: 1334,
            },
        );

        let offers = vec![
            TradeOffer {
                ware_id: "computronicsubstrate".into(),
                direction: TradeDirection::Buy,
                price_cents: 880784,
                amount: 125_000,
                is_supply: true,
            },
            TradeOffer {
                ware_id: "advancedelectronics".into(),
                direction: TradeDirection::Sell,
                price_cents: 74510,
                amount: 6_299,
                is_supply: false,
            },
        ];

        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut observed_right = 0.0_f32;
        let max_width = 204.0_f32;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let inner = ui.allocate_ui_with_layout(
                    Vec2::new(max_width, 400.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(max_width);
                        render_trade_section(ui, &offers, &u, Tr::for_lang(UiLang::En));
                    },
                );
                observed_right = inner.response.rect.width();
            });
        });
        out.textures_delta.clear();
        assert!(
            observed_right <= max_width + 1.0,
            "trade section width {observed_right} overflowed narrow {max_width}px panel"
        );
    }

    #[test]
    fn health_bars_and_cargo_fit_within_narrow_204px_panel() {
        let mut u = Universe::default();
        u.ware_names.insert(
            "computronicsubstrate".into(),
            "Computronic Substrate".into(),
        );
        u.ware_prices.insert(
            "computronicsubstrate".into(),
            WarePrice {
                min: 7452,
                average: 8280,
                max: 9108,
            },
        );
        let health = ResolvedHealth {
            hull_current: 116_576.0,
            hull_max: 182_000.0,
            shield_current: 165_312.0,
            shield_max: 201_600.0,
        };
        let cargo = ResolvedShipCargo {
            used_volume: 6_800,
            max_volume: 8_200,
            storage_classes: vec![map_domain::world::StorageClass::Container],
            storage_labels: vec!["Container".into()],
            items: vec![map_domain::world::ResolvedCargoItem {
                ware_id: "computronicsubstrate".into(),
                amount: 340,
                unit_volume: 20,
                total_volume: 6_800,
            }],
        };

        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut observed_w = 0.0_f32;
        let max_width = 204.0_f32;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let inner = ui.allocate_ui_with_layout(
                    Vec2::new(max_width, 400.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(max_width);
                        let tr = Tr::for_lang(UiLang::En);
                        render_health_bars(ui, health, tr);
                        render_ship_cargo_section(ui, &cargo, &u, tr);
                        render_wreck_scrap_section(
                            ui,
                            &[WreckScrapEntry {
                                ware_id: "rawscrap".into(),
                                amount: 2_572,
                            }],
                            Some(&LiveObjectKind::ShipExtraLarge),
                            &u,
                            tr,
                        );
                    },
                );
                observed_w = inner.response.rect.width();
            });
        });
        out.textures_delta.clear();
        assert!(
            observed_w <= max_width + 1.0,
            "health/cargo section width {observed_w} overflowed narrow {max_width}px panel"
        );
    }

    #[test]
    fn selected_vault_cards_and_2d_dashboard_fit_narrow_204px_panel() {
        use map_domain::world::{VaultKind, VaultState};

        let mut u = Universe::default();
        u.faction_strings.insert("ownerless".into(), FactionId(9));
        u.ware_names.insert(
            "engine_pir_xl_battleship_01_allround_01_mk1".into(),
            "Erlking XL All-Round Engine Mk1".into(),
        );
        let sector = Sector {
            id: SectorId(7),
            name: "Windfall III The Hoard".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        };
        u.sectors.push(sector.clone());

        let mut w = World::new();
        w.insert_entity(
            701,
            "landmarks_erlking_vault_01_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            glam::Vec3::new(145.2, -18.5, 220.4),
            SectorId(7),
            None,
            Some("KHM-143".into()),
        );
        w.vault_states.insert(
            701,
            VaultState {
                kind: VaultKind::ErlkingVault,
                is_opened: false,
                has_unlocked_tag: false,
                known_to_player: false,
                remaining_pickups: 3,
                has_data_leak: true,
                blueprint_ids: vec!["engine_pir_xl_battleship_01_allround_01_mk1".into()],
            },
        );
        w.insert_entity(
            702,
            "landmarks_vault_03_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            glam::Vec3::new(-40.0, 5.0, 90.0),
            SectorId(7),
            None,
            Some("LHT-192".into()),
        );
        w.vault_states.insert(
            702,
            VaultState {
                kind: VaultKind::DataVault,
                is_opened: true,
                has_unlocked_tag: true,
                known_to_player: true,
                remaining_pickups: 0,
                has_data_leak: false,
                blueprint_ids: Vec::new(),
            },
        );

        let mut fid_to_str: HashMap<FactionId, &str> = HashMap::new();
        fid_to_str.insert(FactionId(9), "ownerless");

        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let max_width = 204.0_f32;
        let mut observed_closed_w = 0.0_f32;
        let mut observed_opened_w = 0.0_f32;
        let mut observed_dash_w = 0.0_f32;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let c = ui.allocate_ui_with_layout(
                    Vec2::new(max_width, 500.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(max_width);
                        let mut resp = SectorPanelResponse::default();
                        render_selected_entity_card(
                            ui,
                            701,
                            &w,
                            &u,
                            &fid_to_str,
                            &mut resp,
                            Tr::for_lang(UiLang::En),
                        );
                    },
                );
                observed_closed_w = c.response.rect.width();

                let o = ui.allocate_ui_with_layout(
                    Vec2::new(max_width, 500.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(max_width);
                        let mut resp = SectorPanelResponse::default();
                        render_selected_entity_card(
                            ui,
                            702,
                            &w,
                            &u,
                            &fid_to_str,
                            &mut resp,
                            Tr::for_lang(UiLang::En),
                        );
                    },
                );
                observed_opened_w = o.response.rect.width();

                let d = ui.allocate_ui_with_layout(
                    Vec2::new(max_width, 500.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(max_width);
                        let mut resp = SectorPanelResponse::default();
                        show_2d_sector_dashboard(
                            ui,
                            &sector,
                            &u,
                            Some(&w),
                            &mut resp,
                            Tr::for_lang(UiLang::En),
                        );
                    },
                );
                observed_dash_w = d.response.rect.width();
            });
        });
        out.textures_delta.clear();

        assert!(
            observed_closed_w <= max_width + 1.0,
            "closed vault card width {observed_closed_w} overflowed {max_width}px panel"
        );
        assert!(
            observed_opened_w <= max_width + 1.0,
            "opened vault card width {observed_opened_w} overflowed {max_width}px panel"
        );
        assert!(
            observed_dash_w <= max_width + 1.0,
            "2D sector dashboard with vaults width {observed_dash_w} overflowed {max_width}px panel"
        );
    }
}

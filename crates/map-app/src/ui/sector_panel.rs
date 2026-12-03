use std::collections::HashMap;

use egui::{Color32, CornerRadius, Margin, Sense, Stroke, Vec2};
use map_domain::ids::{FactionId, ObjectId, SectorId};
use map_domain::objects::StaticObjectKind;
use map_domain::resources::{ResourceTier, combine_resources};
use map_domain::universe::{GateType, Sector, Universe};
use map_domain::view::ViewMode;
use map_domain::world::{EntityId, LiveObjectKind, TradeDirection, TradeOffer, World};

use crate::renderer::atlas::{
    IconId, classify_live_entity, classify_static, live_kind_label, static_kind_label,
};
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

struct SectorEntityCache {
    key: (SectorId, String, bool, u64),
    stations: Vec<CachedEntityRow>,
    capitals: Vec<CachedEntityRow>,
    mediums: Vec<CachedEntityRow>,
    smalls: Vec<CachedEntityRow>,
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
    /// Cached sorted entity lists keyed by `(sector_id, filter_lc, player_only, snapshot_gen)`.
    entity_cache: Option<SectorEntityCache>,
}

impl SectorPanel {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        sector: Option<&Sector>,
        universe: &Universe,
        view_mode: &ViewMode,
        world: Option<&World>,
        snapshot_gen: u64,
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
                    egui::RichText::new("No Sector Selected")
                        .size(14.0)
                        .strong()
                        .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new("Click a sector on the map to inspect it.")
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
                        .on_hover_text("Close inspector (Esc)")
                        .clicked()
                    {
                        resp.deselect_sector_clicked = true;
                    }
                } else if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("← Map")
                                .size(11.0)
                                .color(theme::TEXT_SECONDARY),
                        )
                        .fill(theme::BG_WIDGET)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(0.0, 24.0)),
                    )
                    .on_hover_text("Back to 2D Universe Map (Esc)")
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
                let f_name = crate::colors::faction_name(universe, fid);
                theme::pill_badge(ui, f_name, f_color);
            } else {
                theme::pill_badge(ui, "Unclaimed", theme::TEXT_MUTED);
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
                    );
                } else {
                    show_2d_sector_dashboard(ui, sector, universe, world, &mut resp);
                }
            });

        // ── 3. Primary CTA (only in 2D Universe Map mode) ─────────────────
        if !in_3d {
            ui.add_space(8.0);
            let cta = ui.add_sized(
                Vec2::new(ui.available_width(), 34.0),
                egui::Button::new(
                    egui::RichText::new("◈  Open 3D Sector View")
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
            if cta
                .on_hover_text("Inspect sector in interactive 3D holotable (Enter)")
                .clicked()
            {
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
    ) {
        let mut fid_to_str: HashMap<FactionId, &str> =
            HashMap::with_capacity(universe.faction_strings.len());
        for (k, v) in &universe.faction_strings {
            fid_to_str.insert(*v, k.as_str());
        }

        // ── A. Pinned Selected Object / Entity Inspector Card (TOP!) ──────
        if let Some(eid) = selected_entity {
            if let Some(world) = world {
                render_selected_entity_card(ui, eid, world, universe, &fid_to_str, resp);
                ui.add_space(10.0);
            }
        } else if let Some(obj) =
            selected_obj.and_then(|id| sector.static_objects.iter().find(|o| o.id == id))
        {
            render_selected_static_card(ui, obj, universe, resp);
            ui.add_space(10.0);
        }

        // ── B. Quick-Filter Bar for Sector Objects Browser ────────────────
        ui.horizontal(|ui| {
            let has_filter = !self.list_filter.is_empty();
            let extra_w = if has_filter { 86.0 } else { 62.0 };
            let filter_w = (ui.available_width() - extra_w).max(80.0);
            let filter_out = ui.add(
                egui::TextEdit::singleline(&mut self.list_filter)
                    .hint_text("⌕ Filter objects…")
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
                    .on_hover_text("Clear filter")
                    .clicked()
            {
                self.list_filter.clear();
            }
            let p_btn = ui.add(
                egui::Button::new(egui::RichText::new("Player").size(11.0).color(
                    if self.player_only {
                        theme::PLAYER_CYAN
                    } else {
                        theme::TEXT_MUTED
                    },
                ))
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
            if p_btn
                .on_hover_text("Show only player-owned assets")
                .clicked()
            {
                self.player_only = !self.player_only;
            }
        });
        ui.add_space(6.0);

        let q = self.list_filter.trim().to_lowercase();
        let player_fid = universe.faction_strings.get("player").copied();

        // ── C. Static Objects ─────────────────────────────────────────────
        if !self.player_only {
            let mut statics: Vec<&map_domain::objects::StaticObject> = sector
                .static_objects
                .iter()
                .filter(|o| q.is_empty() || o.name.to_lowercase().contains(&q))
                .collect();
            statics.sort_by(|a, b| a.name.cmp(&b.name));

            if !statics.is_empty() {
                egui::CollapsingHeader::new(
                    egui::RichText::new(format!("LANDMARKS & GATES ({})", statics.len()))
                        .size(11.0)
                        .strong()
                        .color(theme::TEXT_SECONDARY),
                )
                .id_salt("group-static-objects")
                .default_open(true)
                .show(ui, |ui| {
                    for obj in statics {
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
                            "INACT"
                        } else {
                            match obj.kind {
                                StaticObjectKind::Gate => "GATE",
                                StaticObjectKind::Highway => "HWY",
                                StaticObjectKind::Anomaly => "ANOM",
                                StaticObjectKind::ResourceZone => "RES",
                                StaticObjectKind::Station => "STN",
                            }
                        };
                        if selectable_object_row(
                            ui,
                            &obj.name,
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
            let cache_key = (sector.id, q.clone(), self.player_only, snapshot_gen);
            let needs_rebuild = self
                .entity_cache
                .as_ref()
                .is_none_or(|c| c.key != cache_key);
            if needs_rebuild {
                let mut stations = Vec::new();
                let mut capitals = Vec::new();
                let mut mediums = Vec::new();
                let mut smalls = Vec::new();
                let mut wrecks = Vec::new();

                for &eid in world.entities_in_sector(sector.id) {
                    if world.parent_of(eid).is_some() {
                        continue;
                    }
                    if self.player_only
                        && (player_fid.is_none() || world.factions.get(&eid).copied() != player_fid)
                    {
                        continue;
                    }
                    let label = crate::colors::resolve_entity_label(world, universe, eid);
                    if !q.is_empty() && !label.to_lowercase().contains(&q) {
                        continue;
                    }
                    let f_meta = world
                        .factions
                        .get(&eid)
                        .and_then(|fid| universe.faction_table.get(fid));
                    let f_col = world
                        .factions
                        .get(&eid)
                        .copied()
                        .map(|fid| crate::colors::faction_color(universe, fid))
                        .unwrap_or(theme::TEXT_MUTED);
                    let f_short = f_meta
                        .map(|m| m.short_name.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("")
                        .to_string();
                    let kind = world
                        .kinds
                        .get(&eid)
                        .cloned()
                        .unwrap_or(LiveObjectKind::ShipSmall);
                    let macro_name = world.names.get(&eid).map(String::as_str).unwrap_or("");
                    let owner_str = world
                        .factions
                        .get(&eid)
                        .and_then(|f| fid_to_str.get(f).copied());
                    let icon =
                        classify_live_entity(world, eid, kind.clone(), macro_name, owner_str);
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
                        LiveObjectKind::Station => stations.push(row),
                        LiveObjectKind::ShipExtraLarge | LiveObjectKind::ShipLarge => {
                            capitals.push(row)
                        }
                        LiveObjectKind::ShipMedium => mediums.push(row),
                        LiveObjectKind::ShipSmall | LiveObjectKind::ShipExtraSmall => {
                            smalls.push(row)
                        }
                    }
                }

                for list in [
                    &mut stations,
                    &mut capitals,
                    &mut mediums,
                    &mut smalls,
                    &mut wrecks,
                ] {
                    list.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.eid.cmp(&b.eid)));
                }

                self.entity_cache = Some(SectorEntityCache {
                    key: cache_key,
                    stations,
                    capitals,
                    mediums,
                    smalls,
                    wrecks,
                });
            }

            if let Some(cache) = self.entity_cache.as_ref() {
                let groups: [(&str, &[CachedEntityRow], bool, bool); 5] = [
                    ("STATIONS", &cache.stations, true, false),
                    ("CAPITALS", &cache.capitals, false, false),
                    ("MEDIUM SHIPS", &cache.mediums, false, false),
                    ("SMALL SHIPS", &cache.smalls, false, false),
                    ("WRECKS", &cache.wrecks, false, true),
                ];

                const VIRTUAL_ROW_H: f32 = 25.0;
                const VIRTUAL_MAX_H: f32 = 280.0;

                for (title, items, default_open, is_wreck_group) in groups {
                    if items.is_empty() {
                        continue;
                    }
                    egui::CollapsingHeader::new(
                        egui::RichText::new(format!("{title} ({})", items.len()))
                            .size(11.0)
                            .strong()
                            .color(if is_wreck_group {
                                theme::WRECK_SLATE
                            } else {
                                theme::TEXT_SECONDARY
                            }),
                    )
                    .id_salt(format!("group-{title}"))
                    .default_open(default_open || !q.is_empty())
                    .show(ui, |ui| {
                        let list_h = ((items.len() as f32) * (VIRTUAL_ROW_H + 3.0))
                            .min(VIRTUAL_MAX_H);
                        egui::ScrollArea::vertical()
                            .id_salt(("vlist", sector.id, title))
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
) {
    // ── A. Live Activity KPI Cards ────────────────────────────────────────
    if let Some(w) = world {
        let player_fid = universe.faction_strings.get("player").copied();
        let (mut stations, mut ships, mut player_assets) = (0usize, 0usize, 0usize);
        let (mut wharfs, mut shipyards, mut trades) = (0usize, 0usize, 0usize);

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
                Some(_) => ships += 1,
                None => {}
            }
        }

        ui.columns(3, |cols| {
            kpi_tile(&mut cols[0], "STATIONS", stations, theme::TEXT_PRIMARY);
            kpi_tile(&mut cols[1], "SHIPS", ships, theme::TEXT_PRIMARY);
            kpi_tile(
                &mut cols[2],
                "PLAYER",
                player_assets,
                if player_assets > 0 {
                    theme::PLAYER_CYAN
                } else {
                    theme::TEXT_MUTED
                },
            );
        });

        if shipyards > 0 || wharfs > 0 || trades > 0 {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if shipyards > 0 {
                    theme::pill_badge(
                        ui,
                        &format!(
                            "Shipyard{}",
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
                            "Wharf{}",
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
                            "Trade Station{}",
                            if trades > 1 {
                                format!(" ×{trades}")
                            } else {
                                String::new()
                            }
                        ),
                        theme::WARN_AMBER,
                    );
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
                theme::section_label(ui, "NATURAL RESOURCES");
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
                            theme::pill_badge(ui, res.tier.label(), tier_col);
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

        theme::section_label(ui, &format!("CONNECTIONS ({})", rows.len()));
        ui.add_space(4.0);

        if rows.is_empty() {
            ui.label(
                egui::RichText::new("No jumpgates or superhighways.")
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
                        "GATE",
                        theme::TEXT_FAINT,
                        theme::TEXT_PRIMARY,
                    ),
                    NeighbourConnKind::JumpgateInactive => (
                        "⊘",
                        theme::WRECK_SLATE,
                        "INACTIVE",
                        theme::WRECK_SLATE,
                        theme::TEXT_MUTED,
                    ),
                    NeighbourConnKind::SuperhighwayBidirectional => (
                        "⇔",
                        theme::GATE_GREEN,
                        "HWY",
                        theme::GATE_GREEN,
                        theme::TEXT_PRIMARY,
                    ),
                    NeighbourConnKind::SuperhighwayOutbound => (
                        "⇒",
                        theme::GATE_GREEN,
                        "HWY OUT",
                        theme::GATE_GREEN,
                        theme::TEXT_PRIMARY,
                    ),
                    NeighbourConnKind::SuperhighwayInbound => (
                        "⇐",
                        theme::GATE_GREEN,
                        "HWY IN",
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
) {
    theme::selected_card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());

        // Top row: SELECTED tag + Clear button
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("SELECTED TARGET")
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
                    .on_hover_text("Clear selection (Esc)")
                    .clicked()
                {
                    resp.clear_selection_clicked = true;
                }
            });
        });

        // Parent back button if inspecting a docked ship
        if let Some(parent) = world.parent_of(eid) {
            let parent_label =
                crate::colors::resolve_entity_label_without_code(world, universe, parent);
            ui.add_space(4.0);
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(format!("← Docked at {parent_label}"))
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
        let name = crate::colors::resolve_entity_label_without_code(world, universe, eid);
        let code = world.codes.get(&eid).map(String::as_str);
        ui.label(
            egui::RichText::new(&name)
                .size(14.5)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );

        // Badges row: code + role/kind + wreck + faction
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(c) = code {
                theme::pill_badge(ui, c, theme::TEXT_SECONDARY);
            }
            if let Some(kind) = world.kinds.get(&eid) {
                let macro_name = world.names.get(&eid).map(String::as_str).unwrap_or("");
                let owner_str = world
                    .factions
                    .get(&eid)
                    .and_then(|f| fid_to_str.get(f).copied());
                let icon = classify_live_entity(world, eid, kind.clone(), macro_name, owner_str);
                let type_txt = if matches!(kind, LiveObjectKind::Station) {
                    icon.role_label()
                } else {
                    live_kind_label(kind)
                };
                theme::pill_badge(ui, type_txt, theme::ACCENT);
            }
            if world.wreck_entities.contains(&eid) {
                theme::pill_badge(ui, "WRECK", theme::DANGER_RED);
            }
        });

        ui.add_space(5.0);
        if let Some(&fid) = world.factions.get(&eid) {
            let f_col = crate::colors::faction_color(universe, fid);
            let f_name = crate::colors::faction_name(universe, fid);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("●").size(9.0).color(f_col));
                ui.label(egui::RichText::new(f_name).size(12.0).color(f_col));
            });
        }
        if let Some(&pos) = world.positions.get(&eid) {
            ui.label(
                egui::RichText::new(format!(
                    "X {:+.1}   Y {:+.1}   Z {:+.1} km",
                    pos.x, pos.y, pos.z
                ))
                .size(11.0)
                .monospace()
                .color(theme::TEXT_MUTED),
            );
        }

        // Trade Offers (for stations)
        if matches!(world.kinds.get(&eid), Some(LiveObjectKind::Station)) {
            let offers = world.trade_offers_of(eid);
            if !offers.is_empty() {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                theme::section_label(ui, &format!("TRADE OFFERS ({})", offers.len()));
                ui.add_space(3.0);
                render_trade_section(ui, offers, universe);
            }
        }

        // Docked children
        let kids = world.children_of(eid);
        if !kids.is_empty() {
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            egui::CollapsingHeader::new(
                egui::RichText::new(format!("DOCKED SHIPS ({})", kids.len()))
                    .size(11.0)
                    .strong()
                    .color(theme::TEXT_SECONDARY),
            )
            .id_salt(("docked-list", eid))
            .default_open(kids.len() <= 8)
            .show(ui, |ui| {
                for &cid in kids {
                    let clabel = crate::colors::resolve_entity_label(world, universe, cid);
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
                    let cicon = classify_live_entity(world, cid, ckind, cmacro, cowner);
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
) {
    theme::selected_card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("SELECTED OBJECT")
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
                    .clicked()
                {
                    resp.clear_selection_clicked = true;
                }
            });
        });

        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(&obj.name)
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
            theme::pill_badge(ui, static_kind_label(&obj.kind), kind_col);
            if obj.is_inactive() {
                theme::pill_badge(ui, "INACTIVE", theme::WRECK_SLATE);
            }
            if let Some(f) = obj.faction {
                theme::pill_badge(
                    ui,
                    crate::colors::faction_name(universe, f),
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
                egui::RichText::new(format!(
                    "Pitch {:.1}°  Yaw {:.1}°  Roll {:.1}°",
                    pitch, yaw, roll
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
                        egui::RichText::new(format!("{k}:"))
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                    ui.label(
                        egui::RichText::new(v)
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
                ui.add(
                    egui::Label::new(egui::RichText::new(label).size(12.0).color(text_col))
                        .truncate()
                        .selectable(false),
                );

                if !tag.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(tag)
                                .size(9.5)
                                .monospace()
                                .strong()
                                .color(theme::with_alpha(accent, 210)),
                        );
                    });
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

fn render_trade_section(ui: &mut egui::Ui, offers: &[TradeOffer], universe: &Universe) {
    let mut buys: Vec<&TradeOffer> = offers
        .iter()
        .filter(|o| o.direction == TradeDirection::Buy)
        .collect();
    let mut sells: Vec<&TradeOffer> = offers
        .iter()
        .filter(|o| o.direction == TradeDirection::Sell)
        .collect();
    let name_for = |o: &TradeOffer| -> String {
        crate::colors::resolve_ware_name(universe, &o.ware_id)
    };
    buys.sort_by_cached_key(|o| name_for(o));
    sells.sort_by_cached_key(|o| name_for(o));

    render_offer_group(ui, "BUYS", theme::SUCCESS_GREEN, &buys, &name_for);
    render_offer_group(ui, "SELLS", theme::WARN_AMBER, &sells, &name_for);
}

fn render_offer_group(
    ui: &mut egui::Ui,
    label: &str,
    accent: Color32,
    offers: &[&TradeOffer],
    name_for: &dyn Fn(&TradeOffer) -> String,
) {
    if offers.is_empty() {
        return;
    }
    egui::CollapsingHeader::new(
        egui::RichText::new(format!("{label} ({})", offers.len()))
            .size(11.0)
            .strong()
            .color(accent),
    )
    .id_salt(format!("trade-group-{label}"))
    .default_open(true)
    .show(ui, |ui| {
        for o in offers {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(name_for(o))
                            .size(11.5)
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(theme::format_credits(o.price))
                                .size(11.0)
                                .monospace()
                                .color(accent),
                        );
                    });
                });
                // Compact stock bar + ratio
                let frac = if o.desired > 0 {
                    (o.amount as f32 / o.desired as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                ui.horizontal(|ui| {
                    let bar_w = (ui.available_width() - 95.0).max(40.0);
                    let (bar_rect, _) =
                        ui.allocate_exact_size(Vec2::new(bar_w, 4.0), Sense::hover());
                    ui.painter()
                        .rect_filled(bar_rect, CornerRadius::same(2), theme::BG_DARK);
                    if frac > 0.0 {
                        let fill_rect = egui::Rect::from_min_size(
                            bar_rect.min,
                            Vec2::new(bar_rect.width() * frac, bar_rect.height()),
                        );
                        ui.painter().rect_filled(
                            fill_rect,
                            CornerRadius::same(2),
                            theme::with_alpha(accent, 195),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} / {}",
                                fmt_thousands(o.amount),
                                fmt_thousands(o.desired)
                            ))
                            .size(10.0)
                            .monospace()
                            .color(theme::TEXT_MUTED),
                        );
                    });
                });
            });
            ui.add_space(3.0);
        }
    });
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
}

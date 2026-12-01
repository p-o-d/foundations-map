use egui::{Color32, CornerRadius, Margin, Pos2, Sense, Stroke, Vec2};
use map_domain::filter::MapFilterMode;
use map_domain::ids::{ObjectId, SectorId};
use map_domain::universe::Universe;
use map_domain::world::{EntityId, LiveObjectKind, SnapshotMeta, World};

use crate::settings::AppSettings;
use crate::theme;

/// One ranked match from the global omni-search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchTarget {
    Sector(SectorId),
    StaticObject { sector: SectorId, obj: ObjectId },
    LiveEntity { sector: SectorId, entity: EntityId },
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub title: String,
    pub subtitle: String,
    pub badge: &'static str,
    pub accent: Color32,
    pub target: SearchTarget,
    pub score: u8,
}

pub struct TopBar {
    pub search_text: String,
    pub search_open: bool,
    pub search_cursor: usize,
    pub focus_search_next_frame: bool,
    pub settings_open: bool,
    pub shortcuts_open: bool,
}

impl Default for TopBar {
    fn default() -> Self {
        Self {
            search_text: String::new(),
            search_open: false,
            search_cursor: 0,
            focus_search_next_frame: false,
            settings_open: false,
            shortcuts_open: false,
        }
    }
}

#[derive(Default)]
pub struct TopBarResponse {
    pub refresh_clicked: bool,
    pub locale_changed_to: Option<u32>,
    pub filter_changed_to: Option<MapFilterMode>,
    pub search_selected: Option<SearchTarget>,
    pub locate_player_clicked: bool,
    /// True when the search bar or popovers consumed Escape this frame.
    pub consumed_escape: bool,
}

/// Pure, fast global search across sectors, live stations/ships/codes, and static objects.
pub fn search_universe(
    query: &str,
    universe: &Universe,
    world: Option<&World>,
    limit: usize,
) -> Vec<SearchHit> {
    let q = query.trim().to_lowercase();
    if q.is_empty() || limit == 0 {
        return Vec::new();
    }

    let mut hits: Vec<SearchHit> = Vec::new();

    // 1. Sectors (and parent cluster names)
    for sec in &universe.sectors {
        let name_lc = sec.name.to_lowercase();
        let cluster_name = sec
            .cluster_id
            .and_then(|cid| universe.clusters.iter().find(|c| c.id == cid))
            .map(|c| c.name.as_str())
            .unwrap_or("");
        let cluster_lc = cluster_name.to_lowercase();

        let score = if name_lc == q {
            100
        } else if name_lc.starts_with(&q) {
            92
        } else if name_lc.contains(&q) {
            82
        } else if !cluster_lc.is_empty() && cluster_lc.contains(&q) {
            70
        } else {
            0
        };

        if score > 0 {
            let f_col = sec
                .faction
                .map(|fid| crate::colors::faction_color(universe, fid))
                .unwrap_or(theme::ACCENT);
            let f_name = sec
                .faction
                .map(|fid| crate::colors::faction_name(universe, fid))
                .unwrap_or("Unclaimed");
            let subtitle = if !cluster_name.is_empty() && cluster_name != sec.name {
                format!("{cluster_name} · {f_name}")
            } else {
                f_name.to_string()
            };
            hits.push(SearchHit {
                title: sec.name.clone(),
                subtitle,
                badge: "SECTOR",
                accent: f_col,
                target: SearchTarget::Sector(sec.id),
                score,
            });
        }
    }

    // 2. Live stations & ships (only when query >= 2 chars to keep snappy)
    if let Some(world) = world {
        if q.len() >= 2 {
            for (&eid, &sector_id) in &world.sectors {
                if world.parent_of(eid).is_some() {
                    continue;
                }
                let code = world.codes.get(&eid).map(String::as_str).unwrap_or("");
                let code_lc = code.to_lowercase();
                let code_match = !code_lc.is_empty() && code_lc.contains(&q);

                let label = crate::colors::resolve_entity_label_without_code(world, universe, eid);
                let label_lc = label.to_lowercase();
                let label_match = label_lc.contains(&q);

                if !code_match && !label_match {
                    continue;
                }

                let is_station = matches!(world.kinds.get(&eid), Some(LiveObjectKind::Station));
                let score = if code_lc == q {
                    98
                } else if code_match {
                    88
                } else if label_lc.starts_with(&q) {
                    if is_station { 84 } else { 76 }
                } else if is_station {
                    74
                } else {
                    62
                };

                let sec_name = universe
                    .sector(sector_id)
                    .map(|s| s.name.as_str())
                    .unwrap_or("Unknown Sector");
                let f_col = world
                    .factions
                    .get(&eid)
                    .copied()
                    .map(|fid| crate::colors::faction_color(universe, fid))
                    .unwrap_or(theme::TEXT_MUTED);
                let subtitle = if code.is_empty() {
                    sec_name.to_string()
                } else {
                    format!("{code} · {sec_name}")
                };

                hits.push(SearchHit {
                    title: label,
                    subtitle,
                    badge: if is_station { "STATION" } else { "SHIP" },
                    accent: f_col,
                    target: SearchTarget::LiveEntity {
                        sector: sector_id,
                        entity: eid,
                    },
                    score,
                });

                // Early cap on raw collection so typing "a" on 13k entities stays instant
                if hits.len() > 250 {
                    break;
                }
            }
        }
    }

    // 3. Static landmarks / anomalies / gates
    if q.len() >= 2 {
        for sec in &universe.sectors {
            for obj in &sec.static_objects {
                let name_lc = obj.name.to_lowercase();
                if name_lc.contains(&q) {
                    hits.push(SearchHit {
                        title: obj.name.clone(),
                        subtitle: format!(
                            "{} · {}",
                            crate::renderer::atlas::static_kind_label(&obj.kind),
                            sec.name
                        ),
                        badge: "OBJECT",
                        accent: theme::GATE_BLUE,
                        target: SearchTarget::StaticObject {
                            sector: sec.id,
                            obj: obj.id,
                        },
                        score: 68,
                    });
                }
            }
        }
    }

    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
    hits.truncate(limit);
    hits
}

impl TopBar {
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        universe: &Universe,
        world: Option<&World>,
        snapshot: Option<&SnapshotMeta>,
        snapshot_error: Option<&str>,
        loading: bool,
        in_3d_mode: bool,
        current_filter: MapFilterMode,
        filter_match_count: Option<usize>,
        settings: &mut AppSettings,
    ) -> TopBarResponse {
        let mut resp = TopBarResponse::default();
        let search_id = ui.make_persistent_id("global-omni-search");

        // Handle Esc closing popovers or search first
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.settings_open {
                self.settings_open = false;
                resp.consumed_escape = true;
            } else if self.shortcuts_open {
                self.shortcuts_open = false;
                resp.consumed_escape = true;
            } else if self.search_open || !self.search_text.is_empty() {
                self.search_text.clear();
                self.search_open = false;
                ui.memory_mut(|m| m.surrender_focus(search_id));
                resp.consumed_escape = true;
            }
        }

        let mut search_rect = egui::Rect::NOTHING;
        let mut settings_btn_rect = egui::Rect::NOTHING;
        let mut shortcuts_btn_rect = egui::Rect::NOTHING;

        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            // ── Brand Mark ────────────────────────────────────────────────
            draw_brand_emblem(ui);
            ui.label(
                egui::RichText::new("FOUNDATIONS")
                    .size(13.0)
                    .strong()
                    .color(theme::TEXT_PRIMARY),
            );
            ui.add_space(-4.0);
            ui.label(
                egui::RichText::new("MAP")
                    .size(13.0)
                    .strong()
                    .color(theme::ACCENT),
            );

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(2.0);

            // ── Global Omni-Search Input ──────────────────────────────────
            let search_out = ui.add(
                egui::TextEdit::singleline(&mut self.search_text)
                    .id(search_id)
                    .hint_text("⌕ Search sectors, stations, ships, codes… (/)")
                    .desired_width(250.0)
                    .margin(Margin::symmetric(8, 4)),
            );
            search_rect = search_out.rect;

            if self.focus_search_next_frame {
                search_out.request_focus();
                self.focus_search_next_frame = false;
                self.search_open = true;
            }
            if search_out.gained_focus() || search_out.changed() {
                self.search_open = true;
                self.search_cursor = 0;
            }

            if !self.search_text.is_empty() {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("✕").size(10.5).color(theme::TEXT_MUTED),
                        )
                        .fill(theme::BG_WIDGET)
                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(5))
                        .min_size(Vec2::new(22.0, 22.0)),
                    )
                    .on_hover_text("Clear search")
                    .clicked()
                {
                    self.search_text.clear();
                    self.search_open = false;
                }
            }

            // ── Map Filter Selector (highlighted when active) ─────────────
            ui.add_space(4.0);
            let filter_active = current_filter != MapFilterMode::Normal;
            let filter_label = match (filter_active, filter_match_count) {
                (true, Some(n)) => format!("{} ({})", current_filter.label(), n),
                _ => current_filter.label().to_string(),
            };
            let mut chosen_filter = current_filter;
            ui.add_enabled_ui(!in_3d_mode, |ui| {
                let text = if filter_active {
                    egui::RichText::new(filter_label)
                        .size(12.0)
                        .strong()
                        .color(theme::ACCENT)
                } else {
                    egui::RichText::new(filter_label)
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY)
                };
                egui::ComboBox::from_id_salt("filter-dropdown")
                    .width(138.0)
                    .selected_text(text)
                    .show_ui(ui, |ui| {
                        for mode in MapFilterMode::all() {
                            ui.selectable_value(&mut chosen_filter, mode, mode.label());
                        }
                    });
            });
            if chosen_filter != current_filter {
                resp.filter_changed_to = Some(chosen_filter);
            }
            if filter_active && !in_3d_mode {
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("✕").size(10.0).color(theme::ACCENT))
                            .fill(theme::ACCENT_SOFT)
                            .stroke(Stroke::new(1.0, theme::with_alpha(theme::ACCENT, 120)))
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(22.0, 22.0)),
                    )
                    .on_hover_text("Clear map filter (1)")
                    .clicked()
                {
                    resp.filter_changed_to = Some(MapFilterMode::Normal);
                }
            }

            // ── Right-Aligned Telemetry, Refresh, Settings, Shortcuts ─────
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                // Shortcuts (?) button
                let sc_btn = ui
                    .add(
                        egui::Button::new(egui::RichText::new("?").size(12.5).strong().color(
                            if self.shortcuts_open {
                                theme::ACCENT
                            } else {
                                theme::TEXT_SECONDARY
                            },
                        ))
                        .fill(if self.shortcuts_open {
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_WIDGET
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if self.shortcuts_open {
                                theme::ACCENT
                            } else {
                                theme::BORDER
                            },
                        ))
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(26.0, 26.0)),
                    )
                    .on_hover_text("Keyboard shortcuts (?)");
                shortcuts_btn_rect = sc_btn.rect;
                if sc_btn.clicked() {
                    self.shortcuts_open = !self.shortcuts_open;
                    self.settings_open = false;
                }

                // Settings (⚙) button
                let set_btn = ui
                    .add(
                        egui::Button::new(egui::RichText::new("⚙").size(13.0).color(
                            if self.settings_open {
                                theme::ACCENT
                            } else {
                                theme::TEXT_SECONDARY
                            },
                        ))
                        .fill(if self.settings_open {
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_WIDGET
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if self.settings_open {
                                theme::ACCENT
                            } else {
                                theme::BORDER
                            },
                        ))
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(26.0, 26.0)),
                    )
                    .on_hover_text("Display settings & language");
                settings_btn_rect = set_btn.rect;
                if set_btn.clicked() {
                    self.settings_open = !self.settings_open;
                    self.shortcuts_open = false;
                }

                // Refresh save button
                if ui
                    .add_enabled(
                        !loading,
                        egui::Button::new(
                            egui::RichText::new("↻ Refresh")
                                .size(12.0)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_WIDGET)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(0.0, 26.0)),
                    )
                    .on_hover_text("Reload latest X4 savegame (R / F5)")
                    .clicked()
                {
                    resp.refresh_clicked = true;
                }

                ui.add_space(4.0);

                // Telemetry / Loading / Error status
                if loading {
                    egui::Frame::new()
                        .fill(theme::ACCENT_SOFT)
                        .stroke(Stroke::new(1.0, theme::with_alpha(theme::ACCENT, 120)))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().size(13.0).color(theme::ACCENT));
                                ui.label(
                                    egui::RichText::new(if snapshot.is_some() {
                                        "Reloading save…"
                                    } else {
                                        "Loading save…"
                                    })
                                    .size(11.5)
                                    .color(theme::ACCENT),
                                );
                            });
                        });
                } else if let Some(err) = snapshot_error {
                    egui::Frame::new()
                        .fill(theme::with_alpha(theme::DANGER_RED, 28))
                        .stroke(Stroke::new(1.0, theme::with_alpha(theme::DANGER_RED, 130)))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new("⚠ Save load failed")
                                    .size(11.5)
                                    .strong()
                                    .color(theme::DANGER_RED),
                            )
                            .on_hover_text(err);
                        });
                } else if let Some(meta) = snapshot {
                    // Snapshot age pill
                    egui::Frame::new()
                        .fill(theme::BG_DARK)
                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.label(
                                    egui::RichText::new("●")
                                        .size(9.0)
                                        .color(theme::SUCCESS_GREEN),
                                );
                                ui.label(
                                    egui::RichText::new(format_age(meta.mtime))
                                        .size(11.5)
                                        .color(theme::TEXT_SECONDARY),
                                );
                                ui.label(egui::RichText::new("·").color(theme::TEXT_FAINT));
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} Cr",
                                        format_money(meta.player_money)
                                    ))
                                    .size(11.5)
                                    .monospace()
                                    .color(theme::TEXT_PRIMARY),
                                );
                                ui.label(egui::RichText::new("·").color(theme::TEXT_FAINT));
                                ui.label(
                                    egui::RichText::new(theme::format_game_time(
                                        meta.game_time_seconds as f64,
                                    ))
                                    .size(11.5)
                                    .monospace()
                                    .color(theme::TEXT_SECONDARY),
                                );
                            });
                        });

                    // Clickable Player Location pill (jumps straight to player's sector)
                    if !meta.player_location_name.is_empty() {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(format!("◎ {}", meta.player_location_name))
                                        .size(11.5)
                                        .color(theme::PLAYER_CYAN),
                                )
                                .fill(theme::with_alpha(theme::PLAYER_CYAN, 24))
                                .stroke(Stroke::new(
                                    1.0,
                                    theme::with_alpha(theme::PLAYER_CYAN, 110),
                                ))
                                .corner_radius(CornerRadius::same(6))
                                .min_size(Vec2::new(0.0, 24.0)),
                            )
                            .on_hover_text("Jump to player's current sector")
                            .clicked()
                        {
                            resp.locate_player_clicked = true;
                        }
                    }
                } else {
                    ui.label(
                        egui::RichText::new("No save loaded")
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                }
            });
        });

        // ── Floating Omni-Search Results Popover ──────────────────────────
        if self.search_open && !self.search_text.trim().is_empty() {
            let hits = search_universe(&self.search_text, universe, world, 16);
            if !hits.is_empty() {
                if self.search_cursor >= hits.len() {
                    self.search_cursor = 0;
                }
                if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                    self.search_cursor = (self.search_cursor + 1) % hits.len();
                }
                if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                    self.search_cursor = if self.search_cursor == 0 {
                        hits.len() - 1
                    } else {
                        self.search_cursor - 1
                    };
                }
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    resp.search_selected = Some(hits[self.search_cursor].target.clone());
                    self.search_open = false;
                    self.search_text.clear();
                    ui.memory_mut(|m| m.surrender_focus(search_id));
                }
            }

            let popup_pos = Pos2::new(search_rect.left(), search_rect.bottom() + 6.0);
            let area_resp = egui::Area::new(egui::Id::new("omni-search-popover"))
                .order(egui::Order::Foreground)
                .fixed_pos(popup_pos)
                .show(ui.ctx(), |ui| {
                    theme::hud_frame()
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_width(360.0);
                            if hits.is_empty() {
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new("No matching sectors, stations, or ships.")
                                        .size(12.0)
                                        .color(theme::TEXT_MUTED),
                                );
                                ui.add_space(6.0);
                            } else {
                                egui::ScrollArea::vertical()
                                    .max_height(360.0)
                                    .show(ui, |ui| {
                                        for (idx, hit) in hits.iter().enumerate() {
                                            let is_cur = idx == self.search_cursor;
                                            let row_fill = if is_cur {
                                                theme::BG_HOVER
                                            } else {
                                                Color32::TRANSPARENT
                                            };
                                            let row = egui::Frame::new()
                                                .fill(row_fill)
                                                .corner_radius(CornerRadius::same(6))
                                                .inner_margin(Margin::symmetric(8, 5))
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            egui::RichText::new("●")
                                                                .size(9.0)
                                                                .color(hit.accent),
                                                        );
                                                        ui.vertical(|ui| {
                                                            ui.spacing_mut().item_spacing.y = 1.0;
                                                            ui.label(
                                                                egui::RichText::new(&hit.title)
                                                                    .size(12.5)
                                                                    .strong()
                                                                    .color(theme::TEXT_PRIMARY),
                                                            );
                                                            ui.label(
                                                                egui::RichText::new(&hit.subtitle)
                                                                    .size(10.5)
                                                                    .color(theme::TEXT_MUTED),
                                                            );
                                                        });
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                theme::pill_badge(
                                                                    ui, hit.badge, hit.accent,
                                                                );
                                                            },
                                                        );
                                                    });
                                                });
                                            let click = row.response.interact(Sense::click());
                                            if click.hovered() {
                                                self.search_cursor = idx;
                                                ui.ctx().set_cursor_icon(
                                                    egui::CursorIcon::PointingHand,
                                                );
                                            }
                                            if click.clicked() {
                                                resp.search_selected = Some(hit.target.clone());
                                                self.search_open = false;
                                                self.search_text.clear();
                                                ui.memory_mut(|m| m.surrender_focus(search_id));
                                            }
                                        }
                                    });
                            }
                        });
                });

            // Close popover on click outside search bar & popover
            if ui.input(|i| i.pointer.any_click()) {
                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                    if !search_rect.contains(pos) && !area_resp.response.rect.contains(pos) {
                        self.search_open = false;
                    }
                }
            }
        }

        // ── Settings Popover ──────────────────────────────────────────────
        if self.settings_open {
            let pop_w = 270.0;
            let pos = Pos2::new(
                (settings_btn_rect.right() - pop_w).max(12.0),
                settings_btn_rect.bottom() + 8.0,
            );
            let area = egui::Area::new(egui::Id::new("settings-popover"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .show(ui.ctx(), |ui| {
                    theme::hud_frame()
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(pop_w);
                            ui.label(
                                egui::RichText::new("Settings & Display")
                                    .size(13.5)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            );
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(6.0);

                            theme::section_label(ui, "GAME LANGUAGE");
                            ui.add_space(3.0);
                            let mut chosen = settings.locale;
                            ui.add_enabled_ui(!loading, |ui| {
                                egui::ComboBox::from_id_salt("settings-locale-dropdown")
                                    .width(pop_w - 8.0)
                                    .selected_text(map_io::game_path::locale_display_name(
                                        settings.locale,
                                    ))
                                    .show_ui(ui, |ui| {
                                        for &id in &universe.available_locales {
                                            let label = map_io::game_path::locale_display_name(id);
                                            ui.selectable_value(&mut chosen, id, label);
                                        }
                                    });
                            });
                            if chosen != settings.locale {
                                resp.locale_changed_to = Some(chosen);
                            }

                            ui.add_space(10.0);
                            theme::section_label(ui, "2D UNIVERSE MAP");
                            ui.add_space(3.0);
                            ui.checkbox(&mut settings.show_map_badges, "Show entity count badges");
                            ui.checkbox(&mut settings.show_cluster_labels, "Show cluster names");
                            ui.checkbox(
                                &mut settings.animate_highways,
                                "Animate one-way superhighways",
                            );

                            ui.add_space(10.0);
                            theme::section_label(ui, "3D SECTOR HOLOTABLE");
                            ui.add_space(3.0);
                            ui.checkbox(
                                &mut settings.show_3d_starfield,
                                "Deep-space starfield & nebula",
                            );
                            ui.checkbox(
                                &mut settings.show_3d_grid,
                                "Tactical ecliptic grid & sector hex",
                            );
                            ui.checkbox(
                                &mut settings.show_3d_stems,
                                "Vertical 3D elevation drop-lines",
                            );
                            ui.checkbox(
                                &mut settings.show_3d_gate_labels,
                                "Persistent gate destination tags",
                            );

                            if let Some(meta) = snapshot {
                                if !meta.game_version.is_empty() {
                                    ui.add_space(8.0);
                                    ui.separator();
                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "X4 Save Version: v{}",
                                            meta.game_version
                                        ))
                                        .size(11.0)
                                        .color(theme::TEXT_MUTED),
                                    );
                                }
                            }
                        });
                });

            if ui.input(|i| i.pointer.any_click()) {
                if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                    if !settings_btn_rect.contains(p) && !area.response.rect.contains(p) {
                        // Don't close if clicking inside an open ComboBox popup
                        if !ui.ctx().is_pointer_over_egui() {
                            self.settings_open = false;
                        }
                    }
                }
            }
        }

        // ── Keyboard Shortcuts Popover ────────────────────────────────────
        if self.shortcuts_open {
            let pop_w = 275.0;
            let pos = Pos2::new(
                (shortcuts_btn_rect.right() - pop_w).max(12.0),
                shortcuts_btn_rect.bottom() + 8.0,
            );
            let area = egui::Area::new(egui::Id::new("shortcuts-popover"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .show(ui.ctx(), |ui| {
                    theme::hud_frame()
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(pop_w);
                            ui.label(
                                egui::RichText::new("Keyboard & Mouse Controls")
                                    .size(13.5)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            );
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(6.0);

                            let shortcuts = [
                                ("Ctrl+F / /", "Global omni-search"),
                                ("Esc", "Clear selection / Exit 3D"),
                                ("Enter", "Open 3D view for sector"),
                                ("F / 0", "Fit universe map or 3D sector"),
                                ("T", "3D Top-Down tactical view"),
                                ("R / F5", "Reload latest X4 save"),
                                ("1 – 6", "Switch 2D map filter mode"),
                                ("+ / -", "Zoom map or 3D camera"),
                                ("L-Drag (3D)", "Orbit sector camera"),
                                ("R-Drag (3D)", "Pan sector camera"),
                                ("Dbl-Click Gate", "Jump to destination sector"),
                            ];
                            egui::Grid::new("shortcuts-grid")
                                .num_columns(2)
                                .spacing([12.0, 5.0])
                                .show(ui, |ui| {
                                    for (key, desc) in shortcuts {
                                        ui.label(
                                            egui::RichText::new(key)
                                                .size(11.0)
                                                .monospace()
                                                .strong()
                                                .color(theme::ACCENT),
                                        );
                                        ui.label(
                                            egui::RichText::new(desc)
                                                .size(11.5)
                                                .color(theme::TEXT_SECONDARY),
                                        );
                                        ui.end_row();
                                    }
                                });
                        });
                });

            if ui.input(|i| i.pointer.any_click()) {
                if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                    if !shortcuts_btn_rect.contains(p) && !area.response.rect.contains(p) {
                        self.shortcuts_open = false;
                    }
                }
            }
        }

        resp
    }
}

/// Draw a sleek 20×20 tactical hexagon emblem in the top-left brand lockup.
fn draw_brand_emblem(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
    let c = rect.center();
    let r = 8.5;
    let pts: Vec<Pos2> = (0..6)
        .map(|i| {
            let a = (i as f32) * std::f32::consts::FRAC_PI_3;
            Pos2::new(c.x + r * a.cos(), c.y + r * a.sin())
        })
        .collect();
    ui.painter().add(egui::Shape::Path(egui::epaint::PathShape {
        points: pts,
        closed: true,
        fill: theme::ACCENT_SOFT,
        stroke: egui::epaint::PathStroke::new(1.5, theme::ACCENT),
    }));
    ui.painter().circle_filled(c, 2.5, theme::SELECTION);
}

fn format_age(mtime: std::time::SystemTime) -> String {
    let elapsed = std::time::SystemTime::now()
        .duration_since(mtime)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match elapsed {
        0..=4 => "just now".to_string(),
        5..=59 => format!("{}s ago", elapsed),
        60..=3599 => format!("{}m ago", elapsed / 60),
        3600..=86399 => format!("{}h ago", elapsed / 3600),
        _ => format!("{}d ago", elapsed / 86400),
    }
}

/// Integer thousands separator with commas.
fn format_money(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_domain::universe::Sector;

    #[test]
    fn default_search_text_is_empty() {
        let bar = TopBar::default();
        assert!(bar.search_text.is_empty());
    }

    #[test]
    fn search_text_can_be_set() {
        let mut bar = TopBar::default();
        bar.search_text = "argon".into();
        assert_eq!(bar.search_text, "argon");
    }

    #[test]
    fn search_universe_matches_sectors_and_ranks_exact_first() {
        let mut u = Universe::default();
        u.sectors.push(Sector {
            id: SectorId(1),
            name: "Argon Prime".into(),
            map_position: glam::Vec2::ZERO,
            faction: None,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        u.sectors.push(Sector {
            id: SectorId(2),
            name: "Second Contact".into(),
            map_position: glam::Vec2::ZERO,
            faction: None,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        let hits = search_universe("argon", &u, None, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Argon Prime");
        assert_eq!(hits[0].target, SearchTarget::Sector(SectorId(1)));
    }

    #[test]
    fn search_universe_matches_live_entity_by_code() {
        let mut u = Universe::default();
        u.sectors.push(Sector {
            id: SectorId(1),
            name: "Argon Prime".into(),
            map_position: glam::Vec2::ZERO,
            faction: None,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        let mut w = World::new();
        w.insert_entity(
            42,
            "ship_arg_s_scout_01_a_macro".into(),
            LiveObjectKind::ShipSmall,
            None,
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("XYZ-999".into()),
        );
        let hits = search_universe("xyz-999", &u, Some(&w), 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].target,
            SearchTarget::LiveEntity {
                sector: SectorId(1),
                entity: 42
            }
        );
    }

    #[test]
    fn format_money_inserts_commas() {
        assert_eq!(format_money(0), "0");
        assert_eq!(format_money(42), "42");
        assert_eq!(format_money(999), "999");
        assert_eq!(format_money(1_000), "1,000");
        assert_eq!(format_money(40_000), "40,000");
        assert_eq!(format_money(1_234_567), "1,234,567");
        assert_eq!(format_money(1_000_000_000), "1,000,000,000");
    }

    #[test]
    fn format_age_buckets() {
        use std::time::{Duration, SystemTime};
        let now = SystemTime::now();
        assert_eq!(format_age(now), "just now");
        assert_eq!(format_age(now - Duration::from_secs(30)), "30s ago");
        assert_eq!(format_age(now - Duration::from_secs(120)), "2m ago");
        assert_eq!(format_age(now - Duration::from_secs(2 * 3600)), "2h ago");
        assert_eq!(format_age(now - Duration::from_secs(3 * 86400)), "3d ago");
    }
}

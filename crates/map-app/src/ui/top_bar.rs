use egui::{Color32, CornerRadius, Margin, Pos2, Sense, Stroke, Vec2};
use map_domain::filter::MapFilterMode;
use map_domain::ids::{ObjectId, SectorId};
use map_domain::universe::Universe;
use map_domain::world::{
    EntityId, LiveObjectKind, SnapshotMeta, TradeDirection, TradeOffer, World,
};

use crate::i18n::{Tr, UiLang};
use crate::settings::AppSettings;
use crate::theme;

/// One ranked match from the global omni-search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchTarget {
    Sector(SectorId),
    StaticObject {
        sector: SectorId,
        obj: ObjectId,
    },
    LiveEntity {
        sector: SectorId,
        entity: EntityId,
    },
    /// Open a 2D galaxy profitability heat map for a ware (`Sell` = stations
    /// selling so player can buy; `Buy` = stations buying so player can sell).
    TradeHeatmap {
        ware_id: String,
        direction: TradeDirection,
    },
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub title: String,
    pub subtitle: String,
    pub badge: &'static str,
    pub accent: Color32,
    pub target: SearchTarget,
    pub score: u8,
    /// Secondary sort key (higher comes first) so ware offers keep price order.
    rank_tie: i64,
}

#[derive(Default)]
pub struct TopBar {
    pub search_text: String,
    pub search_open: bool,
    pub search_cursor: usize,
    pub focus_search_next_frame: bool,
    pub settings_open: bool,
    pub shortcuts_open: bool,
    /// Draft text fields for manual Game & Save directory editing inside Settings.
    pub game_dir_draft: String,
    pub save_dir_draft: String,
    /// Tracks whether either language ComboBox inside Settings was open on the
    /// previous frame so clicking an option never dismisses the Settings popover.
    settings_combo_was_open: bool,
    settings_was_open: bool,
    /// Cached `search_universe` results keyed by `(query, snapshot_gen, ui_lang)`.
    search_cache_key: Option<(String, u64, UiLang)>,
    cached_search_hits: Vec<SearchHit>,
}

#[derive(Default)]
pub struct TopBarResponse {
    pub refresh_clicked: bool,
    pub locale_changed_to: Option<u32>,
    pub ui_locale_changed: bool,
    pub filter_changed_to: Option<MapFilterMode>,
    pub search_selected: Option<SearchTarget>,
    pub locate_player_clicked: bool,
    pub switch_to_2d_clicked: bool,
    pub switch_to_3d_clicked: bool,
    pub browse_game_dir_clicked: bool,
    pub browse_save_dir_clicked: bool,
    pub apply_game_dir: Option<std::path::PathBuf>,
    pub apply_save_dir: Option<std::path::PathBuf>,
    pub reset_game_dir_clicked: bool,
    pub reset_save_dir_clicked: bool,
    /// True when clicking outside dismissed an open popover this frame.
    pub dismissed_popover: bool,
    /// True when the search bar or popovers consumed Escape this frame.
    pub consumed_escape: bool,
}

/// Pure, fast global search across sectors, live stations/ships/codes, and static objects.
pub fn search_universe(
    query: &str,
    universe: &Universe,
    world: Option<&World>,
    limit: usize,
    tr: Tr,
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
                .map(|fid| crate::colors::faction_name(universe, fid, tr))
                .unwrap_or(tr.panel_unclaimed);
            let subtitle = if !cluster_name.is_empty() && cluster_name != sec.name {
                format!("{cluster_name} · {f_name}")
            } else {
                f_name.to_string()
            };
            hits.push(SearchHit {
                title: sec.name.clone(),
                subtitle,
                badge: tr.search_badge_sector,
                accent: f_col,
                target: SearchTarget::Sector(sec.id),
                score,
                rank_tie: 0,
            });
        }
    }

    // 2. Live stations & ships (only when query >= 2 chars to keep snappy).
    // Never break early at an arbitrary raw count — use bounded top-K retention
    // across the full scan so exact ship codes and stations are never dropped
    // behind hundreds of low-score ship substring matches.
    if let Some(world) = world
        && q.len() >= 2
    {
        let player_fid = universe.faction_strings.get("player").copied();
        let keep_k = limit.max(32);
        let prune_at = keep_k * 4;
        let mut entity_hits: Vec<SearchHit> = Vec::with_capacity(prune_at);
        let mut min_kept_score: u8 = 0;

        for (&eid, &sector_id) in &world.sectors {
            let is_docked = world.parent_of(eid).is_some();
            if is_docked {
                let is_player =
                    player_fid.is_some() && world.factions.get(&eid).copied() == player_fid;
                if !is_player {
                    continue;
                }
            }
            let code = world.codes.get(&eid).map(String::as_str).unwrap_or("");
            let code_lc = code.to_lowercase();
            let code_exact = !code_lc.is_empty() && code_lc == q;
            let code_match = code_exact || (!code_lc.is_empty() && code_lc.contains(&q));
            let code_strong = code_match && q.len() >= 3;

            let is_station = matches!(world.kinds.get(&eid), Some(LiveObjectKind::Station));
            let vault_state = world.vault_state_of(eid);
            let is_vault = matches!(world.kinds.get(&eid), Some(LiveObjectKind::Vault))
                || vault_state.is_some();
            let is_satellite = matches!(world.kinds.get(&eid), Some(LiveObjectKind::Satellite));
            let is_wreck = world.wreck_entities.contains(&eid);

            // Fast upper-bound score check: if we already have `keep_k` better
            // hits and this entity cannot possibly beat `min_kept_score` via
            // label match alone, skip resolving its full label.
            let max_base: u8 = if code_exact {
                98
            } else if code_strong {
                if is_station {
                    90
                } else if is_vault {
                    89
                } else {
                    88
                }
            } else if is_station {
                88
            } else if is_vault {
                86
            } else if is_satellite {
                68
            } else {
                76
            };
            let max_possible_score = if is_wreck {
                max_base.saturating_sub(if code_exact { 3 } else { 4 })
            } else {
                max_base
            };
            if entity_hits.len() >= keep_k && max_possible_score < min_kept_score {
                continue;
            }

            let label =
                crate::colors::resolve_entity_label_without_code_tr(world, universe, eid, tr);
            let label_lc = label.to_lowercase();
            let (vault_kind_en_lc, vault_kind_tr_lc) = if is_vault {
                (
                    vault_state
                        .map(|v| v.kind.label().to_lowercase())
                        .unwrap_or_else(|| "data vault".to_string()),
                    vault_state
                        .map(|v| tr.vault_kind(&v.kind).to_lowercase())
                        .unwrap_or_else(|| tr.vault_data.to_lowercase()),
                )
            } else {
                (String::new(), String::new())
            };
            let vault_kw_match = if is_vault {
                let kind = vault_state
                    .map(|v| v.kind)
                    .unwrap_or(map_domain::world::VaultKind::DataVault);
                let other_kinds: &[map_domain::world::VaultKind] = match kind {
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
                vault_kind_en_lc.contains(&q)
                    || vault_kind_tr_lc.contains(&q)
                    || "vault".contains(&q)
                    || tr.search_keywords_vault().iter().any(|kw| {
                        let kw_lc = kw.to_lowercase();
                        let is_other_kind = other_kinds.iter().any(|ok| {
                            kw_lc == tr.vault_kind(ok).to_lowercase()
                                || kw_lc == ok.label().to_lowercase()
                        });
                        !is_other_kind && kw_lc.contains(&q)
                    })
            } else {
                false
            };
            let label_match = label_lc.contains(&q) || vault_kw_match;

            if !code_match && !label_match {
                continue;
            }

            let vault_opened = vault_state.is_some_and(|v| v.is_opened);
            let base_score: u8 = if code_exact {
                98
            } else if code_strong {
                if is_station {
                    90
                } else if is_vault {
                    89
                } else {
                    88
                }
            } else if is_station && label_lc.starts_with(&q) {
                88
            } else if is_vault
                && (label_lc.starts_with(&q)
                    || vault_kind_en_lc.starts_with(&q)
                    || vault_kind_tr_lc.starts_with(&q))
            {
                86
            } else if (is_station && code_match) || is_vault {
                80
            } else if is_station {
                78
            } else if is_satellite && label_lc.starts_with(&q) {
                68
            } else if is_satellite && code_match {
                64
            } else if is_satellite {
                56
            } else if label_lc.starts_with(&q) {
                76
            } else if code_match {
                72
            } else {
                62
            };
            let score = if is_wreck {
                base_score.saturating_sub(if code_exact { 3 } else { 4 })
            } else if (is_vault && vault_opened && !code_exact) || is_docked {
                base_score.saturating_sub(1)
            } else {
                base_score
            };

            if entity_hits.len() >= keep_k && score < min_kept_score {
                continue;
            }

            let sec_name = universe
                .sector(sector_id)
                .map(|s| s.name.as_str())
                .unwrap_or(tr.search_unknown_sector);
            let f_col = if is_wreck {
                theme::WRECK_SLATE
            } else if is_vault {
                if vault_opened {
                    theme::VAULT_OPENED
                } else {
                    theme::VAULT_CLOSED
                }
            } else {
                world
                    .factions
                    .get(&eid)
                    .copied()
                    .map(|fid| crate::colors::faction_color(universe, fid))
                    .unwrap_or(theme::TEXT_MUTED)
            };
            let mut sub_parts: Vec<&str> = Vec::with_capacity(3);
            if !code.is_empty() {
                sub_parts.push(code);
            }
            if is_vault {
                sub_parts.push(if vault_opened {
                    tr.search_sub_opened
                } else {
                    tr.search_sub_closed
                });
            } else if is_docked {
                sub_parts.push(tr.search_sub_docked);
            }
            sub_parts.push(sec_name);
            let subtitle = sub_parts.join(" · ");

            let badge = if is_wreck {
                tr.search_badge_wreck
            } else if is_vault {
                tr.search_badge_vault
            } else if is_station {
                tr.search_badge_station
            } else if is_satellite {
                tr.search_badge_satellite
            } else if is_docked {
                tr.search_badge_docked
            } else {
                tr.search_badge_ship
            };

            entity_hits.push(SearchHit {
                title: label,
                subtitle,
                badge,
                accent: f_col,
                target: SearchTarget::LiveEntity {
                    sector: sector_id,
                    entity: eid,
                },
                score,
                rank_tie: 0,
            });

            if entity_hits.len() >= prune_at {
                entity_hits
                    .sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
                entity_hits.truncate(keep_k);
                min_kept_score = entity_hits.last().map(|h| h.score).unwrap_or(0);
            }
        }

        if entity_hits.len() > keep_k {
            entity_hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
            entity_hits.truncate(keep_k);
        }
        hits.extend(entity_hits);

        // 2b. Ware Trade Search — stations actively Selling or Buying matching wares
        hits.extend(search_ware_trades(&q, universe, world, tr));
    }

    // 3. Static landmarks / anomalies / gates
    if q.len() >= 2 {
        for sec in &universe.sectors {
            for obj in &sec.static_objects {
                let display_name = tr.format_static_object_name(&obj.name);
                if obj.name.to_lowercase().contains(&q) || display_name.to_lowercase().contains(&q)
                {
                    hits.push(SearchHit {
                        title: display_name,
                        subtitle: format!("{} · {}", tr.static_kind(&obj.kind), sec.name),
                        badge: tr.search_badge_object,
                        accent: theme::GATE_BLUE,
                        target: SearchTarget::StaticObject {
                            sector: sec.id,
                            obj: obj.id,
                        },
                        score: 68,
                        rank_tie: 0,
                    });
                }
            }
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.rank_tie.cmp(&a.rank_tie))
            .then_with(|| a.title.cmp(&b.title))
    });
    hits.truncate(limit);
    hits
}

/// Match ware names/IDs against live station trade offers and return:
/// 1. Two profitability heat map prompt options per matched ware (Buy & Sell),
///    ranked ahead of individual station offers so searching a good immediately
///    prompts Buy vs Sell heat map selection.
/// 2. Individual best Sellers (lowest price first) and Buyers (highest price first).
fn search_ware_trades(q: &str, universe: &Universe, world: &World, tr: Tr) -> Vec<SearchHit> {
    if q.len() < 2 || world.trade_offers.is_empty() {
        return Vec::new();
    }
    let q_compact: String = q
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .collect();

    struct TradeCandidate<'a> {
        score: u8,
        eid: EntityId,
        sector_id: SectorId,
        ware_name: String,
        offer: &'a TradeOffer,
    }

    struct WareHeatmapSummary {
        ware_id: String,
        ware_name: String,
        score: u8,
        sell_sectors: std::collections::HashSet<SectorId>,
        best_sell_price_cents: Option<i64>,
        buy_sectors: std::collections::HashSet<SectorId>,
        best_buy_price_cents: Option<i64>,
    }

    let mut sells: Vec<TradeCandidate<'_>> = Vec::new();
    let mut buys: Vec<TradeCandidate<'_>> = Vec::new();
    let mut ware_summaries: std::collections::HashMap<String, WareHeatmapSummary> =
        std::collections::HashMap::new();

    for (&eid, offers) in &world.trade_offers {
        if world.wreck_entities.contains(&eid) {
            continue;
        }
        let Some(&sector_id) = world.sectors.get(&eid) else {
            continue;
        };
        for offer in offers {
            if offer.amount <= 0 {
                continue;
            }
            let ware_display = crate::colors::resolve_ware_name(universe, &offer.ware_id);
            let name_lc = ware_display.to_lowercase();
            let id_lc = offer.ware_id.to_lowercase();

            let score = if name_lc == q || (!q_compact.is_empty() && id_lc == q_compact) {
                94
            } else if name_lc.starts_with(q)
                || (!q_compact.is_empty() && q_compact.len() >= 3 && id_lc.starts_with(&q_compact))
            {
                87
            } else if name_lc.contains(q)
                || (!q_compact.is_empty() && q_compact.len() >= 3 && id_lc.contains(&q_compact))
            {
                80
            } else {
                0
            };
            if score == 0 {
                continue;
            }

            let summary =
                ware_summaries
                    .entry(id_lc.clone())
                    .or_insert_with(|| WareHeatmapSummary {
                        ware_id: id_lc,
                        ware_name: ware_display.clone(),
                        score,
                        sell_sectors: std::collections::HashSet::new(),
                        best_sell_price_cents: None,
                        buy_sectors: std::collections::HashSet::new(),
                        best_buy_price_cents: None,
                    });
            summary.score = summary.score.max(score);
            match offer.direction {
                TradeDirection::Sell => {
                    summary.sell_sectors.insert(sector_id);
                    summary.best_sell_price_cents = Some(
                        summary
                            .best_sell_price_cents
                            .map_or(offer.price_cents, |cur| cur.min(offer.price_cents)),
                    );
                }
                TradeDirection::Buy => {
                    summary.buy_sectors.insert(sector_id);
                    summary.best_buy_price_cents = Some(
                        summary
                            .best_buy_price_cents
                            .map_or(offer.price_cents, |cur| cur.max(offer.price_cents)),
                    );
                }
            }

            let cand = TradeCandidate {
                score,
                eid,
                sector_id,
                ware_name: ware_display,
                offer,
            };
            match offer.direction {
                TradeDirection::Sell => sells.push(cand),
                TradeDirection::Buy => buys.push(cand),
            }
        }
    }

    // Best sellers: highest match quality, then cheapest price, then highest available stock
    sells.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.offer.price_cents.cmp(&b.offer.price_cents))
            .then_with(|| b.offer.amount.cmp(&a.offer.amount))
            .then_with(|| a.eid.cmp(&b.eid))
    });
    // Best buyers: highest match quality, then highest buy price, then highest demand
    buys.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.offer.price_cents.cmp(&a.offer.price_cents))
            .then_with(|| b.offer.amount.cmp(&a.offer.amount))
            .then_with(|| a.eid.cmp(&b.eid))
    });

    const MAX_WARE_HEATMAPS: usize = 3;
    const MAX_PER_SIDE: usize = 6;
    let mut out = Vec::with_capacity(MAX_WARE_HEATMAPS * 2 + MAX_PER_SIDE * 2);

    // Emit paired Buy & Sell profitability heat map options for the top matching wares.
    let mut summaries: Vec<WareHeatmapSummary> = ware_summaries.into_values().collect();
    summaries.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| {
                (b.sell_sectors.len() + b.buy_sectors.len())
                    .cmp(&(a.sell_sectors.len() + a.buy_sectors.len()))
            })
            .then_with(|| a.ware_name.cmp(&b.ware_name))
    });

    let format_best_price =
        |ware_id: &str, direction: TradeDirection, price_cents: i64| -> String {
            let probe = TradeOffer {
                ware_id: ware_id.to_string(),
                direction,
                price_cents,
                amount: 1,
                is_supply: false,
            };
            let price_base = theme::format_credits(probe.price_cr_rounded());
            let eval = universe
                .ware_prices
                .get(ware_id)
                .copied()
                .and_then(|wp| probe.evaluate(wp));
            match eval {
                Some(ev) => format!(
                    "{price_base} ({})",
                    theme::format_signed_pct_rounded(ev.price_delta_pct)
                ),
                None => price_base,
            }
        };

    for (idx, s) in summaries.into_iter().take(MAX_WARE_HEATMAPS).enumerate() {
        // Score +2 above individual station offers of the same match tier, while
        // staying below exact sector name matches (100).
        let hm_score = s.score.saturating_add(2).min(98);
        let base_tie = ((MAX_WARE_HEATMAPS - idx) as i64) * 100;

        let buy_from_sub = if let Some(best) = s.best_sell_price_cents {
            tr.fmt2(
                tr.search_stations_selling_best,
                tr.plural_sectors(s.sell_sectors.len()),
                format_best_price(&s.ware_id, TradeDirection::Sell, best),
            )
        } else {
            tr.search_stations_selling_none.to_string()
        };
        out.push(SearchHit {
            title: tr.fmt1(tr.search_buy_heatmap_title, &s.ware_name),
            subtitle: buy_from_sub,
            badge: tr.search_badge_buy_map,
            accent: theme::WARN_AMBER,
            target: SearchTarget::TradeHeatmap {
                ware_id: s.ware_id.clone(),
                direction: TradeDirection::Sell,
            },
            score: hm_score,
            rank_tie: base_tie + 2,
        });

        let sell_to_sub = if let Some(best) = s.best_buy_price_cents {
            tr.fmt2(
                tr.search_stations_buying_best,
                tr.plural_sectors(s.buy_sectors.len()),
                format_best_price(&s.ware_id, TradeDirection::Buy, best),
            )
        } else {
            tr.search_stations_buying_none.to_string()
        };
        out.push(SearchHit {
            title: tr.fmt1(tr.search_sell_heatmap_title, &s.ware_name),
            subtitle: sell_to_sub,
            badge: tr.search_badge_sell_map,
            accent: theme::SUCCESS_GREEN,
            target: SearchTarget::TradeHeatmap {
                ware_id: s.ware_id,
                direction: TradeDirection::Buy,
            },
            score: hm_score,
            rank_tie: base_tie + 1,
        });
    }

    let make_hit = |c: TradeCandidate<'_>, rank_tie: i64| -> SearchHit {
        let station =
            crate::colors::resolve_entity_label_without_code_tr(world, universe, c.eid, tr);
        let sec_name = universe
            .sector(c.sector_id)
            .map(|s| s.name.as_str())
            .unwrap_or(tr.search_unknown_sector);
        let price_base = theme::format_credits(c.offer.price_cr_rounded());
        let eval = universe
            .ware_prices
            .get(&c.offer.ware_id)
            .or_else(|| universe.ware_prices.get(&c.offer.ware_id.to_lowercase()))
            .copied()
            .and_then(|wp| c.offer.evaluate(wp));
        let price_txt = match eval {
            Some(ev) => format!(
                "{price_base} ({})",
                theme::format_signed_pct_rounded(ev.price_delta_pct)
            ),
            None => price_base,
        };
        let (badge, accent, stock_txt) = match c.offer.direction {
            TradeDirection::Sell => (
                tr.search_badge_sells,
                theme::WARN_AMBER,
                tr.fmt1(
                    tr.panel_trade_avail_short,
                    format_money(c.offer.amount.max(0) as u64),
                ),
            ),
            TradeDirection::Buy => (
                tr.search_badge_buys,
                theme::SUCCESS_GREEN,
                tr.fmt1(
                    tr.panel_trade_req_short,
                    format_money(c.offer.amount.max(0) as u64),
                ),
            ),
        };
        SearchHit {
            title: station,
            subtitle: format!(
                "{} · {} · {} · {}",
                c.ware_name, price_txt, stock_txt, sec_name
            ),
            badge,
            accent,
            target: SearchTarget::LiveEntity {
                sector: c.sector_id,
                entity: c.eid,
            },
            score: c.score,
            rank_tie,
        }
    };

    for (i, c) in sells.into_iter().take(MAX_PER_SIDE).enumerate() {
        // Interleave top sellers & buyers (even ranks for SELLS, odd for BUYS)
        let rank_tie = ((MAX_PER_SIDE - i) as i64) * 2 + 1;
        out.push(make_hit(c, rank_tie));
    }
    for (i, c) in buys.into_iter().take(MAX_PER_SIDE).enumerate() {
        let rank_tie = ((MAX_PER_SIDE - i) as i64) * 2;
        out.push(make_hit(c, rank_tie));
    }
    out
}

impl TopBar {
    /// Synchronize the editable directory draft inputs with the active paths.
    pub fn sync_path_drafts(
        &mut self,
        game_dir: Option<&std::path::Path>,
        save_dir: Option<&std::path::Path>,
    ) {
        self.game_dir_draft = game_dir
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.save_dir_draft = save_dir
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        universe: &Universe,
        world: Option<&World>,
        snapshot: Option<&SnapshotMeta>,
        snapshot_gen: u64,
        snapshot_error: Option<&str>,
        loading: bool,
        in_3d_mode: bool,
        has_selected_sector: bool,
        current_filter: MapFilterMode,
        filter_match_count: Option<usize>,
        settings: &mut AppSettings,
        active_game_dir: Option<&map_io::game_path::ResolvedPath>,
        active_save_dir: Option<&map_io::game_path::ResolvedPath>,
        folder_picker_busy: bool,
        tr: Tr,
    ) -> TopBarResponse {
        let mut resp = TopBarResponse::default();
        let search_id = ui.make_persistent_id("global-omni-search");

        // Handle Esc closing popovers or search first (unless an inner egui popup
        // like a ComboBox dropdown is open — let egui dismiss that dropdown first).
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.settings_open {
                if !ui.ctx().any_popup_open() && !self.settings_combo_was_open {
                    self.settings_open = false;
                }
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

        // Responsive layout breakpoints so 800x600 never clips or overflows
        let avail_w = ui.available_width();
        let show_brand_text = avail_w >= 960.0;
        let show_full_switcher = avail_w >= 1050.0;
        let show_full_telemetry = avail_w >= 1140.0;
        let show_player_label = avail_w >= 1280.0;
        let show_refresh_label = avail_w >= 980.0;
        let search_w = if avail_w >= 1240.0 {
            240.0
        } else if avail_w >= 1050.0 {
            195.0
        } else if avail_w >= 860.0 {
            165.0
        } else {
            140.0
        };
        let filter_w = if avail_w >= 1140.0 { 134.0 } else { 108.0 };

        let mut search_rect = egui::Rect::NOTHING;
        let mut settings_btn_rect = egui::Rect::NOTHING;
        let mut shortcuts_btn_rect = egui::Rect::NOTHING;

        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = if avail_w >= 1050.0 { 8.0 } else { 6.0 };

            // ── Brand Mark ────────────────────────────────────────────────
            draw_brand_emblem(ui);
            if show_brand_text {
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
                ui.add_space(4.0);
            }
            ui.separator();

            // ── Segmented 2D Map | 3D Sector View Switcher ────────────────
            egui::Frame::new()
                .fill(theme::BG_DARK)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::same(2))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;

                        let map_lbl = if show_full_switcher {
                            tr.top_2d_map
                        } else {
                            tr.top_2d_short
                        };
                        let map_active = !in_3d_mode;
                        let map_btn = ui.add(
                            egui::Button::new(
                                egui::RichText::new(map_lbl).size(11.5).strong().color(
                                    if map_active {
                                        theme::ACCENT
                                    } else {
                                        theme::TEXT_SECONDARY
                                    },
                                ),
                            )
                            .fill(if map_active {
                                theme::ACCENT_SOFT
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(if map_active {
                                Stroke::new(1.0, theme::with_alpha(theme::ACCENT, 150))
                            } else {
                                Stroke::NONE
                            })
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(0.0, 22.0)),
                        );
                        if map_btn.on_hover_text(tr.top_2d_tip).clicked() && in_3d_mode {
                            resp.switch_to_2d_clicked = true;
                        }

                        let sec_lbl = if show_full_switcher {
                            tr.top_3d_sector
                        } else {
                            tr.top_3d_short
                        };
                        let sec_active = in_3d_mode;
                        let can_enter_3d = in_3d_mode || has_selected_sector;
                        let sec_btn = ui.add_enabled(
                            can_enter_3d,
                            egui::Button::new(
                                egui::RichText::new(sec_lbl).size(11.5).strong().color(
                                    if sec_active {
                                        theme::ACCENT
                                    } else if can_enter_3d {
                                        theme::TEXT_PRIMARY
                                    } else {
                                        theme::TEXT_FAINT
                                    },
                                ),
                            )
                            .fill(if sec_active {
                                theme::ACCENT_SOFT
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(if sec_active {
                                Stroke::new(1.0, theme::with_alpha(theme::ACCENT, 150))
                            } else {
                                Stroke::NONE
                            })
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(0.0, 22.0)),
                        );
                        let sec_tip = if can_enter_3d {
                            tr.top_3d_tip
                        } else {
                            tr.top_3d_disabled_tip
                        };
                        if sec_btn
                            .on_hover_text(sec_tip)
                            .on_disabled_hover_text(sec_tip)
                            .clicked()
                            && !in_3d_mode
                            && has_selected_sector
                        {
                            resp.switch_to_3d_clicked = true;
                        }
                    });
                });

            // ── Global Omni-Search Input ──────────────────────────────────
            let search_hint = if avail_w >= 1050.0 {
                tr.search_hint_wide
            } else {
                tr.search_hint_compact
            };
            let search_out = ui.add(
                egui::TextEdit::singleline(&mut self.search_text)
                    .id(search_id)
                    .hint_text(search_hint)
                    .desired_width(search_w)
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

            if !self.search_text.is_empty()
                && ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("✕").size(10.5).color(theme::TEXT_MUTED),
                        )
                        .fill(theme::BG_WIDGET)
                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(5))
                        .min_size(Vec2::new(22.0, 22.0)),
                    )
                    .on_hover_text(tr.search_clear_tip)
                    .clicked()
            {
                self.search_text.clear();
                self.search_open = false;
            }

            // ── Map Filter Selector (only shown in 2D Universe Map mode) ──
            if !in_3d_mode {
                let filter_active = current_filter != MapFilterMode::Normal;
                let filter_label = match (filter_active, filter_match_count) {
                    (true, Some(n)) => format!("{} ({})", tr.filter_mode(&current_filter), n),
                    _ => tr.filter_mode(&current_filter).to_string(),
                };
                let mut chosen_filter = current_filter;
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
                    .width(filter_w)
                    .selected_text(text)
                    .show_ui(ui, |ui| {
                        for mode in MapFilterMode::all() {
                            ui.selectable_value(&mut chosen_filter, mode, tr.filter_mode(&mode));
                        }
                    });
                if chosen_filter != current_filter {
                    resp.filter_changed_to = Some(chosen_filter);
                }
                if filter_active
                    && ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("✕").size(10.0).color(theme::ACCENT),
                            )
                            .fill(theme::ACCENT_SOFT)
                            .stroke(Stroke::new(1.0, theme::with_alpha(theme::ACCENT, 120)))
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(22.0, 22.0)),
                        )
                        .on_hover_text(tr.top_clear_filter_tip)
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
                    .on_hover_text(tr.top_shortcuts_tip);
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
                    .on_hover_text(tr.top_settings_tip);
                settings_btn_rect = set_btn.rect;
                if set_btn.clicked() {
                    self.settings_open = !self.settings_open;
                    self.shortcuts_open = false;
                }

                // Refresh save button (compact icon-only at narrow widths)
                let refresh_lbl = if show_refresh_label {
                    tr.top_refresh
                } else {
                    "↻"
                };
                if ui
                    .add_enabled(
                        !loading,
                        egui::Button::new(
                            egui::RichText::new(refresh_lbl)
                                .size(12.0)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_WIDGET)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(26.0, 26.0)),
                    )
                    .on_hover_text(tr.top_refresh_tip)
                    .clicked()
                {
                    resp.refresh_clicked = true;
                }

                // Telemetry / Loading / Error status (responsive at narrow widths)
                if loading {
                    let load_lbl = if snapshot.is_some() {
                        tr.top_reloading_save
                    } else {
                        tr.top_loading_save
                    };
                    if show_full_telemetry {
                        egui::Frame::new()
                            .fill(theme::ACCENT_SOFT)
                            .stroke(Stroke::new(1.0, theme::with_alpha(theme::ACCENT, 120)))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                // Parent layout is RTL — add rightmost item first so the
                                // frame hugs its content instead of expanding across the bar.
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(load_lbl)
                                            .size(11.5)
                                            .color(theme::ACCENT),
                                    );
                                    ui.add(egui::Spinner::new().size(13.0).color(theme::ACCENT));
                                });
                            });
                    } else {
                        ui.add(egui::Spinner::new().size(15.0).color(theme::ACCENT))
                            .on_hover_text(load_lbl);
                    }
                } else if let Some(err) = snapshot_error {
                    egui::Frame::new()
                        .fill(theme::with_alpha(theme::DANGER_RED, 28))
                        .stroke(Stroke::new(1.0, theme::with_alpha(theme::DANGER_RED, 130)))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(7, 3))
                        .show(ui, |ui| {
                            let msg = if show_full_telemetry {
                                tr.top_save_load_failed
                            } else {
                                "⚠"
                            };
                            ui.label(
                                egui::RichText::new(msg)
                                    .size(11.5)
                                    .strong()
                                    .color(theme::DANGER_RED),
                            )
                            .on_hover_text(err);
                        });
                } else if let Some(meta) = snapshot {
                    let age_txt = format_age(meta.mtime, tr);
                    let money_txt = format!("{} Cr", format_money(meta.player_money));
                    let time_txt = theme::format_game_time(meta.game_time_seconds);

                    if show_full_telemetry {
                        egui::Frame::new()
                            .fill(theme::BG_DARK)
                            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                // Parent layout is RTL — emit items right-to-left so the
                                // visual reading order is `● age · money · time` while the
                                // frame hugs its exact content width.
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.label(
                                        egui::RichText::new(&time_txt)
                                            .size(11.5)
                                            .monospace()
                                            .color(theme::TEXT_SECONDARY),
                                    );
                                    ui.label(egui::RichText::new("·").color(theme::TEXT_FAINT));
                                    ui.label(
                                        egui::RichText::new(&money_txt)
                                            .size(11.5)
                                            .monospace()
                                            .color(theme::TEXT_PRIMARY),
                                    );
                                    ui.label(egui::RichText::new("·").color(theme::TEXT_FAINT));
                                    ui.label(
                                        egui::RichText::new(&age_txt)
                                            .size(11.5)
                                            .color(theme::TEXT_SECONDARY),
                                    );
                                    ui.label(
                                        egui::RichText::new("●")
                                            .size(9.0)
                                            .color(theme::SUCCESS_GREEN),
                                    );
                                });
                            });
                    } else {
                        // Compact live status dot with full telemetry on hover
                        let tip = tr.fmt3(tr.top_telemetry_hover, &age_txt, &money_txt, &time_txt);
                        egui::Frame::new()
                            .fill(theme::BG_DARK)
                            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(6, 4))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new("●")
                                        .size(9.5)
                                        .color(theme::SUCCESS_GREEN),
                                )
                                .on_hover_text(tip);
                            });
                    }

                    // Clickable Player Location button (capped with "…" truncation so long modded
                    // macro/sector names never crowd the top bar; full name on hover).
                    if !meta.player_location_name.is_empty() {
                        let loc_name = crate::colors::resolve_location_name(
                            &meta.player_location_name,
                            universe,
                        );
                        let loc_lbl = if show_player_label {
                            let short = theme::truncate_chars(&loc_name, 22);
                            format!("◎ {short}")
                        } else {
                            "◎".to_string()
                        };
                        let loc_tip = tr.fmt1(tr.top_jump_player_sector_tip, &loc_name);
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(loc_lbl)
                                        .size(11.5)
                                        .color(theme::PLAYER_CYAN),
                                )
                                .fill(theme::with_alpha(theme::PLAYER_CYAN, 24))
                                .stroke(Stroke::new(
                                    1.0,
                                    theme::with_alpha(theme::PLAYER_CYAN, 110),
                                ))
                                .corner_radius(CornerRadius::same(6))
                                .min_size(Vec2::new(26.0, 24.0)),
                            )
                            .on_hover_text(loc_tip)
                            .clicked()
                        {
                            resp.locate_player_clicked = true;
                        }
                    }
                } else if !universe.sectors.is_empty() {
                    let lbl = if show_full_telemetry {
                        tr.top_no_save_wide
                    } else {
                        tr.top_no_save_compact
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(lbl).size(11.5).color(theme::WARN_AMBER),
                            )
                            .fill(theme::with_alpha(theme::WARN_AMBER, 22))
                            .stroke(Stroke::new(1.0, theme::with_alpha(theme::WARN_AMBER, 96)))
                            .corner_radius(CornerRadius::same(6))
                            .min_size(Vec2::new(26.0, 24.0)),
                        )
                        .on_hover_text(tr.top_no_save_tip)
                        .clicked()
                    {
                        self.settings_open = true;
                        self.shortcuts_open = false;
                        self.search_open = false;
                    }
                }
            });
        });

        let screen = ui.ctx().content_rect();

        // ── Floating Omni-Search Results Popover (cached by `(query, snapshot_gen, ui_lang)`) ──
        if self.search_open && !self.search_text.trim().is_empty() {
            let cache_hit = self.search_cache_key.as_ref().is_some_and(|(q, g, lang)| {
                *q == self.search_text && *g == snapshot_gen && *lang == tr.lang()
            });
            if !cache_hit {
                self.cached_search_hits =
                    search_universe(&self.search_text, universe, world, 16, tr);
                self.search_cache_key = Some((self.search_text.clone(), snapshot_gen, tr.lang()));
            }
            let hits = &self.cached_search_hits;
            let mut enter_selected: Option<SearchTarget> = None;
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
                    enter_selected = Some(hits[self.search_cursor].target.clone());
                }
            }

            let pop_w = 400.0_f32.min((screen.width() - 24.0).max(240.0));
            let pop_x = search_rect.left().clamp(
                screen.left() + 10.0,
                (screen.right() - pop_w - 14.0).max(10.0),
            );
            let popup_pos = Pos2::new(pop_x, search_rect.bottom() + 6.0);
            let max_scroll_h = (screen.bottom() - popup_pos.y - 28.0).clamp(160.0, 380.0);

            let mut next_cursor = self.search_cursor;
            let mut click_selected: Option<SearchTarget> = None;
            let area_resp = egui::Area::new(egui::Id::unique("omni-search-popover"))
                .order(egui::Order::Foreground)
                .fixed_pos(popup_pos)
                .show(ui.ctx(), |ui| {
                    theme::popover_frame()
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_width(pop_w);
                            if hits.is_empty() {
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new(tr.search_no_results)
                                        .size(12.0)
                                        .color(theme::TEXT_MUTED),
                                );
                                ui.add_space(6.0);
                            } else {
                                let est_h = (hits.len() as f32 * 52.0).min(max_scroll_h);
                                egui::ScrollArea::vertical()
                                    .min_scrolled_height(est_h)
                                    .max_height(max_scroll_h)
                                    .show(ui, |ui| {
                                        for (idx, hit) in hits.iter().enumerate() {
                                            let bg_idx = ui.painter().add(egui::Shape::Noop);
                                            let row = egui::Frame::new()
                                                .fill(Color32::TRANSPARENT)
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
                                                        let text_w = (ui.available_width() - 78.0)
                                                            .max(120.0);
                                                        ui.allocate_ui_with_layout(
                                                            Vec2::new(text_w, 0.0),
                                                            egui::Layout::top_down(
                                                                egui::Align::LEFT,
                                                            ),
                                                            |ui| {
                                                                ui.spacing_mut().item_spacing.y =
                                                                    1.0;
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(
                                                                            &hit.title,
                                                                        )
                                                                        .size(12.5)
                                                                        .strong()
                                                                        .color(theme::TEXT_PRIMARY),
                                                                    )
                                                                    .truncate()
                                                                    .selectable(false),
                                                                );
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(
                                                                            &hit.subtitle,
                                                                        )
                                                                        .size(10.5)
                                                                        .color(theme::TEXT_MUTED),
                                                                    )
                                                                    .truncate()
                                                                    .selectable(false),
                                                                );
                                                            },
                                                        );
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
                                                next_cursor = idx;
                                                ui.ctx().set_cursor_icon(
                                                    egui::CursorIcon::PointingHand,
                                                );
                                            }
                                            if idx == next_cursor || click.hovered() {
                                                ui.painter().set(
                                                    bg_idx,
                                                    egui::Shape::Rect(
                                                        egui::epaint::RectShape::new(
                                                            row.response.rect,
                                                            CornerRadius::same(6),
                                                            theme::BG_HOVER,
                                                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                                                            egui::StrokeKind::Inside,
                                                        ),
                                                    ),
                                                );
                                            }
                                            if click.clicked() {
                                                click_selected = Some(hit.target.clone());
                                            }
                                        }
                                    });
                            }
                        });
                });

            self.search_cursor = next_cursor;
            if let Some(target) = click_selected.or(enter_selected) {
                resp.search_selected = Some(target);
                self.search_open = false;
                self.search_text.clear();
                ui.memory_mut(|m| m.surrender_focus(search_id));
            }

            // Close popover on click outside search bar & popover
            if ui.input(|i| i.pointer.any_click())
                && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
                && !search_rect.contains(pos)
                && !area_resp.response.rect.contains(pos)
            {
                self.search_open = false;
                resp.dismissed_popover = true;
            }
        }

        // ── Settings Popover ──────────────────────────────────────────────
        if self.settings_open {
            if !self.settings_was_open {
                self.sync_path_drafts(
                    active_game_dir
                        .map(|r| r.path.as_path())
                        .or(settings.game_dir.as_deref()),
                    active_save_dir
                        .map(|r| r.path.as_path())
                        .or(settings.save_dir.as_deref()),
                );
            }
            let pop_w = 340.0_f32.min((screen.width() - 28.0).max(250.0));
            let pos = Pos2::new(
                (settings_btn_rect.right() - pop_w).clamp(
                    screen.left() + 10.0,
                    (screen.right() - pop_w - 14.0).max(10.0),
                ),
                settings_btn_rect.bottom() + 8.0,
            );
            let max_pop_h = (screen.bottom() - pos.y - 20.0).max(220.0);
            let mut locale_combo_open = false;
            let mut ui_locale_combo_open = false;
            let area = egui::Area::new(egui::Id::unique("settings-popover"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .show(ui.ctx(), |ui| {
                    theme::popover_frame()
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(pop_w);
                            ui.label(
                                egui::RichText::new(tr.settings_title)
                                    .size(13.5)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            );
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(6.0);

                            egui::ScrollArea::vertical()
                                .max_height(max_pop_h - 46.0)
                                .show(ui, |ui| {
                                    // ── DIRECTORIES ───────────────────────
                                    theme::section_label(ui, tr.settings_section_directories);
                                    ui.add_space(4.0);

                                    // 1. Game Directory
                                    let (g_badge, g_col) =
                                        crate::path_source_label(active_game_dir, tr);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(tr.settings_game_folder)
                                                .size(11.5)
                                                .strong()
                                                .color(theme::TEXT_SECONDARY),
                                        );
                                        theme::pill_badge(ui, g_badge, g_col);
                                    });
                                    ui.add_space(2.0);
                                    let g_trimmed = self.game_dir_draft.trim();
                                    let g_nonempty = !g_trimmed.is_empty();
                                    let g_draft_path = std::path::PathBuf::from(g_trimmed);
                                    let g_draft_valid = g_nonempty
                                        && map_io::game_path::is_valid_game_dir(&g_draft_path);
                                    let g_changed = active_game_dir
                                        .map(|r| r.path != g_draft_path)
                                        .unwrap_or(g_nonempty);
                                    ui.horizontal(|ui| {
                                        let edit_w = (pop_w - 86.0).max(120.0);
                                        let ed = ui.add_sized(
                                            [edit_w, 24.0],
                                            egui::TextEdit::singleline(&mut self.game_dir_draft)
                                                .hint_text(tr.settings_game_folder_hint)
                                                .font(egui::TextStyle::Monospace),
                                        );
                                        if ed.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                            && g_draft_valid
                                        {
                                            resp.apply_game_dir = Some(g_draft_path.clone());
                                        }
                                        if ui
                                            .add_enabled(
                                                !folder_picker_busy,
                                                egui::Button::new(
                                                    egui::RichText::new(tr.setup_browse).size(11.5),
                                                )
                                                .min_size(Vec2::new(66.0, 24.0)),
                                            )
                                            .clicked()
                                        {
                                            resp.browse_game_dir_clicked = true;
                                        }
                                    });
                                    ui.horizontal(|ui| {
                                        if g_changed {
                                            if ui
                                                .add_enabled(
                                                    g_draft_valid,
                                                    egui::Button::new(
                                                        egui::RichText::new(tr.settings_apply)
                                                            .size(11.0),
                                                    )
                                                    .min_size(Vec2::new(48.0, 20.0)),
                                                )
                                                .clicked()
                                            {
                                                resp.apply_game_dir = Some(g_draft_path.clone());
                                            }
                                            if g_nonempty && !g_draft_valid {
                                                ui.label(
                                                    egui::RichText::new(tr.settings_needs_archives)
                                                        .size(10.5)
                                                        .color(theme::WARN_AMBER),
                                                );
                                            }
                                        }
                                        if settings.game_dir.is_some()
                                            && ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new(tr.settings_reset_auto)
                                                            .size(10.5)
                                                            .color(theme::TEXT_SECONDARY),
                                                    )
                                                    .min_size(Vec2::new(0.0, 20.0)),
                                                )
                                                .clicked()
                                        {
                                            resp.reset_game_dir_clicked = true;
                                        }
                                    });

                                    ui.add_space(7.0);

                                    // 2. Save Directory
                                    let (s_badge, s_col) =
                                        crate::path_source_label(active_save_dir, tr);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(tr.settings_save_folder)
                                                .size(11.5)
                                                .strong()
                                                .color(theme::TEXT_SECONDARY),
                                        );
                                        theme::pill_badge(ui, s_badge, s_col);
                                    });
                                    ui.add_space(2.0);
                                    let s_trimmed = self.save_dir_draft.trim();
                                    let s_nonempty = !s_trimmed.is_empty();
                                    let s_draft_path = std::path::PathBuf::from(s_trimmed);
                                    let s_draft_valid = s_nonempty && s_draft_path.is_dir();
                                    let s_changed = active_save_dir
                                        .map(|r| r.path != s_draft_path)
                                        .unwrap_or(s_nonempty);
                                    ui.horizontal(|ui| {
                                        let edit_w = (pop_w - 86.0).max(120.0);
                                        let ed = ui.add_sized(
                                            [edit_w, 24.0],
                                            egui::TextEdit::singleline(&mut self.save_dir_draft)
                                                .hint_text(tr.settings_save_folder_hint)
                                                .font(egui::TextStyle::Monospace),
                                        );
                                        if ed.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                            && s_draft_valid
                                        {
                                            resp.apply_save_dir = Some(s_draft_path.clone());
                                        }
                                        if ui
                                            .add_enabled(
                                                !folder_picker_busy,
                                                egui::Button::new(
                                                    egui::RichText::new(tr.setup_browse).size(11.5),
                                                )
                                                .min_size(Vec2::new(66.0, 24.0)),
                                            )
                                            .clicked()
                                        {
                                            resp.browse_save_dir_clicked = true;
                                        }
                                    });
                                    ui.horizontal(|ui| {
                                        if s_changed {
                                            if ui
                                                .add_enabled(
                                                    s_draft_valid,
                                                    egui::Button::new(
                                                        egui::RichText::new(tr.settings_apply)
                                                            .size(11.0),
                                                    )
                                                    .min_size(Vec2::new(48.0, 20.0)),
                                                )
                                                .clicked()
                                            {
                                                resp.apply_save_dir = Some(s_draft_path.clone());
                                            }
                                            if s_nonempty && !s_draft_valid {
                                                ui.label(
                                                    egui::RichText::new(tr.setup_folder_not_exist)
                                                        .size(10.5)
                                                        .color(theme::WARN_AMBER),
                                                );
                                            }
                                        }
                                        if settings.save_dir.is_some()
                                            && ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new(tr.settings_reset_auto)
                                                            .size(10.5)
                                                            .color(theme::TEXT_SECONDARY),
                                                    )
                                                    .min_size(Vec2::new(0.0, 20.0)),
                                                )
                                                .clicked()
                                        {
                                            resp.reset_save_dir_clicked = true;
                                        }
                                    });

                                    ui.add_space(8.0);
                                    ui.separator();
                                    ui.add_space(6.0);

                                    theme::section_label(ui, tr.settings_section_language);
                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new(tr.settings_game_language)
                                            .size(11.5)
                                            .strong()
                                            .color(theme::TEXT_SECONDARY),
                                    );
                                    ui.add_space(2.0);
                                    let mut chosen = settings.locale;
                                    ui.add_enabled_ui(
                                        !loading && !universe.available_locales.is_empty(),
                                        |ui| {
                                            let combo = egui::ComboBox::from_id_salt(
                                                "settings-locale-dropdown",
                                            )
                                            .width(pop_w - 16.0)
                                            .selected_text(map_io::game_path::locale_display_name(
                                                settings.locale,
                                            ))
                                            .show_ui(ui, |ui| {
                                                for &id in &universe.available_locales {
                                                    let label =
                                                        map_io::game_path::locale_display_name(id);
                                                    ui.selectable_value(&mut chosen, id, label);
                                                }
                                            });
                                            locale_combo_open = combo.inner.is_some();
                                        },
                                    );
                                    if chosen != settings.locale {
                                        resp.locale_changed_to = Some(chosen);
                                    }

                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new(tr.settings_ui_language)
                                            .size(11.5)
                                            .strong()
                                            .color(theme::TEXT_SECONDARY),
                                    );
                                    ui.add_space(2.0);
                                    let game_lang_name =
                                        map_io::game_path::locale_display_name(settings.locale);
                                    let match_game_label =
                                        tr.fmt1(tr.settings_ui_language_match_game, game_lang_name);
                                    let selected_ui_text = match settings.ui_locale {
                                        None => match_game_label.clone(),
                                        Some(id) => {
                                            UiLang::from_locale_id(id).native_name().to_string()
                                        }
                                    };
                                    let mut chosen_ui_locale = settings.ui_locale;
                                    let ui_combo =
                                        egui::ComboBox::from_id_salt("settings-ui-locale-dropdown")
                                            .width(pop_w - 16.0)
                                            .selected_text(selected_ui_text)
                                            .show_ui(ui, |ui| {
                                                ui.selectable_value(
                                                    &mut chosen_ui_locale,
                                                    None,
                                                    &match_game_label,
                                                );
                                                ui.separator();
                                                for &lang in UiLang::all() {
                                                    ui.selectable_value(
                                                        &mut chosen_ui_locale,
                                                        Some(lang.locale_id()),
                                                        lang.native_name(),
                                                    );
                                                }
                                            });
                                    ui_locale_combo_open = ui_combo.inner.is_some();
                                    if chosen_ui_locale != settings.ui_locale {
                                        settings.ui_locale = chosen_ui_locale;
                                        resp.ui_locale_changed = true;
                                        ui.ctx().request_repaint();
                                    }

                                    ui.add_space(10.0);
                                    theme::section_label(ui, tr.settings_section_2d_map);
                                    ui.add_space(3.0);
                                    ui.checkbox(
                                        &mut settings.show_map_badges,
                                        tr.settings_show_map_badges,
                                    );
                                    ui.checkbox(
                                        &mut settings.show_cluster_labels,
                                        tr.settings_show_cluster_labels,
                                    );
                                    ui.checkbox(
                                        &mut settings.animate_highways,
                                        tr.settings_animate_highways,
                                    );

                                    ui.add_space(10.0);
                                    theme::section_label(ui, tr.settings_section_3d_view);
                                    ui.add_space(3.0);
                                    ui.checkbox(
                                        &mut settings.show_3d_starfield,
                                        tr.settings_show_3d_starfield,
                                    );
                                    ui.checkbox(
                                        &mut settings.show_3d_grid,
                                        tr.settings_show_3d_grid,
                                    );
                                    ui.checkbox(
                                        &mut settings.show_3d_stems,
                                        tr.settings_show_3d_stems,
                                    );
                                    ui.checkbox(
                                        &mut settings.show_3d_gate_labels,
                                        tr.settings_show_3d_gate_labels,
                                    );
                                    ui.checkbox(
                                        &mut settings.show_3d_satellites,
                                        tr.settings_show_3d_satellites,
                                    );
                                    ui.checkbox(
                                        &mut settings.show_3d_model_preview,
                                        tr.settings_show_3d_model_preview,
                                    );

                                    ui.add_space(8.0);
                                    ui.separator();
                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new(concat!(
                                            "Foundations Map v",
                                            env!("APP_VERSION")
                                        ))
                                        .size(11.0)
                                        .color(theme::TEXT_SECONDARY),
                                    );
                                    if let Some(meta) = snapshot
                                        && !meta.game_version.is_empty()
                                    {
                                        ui.label(
                                            egui::RichText::new(tr.fmt1(
                                                tr.settings_save_version,
                                                &meta.game_version,
                                            ))
                                            .size(11.0)
                                            .color(theme::TEXT_MUTED),
                                        );
                                    }
                                    if let Some(cfg_path) = crate::settings::settings_file_path() {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(tr.fmt1(
                                                    tr.settings_config_path,
                                                    cfg_path.display(),
                                                ))
                                                .size(10.0)
                                                .monospace()
                                                .color(theme::TEXT_FAINT),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(cfg_path.display().to_string());
                                    }
                                });
                        });
                });

            // Close Settings on click outside UNLESS either language ComboBox popup or
            // native OS folder picker is open.
            let any_combo_open = locale_combo_open || ui_locale_combo_open;
            if ui.input(|i| i.pointer.any_click())
                && let Some(p) = ui.input(|i| i.pointer.interact_pos())
                && !settings_btn_rect.contains(p)
                && !area.response.rect.contains(p)
                && !any_combo_open
                && !self.settings_combo_was_open
                && !folder_picker_busy
                && !ui.ctx().any_popup_open()
            {
                self.settings_open = false;
                resp.dismissed_popover = true;
            }
            self.settings_combo_was_open = any_combo_open;
            self.settings_was_open = true;
        } else {
            self.settings_combo_was_open = false;
            self.settings_was_open = false;
        }

        // ── Keyboard Shortcuts Popover ────────────────────────────────────
        if self.shortcuts_open {
            let pop_w = 310.0_f32.min((screen.width() - 28.0).max(220.0));
            let pos = Pos2::new(
                (shortcuts_btn_rect.right() - pop_w).clamp(
                    screen.left() + 10.0,
                    (screen.right() - pop_w - 14.0).max(10.0),
                ),
                shortcuts_btn_rect.bottom() + 8.0,
            );
            let area = egui::Area::new(egui::Id::unique("shortcuts-popover"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .show(ui.ctx(), |ui| {
                    theme::popover_frame()
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(pop_w);
                            ui.label(
                                egui::RichText::new(tr.shortcuts_title)
                                    .size(13.5)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            );
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(6.0);

                            let shortcuts = [
                                ("Ctrl+F / /", tr.shortcut_desc_search),
                                ("Esc", tr.shortcut_desc_escape),
                                ("Enter", tr.shortcut_desc_enter),
                                ("F / 0", tr.shortcut_desc_fit),
                                ("T", tr.shortcut_desc_top_down),
                                ("R / F5", tr.shortcut_desc_refresh),
                                ("1 – 7", tr.shortcut_desc_filter),
                                ("+ / -", tr.shortcut_desc_zoom),
                                (tr.shortcut_key_l_drag, tr.shortcut_desc_orbit),
                                (tr.shortcut_key_r_drag, tr.shortcut_desc_pan),
                                (tr.shortcut_key_dbl_click_gate, tr.shortcut_desc_gate_jump),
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

            if ui.input(|i| i.pointer.any_click())
                && let Some(p) = ui.input(|i| i.pointer.interact_pos())
                && !shortcuts_btn_rect.contains(p)
                && !area.response.rect.contains(p)
            {
                self.shortcuts_open = false;
                resp.dismissed_popover = true;
            }
        }

        resp
    }
}

/// Draw a sleek 20×20 tactical hexagon emblem in the top-left brand lockup.
pub fn draw_brand_emblem(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
    let c = rect.center();
    let s = 9.4 / 74.0;
    let pt = |x: f32, y: f32| Pos2::new(c.x + (x - 128.0) * s, c.y + (y - 128.0) * s);
    let painter = ui.painter();

    let titanium = Color32::from_rgb(230, 237, 247);
    let cyan = theme::ACCENT;

    // Upper titanium half-hex (3 convex quads matching assets/icon.svg)
    let upper_quads: [[(f32, f32); 4]; 3] = [
        [
            (58.041, 121.0),
            (91.0, 63.914),
            (104.0, 86.431),
            (84.041, 121.0),
        ],
        [
            (91.0, 63.914),
            (165.0, 63.914),
            (152.0, 86.431),
            (104.0, 86.431),
        ],
        [
            (165.0, 63.914),
            (197.959, 121.0),
            (171.959, 121.0),
            (152.0, 86.431),
        ],
    ];
    for q in upper_quads {
        painter.add(egui::Shape::convex_polygon(
            q.into_iter().map(|(x, y)| pt(x, y)).collect(),
            titanium,
            Stroke::NONE,
        ));
    }

    // Lower cyan half-hex (exact vertical mirror)
    let lower_quads: [[(f32, f32); 4]; 3] = [
        [
            (58.041, 135.0),
            (84.041, 135.0),
            (104.0, 169.569),
            (91.0, 192.086),
        ],
        [
            (104.0, 169.569),
            (152.0, 169.569),
            (165.0, 192.086),
            (91.0, 192.086),
        ],
        [
            (171.959, 135.0),
            (197.959, 135.0),
            (165.0, 192.086),
            (152.0, 169.569),
        ],
    ];
    for q in lower_quads {
        painter.add(egui::Shape::convex_polygon(
            q.into_iter().map(|(x, y)| pt(x, y)).collect(),
            cyan,
            Stroke::NONE,
        ));
    }

    // Center flat-top sector hex
    let core = [
        (144.0, 128.0),
        (136.0, 141.856),
        (120.0, 141.856),
        (112.0, 128.0),
        (120.0, 114.144),
        (136.0, 114.144),
    ];
    painter.add(egui::Shape::convex_polygon(
        core.into_iter().map(|(x, y)| pt(x, y)).collect(),
        titanium,
        Stroke::NONE,
    ));
}

fn format_age(mtime: std::time::SystemTime, tr: Tr) -> String {
    let elapsed = std::time::SystemTime::now()
        .duration_since(mtime)
        .unwrap_or_default();
    tr.relative_age(elapsed)
}

/// Integer thousands separator with commas.
fn format_money(n: u64) -> String {
    theme::fmt_thousands(n)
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
        let bar = TopBar {
            search_text: "argon".into(),
            ..Default::default()
        };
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
        let hits = search_universe("argon", &u, None, 10, Tr::for_lang(UiLang::En));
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
        let hits = search_universe("xyz-999", &u, Some(&w), 10, Tr::for_lang(UiLang::En));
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
    fn search_universe_finds_ware_buyers_and_sellers_ranked_by_price() {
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
        u.ware_names.insert("hullparts".into(), "Hull Parts".into());
        u.ware_prices.insert(
            "hullparts".into(),
            map_domain::universe::WarePrice {
                min: 146,
                average: 209,
                max: 272,
            },
        );

        let mut w = World::new();
        for (eid, name) in [
            (10, "Cheap Factory"),
            (11, "Pricey Factory"),
            (12, "Shipyard Buyer"),
            (13, "Empty Buyer"),
        ] {
            w.insert_entity(
                eid,
                name.into(),
                LiveObjectKind::Station,
                None,
                glam::Vec3::ZERO,
                SectorId(1),
                None,
                None,
            );
        }
        w.trade_offers.insert(
            10,
            vec![TradeOffer {
                ware_id: "hullparts".into(),
                direction: TradeDirection::Sell,
                price_cents: 18_040, // 180.40 Cr -> rounds to 180 Cr (-14%)
                amount: 4200,
                is_supply: false,
            }],
        );
        w.trade_offers.insert(
            11,
            vec![TradeOffer {
                ware_id: "hullparts".into(),
                direction: TradeDirection::Sell,
                price_cents: 25_000, // 250.00 Cr (+20%)
                amount: 1200,
                is_supply: false,
            }],
        );
        w.trade_offers.insert(
            12,
            vec![TradeOffer {
                ware_id: "hullparts".into(),
                direction: TradeDirection::Buy,
                price_cents: 26_549, // 265.49 Cr -> rounds to 265 Cr (+27%)
                amount: 3000,
                is_supply: false,
            }],
        );
        // Zero-amount offer must be excluded
        w.trade_offers.insert(
            13,
            vec![TradeOffer {
                ware_id: "hullparts".into(),
                direction: TradeDirection::Buy,
                price_cents: 27_200,
                amount: 0,
                is_supply: false,
            }],
        );

        let tr = Tr::for_lang(UiLang::En);
        let hits = search_universe("hull parts", &u, Some(&w), 10, tr);
        // 2 heat map prompts (Buy & Sell) + 3 live station offers = 5 hits
        assert_eq!(hits.len(), 5);
        // First two hits prompt the user with Buy & Sell heat map options
        assert_eq!(hits[0].badge, "BUY MAP");
        assert_eq!(
            hits[0].target,
            SearchTarget::TradeHeatmap {
                ware_id: "hullparts".into(),
                direction: TradeDirection::Sell,
            }
        );
        assert!(hits[0].title.contains("Buy Hull Parts"));
        assert!(hits[0].subtitle.contains("1 sector"));
        assert!(hits[0].subtitle.contains("180 Cr (-14%)"));

        assert_eq!(hits[1].badge, "SELL MAP");
        assert_eq!(
            hits[1].target,
            SearchTarget::TradeHeatmap {
                ware_id: "hullparts".into(),
                direction: TradeDirection::Buy,
            }
        );
        assert!(hits[1].title.contains("Sell Hull Parts"));
        assert!(hits[1].subtitle.contains("1 sector"));
        assert!(hits[1].subtitle.contains("265 Cr (+27%)"));

        // Cheapest seller ranks above pricier seller
        let sell_targets: Vec<EntityId> = hits
            .iter()
            .filter(|h| h.badge == "SELLS")
            .filter_map(|h| match h.target {
                SearchTarget::LiveEntity { entity, .. } => Some(entity),
                _ => None,
            })
            .collect();
        assert_eq!(sell_targets, vec![10, 11]);
        let cheap_sell = hits
            .iter()
            .find(|h| {
                h.target
                    == SearchTarget::LiveEntity {
                        sector: SectorId(1),
                        entity: 10,
                    }
            })
            .expect("cheap sell hit");
        assert!(cheap_sell.subtitle.contains("180 Cr (-14%)"));
        assert!(cheap_sell.subtitle.contains("4,200 avail"));

        // Buyer is surfaced with BUYS badge and rounded price, % delta, req count, and sector
        let buy_hit = hits.iter().find(|h| h.badge == "BUYS").expect("buy hit");
        assert_eq!(
            buy_hit.target,
            SearchTarget::LiveEntity {
                sector: SectorId(1),
                entity: 12
            }
        );
        assert!(buy_hit.subtitle.contains("Hull Parts"));
        assert!(buy_hit.subtitle.contains("265 Cr (+27%)"));
        assert!(buy_hit.subtitle.contains("3,000 req"));
        assert!(buy_hit.subtitle.contains("Argon Prime"));

        // Ware without reference price omits the percentage delta cleanly (2 map prompts + 1 offer)
        u.ware_names
            .insert("unpricedware".into(), "Unpriced Ware".into());
        w.trade_offers.entry(10).or_default().push(TradeOffer {
            ware_id: "unpricedware".into(),
            direction: TradeDirection::Sell,
            price_cents: 12_049,
            amount: 55,
            is_supply: false,
        });
        let unpriced_hits = search_universe("unpriced ware", &u, Some(&w), 10, tr);
        assert_eq!(unpriced_hits.len(), 3);
        assert_eq!(unpriced_hits[0].badge, "BUY MAP");
        assert_eq!(
            unpriced_hits[0].subtitle,
            "Stations selling · 1 sector · best 120 Cr"
        );
        assert_eq!(unpriced_hits[1].badge, "SELL MAP");
        assert_eq!(
            unpriced_hits[1].subtitle,
            "Stations buying · No active buyers"
        );
        assert_eq!(
            unpriced_hits[2].subtitle,
            "Unpriced Ware · 120 Cr · 55 avail · Argon Prime"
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
        let tr = Tr::for_lang(UiLang::En);
        assert_eq!(format_age(now, tr), "just now");
        assert_eq!(format_age(now - Duration::from_secs(30), tr), "30s ago");
        assert_eq!(format_age(now - Duration::from_secs(120), tr), "2m ago");
        assert_eq!(
            format_age(now - Duration::from_secs(2 * 3600), tr),
            "2h ago"
        );
        assert_eq!(
            format_age(now - Duration::from_secs(3 * 86400), tr),
            "3d ago"
        );
    }

    #[test]
    fn search_universe_top_k_preserves_exact_code_and_stations_among_1000_plus_ships() {
        use map_domain::ids::FactionId;
        let mut u = Universe::default();
        u.faction_strings.insert("player".into(), FactionId(1));
        u.sectors.push(Sector {
            id: SectorId(1),
            name: "Modded Expanse".into(),
            map_position: glam::Vec2::ZERO,
            faction: None,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });

        let mut w = World::new();
        // Insert 1,200 ships that all contain "ar" in their name so an old early-break
        // at 250 hits would have missed the exact code match and stations inserted later.
        for i in 1..=1_200u64 {
            w.insert_entity(
                i,
                format!("Argon Freighter {i}"),
                LiveObjectKind::ShipMedium,
                None,
                glam::Vec3::ZERO,
                SectorId(1),
                None,
                Some(format!("ARG-{i:04}")),
            );
        }
        // Exact ship code match inserted after the 1,200 generic ships.
        w.insert_entity(
            2_000,
            "Scout".into(),
            LiveObjectKind::ShipSmall,
            None,
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("AR".into()),
        );
        // Station starting with "AR" inserted after the 1,200 generic ships.
        w.insert_entity(
            2_001,
            "AR Core Shipyard".into(),
            LiveObjectKind::Station,
            None,
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("SHP-001".into()),
        );
        // Wreck entity should carry "WRECK" badge.
        w.insert_entity(
            2_002,
            "Wrecked Destroyer".into(),
            LiveObjectKind::ShipLarge,
            None,
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("WRK-001".into()),
        );
        w.wreck_entities.insert(2_002);
        // Docked player ship is searchable, while docked NPC ship is skipped.
        w.insert_entity(
            2_003,
            "Player Yacht".into(),
            LiveObjectKind::ShipSmall,
            Some(FactionId(1)),
            glam::Vec3::ZERO,
            SectorId(1),
            Some(2_001),
            Some("PLY-777".into()),
        );
        w.insert_entity(
            2_004,
            "NPC Docked Shuttle".into(),
            LiveObjectKind::ShipSmall,
            Some(FactionId(2)),
            glam::Vec3::ZERO,
            SectorId(1),
            Some(2_001),
            Some("NPC-888".into()),
        );

        let tr = Tr::for_lang(UiLang::En);
        let hits = search_universe("ar", &u, Some(&w), 16, tr);
        assert!(
            hits.iter().any(|h| h.target
                == SearchTarget::LiveEntity {
                    sector: SectorId(1),
                    entity: 2_000
                }),
            "exact ship code 'AR' must not be dropped among 1,200+ matching ships"
        );
        assert!(
            hits.iter().any(|h| h.target
                == SearchTarget::LiveEntity {
                    sector: SectorId(1),
                    entity: 2_001
                }),
            "station 'AR Core Shipyard' must not be dropped among 1,200+ matching ships"
        );

        let wreck_hits = search_universe("WRK-001", &u, Some(&w), 8, tr);
        assert_eq!(wreck_hits.len(), 1);
        assert_eq!(wreck_hits[0].badge, "WRECK");

        let docked_player = search_universe("PLY-777", &u, Some(&w), 8, tr);
        assert_eq!(docked_player.len(), 1);
        assert_eq!(docked_player[0].badge, "DOCKED");

        let docked_npc = search_universe("NPC-888", &u, Some(&w), 8, tr);
        assert!(docked_npc.is_empty());
    }

    #[test]
    fn search_universe_finds_vaults_by_keyword_and_code_with_closed_opened_subtitles() {
        use map_domain::ids::FactionId;
        use map_domain::world::{VaultKind, VaultState};

        let mut u = Universe::default();
        u.faction_strings.insert("ownerless".into(), FactionId(9));
        u.sectors.push(Sector {
            id: SectorId(1),
            name: "Windfall III".into(),
            map_position: glam::Vec2::ZERO,
            faction: None,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });

        let mut w = World::new();
        w.insert_entity(
            500,
            "landmarks_erlking_vault_01_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            glam::Vec3::new(120.0, 15.0, -80.0),
            SectorId(1),
            None,
            Some("KHM-143".into()),
        );
        w.vault_states.insert(
            500,
            VaultState {
                kind: VaultKind::ErlkingVault,
                is_opened: false,
                has_unlocked_tag: false,
                known_to_player: true,
                remaining_pickups: 2,
                has_data_leak: true,
                blueprint_ids: vec!["engine_pir_xl_battleship_01_allround_01_mk1".into()],
            },
        );
        w.insert_entity(
            501,
            "landmarks_vault_02_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            glam::Vec3::new(-90.0, 0.0, 40.0),
            SectorId(1),
            None,
            Some("LHT-192".into()),
        );
        w.vault_states.insert(
            501,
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

        let tr = Tr::for_lang(UiLang::En);
        let hits = search_universe("vault", &u, Some(&w), 12, tr);
        assert_eq!(hits.len(), 2);
        // Closed vault ranks ahead of opened vault.
        assert_eq!(
            hits[0].target,
            SearchTarget::LiveEntity {
                sector: SectorId(1),
                entity: 500
            }
        );
        assert_eq!(hits[0].badge, "VAULT");
        assert_eq!(hits[0].accent, theme::VAULT_CLOSED);
        assert_eq!(hits[0].subtitle, "KHM-143 · Closed · Windfall III");

        assert_eq!(
            hits[1].target,
            SearchTarget::LiveEntity {
                sector: SectorId(1),
                entity: 501
            }
        );
        assert_eq!(hits[1].badge, "VAULT");
        assert_eq!(hits[1].accent, theme::VAULT_OPENED);
        assert_eq!(hits[1].subtitle, "LHT-192 · Opened · Windfall III");

        let erlking_hits = search_universe("erlking", &u, Some(&w), 8, tr);
        assert_eq!(erlking_hits.len(), 1);
        assert_eq!(erlking_hits[0].title, "Erlking Vault");

        let code_hits = search_universe("LHT-192", &u, Some(&w), 8, tr);
        assert_eq!(code_hits.len(), 1);
        assert_eq!(code_hits[0].badge, "VAULT");
        assert_eq!(code_hits[0].score, 98);
    }

    fn find_text_center(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<egui::Pos2> {
        fn visit(shape: &egui::epaint::Shape, needle: &str) -> Option<egui::Pos2> {
            match shape {
                egui::epaint::Shape::Text(ts) => {
                    if ts.galley.text() == needle {
                        let r = ts.galley.rect.translate(ts.pos.to_vec2());
                        return Some(r.center());
                    }
                    None
                }
                egui::epaint::Shape::Vec(v) => v.iter().find_map(|s| visit(s, needle)),
                _ => None,
            }
        }
        shapes.iter().find_map(|cs| visit(&cs.shape, needle))
    }

    #[test]
    fn settings_ui_locale_dropdown_switches_none_to_some_to_none_without_reloading_universe() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1280.0, 900.0));
        let u = Universe::default();
        let mut settings = AppSettings::default(); // locale = 44 (English), ui_locale = None
        let mut bar = TopBar {
            settings_open: true,
            ..Default::default()
        };

        let run_frame = |bar: &mut TopBar,
                         settings: &mut AppSettings,
                         events: Vec<egui::Event>,
                         sim_time: f64|
         -> (TopBarResponse, egui::FullOutput) {
            let eff = settings.effective_ui_locale(settings.locale);
            let tr = Tr::for_locale(eff);
            let mut resp = TopBarResponse::default();
            let raw = egui::RawInput {
                focused: true,
                time: Some(sim_time),
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                egui::Panel::top("top_bar_ui_locale_test").show(ui, |ui| {
                    resp = bar.show(
                        ui,
                        &u,
                        None,
                        None,
                        1,
                        None,
                        false,
                        false,
                        false,
                        MapFilterMode::Normal,
                        None,
                        settings,
                        None,
                        None,
                        false,
                        tr,
                    );
                });
            });
            out.textures_delta.clear();
            (resp, out)
        };

        let click = |bar: &mut TopBar,
                     settings: &mut AppSettings,
                     pos: egui::Pos2,
                     t: &mut f64|
         -> (TopBarResponse, egui::FullOutput) {
            *t += 0.05;
            let _ = run_frame(
                bar,
                settings,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                *t,
            );
            *t += 0.05;
            run_frame(
                bar,
                settings,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                *t,
            )
        };

        let mut t = 0.0;
        let mut last_out = run_frame(&mut bar, &mut settings, vec![], t).1;
        for _ in 0..3 {
            t += 0.1;
            last_out = run_frame(&mut bar, &mut settings, vec![], t).1;
        }

        // 1. Open the Interface language combo ("Match game language (English)")
        let combo_pos = find_text_center(&last_out.shapes, "Match game language (English)")
            .expect("interface language dropdown button should be rendered");
        let _ = click(&mut bar, &mut settings, combo_pos, &mut t);
        t += 0.05;
        let _ = run_frame(&mut bar, &mut settings, vec![], t);

        // Locate "Deutsch" inside the opened combo popup and select it.
        t += 0.05;
        let (_, popup_out) = run_frame(&mut bar, &mut settings, vec![], t);
        let de_pos = find_text_center(&popup_out.shapes, "Deutsch")
            .expect("Deutsch option should be visible in Interface language dropdown");
        let (resp_de, _) = click(&mut bar, &mut settings, de_pos, &mut t);

        assert_eq!(settings.ui_locale, Some(49));
        assert!(resp_de.ui_locale_changed);
        assert_eq!(
            resp_de.locale_changed_to, None,
            "switching Interface language must NOT trigger universe reload"
        );
        assert!(
            bar.settings_open,
            "selecting Interface language must not dismiss Settings popover"
        );

        // 2. Re-open the Interface language combo (now showing "Deutsch") and switch back to Match game language (None).
        t += 0.1;
        let (_, settled_out) = run_frame(&mut bar, &mut settings, vec![], t);
        let de_btn_pos = find_text_center(&settled_out.shapes, "Deutsch")
            .expect("selected Deutsch dropdown button should be visible");
        let _ = click(&mut bar, &mut settings, de_btn_pos, &mut t);
        t += 0.05;
        let (_, popup_out2) = run_frame(&mut bar, &mut settings, vec![], t);
        let tr_de = Tr::for_lang(UiLang::De);
        let match_label_de = tr_de.fmt1(tr_de.settings_ui_language_match_game, "English");
        assert_ne!(match_label_de, "Match game language (English)");
        let match_pos = find_text_center(&popup_out2.shapes, &match_label_de)
            .expect("German Match game language option should be visible in reopened dropdown");
        let (resp_match, _) = click(&mut bar, &mut settings, match_pos, &mut t);

        assert_eq!(settings.ui_locale, None);
        assert!(resp_match.ui_locale_changed);
        assert_eq!(resp_match.locale_changed_to, None);
    }

    #[test]
    fn top_bar_renders_cleanly_across_locales_and_invalidates_search_cache_on_ui_lang() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1280.0, 720.0));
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
        let mut settings = AppSettings::default();
        let mut bar = TopBar {
            search_text: "argon".into(),
            search_open: true,
            ..Default::default()
        };

        for (i, &lang) in [UiLang::En, UiLang::De, UiLang::Ru, UiLang::Ja, UiLang::ZhCn]
            .iter()
            .enumerate()
        {
            settings.ui_locale = Some(lang.locale_id());
            let eff = settings.effective_ui_locale(settings.locale);
            crate::theme::apply_fonts_for_locale(&ctx, eff);
            let tr = Tr::for_locale(eff);
            let raw = egui::RawInput {
                focused: true,
                time: Some((i as f64) * 0.1),
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                egui::Panel::top("top_bar_locale_render_test").show(ui, |ui| {
                    let _ = bar.show(
                        ui,
                        &u,
                        None,
                        None,
                        1,
                        None,
                        false,
                        false,
                        true,
                        MapFilterMode::Vaults,
                        Some(3),
                        &mut settings,
                        None,
                        None,
                        false,
                        tr,
                    );
                });
            });
            out.textures_delta.clear();
            assert_eq!(
                bar.search_cache_key.as_ref().map(|(_, _, l)| *l),
                Some(lang),
                "search cache key must track active UiLang"
            );
            assert_eq!(bar.cached_search_hits.len(), 1);
        }
    }

    #[test]
    fn search_universe_badges_satellites_and_ranks_ships_above_non_exact_satellites() {
        use map_domain::ids::FactionId;

        let mut u = Universe::default();
        u.faction_strings.insert("player".into(), FactionId(1));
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
            10,
            "eq_arg_satellite_01_macro".into(),
            LiveObjectKind::Satellite,
            Some(FactionId(1)),
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("TYW-579".into()),
        );
        w.insert_entity(
            11,
            "ship_arg_s_fighter_01_a_macro".into(),
            LiveObjectKind::ShipSmall,
            Some(FactionId(1)),
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("SAT-999".into()),
        );
        w.display_name_refs.insert(11, "Saturn Runner".into());

        let tr = Tr::for_lang(UiLang::En);
        let hits = search_universe("sat", &u, Some(&w), 12, tr);
        assert_eq!(hits.len(), 2);
        // Ship ("Saturn Runner") ranks above non-exact satellite ("Satellite").
        assert_eq!(hits[0].badge, tr.search_badge_ship);
        assert_eq!(hits[1].badge, tr.search_badge_satellite);
        assert!(hits[0].score > hits[1].score);

        // Exact satellite code search hits top with SATELLITE badge.
        let exact = search_universe("TYW-579", &u, Some(&w), 12, tr);
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].badge, tr.search_badge_satellite);
        assert_eq!(exact[0].score, 98);
    }
}

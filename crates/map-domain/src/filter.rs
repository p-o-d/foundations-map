//! Map filter modes for the 2D universe view.
//!
//! Each non-`Normal` mode greys out sectors that do not match and lists the
//! matching items in a hover tooltip. This module is pure: it computes which
//! sectors match and what hits they contain; name/colour resolution happens in
//! the app layer.

use std::collections::HashMap;

use crate::ids::SectorId;
use crate::resources::{SectorResource, combine_resources};
use crate::universe::{ShipRole, Universe, WarePrice};
use crate::world::{DealEvaluation, EntityId, LiveObjectKind, TradeDirection, World};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapFilterMode {
    Normal,
    Wharfs,
    Shipyards,
    TradeStations,
    Resources,
    FreeShips,
    Vaults,
}

impl MapFilterMode {
    pub fn label(&self) -> &'static str {
        match self {
            MapFilterMode::Normal => "Normal",
            MapFilterMode::Wharfs => "Wharfs",
            MapFilterMode::Shipyards => "Shipyards",
            MapFilterMode::TradeStations => "Trade stations",
            MapFilterMode::Resources => "Resources",
            MapFilterMode::FreeShips => "Free ships",
            MapFilterMode::Vaults => "Vaults",
        }
    }

    pub fn all() -> [MapFilterMode; 7] {
        [
            MapFilterMode::Normal,
            MapFilterMode::Wharfs,
            MapFilterMode::Shipyards,
            MapFilterMode::TradeStations,
            MapFilterMode::Resources,
            MapFilterMode::FreeShips,
            MapFilterMode::Vaults,
        ]
    }
}

/// One matching item inside a sector. `Entity` hits (wharf/shipyard/free-ship)
/// carry just the id — the app resolves name, code and faction. `Resource`
/// hits are already combined per ware.
#[derive(Debug, Clone, PartialEq)]
pub enum FilterHit {
    Entity(EntityId),
    Resource(SectorResource),
}

/// Compute matched sectors → hits for `mode`. `Normal` returns an empty map,
/// which the caller treats as "no filter" (no greying, no tooltips).
///
/// Wharfs/Shipyards/FreeShips need live `world` data; without it they return
/// empty. Resources are static and work from `universe` alone.
pub fn matched_sectors(
    mode: MapFilterMode,
    universe: &Universe,
    world: Option<&World>,
) -> HashMap<SectorId, Vec<FilterHit>> {
    let mut out: HashMap<SectorId, Vec<FilterHit>> = HashMap::new();
    match mode {
        MapFilterMode::Normal => {}
        MapFilterMode::Wharfs | MapFilterMode::Shipyards | MapFilterMode::TradeStations => {
            let Some(world) = world else { return out };
            let set = match mode {
                MapFilterMode::Wharfs => &world.wharf_stations,
                MapFilterMode::Shipyards => &world.shipyard_stations,
                _ => &world.trade_stations,
            };
            for &eid in set {
                if world.wreck_entities.contains(&eid) {
                    continue;
                }
                if let Some(&sector) = world.sectors.get(&eid) {
                    out.entry(sector).or_default().push(FilterHit::Entity(eid));
                }
            }
        }
        MapFilterMode::Resources => {
            for sector in &universe.sectors {
                if let Some(areas) = universe.sector_resources.get(&sector.id) {
                    if areas.is_empty() {
                        continue;
                    }
                    let hits = combine_resources(areas)
                        .into_iter()
                        .map(FilterHit::Resource)
                        .collect();
                    out.insert(sector.id, hits);
                }
            }
        }
        MapFilterMode::FreeShips => {
            let Some(world) = world else { return out };
            let Some(&ownerless) = universe.faction_strings.get("ownerless") else {
                return out;
            };
            for (&eid, &fid) in &world.factions {
                if fid != ownerless {
                    continue;
                }
                if world.wreck_entities.contains(&eid) {
                    continue;
                }
                if world.parent_of(eid).is_some() {
                    continue;
                }
                if !world.kinds.get(&eid).is_some_and(LiveObjectKind::is_ship) {
                    continue;
                }
                if is_unclaimable_deployable_ship(world, universe, eid) {
                    continue;
                }
                if let Some(&sector) = world.sectors.get(&eid) {
                    out.entry(sector).or_default().push(FilterHit::Entity(eid));
                }
            }
        }
        MapFilterMode::Vaults => {
            let Some(world) = world else { return out };
            for &eid in world.vault_states.keys() {
                if world.wreck_entities.contains(&eid) {
                    continue;
                }
                if let Some(&sector) = world.sectors.get(&eid) {
                    out.entry(sector).or_default().push(FilterHit::Entity(eid));
                }
            }
        }
    }
    if mode == MapFilterMode::Vaults {
        if let Some(world) = world {
            for hits in out.values_mut() {
                hits.sort_by(|a, b| match (a, b) {
                    (FilterHit::Entity(ea), FilterHit::Entity(eb)) => {
                        let oa = world.vault_state_of(*ea).is_some_and(|v| v.is_opened);
                        let ob = world.vault_state_of(*eb).is_some_and(|v| v.is_opened);
                        oa.cmp(&ob).then_with(|| ea.cmp(eb))
                    }
                    _ => std::cmp::Ordering::Equal,
                });
            }
        }
    } else {
        for hits in out.values_mut() {
            hits.sort_by(|a, b| match (a, b) {
                (FilterHit::Entity(ea), FilterHit::Entity(eb)) => ea.cmp(eb),
                _ => std::cmp::Ordering::Equal,
            });
        }
    }
    out
}

/// Returns `true` for ownerless deployable/utility ship entities (laser towers,
/// drones, spacesuits) that should not clutter the claimable `FreeShips` filter.
fn is_unclaimable_deployable_ship(world: &World, universe: &Universe, eid: EntityId) -> bool {
    let Some(name) = world.names.get(&eid) else {
        return false;
    };
    let lc = name.to_ascii_lowercase();
    if matches!(
        universe.macro_ship_roles.get(&lc),
        Some(ShipRole::LaserTower | ShipRole::Drone)
    ) {
        return true;
    }
    if lc.contains("lasertower") || lc.contains("laser_tower") || lc.contains("spacesuit") {
        return true;
    }
    matches!(
        world.kinds.get(&eid),
        Some(LiveObjectKind::ShipExtraSmall | LiveObjectKind::ShipSmall)
    ) && lc.contains("drone")
}

/// Count `(closed, opened)` vaults among `hits`.
pub fn sector_vault_counts(world: &World, hits: &[FilterHit]) -> (usize, usize) {
    let mut closed = 0usize;
    let mut opened = 0usize;
    for hit in hits {
        if let FilterHit::Entity(eid) = hit
            && let Some(vs) = world.vault_state_of(*eid)
        {
            if vs.is_opened {
                opened += 1;
            } else {
                closed += 1;
            }
        }
    }
    (closed, opened)
}

/// Active ware profitability heat map query for the 2D universe map.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TradeHeatmapQuery {
    /// Canonical lowercase ware ID (e.g. `"energycells"`, `"hullparts"`).
    pub ware_id: String,
    /// Station-side offer direction:
    /// - `TradeDirection::Sell` = stations SELLING the ware (player wants to BUY cheap).
    /// - `TradeDirection::Buy`  = stations BUYING the ware (player wants to SELL high).
    pub direction: TradeDirection,
}

impl TradeHeatmapQuery {
    pub fn toggled(&self) -> Self {
        Self {
            ware_id: self.ware_id.clone(),
            direction: match self.direction {
                TradeDirection::Buy => TradeDirection::Sell,
                TradeDirection::Sell => TradeDirection::Buy,
            },
        }
    }
}

/// One matching station/resupplier offer inside a sector for a `TradeHeatmap`.
#[derive(Debug, Clone, PartialEq)]
pub struct SectorHeatmapOffer {
    pub entity_id: EntityId,
    pub price_cents: i64,
    pub amount: i64,
    pub is_supply: bool,
    pub eval: Option<DealEvaluation>,
}

/// Aggregated profitability summary for one sector in a `TradeHeatmap`.
#[derive(Debug, Clone, PartialEq)]
pub struct SectorTradeHeatmap {
    pub sector_id: SectorId,
    /// Most profitable matching offer in this sector for the player.
    pub best_offer: SectorHeatmapOffer,
    /// Total tradable volume across all matching offers in this sector.
    pub total_amount: i64,
    /// Total number of matching offers in this sector.
    pub offer_count: usize,
    /// Up to 5 best offers in this sector sorted best-first (for hover tooltips).
    pub top_offers: Vec<SectorHeatmapOffer>,
}

/// Galaxy-wide profitability heat map for a single `(ware_id, direction)`.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeHeatmap {
    pub query: TradeHeatmapQuery,
    pub ware_price: Option<WarePrice>,
    pub sectors: HashMap<SectorId, SectorTradeHeatmap>,
    /// Galaxy-wide best (most profitable for player) unit price in centi-credits.
    pub best_price_cents: Option<i64>,
    /// Galaxy-wide worst unit price in centi-credits.
    pub worst_price_cents: Option<i64>,
    pub total_offers: usize,
    pub total_volume: i64,
}

impl TradeHeatmap {
    /// Normalized heat value in `[-1.0, +1.0]` for coloring a sector hex:
    /// `+1.0` = best player deal (bright emerald), `0.0` = average (gold),
    /// `-1.0` = worst player deal (crimson).
    ///
    /// Uses `DealEvaluation::deal_score` when the ware has a non-flat reference
    /// `[min, average, max]` price band; falls back to relative galaxy spread
    /// across `worst_price_cents..best_price_cents` when no band is available.
    pub fn normalized_heat(&self, entry: &SectorTradeHeatmap) -> f32 {
        let has_non_flat_band = self
            .ware_price
            .is_some_and(|wp| wp.average > 0 && wp.max > wp.min);
        if has_non_flat_band && let Some(ev) = entry.best_offer.eval {
            return (ev.deal_score as f32).clamp(-1.0, 1.0);
        }
        if let (Some(best), Some(worst)) = (self.best_price_cents, self.worst_price_cents)
            && best != worst
        {
            let span = (best - worst) as f64;
            let t = ((entry.best_offer.price_cents - worst) as f64 / span).clamp(0.0, 1.0);
            return (t * 2.0 - 1.0) as f32;
        }
        0.0
    }
}

/// Compute a galaxy-wide profitability heat map for `query`.
///
/// Only includes live (non-wreck) entities with positive tradable `amount > 0`.
pub fn compute_trade_heatmap(
    query: &TradeHeatmapQuery,
    universe: &Universe,
    world: Option<&World>,
) -> TradeHeatmap {
    let ware_lc = query.ware_id.to_lowercase();
    let ware_price = universe
        .ware_prices
        .get(&query.ware_id)
        .or_else(|| universe.ware_prices.get(&ware_lc))
        .copied();

    let mut by_sector: HashMap<SectorId, Vec<SectorHeatmapOffer>> = HashMap::new();
    let mut total_offers: usize = 0;
    let mut total_volume: i64 = 0;

    if let Some(world) = world {
        for (&eid, offers) in &world.trade_offers {
            if world.wreck_entities.contains(&eid) {
                continue;
            }
            let Some(&sector_id) = world.sectors.get(&eid) else {
                continue;
            };
            for offer in offers {
                if offer.amount <= 0
                    || offer.direction != query.direction
                    || !offer.ware_id.eq_ignore_ascii_case(&ware_lc)
                {
                    continue;
                }
                let eval = ware_price.and_then(|wp| offer.evaluate(wp));
                total_offers += 1;
                total_volume = total_volume.saturating_add(offer.amount);
                by_sector
                    .entry(sector_id)
                    .or_default()
                    .push(SectorHeatmapOffer {
                        entity_id: eid,
                        price_cents: offer.price_cents,
                        amount: offer.amount,
                        is_supply: offer.is_supply,
                        eval,
                    });
            }
        }
    }

    let cmp_best_first = |a: &SectorHeatmapOffer, b: &SectorHeatmapOffer| {
        let price_ord = match query.direction {
            // Player buys from selling stations: lower price is better.
            TradeDirection::Sell => a.price_cents.cmp(&b.price_cents),
            // Player sells to buying stations: higher price is better.
            TradeDirection::Buy => b.price_cents.cmp(&a.price_cents),
        };
        price_ord
            .then_with(|| b.amount.cmp(&a.amount))
            .then_with(|| a.entity_id.cmp(&b.entity_id))
            .then_with(|| a.is_supply.cmp(&b.is_supply))
    };

    let mut sectors: HashMap<SectorId, SectorTradeHeatmap> =
        HashMap::with_capacity(by_sector.len());
    let mut best_price_cents: Option<i64> = None;
    let mut worst_price_cents: Option<i64> = None;

    for (sector_id, mut list) in by_sector {
        list.sort_by(cmp_best_first);
        let offer_count = list.len();
        let sector_volume = list
            .iter()
            .fold(0i64, |acc, o| acc.saturating_add(o.amount));
        let best_offer = list[0].clone();
        let worst_in_sector = list[list.len() - 1].price_cents;

        best_price_cents = Some(match best_price_cents {
            None => best_offer.price_cents,
            Some(cur) => match query.direction {
                TradeDirection::Sell => cur.min(best_offer.price_cents),
                TradeDirection::Buy => cur.max(best_offer.price_cents),
            },
        });
        worst_price_cents = Some(match worst_price_cents {
            None => worst_in_sector,
            Some(cur) => match query.direction {
                TradeDirection::Sell => cur.max(worst_in_sector),
                TradeDirection::Buy => cur.min(worst_in_sector),
            },
        });

        list.truncate(5);
        sectors.insert(
            sector_id,
            SectorTradeHeatmap {
                sector_id,
                best_offer,
                total_amount: sector_volume,
                offer_count,
                top_offers: list,
            },
        );
    }

    TradeHeatmap {
        query: TradeHeatmapQuery {
            ware_id: ware_lc,
            direction: query.direction,
        },
        ware_price,
        sectors,
        best_price_cents,
        worst_price_cents,
        total_offers,
        total_volume,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::FactionId;
    use crate::resources::ResourceTier;
    use glam::Vec3;

    fn uni() -> Universe {
        let mut u = Universe::default();
        u.sectors.push(crate::universe::Sector {
            id: SectorId(1),
            name: "S1".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        u
    }

    #[test]
    fn normal_matches_nothing() {
        let u = uni();
        assert!(matched_sectors(MapFilterMode::Normal, &u, None).is_empty());
    }

    #[test]
    fn resources_from_universe_only() {
        let mut u = uni();
        u.sector_resources.insert(
            SectorId(1),
            vec![
                SectorResource {
                    ware: "ore".into(),
                    tier: ResourceTier::Low,
                    amount: 2,
                },
                SectorResource {
                    ware: "ore".into(),
                    tier: ResourceTier::High,
                    amount: 1,
                },
            ],
        );
        let m = matched_sectors(MapFilterMode::Resources, &u, None);
        assert_eq!(m.len(), 1);
        let hits = &m[&SectorId(1)];
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0],
            FilterHit::Resource(SectorResource {
                ware: "ore".into(),
                tier: ResourceTier::High,
                amount: 3,
            })
        );
    }

    #[test]
    fn wharfs_and_free_ships_use_world() {
        let mut u = uni();
        u.faction_strings.insert("ownerless".into(), FactionId(9));
        let mut w = World::new();
        // A wharf station in sector 1.
        w.insert_entity(
            10,
            "Wharf".into(),
            LiveObjectKind::Station,
            None,
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        w.wharf_stations.insert(10);
        // A free (ownerless) ship in sector 1.
        w.insert_entity(
            11,
            "Drifter".into(),
            LiveObjectKind::ShipSmall,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        // An owned ship — must not match free-ships.
        w.insert_entity(
            12,
            "Owned".into(),
            LiveObjectKind::ShipSmall,
            Some(FactionId(1)),
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );

        let wharfs = matched_sectors(MapFilterMode::Wharfs, &u, Some(&w));
        assert_eq!(wharfs[&SectorId(1)], vec![FilterHit::Entity(10)]);

        let free = matched_sectors(MapFilterMode::FreeShips, &u, Some(&w));
        assert_eq!(free[&SectorId(1)], vec![FilterHit::Entity(11)]);

        // No world ⇒ no live matches.
        assert!(matched_sectors(MapFilterMode::Wharfs, &u, None).is_empty());
    }

    #[test]
    fn excludes_wrecks_and_docked_free_ships_and_sorts_deterministically() {
        let mut u = uni();
        u.faction_strings.insert("ownerless".into(), FactionId(9));
        let mut w = World::new();

        // Live wharf + wrecked wharf + live shipyard + wrecked shipyard + wrecked trade.
        for &(id, wreck) in &[(300u64, false), (100u64, false), (200u64, true)] {
            w.insert_entity(
                id,
                "Wharf".into(),
                LiveObjectKind::Station,
                None,
                Vec3::ZERO,
                SectorId(1),
                None,
                None,
            );
            w.wharf_stations.insert(id);
            if wreck {
                w.wreck_entities.insert(id);
            }
        }
        w.insert_entity(
            400,
            "WreckedTrade".into(),
            LiveObjectKind::Station,
            None,
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        w.trade_stations.insert(400);
        w.wreck_entities.insert(400);

        // Free ships: 2 live undocked (inserted out of order), 1 docked, 1 wrecked.
        w.insert_entity(
            502,
            "FreeB".into(),
            LiveObjectKind::ShipSmall,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        w.insert_entity(
            501,
            "FreeA".into(),
            LiveObjectKind::ShipMedium,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        w.insert_entity(
            503,
            "DockedFree".into(),
            LiveObjectKind::ShipExtraSmall,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            Some(100),
            None,
        );
        w.insert_entity(
            504,
            "WreckedFree".into(),
            LiveObjectKind::ShipLarge,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        w.wreck_entities.insert(504);

        let wharfs = matched_sectors(MapFilterMode::Wharfs, &u, Some(&w));
        assert_eq!(
            wharfs[&SectorId(1)],
            vec![FilterHit::Entity(100), FilterHit::Entity(300)]
        );

        let trades = matched_sectors(MapFilterMode::TradeStations, &u, Some(&w));
        assert!(trades.is_empty());

        let free = matched_sectors(MapFilterMode::FreeShips, &u, Some(&w));
        assert_eq!(
            free[&SectorId(1)],
            vec![FilterHit::Entity(501), FilterHit::Entity(502)]
        );
    }

    #[test]
    fn compute_trade_heatmap_ranks_best_sector_deals_for_buy_and_sell() {
        use crate::universe::WarePrice;
        use crate::world::{DealTier, TradeOffer};

        let mut u = uni();
        u.ware_prices.insert(
            "energycells".into(),
            WarePrice {
                min: 10,
                average: 16,
                max: 22,
            },
        );

        let mut w = World::new();
        // Sector 1: cheap seller (11 Cr) + expensive seller (21 Cr) + wrecked seller (10 Cr)
        for &(id, sec, wreck) in &[
            (10u64, SectorId(1), false),
            (11u64, SectorId(1), false),
            (12u64, SectorId(1), true),
            (20u64, SectorId(2), false),
        ] {
            w.insert_entity(
                id,
                "Station".into(),
                LiveObjectKind::Station,
                None,
                Vec3::ZERO,
                sec,
                None,
                None,
            );
            if wreck {
                w.wreck_entities.insert(id);
            }
        }
        w.trade_offers.insert(
            10,
            vec![TradeOffer {
                ware_id: "energycells".into(),
                direction: TradeDirection::Sell,
                price_cents: 1100,
                amount: 500,
                is_supply: false,
            }],
        );
        w.trade_offers.insert(
            11,
            vec![TradeOffer {
                ware_id: "energycells".into(),
                direction: TradeDirection::Sell,
                price_cents: 2100,
                amount: 1200,
                is_supply: false,
            }],
        );
        w.trade_offers.insert(
            12,
            vec![TradeOffer {
                ware_id: "energycells".into(),
                direction: TradeDirection::Sell,
                price_cents: 1000,
                amount: 9999,
                is_supply: false,
            }],
        );
        w.trade_offers.insert(
            20,
            vec![
                TradeOffer {
                    ware_id: "energycells".into(),
                    direction: TradeDirection::Sell,
                    price_cents: 2200,
                    amount: 300,
                    is_supply: false,
                },
                TradeOffer {
                    ware_id: "energycells".into(),
                    direction: TradeDirection::Buy,
                    price_cents: 2200,
                    amount: 800,
                    is_supply: false,
                },
            ],
        );

        // Player wants to BUY (stations SELLING)
        let sell_map = compute_trade_heatmap(
            &TradeHeatmapQuery {
                ware_id: "EnergyCells".into(),
                direction: TradeDirection::Sell,
            },
            &u,
            Some(&w),
        );
        assert_eq!(sell_map.sectors.len(), 2);
        assert_eq!(sell_map.total_offers, 3);
        assert_eq!(sell_map.total_volume, 2000);
        assert_eq!(sell_map.best_price_cents, Some(1100));
        assert_eq!(sell_map.worst_price_cents, Some(2200));

        let s1 = &sell_map.sectors[&SectorId(1)];
        assert_eq!(s1.best_offer.entity_id, 10);
        assert_eq!(s1.best_offer.price_cents, 1100);
        assert_eq!(s1.total_amount, 1700);
        assert_eq!(s1.offer_count, 2);
        assert_eq!(s1.best_offer.eval.unwrap().tier, DealTier::Great);
        assert!(sell_map.normalized_heat(s1) > 0.8);

        let s2 = &sell_map.sectors[&SectorId(2)];
        assert_eq!(s2.best_offer.price_cents, 2200);
        assert_eq!(s2.best_offer.eval.unwrap().tier, DealTier::Poor);
        assert!((sell_map.normalized_heat(s2) + 1.0).abs() < 1e-5);

        // Toggle to BUY (player wants to SELL to buying stations)
        let buy_map = compute_trade_heatmap(&sell_map.query.toggled(), &u, Some(&w));
        assert_eq!(buy_map.sectors.len(), 1);
        let b2 = &buy_map.sectors[&SectorId(2)];
        assert_eq!(b2.best_offer.price_cents, 2200);
        assert_eq!(b2.best_offer.eval.unwrap().tier, DealTier::Great);
        assert!((buy_map.normalized_heat(b2) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn normalized_heat_falls_back_to_galaxy_spread_when_ware_price_missing() {
        use crate::world::TradeOffer;

        let u = uni();
        let mut w = World::new();
        for &(id, sec, price) in &[
            (1u64, SectorId(1), 1000i64),
            (2u64, SectorId(2), 2000i64),
            (3u64, SectorId(3), 3000i64),
        ] {
            w.insert_entity(
                id,
                "St".into(),
                LiveObjectKind::Station,
                None,
                Vec3::ZERO,
                sec,
                None,
                None,
            );
            w.trade_offers.insert(
                id,
                vec![TradeOffer {
                    ware_id: "modware".into(),
                    direction: TradeDirection::Buy,
                    price_cents: price,
                    amount: 10,
                    is_supply: false,
                }],
            );
        }
        let hm = compute_trade_heatmap(
            &TradeHeatmapQuery {
                ware_id: "modware".into(),
                direction: TradeDirection::Buy,
            },
            &u,
            Some(&w),
        );
        assert!((hm.normalized_heat(&hm.sectors[&SectorId(3)]) - 1.0).abs() < 1e-5);
        assert!(hm.normalized_heat(&hm.sectors[&SectorId(2)]).abs() < 1e-5);
        assert!((hm.normalized_heat(&hm.sectors[&SectorId(1)]) + 1.0).abs() < 1e-5);
    }

    #[test]
    fn vaults_filter_excludes_from_free_ships_sorts_closed_first_and_counts() {
        use crate::world::{VaultKind, VaultState};

        assert_eq!(MapFilterMode::all().len(), 7);
        assert_eq!(MapFilterMode::all()[6], MapFilterMode::Vaults);
        assert_eq!(MapFilterMode::Vaults.label(), "Vaults");

        let mut u = uni();
        u.faction_strings.insert("ownerless".into(), FactionId(9));

        let mut w = World::new();
        // Ownerless free ship — MUST appear in FreeShips, NOT in Vaults.
        w.insert_entity(
            50,
            "Drifter".into(),
            LiveObjectKind::ShipSmall,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        // Opened vault with smaller EntityId (10) — MUST sort AFTER closed vaults.
        w.insert_entity(
            10,
            "landmarks_vault_01_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            Some("GTW-678".into()),
        );
        w.vault_states.insert(
            10,
            VaultState {
                kind: VaultKind::DataVault,
                is_opened: true,
                has_unlocked_tag: true,
                known_to_player: true,
                remaining_pickups: 0,
                has_data_leak: false,
                blueprint_ids: vec![],
            },
        );
        // Closed vault (30) and Closed Erlking vault (20) — closed first, tie-broken by EntityId (20, 30).
        w.insert_entity(
            30,
            "landmarks_vault_02_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            Some("KHM-143".into()),
        );
        w.vault_states.insert(
            30,
            VaultState {
                kind: VaultKind::DataVault,
                is_opened: false,
                has_unlocked_tag: false,
                known_to_player: true,
                remaining_pickups: 2,
                has_data_leak: true,
                blueprint_ids: vec![],
            },
        );
        w.insert_entity(
            20,
            "landmarks_erlking_vault_01_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            Some("LHT-192".into()),
        );
        w.vault_states.insert(
            20,
            VaultState {
                kind: VaultKind::ErlkingVault,
                is_opened: false,
                has_unlocked_tag: false,
                known_to_player: false,
                remaining_pickups: 2,
                has_data_leak: false,
                blueprint_ids: vec!["engine_pir_xl_battleship_01_allround_01_mk1".into()],
            },
        );
        // Wrecked vault (40) — defensively excluded from Vaults filter.
        w.insert_entity(
            40,
            "landmarks_vault_03_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        w.vault_states.insert(
            40,
            VaultState {
                kind: VaultKind::DataVault,
                is_opened: false,
                has_unlocked_tag: false,
                known_to_player: false,
                remaining_pickups: 1,
                has_data_leak: false,
                blueprint_ids: vec![],
            },
        );
        w.wreck_entities.insert(40);

        // FreeShips must NEVER include ownerless vaults!
        let free = matched_sectors(MapFilterMode::FreeShips, &u, Some(&w));
        assert_eq!(free[&SectorId(1)], vec![FilterHit::Entity(50)]);

        // Vaults filter: closed (20, 30) before opened (10); wrecked (40) excluded.
        let vaults = matched_sectors(MapFilterMode::Vaults, &u, Some(&w));
        let hits = &vaults[&SectorId(1)];
        assert_eq!(
            hits,
            &vec![
                FilterHit::Entity(20),
                FilterHit::Entity(30),
                FilterHit::Entity(10),
            ]
        );
        assert_eq!(sector_vault_counts(&w, hits), (2, 1));

        // No world => empty.
        assert!(matched_sectors(MapFilterMode::Vaults, &u, None).is_empty());
    }

    #[test]
    fn satellites_and_deployables_excluded_from_free_ships_and_vaults() {
        let mut u = uni();
        u.faction_strings.insert("ownerless".into(), FactionId(9));
        u.macro_ship_roles
            .insert("mod_custom_tower_macro".into(), ShipRole::LaserTower);
        u.macro_ship_roles
            .insert("mod_custom_scout_bot_macro".into(), ShipRole::Drone);

        let mut w = World::new();
        // Ownerless satellite -> excluded from FreeShips and Vaults.
        w.insert_entity(
            10,
            "eq_arg_satellite_01_macro".into(),
            LiveObjectKind::Satellite,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            Some("SAT-001".into()),
        );
        // Ownerless Mk1/Mk2 laser towers, XS/S drones, spacesuit, modded deployables -> excluded from FreeShips.
        for (id, mac, kind) in [
            (
                11u64,
                "ship_gen_xs_lasertower_01_a_macro",
                LiveObjectKind::ShipExtraSmall,
            ),
            (
                12u64,
                "ship_gen_s_lasertower_01_a_macro",
                LiveObjectKind::ShipSmall,
            ),
            (
                13u64,
                "ship_gen_xs_cargodrone_01_a_macro",
                LiveObjectKind::ShipExtraSmall,
            ),
            (
                14u64,
                "ship_gen_s_fightingdrone_01_a_macro",
                LiveObjectKind::ShipSmall,
            ),
            (
                15u64,
                "character_player_spacesuit_macro",
                LiveObjectKind::ShipExtraSmall,
            ),
            (16u64, "mod_custom_tower_macro", LiveObjectKind::ShipSmall),
            (
                17u64,
                "mod_custom_scout_bot_macro",
                LiveObjectKind::ShipSmall,
            ),
        ] {
            w.insert_entity(
                id,
                mac.into(),
                kind,
                Some(FactionId(9)),
                Vec3::ZERO,
                SectorId(1),
                None,
                None,
            );
        }
        // Genuine ownerless claimable ships (including a modded L "drone_carrier") -> included in FreeShips.
        w.insert_entity(
            20,
            "ship_arg_s_fighter_01_a_macro".into(),
            LiveObjectKind::ShipSmall,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        w.insert_entity(
            21,
            "ship_mod_l_drone_carrier_macro".into(),
            LiveObjectKind::ShipLarge,
            Some(FactionId(9)),
            Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );

        let free = matched_sectors(MapFilterMode::FreeShips, &u, Some(&w));
        assert_eq!(
            free[&SectorId(1)],
            vec![FilterHit::Entity(20), FilterHit::Entity(21)]
        );

        let vaults = matched_sectors(MapFilterMode::Vaults, &u, Some(&w));
        assert!(vaults.is_empty());
    }
}

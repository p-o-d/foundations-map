use crate::ids::{FactionId, SectorId};
use crate::universe::WarePrice;
use glam::{Quat, Vec3};
use std::collections::{HashMap, HashSet};

pub type EntityId = u64;

/// One structural station module placement parsed from a savegame's
/// `<construction><sequence><entry>` block, in station-local metres (Left-Handed Y-up).
#[derive(Debug, Clone, PartialEq)]
pub struct StationModulePlacement {
    pub macro_name: String,
    pub position: Vec3,
    pub rotation: Quat,
}

/// One installed visual ship equipment/module attachment parsed from a live
/// savegame ship's direct `<connections>` children (engines, weapons, turrets,
/// shield generators, external dockareas, bridges, buildmodules).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShipModuleAttachment {
    /// Connection socket name on the parent ship component (lowercase, e.g.
    /// `"con_engine_01"`, `"con_primaryweapon_01"`, `"con_turret_002"`,
    /// `"con_shield_01"`, `"con_dockarea_arg_s_ship_03"`, `"con_cockpit"`).
    pub parent_connection: String,
    /// Installed module macro name (lowercase, e.g. `"engine_arg_l_allround_01_mk1_macro"`).
    pub macro_name: String,
    /// Attachment connection name on the child component (lowercase, e.g.
    /// `"engineconnection01"`, `"weaponcon_01"`, `"con_cockpit"`), used to
    /// align non-origin child pivots with the parent socket.
    pub child_connection: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveObjectKind {
    ShipExtraSmall,
    ShipSmall,
    ShipMedium,
    ShipLarge,
    ShipExtraLarge,
    Station,
}

#[derive(Debug, Clone)]
pub struct PositionUpdate {
    pub entity: EntityId,
    pub position: Vec3,
    pub sector: SectorId,
}

/// Live savegame gate activation delta for one `<component class="gate">`.
///
/// X4 writes `<object active="0"/>` or `<object active="1"/>` only when a gate's
/// runtime state differs from its static `zones.xml` default. `has_connected`
/// tracks whether the gate carries a live `<connected .../>` link in the save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveGateState {
    pub explicit_active: Option<bool>,
    pub has_connected: bool,
}

/// Full live gate record parsed from a savegame, preserving identity, macro,
/// sector-relative position (km), and `<connected connection="[0x...]"/>` target
/// so dynamic MD-created gates do not collide on generic connection names.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveGateRecord {
    pub id: EntityId,
    pub sector_macro: String,
    pub gate_conn: String,
    pub macro_name: String,
    pub position: Vec3,
    pub connected_id: Option<EntityId>,
    pub state: LiveGateState,
}

#[derive(Debug, Default)]
pub struct World {
    pub names: HashMap<EntityId, String>,
    pub positions: HashMap<EntityId, Vec3>,
    pub velocities: HashMap<EntityId, Vec3>,
    pub factions: HashMap<EntityId, FactionId>,
    pub kinds: HashMap<EntityId, LiveObjectKind>,
    pub sectors: HashMap<EntityId, SectorId>,
    /// Denormalised: all entities currently in a sector. Kept in sync by update_positions.
    pub sector_idx: HashMap<SectorId, Vec<EntityId>>,
    pub parents: HashMap<EntityId, EntityId>,
    pub children: HashMap<EntityId, Vec<EntityId>>,
    pub codes: HashMap<EntityId, String>,
    pub trade_offers: HashMap<EntityId, Vec<TradeOffer>>,
    /// Raw `name=` / `basename=` value from the save. Either a `{page,id}` ref,
    /// a compound form `{p,t} ({p,t})`, or a literal string (player-renamed ships).
    /// Resolved at display time so it picks up the current locale.
    pub display_name_refs: HashMap<EntityId, String>,
    /// All distinct production-module macros (lowercase, in construction order)
    /// captured from `<entry macro="prod_*"/>` inside `<construction><sequence>`.
    /// Resolved at display time via `waregroups.xml` priority and `wares.xml`
    /// `factoryname` so single-ware factories and multi-ware complexes match X4.
    pub production_modules: HashMap<EntityId, Vec<String>>,
    /// Ordered structural module placements (macro + station-local position/rotation
    /// in metres) captured from `<construction><sequence><entry>` for 3D multi-module
    /// station previews.
    pub station_modules: HashMap<EntityId, Vec<StationModulePlacement>>,
    /// Installed visual equipment/module attachments (engines, weapons, turrets,
    /// shields, dockareas, bridges) captured from each live ship's direct
    /// `<connections>` children for 3D ship previews.
    pub ship_modules: HashMap<EntityId, Vec<ShipModuleAttachment>>,
    /// Stations carrying a wharf build-module (builds S/M ships). Drives the
    /// "Wharfs" map filter.
    pub wharf_stations: HashSet<EntityId>,
    /// Stations carrying a shipyard build-module (builds L/XL ships / carriers).
    /// Drives the "Shipyards" map filter.
    pub shipyard_stations: HashSet<EntityId>,
    /// Trading stations (station macro contains `tradestation` etc.). Drives the
    /// "Trade stations" map filter.
    pub trade_stations: HashSet<EntityId>,
    /// Stations carrying `defence_*` modules in their construction sequence or
    /// `class="defencemodule"` sub-components.
    /// Used as a naming fallback ("Defence Platform") when no explicit name,
    /// build module, trade macro, or production module applies.
    pub defence_stations: HashSet<EntityId>,
    /// Per-entity `nameindex` attribute from the save (e.g. 1, 2, …). The game
    /// renders this as a trailing roman numeral on generated names ("… I").
    /// Absent for entities the game didn't number.
    pub name_index: HashMap<EntityId, u32>,
    /// Per-ship `job` id from the save (lowercase, e.g.
    /// "argon_construction_vessel_xl_focused"). NPC ships are prefixed in-game
    /// with their job's display name; resolved via `Universe.job_names`.
    pub entity_jobs: HashMap<EntityId, String>,
    /// Entities flagged `state="wreck"` in the save — destroyed hulls. Rendered
    /// with a hatched ("zebra") fill instead of a solid faction colour.
    pub wreck_entities: HashSet<EntityId>,
    /// Live gate state deltas parsed from the savegame, keyed by
    /// `(sector_macro_lowercase, gate_connection_name_lowercase)`.
    pub gate_states: HashMap<(String, String), LiveGateState>,
    /// Full live gate records parsed from the savegame (including dynamic MD
    /// gates whose connection names may collide on `"gates"` / `"space"`).
    pub live_gates: Vec<LiveGateRecord>,
    /// Number of parsed entities dropped because their `sector_macro` was not
    /// present in the loaded `Universe::sector_macros`.
    pub unmapped_sector_entities: usize,
    /// Sorted list of distinct unmapped `sector_macro` strings seen in the save.
    pub unmapped_sector_macros: Vec<String>,
    /// Newly allocated `(FactionId, faction_name_lowercase)` pairs discovered
    /// while merging the savegame, so callers can merge them cleanly into
    /// `Universe` without cross-thread ID aliasing.
    pub new_factions: Vec<(FactionId, String)>,
}

impl World {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pre-allocate core entity maps for `entity_count` entities to avoid
    /// repeated rehashing when merging large/modded saves.
    pub fn with_capacity(entity_count: usize) -> Self {
        Self {
            names: HashMap::with_capacity(entity_count),
            positions: HashMap::with_capacity(entity_count),
            velocities: HashMap::new(),
            factions: HashMap::with_capacity(entity_count),
            kinds: HashMap::with_capacity(entity_count),
            sectors: HashMap::with_capacity(entity_count),
            sector_idx: HashMap::with_capacity(128),
            parents: HashMap::with_capacity(entity_count / 4),
            children: HashMap::with_capacity(entity_count / 8),
            codes: HashMap::with_capacity(entity_count),
            trade_offers: HashMap::new(),
            display_name_refs: HashMap::with_capacity(entity_count / 2),
            production_modules: HashMap::new(),
            station_modules: HashMap::new(),
            ship_modules: HashMap::new(),
            wharf_stations: HashSet::new(),
            shipyard_stations: HashSet::new(),
            trade_stations: HashSet::new(),
            defence_stations: HashSet::new(),
            name_index: HashMap::new(),
            entity_jobs: HashMap::new(),
            wreck_entities: HashSet::new(),
            gate_states: HashMap::new(),
            live_gates: Vec::new(),
            unmapped_sector_entities: 0,
            unmapped_sector_macros: Vec::new(),
            new_factions: Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_entity(
        &mut self,
        id: EntityId,
        name: String,
        kind: LiveObjectKind,
        faction: Option<FactionId>,
        position: Vec3,
        sector: SectorId,
        parent: Option<EntityId>,
        code: Option<String>,
    ) {
        self.names.insert(id, name);
        self.kinds.insert(id, kind);
        if let Some(f) = faction {
            self.factions.insert(id, f);
        }
        self.positions.insert(id, position);

        let old_sector = self.sectors.insert(id, sector);
        match old_sector {
            None => {
                self.sector_idx.entry(sector).or_default().push(id);
            }
            Some(old) if old != sector => {
                if let Some(list) = self.sector_idx.get_mut(&old) {
                    list.retain(|&e| e != id);
                }
                let list = self.sector_idx.entry(sector).or_default();
                if !list.contains(&id) {
                    list.push(id);
                }
            }
            Some(_) => {}
        }

        let old_parent = match parent {
            Some(p) => self.parents.insert(id, p),
            None => self.parents.remove(&id),
        };
        if old_parent != parent {
            if let Some(old_p) = old_parent
                && let Some(list) = self.children.get_mut(&old_p)
            {
                list.retain(|&e| e != id);
            }
            if let Some(p) = parent {
                let list = self.children.entry(p).or_default();
                if old_parent.is_none() || !list.contains(&id) {
                    list.push(id);
                }
            }
        }

        if let Some(c) = code {
            self.codes.insert(id, c);
        }
    }

    pub fn parent_of(&self, id: EntityId) -> Option<EntityId> {
        self.parents.get(&id).copied()
    }

    pub fn children_of(&self, id: EntityId) -> &[EntityId] {
        self.children.get(&id).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn trade_offers_of(&self, id: EntityId) -> &[TradeOffer] {
        self.trade_offers.get(&id).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn station_modules_of(&self, id: EntityId) -> &[StationModulePlacement] {
        self.station_modules
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn ship_modules_of(&self, id: EntityId) -> &[ShipModuleAttachment] {
        self.ship_modules.get(&id).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn entities_in_sector(&self, sector: SectorId) -> &[EntityId] {
        self.sector_idx
            .get(&sector)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn update_positions(&mut self, updates: &[PositionUpdate]) {
        for upd in updates {
            let old_sector = self.sectors.get(&upd.entity).copied();

            // Remove from old sector index
            if let Some(old) = old_sector
                && let Some(list) = self.sector_idx.get_mut(&old)
            {
                list.retain(|&e| e != upd.entity);
            }

            self.positions.insert(upd.entity, upd.position);
            self.sectors.insert(upd.entity, upd.sector);
            self.sector_idx
                .entry(upd.sector)
                .or_default()
                .push(upd.entity);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TradeDirection {
    Buy,
    Sell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DealTier {
    Poor,
    BelowAverage,
    Average,
    Good,
    Great,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DealEvaluation {
    /// Signed percentage difference vs ware average price: `((price_cr / avg) - 1.0) * 100.0` (unclamped).
    pub price_delta_pct: f64,
    /// Player-perspective profitability % (> 0 good for player, < 0 bad).
    /// Equals `+price_delta_pct` for Buy (player sells to station) and `-price_delta_pct` for Sell (player buys from station).
    pub profit_pct: f64,
    /// Normalized deal quality score in `[-1.0, +1.0]` piecewise linear across `[min, average, max]`
    /// (+1.0 = best possible player deal, 0.0 = average, -1.0 = worst), matching Egosoft's `helper.lua`.
    pub deal_score: f64,
    pub tier: DealTier,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeOffer {
    pub ware_id: String,
    pub direction: TradeDirection,
    /// Unit price in centi-credits (1/100 Cr), matching X4 save XML `<trade price="..."/>`.
    pub price_cents: i64,
    /// True tradeable quantity (> 0): required units for Buy, available units for Sell.
    pub amount: i64,
    /// True when the offer carries X4's `supplies` flag (station drone/missile supply buy).
    pub is_supply: bool,
}

impl TradeOffer {
    /// Unit price in whole credits (fractional).
    pub fn price_cr(&self) -> f64 {
        self.price_cents as f64 / 100.0
    }

    /// Unit price rounded to the nearest whole credit.
    pub fn price_cr_rounded(&self) -> i64 {
        (self.price_cents as f64 / 100.0).round() as i64
    }

    /// Total value of the full offer (`price_cents * amount / 100`), rounded to nearest whole credit
    /// using `i128` arithmetic and clamped to `[i64::MIN, i64::MAX]` so huge lots never overflow.
    pub fn total_value_cr_rounded(&self) -> i64 {
        let total_cents = (self.price_cents as i128) * (self.amount as i128);
        let rounded = if total_cents >= 0 {
            (total_cents + 50) / 100
        } else {
            (total_cents - 50) / 100
        };
        rounded.clamp(i64::MIN as i128, i64::MAX as i128) as i64
    }

    /// Evaluate this offer's profitability against a ware's reference `[min, average, max]` band.
    /// Returns `None` when `wp.average == 0`.
    pub fn evaluate(&self, wp: WarePrice) -> Option<DealEvaluation> {
        if wp.average == 0 {
            return None;
        }
        let p = self.price_cr();
        let min = wp.min as f64;
        let avg = wp.average as f64;
        let max = wp.max as f64;

        let price_delta_pct = ((p / avg) - 1.0) * 100.0;
        let profit_pct = match self.direction {
            TradeDirection::Buy => price_delta_pct,
            TradeDirection::Sell => -price_delta_pct,
        };

        let lo = min.min(avg);
        let hi = max.max(avg);
        let pc = p.clamp(lo, hi);
        let norm_price = if pc >= avg {
            if hi > avg {
                (pc - avg) / (hi - avg)
            } else {
                0.0
            }
        } else if avg > lo {
            (pc - avg) / (avg - lo)
        } else {
            0.0
        }
        .clamp(-1.0, 1.0);

        let deal_score = match self.direction {
            TradeDirection::Buy => norm_price,
            TradeDirection::Sell => -norm_price,
        };

        let tier = if deal_score >= 0.50 {
            DealTier::Great
        } else if deal_score >= 0.15 {
            DealTier::Good
        } else if deal_score > -0.15 {
            DealTier::Average
        } else if deal_score > -0.50 {
            DealTier::BelowAverage
        } else {
            DealTier::Poor
        };

        Some(DealEvaluation {
            price_delta_pct,
            profit_pct,
            deal_score,
            tier,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sector_a() -> SectorId {
        SectorId(1)
    }
    fn sector_b() -> SectorId {
        SectorId(2)
    }

    fn populated_world() -> World {
        let mut w = World::new();
        w.insert_entity(
            1,
            "Fighter Alpha".into(),
            LiveObjectKind::ShipSmall,
            Some(FactionId(1)),
            Vec3::new(100.0, 0.0, 200.0),
            sector_a(),
            None,
            None,
        );
        w.insert_entity(
            2,
            "Freighter Beta".into(),
            LiveObjectKind::ShipLarge,
            Some(FactionId(1)),
            Vec3::new(-500.0, 100.0, 0.0),
            sector_a(),
            None,
            None,
        );
        w.insert_entity(
            3,
            "Xenon Scout".into(),
            LiveObjectKind::ShipSmall,
            None,
            Vec3::new(0.0, 0.0, 0.0),
            sector_b(),
            None,
            None,
        );
        w
    }

    #[test]
    fn entities_in_sector_returns_correct_set() {
        let w = populated_world();
        let in_a = w.entities_in_sector(sector_a());
        assert_eq!(in_a.len(), 2);
        assert!(in_a.contains(&1));
        assert!(in_a.contains(&2));
        let in_b = w.entities_in_sector(sector_b());
        assert_eq!(in_b.len(), 1);
        assert!(in_b.contains(&3));
    }

    #[test]
    fn empty_sector_returns_empty_slice() {
        let w = World::new();
        assert_eq!(w.entities_in_sector(SectorId(99)).len(), 0);
    }

    #[test]
    fn update_positions_moves_entity_between_sectors() {
        let mut w = populated_world();
        w.update_positions(&[PositionUpdate {
            entity: 1,
            position: Vec3::new(0.0, 0.0, 0.0),
            sector: sector_b(),
        }]);
        assert_eq!(w.entities_in_sector(sector_a()).len(), 1); // only entity 2 remains
        assert!(!w.entities_in_sector(sector_a()).contains(&1));
        let in_b = w.entities_in_sector(sector_b());
        assert!(in_b.contains(&1));
        assert!(in_b.contains(&3));
    }

    #[test]
    fn update_positions_within_same_sector() {
        let mut w = populated_world();
        w.update_positions(&[PositionUpdate {
            entity: 1,
            position: Vec3::new(999.0, 0.0, 0.0),
            sector: sector_a(),
        }]);
        assert_eq!(w.positions[&1], Vec3::new(999.0, 0.0, 0.0));
        assert_eq!(w.entities_in_sector(sector_a()).len(), 2);
    }

    #[test]
    fn parent_child_links_track_correctly() {
        let mut w = World::new();
        w.insert_entity(
            1,
            "station".into(),
            LiveObjectKind::Station,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            Some("YIB-1".into()),
        );
        w.insert_entity(
            2,
            "drone".into(),
            LiveObjectKind::ShipSmall,
            None,
            Vec3::ZERO,
            sector_a(),
            Some(1),
            None,
        );
        assert_eq!(w.parent_of(2), Some(1));
        assert_eq!(w.children_of(1), &[2]);
        assert_eq!(w.parent_of(1), None);
        assert_eq!(w.codes.get(&1).map(String::as_str), Some("YIB-1"));
    }

    #[test]
    fn display_name_refs_round_trip() {
        let mut w = World::new();
        w.display_name_refs.insert(0x10, "{20101,122701}".into());
        w.display_name_refs.insert(0x11, "My Best Ship".into());
        assert_eq!(
            w.display_name_refs.get(&0x10).map(String::as_str),
            Some("{20101,122701}")
        );
        assert_eq!(
            w.display_name_refs.get(&0x11).map(String::as_str),
            Some("My Best Ship")
        );
        assert!(!w.display_name_refs.contains_key(&0x99));
    }

    #[test]
    fn production_modules_round_trip() {
        let mut w = World::new();
        w.production_modules
            .insert(0x100, vec!["prod_gen_microchips_macro".into()]);
        assert_eq!(
            w.production_modules.get(&0x100).map(Vec::as_slice),
            Some(&["prod_gen_microchips_macro".to_string()][..])
        );
    }

    #[test]
    fn trade_offers_can_be_inserted_and_looked_up() {
        use crate::world::{TradeDirection, TradeOffer};
        let mut w = World::new();
        w.trade_offers.insert(
            42,
            vec![
                TradeOffer {
                    ware_id: "energycells".into(),
                    direction: TradeDirection::Buy,
                    price_cents: 1092,
                    amount: 1200,
                    is_supply: false,
                },
                TradeOffer {
                    ware_id: "medicalsupplies".into(),
                    direction: TradeDirection::Sell,
                    price_cents: 7174,
                    amount: 6299,
                    is_supply: false,
                },
            ],
        );
        let offers = w.trade_offers_of(42);
        assert_eq!(offers.len(), 2);
        assert_eq!(offers[0].direction, TradeDirection::Buy);
        assert_eq!(offers[1].ware_id, "medicalsupplies");
        assert!(w.trade_offers_of(999).is_empty());
    }

    #[test]
    fn trade_offer_price_and_total_value_conversions() {
        let offer = TradeOffer {
            ware_id: "energycells".into(),
            direction: TradeDirection::Sell,
            price_cents: 1092,
            amount: 100,
            is_supply: false,
        };
        assert!((offer.price_cr() - 10.92).abs() < 1e-9);
        assert_eq!(offer.price_cr_rounded(), 11);
        assert_eq!(offer.total_value_cr_rounded(), 1092);

        // Rounding half away from zero: 10.50 Cr * 1 -> 11 Cr; 10.49 Cr * 1 -> 10 Cr.
        let half_up = TradeOffer {
            ware_id: "x".into(),
            direction: TradeDirection::Buy,
            price_cents: 1050,
            amount: 1,
            is_supply: false,
        };
        assert_eq!(half_up.price_cr_rounded(), 11);
        assert_eq!(half_up.total_value_cr_rounded(), 11);

        let below_half = TradeOffer {
            price_cents: 1049,
            ..half_up.clone()
        };
        assert_eq!(below_half.price_cr_rounded(), 10);
        assert_eq!(below_half.total_value_cr_rounded(), 10);

        // Huge lot that would overflow i64 in centi-credits (10^11 * 10^9 = 10^20 cents -> 10^18 Cr).
        let huge = TradeOffer {
            ware_id: "computronicsubstrate".into(),
            direction: TradeDirection::Buy,
            price_cents: 100_000_000_000,
            amount: 1_000_000_000,
            is_supply: false,
        };
        assert_eq!(huge.total_value_cr_rounded(), 1_000_000_000_000_000_000);

        // Extreme overflow clamps cleanly to i64::MAX rather than wrapping or panicking.
        let extreme = TradeOffer {
            ware_id: "extreme".into(),
            direction: TradeDirection::Buy,
            price_cents: i64::MAX,
            amount: 10_000,
            is_supply: false,
        };
        assert_eq!(extreme.total_value_cr_rounded(), i64::MAX);
    }

    #[test]
    fn trade_offer_evaluate_buy_and_sell_across_band_and_edge_cases() {
        // Energy Cells: min 10, avg 16, max 22
        let ec = WarePrice {
            min: 10,
            average: 16,
            max: 22,
        };
        let make = |dir, price_cents| TradeOffer {
            ware_id: "energycells".into(),
            direction: dir,
            price_cents,
            amount: 100,
            is_supply: false,
        };

        // Buy at min (10.00 Cr) -> worst for player (-37.5%, score -1.0, Poor)
        let buy_min = make(TradeDirection::Buy, 1000).evaluate(ec).unwrap();
        assert!((buy_min.price_delta_pct - (-37.5)).abs() < 1e-6);
        assert!((buy_min.profit_pct - (-37.5)).abs() < 1e-6);
        assert!((buy_min.deal_score - (-1.0)).abs() < 1e-6);
        assert_eq!(buy_min.tier, DealTier::Poor);

        // Buy at avg (16.00 Cr) -> neutral (0%, score 0.0, Average)
        let buy_avg = make(TradeDirection::Buy, 1600).evaluate(ec).unwrap();
        assert!(buy_avg.price_delta_pct.abs() < 1e-9);
        assert!(buy_avg.profit_pct.abs() < 1e-9);
        assert!(buy_avg.deal_score.abs() < 1e-9);
        assert_eq!(buy_avg.tier, DealTier::Average);

        // Buy at max (22.00 Cr) -> best for player (+37.5%, score +1.0, Great)
        let buy_max = make(TradeDirection::Buy, 2200).evaluate(ec).unwrap();
        assert!((buy_max.price_delta_pct - 37.5).abs() < 1e-6);
        assert!((buy_max.profit_pct - 37.5).abs() < 1e-6);
        assert!((buy_max.deal_score - 1.0).abs() < 1e-6);
        assert_eq!(buy_max.tier, DealTier::Great);

        // Sell at min (10.00 Cr) -> best for player (-37.5% price delta, +37.5% profit, score +1.0, Great)
        let sell_min = make(TradeDirection::Sell, 1000).evaluate(ec).unwrap();
        assert!((sell_min.price_delta_pct - (-37.5)).abs() < 1e-6);
        assert!((sell_min.profit_pct - 37.5).abs() < 1e-6);
        assert!((sell_min.deal_score - 1.0).abs() < 1e-6);
        assert_eq!(sell_min.tier, DealTier::Great);

        // Sell at avg (16.00 Cr) -> neutral
        let sell_avg = make(TradeDirection::Sell, 1600).evaluate(ec).unwrap();
        assert!(sell_avg.deal_score.abs() < 1e-9);
        assert_eq!(sell_avg.tier, DealTier::Average);

        // Sell at max (22.00 Cr) -> worst for player (+37.5% price delta, -37.5% profit, score -1.0, Poor)
        let sell_max = make(TradeDirection::Sell, 2200).evaluate(ec).unwrap();
        assert!((sell_max.price_delta_pct - 37.5).abs() < 1e-6);
        assert!((sell_max.profit_pct - (-37.5)).abs() < 1e-6);
        assert!((sell_max.deal_score - (-1.0)).abs() < 1e-6);
        assert_eq!(sell_max.tier, DealTier::Poor);

        // Intermediate tiers: Good (>= 0.15) and BelowAverage (> -0.50, <= -0.15).
        // Buy at 17.50 Cr -> norm = (17.5 - 16) / 6 = +0.25 -> Good.
        let buy_good = make(TradeDirection::Buy, 1750).evaluate(ec).unwrap();
        assert!((buy_good.deal_score - 0.25).abs() < 1e-6);
        assert_eq!(buy_good.tier, DealTier::Good);
        // Sell at 17.50 Cr -> deal_score = -0.25 -> BelowAverage.
        let sell_below = make(TradeDirection::Sell, 1750).evaluate(ec).unwrap();
        assert!((sell_below.deal_score - (-0.25)).abs() < 1e-6);
        assert_eq!(sell_below.tier, DealTier::BelowAverage);

        // Shortage Buy above max (1.10x max): Quantum Tubes [225, 300, 375] @ 412.50 Cr
        let qt = WarePrice {
            min: 225,
            average: 300,
            max: 375,
        };
        let shortage = TradeOffer {
            ware_id: "quantumtubes".into(),
            direction: TradeDirection::Buy,
            price_cents: 41250,
            amount: 459,
            is_supply: false,
        }
        .evaluate(qt)
        .unwrap();
        // price_delta_pct is unclamped (+37.5%), deal_score is clamped to +1.0.
        assert!((shortage.price_delta_pct - 37.5).abs() < 1e-6);
        assert!((shortage.profit_pct - 37.5).abs() < 1e-6);
        assert!((shortage.deal_score - 1.0).abs() < 1e-9);
        assert_eq!(shortage.tier, DealTier::Great);

        // Flat band (min == average == max) -> deal_score = 0.0, Average (no div-by-zero).
        let flat = WarePrice {
            min: 100,
            average: 100,
            max: 100,
        };
        let flat_eval = make(TradeDirection::Buy, 12000).evaluate(flat).unwrap();
        assert!((flat_eval.price_delta_pct - 20.0).abs() < 1e-6);
        assert!(flat_eval.deal_score.abs() < 1e-9);
        assert_eq!(flat_eval.tier, DealTier::Average);

        // Zero average -> None.
        let zero = WarePrice {
            min: 0,
            average: 0,
            max: 0,
        };
        assert_eq!(make(TradeDirection::Buy, 1000).evaluate(zero), None);
    }

    #[test]
    fn entity_id_supports_64_bit_values_and_insert_deduplicates() {
        let mut w = World::with_capacity(4);
        let id_hi: EntityId = 0x1_0000_0001;
        let parent_hi: EntityId = 0x1_0000_0000;
        w.insert_entity(
            parent_hi,
            "station".into(),
            LiveObjectKind::Station,
            Some(FactionId(1)),
            Vec3::ZERO,
            sector_a(),
            None,
            None,
        );
        w.insert_entity(
            id_hi,
            "drone".into(),
            LiveObjectKind::ShipExtraSmall,
            Some(FactionId(1)),
            Vec3::ZERO,
            sector_a(),
            Some(parent_hi),
            None,
        );
        // Re-inserting same ID in same sector & parent must not create duplicates.
        w.insert_entity(
            id_hi,
            "drone".into(),
            LiveObjectKind::ShipExtraSmall,
            Some(FactionId(1)),
            Vec3::new(1.0, 0.0, 0.0),
            sector_a(),
            Some(parent_hi),
            None,
        );
        assert_eq!(w.entities_in_sector(sector_a()).len(), 2);
        assert_eq!(w.children_of(parent_hi), &[id_hi]);
        // Re-inserting in a different sector moves it cleanly without duplicates.
        w.insert_entity(
            id_hi,
            "drone".into(),
            LiveObjectKind::ShipExtraSmall,
            Some(FactionId(1)),
            Vec3::new(2.0, 0.0, 0.0),
            sector_b(),
            None,
            None,
        );
        assert_eq!(w.entities_in_sector(sector_a()), &[parent_hi]);
        assert_eq!(w.entities_in_sector(sector_b()), &[id_hi]);
        assert!(w.children_of(parent_hi).is_empty());
        assert_eq!(w.parent_of(id_hi), None);
    }

    #[test]
    fn evaluate_handles_inverted_dlc_or_mod_price_bands_without_flipping_sign() {
        // Real X4 Split DLC typo: shield_spl_m_standard_02_mk1 has min > average.
        let malformed = WarePrice {
            min: 1_536_515_365,
            average: 17_072,
            max: 18_780,
        };
        let cheap_sell = TradeOffer {
            ware_id: "shield_spl_m_standard_02_mk1".into(),
            direction: TradeDirection::Sell,
            price_cents: 1_500_000, // 15,000 Cr (below avg)
            amount: 5,
            is_supply: false,
        };
        let ev = cheap_sell.evaluate(malformed).unwrap();
        assert!(ev.price_delta_pct < 0.0);
        assert!(
            ev.deal_score >= 0.0,
            "cheap sell must never score negative when min > avg (got {})",
            ev.deal_score
        );

        let high_buy = TradeOffer {
            ware_id: "shield_spl_m_standard_02_mk1".into(),
            direction: TradeDirection::Buy,
            price_cents: 1_878_000, // 18,780 Cr (at max)
            amount: 5,
            is_supply: false,
        };
        let ev_buy = high_buy.evaluate(malformed).unwrap();
        assert!((ev_buy.deal_score - 1.0).abs() < 1e-6);
        assert_eq!(ev_buy.tier, DealTier::Great);
    }
}

/// One extension/DLC entry listed under `<info><patches><patch .../>` in a savegame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavePatch {
    pub extension_id: String,
    pub version: String,
    pub name: String,
}

/// Metadata for a single X4 save-game snapshot.
#[derive(Debug, Clone)]
pub struct SnapshotMeta {
    pub path: std::path::PathBuf,
    pub mtime: std::time::SystemTime,
    pub game_time_seconds: f64,
    pub player_money: u64,
    pub player_location_name: String,
    /// `<game version="X" build="Y">` joined as `"X.Y"`. Empty if unknown.
    pub game_version: String,
    /// Extensions/DLCs recorded in `<info><patches><patch .../>`.
    pub patches: Vec<SavePatch>,
    /// `true` when `<game modified="1"/>` (or `"true"`).
    pub is_modified: bool,
    /// Active galaxy macro from `<universe><component class="galaxy" macro="..."/>` (lowercased).
    pub galaxy_macro: Option<String>,
}

#[cfg(test)]
mod snapshot_meta_tests {
    use super::{SavePatch, SnapshotMeta};

    #[test]
    fn snapshot_meta_construction() {
        let m = SnapshotMeta {
            path: "/tmp/save.xml.gz".into(),
            mtime: std::time::UNIX_EPOCH,
            game_time_seconds: 1734.285,
            player_money: 40000,
            player_location_name: "Argon Prime".into(),
            game_version: "800.580735".into(),
            patches: vec![SavePatch {
                extension_id: "ego_dlc_split".into(),
                version: "800".into(),
                name: "Split Vendetta".into(),
            }],
            is_modified: true,
            galaxy_macro: Some("xu_ep2_universe_macro".into()),
        };
        assert_eq!(m.player_money, 40000);
        assert!((m.game_time_seconds - 1734.285).abs() < 1e-6);
        assert!(m.is_modified);
        assert_eq!(m.patches.len(), 1);
        assert_eq!(m.galaxy_macro.as_deref(), Some("xu_ep2_universe_macro"));
    }
}

use crate::ids::{FactionId, SectorId};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeDirection {
    Buy,
    Sell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeOffer {
    pub ware_id: String,
    pub direction: TradeDirection,
    pub price: i64,
    pub amount: i64,
    pub desired: i64,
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
                    price: 1092,
                    amount: 0,
                    desired: 1200,
                },
                TradeOffer {
                    ware_id: "medicalsupplies".into(),
                    direction: TradeDirection::Sell,
                    price: 7174,
                    amount: 6299,
                    desired: 6299,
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

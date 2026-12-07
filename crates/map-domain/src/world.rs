use crate::ids::{FactionId, SectorId};
use crate::universe::{Universe, WarePrice};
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
    Vault,
    Satellite,
}

impl LiveObjectKind {
    pub fn is_ship(&self) -> bool {
        matches!(
            self,
            Self::ShipExtraSmall
                | Self::ShipSmall
                | Self::ShipMedium
                | Self::ShipLarge
                | Self::ShipExtraLarge
        )
    }

    pub fn is_vault(&self) -> bool {
        matches!(self, Self::Vault)
    }

    pub fn is_satellite(&self) -> bool {
        matches!(self, Self::Satellite)
    }
}

/// Classification of an X4 vault landmark parsed from a live savegame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VaultKind {
    DataVault,
    ErlkingVault,
    TimelinesVault,
}

impl VaultKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::DataVault => "Data Vault",
            Self::ErlkingVault => "Erlking Vault",
            Self::TimelinesVault => "Timelines Vault",
        }
    }
}

/// Live savegame state of a Data Vault, Erlking Vault, or Timelines Vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultState {
    pub kind: VaultKind,
    /// `has_unlocked_tag || (remaining_pickups == 0 && !has_data_leak)`
    pub is_opened: bool,
    pub has_unlocked_tag: bool,
    /// `knownto="player"` (radar discovery only, distinct from `is_opened`).
    pub known_to_player: bool,
    /// Remaining `collectablewares` / `collectableblueprints` / `collectableammo` children.
    pub remaining_pickups: u16,
    /// Remaining `class="signalleak"` child inside the vault.
    pub has_data_leak: bool,
    /// Unlooted blueprint ware IDs from `collectableblueprints` `blueprints="..."` (lowercase).
    pub blueprint_ids: Vec<String>,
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

/// One structural module's live hull & shield state inside a station save.
#[derive(Debug, Clone, PartialEq)]
pub struct StationModuleHealth {
    /// Lowercase module macro name (e.g. `"prod_gen_hullparts_macro"`).
    pub macro_name: String,
    /// Explicit `<hull value="..."/>` HP when damaged/rebuilding, `Some(0.0)`
    /// when `state="wreck"`, or `None` when undamaged (100% of macro max).
    pub hull_value: Option<f32>,
    /// Lowercase macros of installed `<component class="shieldgenerator"/>`
    /// children attached to this module.
    pub shield_macros: Vec<String>,
    /// Total named shield groups recorded under the station's `<shields>` for
    /// this module (`<group context="[mod]" group="..."/>`).
    pub shield_groups_total: u16,
    /// Number of those shield groups carrying an explicit `value="..."` attr.
    pub shield_groups_explicit: u16,
    /// Sum of explicit `value="..."` MJ values across those groups.
    pub shield_explicit_sum: f32,
}

/// Raw save-parsed hull & shield state for a ship or station. Resolved against
/// `Universe` macro stats (`macro_hull_max`, `macro_shield_max`) at display time.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityHealthState {
    /// Ships: explicit `<hull value="..."/>` when damaged (`None` = 100%).
    pub hull_value: Option<f32>,
    /// Ships: explicit main-hull `<shields><group value="..."/>` (without `group=`)
    /// when depleted (`None` = 100%).
    pub shield_value: Option<f32>,
    /// Ships: capacity multiplier from `<modification capacity="..."/>` on the
    /// main shield group (default `1.0`).
    pub shield_capacity_mult: f32,
    /// Ships: lowercase macros of main-hull `<component class="shieldgenerator"/>`
    /// children (size-matched to the ship class, excluding turret-group shields).
    pub ship_shield_macros: Vec<String>,
    /// Stations: per-module live hull & shield snapshots (empty for ships).
    pub station_modules: Vec<StationModuleHealth>,
}

impl Default for EntityHealthState {
    fn default() -> Self {
        Self {
            hull_value: None,
            shield_value: None,
            shield_capacity_mult: 1.0,
            ship_shield_macros: Vec::new(),
            station_modules: Vec::new(),
        }
    }
}

impl EntityHealthState {
    pub fn is_empty_for_ship(&self) -> bool {
        self.hull_value.is_none()
            && self.shield_value.is_none()
            && (self.shield_capacity_mult - 1.0).abs() < 1e-6
            && self.ship_shield_macros.is_empty()
            && self.station_modules.is_empty()
    }
}

/// Resolved current vs maximum hull (HP) and shield (MJ) values ready for UI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedHealth {
    pub hull_current: f32,
    pub hull_max: f32,
    pub shield_current: f32,
    pub shield_max: f32,
}

impl ResolvedHealth {
    pub fn hull_fraction(&self) -> Option<f32> {
        (self.hull_max > 0.0).then(|| (self.hull_current / self.hull_max).clamp(0.0, 1.0))
    }

    pub fn shield_fraction(&self) -> Option<f32> {
        (self.shield_max > 0.0).then(|| (self.shield_current / self.shield_max).clamp(0.0, 1.0))
    }
}

/// One stacked ware currently held in a ship's cargo bay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoItem {
    pub ware_id: String,
    pub amount: u64,
}

/// Raw ship storage & cargo snapshot parsed from `<component class="storage">`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShipCargo {
    /// Lowercase storage module macro names installed on the ship.
    pub storage_macros: Vec<String>,
    /// Live ware stacks held in cargo (`amount > 0`).
    pub items: Vec<CargoItem>,
}

impl ShipCargo {
    pub fn is_empty(&self) -> bool {
        self.storage_macros.is_empty() && self.items.is_empty()
    }
}

/// One ware stack resolved against `Universe::ware_volumes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCargoItem {
    pub ware_id: String,
    pub amount: u64,
    pub unit_volume: u64,
    pub total_volume: u64,
}

/// Transport storage class of a ship's cargo bay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StorageClass {
    Universal,
    Container,
    Solid,
    Liquid,
}

impl StorageClass {
    pub fn label(self) -> &'static str {
        match self {
            Self::Universal => "Universal",
            Self::Container => "Container",
            Self::Solid => "Solid",
            Self::Liquid => "Liquid",
        }
    }
}

/// Resolved ship cargo capacity (`m³`), storage tags, and sorted items ready for UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedShipCargo {
    pub used_volume: u64,
    pub max_volume: u64,
    /// Structured storage classes (e.g. `[StorageClass::Container]`, `[StorageClass::Universal]`).
    pub storage_classes: Vec<StorageClass>,
    /// Human-readable storage classes (e.g. `["Container"]`, `["Solid"]`, `["Universal"]`).
    pub storage_labels: Vec<String>,
    pub items: Vec<ResolvedCargoItem>,
}

impl ResolvedShipCargo {
    pub fn fill_fraction(&self) -> Option<f32> {
        (self.max_volume > 0)
            .then(|| (self.used_volume as f32 / self.max_volume as f32).clamp(0.0, 1.0))
    }
}

/// Resolved salvageable scrap yield for one scrap ware type on a wreck
/// (e.g. `rawscrap` or `rawkhaakscrap`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WreckScrapEntry {
    pub ware_id: String,
    pub amount: u64,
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
    /// Live hull & shield state per ship/station (absent for undamaged shieldless
    /// ships, which resolve 100% hull directly from `Universe::macro_hull_max`).
    pub health_states: HashMap<EntityId, EntityHealthState>,
    /// Live storage macros & cargo stacks per ship.
    pub ship_cargo: HashMap<EntityId, ShipCargo>,
    /// Live vault state per Data Vault / Erlking Vault / Timelines Vault.
    pub vault_states: HashMap<EntityId, VaultState>,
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
            health_states: HashMap::new(),
            ship_cargo: HashMap::new(),
            vault_states: HashMap::new(),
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

    pub fn ship_cargo_of(&self, id: EntityId) -> Option<&ShipCargo> {
        self.ship_cargo.get(&id)
    }

    pub fn vault_state_of(&self, id: EntityId) -> Option<&VaultState> {
        self.vault_states.get(&id)
    }

    /// Resolve current and maximum hull (HP) & shield (MJ) for a live ship or
    /// station against `universe`'s macro statistics (`macro_hull_max`,
    /// `macro_shield_max`). Returns `None` when neither hull nor shield capacity
    /// can be determined and the entity is not a wreck.
    pub fn resolve_health(&self, id: EntityId, universe: &Universe) -> Option<ResolvedHealth> {
        let kind = self.kinds.get(&id)?;
        if kind.is_vault() {
            return None;
        }
        let is_wreck = self.wreck_entities.contains(&id);
        let state = self.health_states.get(&id);

        if matches!(kind, LiveObjectKind::Station) {
            let mut hull_max = 0.0_f32;
            let mut hull_cur = 0.0_f32;
            let mut shield_max = 0.0_f32;
            let mut shield_cur = 0.0_f32;

            if let Some(st) = state {
                for m in &st.station_modules {
                    let mod_hull_max = universe
                        .macro_hull_max
                        .get(&m.macro_name)
                        .copied()
                        .unwrap_or(0.0);
                    if mod_hull_max > 0.0 {
                        hull_max += mod_hull_max;
                        let cur = if is_wreck {
                            0.0
                        } else {
                            m.hull_value
                                .unwrap_or(mod_hull_max)
                                .clamp(0.0, mod_hull_max)
                        };
                        hull_cur += cur;
                    }

                    let mut mod_shield_max = 0.0_f32;
                    for sm in &m.shield_macros {
                        if let Some(&smax) = universe.macro_shield_max.get(sm)
                            && smax > 0.0
                        {
                            mod_shield_max += smax;
                        }
                    }
                    if mod_shield_max > 0.0 {
                        shield_max += mod_shield_max;
                        let cur = if is_wreck {
                            0.0
                        } else if m.shield_groups_total == 0 || m.shield_groups_explicit == 0 {
                            mod_shield_max
                        } else {
                            let full_groups = m
                                .shield_groups_total
                                .saturating_sub(m.shield_groups_explicit);
                            let full_share = mod_shield_max
                                * (full_groups as f32 / m.shield_groups_total as f32);
                            (m.shield_explicit_sum + full_share).clamp(0.0, mod_shield_max)
                        };
                        shield_cur += cur;
                    }
                }
            }

            // Fallback: if a station had no parsed module list yet (e.g. simple
            // test fixture or non-modular station), check its base macro hull.
            if hull_max <= 0.0
                && let Some(mac) = self.names.get(&id)
                && let Some(&base_max) = universe.macro_hull_max.get(&mac.to_lowercase())
                && base_max > 0.0
            {
                hull_max = base_max;
                hull_cur = if is_wreck {
                    0.0
                } else {
                    state
                        .and_then(|s| s.hull_value)
                        .unwrap_or(base_max)
                        .clamp(0.0, base_max)
                };
            }

            if hull_max <= 0.0 && shield_max <= 0.0 && !is_wreck {
                return None;
            }
            return Some(ResolvedHealth {
                hull_current: hull_cur,
                hull_max,
                shield_current: shield_cur,
                shield_max,
            });
        }

        if matches!(kind, LiveObjectKind::Satellite) {
            let macro_lc = self.names.get(&id).map(|s| s.to_lowercase());
            let hull_max = macro_lc
                .as_deref()
                .and_then(|m| universe.macro_hull_max.get(m).copied())
                .unwrap_or(0.0);
            let hull_current = if is_wreck {
                0.0
            } else if let Some(v) = state.and_then(|s| s.hull_value) {
                if hull_max > 0.0 {
                    v.clamp(0.0, hull_max)
                } else {
                    v.max(0.0)
                }
            } else {
                hull_max
            };
            let hull_max = if hull_max <= 0.0 && hull_current > 0.0 {
                hull_current
            } else {
                hull_max
            };
            if hull_max <= 0.0 && !is_wreck {
                return None;
            }
            return Some(ResolvedHealth {
                hull_current,
                hull_max,
                shield_current: 0.0,
                shield_max: 0.0,
            });
        }

        // Ship (XS / S / M / L / XL)
        let macro_lc = self.names.get(&id).map(|s| s.to_lowercase());
        let hull_max = macro_lc
            .as_deref()
            .and_then(|m| universe.macro_hull_max.get(m).copied())
            .unwrap_or(0.0);
        let hull_current = if is_wreck {
            0.0
        } else if let Some(v) = state.and_then(|s| s.hull_value) {
            if hull_max > 0.0 {
                v.clamp(0.0, hull_max)
            } else {
                v.max(0.0)
            }
        } else {
            hull_max
        };
        let hull_max = if hull_max <= 0.0 && hull_current > 0.0 {
            hull_current
        } else {
            hull_max
        };

        let mut base_shield_max = 0.0_f32;
        if let Some(st) = state {
            for sm in &st.ship_shield_macros {
                if let Some(&smax) = universe.macro_shield_max.get(sm)
                    && smax > 0.0
                {
                    base_shield_max += smax;
                }
            }
        }
        let mult = state
            .map(|s| {
                if s.shield_capacity_mult.is_finite() && s.shield_capacity_mult > 0.0 {
                    s.shield_capacity_mult
                } else {
                    1.0
                }
            })
            .unwrap_or(1.0);
        let mut shield_max = base_shield_max * mult;
        let shield_current = if is_wreck {
            0.0
        } else if let Some(v) = state.and_then(|s| s.shield_value) {
            let v = v.max(0.0);
            if shield_max > 0.0 {
                // Modded shields or slight rounding can make `v` slightly exceed
                // unmodded base; clamp cleanly to `max(shield_max, v)` only if
                // within tolerance, otherwise cap at `shield_max`.
                if v > shield_max && mult == 1.0 {
                    shield_max = v;
                }
                v.clamp(0.0, shield_max)
            } else {
                shield_max = v;
                v
            }
        } else {
            shield_max
        };

        if hull_max <= 0.0 && shield_max <= 0.0 && !is_wreck {
            return None;
        }
        Some(ResolvedHealth {
            hull_current,
            hull_max,
            shield_current,
            shield_max,
        })
    }

    /// Resolve a ship's cargo bay capacity (`m³`), storage classes, and items
    /// against `universe`'s storage macros and ware volumes.
    pub fn resolve_ship_cargo(
        &self,
        id: EntityId,
        universe: &Universe,
    ) -> Option<ResolvedShipCargo> {
        let kind = self.kinds.get(&id)?;
        if !kind.is_ship() {
            return None;
        }
        let cargo = self.ship_cargo.get(&id)?;
        if cargo.is_empty() {
            return None;
        }

        let mut max_volume: u64 = 0;
        let mut has_container = false;
        let mut has_solid = false;
        let mut has_liquid = false;
        for sm in &cargo.storage_macros {
            if let Some(spec) = universe.macro_storage.get(sm) {
                max_volume = max_volume.saturating_add(spec.max_volume);
                for tok in spec.tags.split_whitespace() {
                    if tok.eq_ignore_ascii_case("container") {
                        has_container = true;
                    } else if tok.eq_ignore_ascii_case("solid") {
                        has_solid = true;
                    } else if tok.eq_ignore_ascii_case("liquid") {
                        has_liquid = true;
                    }
                }
            }
        }

        let storage_classes = if has_container && has_solid && has_liquid {
            vec![StorageClass::Universal]
        } else {
            let mut classes = Vec::new();
            if has_container {
                classes.push(StorageClass::Container);
            }
            if has_solid {
                classes.push(StorageClass::Solid);
            }
            if has_liquid {
                classes.push(StorageClass::Liquid);
            }
            classes
        };
        let storage_labels = storage_classes
            .iter()
            .map(|c| c.label().to_string())
            .collect();

        let mut used_volume: u64 = 0;
        let mut items: Vec<ResolvedCargoItem> = Vec::with_capacity(cargo.items.len());
        for it in &cargo.items {
            if it.amount == 0 {
                continue;
            }
            let unit_volume = universe.ware_volumes.get(&it.ware_id).copied().unwrap_or(1);
            let total_volume = it.amount.saturating_mul(unit_volume);
            used_volume = used_volume.saturating_add(total_volume);
            items.push(ResolvedCargoItem {
                ware_id: it.ware_id.clone(),
                amount: it.amount,
                unit_volume,
                total_volume,
            });
        }

        if max_volume == 0 && items.is_empty() {
            return None;
        }

        Some(ResolvedShipCargo {
            used_volume,
            max_volume,
            storage_classes,
            storage_labels,
            items,
        })
    }

    /// Estimate the salvageable scrap yield (e.g. `rawscrap` or `rawkhaakscrap`)
    /// contained in a wrecked ship or station using X4's `wares.xml` build
    /// resources and `parameters.xml` `<scrap><hull .../>` rules.
    ///
    /// Returns an empty vector for non-wreck entities.
    pub fn resolve_wreck_scrap(&self, id: EntityId, universe: &Universe) -> Vec<WreckScrapEntry> {
        if !self.wreck_entities.contains(&id) {
            return Vec::new();
        }
        let Some(kind) = self.kinds.get(&id) else {
            return Vec::new();
        };

        let mut totals_by_ware: HashMap<String, f64> = HashMap::new();
        let mut add_macro = |macro_lc: &str| {
            let scrap_ware = universe
                .macro_scrap_ware
                .get(macro_lc)
                .map(String::as_str)
                .unwrap_or("rawscrap");
            let scrap_avg = universe
                .ware_prices
                .get(scrap_ware)
                .map(|wp| wp.average)
                .unwrap_or(0);
            if scrap_avg == 0 {
                return;
            }

            let raw_amount = if let Some(&build_cr) = universe.macro_build_value_cr.get(macro_lc)
                && build_cr > 0
            {
                build_cr as f64 / scrap_avg as f64
            } else if let Some(&factor) = universe.scrap_hull_factors.get(scrap_ware)
                && factor > 0.0
                && let Some(&hull_max) = universe.macro_hull_max.get(macro_lc)
                && hull_max > 0.0
            {
                // `parameters.xml` hull factor is in centi-credits per HP; divide by
                // `scrap_avg * 100` (centi-credits per unit) to obtain ware units.
                (hull_max as f64 * factor as f64) / (scrap_avg as f64 * 100.0)
            } else {
                0.0
            };

            if raw_amount > 0.0 {
                *totals_by_ware.entry(scrap_ware.to_string()).or_insert(0.0) += raw_amount;
            }
        };

        if matches!(kind, LiveObjectKind::Station) {
            let mut counted_modules = false;
            if let Some(hs) = self.health_states.get(&id)
                && !hs.station_modules.is_empty()
            {
                counted_modules = true;
                for m in &hs.station_modules {
                    add_macro(&m.macro_name);
                    for sm in &m.shield_macros {
                        add_macro(sm);
                    }
                }
            }
            if !counted_modules {
                let mods = self.station_modules_of(id);
                if !mods.is_empty() {
                    counted_modules = true;
                    for m in mods {
                        add_macro(&m.macro_name);
                    }
                }
            }
            if !counted_modules && let Some(mac) = self.names.get(&id) {
                add_macro(&mac.to_lowercase());
            }
        } else if kind.is_ship() {
            if let Some(mac) = self.names.get(&id) {
                add_macro(&mac.to_lowercase());
            }
            for eq in self.ship_modules_of(id) {
                add_macro(&eq.macro_name);
            }
        }

        let mut out: Vec<WreckScrapEntry> = totals_by_ware
            .into_iter()
            .filter_map(|(ware_id, raw)| {
                let amount = raw.round() as u64;
                (amount > 0).then_some(WreckScrapEntry { ware_id, amount })
            })
            .collect();
        out.sort_by(|a, b| {
            b.amount
                .cmp(&a.amount)
                .then_with(|| a.ware_id.cmp(&b.ware_id))
        });
        out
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

    #[test]
    fn resolve_health_covers_ships_stations_wrecks_and_shield_mods() {
        let mut u = Universe::default();
        u.macro_hull_max.insert("ship_m_corvette".into(), 10_000.0);
        u.macro_hull_max.insert("prod_hullparts".into(), 200_000.0);
        u.macro_hull_max.insert("defence_disc".into(), 100_000.0);
        u.macro_shield_max.insert("shield_m_mk2".into(), 5_000.0);
        u.macro_shield_max.insert("shield_l_mk1".into(), 50_000.0);

        let mut w = World::new();
        // 1. Undamaged ship with no health_states entry -> 100% hull, 0 shield
        w.insert_entity(
            1,
            "ship_m_corvette".into(),
            LiveObjectKind::ShipMedium,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            None,
        );
        let h1 = w.resolve_health(1, &u).unwrap();
        assert_eq!(h1.hull_current, 10_000.0);
        assert_eq!(h1.hull_max, 10_000.0);
        assert_eq!(h1.hull_fraction(), Some(1.0));
        assert_eq!(h1.shield_fraction(), None);

        // 2. Damaged ship with 2x M shields + 1.1x capacity mod and partial shield
        w.insert_entity(
            2,
            "ship_m_corvette".into(),
            LiveObjectKind::ShipMedium,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            None,
        );
        w.health_states.insert(
            2,
            EntityHealthState {
                hull_value: Some(4_500.0),
                shield_value: Some(5_500.0),
                shield_capacity_mult: 1.1,
                ship_shield_macros: vec!["shield_m_mk2".into(), "shield_m_mk2".into()],
                station_modules: Vec::new(),
            },
        );
        let h2 = w.resolve_health(2, &u).unwrap();
        assert!((h2.hull_fraction().unwrap() - 0.45).abs() < 1e-5);
        assert!((h2.shield_max - 11_000.0).abs() < 1e-3);
        assert!((h2.shield_fraction().unwrap() - 0.5).abs() < 1e-5);

        // 3. Station with 1 undamaged prod module + 1 damaged defence module with 2/4 full shield groups
        w.insert_entity(
            3,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            None,
        );
        w.health_states.insert(
            3,
            EntityHealthState {
                station_modules: vec![
                    StationModuleHealth {
                        macro_name: "prod_hullparts".into(),
                        hull_value: None,
                        shield_macros: Vec::new(),
                        shield_groups_total: 0,
                        shield_groups_explicit: 0,
                        shield_explicit_sum: 0.0,
                    },
                    StationModuleHealth {
                        macro_name: "defence_disc".into(),
                        hull_value: Some(40_000.0),
                        shield_macros: vec!["shield_l_mk1".into(), "shield_l_mk1".into()],
                        shield_groups_total: 4,
                        shield_groups_explicit: 2,
                        shield_explicit_sum: 10_000.0,
                    },
                ],
                ..Default::default()
            },
        );
        let h3 = w.resolve_health(3, &u).unwrap();
        assert_eq!(h3.hull_max, 300_000.0);
        assert_eq!(h3.hull_current, 240_000.0);
        assert!((h3.hull_fraction().unwrap() - 0.8).abs() < 1e-5);
        assert_eq!(h3.shield_max, 100_000.0);
        // 2 full groups out of 4 = 50,000 + 10,000 explicit = 60,000 / 100,000 = 60%
        assert!((h3.shield_current - 60_000.0).abs() < 1e-3);
        assert!((h3.shield_fraction().unwrap() - 0.6).abs() < 1e-5);

        // 4. Wreck reports 0 hull & 0 shield
        w.wreck_entities.insert(2);
        let hw = w.resolve_health(2, &u).unwrap();
        assert_eq!(hw.hull_current, 0.0);
        assert_eq!(hw.shield_current, 0.0);
    }

    #[test]
    fn resolve_ship_cargo_computes_volume_and_storage_labels() {
        use crate::universe::StorageSpec;
        let mut u = Universe::default();
        u.macro_storage.insert(
            "storage_m_trans".into(),
            StorageSpec {
                max_volume: 8_200,
                tags: "container".into(),
            },
        );
        u.ware_volumes.insert("hullparts".into(), 12);
        u.ware_volumes.insert("energycells".into(), 1);

        let mut w = World::new();
        w.insert_entity(
            10,
            "ship_m_trans".into(),
            LiveObjectKind::ShipMedium,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            None,
        );
        w.ship_cargo.insert(
            10,
            ShipCargo {
                storage_macros: vec!["storage_m_trans".into()],
                items: vec![
                    CargoItem {
                        ware_id: "hullparts".into(),
                        amount: 300,
                    },
                    CargoItem {
                        ware_id: "energycells".into(),
                        amount: 500,
                    },
                ],
            },
        );
        let cargo = w.resolve_ship_cargo(10, &u).unwrap();
        assert_eq!(cargo.max_volume, 8_200);
        assert_eq!(cargo.used_volume, 4_100);
        assert!((cargo.fill_fraction().unwrap() - 0.5).abs() < 1e-5);
        assert_eq!(cargo.storage_classes, vec![StorageClass::Container]);
        assert_eq!(cargo.storage_labels, vec!["Container".to_string()]);
        assert_eq!(cargo.items.len(), 2);
        assert_eq!(cargo.items[0].total_volume, 3_600);

        // Universal (container + solid + liquid) collapses to StorageClass::Universal.
        u.macro_storage.insert(
            "storage_uni".into(),
            StorageSpec {
                max_volume: 1_000,
                tags: "container solid liquid".into(),
            },
        );
        w.insert_entity(
            11,
            "ship_uni".into(),
            LiveObjectKind::ShipLarge,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            None,
        );
        w.ship_cargo.insert(
            11,
            ShipCargo {
                storage_macros: vec!["storage_uni".into()],
                items: vec![],
            },
        );
        let uni_cargo = w.resolve_ship_cargo(11, &u).unwrap();
        assert_eq!(uni_cargo.storage_classes, vec![StorageClass::Universal]);
        assert_eq!(uni_cargo.storage_labels, vec!["Universal".to_string()]);
        assert_eq!(StorageClass::Solid.label(), "Solid");
        assert_eq!(StorageClass::Liquid.label(), "Liquid");
    }

    #[test]
    fn resolve_wreck_scrap_computes_standard_khaak_and_station_wrecks() {
        let mut u = Universe::default();
        u.ware_prices.insert(
            "rawscrap".into(),
            WarePrice {
                min: 153,
                average: 180,
                max: 207,
            },
        );
        u.ware_prices.insert(
            "rawkhaakscrap".into(),
            WarePrice {
                min: 30,
                average: 40,
                max: 50,
            },
        );
        u.macro_build_value_cr
            .insert("ship_xen_xl_destroyer_01_a_macro".into(), 364_800);
        u.macro_build_value_cr
            .insert("engine_xen_xl_allround_01_mk1_macro".into(), 98_180);
        u.macro_hull_max
            .insert("ship_kha_m_fighter_01_a_macro".into(), 4_000.0);
        u.macro_scrap_ware.insert(
            "ship_kha_m_fighter_01_a_macro".into(),
            "rawkhaakscrap".into(),
        );
        u.scrap_hull_factors.insert("rawkhaakscrap".into(), 500.0);

        let mut w = World::new();
        // 1. Live ship (not a wreck) -> empty
        w.insert_entity(
            1,
            "ship_xen_xl_destroyer_01_a_macro".into(),
            LiveObjectKind::ShipExtraLarge,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            None,
        );
        assert!(w.resolve_wreck_scrap(1, &u).is_empty());

        // 2. Wrecked Xenon K with 1 engine -> (364_800 + 98_180) / 180 = 2,572.1 -> 2,572
        w.wreck_entities.insert(1);
        w.ship_modules.insert(
            1,
            vec![ShipModuleAttachment {
                parent_connection: "con_engine_01".into(),
                macro_name: "engine_xen_xl_allround_01_mk1_macro".into(),
                child_connection: "engineconnection01".into(),
            }],
        );
        assert_eq!(
            w.resolve_wreck_scrap(1, &u),
            vec![WreckScrapEntry {
                ware_id: "rawscrap".into(),
                amount: 2_572,
            }]
        );

        // 3. Wrecked Kha'ak fighter -> 4_000 * 500 / (40 * 100) = 500 rawkhaakscrap
        w.insert_entity(
            2,
            "ship_kha_m_fighter_01_a_macro".into(),
            LiveObjectKind::ShipMedium,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            None,
        );
        w.wreck_entities.insert(2);
        assert_eq!(
            w.resolve_wreck_scrap(2, &u),
            vec![WreckScrapEntry {
                ware_id: "rawkhaakscrap".into(),
                amount: 500,
            }]
        );
    }

    #[test]
    fn vault_kind_helpers_and_guards_exclude_health_cargo_and_scrap() {
        assert!(LiveObjectKind::ShipExtraSmall.is_ship());
        assert!(LiveObjectKind::ShipSmall.is_ship());
        assert!(LiveObjectKind::ShipMedium.is_ship());
        assert!(LiveObjectKind::ShipLarge.is_ship());
        assert!(LiveObjectKind::ShipExtraLarge.is_ship());
        assert!(!LiveObjectKind::Station.is_ship());
        assert!(!LiveObjectKind::Vault.is_ship());

        assert!(LiveObjectKind::Vault.is_vault());
        assert!(!LiveObjectKind::Station.is_vault());
        assert!(!LiveObjectKind::ShipSmall.is_vault());

        assert_eq!(VaultKind::DataVault.label(), "Data Vault");
        assert_eq!(VaultKind::ErlkingVault.label(), "Erlking Vault");
        assert_eq!(VaultKind::TimelinesVault.label(), "Timelines Vault");

        let mut u = Universe::default();
        u.macro_hull_max
            .insert("landmarks_vault_01_macro".into(), 999_999.0);
        u.macro_build_value_cr
            .insert("landmarks_vault_01_macro".into(), 500_000);
        u.ware_prices.insert(
            "rawscrap".into(),
            WarePrice {
                min: 153,
                average: 180,
                max: 207,
            },
        );
        u.macro_storage.insert(
            "storage_fake".into(),
            crate::universe::StorageSpec {
                max_volume: 1000,
                tags: "container".into(),
            },
        );

        let mut w = World::with_capacity(4);
        w.insert_entity(
            77,
            "landmarks_vault_01_macro".into(),
            LiveObjectKind::Vault,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            Some("KHM-143".into()),
        );
        let vs = VaultState {
            kind: VaultKind::DataVault,
            is_opened: false,
            has_unlocked_tag: false,
            known_to_player: true,
            remaining_pickups: 2,
            has_data_leak: true,
            blueprint_ids: vec![],
        };
        w.vault_states.insert(77, vs.clone());
        w.ship_cargo.insert(
            77,
            ShipCargo {
                storage_macros: vec!["storage_fake".into()],
                items: vec![CargoItem {
                    ware_id: "energycells".into(),
                    amount: 10,
                }],
            },
        );
        w.wreck_entities.insert(77);

        assert_eq!(w.vault_state_of(77), Some(&vs));
        assert_eq!(w.vault_state_of(999), None);
        assert!(w.resolve_health(77, &u).is_none());
        assert!(w.resolve_ship_cargo(77, &u).is_none());
        assert!(w.resolve_wreck_scrap(77, &u).is_empty());
    }

    #[test]
    fn satellite_kind_helpers_hull_only_health_and_exclusions() {
        assert!(LiveObjectKind::Satellite.is_satellite());
        assert!(!LiveObjectKind::Satellite.is_ship());
        assert!(!LiveObjectKind::Satellite.is_vault());
        assert!(!LiveObjectKind::Station.is_satellite());
        assert!(!LiveObjectKind::ShipSmall.is_satellite());
        assert!(!LiveObjectKind::Vault.is_satellite());

        let mut u = Universe::default();
        u.macro_hull_max
            .insert("eq_arg_satellite_01_macro".into(), 100.0);
        u.macro_hull_max
            .insert("eq_arg_satellite_02_macro".into(), 200.0);
        u.macro_shield_max
            .insert("shield_arg_s_standard_01_mk1_macro".into(), 1500.0);
        u.macro_build_value_cr
            .insert("eq_arg_satellite_01_macro".into(), 50_000);
        u.ware_prices.insert(
            "rawscrap".into(),
            WarePrice {
                min: 153,
                average: 180,
                max: 207,
            },
        );
        u.macro_storage.insert(
            "storage_fake".into(),
            crate::universe::StorageSpec {
                max_volume: 1000,
                tags: "container".into(),
            },
        );

        let mut w = World::with_capacity(8);
        // 1. Undamaged satellite with known hull max -> 100% hull, 0 shield.
        w.insert_entity(
            80,
            "eq_arg_satellite_01_macro".into(),
            LiveObjectKind::Satellite,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            Some("TYW-579".into()),
        );
        let h_undamaged = w
            .resolve_health(80, &u)
            .expect("undamaged satellite health");
        assert_eq!(h_undamaged.hull_current, 100.0);
        assert_eq!(h_undamaged.hull_max, 100.0);
        assert_eq!(h_undamaged.shield_current, 0.0);
        assert_eq!(h_undamaged.shield_max, 0.0);

        // 2. Damaged satellite (even with bogus shield fields in health_state) -> hull-only.
        w.insert_entity(
            81,
            "eq_arg_satellite_02_macro".into(),
            LiveObjectKind::Satellite,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            Some("ADV-001".into()),
        );
        w.health_states.insert(
            81,
            EntityHealthState {
                hull_value: Some(75.0),
                shield_value: Some(500.0),
                shield_capacity_mult: 2.0,
                ship_shield_macros: vec!["shield_arg_s_standard_01_mk1_macro".into()],
                station_modules: vec![],
            },
        );
        let h_damaged = w.resolve_health(81, &u).expect("damaged satellite health");
        assert_eq!(h_damaged.hull_current, 75.0);
        assert_eq!(h_damaged.hull_max, 200.0);
        assert_eq!(h_damaged.shield_current, 0.0);
        assert_eq!(h_damaged.shield_max, 0.0);

        // 3. Undamaged satellite with unknown hull max -> None.
        w.insert_entity(
            82,
            "mod_unknown_satellite_macro".into(),
            LiveObjectKind::Satellite,
            None,
            Vec3::ZERO,
            sector_a(),
            None,
            None,
        );
        assert!(w.resolve_health(82, &u).is_none());

        // 4. Satellite excluded from ship cargo and wreck scrap.
        w.ship_cargo.insert(
            80,
            ShipCargo {
                storage_macros: vec!["storage_fake".into()],
                items: vec![CargoItem {
                    ware_id: "energycells".into(),
                    amount: 5,
                }],
            },
        );
        w.wreck_entities.insert(80);
        let h_wreck = w.resolve_health(80, &u).expect("wrecked satellite health");
        assert_eq!(h_wreck.hull_current, 0.0);
        assert_eq!(h_wreck.hull_max, 100.0);
        assert_eq!(h_wreck.shield_current, 0.0);
        assert_eq!(h_wreck.shield_max, 0.0);
        assert!(w.resolve_ship_cargo(80, &u).is_none());
        assert!(w.resolve_wreck_scrap(80, &u).is_empty());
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

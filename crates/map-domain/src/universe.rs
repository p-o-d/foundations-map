use crate::ids::{ClusterId, FactionId, ObjectId, SectorId};
use crate::objects::{StaticObject, StaticObjectKind};
use crate::world::{EntityId, LiveGateRecord, LiveGateState};
use glam::{Vec2, Vec3};
use std::collections::{HashMap, HashSet};

/// Reserved `ObjectId` range for dynamic MD-created gates injected from saves
/// so they never collide with static galaxy objects and can be stripped cleanly
/// on save reload.
const DYNAMIC_GATE_OBJECT_ID_BASE: u32 = 0x8000_0000;
const DYNAMIC_GATE_KEY_PREFIX: &str = "__dyn_gate_";
const DYNAMIC_GATE_NEW_CONN_PREFIX: &str = "__dyn_gate_new_";
const DYNAMIC_GATE_REF_CONN_PREFIX: &str = "__dyn_gate_ref_";

#[derive(Debug, Clone)]
pub struct FactionMeta {
    pub display_name: String,
    /// Abbreviated faction name (e.g. "ARG" for Argon), from `factions.xml`
    /// `shortname=`. Prefixes generated object names in-game ("ARG Solar Power
    /// Plant I"). Empty when the faction has no shortname.
    pub short_name: String,
    pub color: [u8; 4],
}

/// Ware-group naming priority and complex name from `libraries/waregroups.xml`
/// (e.g. `hightech`: priority 11, factory_name `"High Tech Factory"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WareGroupMeta {
    pub priority: u32,
    pub factory_name: String,
}

/// Reference price band for a ware from `libraries/wares.xml`
/// (`<price min="..." average="..." max="..."/>`), in whole credits (Cr).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WarePrice {
    pub min: u64,
    pub average: u64,
    pub max: u64,
}

/// Ship or station storage module capacity specification from a storage macro's
/// `<properties><cargo max="..." tags="..."/></properties>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageSpec {
    /// Maximum storage volume in cubic metres (`m³`).
    pub max_volume: u64,
    /// Raw space-separated X4 transport tags (e.g. `"container"`, `"solid"`,
    /// `"liquid"`, or `"container liquid solid"`).
    pub tags: String,
}

/// Authoritative ship/deployable role classification derived from X4 macro XML
/// (`<ship type="..."/>` with fallback to `<purpose primary="..."/>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShipRole {
    Combat,
    NonCombat,
    Drone,
    LaserTower,
}

/// Authoritative endpoint metadata for a jumpgate `Connection`, linking two
/// `(SectorId, gate_connection_name_lowercase)` endpoints to their entry in
/// `Universe.connections`. Lets savegame gate-state deltas update connection
/// active flags deterministically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateConnectionLink {
    pub from: SectorId,
    pub from_gate: String,
    pub to: SectorId,
    pub to_gate: String,
    pub connection_index: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GateType {
    Standard,
    Superhighway,
}

#[derive(Debug, Clone)]
pub struct Connection {
    pub from: SectorId,
    pub to: SectorId,
    pub gate_type: GateType,
    /// Whether this route is currently active/traversable. Superhighways are
    /// always active; jumpgates are active iff both endpoint gates are active
    /// (combining static `zones.xml`/`galaxy.xml` defaults with live save deltas).
    pub active: bool,
}

#[derive(Debug, Clone)]
pub struct Sector {
    pub id: SectorId,
    pub name: String,
    pub faction: Option<FactionId>,
    /// Projected from X4 galaxy 3D coords: galaxy x/z → map x/y, y discarded.
    /// This is the *cluster center* — per-sector layout offset is applied by the
    /// renderer in pixel space so it scales with `hex_r` rather than zoom.
    pub map_position: Vec2,
    pub static_objects: Vec<StaticObject>,
    pub cluster_id: Option<ClusterId>,
    pub index_in_cluster: u32,
    pub cluster_sector_count: u32,
}

#[derive(Debug, Clone)]
pub struct Cluster {
    pub id: ClusterId,
    pub name: String,
    /// Cluster center in map space (same units as Sector.map_position).
    pub map_position: Vec2,
    /// Encompassing radius in map units — covers all sectors in this cluster plus a margin.
    pub radius: f32,
}

#[derive(Debug, Clone, Default)]
pub struct Universe {
    pub sectors: Vec<Sector>,
    pub clusters: Vec<Cluster>,
    pub connections: Vec<Connection>,
    /// Lowercase sector macro → SectorId, for resolving save-file references.
    pub sector_macros: std::collections::HashMap<String, SectorId>,
    /// Lowercase X4 faction id (e.g. "argon") → FactionId. Built at static load.
    pub faction_strings: std::collections::HashMap<String, FactionId>,
    /// FactionId → resolved display name + game palette colour.
    pub faction_table: std::collections::HashMap<FactionId, FactionMeta>,
    /// Lowercase ware id (e.g. "energycells") → display name (e.g. "Energy Cells").
    /// Built once at galaxy load from `libraries/wares.xml`. Empty if parse failed.
    pub ware_names: std::collections::HashMap<String, String>,
    /// Lowercase ware id (e.g. "energycells") → reference price band (whole Cr)
    /// from `libraries/wares.xml` `<price min="..." average="..." max="..."/>`.
    pub ware_prices: HashMap<String, WarePrice>,
    /// Lowercase ware id (e.g. "hullparts") → unit cargo volume in `m³` from
    /// `libraries/wares.xml` `volume="..."`.
    pub ware_volumes: HashMap<String, u64>,
    /// Lowercase ship / station-module macro name → maximum hull HP from
    /// `<properties><hull max="..."/></properties>`.
    pub macro_hull_max: HashMap<String, f32>,
    /// Lowercase shield generator macro name → maximum shield capacity (MJ)
    /// from `<properties><recharge max="..."/></properties>`.
    pub macro_shield_max: HashMap<String, f32>,
    /// Lowercase storage module macro name → cargo capacity (`m³`) and
    /// transport tags from `<properties><cargo max="..." tags="..."/></properties>`.
    pub macro_storage: HashMap<String, StorageSpec>,
    /// Lowercase ship / equipment / station-module macro name → build-resource
    /// value in whole credits (Cr), computed from `libraries/wares.xml`
    /// `<production>` primary wares × `ware_prices[ware].average`. Used to
    /// compute salvageable scrap yields on wrecks.
    pub macro_build_value_cr: HashMap<String, u64>,
    /// Lowercase macro name → custom scrap ware ID (e.g. `"rawkhaakscrap"`)
    /// from `<properties><hull scrapware="..."/>`. Macros absent from this map
    /// yield standard `"rawscrap"`.
    pub macro_scrap_ware: HashMap<String, String>,
    /// Lowercase scrap ware ID → hull-to-scrap factor from
    /// `libraries/parameters.xml` `<scrap><hull ware="..." factor="..."/>`
    /// (used when a destructible has no `<production>` build resources, e.g. Kha'ak).
    pub scrap_hull_factors: HashMap<String, f32>,
    /// Lowercase ware id → station/factory display name from `wares.xml`
    /// `factoryname=` (e.g. "energycells" → "Solar Power Plant"). This is the
    /// name the game shows for an NPC factory producing that ware, distinct from
    /// the ware name itself. Empty if absent.
    pub ware_factory_names: std::collections::HashMap<String, String>,
    /// Lowercase production-module macro → the ware it produces (e.g.
    /// "prod_gen_energycells_macro" → "energycells"), from each module macro's
    /// `<production wares="..."/>`. Lets a station resolve its factory name via
    /// [`ware_factory_names`].
    pub prod_module_wares: std::collections::HashMap<String, String>,
    /// Lowercase job id (e.g. "argon_construction_vessel_xl_focused") → resolved
    /// job display name (e.g. "Builder Ship"), from `libraries/jobs.xml`
    /// `<job name="{p,t}"/>`. NPC ships are prefixed in-game with their job name.
    pub job_names: std::collections::HashMap<String, String>,
    /// Full translation table: (page_id, text_id) -> display string. Populated at
    /// galaxy load from `t/0001-l<locale>.xml`. Consumed by the entity-label
    /// resolver and the ware-name lookup.
    pub translations: std::collections::HashMap<(u32, u32), String>,
    /// Locale IDs the installed game ships (parsed from `t/0001-l*.xml` filenames).
    /// Drives the top-bar language dropdown.
    pub available_locales: Vec<u32>,
    /// Locale ID this Universe was loaded with (e.g. 44 for English).
    pub current_locale: u32,
    /// Lowercase macro name (e.g. "ship_par_l_trans_container_03_a_macro") →
    /// raw `<identification name=...>` ref from the macro definition file
    /// (e.g. "{20101,30804}"). Resolved at display time via translations.
    /// Used as a fallback when a save entity carries no per-instance name=.
    pub macro_identifications: std::collections::HashMap<String, String>,
    /// Lowercase ship/deployable macro name → authoritative [`ShipRole`] from
    /// macro XML (`<ship type="..."/>` / `<purpose primary="..."/>`).
    pub macro_ship_roles: HashMap<String, ShipRole>,
    /// Lowercase zone macro → sector-relative position in metres. Object/gate
    /// offsets in zones.xml and the save are zone-relative; adding the zone's
    /// position here yields the true sector-relative position. Used by the save
    /// parser to place live ships/stations consistently with static gates.
    pub zone_positions: std::collections::HashMap<String, (f32, f32, f32)>,
    /// Per-sector mineable resource areas, parsed from mapdefaults
    /// `<resourceareas>`. Drives the "Resources" map filter. Empty/missing for
    /// sectors with no yields.
    pub sector_resources:
        std::collections::HashMap<SectorId, Vec<crate::resources::SectorResource>>,
    /// Lowercase ware group id (e.g. "hightech") → priority + complex factory name,
    /// parsed from `libraries/waregroups.xml`. Used to name multi-ware complexes
    /// identically to X4 (where higher-priority groups override Energy Cells).
    pub ware_groups: HashMap<String, WareGroupMeta>,
    /// Lowercase ware id (e.g. "microchips") → lowercase ware group id
    /// (e.g. "hightech"), parsed from `libraries/wares.xml` `group=` attribute.
    pub ware_to_group: HashMap<String, String>,
    /// Static default activation per `(SectorId, gate_connection_name_lowercase)`:
    /// `true` iff the gate does not have `<state active="false"/>` in `zones.xml`
    /// AND is linked in `galaxy.xml`. Preserved so save reloads reset cleanly.
    pub static_gate_active: HashMap<(SectorId, String), bool>,
    /// Maps each gate `StaticObject.id` → `(SectorId, gate_connection_name_lowercase)`
    /// so savegame gate-state deltas can toggle `"Status" = "Inactive"` in-place.
    pub gate_object_keys: HashMap<ObjectId, (SectorId, String)>,
    /// Authoritative endpoint links for jumpgate `connections`.
    pub gate_connections: Vec<GateConnectionLink>,
    /// Monotonically incremented whenever connection active states change (e.g.
    /// after applying savegame gate overrides) so 2D route caches invalidate.
    pub route_revision: u64,
    /// Active extension IDs loaded by the VFS for this Universe (in load order).
    pub active_extensions: Vec<String>,
    /// Requested save-patch extension IDs that were not found on disk.
    pub missing_extensions: Vec<String>,
    /// Lowercase galaxy macro loaded for this Universe (e.g. "xu_ep2_universe_macro").
    pub galaxy_macro: String,
    /// Authored per-sector relative `(x, z)` offset inside multi-sector clusters
    /// (in X4 metres, before map scaling). Lets the 2D renderer preserve authored
    /// relative placement instead of alphabetical ordering.
    pub sector_relative_positions: HashMap<SectorId, Vec2>,
}

impl Universe {
    pub fn sector(&self, id: SectorId) -> Option<&Sector> {
        self.sectors.iter().find(|s| s.id == id)
    }

    pub fn connections_for(&self, id: SectorId) -> Vec<&Connection> {
        self.connections
            .iter()
            .filter(|c| c.from == id || c.to == id)
            .collect()
    }

    pub fn neighbour_ids(&self, id: SectorId) -> Vec<SectorId> {
        self.connections_for(id)
            .iter()
            .map(|c| if c.from == id { c.to } else { c.from })
            .collect()
    }

    /// Remove all dynamically injected MD-scripted gates and their appended 2D
    /// connections so reloading a different save restores the exact static map.
    fn clear_dynamic_gates(&mut self) {
        let mut new_conn_indices: Vec<usize> = self
            .gate_connections
            .iter()
            .filter(|l| {
                l.from_gate.starts_with(DYNAMIC_GATE_NEW_CONN_PREFIX)
                    || l.to_gate.starts_with(DYNAMIC_GATE_NEW_CONN_PREFIX)
            })
            .map(|l| l.connection_index)
            .collect();
        new_conn_indices.sort_unstable();
        new_conn_indices.dedup();
        for idx in new_conn_indices.into_iter().rev() {
            if idx < self.connections.len() {
                self.connections.remove(idx);
            }
        }

        self.gate_connections.retain(|l| {
            !l.from_gate.starts_with(DYNAMIC_GATE_KEY_PREFIX)
                && !l.to_gate.starts_with(DYNAMIC_GATE_KEY_PREFIX)
        });
        self.gate_object_keys
            .retain(|id, _| id.0 < DYNAMIC_GATE_OBJECT_ID_BASE);
        for sector in &mut self.sectors {
            sector
                .static_objects
                .retain(|o| o.id.0 < DYNAMIC_GATE_OBJECT_ID_BASE);
        }
    }

    /// Apply live savegame gate-state deltas onto both `Sector.static_objects`
    /// (`("Status", "Inactive")` detail convention) and `Universe.connections`
    /// (`Connection.active`).
    ///
    /// Always starts from `static_gate_active` defaults (and clears any prior
    /// dynamic MD-created gates) so reloading a different save resets cleanly.
    pub fn apply_gate_overrides(&mut self, live_states: &HashMap<(String, String), LiveGateState>) {
        self.clear_dynamic_gates();

        // Reverse map: SectorId -> lowercase sector macro.
        let id_to_macro: HashMap<SectorId, String> = self
            .sector_macros
            .iter()
            .map(|(m, &id)| (id, m.clone()))
            .collect();

        // Compute effective active state for every known gate.
        let mut effective: HashMap<(SectorId, String), bool> =
            HashMap::with_capacity(self.static_gate_active.len());
        for (&(sec_id, ref gate_conn), &static_active) in &self.static_gate_active {
            let active = if let Some(sec_macro) = id_to_macro.get(&sec_id)
                && let Some(live) = live_states.get(&(sec_macro.clone(), gate_conn.clone()))
            {
                let mut a = live.explicit_active.unwrap_or(static_active);
                if !live.has_connected {
                    a = false;
                }
                a
            } else {
                static_active
            };
            effective.insert((sec_id, gate_conn.clone()), active);
        }

        // Update StaticObject.details ("Status" = "Inactive") on every tracked gate.
        for sector in &mut self.sectors {
            for obj in &mut sector.static_objects {
                if obj.kind != StaticObjectKind::Gate {
                    continue;
                }
                let Some(key) = self.gate_object_keys.get(&obj.id) else {
                    continue;
                };
                let is_active = effective.get(key).copied().unwrap_or(true);
                obj.is_inactive = !is_active;
                obj.details
                    .retain(|(k, _)| !k.eq_ignore_ascii_case("Status"));
                if !is_active {
                    obj.details
                        .push(("Status".to_string(), "Inactive".to_string()));
                }
            }
        }

        // Recompute Connection.active for all jumpgate connections: active iff
        // at least one gate pair for that connection has BOTH endpoints active.
        for link in &self.gate_connections {
            if let Some(conn) = self.connections.get_mut(link.connection_index) {
                conn.active = false;
            }
        }
        for link in &self.gate_connections {
            let from_active = effective
                .get(&(link.from, link.from_gate.clone()))
                .copied()
                .unwrap_or(true);
            let to_active = effective
                .get(&(link.to, link.to_gate.clone()))
                .copied()
                .unwrap_or(true);
            if from_active
                && to_active
                && let Some(conn) = self.connections.get_mut(link.connection_index)
            {
                conn.active = true;
            }
        }

        self.route_revision = self.route_revision.wrapping_add(1);
    }

    /// Apply full live savegame gate records (`world.live_gates`):
    /// 1. Resets any previously registered dynamic gates and updates static gate
    ///    activation states from matching records.
    /// 2. Registers runtime MD-created gates that are not part of the static
    ///    galaxy as dynamic `StaticObjectKind::Gate` objects in 3D, and adds
    ///    dynamic 2D `Connection` + `GateConnectionLink` entries whenever two
    ///    live gates point at each other's entity IDs (`connected_id`).
    ///
    /// Calling `apply_live_gates(&[])` (or loading a different save) resets
    /// cleanly back to static defaults.
    pub fn apply_live_gates(&mut self, live_gates: &[LiveGateRecord]) {
        // 1. Partition live gates into static-gate overrides vs dynamic MD gates.
        let mut live_states: HashMap<(String, String), LiveGateState> = HashMap::new();
        let mut matched_static: HashSet<(SectorId, String)> = HashSet::new();
        let mut dynamic_indices: Vec<usize> = Vec::new();
        let mut is_dynamic_id: HashSet<EntityId> = HashSet::new();

        for (idx, g) in live_gates.iter().enumerate() {
            let sec_lc = g.sector_macro.to_lowercase();
            let Some(&sec_id) = self.sector_macros.get(&sec_lc) else {
                continue;
            };
            let conn_lc = g.gate_conn.to_lowercase();
            if !conn_lc.is_empty()
                && self
                    .static_gate_active
                    .contains_key(&(sec_id, conn_lc.clone()))
                && matched_static.insert((sec_id, conn_lc.clone()))
            {
                live_states.insert((sec_lc, conn_lc), g.state);
            } else {
                dynamic_indices.push(idx);
                is_dynamic_id.insert(g.id);
            }
        }

        // Apply static gate overrides & clear any prior dynamic gates.
        self.apply_gate_overrides(&live_states);

        if dynamic_indices.is_empty() {
            return;
        }

        // Index all live gates by EntityId so partners (dynamic or static) resolve.
        let live_by_id: HashMap<EntityId, &LiveGateRecord> =
            live_gates.iter().map(|g| (g.id, g)).collect();
        let sector_id_to_idx: HashMap<SectorId, usize> = self
            .sectors
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id, i))
            .collect();
        let sector_names: HashMap<SectorId, String> = self
            .sectors
            .iter()
            .map(|s| (s.id, s.name.clone()))
            .collect();

        // Track existing Standard connections by normalized sector pair.
        let mut std_pair_to_idx: HashMap<(SectorId, SectorId), usize> = HashMap::new();
        for (i, c) in self.connections.iter().enumerate() {
            if c.gate_type == GateType::Standard {
                let key = if c.from.0 <= c.to.0 {
                    (c.from, c.to)
                } else {
                    (c.to, c.from)
                };
                std_pair_to_idx.entry(key).or_insert(i);
            }
        }

        // 2. Pair mutually connected gates (`a.connected_id == Some(b.id)` and
        //    `b.connected_id == Some(a.id)`) where at least one endpoint is dynamic,
        //    and register their 2D `Connection` + `GateConnectionLink`.
        let mut assigned_keys: HashMap<EntityId, String> = HashMap::new();
        let mut seen_pairs: HashSet<(EntityId, EntityId)> = HashSet::new();

        for &idx in &dynamic_indices {
            let a = &live_gates[idx];
            let Some(partner_id) = a.connected_id else {
                continue;
            };
            let Some(&b) = live_by_id.get(&partner_id) else {
                continue;
            };
            if b.connected_id != Some(a.id) {
                continue;
            }
            let pair_key = if a.id <= b.id {
                (a.id, b.id)
            } else {
                (b.id, a.id)
            };
            if !seen_pairs.insert(pair_key) {
                continue;
            }
            let (Some(&sec_a), Some(&sec_b)) = (
                self.sector_macros.get(&a.sector_macro.to_lowercase()),
                self.sector_macros.get(&b.sector_macro.to_lowercase()),
            ) else {
                continue;
            };
            if sec_a == sec_b {
                continue;
            }

            let a_active = a.state.explicit_active.unwrap_or(true) && a.state.has_connected;
            let b_active = b.state.explicit_active.unwrap_or(true) && b.state.has_connected;
            let link_active = a_active && b_active;

            let norm_sec_pair = if sec_a.0 <= sec_b.0 {
                (sec_a, sec_b)
            } else {
                (sec_b, sec_a)
            };

            let (conn_idx, created_new) = match std_pair_to_idx.get(&norm_sec_pair) {
                Some(&existing_idx) => {
                    if link_active && let Some(c) = self.connections.get_mut(existing_idx) {
                        c.active = true;
                    }
                    (existing_idx, false)
                }
                None => {
                    let new_idx = self.connections.len();
                    self.connections.push(Connection {
                        from: sec_a,
                        to: sec_b,
                        gate_type: GateType::Standard,
                        active: link_active,
                    });
                    std_pair_to_idx.insert(norm_sec_pair, new_idx);
                    (new_idx, true)
                }
            };

            let prefix = if created_new {
                DYNAMIC_GATE_NEW_CONN_PREFIX
            } else {
                DYNAMIC_GATE_REF_CONN_PREFIX
            };
            let key_a = if is_dynamic_id.contains(&a.id) {
                let k = format!("{prefix}{:x}", a.id);
                assigned_keys.insert(a.id, k.clone());
                k
            } else {
                a.gate_conn.to_lowercase()
            };
            let key_b = if is_dynamic_id.contains(&b.id) {
                let k = format!("{prefix}{:x}", b.id);
                assigned_keys.insert(b.id, k.clone());
                k
            } else {
                b.gate_conn.to_lowercase()
            };

            self.gate_connections.push(GateConnectionLink {
                from: sec_a,
                from_gate: key_a,
                to: sec_b,
                to_gate: key_b,
                connection_index: conn_idx,
            });
        }

        // 3. Register each dynamic gate as a 3D `StaticObjectKind::Gate`.
        let mut dyn_counter: u32 = 0;
        for &idx in &dynamic_indices {
            let g = &live_gates[idx];
            let sec_lc = g.sector_macro.to_lowercase();
            let Some(&sec_id) = self.sector_macros.get(&sec_lc) else {
                continue;
            };
            let Some(&sec_idx) = sector_id_to_idx.get(&sec_id) else {
                continue;
            };
            dyn_counter = dyn_counter.saturating_add(1);
            let obj_id = ObjectId(DYNAMIC_GATE_OBJECT_ID_BASE.saturating_add(dyn_counter));
            let gate_key = assigned_keys
                .get(&g.id)
                .cloned()
                .unwrap_or_else(|| format!("{DYNAMIC_GATE_REF_CONN_PREFIX}{:x}", g.id));

            let is_active = g.state.explicit_active.unwrap_or(true) && g.state.has_connected;
            let dest_name = g
                .connected_id
                .and_then(|pid| live_by_id.get(&pid))
                .and_then(|partner| self.sector_macros.get(&partner.sector_macro.to_lowercase()))
                .and_then(|dest_sec_id| sector_names.get(dest_sec_id))
                .cloned();

            let (name, mut details) = if let Some(dest) = dest_name {
                (
                    format!("Gate → {dest}"),
                    vec![
                        ("Type".to_string(), "Standard gate".to_string()),
                        ("Destination".to_string(), dest),
                        ("Source".to_string(), "Dynamic".to_string()),
                    ],
                )
            } else {
                (
                    "Inactive Gate".to_string(),
                    vec![
                        ("Type".to_string(), "Standard gate".to_string()),
                        ("Source".to_string(), "Dynamic".to_string()),
                    ],
                )
            };
            if !is_active {
                details.push(("Status".to_string(), "Inactive".to_string()));
            }

            let pos = if g.position.is_finite() {
                g.position
            } else {
                Vec3::ZERO
            };

            self.gate_object_keys.insert(obj_id, (sec_id, gate_key));
            self.sectors[sec_idx].static_objects.push(StaticObject {
                id: obj_id,
                kind: StaticObjectKind::Gate,
                position: pos,
                faction: None,
                name,
                rotation: None,
                is_inactive: !is_active,
                details,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn make_universe() -> Universe {
        let a = SectorId(1);
        let b = SectorId(2);
        Universe {
            sector_macros: HashMap::new(),
            faction_strings: HashMap::new(),
            faction_table: HashMap::new(),
            ware_names: HashMap::new(),
            ware_prices: HashMap::new(),
            ware_factory_names: HashMap::new(),
            prod_module_wares: HashMap::new(),
            job_names: HashMap::new(),
            translations: HashMap::new(),
            available_locales: Vec::new(),
            current_locale: 0,
            macro_identifications: HashMap::new(),
            zone_positions: HashMap::new(),
            sector_resources: HashMap::new(),
            ware_groups: HashMap::new(),
            ware_to_group: HashMap::new(),
            static_gate_active: HashMap::new(),
            gate_object_keys: HashMap::new(),
            gate_connections: Vec::new(),
            route_revision: 0,
            sectors: vec![
                Sector {
                    id: a,
                    name: "Argon Prime".into(),
                    faction: Some(FactionId(1)),
                    map_position: Vec2::new(0.0, 0.0),
                    static_objects: vec![],
                    cluster_id: None,
                    index_in_cluster: 0,
                    cluster_sector_count: 1,
                },
                Sector {
                    id: b,
                    name: "Hatikvah's Choice I".into(),
                    faction: Some(FactionId(2)),
                    map_position: Vec2::new(1.0, 0.5),
                    static_objects: vec![],
                    cluster_id: None,
                    index_in_cluster: 0,
                    cluster_sector_count: 1,
                },
            ],
            clusters: vec![],
            connections: vec![Connection {
                from: a,
                to: b,
                gate_type: GateType::Standard,
                active: true,
            }],
            ..Universe::default()
        }
    }

    #[test]
    fn sector_lookup_by_id() {
        let u = make_universe();
        assert_eq!(u.sector(SectorId(1)).unwrap().name, "Argon Prime");
        assert!(u.sector(SectorId(99)).is_none());
    }

    #[test]
    fn connections_for_returns_both_sides() {
        let u = make_universe();
        assert_eq!(u.connections_for(SectorId(1)).len(), 1);
        assert_eq!(u.connections_for(SectorId(2)).len(), 1);
        assert_eq!(u.connections_for(SectorId(99)).len(), 0);
    }

    #[test]
    fn neighbour_ids_from_both_directions() {
        let u = make_universe();
        assert_eq!(u.neighbour_ids(SectorId(1)), vec![SectorId(2)]);
        assert_eq!(u.neighbour_ids(SectorId(2)), vec![SectorId(1)]);
    }

    #[test]
    fn faction_table_holds_meta() {
        let mut u = Universe::default();
        u.faction_strings.insert("argon".into(), FactionId(1));
        u.faction_table.insert(
            FactionId(1),
            FactionMeta {
                display_name: "Argon Federation".into(),
                short_name: "ARG".into(),
                color: [50, 120, 255, 255],
            },
        );
        assert_eq!(u.faction_strings.get("argon"), Some(&FactionId(1)));
        assert_eq!(
            u.faction_table.get(&FactionId(1)).unwrap().display_name,
            "Argon Federation"
        );
    }

    #[test]
    fn ware_names_can_be_populated() {
        let mut u = Universe::default();
        u.ware_names
            .insert("energycells".into(), "Energy Cells".into());
        assert_eq!(
            u.ware_names.get("energycells").map(String::as_str),
            Some("Energy Cells")
        );
        assert!(!u.ware_names.contains_key("missing"));
    }

    #[test]
    fn universe_translations_and_locale_fields() {
        let mut u = Universe::default();
        u.translations
            .insert((20101, 122701), "Cerberus Vanguard".into());
        u.available_locales = vec![44, 49, 33];
        u.current_locale = 44;
        assert_eq!(
            u.translations.get(&(20101, 122701)).map(String::as_str),
            Some("Cerberus Vanguard")
        );
        assert_eq!(u.available_locales, vec![44, 49, 33]);
        assert_eq!(u.current_locale, 44);
    }

    #[test]
    fn macro_identifications_round_trip() {
        let mut u = Universe::default();
        u.macro_identifications.insert(
            "ship_par_l_trans_container_03_a_macro".into(),
            "{20101,30804}".into(),
        );
        assert_eq!(
            u.macro_identifications
                .get("ship_par_l_trans_container_03_a_macro")
                .map(String::as_str),
            Some("{20101,30804}")
        );
        assert!(!u.macro_identifications.contains_key("missing"));
    }

    #[test]
    fn macro_ship_roles_default_empty_and_round_trip() {
        let mut u = Universe::default();
        assert!(u.macro_ship_roles.is_empty());
        u.macro_ship_roles.insert(
            "ship_gen_xs_lasertower_01_a_macro".into(),
            crate::ShipRole::LaserTower,
        );
        assert_eq!(
            u.macro_ship_roles.get("ship_gen_xs_lasertower_01_a_macro"),
            Some(&ShipRole::LaserTower)
        );
    }

    #[test]
    fn apply_gate_overrides_handles_story_activation_deactivation_and_reset() {
        let mut u = make_universe();
        let a = SectorId(1);
        let b = SectorId(2);
        u.sector_macros
            .insert("cluster_01_sector001_macro".into(), a);
        u.sector_macros
            .insert("cluster_02_sector001_macro".into(), b);

        // Static default: both gates statically inactive (like Boron story gates).
        let g_ab = "connection_clustergate001to002".to_string();
        let g_ba = "connection_clustergate002to001".to_string();
        u.static_gate_active.insert((a, g_ab.clone()), false);
        u.static_gate_active.insert((b, g_ba.clone()), false);
        u.gate_object_keys.insert(ObjectId(101), (a, g_ab.clone()));
        u.gate_object_keys.insert(ObjectId(102), (b, g_ba.clone()));
        u.sectors[0].static_objects.push(StaticObject {
            id: ObjectId(101),
            kind: StaticObjectKind::Gate,
            position: glam::Vec3::ZERO,
            faction: None,
            name: "Gate → Hatikvah's Choice I".into(),
            rotation: None,
            is_inactive: true,
            details: vec![("Status".into(), "Inactive".into())],
        });
        u.sectors[1].static_objects.push(StaticObject {
            id: ObjectId(102),
            kind: StaticObjectKind::Gate,
            position: glam::Vec3::ZERO,
            faction: None,
            name: "Gate → Argon Prime".into(),
            rotation: None,
            is_inactive: true,
            details: vec![("Status".into(), "Inactive".into())],
        });
        u.connections[0].active = false;
        u.gate_connections.push(GateConnectionLink {
            from: a,
            from_gate: g_ab.clone(),
            to: b,
            to_gate: g_ba.clone(),
            connection_index: 0,
        });

        // 1. Live save activates both endpoints -> gate objects & connection become active.
        let mut live = HashMap::new();
        live.insert(
            ("cluster_01_sector001_macro".into(), g_ab.clone()),
            LiveGateState {
                explicit_active: Some(true),
                has_connected: true,
            },
        );
        live.insert(
            ("cluster_02_sector001_macro".into(), g_ba.clone()),
            LiveGateState {
                explicit_active: Some(true),
                has_connected: true,
            },
        );
        u.apply_gate_overrides(&live);
        assert!(u.connections[0].active);
        assert!(!u.sectors[0].static_objects[0].is_inactive());
        assert!(!u.sectors[1].static_objects[0].is_inactive());
        assert_eq!(u.route_revision, 1);

        // 2. Live save omits <object active=.../> on one side -> stays statically inactive,
        //    so connection becomes inactive.
        live.insert(
            ("cluster_02_sector001_macro".into(), g_ba.clone()),
            LiveGateState {
                explicit_active: None,
                has_connected: true,
            },
        );
        u.apply_gate_overrides(&live);
        assert!(!u.connections[0].active);
        assert!(!u.sectors[0].static_objects[0].is_inactive());
        assert!(u.sectors[1].static_objects[0].is_inactive());
        assert_eq!(u.route_revision, 2);

        // 3. Reloading empty live overrides resets cleanly back to static defaults.
        u.apply_gate_overrides(&HashMap::new());
        assert!(!u.connections[0].active);
        assert!(u.sectors[0].static_objects[0].is_inactive());
        assert!(u.sectors[1].static_objects[0].is_inactive());
        assert_eq!(u.route_revision, 3);

        // 4. Unconnected gate (has_connected == false) is forced inactive even if
        //    explicit_active == Some(true) or static_active == true.
        u.static_gate_active.insert((a, g_ab.clone()), true);
        u.static_gate_active.insert((b, g_ba.clone()), true);
        live.clear();
        live.insert(
            ("cluster_01_sector001_macro".into(), g_ab.clone()),
            LiveGateState {
                explicit_active: None,
                has_connected: false,
            },
        );
        u.apply_gate_overrides(&live);
        assert!(!u.connections[0].active);
        assert!(u.sectors[0].static_objects[0].is_inactive());
        assert!(!u.sectors[1].static_objects[0].is_inactive());
    }

    #[test]
    fn apply_live_gates_registers_dynamic_md_gates_and_resets_on_reload() {
        let mut u = make_universe();
        let a = SectorId(1);
        let b = SectorId(2);
        let c = SectorId(3);
        u.sectors.push(Sector {
            id: c,
            name: "Modded Frontier".into(),
            faction: None,
            map_position: Vec2::new(2.0, 1.0),
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        u.sector_macros.insert("sec_a_macro".into(), a);
        u.sector_macros.insert("sec_b_macro".into(), b);
        u.sector_macros.insert("sec_c_macro".into(), c);

        let initial_conn_count = u.connections.len();
        let initial_link_count = u.gate_connections.len();

        // Two runtime MD-created gates linking Sector A <-> Sector C (no static link).
        let dyn_a = LiveGateRecord {
            id: 0x1_0000_1001,
            sector_macro: "sec_a_macro".into(),
            gate_conn: "gates".into(),
            macro_name: "props_gates_anc_gate_macro".into(),
            position: Vec3::new(45.0, 2.0, -30.0),
            connected_id: Some(0x1_0000_1002),
            state: LiveGateState {
                explicit_active: Some(true),
                has_connected: true,
            },
        };
        let dyn_c = LiveGateRecord {
            id: 0x1_0000_1002,
            sector_macro: "sec_c_macro".into(),
            gate_conn: "gates".into(),
            macro_name: "props_gates_anc_gate_macro".into(),
            position: Vec3::new(-40.0, 0.0, 25.0),
            connected_id: Some(0x1_0000_1001),
            state: LiveGateState {
                explicit_active: None,
                has_connected: true,
            },
        };

        u.apply_live_gates(&[dyn_a, dyn_c]);

        // 2D connection added between A and C and marked active.
        assert_eq!(u.connections.len(), initial_conn_count + 1);
        let added = u.connections.last().unwrap();
        assert_eq!(added.from, a);
        assert_eq!(added.to, c);
        assert_eq!(added.gate_type, GateType::Standard);
        assert!(added.active);
        assert_eq!(u.gate_connections.len(), initial_link_count + 1);

        // 3D gate objects registered in both sectors with destination names & keys.
        let gate_in_a = u.sectors[0]
            .static_objects
            .iter()
            .find(|o| o.kind == StaticObjectKind::Gate)
            .expect("dynamic gate in sector A");
        assert_eq!(gate_in_a.name, "Gate → Modded Frontier");
        assert_eq!(gate_in_a.position, Vec3::new(45.0, 2.0, -30.0));
        assert!(!gate_in_a.is_inactive());
        assert!(u.gate_object_keys.contains_key(&gate_in_a.id));

        let gate_in_c = u.sectors[2]
            .static_objects
            .iter()
            .find(|o| o.kind == StaticObjectKind::Gate)
            .expect("dynamic gate in sector C");
        assert_eq!(gate_in_c.name, "Gate → Argon Prime");
        assert!(!gate_in_c.is_inactive());

        // Reload with empty live_gates resets completely back to static state.
        u.apply_live_gates(&[]);
        assert_eq!(u.connections.len(), initial_conn_count);
        assert_eq!(u.gate_connections.len(), initial_link_count);
        assert!(u.sectors[0].static_objects.is_empty());
        assert!(u.sectors[2].static_objects.is_empty());
        assert!(u.gate_object_keys.is_empty());
    }
}

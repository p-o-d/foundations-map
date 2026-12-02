use crate::ids::{ClusterId, FactionId, ObjectId, SectorId};
use crate::objects::{StaticObject, StaticObjectKind};
use crate::world::LiveGateState;
use glam::Vec2;
use std::collections::HashMap;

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

    /// Apply live savegame gate-state deltas onto both `Sector.static_objects`
    /// (`("Status", "Inactive")` detail convention) and `Universe.connections`
    /// (`Connection.active`).
    ///
    /// Always starts from `static_gate_active` defaults so reloading a different
    /// save resets previously overridden gates cleanly.
    pub fn apply_gate_overrides(&mut self, live_states: &HashMap<(String, String), LiveGateState>) {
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
        assert!(u.ware_names.get("missing").is_none());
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
        assert!(u.macro_identifications.get("missing").is_none());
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
}

//! Stage 4: merge per-worker entity records into a single `World`.

use std::collections::{HashMap, HashSet};

use map_domain::ids::{FactionId, SectorId};
use map_domain::world::{LiveGateRecord, World};

use super::types::{EntityRecord, GateRecord};

/// Populate `world.gate_states` AND `world.live_gates` from per-sector Stage 3
/// gate records, resolving static zone offsets via `zone_positions` when the
/// enclosing zone did not carry an explicit save offset.
pub fn merge_gates(
    world: &mut World,
    gate_batches: Vec<Vec<GateRecord>>,
    zone_positions: &HashMap<String, (f32, f32, f32)>,
) {
    for batch in gate_batches {
        for g in batch {
            let zone_off = if g.zone_has_save_offset {
                glam::Vec3::ZERO
            } else {
                g.zone_macro
                    .as_ref()
                    .and_then(|z| zone_positions.get(z))
                    .map(|(x, y, z)| glam::Vec3::new(x / 1000.0, y / 1000.0, z / 1000.0))
                    .unwrap_or(glam::Vec3::ZERO)
            };
            if !g.gate_conn.is_empty() {
                world
                    .gate_states
                    .insert((g.sector_macro.clone(), g.gate_conn.clone()), g.state);
            }
            world.live_gates.push(LiveGateRecord {
                id: g.id,
                sector_macro: g.sector_macro,
                gate_conn: g.gate_conn,
                macro_name: g.macro_name,
                position: g.position + zone_off,
                connected_id: g.connected_id,
                state: g.state,
            });
        }
    }
}

/// Combine all per-worker entity lists into a single `World`. Resolves each
/// record's `sector_macro` via `sector_macros` (recording unmapped entity counts
/// and sector macros). For new owner strings not already present in
/// `faction_strings`, allocates the next FactionId from `next_faction_id`,
/// inserts the mapping, and records `(FactionId, name)` in `world.new_factions`.
pub fn merge(
    batches: Vec<Vec<EntityRecord>>,
    sector_macros: Option<&HashMap<String, SectorId>>,
    zone_positions: &HashMap<String, (f32, f32, f32)>,
    faction_strings: &mut HashMap<String, FactionId>,
    next_faction_id: &mut u32,
) -> World {
    let total_records: usize = batches.iter().map(Vec::len).sum();
    let Some(sector_macros) = sector_macros else {
        let mut world = World::new();
        let mut unmapped_set: HashSet<String> = HashSet::new();
        for batch in batches {
            for r in batch {
                world.unmapped_sector_entities += 1;
                unmapped_set.insert(r.sector_macro);
            }
        }
        let mut unmapped: Vec<String> = unmapped_set.into_iter().collect();
        unmapped.sort();
        world.unmapped_sector_macros = unmapped;
        return world;
    };

    let mut world = World::with_capacity(total_records);
    let mut unmapped_set: HashSet<String> = HashSet::new();

    for batch in batches {
        for r in batch {
            let Some(&sec_id) = sector_macros.get(&r.sector_macro) else {
                world.unmapped_sector_entities += 1;
                unmapped_set.insert(r.sector_macro);
                continue;
            };
            let faction = r.owner.map(|name| {
                let name = name.to_lowercase();
                *faction_strings.entry(name.clone()).or_insert_with(|| {
                    let id = FactionId(*next_faction_id);
                    *next_faction_id += 1;
                    world.new_factions.push((id, name));
                    id
                })
            });
            let entity_id = r.id;
            let trade_offers = r.trade_offers;
            let display_name_ref = r.display_name_ref;
            let production_module_macros = r.production_module_macros;
            let station_modules = r.station_modules;
            let ship_modules = r.ship_modules;
            let (is_wharf, is_shipyard, is_trade, is_defence) =
                (r.is_wharf, r.is_shipyard, r.is_trade, r.is_defence);
            // Add the enclosing zone's sector-relative position (km) ONLY when
            // the zone did NOT already carry an explicit save offset (e.g.
            // `<offset default="1"/>`), preventing double-counting on relocated
            // or dynamic zones.
            let zone_off = if r.zone_has_save_offset {
                glam::Vec3::ZERO
            } else {
                r.zone_macro
                    .as_ref()
                    .and_then(|z| zone_positions.get(z))
                    .map(|(x, y, z)| glam::Vec3::new(x / 1000.0, y / 1000.0, z / 1000.0))
                    .unwrap_or(glam::Vec3::ZERO)
            };
            world.insert_entity(
                entity_id,
                r.macro_name,
                r.kind,
                faction,
                r.position + zone_off,
                sec_id,
                r.parent_id,
                r.code,
            );
            if !trade_offers.is_empty() {
                world.trade_offers.insert(entity_id, trade_offers);
            }
            if let Some(name_ref) = display_name_ref {
                world.display_name_refs.insert(entity_id, name_ref);
            }
            if !production_module_macros.is_empty() {
                world.production_modules.insert(
                    entity_id,
                    production_module_macros
                        .into_iter()
                        .map(|m| {
                            if m.bytes().any(|b| b.is_ascii_uppercase()) {
                                m.to_lowercase()
                            } else {
                                m
                            }
                        })
                        .collect(),
                );
            }
            if !station_modules.is_empty() {
                world.station_modules.insert(entity_id, station_modules);
            }
            if !ship_modules.is_empty() {
                world.ship_modules.insert(entity_id, ship_modules);
            }
            if !r.is_wreck {
                if is_wharf {
                    world.wharf_stations.insert(entity_id);
                }
                if is_shipyard {
                    world.shipyard_stations.insert(entity_id);
                }
                if is_trade {
                    world.trade_stations.insert(entity_id);
                }
                if is_defence {
                    world.defence_stations.insert(entity_id);
                }
            }
            if let Some(ni) = r.name_index {
                world.name_index.insert(entity_id, ni);
            }
            if let Some(job) = r.job {
                world.entity_jobs.insert(entity_id, job);
            }
            if r.is_wreck {
                world.wreck_entities.insert(entity_id);
            }
            if let Some(hs) = r.health_state {
                world.health_states.insert(entity_id, hs);
            }
            if let Some(cargo) = r.ship_cargo {
                world.ship_cargo.insert(entity_id, cargo);
            }
            if let Some(vs) = r.vault_state {
                world.vault_states.insert(entity_id, vs);
            }
        }
    }
    if !unmapped_set.is_empty() {
        let mut unmapped: Vec<String> = unmapped_set.into_iter().collect();
        unmapped.sort();
        world.unmapped_sector_macros = unmapped;
    }
    world
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_domain::ids::SectorId;
    use map_domain::world::LiveObjectKind;
    use std::collections::HashMap;

    use crate::save_parser::types::EntityRecord;

    #[test]
    fn merges_records_and_assigns_faction_ids() {
        let records = vec![
            EntityRecord {
                id: 0x10,
                parent_id: None,
                macro_name: "station_a".into(),
                code: None,
                kind: LiveObjectKind::Station,
                owner: Some("argon".into()),
                position: glam::Vec3::ZERO,
                sector_macro: "sa".into(),
                zone_macro: None,
                zone_has_save_offset: false,
                trade_offers: vec![],
                display_name_ref: None,
                production_module_macros: vec![],
                station_modules: vec![],
                ship_modules: vec![],
                is_wharf: false,
                is_shipyard: false,
                is_trade: false,
                is_defence: false,
                name_index: None,
                job: None,
                is_wreck: false,
                health_state: None,
                ship_cargo: None,
                vault_state: None,
            },
            EntityRecord {
                id: 0x11,
                parent_id: Some(0x10),
                macro_name: "drone".into(),
                code: Some("D-1".into()),
                kind: LiveObjectKind::ShipSmall,
                owner: Some("argon".into()),
                position: glam::Vec3::ZERO,
                sector_macro: "sa".into(),
                zone_macro: None,
                zone_has_save_offset: false,
                trade_offers: vec![],
                display_name_ref: None,
                production_module_macros: vec![],
                station_modules: vec![],
                ship_modules: vec![],
                is_wharf: false,
                is_shipyard: false,
                is_trade: false,
                is_defence: false,
                name_index: None,
                job: None,
                is_wreck: false,
                health_state: None,
                ship_cargo: None,
                vault_state: None,
            },
        ];
        let mut sm: HashMap<String, SectorId> = HashMap::new();
        sm.insert("sa".into(), SectorId(1));
        let mut fs: HashMap<String, FactionId> = HashMap::new();
        let mut next = 1u32;
        let zp = HashMap::new();
        let world = merge(vec![records], Some(&sm), &zp, &mut fs, &mut next);
        assert_eq!(world.names.len(), 2);
        assert_eq!(world.parent_of(0x11), Some(0x10));
        assert_eq!(world.children_of(0x10), &[0x11]);
        assert_eq!(world.codes.get(&0x11).map(String::as_str), Some("D-1"));
        assert_eq!(fs.get("argon").copied(), Some(FactionId(1)));
        assert_eq!(next, 2);
    }

    #[test]
    fn unknown_sector_drops_entity() {
        let records = vec![EntityRecord {
            id: 0xFFFF,
            parent_id: None,
            macro_name: "x".into(),
            code: None,
            kind: LiveObjectKind::ShipSmall,
            owner: None,
            position: glam::Vec3::ZERO,
            sector_macro: "unknown".into(),
            zone_macro: None,
            zone_has_save_offset: false,
            trade_offers: vec![],
            display_name_ref: None,
            production_module_macros: vec![],
            station_modules: vec![],
            ship_modules: vec![],
            is_wharf: false,
            is_shipyard: false,
            is_trade: false,
            is_defence: false,
            name_index: None,
            job: None,
            is_wreck: false,
            health_state: None,
            ship_cargo: None,
            vault_state: None,
        }];
        let sm: HashMap<String, SectorId> = HashMap::new();
        let mut fs = HashMap::new();
        let mut next = 1u32;
        let zp = HashMap::new();
        let world = merge(vec![records], Some(&sm), &zp, &mut fs, &mut next);
        assert!(world.names.is_empty());
    }

    #[test]
    fn no_sector_macros_drops_all() {
        let records = vec![EntityRecord {
            id: 1,
            parent_id: None,
            macro_name: "x".into(),
            code: None,
            kind: LiveObjectKind::Station,
            owner: None,
            position: glam::Vec3::ZERO,
            sector_macro: "anything".into(),
            zone_macro: None,
            zone_has_save_offset: false,
            trade_offers: vec![],
            display_name_ref: None,
            production_module_macros: vec![],
            station_modules: vec![],
            ship_modules: vec![],
            is_wharf: false,
            is_shipyard: false,
            is_trade: false,
            is_defence: false,
            name_index: None,
            job: None,
            is_wreck: false,
            health_state: None,
            ship_cargo: None,
            vault_state: None,
        }];
        let mut fs = HashMap::new();
        let mut next = 1u32;
        let zp = HashMap::new();
        let world = merge(vec![records], None, &zp, &mut fs, &mut next);
        assert!(world.names.is_empty());
    }

    #[test]
    fn trade_offers_propagated_to_world() {
        use map_domain::world::{TradeDirection, TradeOffer};
        let records = vec![EntityRecord {
            id: 0x10,
            parent_id: None,
            macro_name: "station_a".into(),
            code: None,
            kind: LiveObjectKind::Station,
            owner: Some("argon".into()),
            position: glam::Vec3::ZERO,
            sector_macro: "sa".into(),
            zone_macro: None,
            zone_has_save_offset: false,
            trade_offers: vec![TradeOffer {
                ware_id: "energycells".into(),
                direction: TradeDirection::Buy,
                price_cents: 1092,
                amount: 1200,
                is_supply: false,
            }],
            display_name_ref: None,
            production_module_macros: vec![],
            station_modules: vec![],
            ship_modules: vec![],
            is_wharf: false,
            is_shipyard: false,
            is_trade: false,
            is_defence: false,
            name_index: None,
            job: None,
            is_wreck: false,
            health_state: None,
            ship_cargo: None,
            vault_state: None,
        }];
        let mut sm: HashMap<String, SectorId> = HashMap::new();
        sm.insert("sa".into(), SectorId(1));
        let mut fs: HashMap<String, FactionId> = HashMap::new();
        let mut next = 1u32;
        let zp = HashMap::new();
        let world = merge(vec![records], Some(&sm), &zp, &mut fs, &mut next);
        let offers = world.trade_offers_of(0x10);
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].ware_id, "energycells");
        assert_eq!(offers[0].direction, TradeDirection::Buy);
    }

    #[test]
    fn production_module_propagated_to_world() {
        let records = vec![EntityRecord {
            id: 0x77,
            parent_id: None,
            macro_name: "station_gen_factory_base_01_macro".into(),
            code: None,
            kind: LiveObjectKind::Station,
            owner: Some("freesplit".into()),
            position: glam::Vec3::ZERO,
            sector_macro: "sa".into(),
            zone_macro: None,
            zone_has_save_offset: false,
            trade_offers: vec![],
            display_name_ref: None,
            production_module_macros: vec![
                "prod_gen_energycells_macro".into(),
                "prod_gen_microchips_macro".into(),
            ],
            station_modules: vec![],
            ship_modules: vec![],
            is_wharf: false,
            is_shipyard: false,
            is_trade: false,
            is_defence: false,
            name_index: None,
            job: None,
            is_wreck: false,
            health_state: None,
            ship_cargo: None,
            vault_state: None,
        }];
        let mut sm: HashMap<String, SectorId> = HashMap::new();
        sm.insert("sa".into(), SectorId(1));
        let mut fs: HashMap<String, FactionId> = HashMap::new();
        let mut next = 1u32;
        let zp = HashMap::new();
        let world = merge(vec![records], Some(&sm), &zp, &mut fs, &mut next);
        assert_eq!(
            world.production_modules.get(&0x77).map(Vec::as_slice),
            Some(
                &[
                    "prod_gen_energycells_macro".to_string(),
                    "prod_gen_microchips_macro".to_string()
                ][..]
            )
        );
    }

    #[test]
    fn wharf_shipyard_flags_propagated_to_world() {
        let records = vec![
            EntityRecord {
                id: 0xA1,
                parent_id: None,
                macro_name: "station_arg_wharf".into(),
                code: None,
                kind: LiveObjectKind::Station,
                owner: Some("argon".into()),
                position: glam::Vec3::ZERO,
                sector_macro: "sa".into(),
                zone_macro: None,
                zone_has_save_offset: false,
                trade_offers: vec![],
                display_name_ref: None,
                production_module_macros: vec![],
                station_modules: vec![],
                ship_modules: vec![],
                is_wharf: true,
                is_shipyard: false,
                is_trade: false,
                is_defence: false,
                name_index: None,
                job: None,
                is_wreck: false,
                health_state: None,
                ship_cargo: None,
                vault_state: None,
            },
            EntityRecord {
                id: 0xA2,
                parent_id: None,
                macro_name: "station_arg_shipyard".into(),
                code: None,
                kind: LiveObjectKind::Station,
                owner: Some("argon".into()),
                position: glam::Vec3::ZERO,
                sector_macro: "sa".into(),
                zone_macro: None,
                zone_has_save_offset: false,
                trade_offers: vec![],
                display_name_ref: None,
                production_module_macros: vec![],
                station_modules: vec![],
                ship_modules: vec![],
                is_wharf: false,
                is_shipyard: true,
                is_trade: false,
                is_defence: false,
                name_index: None,
                job: None,
                is_wreck: false,
                health_state: None,
                ship_cargo: None,
                vault_state: None,
            },
        ];
        let mut sm: HashMap<String, SectorId> = HashMap::new();
        sm.insert("sa".into(), SectorId(1));
        let mut fs: HashMap<String, FactionId> = HashMap::new();
        let mut next = 1u32;
        let zp = HashMap::new();
        let world = merge(vec![records], Some(&sm), &zp, &mut fs, &mut next);
        assert!(world.wharf_stations.contains(&0xA1));
        assert!(!world.shipyard_stations.contains(&0xA1));
        assert!(world.shipyard_stations.contains(&0xA2));
    }

    #[test]
    fn wreck_flag_propagated_to_world() {
        let records = vec![
            EntityRecord {
                id: 0xDE,
                parent_id: None,
                macro_name: "ship_xen_xl_destroyer_01_a_macro".into(),
                code: None,
                kind: LiveObjectKind::ShipExtraLarge,
                owner: Some("xenon".into()),
                position: glam::Vec3::ZERO,
                sector_macro: "sa".into(),
                zone_macro: None,
                zone_has_save_offset: false,
                trade_offers: vec![],
                display_name_ref: None,
                production_module_macros: vec![],
                station_modules: vec![],
                ship_modules: vec![],
                is_wharf: false,
                is_shipyard: false,
                is_trade: false,
                is_defence: false,
                name_index: None,
                job: None,
                is_wreck: true,
                health_state: None,
                ship_cargo: None,
                vault_state: None,
            },
            EntityRecord {
                id: 0xA1,
                parent_id: None,
                macro_name: "ship_arg_s_scout_01_a_macro".into(),
                code: None,
                kind: LiveObjectKind::ShipSmall,
                owner: Some("argon".into()),
                position: glam::Vec3::ZERO,
                sector_macro: "sa".into(),
                zone_macro: None,
                zone_has_save_offset: false,
                trade_offers: vec![],
                display_name_ref: None,
                production_module_macros: vec![],
                station_modules: vec![],
                ship_modules: vec![],
                is_wharf: false,
                is_shipyard: false,
                is_trade: false,
                is_defence: false,
                name_index: None,
                job: None,
                is_wreck: false,
                health_state: None,
                ship_cargo: None,
                vault_state: None,
            },
        ];
        let mut sm: HashMap<String, SectorId> = HashMap::new();
        sm.insert("sa".into(), SectorId(1));
        let mut fs: HashMap<String, FactionId> = HashMap::new();
        let mut next = 1u32;
        let zp = HashMap::new();
        let world = merge(vec![records], Some(&sm), &zp, &mut fs, &mut next);
        assert!(world.wreck_entities.contains(&0xDE));
        assert!(!world.wreck_entities.contains(&0xA1));
    }

    #[test]
    fn display_name_refs_propagated_to_world() {
        let records = vec![EntityRecord {
            id: 0x55,
            parent_id: None,
            macro_name: "ship_par_l_trans_container_03_a_macro".into(),
            code: Some("AKV-484".into()),
            kind: LiveObjectKind::ShipLarge,
            owner: Some("alliance".into()),
            position: glam::Vec3::ZERO,
            sector_macro: "sa".into(),
            zone_macro: None,
            zone_has_save_offset: false,
            trade_offers: vec![],
            display_name_ref: Some("{20101,122701}".into()),
            production_module_macros: vec![],
            station_modules: vec![],
            ship_modules: vec![],
            is_wharf: false,
            is_shipyard: false,
            is_trade: false,
            is_defence: false,
            name_index: None,
            job: None,
            is_wreck: false,
            health_state: None,
            ship_cargo: None,
            vault_state: None,
        }];
        let mut sm: HashMap<String, SectorId> = HashMap::new();
        sm.insert("sa".into(), SectorId(1));
        let mut fs: HashMap<String, FactionId> = HashMap::new();
        let mut next = 1u32;
        let zp = HashMap::new();
        let world = merge(vec![records], Some(&sm), &zp, &mut fs, &mut next);
        assert_eq!(
            world.display_name_refs.get(&0x55).map(String::as_str),
            Some("{20101,122701}")
        );
    }

    #[test]
    fn zone_offset_not_double_counted_when_zone_has_save_offset() {
        let mut sm = HashMap::new();
        sm.insert("sa".into(), SectorId(1));
        let mut zp = HashMap::new();
        // Static zone table says zone_a is at (100_000 m, 0, 0) = (100 km, 0, 0).
        zp.insert("zone_a".into(), (100_000.0, 0.0, 0.0));
        let mut fs = HashMap::new();
        let mut next = 1u32;

        let records = vec![
            // Static zone (<offset default="1"/>): zone_has_save_offset = false -> add 100 km.
            EntityRecord {
                id: 0x1_0000_0001,
                parent_id: None,
                macro_name: "st_static".into(),
                code: None,
                kind: LiveObjectKind::Station,
                owner: Some("mod_faction".into()),
                position: glam::Vec3::new(5.0, 0.0, 0.0),
                sector_macro: "sa".into(),
                zone_macro: Some("zone_a".into()),
                zone_has_save_offset: false,
                trade_offers: vec![],
                display_name_ref: None,
                production_module_macros: vec![],
                station_modules: vec![],
                ship_modules: vec![],
                is_wharf: false,
                is_shipyard: false,
                is_trade: false,
                is_defence: false,
                name_index: None,
                job: None,
                is_wreck: false,
                health_state: None,
                ship_cargo: None,
                vault_state: None,
            },
            // Relocated zone with explicit save offset already folded into position -> do NOT add 100 km again!
            EntityRecord {
                id: 0x1_0000_0002,
                parent_id: None,
                macro_name: "st_relocated".into(),
                code: None,
                kind: LiveObjectKind::Station,
                owner: Some("mod_faction".into()),
                position: glam::Vec3::new(105.0, 0.0, 0.0),
                sector_macro: "sa".into(),
                zone_macro: Some("zone_a".into()),
                zone_has_save_offset: true,
                trade_offers: vec![],
                display_name_ref: None,
                production_module_macros: vec![],
                station_modules: vec![],
                ship_modules: vec![],
                is_wharf: false,
                is_shipyard: false,
                is_trade: false,
                is_defence: false,
                name_index: None,
                job: None,
                is_wreck: false,
                health_state: None,
                ship_cargo: None,
                vault_state: None,
            },
        ];

        let world = merge(vec![records], Some(&sm), &zp, &mut fs, &mut next);
        assert!((world.positions[&0x1_0000_0001].x - 105.0).abs() < 1e-3);
        assert!((world.positions[&0x1_0000_0002].x - 105.0).abs() < 1e-3);
        // Newly discovered faction recorded once in world.new_factions!
        assert_eq!(
            world.new_factions,
            vec![(FactionId(1), "mod_faction".into())]
        );
    }

    #[test]
    fn wrecked_stations_excluded_from_station_sets_and_unmapped_sectors_tracked() {
        let mut sm = HashMap::new();
        sm.insert("sa".into(), SectorId(1));
        let zp = HashMap::new();
        let mut fs = HashMap::new();
        let mut next = 1u32;

        let records = vec![
            EntityRecord {
                id: 1,
                parent_id: None,
                macro_name: "wrecked_omni".into(),
                code: None,
                kind: LiveObjectKind::Station,
                owner: Some("argon".into()),
                position: glam::Vec3::ZERO,
                sector_macro: "sa".into(),
                zone_macro: None,
                zone_has_save_offset: false,
                trade_offers: vec![],
                display_name_ref: None,
                production_module_macros: vec![],
                station_modules: vec![],
                ship_modules: vec![],
                is_wharf: true,
                is_shipyard: true,
                is_trade: true,
                is_defence: true,
                name_index: None,
                job: None,
                is_wreck: true,
                health_state: None,
                ship_cargo: None,
                vault_state: None,
            },
            EntityRecord {
                id: 2,
                parent_id: None,
                macro_name: "lost_ship".into(),
                code: None,
                kind: LiveObjectKind::ShipSmall,
                owner: None,
                position: glam::Vec3::ZERO,
                sector_macro: "mod_sector_b".into(),
                zone_macro: None,
                zone_has_save_offset: false,
                trade_offers: vec![],
                display_name_ref: None,
                production_module_macros: vec![],
                station_modules: vec![],
                ship_modules: vec![],
                is_wharf: false,
                is_shipyard: false,
                is_trade: false,
                is_defence: false,
                name_index: None,
                job: None,
                is_wreck: false,
                health_state: None,
                ship_cargo: None,
                vault_state: None,
            },
            EntityRecord {
                id: 3,
                parent_id: None,
                macro_name: "lost_ship_2".into(),
                code: None,
                kind: LiveObjectKind::ShipSmall,
                owner: None,
                position: glam::Vec3::ZERO,
                sector_macro: "mod_sector_a".into(),
                zone_macro: None,
                zone_has_save_offset: false,
                trade_offers: vec![],
                display_name_ref: None,
                production_module_macros: vec![],
                station_modules: vec![],
                ship_modules: vec![],
                is_wharf: false,
                is_shipyard: false,
                is_trade: false,
                is_defence: false,
                name_index: None,
                job: None,
                is_wreck: false,
                health_state: None,
                ship_cargo: None,
                vault_state: None,
            },
        ];

        let world = merge(vec![records], Some(&sm), &zp, &mut fs, &mut next);
        assert!(world.wreck_entities.contains(&1));
        assert!(world.wharf_stations.is_empty());
        assert!(world.shipyard_stations.is_empty());
        assert!(world.trade_stations.is_empty());
        assert!(world.defence_stations.is_empty());
        assert_eq!(world.unmapped_sector_entities, 2);
        assert_eq!(
            world.unmapped_sector_macros,
            vec!["mod_sector_a".to_string(), "mod_sector_b".to_string()]
        );
    }

    #[test]
    fn merge_gates_preserves_dynamic_md_gates_without_collision_and_resolves_zone_positions() {
        use map_domain::world::LiveGateState;
        let mut world = World::new();
        let mut zp = HashMap::new();
        zp.insert("static_zone".into(), (20_000.0, 0.0, 0.0));

        let batch = vec![
            GateRecord {
                id: 0x1_0000_0001,
                sector_macro: "sec_a".into(),
                gate_conn: "gates".into(),
                macro_name: "gate_a".into(),
                position: glam::Vec3::new(1.0, 0.0, 0.0),
                zone_macro: Some("static_zone".into()),
                zone_has_save_offset: false,
                connected_id: Some(0x2_0000_0001),
                state: LiveGateState {
                    explicit_active: Some(true),
                    has_connected: true,
                },
            },
            GateRecord {
                id: 0x1_0000_0002,
                sector_macro: "sec_a".into(),
                gate_conn: "gates".into(),
                macro_name: "gate_b".into(),
                position: glam::Vec3::new(50.0, 0.0, 0.0),
                zone_macro: Some("static_zone".into()),
                zone_has_save_offset: true,
                connected_id: Some(0x3_0000_0002),
                state: LiveGateState {
                    explicit_active: Some(false),
                    has_connected: true,
                },
            },
        ];

        merge_gates(&mut world, vec![batch], &zp);
        assert_eq!(world.live_gates.len(), 2, "both dynamic gates preserved");
        assert!((world.live_gates[0].position.x - 21.0).abs() < 1e-3);
        assert!((world.live_gates[1].position.x - 50.0).abs() < 1e-3);
        assert_eq!(world.live_gates[0].connected_id, Some(0x2_0000_0001));
        assert_eq!(world.live_gates[1].connected_id, Some(0x3_0000_0002));
    }

    #[test]
    fn vault_state_and_zone_inherited_position_propagated_to_world() {
        use map_domain::world::{VaultKind, VaultState};

        let mut sm = HashMap::new();
        sm.insert("sa".into(), SectorId(1));
        let mut zp = HashMap::new();
        zp.insert("zone_erlking".into(), (120_000.0, -5_000.0, 40_000.0));
        let mut fs = HashMap::new();
        let mut next = 1u32;

        let vs = VaultState {
            kind: VaultKind::ErlkingVault,
            is_opened: false,
            has_unlocked_tag: false,
            known_to_player: false,
            remaining_pickups: 2,
            has_data_leak: false,
            blueprint_ids: vec!["engine_pir_xl_battleship_01_allround_01_mk1".into()],
        };
        let records = vec![EntityRecord {
            id: 0x30113,
            parent_id: None,
            macro_name: "landmarks_erlking_vault_01_macro".into(),
            code: Some("LHT-192".into()),
            kind: LiveObjectKind::Vault,
            owner: Some("ownerless".into()),
            position: glam::Vec3::ZERO,
            sector_macro: "sa".into(),
            zone_macro: Some("zone_erlking".into()),
            zone_has_save_offset: false,
            trade_offers: vec![],
            display_name_ref: None,
            production_module_macros: vec![],
            station_modules: vec![],
            ship_modules: vec![],
            is_wharf: false,
            is_shipyard: false,
            is_trade: false,
            is_defence: false,
            name_index: None,
            job: None,
            is_wreck: false,
            health_state: None,
            ship_cargo: None,
            vault_state: Some(vs.clone()),
        }];

        let world = merge(vec![records], Some(&sm), &zp, &mut fs, &mut next);
        assert_eq!(world.vault_state_of(0x30113), Some(&vs));
        assert_eq!(world.kinds.get(&0x30113), Some(&LiveObjectKind::Vault));
        assert!((world.positions[&0x30113] - glam::Vec3::new(120.0, -5.0, 40.0)).length() < 1e-3);
    }
}

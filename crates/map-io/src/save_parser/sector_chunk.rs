//! Stage 3: parse one sector subtree using `quick_xml`.
//!
//! Runs inside a rayon worker; called once per `SectorChunk`. Returns
//! `Vec<EntityRecord>` with ships and stations. No shared state.

use std::collections::HashMap;

use glam::{EulerRot, Quat, Vec3};
use map_domain::world::{
    CargoItem, EntityHealthState, EntityId, LiveGateState, LiveObjectKind, ShipCargo,
    ShipModuleAttachment, StationModuleHealth, StationModulePlacement, TradeOffer, VaultKind,
    VaultState,
};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use super::types::{EntityRecord, GateRecord, SectorChunkResult};

/// Cap on stored structural module placements per station so even massive
/// player mega-complexes (500+ modules) render completely while staying bounded.
const MAX_PARSED_STATION_MODULES: usize = 2048;

/// Cap on stored visual equipment/module attachments per ship (even the largest
/// XL carriers/battleships carry < 150 turrets/shields/engines/weapons/docks).
const MAX_PARSED_SHIP_MODULES: usize = 256;

/// Parse one sector subtree, returning only live ships/stations. Thin wrapper
/// over [`parse_sector_chunk_full`] for callers/tests that only inspect entities.
pub fn parse_sector_chunk(slice: &[u8], sector_macro: &str) -> Vec<EntityRecord> {
    parse_sector_chunk_full(slice, sector_macro).entities
}

/// Parse one sector subtree for both live entities (ships/stations) AND live
/// jumpgate state/records (`<component class="gate">`). Failures inside a single
/// chunk are logged with sector macro + byte offset and return whatever was
/// parsed before the error so a single bad sector cannot abort the whole parse.
pub fn parse_sector_chunk_full(slice: &[u8], sector_macro: &str) -> SectorChunkResult {
    let mut reader = Reader::from_reader(slice);
    reader.config_mut().trim_text(true);

    let mut out: Vec<EntityRecord> = Vec::new();
    let mut gates: Vec<GateRecord> = Vec::new();
    let mut buf: Vec<u8> = Vec::new();

    // True XML element nesting depth (incremented on every Event::Start,
    // decremented on every Event::End). Used to enforce that `<offset>` is only
    // accepted as a direct child of its `<component>`.
    let mut xml_depth: u32 = 0;
    let mut comp_depth: u32 = 0;
    let mut stack: Vec<Pending> = Vec::new();
    // One frame per *open* component (zone, station, ship, …) regardless of class.
    // Lets us sum the full offset chain and find the enclosing zone for an entity.
    let mut comp_stack: Vec<CompFrame> = Vec::new();
    // Tracks open `<connection connection="...">` attributes so a nested
    // `<component class="gate">` knows its zone gate connection name.
    let mut conn_stack: Vec<Option<String>> = Vec::new();
    // Active `<component class="gate">` currently being parsed, if any.
    let mut pending_gate: Option<PendingGate> = None;
    // XML element depth of the currently-open direct-child `<offset>` element, if any.
    let mut offset_xml_depth: Option<u32> = None;
    // Depth counter while inside `<offers>` elements. `<trade>` elements inside
    // this scope at the enclosing entity's own component depth are offers.
    let mut in_offers: u32 = 0;
    // Active `<trade>` inside `<offers>` when parsed via `Event::Start`, so child
    // `<restrictions factions="..."/>` elements can filter player-blocked offers.
    let mut pending_trade: Option<PendingTradeOffer> = None;
    // Counters to track <construction><sequence> nesting for module detection.
    let mut in_construction: u32 = 0;
    let mut in_seq_under_construction: u32 = 0;
    // Active `<entry>` inside `<construction><sequence>` when capturing module
    // placements (macro + local position/rotation in metres) for a station.
    let mut pending_entry: Option<PendingConstructionEntry> = None;
    // Direct-child `<shields>` scope `(entity_comp_depth, shields_xml_depth)` for
    // the top entity on `stack` (ship main shield or station module shield groups).
    let mut shields_scope: Option<(u32, u32)> = None;
    // Open ship main-hull `<group>` (no `group=` attr) XML depth inside `shields_scope`,
    // so child `<modification capacity="..."/>` scales main shield capacity.
    let mut main_shield_group_xml_depth: Option<u32> = None;
    // Direct `<component class="storage">` child of a ship `(ship_open_depth, storage_comp_depth)`.
    let mut ship_storage_scope: Option<(u32, u32)> = None;
    // Direct `<cargo>` XML depth inside `ship_storage_scope`.
    let mut ship_cargo_xml_depth: Option<u32> = None;
    // Active structural station module child (`comp_depth == station.open_depth + 1`)
    // for capturing per-module `<hull value="..."/>` and installed shield generators.
    let mut pending_station_mod: Option<PendingStationMod> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                xml_depth += 1;
                let tag_name = e.name();
                match tag_name.as_ref() {
                    "connection" => {
                        // Capture `<connection connection="...">` only where needed:
                        // 1. Outside entities (`stack.is_empty()`), for zone jumpgates.
                        // 2. Directly beneath a live ship (`comp_depth == ship.open_depth`),
                        //    to record installed ship equipment sockets (engines, weapons,
                        //    turrets, shields, dockareas, bridges) without allocating
                        //    temporary Strings for deeper nested sub-trees or station parts.
                        let capture_conn = stack.is_empty()
                            || stack
                                .last()
                                .is_some_and(|p| p.kind.is_ship() && comp_depth == p.open_depth);
                        let conn_name = if capture_conn {
                            attr_str(e, "connection").map(|s| s.to_lowercase())
                        } else {
                            None
                        };
                        conn_stack.push(conn_name);
                    }
                    "component" => {
                        comp_depth += 1;
                        let class_raw = attr_raw_str(e, "class");
                        let class_ref = class_raw.as_deref();
                        let is_zone = class_ref.is_some_and(|c| c.eq_ignore_ascii_case("zone"));
                        let zone_macro = if is_zone {
                            attr_str(e, "macro")
                                .map(|m| m.to_lowercase())
                                .filter(|m| !m.is_empty())
                        } else {
                            None
                        };
                        comp_stack.push(CompFrame {
                            open_xml_depth: xml_depth,
                            offset: None,
                            has_explicit_offset: false,
                            is_zone,
                            zone_macro,
                        });
                        if class_ref.is_some_and(|c| c.eq_ignore_ascii_case("gate"))
                            && pending_gate.is_none()
                        {
                            let gate_conn = conn_stack
                                .last()
                                .and_then(|c| c.clone())
                                .unwrap_or_default();
                            let gate_id = attr_raw_str(e, "id")
                                .and_then(|s| parse_entity_id(&s))
                                .unwrap_or(0);
                            if !gate_conn.is_empty() || gate_id != 0 {
                                let macro_name =
                                    attr_str(e, "macro").unwrap_or_default().to_lowercase();
                                pending_gate = Some(PendingGate {
                                    open_depth: comp_depth,
                                    id: gate_id,
                                    gate_conn,
                                    macro_name,
                                    explicit_active: None,
                                    has_connected: false,
                                    connected_id: None,
                                });
                            }
                        }
                        if let Some(p) = build_pending_with_class(
                            e,
                            class_ref,
                            comp_depth,
                            stack.last().map(|sp| sp.id),
                        ) {
                            stack.push(p);
                        } else if let Some(station) = stack
                            .last_mut()
                            .filter(|p| p.kind == LiveObjectKind::Station)
                        {
                            apply_station_subcomponent(station, class_ref, e);
                            if comp_depth == station.open_depth + 1
                                && pending_station_mod.is_none()
                                && let Some(pm) = try_open_station_mod(
                                    station.open_depth,
                                    comp_depth,
                                    xml_depth,
                                    class_ref,
                                    e,
                                )
                            {
                                pending_station_mod = Some(pm);
                            } else if let Some(ref mut pm) = pending_station_mod
                                && pm.station_open_depth == station.open_depth
                                && comp_depth == pm.mod_comp_depth + 1
                                && class_ref
                                    .is_some_and(|c| c.eq_ignore_ascii_case("shieldgenerator"))
                                && let Some(mac) = attr_raw_str(e, "macro")
                            {
                                let mac_lc = mac.trim().to_ascii_lowercase();
                                if !mac_lc.is_empty() {
                                    pm.shield_macros.push(mac_lc);
                                }
                            }
                        } else if let Some(ship) = stack
                            .last_mut()
                            .filter(|p| p.kind.is_ship() && comp_depth == p.open_depth + 1)
                        {
                            let parent_conn = conn_stack.last().and_then(|c| c.as_deref());
                            apply_ship_subcomponent(ship, class_ref, parent_conn, e);
                            apply_ship_shield_or_storage_start(
                                ship,
                                comp_depth,
                                class_ref,
                                e,
                                &mut ship_storage_scope,
                            );
                        } else if let Some(vault) = stack.last_mut().filter(|p| p.kind.is_vault()) {
                            apply_vault_subcomponent(vault, class_ref, e);
                        }
                    }
                    "unlock" => {
                        apply_vault_unlock(stack.last_mut(), comp_depth, e);
                    }
                    "hull" => {
                        apply_hull_element(
                            stack.last_mut(),
                            &comp_stack,
                            comp_depth,
                            xml_depth,
                            pending_station_mod.as_mut(),
                            e,
                        );
                    }
                    "shields" => {
                        if shields_scope.is_none()
                            && let Some(top) = stack.last()
                            && (top.kind == LiveObjectKind::Station || top.kind.is_ship())
                            && comp_depth == top.open_depth
                            && comp_stack
                                .last()
                                .is_some_and(|f| xml_depth == f.open_xml_depth + 1)
                        {
                            shields_scope = Some((comp_depth, xml_depth));
                        }
                    }
                    "group" if shields_scope.is_some() => {
                        if let Some((ent_cd, sh_xd)) = shields_scope
                            && comp_depth == ent_cd
                            && xml_depth == sh_xd + 1
                            && let Some(top) = stack.last_mut()
                            && top.open_depth == ent_cd
                        {
                            let is_ship_main = apply_shield_group(top, e);
                            if is_ship_main {
                                main_shield_group_xml_depth = Some(xml_depth);
                            }
                        }
                    }
                    "modification" if main_shield_group_xml_depth.is_some() => {
                        if let Some(g_xd) = main_shield_group_xml_depth
                            && xml_depth == g_xd + 1
                            && let Some(top) = stack.last_mut()
                            && top.kind.is_ship()
                            && let Some(cap) = attr_raw_str(e, "capacity")
                                .and_then(|s| s.trim().parse::<f32>().ok())
                                .filter(|v| v.is_finite() && *v > 0.0)
                        {
                            top.shield_capacity_mult *= cap;
                        }
                    }
                    "cargo" if ship_storage_scope.is_some() => {
                        if ship_cargo_xml_depth.is_none()
                            && let Some((ship_od, stor_cd)) = ship_storage_scope
                            && comp_depth == stor_cd
                            && stack
                                .last()
                                .is_some_and(|p| p.kind.is_ship() && p.open_depth == ship_od)
                        {
                            ship_cargo_xml_depth = Some(xml_depth);
                        }
                    }
                    "ware" if ship_cargo_xml_depth.is_some() => {
                        if let Some((ship_od, stor_cd)) = ship_storage_scope
                            && comp_depth == stor_cd
                            && let Some(ship) = stack
                                .last_mut()
                                .filter(|p| p.kind.is_ship() && p.open_depth == ship_od)
                        {
                            apply_ship_cargo_ware(ship, e);
                        }
                    }
                    "object" => {
                        apply_gate_object_attrs(pending_gate.as_mut(), comp_depth, e);
                    }
                    "connected" => {
                        apply_gate_connected_attrs(pending_gate.as_mut(), e);
                    }
                    "offset" => {
                        if let Some(frame) = comp_stack.last()
                            && xml_depth == frame.open_xml_depth + 1
                        {
                            offset_xml_depth = Some(xml_depth);
                        } else if let Some(ref mut pe) = pending_entry
                            && xml_depth == pe.entry_xml_depth + 1
                        {
                            pe.offset_xml_depth = Some(xml_depth);
                        }
                    }
                    "position" => {
                        apply_position_attrs(comp_stack.last_mut(), offset_xml_depth, xml_depth, e);
                        if let Some(ref mut pe) = pending_entry {
                            apply_entry_position(pe, xml_depth, e);
                        }
                    }
                    "rotation" if pending_entry.is_some() => {
                        if let Some(ref mut pe) = pending_entry {
                            apply_entry_rotation(pe, xml_depth, e);
                        }
                    }
                    "quaternion" if pending_entry.is_some() => {
                        if let Some(ref mut pe) = pending_entry {
                            apply_entry_quaternion(pe, xml_depth, e);
                        }
                    }
                    "offers" => {
                        in_offers += 1;
                    }
                    "construction" => {
                        in_construction += 1;
                    }
                    "sequence" => {
                        if in_construction > 0 {
                            in_seq_under_construction += 1;
                        }
                    }
                    "entry" if in_seq_under_construction > 0 => {
                        if let Some(macro_lc) = apply_construction_entry(stack.last_mut(), e)
                            && pending_entry.is_none()
                            && stack.last().is_some_and(|p| {
                                p.kind == LiveObjectKind::Station
                                    && p.station_modules.len() < MAX_PARSED_STATION_MODULES
                            })
                        {
                            pending_entry = Some(PendingConstructionEntry {
                                entry_xml_depth: xml_depth,
                                offset_xml_depth: None,
                                macro_name: macro_lc,
                                position: Vec3::ZERO,
                                rotation: Quat::IDENTITY,
                                has_quat: false,
                            });
                        }
                    }
                    "trade" if in_offers > 0 => {
                        if pending_trade.is_none()
                            && let Some(top) = stack.last()
                            && let Some((offer, invert_faction_restriction)) =
                                parse_trade_offer(top, comp_depth, e)
                        {
                            pending_trade = Some(PendingTradeOffer {
                                trade_xml_depth: xml_depth,
                                offer,
                                invert_faction_restriction,
                                player_blocked: false,
                            });
                        }
                    }
                    "restrictions" if pending_trade.is_some() => {
                        if let Some(ref mut pt) = pending_trade {
                            apply_trade_restrictions(pt, xml_depth, e);
                        }
                    }
                    "source" => {
                        apply_source_job(stack.last_mut(), comp_depth, e);
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) => {
                let elem_depth = xml_depth + 1;
                let tag_name = e.name();
                match tag_name.as_ref() {
                    "component" => {
                        let class_raw = attr_raw_str(e, "class");
                        let class_ref = class_raw.as_deref();
                        if class_ref.is_some_and(|c| c.eq_ignore_ascii_case("gate")) {
                            let gate_conn = conn_stack
                                .last()
                                .and_then(|c| c.clone())
                                .unwrap_or_default();
                            let gate_id = attr_raw_str(e, "id")
                                .and_then(|s| parse_entity_id(&s))
                                .unwrap_or(0);
                            if !gate_conn.is_empty() || gate_id != 0 {
                                let (position, zone_macro, zone_has_save_offset) =
                                    resolve_comp_position(&comp_stack);
                                let macro_name =
                                    attr_str(e, "macro").unwrap_or_default().to_lowercase();
                                gates.push(GateRecord {
                                    id: gate_id,
                                    sector_macro: sector_macro.to_string(),
                                    gate_conn,
                                    macro_name,
                                    position,
                                    zone_macro,
                                    zone_has_save_offset,
                                    connected_id: None,
                                    state: LiveGateState {
                                        explicit_active: None,
                                        has_connected: false,
                                    },
                                });
                            }
                        } else if let Some(p) = build_pending_with_class(
                            e,
                            class_ref,
                            comp_depth + 1,
                            stack.last().map(|sp| sp.id),
                        ) {
                            let (position, zone_macro, zone_has_save_offset) =
                                resolve_comp_position(&comp_stack);
                            out.push(pending_to_record(
                                p,
                                position,
                                sector_macro,
                                zone_macro,
                                zone_has_save_offset,
                            ));
                        } else if let Some(station) = stack
                            .last_mut()
                            .filter(|p| p.kind == LiveObjectKind::Station)
                        {
                            apply_station_subcomponent(station, class_ref, e);
                            if comp_depth == station.open_depth
                                && let Some(pm) = try_open_station_mod(
                                    station.open_depth,
                                    comp_depth + 1,
                                    elem_depth,
                                    class_ref,
                                    e,
                                )
                            {
                                station.station_module_healths.push((
                                    pm.mod_id,
                                    StationModuleHealth {
                                        macro_name: pm.macro_name,
                                        hull_value: pm.hull_value,
                                        shield_macros: pm.shield_macros,
                                        shield_groups_total: 0,
                                        shield_groups_explicit: 0,
                                        shield_explicit_sum: 0.0,
                                    },
                                ));
                            } else if let Some(ref mut pm) = pending_station_mod
                                && pm.station_open_depth == station.open_depth
                                && comp_depth == pm.mod_comp_depth
                                && class_ref
                                    .is_some_and(|c| c.eq_ignore_ascii_case("shieldgenerator"))
                                && let Some(mac) = attr_raw_str(e, "macro")
                            {
                                let mac_lc = mac.trim().to_ascii_lowercase();
                                if !mac_lc.is_empty() {
                                    pm.shield_macros.push(mac_lc);
                                }
                            }
                        } else if let Some(ship) = stack
                            .last_mut()
                            .filter(|p| p.kind.is_ship() && comp_depth == p.open_depth)
                        {
                            let parent_conn = conn_stack.last().and_then(|c| c.as_deref());
                            apply_ship_subcomponent(ship, class_ref, parent_conn, e);
                            apply_ship_shield_or_storage_empty(ship, class_ref, e);
                        } else if let Some(vault) = stack.last_mut().filter(|p| p.kind.is_vault()) {
                            apply_vault_subcomponent(vault, class_ref, e);
                        }
                    }
                    "unlock" => {
                        apply_vault_unlock(stack.last_mut(), comp_depth, e);
                    }
                    "hull" => {
                        apply_hull_element(
                            stack.last_mut(),
                            &comp_stack,
                            comp_depth,
                            elem_depth,
                            pending_station_mod.as_mut(),
                            e,
                        );
                    }
                    "group" if shields_scope.is_some() => {
                        if let Some((ent_cd, sh_xd)) = shields_scope
                            && comp_depth == ent_cd
                            && elem_depth == sh_xd + 1
                            && let Some(top) = stack.last_mut()
                            && top.open_depth == ent_cd
                        {
                            apply_shield_group(top, e);
                        }
                    }
                    "modification" if main_shield_group_xml_depth.is_some() => {
                        if let Some(g_xd) = main_shield_group_xml_depth
                            && elem_depth == g_xd + 1
                            && let Some(top) = stack.last_mut()
                            && top.kind.is_ship()
                            && let Some(cap) = attr_raw_str(e, "capacity")
                                .and_then(|s| s.trim().parse::<f32>().ok())
                                .filter(|v| v.is_finite() && *v > 0.0)
                        {
                            top.shield_capacity_mult *= cap;
                        }
                    }
                    "ware" if ship_cargo_xml_depth.is_some() => {
                        if let Some((ship_od, stor_cd)) = ship_storage_scope
                            && comp_depth == stor_cd
                            && let Some(ship) = stack
                                .last_mut()
                                .filter(|p| p.kind.is_ship() && p.open_depth == ship_od)
                        {
                            apply_ship_cargo_ware(ship, e);
                        }
                    }
                    "object" => {
                        apply_gate_object_attrs(pending_gate.as_mut(), comp_depth, e);
                    }
                    "connected" => {
                        apply_gate_connected_attrs(pending_gate.as_mut(), e);
                    }
                    "offset" => {
                        // `<offset default="1"/>` (or empty `<offset/>`) as a direct
                        // child of `<component>`: lock `frame.offset = Some(Vec3::ZERO)`
                        // with `has_explicit_offset = false` so nested `<construction>` /
                        // `<movement>` offsets cannot hijack the position while static
                        // zones still pick up `zone_positions[zone_macro]` in Stage 4.
                        if let Some(frame) = comp_stack.last_mut()
                            && elem_depth == frame.open_xml_depth + 1
                            && frame.offset.is_none()
                        {
                            frame.offset = Some(Vec3::ZERO);
                        }
                    }
                    "position" => {
                        apply_position_attrs(
                            comp_stack.last_mut(),
                            offset_xml_depth,
                            elem_depth,
                            e,
                        );
                        if let Some(ref mut pe) = pending_entry {
                            apply_entry_position(pe, elem_depth, e);
                        }
                    }
                    "rotation" if pending_entry.is_some() => {
                        if let Some(ref mut pe) = pending_entry {
                            apply_entry_rotation(pe, elem_depth, e);
                        }
                    }
                    "quaternion" if pending_entry.is_some() => {
                        if let Some(ref mut pe) = pending_entry {
                            apply_entry_quaternion(pe, elem_depth, e);
                        }
                    }
                    "entry" if in_seq_under_construction > 0 => {
                        if let Some(macro_lc) = apply_construction_entry(stack.last_mut(), e)
                            && let Some(station) = stack
                                .last_mut()
                                .filter(|p| p.kind == LiveObjectKind::Station)
                            && station.station_modules.len() < MAX_PARSED_STATION_MODULES
                        {
                            station.station_modules.push(StationModulePlacement {
                                macro_name: macro_lc,
                                position: Vec3::ZERO,
                                rotation: Quat::IDENTITY,
                            });
                        }
                    }
                    "trade" if in_offers > 0 => {
                        if let Some(top) = stack.last_mut()
                            && let Some((offer, _invert)) = parse_trade_offer(top, comp_depth, e)
                        {
                            top.trade_offers.push(offer);
                        }
                    }
                    "restrictions" if pending_trade.is_some() => {
                        if let Some(ref mut pt) = pending_trade {
                            apply_trade_restrictions(pt, elem_depth, e);
                        }
                    }
                    "source" => {
                        apply_source_job(stack.last_mut(), comp_depth, e);
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => {
                let tag_name = e.name();
                match tag_name.as_ref() {
                    "connection" => {
                        conn_stack.pop();
                    }
                    "component" => {
                        if let Some(pg) = pending_gate.as_ref()
                            && pg.open_depth == comp_depth
                        {
                            let pg = pending_gate.take().unwrap();
                            let (position, zone_macro, zone_has_save_offset) =
                                resolve_comp_position(&comp_stack);
                            gates.push(GateRecord {
                                id: pg.id,
                                sector_macro: sector_macro.to_string(),
                                gate_conn: pg.gate_conn,
                                macro_name: pg.macro_name,
                                position,
                                zone_macro,
                                zone_has_save_offset,
                                connected_id: pg.connected_id,
                                state: LiveGateState {
                                    explicit_active: pg.explicit_active,
                                    has_connected: pg.has_connected,
                                },
                            });
                        }
                        if let Some(pm) = pending_station_mod.as_ref()
                            && pm.mod_comp_depth == comp_depth
                        {
                            let pm = pending_station_mod.take().unwrap();
                            if let Some(station) = stack.iter_mut().rev().find(|p| {
                                p.kind == LiveObjectKind::Station
                                    && p.open_depth == pm.station_open_depth
                            }) {
                                station.station_module_healths.push((
                                    pm.mod_id,
                                    StationModuleHealth {
                                        macro_name: pm.macro_name,
                                        hull_value: pm.hull_value,
                                        shield_macros: pm.shield_macros,
                                        shield_groups_total: 0,
                                        shield_groups_explicit: 0,
                                        shield_explicit_sum: 0.0,
                                    },
                                ));
                            }
                        }
                        if ship_storage_scope.is_some_and(|(_, scd)| scd == comp_depth) {
                            ship_storage_scope = None;
                            ship_cargo_xml_depth = None;
                        }
                        if shields_scope.is_some_and(|(ecd, _)| ecd == comp_depth) {
                            shields_scope = None;
                            main_shield_group_xml_depth = None;
                        }
                        if let Some(p) = stack.pop_if(|top| top.open_depth == comp_depth) {
                            let (position, zone_macro, zone_has_save_offset) =
                                resolve_comp_position(&comp_stack);
                            out.push(pending_to_record(
                                p,
                                position,
                                sector_macro,
                                zone_macro,
                                zone_has_save_offset,
                            ));
                        }
                        comp_stack.pop();
                        comp_depth = comp_depth.saturating_sub(1);
                    }
                    "shields" => {
                        if shields_scope.is_some_and(|(_, sxd)| sxd == xml_depth) {
                            shields_scope = None;
                            main_shield_group_xml_depth = None;
                        }
                    }
                    "group" => {
                        if main_shield_group_xml_depth == Some(xml_depth) {
                            main_shield_group_xml_depth = None;
                        }
                    }
                    "cargo" => {
                        if ship_cargo_xml_depth == Some(xml_depth) {
                            ship_cargo_xml_depth = None;
                        }
                    }
                    "offset" => {
                        if offset_xml_depth == Some(xml_depth) {
                            if let Some(frame) = comp_stack.last_mut()
                                && frame.offset.is_none()
                            {
                                frame.offset = Some(Vec3::ZERO);
                            }
                            offset_xml_depth = None;
                        }
                        if let Some(ref mut pe) = pending_entry
                            && pe.offset_xml_depth == Some(xml_depth)
                        {
                            pe.offset_xml_depth = None;
                        }
                    }
                    "entry" if pending_entry.is_some() => {
                        if pending_entry
                            .as_ref()
                            .is_some_and(|pe| pe.entry_xml_depth == xml_depth)
                            && let Some(pe) = pending_entry.take()
                            && let Some(station) = stack
                                .last_mut()
                                .filter(|p| p.kind == LiveObjectKind::Station)
                            && station.station_modules.len() < MAX_PARSED_STATION_MODULES
                        {
                            station.station_modules.push(StationModulePlacement {
                                macro_name: pe.macro_name,
                                position: pe.position,
                                rotation: pe.rotation,
                            });
                        }
                    }
                    "trade" if pending_trade.is_some() => {
                        if pending_trade
                            .as_ref()
                            .is_some_and(|pt| pt.trade_xml_depth == xml_depth)
                            && let Some(pt) = pending_trade.take()
                            && !pt.player_blocked
                            && pt.offer.amount > 0
                            && let Some(top) = stack.last_mut()
                            && comp_depth == top.open_depth
                        {
                            top.trade_offers.push(pt.offer);
                        }
                    }
                    "offers" => {
                        in_offers = in_offers.saturating_sub(1);
                        if in_offers == 0 {
                            pending_trade = None;
                        }
                    }
                    "construction" => {
                        in_construction = in_construction.saturating_sub(1);
                    }
                    "sequence" => {
                        in_seq_under_construction = in_seq_under_construction.saturating_sub(1);
                        if in_seq_under_construction == 0 {
                            pending_entry = None;
                        }
                    }
                    _ => {}
                }
                xml_depth = xml_depth.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                eprintln!(
                    "[parse] XML error in sector '{}' at byte offset {}: {}",
                    sector_macro,
                    reader.error_position(),
                    err
                );
                break;
            }
            _ => {}
        }
        buf.clear();
    }
    SectorChunkResult {
        entities: out,
        gates,
    }
}

/// Resolve the position (km), enclosing zone macro, and whether that zone had an
/// explicit save `<offset><position .../>` from the open component stack.
fn resolve_comp_position(comp_stack: &[CompFrame]) -> (Vec3, Option<String>, bool) {
    let zone_idx = comp_stack.iter().rposition(|c| c.is_zone);
    match zone_idx {
        Some(i) => {
            let pos = comp_stack[i..]
                .iter()
                .filter_map(|c| c.offset)
                .fold(Vec3::ZERO, |a, b| a + b);
            (
                pos,
                comp_stack[i].zone_macro.clone(),
                comp_stack[i].has_explicit_offset,
            )
        }
        None => {
            // No zone ancestor: skip the sector frame at index 0 (if present) so
            // docked children under a zone-less station retain their parent offset.
            let start = if comp_stack.len() > 1 { 1 } else { 0 };
            let pos = comp_stack[start..]
                .iter()
                .filter_map(|c| c.offset)
                .fold(Vec3::ZERO, |a, b| a + b);
            (pos, None, false)
        }
    }
}

fn pending_to_record(
    mut p: Pending,
    position: Vec3,
    sector_macro: &str,
    zone_macro: Option<String>,
    zone_has_save_offset: bool,
) -> EntityRecord {
    let health_state = if p.kind == LiveObjectKind::Station {
        if p.station_module_healths.is_empty() && p.hull_value.is_none() {
            None
        } else {
            let station_modules = p
                .station_module_healths
                .into_iter()
                .map(|(mod_id, mut mh)| {
                    if let Some(mid) = mod_id
                        && let Some(&(total, explicit, sum)) = p.station_shield_groups.get(&mid)
                    {
                        mh.shield_groups_total = total;
                        mh.shield_groups_explicit = explicit;
                        mh.shield_explicit_sum = sum;
                    }
                    mh
                })
                .collect();
            Some(EntityHealthState {
                hull_value: p.hull_value,
                shield_value: None,
                shield_capacity_mult: 1.0,
                ship_shield_macros: Vec::new(),
                station_modules,
            })
        }
    } else if p.kind.is_ship() {
        let hs = EntityHealthState {
            hull_value: p.hull_value,
            shield_value: p.shield_value,
            shield_capacity_mult: p.shield_capacity_mult,
            ship_shield_macros: std::mem::take(&mut p.ship_shield_macros),
            station_modules: Vec::new(),
        };
        (!hs.is_empty_for_ship()).then_some(hs)
    } else if p.kind.is_satellite() {
        p.hull_value.map(|hv| EntityHealthState {
            hull_value: Some(hv),
            ..Default::default()
        })
    } else {
        None
    };

    let ship_cargo = if p.kind.is_ship() {
        let cargo = ShipCargo {
            storage_macros: std::mem::take(&mut p.ship_storage_macros),
            items: std::mem::take(&mut p.ship_cargo_items),
        };
        (!cargo.is_empty()).then_some(cargo)
    } else {
        None
    };

    let vault_state = if p.kind.is_vault() {
        let has_unlocked_tag = p.vault_has_unlocked_tag;
        let remaining_pickups = p.vault_remaining_pickups;
        let has_data_leak = p.vault_has_data_leak;
        let is_opened = has_unlocked_tag || (remaining_pickups == 0 && !has_data_leak);
        Some(VaultState {
            kind: p.vault_kind.unwrap_or(VaultKind::DataVault),
            is_opened,
            has_unlocked_tag,
            known_to_player: p.vault_known_to_player,
            remaining_pickups,
            has_data_leak,
            blueprint_ids: std::mem::take(&mut p.vault_blueprint_ids),
        })
    } else {
        None
    };

    EntityRecord {
        id: p.id,
        parent_id: p.parent_id,
        macro_name: p.macro_name,
        code: p.code,
        kind: p.kind,
        owner: p.owner,
        position,
        sector_macro: sector_macro.to_string(),
        zone_macro,
        zone_has_save_offset,
        trade_offers: std::mem::take(&mut p.trade_offers),
        display_name_ref: p.display_name_ref.take(),
        production_module_macros: std::mem::take(&mut p.production_module_macros),
        station_modules: std::mem::take(&mut p.station_modules),
        ship_modules: std::mem::take(&mut p.ship_modules),
        is_wharf: p.is_wharf,
        is_shipyard: p.is_shipyard,
        is_trade: p.is_trade,
        is_defence: p.is_defence,
        name_index: p.name_index,
        job: p.job.take(),
        is_wreck: p.is_wreck,
        health_state,
        ship_cargo,
        vault_state,
    }
}

fn is_ship_main_shield_macro(kind: &LiveObjectKind, macro_lc: &str) -> bool {
    match kind {
        LiveObjectKind::ShipExtraLarge => has_size_token(macro_lc, "xl"),
        LiveObjectKind::ShipLarge => has_size_token(macro_lc, "l"),
        LiveObjectKind::ShipMedium => has_size_token(macro_lc, "m"),
        LiveObjectKind::ShipSmall => has_size_token(macro_lc, "s"),
        LiveObjectKind::ShipExtraSmall => {
            has_size_token(macro_lc, "xs") || has_size_token(macro_lc, "s")
        }
        LiveObjectKind::Station | LiveObjectKind::Vault | LiveObjectKind::Satellite => false,
    }
}

fn is_station_structural_module_class(class: &str) -> bool {
    let lc = class.to_ascii_lowercase();
    matches!(
        lc.as_str(),
        "production"
            | "storage"
            | "dockarea"
            | "pier"
            | "habitation"
            | "defencemodule"
            | "buildmodule"
            | "connectionmodule"
            | "ventureplatform"
            | "processingmodule"
            | "welfaremodule"
            | "radarmodule"
            | "headquarters"
    ) || lc.ends_with("module")
}

fn try_open_station_mod(
    station_open_depth: u32,
    mod_comp_depth: u32,
    mod_xml_depth: u32,
    class_raw: Option<&str>,
    e: &BytesStart<'_>,
) -> Option<PendingStationMod> {
    let class = class_raw?;
    if !is_station_structural_module_class(class) {
        return None;
    }
    let macro_name = attr_raw_str(e, "macro")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())?;
    let mod_id = attr_raw_str(e, "id").and_then(|s| parse_entity_id(&s));
    let is_wreck = attr_raw_str(e, "state")
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("wreck"));
    Some(PendingStationMod {
        station_open_depth,
        mod_comp_depth,
        mod_xml_depth,
        mod_id,
        macro_name,
        hull_value: is_wreck.then_some(0.0),
        shield_macros: Vec::new(),
    })
}

fn apply_hull_element(
    top: Option<&mut Pending>,
    comp_stack: &[CompFrame],
    comp_depth: u32,
    elem_depth: u32,
    pending_station_mod: Option<&mut PendingStationMod>,
    e: &BytesStart<'_>,
) {
    let Some(val) = attr_raw_str(e, "value")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
    else {
        return;
    };
    let Some(top) = top else {
        return;
    };
    if let Some(pm) = pending_station_mod
        && top.kind == LiveObjectKind::Station
        && top.open_depth == pm.station_open_depth
        && comp_depth == pm.mod_comp_depth
        && elem_depth == pm.mod_xml_depth + 1
    {
        pm.hull_value = Some(val);
        return;
    }
    if comp_depth == top.open_depth
        && comp_stack
            .last()
            .is_some_and(|f| elem_depth == f.open_xml_depth + 1)
    {
        top.hull_value = Some(val);
    }
}

/// Apply a `<group .../>` directly inside an entity's `<shields>` block.
/// Returns `true` if this element is a ship's main-hull `<group>` (no `group=`
/// attribute), so callers can capture nested `<modification capacity="..."/>`.
fn apply_shield_group(top: &mut Pending, e: &BytesStart<'_>) -> bool {
    let group_attr = attr_raw_str(e, "group");
    let value_attr = attr_raw_str(e, "value")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0);
    if top.kind == LiveObjectKind::Station {
        if group_attr.as_deref().is_some_and(|g| !g.is_empty())
            && let Some(ctx_id) = attr_raw_str(e, "context").and_then(|s| parse_entity_id(&s))
        {
            let entry = top
                .station_shield_groups
                .entry(ctx_id)
                .or_insert((0, 0, 0.0));
            entry.0 = entry.0.saturating_add(1);
            if let Some(v) = value_attr {
                entry.1 = entry.1.saturating_add(1);
                entry.2 += v;
            }
        }
        return false;
    }
    if !top.kind.is_ship() {
        return false;
    }

    // Ship: `<group>` WITHOUT `group=` is the main hull shield; named groups are
    // surface-element (turret/engine) shields.
    if group_attr.is_none() {
        if let Some(v) = value_attr {
            top.shield_value = Some(v);
        }
        return true;
    }
    false
}

fn apply_ship_shield_or_storage_start(
    ship: &mut Pending,
    comp_depth: u32,
    class_raw: Option<&str>,
    e: &BytesStart<'_>,
    ship_storage_scope: &mut Option<(u32, u32)>,
) {
    let Some(class) = class_raw else {
        return;
    };
    if class.eq_ignore_ascii_case("shieldgenerator") {
        if let Some(mac) = attr_raw_str(e, "macro") {
            let mac_lc = mac.trim().to_ascii_lowercase();
            if !mac_lc.is_empty() && is_ship_main_shield_macro(&ship.kind, &mac_lc) {
                ship.ship_shield_macros.push(mac_lc);
            }
        }
    } else if class.eq_ignore_ascii_case("storage") {
        if let Some(mac) = attr_raw_str(e, "macro") {
            let mac_lc = mac.trim().to_ascii_lowercase();
            if !mac_lc.is_empty() {
                ship.ship_storage_macros.push(mac_lc);
            }
        }
        *ship_storage_scope = Some((ship.open_depth, comp_depth));
    }
}

fn apply_ship_shield_or_storage_empty(
    ship: &mut Pending,
    class_raw: Option<&str>,
    e: &BytesStart<'_>,
) {
    let Some(class) = class_raw else {
        return;
    };
    if class.eq_ignore_ascii_case("shieldgenerator") {
        if let Some(mac) = attr_raw_str(e, "macro") {
            let mac_lc = mac.trim().to_ascii_lowercase();
            if !mac_lc.is_empty() && is_ship_main_shield_macro(&ship.kind, &mac_lc) {
                ship.ship_shield_macros.push(mac_lc);
            }
        }
    } else if class.eq_ignore_ascii_case("storage")
        && let Some(mac) = attr_raw_str(e, "macro")
    {
        let mac_lc = mac.trim().to_ascii_lowercase();
        if !mac_lc.is_empty() {
            ship.ship_storage_macros.push(mac_lc);
        }
    }
}

fn apply_ship_cargo_ware(ship: &mut Pending, e: &BytesStart<'_>) {
    let Some(ware_raw) = attr_raw_str(e, "ware") else {
        return;
    };
    let ware_lc = ware_raw.trim().to_ascii_lowercase();
    if ware_lc.is_empty() {
        return;
    }
    // X4 omits `amount` when `amount == 1`.
    let amount = match attr_raw_str(e, "amount") {
        Some(raw) => {
            let trimmed = raw.trim();
            trimmed
                .parse::<u64>()
                .ok()
                .or_else(|| {
                    trimmed
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .map(|v| v.round() as u64)
                })
                .unwrap_or(0)
        }
        None => 1,
    };
    if amount == 0 {
        return;
    }
    if let Some(existing) = ship
        .ship_cargo_items
        .iter_mut()
        .find(|it| it.ware_id == ware_lc)
    {
        existing.amount = existing.amount.saturating_add(amount);
    } else {
        ship.ship_cargo_items.push(CargoItem {
            ware_id: ware_lc,
            amount,
        });
    }
}

fn apply_gate_object_attrs(
    pending_gate: Option<&mut PendingGate>,
    comp_depth: u32,
    e: &BytesStart<'_>,
) {
    if let Some(pg) = pending_gate
        && pg.open_depth == comp_depth
        && let Some(active_str) = attr_str(e, "active")
    {
        if active_str == "1" || active_str.eq_ignore_ascii_case("true") {
            pg.explicit_active = Some(true);
        } else if active_str == "0" || active_str.eq_ignore_ascii_case("false") {
            pg.explicit_active = Some(false);
        }
    }
}

fn apply_gate_connected_attrs(pending_gate: Option<&mut PendingGate>, e: &BytesStart<'_>) {
    if let Some(pg) = pending_gate {
        pg.has_connected = true;
        if pg.connected_id.is_none() {
            pg.connected_id = attr_str(e, "connection").and_then(|s| parse_entity_id(&s));
        }
    }
}

fn apply_position_attrs(
    frame: Option<&mut CompFrame>,
    offset_xml_depth: Option<u32>,
    elem_depth: u32,
    e: &BytesStart<'_>,
) {
    if let (Some(frame), Some(od)) = (frame, offset_xml_depth)
        && elem_depth == od + 1
        && frame.offset.is_none()
    {
        let (mut x, mut y, mut z) = (0.0f32, 0.0f32, 0.0f32);
        for attr in e.attributes().filter_map(Result::ok) {
            match attr.key.as_ref() {
                "x" => x = attr.value.parse::<f32>().unwrap_or(0.0),
                "y" => y = attr.value.parse::<f32>().unwrap_or(0.0),
                "z" => z = attr.value.parse::<f32>().unwrap_or(0.0),
                _ => {}
            }
        }
        // X4 stores positions in metres; convert to km.
        frame.offset = Some(Vec3::new(x / 1000.0, y / 1000.0, z / 1000.0));
        frame.has_explicit_offset = true;
    }
}

fn apply_station_subcomponent(station: &mut Pending, class_raw: Option<&str>, e: &BytesStart<'_>) {
    let Some(class) = class_raw else {
        return;
    };
    if class.eq_ignore_ascii_case("buildmodule") {
        if let Some(mac) = attr_raw_str(e, "macro") {
            let mac_lc = mac.to_lowercase();
            let (w, s) = build_module_kind_with_class(&mac_lc, true);
            station.is_wharf |= w;
            station.is_shipyard |= s;
        }
    } else if class.eq_ignore_ascii_case("production") {
        if let Some(mac) = attr_raw_str(e, "macro") {
            let mac_lc = mac.to_lowercase();
            if !mac_lc.is_empty() && !station.production_module_macros.contains(&mac_lc) {
                station.production_module_macros.push(mac_lc);
            }
        }
    } else if class.eq_ignore_ascii_case("defencemodule") {
        station.is_defence = true;
    }
}

fn is_visual_ship_module_class(class: &str) -> bool {
    class.eq_ignore_ascii_case("engine")
        || class.eq_ignore_ascii_case("weapon")
        || class.eq_ignore_ascii_case("missilelauncher")
        || class.eq_ignore_ascii_case("turret")
        || class.eq_ignore_ascii_case("missileturret")
        || class.eq_ignore_ascii_case("shieldgenerator")
        || class.eq_ignore_ascii_case("dockarea")
        || class.eq_ignore_ascii_case("cockpit")
        || class.eq_ignore_ascii_case("buildmodule")
}

fn apply_ship_subcomponent(
    ship: &mut Pending,
    class_raw: Option<&str>,
    parent_conn: Option<&str>,
    e: &BytesStart<'_>,
) {
    if ship.ship_modules.len() >= MAX_PARSED_SHIP_MODULES {
        return;
    }
    let Some(class) = class_raw else {
        return;
    };
    if !is_visual_ship_module_class(class) {
        return;
    }
    let Some(parent_conn) = parent_conn.filter(|s| !s.is_empty()) else {
        return;
    };
    let Some(mac) = attr_raw_str(e, "macro") else {
        return;
    };
    let macro_lc = mac.trim().to_ascii_lowercase();
    if macro_lc.is_empty() || macro_lc.contains("_virtual_") {
        return;
    }
    let child_connection = attr_raw_str(e, "connection")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    ship.ship_modules.push(ShipModuleAttachment {
        parent_connection: parent_conn.to_string(),
        macro_name: macro_lc,
        child_connection,
    });
}

fn apply_construction_entry(top: Option<&mut Pending>, e: &BytesStart<'_>) -> Option<String> {
    let station = top.filter(|p| p.kind == LiveObjectKind::Station)?;
    let macro_val = attr_str(e, "macro")?;
    let macro_lc = macro_val.to_lowercase();
    if macro_lc.is_empty() {
        return None;
    }
    if macro_lc.contains("prod_") && !station.production_module_macros.contains(&macro_lc) {
        station.production_module_macros.push(macro_lc.clone());
    }
    let (w, s) = build_module_kind(&macro_lc);
    station.is_wharf |= w;
    station.is_shipyard |= s;
    if macro_lc.contains("defence") || macro_lc.contains("defense") {
        station.is_defence = true;
    }
    if is_trade_station_macro(&macro_lc) {
        station.is_trade = true;
    }
    Some(macro_lc)
}

fn apply_entry_position(pe: &mut PendingConstructionEntry, elem_depth: u32, e: &BytesStart<'_>) {
    if pe.offset_xml_depth == Some(elem_depth.saturating_sub(1)) {
        let (mut x, mut y, mut z) = (0.0f32, 0.0f32, 0.0f32);
        for attr in e.attributes().filter_map(Result::ok) {
            match attr.key.as_ref() {
                "x" => x = attr.value.parse::<f32>().unwrap_or(0.0),
                "y" => y = attr.value.parse::<f32>().unwrap_or(0.0),
                "z" => z = attr.value.parse::<f32>().unwrap_or(0.0),
                _ => {}
            }
        }
        if x.is_finite() && y.is_finite() && z.is_finite() {
            // Keep station-local module offsets in metres to match `.xmf` geometry space.
            pe.position = Vec3::new(x, y, z);
        }
    }
}

fn apply_entry_rotation(pe: &mut PendingConstructionEntry, elem_depth: u32, e: &BytesStart<'_>) {
    if pe.offset_xml_depth == Some(elem_depth.saturating_sub(1)) && !pe.has_quat {
        let (mut yaw, mut pitch, mut roll) = (0.0f32, 0.0f32, 0.0f32);
        for attr in e.attributes().filter_map(Result::ok) {
            match attr.key.as_ref() {
                "yaw" => yaw = attr.value.parse::<f32>().unwrap_or(0.0),
                "pitch" => pitch = attr.value.parse::<f32>().unwrap_or(0.0),
                "roll" => roll = attr.value.parse::<f32>().unwrap_or(0.0),
                _ => {}
            }
        }
        if yaw.is_finite() && pitch.is_finite() && roll.is_finite() {
            pe.rotation = Quat::from_euler(
                EulerRot::YXZ,
                yaw.to_radians(),
                pitch.to_radians(),
                roll.to_radians(),
            )
            .normalize();
        }
    }
}

fn apply_entry_quaternion(pe: &mut PendingConstructionEntry, elem_depth: u32, e: &BytesStart<'_>) {
    if pe.offset_xml_depth == Some(elem_depth.saturating_sub(1)) {
        let (mut qx, mut qy, mut qz, mut qw) = (0.0f32, 0.0f32, 0.0f32, 1.0f32);
        for attr in e.attributes().filter_map(Result::ok) {
            match attr.key.as_ref() {
                "qx" => qx = attr.value.parse::<f32>().unwrap_or(0.0),
                "qy" => qy = attr.value.parse::<f32>().unwrap_or(0.0),
                "qz" => qz = attr.value.parse::<f32>().unwrap_or(0.0),
                "qw" => qw = attr.value.parse::<f32>().unwrap_or(1.0),
                _ => {}
            }
        }
        if qx.is_finite() && qy.is_finite() && qz.is_finite() && qw.is_finite() {
            let q = Quat::from_xyzw(qx, qy, qz, qw);
            pe.rotation = if q.length_squared() > 1e-12 {
                q.normalize()
            } else {
                Quat::IDENTITY
            };
            pe.has_quat = true;
        }
    }
}

fn apply_source_job(top: Option<&mut Pending>, comp_depth: u32, e: &BytesStart<'_>) {
    if let Some(job) = attr_str(e, "job").filter(|s| !s.is_empty())
        && let Some(top) = top
        && comp_depth == top.open_depth
        && top.job.is_none()
    {
        top.job = Some(job.to_lowercase());
    }
}

struct PendingTradeOffer {
    trade_xml_depth: u32,
    offer: TradeOffer,
    invert_faction_restriction: bool,
    player_blocked: bool,
}

struct PendingConstructionEntry {
    entry_xml_depth: u32,
    offset_xml_depth: Option<u32>,
    macro_name: String,
    position: Vec3,
    rotation: Quat,
    has_quat: bool,
}

struct PendingGate {
    open_depth: u32,
    id: EntityId,
    gate_conn: String,
    macro_name: String,
    explicit_active: Option<bool>,
    has_connected: bool,
    connected_id: Option<EntityId>,
}

struct PendingStationMod {
    station_open_depth: u32,
    mod_comp_depth: u32,
    mod_xml_depth: u32,
    mod_id: Option<EntityId>,
    macro_name: String,
    hull_value: Option<f32>,
    shield_macros: Vec<String>,
}

struct Pending {
    open_depth: u32,
    id: EntityId,
    parent_id: Option<EntityId>,
    macro_name: String,
    code: Option<String>,
    kind: LiveObjectKind,
    owner: Option<String>,
    trade_offers: Vec<TradeOffer>,
    display_name_ref: Option<String>,
    production_module_macros: Vec<String>,
    station_modules: Vec<StationModulePlacement>,
    ship_modules: Vec<ShipModuleAttachment>,
    is_wharf: bool,
    is_shipyard: bool,
    is_trade: bool,
    is_defence: bool,
    name_index: Option<u32>,
    job: Option<String>,
    is_wreck: bool,
    hull_value: Option<f32>,
    shield_value: Option<f32>,
    shield_capacity_mult: f32,
    ship_shield_macros: Vec<String>,
    ship_storage_macros: Vec<String>,
    ship_cargo_items: Vec<CargoItem>,
    station_module_healths: Vec<(Option<EntityId>, StationModuleHealth)>,
    station_shield_groups: HashMap<EntityId, (u16, u16, f32)>,
    vault_kind: Option<VaultKind>,
    vault_has_unlocked_tag: bool,
    vault_known_to_player: bool,
    vault_remaining_pickups: u16,
    vault_has_data_leak: bool,
    vault_blueprint_ids: Vec<String>,
}

/// One open `<component>` while parsing. Tracks its XML element depth, its own
/// direct `<offset>` (km), whether that offset was explicitly supplied in the
/// save (vs `<offset default="1"/>`), and whether it is a zone.
struct CompFrame {
    open_xml_depth: u32,
    offset: Option<Vec3>,
    has_explicit_offset: bool,
    is_zone: bool,
    zone_macro: Option<String>,
}

fn is_trade_station_macro(macro_lc: &str) -> bool {
    macro_lc.contains("tradestation")
        || macro_lc.contains("tradingstation")
        || macro_lc.contains("trading_station")
        || macro_lc.contains("tradehub")
}

/// Classify a macro name as a wharf and/or shipyard build module, returning
/// `(is_wharf, is_shipyard)` so omni Wharf+Shipyard modules set BOTH flags.
/// Excludes equipment dock modules (`equip`).
fn build_module_kind(macro_lc: &str) -> (bool, bool) {
    build_module_kind_with_class(macro_lc, false)
}

fn build_module_kind_with_class(macro_lc: &str, is_buildmodule_class: bool) -> (bool, bool) {
    if macro_lc.contains("equip") {
        return (false, false);
    }
    let mut is_wharf = false;
    let mut is_shipyard = false;
    if is_buildmodule_class
        || macro_lc.contains("buildmodule")
        || macro_lc.contains("_bm_")
        || macro_lc.starts_with("bm_")
    {
        if macro_lc.contains("ships_s")
            || macro_lc.contains("ships_m")
            || macro_lc.contains("small")
            || macro_lc.contains("medium")
            || has_size_token(macro_lc, "s")
            || has_size_token(macro_lc, "m")
        {
            is_wharf = true;
        }
        if macro_lc.contains("ships_l")
            || macro_lc.contains("ships_xl")
            || macro_lc.contains("large")
            || macro_lc.contains("capital")
            || macro_lc.contains("carrier")
            || has_size_token(macro_lc, "l")
            || has_size_token(macro_lc, "xl")
        {
            is_shipyard = true;
        }
    }
    if macro_lc.contains("wharf") {
        is_wharf = true;
    }
    if macro_lc.contains("shipyard") {
        is_shipyard = true;
    }
    (is_wharf, is_shipyard)
}

fn has_size_token(macro_lc: &str, token: &str) -> bool {
    macro_lc
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part == token)
}

/// Zero-allocation ASCII case-insensitive substring check (`needle_lower` must be lowercase ASCII).
#[inline]
fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

#[inline]
fn ends_with_ascii_ci(haystack: &str, suffix_lower: &str) -> bool {
    let hb = haystack.as_bytes();
    let sb = suffix_lower.as_bytes();
    hb.len() >= sb.len() && hb[hb.len() - sb.len()..].eq_ignore_ascii_case(sb)
}

/// Returns `true` if `macro_name` identifies an X4 vault landmark (Data Vault,
/// Erlking Vault, or Timelines Vault) without allocating.
pub(crate) fn is_vault_macro(macro_name: &str) -> bool {
    contains_ascii_ci(macro_name, "datavault")
        || contains_ascii_ci(macro_name, "_vault_")
        || ends_with_ascii_ci(macro_name, "_vault")
}

fn classify_vault_kind(macro_name: &str) -> VaultKind {
    if contains_ascii_ci(macro_name, "erlking") {
        VaultKind::ErlkingVault
    } else if contains_ascii_ci(macro_name, "timelines") {
        VaultKind::TimelinesVault
    } else {
        VaultKind::DataVault
    }
}

fn apply_vault_unlock(top: Option<&mut Pending>, comp_depth: u32, e: &BytesStart<'_>) {
    if let Some(vault) = top.filter(|p| p.kind.is_vault() && comp_depth == p.open_depth)
        && attr_raw_str(e, "state")
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("unlocked"))
    {
        vault.vault_has_unlocked_tag = true;
    }
}

fn apply_vault_subcomponent(vault: &mut Pending, class_raw: Option<&str>, e: &BytesStart<'_>) {
    let Some(class) = class_raw else {
        return;
    };
    if class.eq_ignore_ascii_case("collectablewares")
        || class.eq_ignore_ascii_case("collectableammo")
    {
        vault.vault_remaining_pickups = vault.vault_remaining_pickups.saturating_add(1);
    } else if class.eq_ignore_ascii_case("collectableblueprints") {
        vault.vault_remaining_pickups = vault.vault_remaining_pickups.saturating_add(1);
        if let Some(bps) = attr_raw_str(e, "blueprints") {
            for tok in bps.split(|c: char| c.is_ascii_whitespace() || c == ',') {
                let bp = tok.trim();
                if bp.is_empty() {
                    continue;
                }
                let bp_lc = bp.to_ascii_lowercase();
                if !vault.vault_blueprint_ids.contains(&bp_lc) {
                    vault.vault_blueprint_ids.push(bp_lc);
                }
            }
        }
    } else if class.eq_ignore_ascii_case("signalleak") {
        vault.vault_has_data_leak = true;
    }
}

fn build_pending_with_class(
    e: &BytesStart<'_>,
    class_raw: Option<&str>,
    depth: u32,
    parent_id: Option<EntityId>,
) -> Option<Pending> {
    let class = class_raw?;
    let kind = if class.eq_ignore_ascii_case("station") {
        LiveObjectKind::Station
    } else if class.eq_ignore_ascii_case("ship_xs") {
        LiveObjectKind::ShipExtraSmall
    } else if class.eq_ignore_ascii_case("ship_s") {
        LiveObjectKind::ShipSmall
    } else if class.eq_ignore_ascii_case("ship_m") {
        LiveObjectKind::ShipMedium
    } else if class.eq_ignore_ascii_case("ship_l") {
        LiveObjectKind::ShipLarge
    } else if class.eq_ignore_ascii_case("ship_xl") {
        LiveObjectKind::ShipExtraLarge
    } else if parent_id.is_none() && class.eq_ignore_ascii_case("satellite") {
        LiveObjectKind::Satellite
    } else if class.eq_ignore_ascii_case("datavault")
        || (parent_id.is_none()
            && class.eq_ignore_ascii_case("object")
            && attr_raw_str(e, "macro")
                .as_deref()
                .is_some_and(is_vault_macro))
    {
        LiveObjectKind::Vault
    } else {
        return None;
    };
    let id_str = attr_raw_str(e, "id")?;
    let id = parse_entity_id(&id_str)?;
    let macro_name = attr_str(e, "macro").unwrap_or_else(|| class.to_string());
    let code = attr_str(e, "code").filter(|s| !s.is_empty());
    let owner = attr_str(e, "owner").filter(|s| !s.is_empty());
    let name_attr = attr_str(e, "name").filter(|s| !s.is_empty());
    let basename_attr = attr_str(e, "basename").filter(|s| !s.is_empty());
    // Stations: prefer non-empty `name=` if present, else `basename=`.
    // Ships:    use non-empty `name=`.
    let display_name_ref = name_attr.or(basename_attr);
    // `nameindex` → trailing roman numeral on generated names ("… I").
    let name_index = attr_str(e, "nameindex").and_then(|s| s.parse().ok());
    // A destroyed hull carries `state="wreck"`; live entities have no state attr.
    let is_wreck = attr_str(e, "state")
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("wreck"));

    let (vault_kind, vault_known_to_player) = if kind.is_vault() {
        let known = attr_raw_str(e, "knownto").is_some_and(|kt| {
            kt.split_whitespace()
                .any(|tok| tok.eq_ignore_ascii_case("player"))
        });
        (Some(classify_vault_kind(&macro_name)), known)
    } else {
        (None, false)
    };

    // The station's own macro can already mark it (e.g. the Xenon shipyard or
    // trading stations).
    let (mut is_wharf, mut is_shipyard) = (false, false);
    let mut is_trade = false;
    if kind == LiveObjectKind::Station {
        let macro_lc = macro_name.to_lowercase();
        let (w, s) = build_module_kind(&macro_lc);
        is_wharf |= w;
        is_shipyard |= s;
        if is_trade_station_macro(&macro_lc) {
            is_trade = true;
        }
    }

    Some(Pending {
        open_depth: depth,
        id,
        parent_id,
        macro_name,
        code,
        kind,
        owner,
        trade_offers: Vec::new(),
        display_name_ref,
        production_module_macros: Vec::new(),
        station_modules: Vec::new(),
        ship_modules: Vec::new(),
        is_wharf,
        is_shipyard,
        is_trade,
        is_defence: false,
        name_index,
        job: None,
        is_wreck,
        hull_value: None,
        shield_value: None,
        shield_capacity_mult: 1.0,
        ship_shield_macros: Vec::new(),
        ship_storage_macros: Vec::new(),
        ship_cargo_items: Vec::new(),
        station_module_healths: Vec::new(),
        station_shield_groups: HashMap::new(),
        vault_kind,
        vault_has_unlocked_tag: false,
        vault_known_to_player,
        vault_remaining_pickups: 0,
        vault_has_data_leak: false,
        vault_blueprint_ids: Vec::new(),
    })
}

fn parse_entity_id(s: &str) -> Option<EntityId> {
    let inner = s
        .strip_prefix("[0x")
        .or_else(|| s.strip_prefix("[0X"))?
        .strip_suffix(']')?;
    u64::from_str_radix(inner, 16).ok()
}

fn attr_raw_str<'a>(e: &'a BytesStart<'a>, name: &str) -> Option<std::borrow::Cow<'a, str>> {
    e.attributes()
        .filter_map(Result::ok)
        .find(|a| a.key.as_ref() == name)
        .map(|a| a.value)
}

fn attr_str(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes()
        .filter_map(Result::ok)
        .find(|a| a.key.as_ref() == name)
        .map(|a| {
            if a.value.contains('&') {
                a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .map(std::borrow::Cow::into_owned)
                    .unwrap_or_else(|_| a.value.into_owned())
            } else {
                a.value.into_owned()
            }
        })
}

fn parse_i64_attr(s: &str) -> i64 {
    s.parse::<i64>()
        .ok()
        .or_else(|| s.parse::<f64>().ok().map(|f| f.round() as i64))
        .unwrap_or(0)
}

fn parse_trade_offer(
    top: &Pending,
    comp_depth: u32,
    e: &BytesStart<'_>,
) -> Option<(TradeOffer, bool)> {
    use map_domain::world::TradeDirection;
    if comp_depth != top.open_depth {
        return None;
    }
    // Real X4 data emits exactly one of buyer= / seller=; if somehow both,
    // buyer wins (we never observed this in saves). When present, buyer=/seller=
    // must match the enclosing component's entity ID.
    let mut has_buyer = false;
    let mut has_seller = false;
    let mut ware_id: Option<String> = None;
    let mut price_cents: i64 = 0;
    // X4 omits `amount` when amount == 1 and writes explicit `amount="0"` when empty.
    let mut amount: i64 = 1;
    let mut is_supply = false;
    let mut invert_faction_restriction = false;

    for attr in e.attributes().filter_map(Result::ok) {
        match attr.key.as_ref() {
            "buyer" => {
                if parse_entity_id(&attr.value) != Some(top.id) {
                    return None;
                }
                has_buyer = true;
            }
            "seller" => {
                if parse_entity_id(&attr.value) != Some(top.id) {
                    return None;
                }
                has_seller = true;
            }
            "ware" => {
                let w = attr.value.trim().to_lowercase();
                if !w.is_empty() {
                    ware_id = Some(w);
                }
            }
            "price" => price_cents = parse_i64_attr(&attr.value),
            "amount" => amount = parse_i64_attr(&attr.value),
            "flags" => {
                for tok in attr.value.split('|').map(str::trim) {
                    if tok.eq_ignore_ascii_case("shady") {
                        return None;
                    }
                    if tok.eq_ignore_ascii_case("supplies") {
                        is_supply = true;
                    } else if tok.eq_ignore_ascii_case("invertfactionrestriction") {
                        invert_faction_restriction = true;
                    }
                }
            }
            _ => {}
        }
    }

    if amount <= 0 {
        return None;
    }

    let direction = if has_buyer {
        TradeDirection::Buy
    } else if has_seller {
        TradeDirection::Sell
    } else {
        return None;
    };
    let ware_id = ware_id?;
    Some((
        TradeOffer {
            ware_id,
            direction,
            price_cents,
            amount,
            is_supply,
        },
        invert_faction_restriction,
    ))
}

fn apply_trade_restrictions(pt: &mut PendingTradeOffer, elem_depth: u32, e: &BytesStart<'_>) {
    if elem_depth != pt.trade_xml_depth + 1 {
        return;
    }
    let Some(factions) = attr_raw_str(e, "factions") else {
        return;
    };
    let mut has_any = false;
    let mut has_player = false;
    for tok in factions
        .split(|c: char| c.is_whitespace() || c == '|')
        .filter(|s| !s.is_empty())
    {
        has_any = true;
        if tok.eq_ignore_ascii_case("player") {
            has_player = true;
        }
    }
    if pt.invert_faction_restriction {
        // Blacklist: block if player is listed.
        if has_player {
            pt.player_blocked = true;
        }
    } else {
        // Whitelist: block if restricted to specific factions excluding player.
        if has_any && !has_player {
            pt.player_blocked = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_station_and_ship_with_positions() {
        let chunk: &[u8] = br#"<component class="sector" macro="ignored">
  <component class="zone">
    <component class="station" macro="station_arg_factory_01" owner="argon" id="[0x100]">
      <offset><position x="0" y="0" z="0"/></offset>
    </component>
    <component class="ship_l" macro="ship_arg_l_destroyer_01" owner="argon" id="[0x101]">
      <offset><position x="1000" y="0" z="2000"/></offset>
    </component>
  </component>
</component>"#;

        let out = parse_sector_chunk(chunk, "macroa");
        assert_eq!(out.len(), 2);

        let station = &out[0];
        assert_eq!(station.id, 0x100);
        assert_eq!(station.kind, map_domain::world::LiveObjectKind::Station);
        assert_eq!(station.owner.as_deref(), Some("argon"));
        assert_eq!(station.sector_macro, "macroa");
        assert!((station.position.x - 0.0).abs() < 1e-3);

        let ship = &out[1];
        assert_eq!(ship.id, 0x101);
        assert_eq!(ship.kind, map_domain::world::LiveObjectKind::ShipLarge);
        assert!((ship.position.x - 1.0).abs() < 1e-3);
        assert!((ship.position.z - 2.0).abs() < 1e-3);
    }

    #[test]
    fn detects_wharf_and_shipyard_build_modules() {
        // Station A holds a shipyard module (builds L ships); station B a wharf
        // module (builds M ships). A docked ship sits inside A and must not
        // absorb the station's flag.
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="zone">
    <component class="station" macro="station_arg_shipyard" owner="argon" id="[0x100]">
      <offset><position x="0" y="0" z="0"/></offset>
      <component class="buildmodule" macro="buildmodule_gen_ships_l_macro" id="[0x150]"/>
      <component class="ship_s" macro="ship_arg_s_01" owner="argon" id="[0x160]">
        <offset><position x="0" y="0" z="0"/></offset>
      </component>
    </component>
    <component class="station" macro="station_arg_wharf" owner="argon" id="[0x200]">
      <offset><position x="0" y="0" z="0"/></offset>
      <component class="buildmodule" macro="buildmodule_gen_ships_m_dockarea_01_macro" id="[0x250]"/>
    </component>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let a = out.iter().find(|r| r.id == 0x100).unwrap();
        assert!(a.is_shipyard && !a.is_wharf);
        let docked = out.iter().find(|r| r.id == 0x160).unwrap();
        assert!(!docked.is_shipyard && !docked.is_wharf);
        let b = out.iter().find(|r| r.id == 0x200).unwrap();
        assert!(b.is_wharf && !b.is_shipyard);
    }

    #[test]
    fn detects_trade_station_by_macro() {
        // Trading station identified by its macro alone (no build module). A
        // plain factory in the same sector must not be flagged.
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="zone">
    <component class="station" macro="station_arg_tradestation_base_01_macro" owner="argon" id="[0x100]">
      <offset><position x="0" y="0" z="0"/></offset>
    </component>
    <component class="station" macro="station_gen_factory_base_01_macro" owner="argon" id="[0x200]">
      <offset><position x="0" y="0" z="0"/></offset>
    </component>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let trade = out.iter().find(|r| r.id == 0x100).unwrap();
        assert!(trade.is_trade && !trade.is_wharf && !trade.is_shipyard);
        let factory = out.iter().find(|r| r.id == 0x200).unwrap();
        assert!(!factory.is_trade);
    }

    #[test]
    fn detects_wreck_state_on_ship() {
        // A destroyed ship carries `state="wreck"`; a live one has no state attr.
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="zone">
    <component class="ship_xl" macro="ship_xen_xl_destroyer_01_a_macro" connection="space" state="wreck" owner="xenon" id="[0x100]">
      <offset><position x="0" y="0" z="0"/></offset>
    </component>
    <component class="ship_s" macro="ship_arg_s_scout_01_a_macro" owner="argon" id="[0x200]">
      <offset><position x="0" y="0" z="0"/></offset>
    </component>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let wreck = out.iter().find(|r| r.id == 0x100).unwrap();
        assert!(
            wreck.is_wreck,
            "ship with state=\"wreck\" should be flagged"
        );
        let alive = out.iter().find(|r| r.id == 0x200).unwrap();
        assert!(!alive.is_wreck, "ship with no state attr is alive");
    }

    #[test]
    fn empty_sector_returns_no_entities() {
        let chunk: &[u8] = br#"<component class="sector" macro="m"><component class="zone"></component></component>"#;
        let out = parse_sector_chunk(chunk, "m");
        assert!(out.is_empty());
    }

    #[test]
    fn nested_ship_inside_station_emits_two_records_with_parent_link() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="zone">
    <component class="station" macro="station_arg_factory_01" owner="argon" code="YIB-1" id="[0x100]">
      <offset><position x="0" y="0" z="0"/></offset>
      <connections>
        <component class="ship_xs" macro="ship_xs_drone_01" owner="argon" id="[0x200]">
          <offset><position x="500" y="0" z="0"/></offset>
        </component>
      </connections>
    </component>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        assert_eq!(out.len(), 2);

        let station = out.iter().find(|r| r.id == 0x100).unwrap();
        assert_eq!(station.parent_id, None);
        assert_eq!(station.code.as_deref(), Some("YIB-1"));
        assert_eq!(station.kind, map_domain::world::LiveObjectKind::Station);

        let drone = out.iter().find(|r| r.id == 0x200).unwrap();
        assert_eq!(drone.parent_id, Some(0x100));
        assert_eq!(
            drone.kind,
            map_domain::world::LiveObjectKind::ShipExtraSmall
        );
        // Position is captured relative to drone's own offset (parent-local).
        assert!((drone.position.x - 0.5).abs() < 1e-3);
    }

    #[test]
    fn three_level_nesting_emits_chain() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="station" macro="parent_st" owner="argon" code="P-1" id="[0x10]">
    <offset><position x="0" y="0" z="0"/></offset>
    <component class="ship_l" macro="carrier" owner="argon" code="C-1" id="[0x20]">
      <offset><position x="1000" y="0" z="0"/></offset>
      <component class="ship_xs" macro="drone" owner="argon" id="[0x30]">
        <offset><position x="100" y="0" z="0"/></offset>
      </component>
    </component>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        assert_eq!(out.len(), 3);
        let p = out.iter().find(|r| r.id == 0x10).unwrap();
        let c = out.iter().find(|r| r.id == 0x20).unwrap();
        let d = out.iter().find(|r| r.id == 0x30).unwrap();
        assert_eq!(p.parent_id, None);
        assert_eq!(c.parent_id, Some(0x10));
        assert_eq!(d.parent_id, Some(0x20));
    }

    #[test]
    fn nested_offset_does_not_overwrite_parent_position() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="station" owner="argon" id="[0xA]">
    <offset><position x="7000" y="0" z="0"/></offset>
    <component class="ship_s" owner="argon" id="[0xB]">
      <offset><position x="1" y="0" z="0"/></offset>
    </component>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let st = out.iter().find(|r| r.id == 0xA).unwrap();
        assert!((st.position.x - 7.0).abs() < 1e-3);
    }

    #[test]
    fn parses_station_trade_offers() {
        use map_domain::world::TradeDirection;
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="station" macro="st" owner="argon" id="[0x100]">
    <offset><position x="0" y="0" z="0"/></offset>
    <trade>
      <reservations>
        <reservation id="[0x900]" buyer="[0x999]" partner="[0x100]" ware="ignored" price="1" amount="1" desired="1"/>
      </reservations>
      <offers>
        <production>
          <trade id="[0x1]" buyer="[0x100]" ware="energycells" price="1092" amount="0"/>
          <trade id="[0x2]" buyer="[0x100]" ware="spices" price="2800" amount="4672" desired="4672"/>
          <trade id="[0x3]" seller="[0x100]" ware="medicalsupplies" price="7174" amount="6299"/>
        </production>
      </offers>
    </trade>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let station = out.iter().find(|r| r.id == 0x100).expect("station present");
        assert_eq!(
            station.trade_offers.len(),
            2,
            "expected 2 tradeable offers (amount=0 filtered out), got {:?}",
            station.trade_offers
        );

        assert!(
            !station
                .trade_offers
                .iter()
                .any(|o| o.ware_id == "energycells"),
            "amount=0 buy offer must be filtered out"
        );

        let sp = station
            .trade_offers
            .iter()
            .find(|o| o.ware_id == "spices")
            .unwrap();
        assert_eq!(sp.direction, TradeDirection::Buy);
        assert_eq!(sp.price_cents, 2800);
        assert_eq!(sp.amount, 4672);
        assert!(!sp.is_supply);

        let med = station
            .trade_offers
            .iter()
            .find(|o| o.ware_id == "medicalsupplies")
            .unwrap();
        assert_eq!(med.direction, TradeDirection::Sell);
        assert_eq!(med.price_cents, 7174);
        assert_eq!(med.amount, 6299);
        assert!(!med.is_supply);
    }

    #[test]
    fn filters_untradeable_shady_restricted_and_mismatched_offers_and_keeps_omitted_amount_and_supplies()
     {
        use map_domain::world::TradeDirection;
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="station" macro="st" owner="argon" id="[0x51b7]">
    <offset><position x="0" y="0" z="0"/></offset>
    <trade>
      <offers>
        <production>
          <!-- Omitted amount defaults to 1 and supplies flag sets is_supply=true -->
          <trade id="[0x1]" buyer="[0x51b7]" ware="dronecomponents" price="102800" desired="1" flags="supplies|invertfactionrestriction"><source class="production"/></trade>
          <!-- Explicit amount=0 filtered out for both Buy and Sell -->
          <trade id="[0x2]" buyer="[0x51b7]" ware="plasmaconductors" price="79869" amount="0" flags="invertfactionrestriction"><source class="production"/></trade>
          <trade id="[0x3]" seller="[0x51b7]" ware="shieldcomponents" price="26400" amount="0" flags="invertfactionrestriction"><source class="production"/></trade>
          <!-- Shady black marketeer offer filtered out even without restrictions -->
          <trade id="[0x4]" buyer="[0x51b7]" ware="majadust" price="37965" amount="168" flags="buyercargovirtual|invertfactionrestriction|shady"><source class="production"/><restrictions factions="player"/></trade>
          <trade id="[0x5]" buyer="[0x51b7]" ware="spaceweed" price="35000" amount="50" flags="shady"/>
          <!-- Inverted faction restriction (blacklist) containing player -> filtered out -->
          <trade id="[0x6]" buyer="[0x51b7]" ware="spacefuel" price="22000" amount="80" flags="invertfactionrestriction"><source class="production"/><restrictions factions="argon player"/></trade>
          <!-- Inverted faction restriction NOT containing player -> kept -->
          <trade id="[0x7]" seller="[0x51b7]" ware="energycells" price="1092" amount="500" flags="invertfactionrestriction"><source class="production"/><restrictions factions="xenon khaak"/></trade>
          <!-- Non-inverted whitelist containing player (player station self-only rule) -> kept -->
          <trade id="[0x8]" buyer="[0x51b7]" ware="hullparts" price="20900" amount="300"><source class="production"/><restrictions factions="player"/></trade>
          <!-- Non-inverted whitelist excluding player (NPC-only rule) -> filtered out -->
          <trade id="[0x9]" seller="[0x51b7]" ware="claytronics" price="204000" amount="40"><source class="production"/><restrictions factions="argon teladi"/></trade>
          <!-- Mismatched buyer/seller ID -> filtered out -->
          <trade id="[0xa]" buyer="[0x9999]" ware="microchips" price="90000" amount="10"/>
          <!-- Omitted amount on self-closing sell offer -> defaults to 1 -->
          <trade id="[0xb]" seller="[0x51b7]" ware="smartchips" price="14550"/>
        </production>
      </offers>
    </trade>
  </component>
</component>"#;

        let out = parse_sector_chunk(chunk, "m");
        let station = out
            .iter()
            .find(|r| r.id == 0x51b7)
            .expect("station present");
        let wares: Vec<&str> = station
            .trade_offers
            .iter()
            .map(|o| o.ware_id.as_str())
            .collect();
        assert_eq!(
            wares,
            vec!["dronecomponents", "energycells", "hullparts", "smartchips"],
            "unexpected kept offers: {:?}",
            station.trade_offers
        );

        let drone = &station.trade_offers[0];
        assert_eq!(drone.direction, TradeDirection::Buy);
        assert_eq!(drone.price_cents, 102800);
        assert_eq!(drone.amount, 1, "omitted amount must default to 1");
        assert!(drone.is_supply, "supplies flag must set is_supply=true");

        let ec = &station.trade_offers[1];
        assert_eq!(ec.direction, TradeDirection::Sell);
        assert_eq!(ec.price_cents, 1092);
        assert!((ec.price_cr() - 10.92).abs() < 1e-9);
        assert_eq!(ec.amount, 500);
        assert!(!ec.is_supply);

        let hp = &station.trade_offers[2];
        assert_eq!(hp.direction, TradeDirection::Buy);
        assert_eq!(hp.price_cents, 20900);
        assert_eq!(hp.amount, 300);
        assert!(!hp.is_supply);

        let sc = &station.trade_offers[3];
        assert_eq!(sc.direction, TradeDirection::Sell);
        assert_eq!(sc.price_cents, 14550);
        assert_eq!(sc.amount, 1);
        assert!(!sc.is_supply);
    }

    #[test]
    fn reservation_outside_offers_is_not_a_trade_offer() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="station" macro="st" owner="argon" id="[0x100]">
    <offset><position x="0" y="0" z="0"/></offset>
    <trade>
      <reservations>
        <reservation id="[0x900]" buyer="[0x999]" partner="[0x100]" ware="ignored" price="1" amount="1" desired="1"/>
      </reservations>
    </trade>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let station = out.iter().find(|r| r.id == 0x100).unwrap();
        assert!(station.trade_offers.is_empty());
    }

    #[test]
    fn parses_ship_name_station_basename_and_literal() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="ship_l" macro="ship_par_l_trans_container_03_a_macro"
             name="{20101,122701}" code="AKV-484" owner="alliance" id="[0x10]">
    <offset><position x="0" y="0" z="0"/></offset>
  </component>
  <component class="station" macro="station_gen_factory_base_01_macro"
             basename="{20102,1701}" code="FAR-140" owner="freesplit" id="[0x20]">
    <offset><position x="0" y="0" z="0"/></offset>
  </component>
  <component class="station" macro="station_gen_factory_base_01_macro"
             name="{20103,2001}" basename="{20103,2001}"
             code="NLK-443" owner="split" id="[0x21]">
    <offset><position x="0" y="0" z="0"/></offset>
  </component>
  <component class="ship_s" macro="ship_arg_s_scout_01_a_macro"
             name="My Best Ship" code="MBS-001" owner="player" id="[0x30]">
    <offset><position x="0" y="0" z="0"/></offset>
  </component>
  <component class="ship_xs" macro="ship_gen_xs_escapepod_01_a_macro"
             code="PXP-294" owner="paranid" id="[0x40]">
    <offset><position x="0" y="0" z="0"/></offset>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let ship_l = out.iter().find(|r| r.id == 0x10).unwrap();
        assert_eq!(ship_l.display_name_ref.as_deref(), Some("{20101,122701}"));

        let station_basename = out.iter().find(|r| r.id == 0x20).unwrap();
        assert_eq!(
            station_basename.display_name_ref.as_deref(),
            Some("{20102,1701}")
        );

        // When both name= and basename= are present, name= wins.
        let station_named = out.iter().find(|r| r.id == 0x21).unwrap();
        assert_eq!(
            station_named.display_name_ref.as_deref(),
            Some("{20103,2001}")
        );

        let renamed_ship = out.iter().find(|r| r.id == 0x30).unwrap();
        assert_eq!(
            renamed_ship.display_name_ref.as_deref(),
            Some("My Best Ship")
        );

        let pod = out.iter().find(|r| r.id == 0x40).unwrap();
        assert_eq!(pod.display_name_ref, None);
    }

    #[test]
    fn captures_name_index_and_job_source() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="ship_xl" macro="ship_arg_xl_builder_01_a_macro"
             code="XWX-653" owner="argon" id="[0x10]">
    <offset><position x="0" y="0" z="0"/></offset>
    <source job="Argon_Construction_Vessel" class="job"/>
  </component>
  <component class="station" macro="station_gen_factory_base_01_macro"
             code="BPF-030" owner="argon" nameindex="3" id="[0x20]">
    <offset><position x="0" y="0" z="0"/></offset>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let ship = out.iter().find(|r| r.id == 0x10).unwrap();
        // Job is lowercased; nameindex absent here.
        assert_eq!(ship.job.as_deref(), Some("argon_construction_vessel"));
        assert_eq!(ship.name_index, None);

        let station = out.iter().find(|r| r.id == 0x20).unwrap();
        assert_eq!(station.name_index, Some(3));
        assert_eq!(station.job, None);
    }

    #[test]
    fn captures_all_distinct_prod_modules_in_station_construction() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="station" macro="station_gen_factory_base_01_macro" id="[0x100]">
    <offset><position x="0" y="0" z="0"/></offset>
    <construction>
      <sequence>
        <entry id="[0x1]" index="1" macro="pier_spl_harbor_01_macro"/>
        <entry id="[0x2]" index="2" macro="prod_gen_energycells_macro"/>
        <entry id="[0x3]" index="3" macro="prod_gen_microchips_macro"/>
        <entry id="[0x4]" index="4" macro="prod_gen_energycells_macro"/>
        <entry id="[0x5]" index="5" macro="defence_arg_disc_01_macro"/>
      </sequence>
    </construction>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let st = out.iter().find(|r| r.id == 0x100).unwrap();
        assert_eq!(
            st.production_module_macros,
            vec![
                "prod_gen_energycells_macro".to_string(),
                "prod_gen_microchips_macro".to_string()
            ]
        );
        assert!(st.is_defence);
    }

    #[test]
    fn detects_under_construction_build_modules_in_sequence() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="station" macro="station_gen_factory_base_01_macro" owner="player" id="[0x100]">
    <offset><position x="0" y="0" z="0"/></offset>
    <construction>
      <sequence>
        <entry id="[0x1]" macro="prod_gen_energycells_macro"/>
        <entry id="[0x2]" macro="buildmodule_gen_ships_l_macro"/>
      </sequence>
    </construction>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let st = out.iter().find(|r| r.id == 0x100).unwrap();
        assert!(st.is_shipyard);
        assert!(!st.is_wharf);
    }

    #[test]
    fn no_production_module_when_none_present() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="station" macro="x" id="[0x100]">
    <offset><position x="0" y="0" z="0"/></offset>
    <construction><sequence>
      <entry id="[0x1]" macro="pier_arg_harbor_01_macro"/>
    </sequence></construction>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let st = out.iter().find(|r| r.id == 0x100).unwrap();
        assert!(st.production_module_macros.is_empty());
    }

    #[test]
    fn parses_live_gate_activation_deltas_and_connection_presence() {
        let chunk: &[u8] = br#"<component class="sector" macro="cluster_31_sector001_macro">
  <component class="zone" macro="zone001_cluster_31_sector001_macro">
    <connections>
      <connection connection="connection_ClusterGate031To601b">
        <component class="gate" macro="props_gates_anc_gate_anim_macro" connection="space" id="[0x10]">
          <offset default="1"/>
          <object active="1"/>
          <connections><connection connection="clustergate031to601b" id="[0x11]"><connected connection="[0x20]"/></connection></connections>
        </component>
      </connection>
      <connection connection="connection_clustergate008to704">
        <component class="gate" macro="props_gates_anc_gate_macro" connection="space" id="[0x12]">
          <offset default="1"/>
          <object active="0"/>
          <connections><connection connection="clustergate008to704" id="[0x13]"><connected connection="[0x21]"/></connection></connections>
        </component>
      </connection>
      <connection connection="connection_clustergate411to425">
        <component class="gate" macro="props_gates_anc_gate_anim_macro" connection="space" id="[0x14]">
          <offset default="1"/>
          <connections><connection connection="clustergate411to425" id="[0x15]"><connected connection="[0x22]"/></connection></connections>
        </component>
      </connection>
      <connection connection="connection_clustergate721to">
        <component class="gate" macro="props_gates_anc_gate_macro" connection="space" id="[0x16]">
          <offset default="1"/>
        </component>
      </connection>
    </connections>
  </component>
</component>"#;
        let res = parse_sector_chunk_full(chunk, "cluster_31_sector001_macro");
        assert_eq!(res.gates.len(), 4);

        let activated = res
            .gates
            .iter()
            .find(|g| g.gate_conn == "connection_clustergate031to601b")
            .unwrap();
        assert_eq!(activated.state.explicit_active, Some(true));
        assert!(activated.state.has_connected);

        let deactivated = res
            .gates
            .iter()
            .find(|g| g.gate_conn == "connection_clustergate008to704")
            .unwrap();
        assert_eq!(deactivated.state.explicit_active, Some(false));
        assert!(deactivated.state.has_connected);

        let inherited = res
            .gates
            .iter()
            .find(|g| g.gate_conn == "connection_clustergate411to425")
            .unwrap();
        assert_eq!(inherited.state.explicit_active, None);
        assert!(inherited.state.has_connected);

        let unlinked = res
            .gates
            .iter()
            .find(|g| g.gate_conn == "connection_clustergate721to")
            .unwrap();
        assert_eq!(unlinked.state.explicit_active, None);
        assert!(!unlinked.state.has_connected);
    }

    #[test]
    fn docked_ship_inherits_no_offers() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="station" macro="st" owner="argon" id="[0x100]">
    <offset><position x="0" y="0" z="0"/></offset>
    <trade><offers><production>
      <trade id="[0x1]" buyer="[0x100]" ware="energycells" price="1600" amount="100"/>
    </production></offers></trade>
    <connections>
      <component class="ship_xs" macro="drone" owner="argon" id="[0x200]">
        <offset><position x="0" y="0" z="0"/></offset>
      </component>
    </connections>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let drone = out.iter().find(|r| r.id == 0x200).unwrap();
        assert!(drone.trade_offers.is_empty());
        let station = out.iter().find(|r| r.id == 0x100).unwrap();
        assert_eq!(station.trade_offers.len(), 1);
    }

    #[test]
    fn parses_64bit_ids_case_insensitive_classes_and_self_closing_entities() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="zone">
    <offset><position x="5000" y="0" z="0"/></offset>
    <component class="Station" macro="st_mod_01" owner="argon" id="[0x100000001]">
      <offset><position x="1000" y="0" z="0"/></offset>
      <component class="SHIP_XS" macro="drone_01" owner="argon" id="[0X100000002]"/>
    </component>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        assert_eq!(out.len(), 2);
        let st = out.iter().find(|r| r.id == 0x1_0000_0001).unwrap();
        assert_eq!(st.kind, LiveObjectKind::Station);
        // Macro-less zone offset (5 km) + station offset (1 km) = 6 km.
        assert!((st.position.x - 6.0).abs() < 1e-3);
        assert!(st.zone_has_save_offset);

        let drone = out.iter().find(|r| r.id == 0x1_0000_0002).unwrap();
        assert_eq!(drone.kind, LiveObjectKind::ShipExtraSmall);
        assert_eq!(drone.parent_id, Some(0x1_0000_0001));
        assert!((drone.position.x - 6.0).abs() < 1e-3);
    }

    #[test]
    fn offset_default_and_nested_construction_offset_do_not_hijack_position() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="zone" macro="zone001_static_macro">
    <offset default="1"/>
    <component class="station" macro="station_gen_factory_01" id="[0x100]">
      <offset default="1"/>
      <construction>
        <sequence>
          <entry macro="sw_prod_tibanna_macro">
            <offset><position x="999000" y="888000" z="777000"/></offset>
          </entry>
        </sequence>
      </construction>
    </component>
    <component class="ship_m" macro="ship_m_01" id="[0x200]">
      <offset><position x="2000" y="3000" z="4000"></position></offset>
      <movement><offset><position x="500000" y="0" z="0"/></offset></movement>
    </component>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let st = out.iter().find(|r| r.id == 0x100).unwrap();
        assert_eq!(
            st.position,
            Vec3::ZERO,
            "nested construction offset must not hijack position"
        );
        assert!(
            !st.zone_has_save_offset,
            "static zone with <offset default=\"1\"/> must still receive zone_positions"
        );
        assert_eq!(
            st.production_module_macros,
            vec!["sw_prod_tibanna_macro".to_string()]
        );

        let ship = out.iter().find(|r| r.id == 0x200).unwrap();
        assert!((ship.position.x - 2.0).abs() < 1e-3);
        assert!((ship.position.y - 3.0).abs() < 1e-3);
        assert!((ship.position.z - 4.0).abs() < 1e-3);
    }

    #[test]
    fn omni_wharf_shipyard_equip_exclusion_and_mod_station_heuristics() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="zone">
    <component class="station" macro="station_mod_omni_01" id="[0x10]">
      <offset default="1"/>
      <component class="buildmodule" macro="buildmodule_gen_ships_s_m_l_xl_macro" id="[0x11]"/>
      <component class="production" macro="mod_prod_kyber_macro" id="[0x12]"/>
      <component class="defencemodule" macro="mod_turret_ring_01" id="[0x13]"/>
    </component>
    <component class="station" macro="station_arg_equipmentdock_01_macro" id="[0x20]">
      <offset default="1"/>
      <component class="buildmodule" macro="buildmodule_gen_equip_ships_s_macro" id="[0x21]"/>
    </component>
    <component class="station" macro="station_mod_capital_builder" id="[0x30]">
      <offset default="1"/>
      <component class="buildmodule" macro="sw_bm_capital_01_macro" id="[0x31]"/>
    </component>
    <component class="station" macro="station_generic_01" id="[0x40]">
      <offset default="1"/>
      <construction>
        <sequence>
          <entry macro="mod_defense_platform_01_macro"/>
          <entry macro="mod_tradehub_core_01_macro"/>
          <entry macro="buildmodule_mod_small_01_macro"/>
        </sequence>
      </construction>
    </component>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let omni = out.iter().find(|r| r.id == 0x10).unwrap();
        assert!(
            omni.is_wharf && omni.is_shipyard,
            "omni module must set BOTH wharf and shipyard"
        );
        assert!(omni.is_defence, "defencemodule class must flag is_defence");
        assert_eq!(omni.production_module_macros, vec!["mod_prod_kyber_macro"]);

        let equip = out.iter().find(|r| r.id == 0x20).unwrap();
        assert!(
            !equip.is_wharf && !equip.is_shipyard,
            "equipment dock must not flag as wharf/shipyard"
        );

        let cap = out.iter().find(|r| r.id == 0x30).unwrap();
        assert!(
            !cap.is_wharf && cap.is_shipyard,
            "capital buildmodule must flag shipyard"
        );

        let seq_st = out.iter().find(|r| r.id == 0x40).unwrap();
        assert!(
            seq_st.is_defence,
            "US-spelled defense entry must flag is_defence"
        );
        assert!(seq_st.is_trade, "tradehub entry must flag is_trade");
        assert!(
            seq_st.is_wharf && !seq_st.is_shipyard,
            "small token must flag wharf"
        );
    }

    #[test]
    fn docked_carrier_does_not_contaminate_host_factory_and_nested_attrs_stay_scoped() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="zone">
    <component class="station" macro="station_gen_factory_01" owner="argon" id="[0x100]">
      <offset default="1"/>
      <connections>
        <component class="ship_xl" macro="ship_arg_xl_carrier_01" owner="argon" id="[0x200]">
          <offset default="1"/>
          <component class="buildmodule" macro="buildmodule_gen_ships_s_macro" id="[0x201]"/>
          <component class="npc" id="[0x202]">
            <source job="npc_pilot_should_not_leak" class="job"/>
          </component>
          <source job="argon_carrier_patrol" class="job"/>
        </component>
        <component class="buildstorage" id="[0x300]">
          <trade><offers><production>
            <trade id="[0x1]" buyer="[0x300]" ware="hullparts" price="250.5" amount="100.0"/>
          </production></offers></trade>
        </component>
      </connections>
      <trade>
        <offers>
          <production>
            <offers><trade id="[0x2]" seller="[0x100]" ware="energycells" price="16.4" amount="500.6" desired="1000.2"/></offers>
          </production>
        </offers>
      </trade>
    </component>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let factory = out.iter().find(|r| r.id == 0x100).unwrap();
        assert!(
            !factory.is_wharf && !factory.is_shipyard,
            "docked carrier buildmodule must NOT contaminate host factory"
        );
        assert_eq!(factory.job, None);
        // Only the station's own offer should be recorded (not buildstorage's), with float fallback.
        assert_eq!(factory.trade_offers.len(), 1);
        assert_eq!(factory.trade_offers[0].ware_id, "energycells");
        assert_eq!(factory.trade_offers[0].price_cents, 16);
        assert_eq!(factory.trade_offers[0].amount, 501);
        assert!(!factory.trade_offers[0].is_supply);

        let carrier = out.iter().find(|r| r.id == 0x200).unwrap();
        assert_eq!(
            carrier.job.as_deref(),
            Some("argon_carrier_patrol"),
            "nested npc <source job> must not hijack carrier job"
        );
    }

    #[test]
    fn unescapes_xml_entities_and_filters_empty_name_before_basename() {
        let chunk: &[u8] = br#"<component class="sector" macro="m">
  <component class="station" macro="st" name="" basename="Hatikvah&apos;s &amp; &quot;Friends&quot;" id="[0x10]">
    <offset default="1"/>
  </component>
  <component class="ship_s" macro="sh" name="Rock &amp; Roll &lt;1&gt;" id="[0x20]">
    <offset default="1"/>
  </component>
</component>"#;
        let out = parse_sector_chunk(chunk, "m");
        let st = out.iter().find(|r| r.id == 0x10).unwrap();
        assert_eq!(
            st.display_name_ref.as_deref(),
            Some("Hatikvah's & \"Friends\"")
        );
        let sh = out.iter().find(|r| r.id == 0x20).unwrap();
        assert_eq!(sh.display_name_ref.as_deref(), Some("Rock & Roll <1>"));
    }

    #[test]
    fn captures_dynamic_md_gates_with_id_position_and_connected_target() {
        let chunk: &[u8] = br#"<component class="sector" macro="swi_sector_01">
  <component class="zone" macro="tempzone">
    <offset><position x="50000" y="0" z="-20000"/></offset>
    <connections>
      <connection connection="gates">
        <component class="gate" macro="Props_Gates_Mod_Gate_01" id="[0x100000010]">
          <offset><position x="1000" y="2000" z="3000"/></offset>
          <object active="1"/>
          <connections>
            <connection connection="gate_a" id="[0x100000011]">
              <connected connection="[0x200000011]"/>
            </connection>
          </connections>
        </component>
      </connection>
      <connection connection="gates">
        <component class="gate" macro="Props_Gates_Mod_Gate_02" id="[0x100000020]">
          <offset><position x="-4000" y="0" z="5000"/></offset>
          <object active="0"/>
          <connections>
            <connection connection="gate_b" id="[0x100000021]">
              <connected connection="[0x300000021]"/>
            </connection>
          </connections>
        </component>
      </connection>
    </connections>
  </component>
</component>"#;
        let res = parse_sector_chunk_full(chunk, "swi_sector_01");
        assert_eq!(res.gates.len(), 2);

        let g1 = res.gates.iter().find(|g| g.id == 0x1_0000_0010).unwrap();
        assert_eq!(g1.gate_conn, "gates");
        assert_eq!(g1.macro_name, "props_gates_mod_gate_01");
        assert_eq!(g1.connected_id, Some(0x2_0000_0011));
        assert!(g1.zone_has_save_offset);
        assert!((g1.position.x - 51.0).abs() < 1e-3);
        assert!((g1.position.y - 2.0).abs() < 1e-3);
        assert!((g1.position.z - (-17.0)).abs() < 1e-3);
        assert_eq!(g1.state.explicit_active, Some(true));
        assert!(g1.state.has_connected);

        let g2 = res.gates.iter().find(|g| g.id == 0x1_0000_0020).unwrap();
        assert_eq!(g2.gate_conn, "gates");
        assert_eq!(g2.connected_id, Some(0x3_0000_0021));
        assert!((g2.position.x - 46.0).abs() < 1e-3);
        assert_eq!(g2.state.explicit_active, Some(false));
    }

    #[test]
    fn captures_station_module_placements_with_positions_rotations_and_ignores_upgrades() {
        let chunk: &[u8] = br#"<component class="sector" macro="sec_01">
  <component class="station" macro="station_gen_factory_base_01_macro" id="[0x500]">
    <offset><position x="10000" y="0" z="0"/></offset>
    <construction>
      <sequence>
        <entry id="[0x501]" index="1" macro="pier_spl_harbor_01_macro">
          <offset>
            <position x="-4.05" y="-632.3" z="77.28"/>
            <rotation yaw="30"/>
          </offset>
          <upgrades>
            <offset><position x="9999" y="9999" z="9999"/></offset>
          </upgrades>
        </entry>
        <entry id="[0x502]" index="2" macro="prod_gen_energycells_macro">
          <offset>
            <position x="500" z="-250"/>
            <quaternion qx="0" qy="0.7071068" qz="0" qw="0.7071068"/>
          </offset>
        </entry>
        <entry id="[0x503]" index="3" macro="defence_spl_disc_01_macro"/>
      </sequence>
    </construction>
  </component>
</component>"#;

        let out = parse_sector_chunk(chunk, "sec_01");
        assert_eq!(out.len(), 1);
        let st = &out[0];
        assert_eq!(st.station_modules.len(), 3);
        assert!(st.is_defence);
        assert_eq!(
            st.production_module_macros,
            vec!["prod_gen_energycells_macro"]
        );

        assert_eq!(st.station_modules[0].macro_name, "pier_spl_harbor_01_macro");
        assert!((st.station_modules[0].position.x - (-4.05)).abs() < 1e-3);
        assert!((st.station_modules[0].position.y - (-632.3)).abs() < 1e-3);
        assert!((st.station_modules[0].position.z - 77.28).abs() < 1e-3);
        // +30 deg yaw rotates (0,0,200) -> (+100, 0, +173.205)
        let rot_v = st.station_modules[0].rotation * Vec3::new(0.0, 0.0, 200.0);
        assert!((rot_v.x - 100.0).abs() < 1e-2);
        assert!((rot_v.z - 173.205).abs() < 1e-2);

        assert_eq!(
            st.station_modules[1].macro_name,
            "prod_gen_energycells_macro"
        );
        assert!((st.station_modules[1].position.x - 500.0).abs() < 1e-3);
        assert!((st.station_modules[1].position.z - (-250.0)).abs() < 1e-3);
        let rot_q = st.station_modules[1].rotation * Vec3::new(0.0, 0.0, 10.0);
        assert!((rot_q.x - 10.0).abs() < 1e-2);

        assert_eq!(
            st.station_modules[2].macro_name,
            "defence_spl_disc_01_macro"
        );
        assert_eq!(st.station_modules[2].position, Vec3::ZERO);
    }

    #[test]
    fn parses_direct_ship_equipment_modules_and_skips_virtual_and_nested_children() {
        let xml = br#"
        <component class="sector" macro="cluster_01_sector001_macro" id="[0x1]">
          <connections>
            <connection connection="zones">
              <component class="zone" macro="zone001_macro" id="[0x2]">
                <connections>
                  <connection connection="ships">
                    <component class="ship_l" macro="ship_arg_l_destroyer_01_a_macro" code="ABC-123" owner="argon" id="[0x500]">
                      <connections>
                        <connection connection="con_engine_01">
                          <component class="engine" macro="engine_arg_l_allround_01_mk1_macro" connection="EngineConnection01" id="[0x501]"/>
                        </connection>
                        <connection connection="con_turret_002">
                          <component class="turret" macro="turret_arg_m_laser_01_mk1_macro" connection="con_laser_turret_01" id="[0x502]">
                            <connections>
                              <connection connection="nested_inner">
                                <component class="weapon" macro="should_not_capture_nested_macro" id="[0x503]"/>
                              </connection>
                            </connections>
                          </component>
                        </connection>
                        <connection connection="con_cockpit">
                          <component class="cockpit" macro="bridge_arg_l_01_macro" connection="con_cockpit" id="[0x504]">
                            <connections>
                              <connection connection="entities">
                                <component class="npc" macro="character_argon_male_01_macro" id="[0x505]"/>
                              </connection>
                            </connections>
                          </component>
                        </connection>
                        <connection connection="con_cockpit_virtual">
                          <component class="cockpit" macro="cockpit_gen_virtual_01_macro" connection="ship" id="[0x506]"/>
                        </connection>
                        <connection connection="con_storage01">
                          <component class="storage" macro="storage_arg_l_destroyer_01_a_macro" connection="shipconnection" id="[0x507]"/>
                        </connection>
                        <connection connection="con_dockarea_arg_s_ship_03">
                          <component class="dockarea" macro="dockarea_arg_s_ship_03_macro" connection="connection01" id="[0x508]"/>
                        </connection>
                      </connections>
                    </component>
                  </connection>
                </connections>
              </component>
            </connection>
          </connections>
        </component>
        "#;

        let recs = parse_sector_chunk(xml, "cluster_01_sector001_macro");
        assert_eq!(recs.len(), 1);
        let ship = &recs[0];
        assert_eq!(ship.id, 0x500);
        assert_eq!(ship.ship_modules.len(), 4);
        assert_eq!(
            ship.ship_modules[0],
            ShipModuleAttachment {
                parent_connection: "con_engine_01".into(),
                macro_name: "engine_arg_l_allround_01_mk1_macro".into(),
                child_connection: "engineconnection01".into(),
            }
        );
        assert_eq!(
            ship.ship_modules[1],
            ShipModuleAttachment {
                parent_connection: "con_turret_002".into(),
                macro_name: "turret_arg_m_laser_01_mk1_macro".into(),
                child_connection: "con_laser_turret_01".into(),
            }
        );
        assert_eq!(
            ship.ship_modules[2],
            ShipModuleAttachment {
                parent_connection: "con_cockpit".into(),
                macro_name: "bridge_arg_l_01_macro".into(),
                child_connection: "con_cockpit".into(),
            }
        );
        assert_eq!(
            ship.ship_modules[3],
            ShipModuleAttachment {
                parent_connection: "con_dockarea_arg_s_ship_03".into(),
                macro_name: "dockarea_arg_s_ship_03_macro".into(),
                child_connection: "connection01".into(),
            }
        );
    }

    #[test]
    fn parses_ship_hull_shields_cargo_and_station_module_health_with_docked_isolation() {
        let chunk: &[u8] = br#"<component class="sector" macro="sec_m">
  <component class="zone">
    <offset><position x="0" y="0" z="0"/></offset>
    <component class="ship_xl" macro="ship_par_xl_builder_01_a_macro" owner="paranid" id="[0x100]">
      <offset><position x="0" y="0" z="0"/></offset>
      <hull value="116576.5"/>
      <shields>
        <group group="group_turret_01" value="500"/>
        <group value="120000">
          <modification ware="mod_shield_capacity_01_mk1" capacity="1.07"/>
        </group>
      </shields>
      <connections>
        <connection connection="con_shieldgen_m_001">
          <component class="shieldgenerator" macro="shield_par_m_standard_02_mk1_macro" id="[0x101]"/>
        </connection>
        <connection connection="con_shieldgen_xl_01">
          <component class="shieldgenerator" macro="shield_par_xl_standard_01_mk1_macro" id="[0x102]"/>
        </connection>
        <connection connection="con_shieldgen_xl_02">
          <component class="shieldgenerator" macro="shield_par_xl_standard_01_mk1_macro" id="[0x103]">
            <offset default="1"/>
          </component>
        </connection>
        <connection connection="con_storage_01">
          <component class="storage" macro="storage_par_xl_builder_01_a_macro" id="[0x104]">
            <cargo>
              <ware ware="HullParts" amount="300"/>
              <ware ware="energycells"/>
              <ware ware="emptyware" amount="0"/>
            </cargo>
          </component>
        </connection>
      </connections>
    </component>
    <component class="station" macro="station_gen_factory_base_01_macro" owner="argon" id="[0x200]">
      <offset><position x="0" y="0" z="0"/></offset>
      <shields>
        <group context="[0x201]"/>
        <group context="[0x201]" group="left_01" value="0"/>
        <group context="[0x201]" group="right_01"/>
      </shields>
      <connections>
        <connection connection="modules">
          <component class="production" macro="prod_gen_hullparts_macro" id="[0x201]">
            <hull value="117286.5"/>
            <connections>
              <connection connection="con_shieldgen_001">
                <component class="shieldgenerator" macro="shield_arg_m_standard_02_mk1_macro" id="[0x211]"/>
              </connection>
              <connection connection="con_shieldgen_002">
                <component class="shieldgenerator" macro="shield_arg_m_standard_02_mk1_macro" id="[0x212]">
                  <offset default="1"/>
                </component>
              </connection>
            </connections>
          </component>
        </connection>
        <connection connection="modules">
          <component class="dockarea" macro="dockarea_arg_m_station_01_macro" id="[0x202]">
            <connections>
              <connection connection="dockingbay">
                <component class="ship_s" macro="ship_arg_s_fighter_01_a_macro" owner="argon" id="[0x300]">
                  <hull value="400"/>
                  <connections>
                    <connection connection="con_shield_01">
                      <component class="shieldgenerator" macro="shield_arg_s_standard_01_mk2_macro" id="[0x301]"/>
                    </connection>
                  </connections>
                </component>
              </connection>
            </connections>
          </component>
        </connection>
      </connections>
    </component>
  </component>
</component>"#;

        let out = parse_sector_chunk(chunk, "sec_m");
        let xl = out.iter().find(|r| r.id == 0x100).expect("xl ship");
        let xl_h = xl.health_state.as_ref().expect("xl health");
        assert_eq!(xl_h.hull_value, Some(116576.5));
        assert_eq!(xl_h.shield_value, Some(120000.0));
        assert!((xl_h.shield_capacity_mult - 1.07).abs() < 1e-5);
        assert_eq!(
            xl_h.ship_shield_macros,
            vec![
                "shield_par_xl_standard_01_mk1_macro".to_string(),
                "shield_par_xl_standard_01_mk1_macro".to_string()
            ],
            "XL ship must include only XL main shields, excluding M turret shields"
        );
        let xl_cargo = xl.ship_cargo.as_ref().expect("xl cargo");
        assert_eq!(
            xl_cargo.storage_macros,
            vec!["storage_par_xl_builder_01_a_macro".to_string()]
        );
        assert_eq!(
            xl_cargo.items,
            vec![
                CargoItem {
                    ware_id: "hullparts".into(),
                    amount: 300
                },
                CargoItem {
                    ware_id: "energycells".into(),
                    amount: 1
                },
            ]
        );

        let st = out.iter().find(|r| r.id == 0x200).expect("station");
        assert!(st.ship_cargo.is_none());
        let st_h = st.health_state.as_ref().expect("station health");
        assert_eq!(st_h.station_modules.len(), 2);
        let prod = &st_h.station_modules[0];
        assert_eq!(prod.macro_name, "prod_gen_hullparts_macro");
        assert_eq!(prod.hull_value, Some(117286.5));
        assert_eq!(prod.shield_macros.len(), 2);
        assert_eq!(prod.shield_groups_total, 2);
        assert_eq!(prod.shield_groups_explicit, 1);
        assert_eq!(prod.shield_explicit_sum, 0.0);

        let dock = &st_h.station_modules[1];
        assert_eq!(dock.macro_name, "dockarea_arg_m_station_01_macro");
        assert_eq!(
            dock.hull_value, None,
            "docked fighter hull must not leak into station dockarea"
        );
        assert!(
            dock.shield_macros.is_empty(),
            "docked fighter shieldgenerator must not leak into station dockarea"
        );

        let docked = out.iter().find(|r| r.id == 0x300).expect("docked fighter");
        let docked_h = docked.health_state.as_ref().expect("docked health");
        assert_eq!(docked_h.hull_value, Some(400.0));
        assert_eq!(
            docked_h.ship_shield_macros,
            vec!["shield_arg_s_standard_01_mk2_macro".to_string()]
        );
    }

    #[test]
    fn parses_data_erlking_and_timelines_vaults_and_open_close_state() {
        let chunk = br#"<component class="sector" macro="cluster_01_sector001_macro">
  <connections>
    <connection connection="zones">
      <component class="zone" macro="zone001_cluster_01_sector001_macro">
        <offset>
          <position x="50000" y="1000" z="-20000"/>
        </offset>
        <connections>
          <!-- 1. Closed Data Vault (unseen, 2 pickups + signalleak) -->
          <connection connection="objects">
            <component class="datavault" macro="landmarks_vault_01_macro" code="KHM-143" owner="ownerless" id="[0x8572]">
              <offset><position x="1000" y="0" z="2000"/></offset>
              <connections>
                <connection connection="connection_pickup01">
                  <component class="collectablewares" macro="props_sm_container_xs_wares_macro" id="[0x8573]"/>
                </connection>
                <connection connection="connection_pickup02">
                  <component class="collectableammo" macro="props_sm_container_xs_ammo_macro" id="[0x8574]">
                    <unlock state="unlocked"/>
                  </component>
                </connection>
                <connection connection="connection_info">
                  <component class="signalleak" macro="dataleak_xs_vault_01_macro" type="data" id="[0x8575]"/>
                </connection>
                <connection connection="connection_repairpanel01">
                  <component class="destructible" macro="interactive_repairpanel_01_macro" id="[0x8576]"/>
                </connection>
              </connections>
            </component>
          </connection>

          <!-- 2. Opened Data Vault (<unlock state="unlocked"/>, 0 pickups, 0 signalleak) -->
          <connection connection="objects">
            <component class="datavault" macro="landmarks_vault_02_macro" code="GTW-678" owner="ownerless" knownto="player" id="[0x8580]">
              <offset><position x="-5000" y="0" z="3000"/></offset>
              <unlock state="unlocked"/>
              <removed><connection macro="connection_pickup01"/></removed>
            </component>
          </connection>

          <!-- 3. Discovered-but-closed Data Vault (knownto="player" + unlooted pickup + leak) -->
          <connection connection="objects">
            <component class="datavault" macro="landmarks_vault_03_macro" code="XYZ-111" owner="ownerless" knownto="argon PLAYER" id="[0x8590]">
              <connections>
                <connection connection="connection_pickup01">
                  <component class="collectablewares" macro="props_sm_container_xs_wares_macro" id="[0x8591]"/>
                </connection>
                <connection connection="connection_info">
                  <component class="signalleak" macro="dataleak_xs_vault_01_macro" type="data" id="[0x8592]"/>
                </connection>
              </connections>
            </component>
          </connection>

          <!-- 4. Closed Erlking Vault (class="object", no <offset> -> inherits zone offset, blueprints + wares) -->
          <connection connection="objects">
            <component class="object" macro="landmarks_erlking_vault_01_macro" code="LHT-192" owner="ownerless" id="[0x30113]">
              <source entry="erlking_blueprint_1" class="godobject"/>
              <connections>
                <connection connection="connection_pickup01">
                  <component class="collectableblueprints" macro="props_sm_container_xs_wares_macro" blueprints="Engine_Pir_XL_Battleship_01_Allround_01_Mk1 engine_pir_xl_battleship_01_allround_01_mk1 shield_pir_xl_battleship_01_standard_01_mk1" id="[0x30114]"/>
                </connection>
                <connection connection="connection_pickup02">
                  <component class="collectablewares" macro="props_sm_container_xs_wares_macro" id="[0x30115]"/>
                </connection>
              </connections>
            </component>
          </connection>

          <!-- 5. Opened Erlking Vault (0 remaining pickups, no <unlock> tag) -->
          <connection connection="objects">
            <component class="object" macro="landmarks_erlking_vault_02_macro" code="LHT-193" owner="ownerless" knownto="player" id="[0x30120]">
              <source entry="erlking_blueprint_2" class="godobject"/>
              <connections>
                <connection connection="connection_repairpanel01">
                  <component class="destructible" macro="interactive_repairpanel_01_macro" id="[0x30121]"/>
                </connection>
              </connections>
            </component>
          </connection>

          <!-- 6. Timelines Vault -->
          <connection connection="objects">
            <component class="object" macro="landmarks_timelines_vault_01_macro" code="TIM-001" owner="ownerless" id="[0x40001]">
              <connections>
                <connection connection="connection_pickup01">
                  <component class="collectablewares" macro="props_sm_container_xs_wares_macro" id="[0x40002]"/>
                </connection>
              </connections>
            </component>
          </connection>

          <!-- 7. Non-vault object (must be ignored) -->
          <connection connection="objects">
            <component class="object" macro="eq_arg_satellite_01_macro" owner="player" id="[0x50001]"/>
          </connection>
        </connections>
      </component>
    </connection>
  </connections>
</component>"#;

        let out = parse_sector_chunk(chunk, "cluster_01_sector001_macro");
        assert_eq!(out.len(), 6, "satellite must be skipped, 6 vaults parsed");

        // 1. Closed Data Vault (child <unlock> must NOT mark vault unlocked)
        let v1 = out
            .iter()
            .find(|r| r.id == 0x8572)
            .expect("closed data vault");
        assert_eq!(v1.kind, LiveObjectKind::Vault);
        assert_eq!(v1.code.as_deref(), Some("KHM-143"));
        assert!((v1.position - Vec3::new(51.0, 1.0, -18.0)).length() < 1e-4);
        assert!(v1.health_state.is_none());
        assert!(v1.ship_cargo.is_none());
        let vs1 = v1.vault_state.as_ref().expect("v1 vault_state");
        assert_eq!(vs1.kind, VaultKind::DataVault);
        assert!(!vs1.is_opened);
        assert!(!vs1.has_unlocked_tag);
        assert!(!vs1.known_to_player);
        assert_eq!(vs1.remaining_pickups, 2);
        assert!(vs1.has_data_leak);
        assert!(vs1.blueprint_ids.is_empty());

        // 2. Opened Data Vault
        let v2 = out
            .iter()
            .find(|r| r.id == 0x8580)
            .expect("opened data vault");
        let vs2 = v2.vault_state.as_ref().expect("v2 vault_state");
        assert_eq!(vs2.kind, VaultKind::DataVault);
        assert!(vs2.is_opened);
        assert!(vs2.has_unlocked_tag);
        assert!(vs2.known_to_player);
        assert_eq!(vs2.remaining_pickups, 0);
        assert!(!vs2.has_data_leak);

        // 3. Discovered-but-closed Data Vault
        let v3 = out
            .iter()
            .find(|r| r.id == 0x8590)
            .expect("known closed data vault");
        let vs3 = v3.vault_state.as_ref().expect("v3 vault_state");
        assert_eq!(vs3.kind, VaultKind::DataVault);
        assert!(!vs3.is_opened);
        assert!(!vs3.has_unlocked_tag);
        assert!(vs3.known_to_player);
        assert_eq!(vs3.remaining_pickups, 1);
        assert!(vs3.has_data_leak);

        // 4. Closed Erlking Vault (zone-inherited position + deduplicated lowercase blueprints)
        let v4 = out
            .iter()
            .find(|r| r.id == 0x30113)
            .expect("closed erlking vault");
        assert_eq!(v4.kind, LiveObjectKind::Vault);
        assert!((v4.position - Vec3::new(50.0, 1.0, -20.0)).length() < 1e-4);
        assert!(v4.zone_has_save_offset);
        assert_eq!(
            v4.zone_macro.as_deref(),
            Some("zone001_cluster_01_sector001_macro")
        );
        let vs4 = v4.vault_state.as_ref().expect("v4 vault_state");
        assert_eq!(vs4.kind, VaultKind::ErlkingVault);
        assert!(!vs4.is_opened);
        assert!(!vs4.has_unlocked_tag);
        assert!(!vs4.known_to_player);
        assert_eq!(vs4.remaining_pickups, 2);
        assert!(!vs4.has_data_leak);
        assert_eq!(
            vs4.blueprint_ids,
            vec![
                "engine_pir_xl_battleship_01_allround_01_mk1".to_string(),
                "shield_pir_xl_battleship_01_standard_01_mk1".to_string(),
            ]
        );

        // 5. Opened Erlking Vault (0 remaining pickups, no leak, no <unlock>)
        let v5 = out
            .iter()
            .find(|r| r.id == 0x30120)
            .expect("opened erlking vault");
        let vs5 = v5.vault_state.as_ref().expect("v5 vault_state");
        assert_eq!(vs5.kind, VaultKind::ErlkingVault);
        assert!(vs5.is_opened);
        assert!(!vs5.has_unlocked_tag);
        assert!(vs5.known_to_player);
        assert_eq!(vs5.remaining_pickups, 0);
        assert!(!vs5.has_data_leak);

        // 6. Timelines Vault
        let v6 = out
            .iter()
            .find(|r| r.id == 0x40001)
            .expect("timelines vault");
        let vs6 = v6.vault_state.as_ref().expect("v6 vault_state");
        assert_eq!(vs6.kind, VaultKind::TimelinesVault);
        assert!(!vs6.is_opened);
        assert_eq!(vs6.remaining_pickups, 1);

        // Helper unit assertions
        assert!(is_vault_macro("landmarks_vault_01_macro"));
        assert!(is_vault_macro("LANDMARKS_ERLKING_VAULT_05_MACRO"));
        assert!(is_vault_macro("mod_custom_datavault_01"));
        assert!(is_vault_macro("mod_custom_vault"));
        assert!(!is_vault_macro("eq_arg_satellite_01_macro"));
        assert!(!is_vault_macro("station_arg_factory_01_macro"));
    }

    #[test]
    fn parses_satellites_start_empty_damaged_undamaged_zone_offset_and_skips_nested() {
        let chunk = br#"<component class="sector" macro="cluster_01_sector001_macro" id="[0x1]">
  <connections>
    <connection connection="zones">
      <component class="zone" macro="zone001_cluster_01_sector001_macro" id="[0x10]">
        <offset><position x="50000" y="1000" z="-20000"/></offset>
        <connections>
          <!-- 1. Undamaged Standard Satellite (Event::Start, explicit offset + bogus shields ignored) -->
          <connection connection="space">
            <component class="satellite" macro="eq_arg_satellite_01_macro" connection="space" code="TYW-579" owner="player" knownto="player" id="[0x5078]">
              <offset><position x="2500" y="500" z="3000"/></offset>
              <shields>
                <group value="999"/>
              </shields>
            </component>
          </connection>

          <!-- 2. Damaged Advanced Satellite (Event::Start, direct <hull value>, inherits zone offset) -->
          <connection connection="space">
            <component class="satellite" macro="eq_arg_satellite_02_macro" connection="space" code="ADV-102" owner="player" id="[0x5079]">
              <hull value="142.5"/>
            </component>
          </connection>

          <!-- 3. Self-closing Satellite (Event::Empty, inherits zone offset) -->
          <connection connection="space">
            <component class="satellite" macro="eq_arg_satellite_01_macro" connection="space" code="EMP-003" owner="argon" id="[0x507a]"/>
          </connection>

          <!-- 4. Ship carrying a nested/child satellite (nested satellite MUST be ignored) -->
          <connection connection="ships">
            <component class="ship_s" macro="ship_arg_s_scout_01_a_macro" code="SCT-001" owner="player" id="[0x6000]">
              <offset><position x="1000" y="0" z="0"/></offset>
              <connections>
                <connection connection="space">
                  <component class="satellite" macro="eq_arg_satellite_01_macro" code="NEST-1" owner="player" id="[0x6001]"/>
                </connection>
              </connections>
            </component>
          </connection>
        </connections>
      </component>
    </connection>
  </connections>
</component>"#;

        let out = parse_sector_chunk(chunk, "cluster_01_sector001_macro");
        assert_eq!(
            out.len(),
            4,
            "expected 3 top-level satellites + 1 ship (nested satellite ignored)"
        );

        let s1 = out.iter().find(|r| r.id == 0x5078).expect("std satellite");
        assert_eq!(s1.kind, LiveObjectKind::Satellite);
        assert_eq!(s1.macro_name, "eq_arg_satellite_01_macro");
        assert_eq!(s1.code.as_deref(), Some("TYW-579"));
        assert_eq!(s1.owner.as_deref(), Some("player"));
        assert!(s1.parent_id.is_none());
        assert!((s1.position - Vec3::new(52.5, 1.5, -17.0)).length() < 1e-4);
        assert!(s1.zone_has_save_offset);
        assert_eq!(
            s1.zone_macro.as_deref(),
            Some("zone001_cluster_01_sector001_macro")
        );
        assert!(
            s1.health_state.is_none(),
            "undamaged satellite must not allocate health_state"
        );
        assert!(s1.ship_cargo.is_none());
        assert!(s1.vault_state.is_none());
        assert!(s1.ship_modules.is_empty());

        let s2 = out
            .iter()
            .find(|r| r.id == 0x5079)
            .expect("damaged adv satellite");
        assert_eq!(s2.kind, LiveObjectKind::Satellite);
        assert_eq!(s2.macro_name, "eq_arg_satellite_02_macro");
        assert!((s2.position - Vec3::new(50.0, 1.0, -20.0)).length() < 1e-4);
        let hs2 = s2
            .health_state
            .as_ref()
            .expect("damaged satellite health_state");
        assert_eq!(hs2.hull_value, Some(142.5));
        assert!(hs2.shield_value.is_none());
        assert!(hs2.ship_shield_macros.is_empty());
        assert!(hs2.station_modules.is_empty());
        assert!(s2.ship_cargo.is_none());
        assert!(s2.vault_state.is_none());

        let s3 = out
            .iter()
            .find(|r| r.id == 0x507a)
            .expect("empty-tag satellite");
        assert_eq!(s3.kind, LiveObjectKind::Satellite);
        assert_eq!(s3.code.as_deref(), Some("EMP-003"));
        assert_eq!(s3.owner.as_deref(), Some("argon"));
        assert!((s3.position - Vec3::new(50.0, 1.0, -20.0)).length() < 1e-4);
        assert!(s3.health_state.is_none());
        assert!(s3.ship_cargo.is_none());
        assert!(s3.vault_state.is_none());

        assert!(
            out.iter().all(|r| r.id != 0x6001),
            "nested child satellite must be ignored"
        );
        assert!(!is_ship_main_shield_macro(
            &LiveObjectKind::Satellite,
            "shield_arg_s_standard_01_mk1_macro"
        ));
    }
}

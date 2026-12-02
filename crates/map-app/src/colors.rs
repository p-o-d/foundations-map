//! Centralised faction colour + name resolution. Reads from `Universe.faction_table`.
//! Also provides shared string-utility helpers used across UI modules.

pub use map_domain::translations::x4_display_name;

use map_domain::ids::FactionId;
use map_domain::universe::Universe;

pub fn faction_color(universe: &Universe, id: FactionId) -> egui::Color32 {
    universe
        .faction_table
        .get(&id)
        .map(|m| {
            egui::Color32::from_rgba_unmultiplied(m.color[0], m.color[1], m.color[2], m.color[3])
        })
        .unwrap_or(crate::theme::TEXT_MUTED)
}

pub fn faction_name(universe: &Universe, id: FactionId) -> &str {
    universe
        .faction_table
        .get(&id)
        .map(|m| m.display_name.as_str())
        .unwrap_or("Unknown")
}

/// Resolve a raw location string from `SnapshotMeta.player_location_name`
/// (typically a `{page,text}` ref like `"{20004,310011}"`) into the current
/// locale's sector name. Falls back to the raw string if empty.
pub fn resolve_location_name(raw: &str, universe: &Universe) -> String {
    let resolved = x4_display_name(raw, &universe.translations);
    if resolved.is_empty() {
        raw.to_string()
    } else {
        resolved
    }
}

/// Strip the trailing `_macro` suffix (case-insensitive) and replace underscores
/// with spaces. Used to derive a human-readable label from an X4 macro name.
pub fn strip_macro(s: &str) -> String {
    let s = s.to_lowercase();
    let s = s.strip_suffix("_macro").unwrap_or(&s).to_owned();
    s.replace('_', " ")
}

/// Look up a localized X4 translation entry, falling back to `fallback` when
/// the translation table lacks the entry or resolves empty.
fn localized_or(
    translations: &std::collections::HashMap<(u32, u32), String>,
    page: u32,
    text: u32,
    fallback: &str,
) -> String {
    if let Some(raw) = translations.get(&(page, text)) {
        let display = x4_display_name(raw, translations);
        if !display.is_empty() && !display.starts_with('{') {
            return display;
        }
    }
    fallback.to_string()
}

/// Resolve the class-name portion of a non-station entity label via lookups only.
///
/// Tries:
///   1. The entity's per-instance `display_name_ref` from the save (may be a
///      literal, a `{p,t}` ref, or a compound form).
///   2. The macro definition file's `<identification name=...>` ref, looked up
///      by the lowercased macro name in `universe.macro_identifications`.
///
/// Returns `None` when neither lookup yields a usable display name.
fn resolve_class_name(
    world: &map_domain::world::World,
    universe: &map_domain::universe::Universe,
    eid: map_domain::world::EntityId,
    macro_name: &str,
) -> Option<String> {
    if let Some(raw) = world.display_name_refs.get(&eid) {
        let display = x4_display_name(raw, &universe.translations);
        if !display.is_empty() && !display.starts_with('{') {
            return Some(display);
        }
    }
    if let Some(macro_ref) = universe
        .macro_identifications
        .get(&macro_name.to_lowercase())
    {
        let display = x4_display_name(macro_ref, &universe.translations);
        if !display.is_empty() && !display.starts_with('{') {
            return Some(display);
        }
    }
    None
}

/// Returns `true` when `raw` is a generic X4 factory basename placeholder
/// (`{20102,1001}` or `{20102,1701}`, or resolves to plain `"Factory"`), which
/// X4 replaces with the station's build/trade/production-derived name.
fn is_generic_factory_name(raw: &str, resolved: &str) -> bool {
    let trimmed = raw.trim();
    trimmed == "{20102,1001}"
        || trimmed == "{20102,1701}"
        || resolved.eq_ignore_ascii_case("Factory")
}

/// Convert 1-based `n` to a Roman numeral (e.g. 1 → "I", 4 → "IV"). The game
/// renders an object's `nameindex` this way ("Solar Power Plant I"). Returns
/// `None` for 0 or values past the conventional 3999 ceiling.
fn roman(mut n: u32) -> Option<String> {
    if n == 0 || n > 3999 {
        return None;
    }
    const TABLE: &[(u32, &str)] = &[
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for &(v, s) in TABLE {
        while n >= v {
            out.push_str(s);
            n -= v;
        }
    }
    Some(out)
}

/// For a station, resolve the factory or complex name X4 derives from ALL of
/// its production modules using `libraries/waregroups.xml` priority:
/// - 1 distinct produced ware → `wares.xml` `factoryname` (e.g. `"Solar Power Plant"`).
/// - ≥2 distinct produced wares → find the highest-priority ware group:
///   - 1 distinct ware in that winning group → that ware's `factoryname`
///     (e.g. `"Medical Supply Factory"` even when Energy Cells are also produced).
///   - ≥2 distinct wares in that winning group → the group's `factoryname`
///     (e.g. `"High Tech Factory"`, `"Refined Goods Complex"`).
/// - Fallback when `prod_module_wares` is absent (e.g. test fixtures): use
///   `macro_identifications` of the station's production modules (preferring
///   non-energy modules over solar panels).
fn station_production_name(
    world: &map_domain::world::World,
    universe: &map_domain::universe::Universe,
    eid: map_domain::world::EntityId,
) -> Option<String> {
    let prod_macros = world.production_modules.get(&eid)?;
    if prod_macros.is_empty() {
        return None;
    }

    // Collect distinct produced wares preserving construction order.
    let mut wares: Vec<&str> = Vec::new();
    for pm in prod_macros {
        if let Some(ware) = universe.prod_module_wares.get(pm)
            && !wares.contains(&ware.as_str())
        {
            wares.push(ware.as_str());
        }
    }

    if wares.len() == 1 {
        if let Some(fname) = universe.ware_factory_names.get(wares[0])
            && !fname.is_empty()
        {
            return Some(fname.clone());
        }
    } else if wares.len() >= 2 {
        // Group wares by ware group and pick the highest-priority group
        // (tie-breaking deterministically by first-seen order in `wares`).
        let mut group_order: Vec<&str> = Vec::new();
        let mut group_wares: std::collections::HashMap<&str, Vec<&str>> =
            std::collections::HashMap::new();
        for &w in &wares {
            if let Some(g) = universe.ware_to_group.get(w) {
                let g_str = g.as_str();
                if !group_wares.contains_key(g_str) {
                    group_order.push(g_str);
                }
                group_wares.entry(g_str).or_default().push(w);
            }
        }

        if let Some(&best_group) = group_order
            .iter()
            .max_by_key(|&&g| universe.ware_groups.get(g).map(|m| m.priority).unwrap_or(0))
        {
            let members = &group_wares[best_group];
            if members.len() == 1 {
                if let Some(fname) = universe.ware_factory_names.get(members[0])
                    && !fname.is_empty()
                {
                    return Some(fname.clone());
                }
            } else if let Some(meta) = universe.ware_groups.get(best_group)
                && !meta.factory_name.is_empty()
            {
                return Some(meta.factory_name.clone());
            }
            if let Some(fname) = members
                .first()
                .and_then(|&w| universe.ware_factory_names.get(w))
                && !fname.is_empty()
            {
                return Some(fname.clone());
            }
        }

        // Fallback when waregroups metadata isn't populated: prefer any non-energy
        // ware's factory name before falling back to energycells.
        for &w in wares
            .iter()
            .filter(|&&w| w != "energycells")
            .chain(wares.iter().filter(|&&w| w == "energycells"))
        {
            if let Some(fname) = universe.ware_factory_names.get(w)
                && !fname.is_empty()
            {
                return Some(fname.clone());
            }
        }
    }

    // Fallback when `prod_module_wares` has no entry for the module: resolve
    // the module's `<identification>` (preferring non-energy modules).
    let preferred_macros = prod_macros
        .iter()
        .filter(|m| !m.contains("energycells"))
        .chain(prod_macros.iter().filter(|m| m.contains("energycells")));
    for pm in preferred_macros {
        if let Some(prod_ref) = universe.macro_identifications.get(pm) {
            let display = x4_display_name(prod_ref, &universe.translations);
            if !display.is_empty() && !display.starts_with('{') {
                return Some(display);
            }
        }
    }

    None
}

/// Resolve the body name for a station following X4's in-game precedence:
///   1. Explicit non-generic `{p,t}` `display_name_ref` (`name=` or `basename=`,
///      e.g. Headquarters, Woodworm Scrubs, Split War Forge, Defence Platform).
///   2. Build / trade station capabilities (`Shipyard`, `Wharf`, `Trading Station`).
///   3. Production modules via `waregroups.xml` priority + `wares.xml` `factoryname`.
///   4. Defence platform fallback (`defence_*` modules).
///   5. Station macro identification / generic basename / stripped macro.
fn resolve_station_body(
    world: &map_domain::world::World,
    universe: &map_domain::universe::Universe,
    eid: map_domain::world::EntityId,
    macro_name: &str,
) -> String {
    // 1. Explicit non-generic `{p,t}` name/basename from the save.
    let mut generic_ref_fallback: Option<String> = None;
    if let Some(raw) = world.display_name_refs.get(&eid) {
        let display = x4_display_name(raw, &universe.translations);
        if !display.is_empty() && !display.starts_with('{') {
            if !is_generic_factory_name(raw, &display) {
                return display;
            }
            generic_ref_fallback = Some(display);
        }
    }

    // 2. Build & trade stations take precedence over incidental production modules
    //    (e.g. a player Shipyard/Wharf megacomplex with solar panels).
    if world.shipyard_stations.contains(&eid) {
        return localized_or(&universe.translations, 20102, 1071, "Shipyard");
    }
    if world.wharf_stations.contains(&eid) {
        return localized_or(&universe.translations, 20102, 1081, "Wharf");
    }
    if world.trade_stations.contains(&eid) {
        return localized_or(&universe.translations, 20102, 1051, "Trading Station");
    }

    // 3. Production modules (single-ware factory name or highest-priority group).
    if let Some(prod_name) = station_production_name(world, universe, eid) {
        return prod_name;
    }

    // 4. Defence platform fallback.
    if world.defence_stations.contains(&eid) {
        return localized_or(&universe.translations, 20102, 1041, "Defence Platform");
    }

    // 5. Station macro identification → generic basename → stripped macro.
    if let Some(macro_ref) = universe
        .macro_identifications
        .get(&macro_name.to_lowercase())
    {
        let display = x4_display_name(macro_ref, &universe.translations);
        if !display.is_empty() && !display.starts_with('{') {
            return display;
        }
    }
    if let Some(generic) = generic_ref_fallback {
        return generic;
    }
    strip_macro(macro_name)
}

/// Compose the full label minus the trailing `(CODE)`. Mirrors the game's
/// generated names:
///   - Player-renamed entities (literal `name=`): the custom name verbatim.
///   - Stations: `{faction short?} {resolved station name} {roman(nameindex)}`.
///   - Ships:    `{faction short?} {job name} {class name (incl. variation)} {roman}`.
///
/// Player-owned entities omit the `"PL"` faction prefix just as X4 does in-game.
/// Empty pieces are dropped; falls back to the raw macro if nothing resolves.
fn compose_body(
    world: &map_domain::world::World,
    universe: &map_domain::universe::Universe,
    eid: map_domain::world::EntityId,
    macro_name: &str,
) -> String {
    // A literal (non-ref) save name is a player-assigned custom name: show it
    // alone, exactly as the game does.
    if let Some(raw) = world.display_name_refs.get(&eid)
        && !raw.trim_start().starts_with('{')
    {
        return raw.clone();
    }

    let mut parts: Vec<String> = Vec::new();

    // Owner faction short name ("ARG"). X4 never prefixes player-owned assets
    // with "PL" (its `prefixname` is deliberately blank in `factions.xml`).
    let player_fid = universe.faction_strings.get("player").copied();
    if let Some(&fid) = world.factions.get(&eid)
        && Some(fid) != player_fid
        && let Some(meta) = universe.faction_table.get(&fid)
        && !meta.short_name.is_empty()
    {
        parts.push(meta.short_name.clone());
    }

    use map_domain::world::LiveObjectKind;
    let is_station = matches!(world.kinds.get(&eid), Some(LiveObjectKind::Station));

    if is_station {
        let body = resolve_station_body(world, universe, eid, macro_name);
        if !body.is_empty() {
            parts.push(body);
        }
    } else {
        // Ship job name prefix ("Builder Ship") for NPC, job-spawned ships.
        if let Some(job) = world
            .entity_jobs
            .get(&eid)
            .and_then(|j| universe.job_names.get(j))
            && !job.is_empty()
        {
            parts.push(job.clone());
        }
        let body = resolve_class_name(world, universe, eid, macro_name)
            .unwrap_or_else(|| strip_macro(macro_name));
        if !body.is_empty() {
            parts.push(body);
        }
    }

    // Trailing roman numeral from the save's `nameindex`.
    if let Some(r) = world.name_index.get(&eid).copied().and_then(roman) {
        parts.push(r);
    }

    let body = parts.join(" ");
    if body.trim().is_empty() {
        macro_name.to_string()
    } else {
        body
    }
}

/// Resolve a human label for one live entity, used by the side panel and
/// the 3D hover tooltip. Returns `"<composed name> (CODE)"`, or the composed
/// name alone when no code is known. Empty string when the entity id is
/// unknown to the World.
pub fn resolve_entity_label(
    world: &map_domain::world::World,
    universe: &map_domain::universe::Universe,
    eid: map_domain::world::EntityId,
) -> String {
    if !world.names.contains_key(&eid) {
        return String::new();
    }
    let macro_name = world.names.get(&eid).cloned().unwrap_or_default();
    let body = compose_body(world, universe, eid, &macro_name);
    match world.codes.get(&eid) {
        Some(code) => format!("{body} ({code})"),
        None => body,
    }
}

/// Resolve the composed label without the trailing `(CODE)`. Used by callers
/// that render the code on its own line.
pub fn resolve_entity_label_without_code(
    world: &map_domain::world::World,
    universe: &map_domain::universe::Universe,
    eid: map_domain::world::EntityId,
) -> String {
    if !world.names.contains_key(&eid) {
        return String::new();
    }
    let macro_name = world.names.get(&eid).cloned().unwrap_or_default();
    compose_body(world, universe, eid, &macro_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn sample_translations() -> HashMap<(u32, u32), String> {
        let mut m = HashMap::new();
        m.insert((20101, 122701), "Cerberus Vanguard".into());
        m.insert((20203, 401), "Argon Federation".into());
        m
    }

    use map_domain::ids::{FactionId, SectorId};
    use map_domain::universe::Universe;
    use map_domain::world::{LiveObjectKind, World};

    fn sample_universe() -> Universe {
        let mut u = Universe {
            translations: sample_translations(),
            current_locale: 44,
            ..Default::default()
        };
        // Add additional translations for the macro-identification test cases.
        u.translations.insert((20101, 30801), "Helios".into());
        u.translations.insert((20111, 5462), "E".into());
        u.translations.insert(
            (20101, 30804),
            "(Helios E){20101,30801} {20111,5462}".into(),
        );
        // Map "ship_par_l_trans_container_03_a_macro" to its identification ref.
        u.macro_identifications.insert(
            "ship_par_l_trans_container_03_a_macro".into(),
            "{20101,30804}".into(),
        );
        u
    }

    fn sample_world() -> World {
        let mut w = World::new();
        // Entity 1: has both a display_name_ref and a code.
        w.insert_entity(
            1,
            "ship_par_l_trans_container_03_a_macro".into(),
            LiveObjectKind::ShipLarge,
            Some(FactionId(1)),
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("AKV-484".into()),
        );
        w.display_name_refs.insert(1, "{20101,122701}".into());

        // Entity 2: literal name + code (player-renamed ship).
        w.insert_entity(
            2,
            "ship_arg_s_scout_01_a_macro".into(),
            LiveObjectKind::ShipSmall,
            None,
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("MBS-001".into()),
        );
        w.display_name_refs.insert(2, "My Best Ship".into());

        // Entity 3: no display_name_ref, no code — pure macro fallback.
        w.insert_entity(
            3,
            "ship_xen_n_fighter_01_a_macro".into(),
            LiveObjectKind::ShipSmall,
            None,
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        // Entity 4: has display_name_ref, no code.
        w.insert_entity(
            4,
            "ship_xen_p_destroyer_01_a_macro".into(),
            LiveObjectKind::ShipLarge,
            None,
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            None,
        );
        w.display_name_refs.insert(4, "{20101,122701}".into());

        // Entity 5: no display_name_ref, but macro is in macro_identifications.
        w.insert_entity(
            5,
            "ship_par_l_trans_container_03_a_macro".into(),
            LiveObjectKind::ShipLarge,
            None,
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("AKV-484".into()),
        );

        w
    }

    #[test]
    fn resolve_entity_label_name_and_code() {
        let u = sample_universe();
        let w = sample_world();
        assert_eq!(
            resolve_entity_label(&w, &u, 1),
            "Cerberus Vanguard (AKV-484)"
        );
    }

    #[test]
    fn resolve_entity_label_literal_name_and_code() {
        let u = sample_universe();
        let w = sample_world();
        assert_eq!(resolve_entity_label(&w, &u, 2), "My Best Ship (MBS-001)");
    }

    #[test]
    fn resolve_entity_label_macro_fallback_when_nothing_known() {
        let u = sample_universe();
        let w = sample_world();
        assert_eq!(resolve_entity_label(&w, &u, 3), "ship xen n fighter 01 a");
    }

    #[test]
    fn resolve_entity_label_name_only_when_no_code() {
        let u = sample_universe();
        let w = sample_world();
        assert_eq!(resolve_entity_label(&w, &u, 4), "Cerberus Vanguard");
    }

    #[test]
    fn resolve_entity_label_unknown_entity_id_falls_back_to_empty() {
        let u = sample_universe();
        let w = sample_world();
        assert_eq!(resolve_entity_label(&w, &u, 999), "");
    }

    #[test]
    fn resolve_entity_label_without_code_omits_code() {
        let u = sample_universe();
        let w = sample_world();
        assert_eq!(
            resolve_entity_label_without_code(&w, &u, 1),
            "Cerberus Vanguard"
        );
        assert_eq!(resolve_entity_label_without_code(&w, &u, 2), "My Best Ship");
        assert_eq!(
            resolve_entity_label_without_code(&w, &u, 3),
            "ship xen n fighter 01 a"
        );
    }

    #[test]
    fn resolve_entity_label_uses_macro_identification_when_no_display_name_ref() {
        let u = sample_universe();
        let w = sample_world();
        // Entity 5: no display_name_ref. Macro lookup yields {20101,30804}
        // → x4_display_name("{20101,30804}") → resolves to "(Helios E){...} {…}"
        // → leading paren → "Helios E". With code → "Helios E (AKV-484)".
        assert_eq!(resolve_entity_label(&w, &u, 5), "Helios E (AKV-484)");
    }

    #[test]
    fn resolve_entity_label_save_attr_takes_precedence_over_macro_identification() {
        let mut u = sample_universe();
        // Make entity 1's macro also match a macro_identifications entry.
        u.macro_identifications.insert(
            "ship_par_l_trans_container_03_a_macro".into(),
            "{20101,30804}".into(),
        );
        let w = sample_world();
        // Entity 1 has display_name_ref="{20101,122701}" → "Cerberus Vanguard"
        // → extract → "Cerberus Vanguard (AKV-484)".
        // It does NOT fall through to macro_identifications because the save
        // attribute resolved successfully.
        assert_eq!(
            resolve_entity_label(&w, &u, 1),
            "Cerberus Vanguard (AKV-484)"
        );
    }

    #[test]
    fn resolve_entity_label_uses_production_module_for_factory() {
        let mut u = sample_universe();
        // Production module identification.
        u.translations
            .insert((20104, 11901), "Microchip Production".into());
        u.macro_identifications
            .insert("prod_gen_microchips_macro".into(), "{20104,11901}".into());
        // Generic factory basename.
        u.translations.insert((20102, 1701), "Factory".into());
        let mut w = sample_world();
        // Entity 7: station with basename + production module.
        w.insert_entity(
            7,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            None,
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("FAC-001".into()),
        );
        w.display_name_refs.insert(7, "{20102,1701}".into());
        w.production_modules
            .insert(7, vec!["prod_gen_microchips_macro".into()]);
        assert_eq!(
            resolve_entity_label(&w, &u, 7),
            "Microchip Production (FAC-001)"
        );
    }

    #[test]
    fn resolve_entity_label_compound_save_attr_extracts_correctly() {
        // Compound form "(Name)Description" via display_name_ref.
        let u = sample_universe();
        let mut w = sample_world();
        // Add entity 6 whose save name= is itself a compound ref.
        w.insert_entity(
            6,
            "ship_test".into(),
            LiveObjectKind::ShipLarge,
            None,
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("XYZ-1".into()),
        );
        w.display_name_refs.insert(6, "{20101,30804}".into());
        assert_eq!(resolve_entity_label(&w, &u, 6), "Helios E (XYZ-1)");
    }

    #[test]
    fn roman_numerals_basic() {
        assert_eq!(roman(1).as_deref(), Some("I"));
        assert_eq!(roman(4).as_deref(), Some("IV"));
        assert_eq!(roman(9).as_deref(), Some("IX"));
        assert_eq!(roman(14).as_deref(), Some("XIV"));
        assert_eq!(roman(0), None);
        assert_eq!(roman(4000), None);
    }

    /// Argon faction with a short name, used for the prefix tests.
    fn universe_with_argon() -> Universe {
        let mut u = sample_universe();
        u.faction_table.insert(
            FactionId(1),
            map_domain::universe::FactionMeta {
                display_name: "Argon Federation".into(),
                short_name: "ARG".into(),
                color: [0, 0, 0, 255],
            },
        );
        u
    }

    #[test]
    fn ship_label_has_faction_short_and_job_prefix() {
        let mut u = universe_with_argon();
        u.job_names.insert(
            "argon_construction_vessel_xl_focused".into(),
            "Builder Ship".into(),
        );
        // Mammoth builder: macro identification resolves "Helios E" here (reusing
        // the sample ref) — we only assert the prefix composition.
        let mut w = sample_world();
        // Entity 1 is an Argon ship (faction 1) with ref name "Cerberus Vanguard".
        w.entity_jobs
            .insert(1, "argon_construction_vessel_xl_focused".into());
        assert_eq!(
            resolve_entity_label(&w, &u, 1),
            "ARG Builder Ship Cerberus Vanguard (AKV-484)"
        );
    }

    #[test]
    fn station_label_uses_factory_name_short_and_roman() {
        let mut u = universe_with_argon();
        // energycells → "Solar Power Plant" factory name.
        u.prod_module_wares
            .insert("prod_gen_energycells_macro".into(), "energycells".into());
        u.ware_factory_names
            .insert("energycells".into(), "Solar Power Plant".into());
        let mut w = sample_world();
        // Entity 8: Argon station with an energy production module, nameindex 1.
        w.insert_entity(
            8,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            Some(FactionId(1)),
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("BPF-030".into()),
        );
        w.production_modules
            .insert(8, vec!["prod_gen_energycells_macro".into()]);
        w.name_index.insert(8, 1);
        assert_eq!(
            resolve_entity_label(&w, &u, 8),
            "ARG Solar Power Plant I (BPF-030)"
        );
    }

    #[test]
    fn player_renamed_literal_skips_composition() {
        let mut u = universe_with_argon();
        u.job_names.insert("somejob".into(), "Some Job".into());
        let mut w = sample_world();
        // Entity 2 has a literal name "My Best Ship"; even with faction + job set,
        // the custom name is shown verbatim.
        w.factions.insert(2, FactionId(1));
        w.entity_jobs.insert(2, "somejob".into());
        assert_eq!(resolve_entity_label(&w, &u, 2), "My Best Ship (MBS-001)");
    }

    /// Universe with Player + Argon factions, wares, and waregroups matching X4.
    fn universe_with_waregroups() -> Universe {
        use map_domain::universe::{FactionMeta, WareGroupMeta};
        let mut u = universe_with_argon();
        u.faction_strings.insert("argon".into(), FactionId(1));
        u.faction_strings.insert("player".into(), FactionId(2));
        u.faction_table.insert(
            FactionId(2),
            FactionMeta {
                display_name: "Player".into(),
                short_name: "PL".into(),
                color: [0, 220, 220, 255],
            },
        );
        u.translations.insert((20102, 2011), "Headquarters".into());
        u.translations.insert((20102, 1071), "Shipyard".into());
        u.translations.insert((20102, 1081), "Wharf".into());
        u.translations
            .insert((20102, 1051), "Trading Station".into());
        u.translations
            .insert((20102, 1041), "Defence Platform".into());
        u.translations
            .insert((20102, 9901), "Woodworm Scrubs".into());

        // Production modules → wares
        for (mac, ware) in [
            ("prod_gen_energycells_macro", "energycells"),
            ("prod_gen_water_macro", "water"),
            ("prod_gen_wheat_macro", "wheat"),
            ("prod_gen_foodrations_macro", "foodrations"),
            ("prod_gen_medicalsupplies_macro", "medicalsupplies"),
            ("prod_gen_microchips_macro", "microchips"),
            ("prod_gen_quantumtubes_macro", "quantumtubes"),
        ] {
            u.prod_module_wares.insert(mac.into(), ware.into());
        }
        // Wares → factory names
        for (ware, fname) in [
            ("energycells", "Solar Power Plant"),
            ("water", "Water Refinery"),
            ("wheat", "Wheat Farm"),
            ("foodrations", "Food Ration Factory"),
            ("medicalsupplies", "Medical Supply Factory"),
            ("microchips", "Microchip Factory"),
            ("quantumtubes", "Quantum Tube Factory"),
        ] {
            u.ware_factory_names.insert(ware.into(), fname.into());
        }
        // Wares → groups
        for (ware, grp) in [
            ("energycells", "energy"),
            ("water", "water"),
            ("wheat", "agricultural"),
            ("foodrations", "food"),
            ("medicalsupplies", "pharmaceutical"),
            ("microchips", "hightech"),
            ("quantumtubes", "hightech"),
        ] {
            u.ware_to_group.insert(ware.into(), grp.into());
        }
        // Ware groups → priority + complex factory name (exact X4 priorities)
        for (grp, prio, fname) in [
            ("energy", 1, "Energy Complex"),
            ("water", 4, "Water Refinery"),
            ("agricultural", 5, "Agricultural Goods Factory"),
            ("food", 6, "Farm"),
            ("pharmaceutical", 7, "Pharmaceutical Goods Factory"),
            ("hightech", 11, "High Tech Factory"),
        ] {
            u.ware_groups.insert(
                grp.into(),
                WareGroupMeta {
                    priority: prio,
                    factory_name: fname.into(),
                },
            );
        }
        u
    }

    #[test]
    fn player_shipyard_megacomplex_with_solar_panels_is_shipyard_without_pl_prefix() {
        let u = universe_with_waregroups();
        let mut w = World::new();
        // Mirrors real player station IZI-246: Shipyard + Wharf + solar panel first.
        w.insert_entity(
            10,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            Some(FactionId(2)), // player
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("IZI-246".into()),
        );
        w.shipyard_stations.insert(10);
        w.wharf_stations.insert(10);
        w.production_modules.insert(
            10,
            vec![
                "prod_gen_energycells_macro".into(),
                "prod_gen_microchips_macro".into(),
            ],
        );
        w.name_index.insert(10, 1);
        assert_eq!(resolve_entity_label(&w, &u, 10), "Shipyard I (IZI-246)");
    }

    #[test]
    fn player_multi_ware_complex_with_solar_panel_uses_highest_priority_group() {
        let u = universe_with_waregroups();
        let mut w = World::new();
        // Mirrors real player station FDH-717: energycells first, plus water,
        // wheat, foodrations, medicalsupplies (highest group = pharmaceutical = 7, 1 ware).
        w.insert_entity(
            11,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            Some(FactionId(2)), // player
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("FDH-717".into()),
        );
        w.production_modules.insert(
            11,
            vec![
                "prod_gen_energycells_macro".into(),
                "prod_gen_water_macro".into(),
                "prod_gen_wheat_macro".into(),
                "prod_gen_foodrations_macro".into(),
                "prod_gen_medicalsupplies_macro".into(),
            ],
        );
        w.name_index.insert(11, 1);
        assert_eq!(
            resolve_entity_label(&w, &u, 11),
            "Medical Supply Factory I (FDH-717)"
        );

        // Multi-ware complex with 2 wares in highest-priority group (hightech=11)
        // → uses the group's complex factory name ("High Tech Factory").
        w.insert_entity(
            12,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            Some(FactionId(1)), // argon
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("SUX-856".into()),
        );
        w.production_modules.insert(
            12,
            vec![
                "prod_gen_energycells_macro".into(),
                "prod_gen_microchips_macro".into(),
                "prod_gen_quantumtubes_macro".into(),
            ],
        );
        w.name_index.insert(12, 3);
        assert_eq!(
            resolve_entity_label(&w, &u, 12),
            "ARG High Tech Factory III (SUX-856)"
        );
    }

    #[test]
    fn player_hq_and_special_npc_basenames_beat_production_modules() {
        let u = universe_with_waregroups();
        let mut w = World::new();
        // Unrenamed Player HQ with a solar panel attached.
        w.insert_entity(
            13,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            Some(FactionId(2)), // player
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("PHQ-001".into()),
        );
        w.display_name_refs.insert(13, "{20102,2011}".into());
        w.production_modules
            .insert(13, vec!["prod_gen_energycells_macro".into()]);
        assert_eq!(resolve_entity_label(&w, &u, 13), "Headquarters (PHQ-001)");

        // Special NPC station with explicit basename + production module.
        w.insert_entity(
            14,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            Some(FactionId(1)), // argon
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("JHG-313".into()),
        );
        w.display_name_refs.insert(14, "{20102,9901}".into());
        w.production_modules
            .insert(14, vec!["prod_gen_wheat_macro".into()]);
        assert_eq!(
            resolve_entity_label(&w, &u, 14),
            "ARG Woodworm Scrubs (JHG-313)"
        );
    }

    #[test]
    fn player_defence_platform_and_pure_solar_power_plant_named_correctly() {
        let u = universe_with_waregroups();
        let mut w = World::new();

        // Player defence station (no prod modules, has defence_*).
        w.insert_entity(
            15,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            Some(FactionId(2)),
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("DEF-001".into()),
        );
        w.defence_stations.insert(15);
        w.name_index.insert(15, 1);
        assert_eq!(
            resolve_entity_label(&w, &u, 15),
            "Defence Platform I (DEF-001)"
        );

        // Player single-ware Solar Power Plant (really only produces energycells).
        w.insert_entity(
            16,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            Some(FactionId(2)),
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("SPP-001".into()),
        );
        w.production_modules
            .insert(16, vec!["prod_gen_energycells_macro".into()]);
        w.name_index.insert(16, 1);
        assert_eq!(
            resolve_entity_label(&w, &u, 16),
            "Solar Power Plant I (SPP-001)"
        );

        // Player custom-named station.
        w.insert_entity(
            17,
            "station_gen_factory_base_01_macro".into(),
            LiveObjectKind::Station,
            Some(FactionId(2)),
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("CUS-001".into()),
        );
        w.display_name_refs.insert(17, "Heretic Megahub".into());
        w.production_modules
            .insert(17, vec!["prod_gen_energycells_macro".into()]);
        assert_eq!(
            resolve_entity_label(&w, &u, 17),
            "Heretic Megahub (CUS-001)"
        );
    }

    #[test]
    fn resolve_location_name_translates_sector_ref_and_passes_literals() {
        let mut u = Universe::default();
        u.translations
            .insert((20004, 310011), "Heretic's End".into());
        assert_eq!(resolve_location_name("{20004,310011}", &u), "Heretic's End");
        assert_eq!(resolve_location_name("Argon Prime", &u), "Argon Prime");
    }
}

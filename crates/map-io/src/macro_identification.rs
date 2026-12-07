//! Extracts `<identification name/basename>` display refs and `<production wares>`
//! from single- and multi-macro X4 definition files.

use std::collections::HashMap;

use map_domain::universe::{ShipRole, StorageSpec};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// Returns the raw `name` (or fallback `basename`) attribute of the first
/// `<identification>` element in a macro file (e.g. `"{20101,30804}"`), or
/// `None` if absent.
///
/// The returned string is the per-macro display ref. Resolution to a final
/// display name happens later via the translation table and the X4
/// display-name extraction rules.
pub fn parse_macro_identification(xml: &[u8]) -> Option<String> {
    let input = xml.strip_prefix(UTF8_BOM).unwrap_or(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(ref e)) | Ok(Event::Start(ref e))
                if e.name().as_ref() == "identification" =>
            {
                return extract_identification_attr(e);
            }
            Ok(Event::Eof) => return None,
            Err(e) => {
                eprintln!(
                    "[map] parse_macro_identification: XML error at byte {}: {e}",
                    reader.error_position()
                );
                return None;
            }
            _ => {}
        }
        buf.clear();
    }
}

/// Extract every `<identification name/basename>` in a (possibly multi-macro)
/// XML bundle, keyed by its enclosing `<macro name="...">` (lowercased).
///
/// Nested `<macro ref="..."/>` connection references inside `<connections>` do
/// not overwrite the enclosing `<macro name="...">`.
pub fn parse_all_macro_identifications(xml: &[u8]) -> HashMap<String, String> {
    let input = xml.strip_prefix(UTF8_BOM).unwrap_or(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, String> = HashMap::new();
    let mut macro_stack: Vec<Option<String>> = Vec::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "macro" => {
                    let name = attr_unescaped(e, "name")
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_lowercase());
                    macro_stack.push(name);
                }
                "identification" => {
                    if let Some(macro_name) = current_macro_name(&macro_stack)
                        && let Some(id_val) = extract_identification_attr(e)
                    {
                        out.entry(macro_name.to_string()).or_insert(id_val);
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => {
                if e.name().as_ref() == "identification"
                    && let Some(macro_name) = current_macro_name(&macro_stack)
                    && let Some(id_val) = extract_identification_attr(e)
                {
                    out.entry(macro_name.to_string()).or_insert(id_val);
                }
            }
            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == "macro" {
                    macro_stack.pop();
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_all_macro_identifications: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
        buf.clear();
    }

    out
}

/// Extract `<production wares="..."/>` (or singular `<production ware="..."/>`)
/// across a (possibly multi-macro) XML bundle, keyed by the enclosing
/// `<macro name="...">` (lowercased).
///
/// When `wares` lists multiple whitespace/comma-separated wares, the first
/// non-empty ware ID (lowercased) is recorded.
pub fn parse_all_macro_production_wares(xml: &[u8]) -> HashMap<String, String> {
    let input = xml.strip_prefix(UTF8_BOM).unwrap_or(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out: HashMap<String, String> = HashMap::new();
    let mut macro_stack: Vec<Option<String>> = Vec::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "macro" => {
                    let name = attr_unescaped(e, "name")
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_lowercase());
                    macro_stack.push(name);
                }
                "production" => {
                    if let Some(macro_name) = current_macro_name(&macro_stack)
                        && let Some(ware) = extract_production_ware(e)
                    {
                        out.entry(macro_name.to_string()).or_insert(ware);
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => {
                if e.name().as_ref() == "production"
                    && let Some(macro_name) = current_macro_name(&macro_stack)
                    && let Some(ware) = extract_production_ware(e)
                {
                    out.entry(macro_name.to_string()).or_insert(ware);
                }
            }
            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == "macro" {
                    macro_stack.pop();
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_all_macro_production_wares: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
        buf.clear();
    }

    out
}

/// Hull, shield, storage, custom scrap-ware, and ship-role metadata extracted
/// from one or more X4 macro definitions in a single XML pass.
#[derive(Debug, Default)]
pub struct ParsedMacroStats {
    pub hull_max: HashMap<String, f32>,
    pub shield_max: HashMap<String, f32>,
    pub storage: HashMap<String, StorageSpec>,
    pub scrap_ware: HashMap<String, String>,
    pub ship_roles: HashMap<String, ShipRole>,
}

struct MacroStatsFrame {
    name: String,
    is_shieldgen: bool,
    ship_type: Option<String>,
    purpose_primary: Option<String>,
}

fn resolve_ship_role(ship_type: Option<&str>, purpose_primary: Option<&str>) -> Option<ShipRole> {
    if let Some(st) = ship_type {
        match st {
            "lasertower" => return Some(ShipRole::LaserTower),
            "smalldrone" | "xsdrone" | "drone" => return Some(ShipRole::Drone),
            "transporter" | "freighter" | "courier" | "miner" | "largeminer" | "builder"
            | "resupplier" | "scavenger" | "compactor" | "tug" | "salvager" | "scrapper"
            | "research" | "expeditionary" | "civilian" | "supply" => {
                return Some(ShipRole::NonCombat);
            }
            "destroyer" | "battleship" | "carrier" | "cruiser" | "battlecruiser"
            | "dreadnought" | "frigate" | "corvette" | "gunboat" | "fighter" | "heavyfighter"
            | "scout" | "interceptor" | "bomber" | "tacticalbomber" | "assaultship" => {
                return Some(ShipRole::Combat);
            }
            _ => {}
        }
    }
    match purpose_primary {
        Some("fight" | "police" | "patrol") => Some(ShipRole::Combat),
        Some(
            "trade" | "mine" | "build" | "auxiliary" | "salvage" | "supply" | "transport"
            | "civilian" | "explore",
        ) => Some(ShipRole::NonCombat),
        _ => None,
    }
}

/// Extract `<hull max="..."/>`, `<recharge max="..."/>` (shield generators),
/// `<cargo max="..." tags="..."/>` (storage modules), and `<ship type="..."/>` /
/// `<purpose primary="..."/>` (ship roles) from `<properties>` blocks across
/// single- or multi-macro XML documents.
pub fn parse_all_macro_stats(xml: &[u8]) -> ParsedMacroStats {
    let input = xml.strip_prefix(UTF8_BOM).unwrap_or(xml);
    let mut reader = Reader::from_reader(input);
    reader.config_mut().trim_text(true);
    let mut out = ParsedMacroStats::default();
    let mut macro_stack: Vec<Option<MacroStatsFrame>> = Vec::new();
    let mut props_depth: u32 = 0;
    let mut buf = Vec::new();

    let apply_elem = |e: &BytesStart<'_>,
                      macro_stack: &mut [Option<MacroStatsFrame>],
                      props_depth: u32,
                      out: &mut ParsedMacroStats| {
        if props_depth == 0 {
            return;
        }
        let Some(frame) = macro_stack.last_mut().and_then(Option::as_mut) else {
            return;
        };
        match e.name().as_ref() {
            "hull" if !frame.is_shieldgen => {
                if let Some(max_val) = attr_unescaped(e, "max")
                    .and_then(|s| s.trim().parse::<f32>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0)
                {
                    out.hull_max.entry(frame.name.clone()).or_insert(max_val);
                }
                if let Some(sw) = attr_unescaped(e, "scrapware")
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                {
                    out.scrap_ware.entry(frame.name.clone()).or_insert(sw);
                }
            }
            "recharge" => {
                if let Some(max_val) = attr_unescaped(e, "max")
                    .and_then(|s| s.trim().parse::<f32>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0)
                {
                    out.shield_max.entry(frame.name.clone()).or_insert(max_val);
                }
            }
            "cargo" => {
                if let Some(max_vol) = attr_unescaped(e, "max")
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| v.round() as u64)
                {
                    let tags = attr_unescaped(e, "tags")
                        .map(|s| s.trim().to_lowercase())
                        .unwrap_or_default();
                    out.storage
                        .entry(frame.name.clone())
                        .or_insert(StorageSpec {
                            max_volume: max_vol,
                            tags,
                        });
                }
            }
            "ship" => {
                if frame.ship_type.is_none()
                    && let Some(st) = attr_unescaped(e, "type")
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                {
                    frame.ship_type = Some(st);
                }
            }
            "purpose" => {
                if frame.purpose_primary.is_none()
                    && let Some(pp) = attr_unescaped(e, "primary")
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                {
                    frame.purpose_primary = Some(pp);
                }
            }
            _ => {}
        }
    };

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                "macro" => {
                    let name = attr_unescaped(e, "name")
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_lowercase());
                    let is_shieldgen = attr_unescaped(e, "class")
                        .is_some_and(|c| c.eq_ignore_ascii_case("shieldgenerator"));
                    macro_stack.push(name.map(|n| MacroStatsFrame {
                        name: n,
                        is_shieldgen,
                        ship_type: None,
                        purpose_primary: None,
                    }));
                }
                "properties" => {
                    props_depth += 1;
                }
                _ => apply_elem(e, &mut macro_stack, props_depth, &mut out),
            },
            Ok(Event::Empty(ref e)) => {
                apply_elem(e, &mut macro_stack, props_depth, &mut out);
            }
            Ok(Event::End(ref e)) => match e.name().as_ref() {
                "macro" => {
                    if let Some(Some(frame)) = macro_stack.pop()
                        && let Some(role) = resolve_ship_role(
                            frame.ship_type.as_deref(),
                            frame.purpose_primary.as_deref(),
                        )
                    {
                        out.ship_roles.entry(frame.name).or_insert(role);
                    }
                }
                "properties" => {
                    props_depth = props_depth.saturating_sub(1);
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => {
                eprintln!(
                    "[map] parse_all_macro_stats: XML error at byte {}: {e}",
                    reader.error_position()
                );
                break;
            }
            _ => {}
        }
        buf.clear();
    }

    out
}

fn current_macro_name(stack: &[Option<String>]) -> Option<&str> {
    stack.iter().rev().flatten().next().map(String::as_str)
}

fn attr_unescaped(e: &BytesStart<'_>, target: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == target {
            let val = quick_xml::escape::unescape(attr.value.as_ref())
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| attr.value.into_owned());
            return Some(val);
        }
    }
    None
}

fn extract_identification_attr(e: &BytesStart<'_>) -> Option<String> {
    let mut name: Option<String> = None;
    let mut basename: Option<String> = None;
    for attr in e.attributes().flatten() {
        match attr.key.as_ref() {
            "name" => {
                let val = quick_xml::escape::unescape(attr.value.as_ref())
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| attr.value.into_owned());
                if !val.trim().is_empty() {
                    name = Some(val);
                }
            }
            "basename" => {
                let val = quick_xml::escape::unescape(attr.value.as_ref())
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| attr.value.into_owned());
                if !val.trim().is_empty() {
                    basename = Some(val);
                }
            }
            _ => {}
        }
    }
    name.or(basename)
}

fn extract_production_ware(e: &BytesStart<'_>) -> Option<String> {
    let raw = attr_unescaped(e, "wares").or_else(|| attr_unescaped(e, "ware"))?;
    let first = raw.split([',', ' ']).find(|s| !s.is_empty())?;
    Some(first.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_identification_name() {
        let xml = br#"<?xml version="1.0" encoding="utf-8"?>
<macros>
  <macro name="ship_par_l_trans_container_03_a_macro" class="ship_l">
    <properties>
      <identification name="{20101,30804}" makerrace="paranid" />
    </properties>
  </macro>
</macros>"#;
        assert_eq!(
            parse_macro_identification(xml).as_deref(),
            Some("{20101,30804}")
        );
    }

    #[test]
    fn falls_back_to_basename_when_name_absent_or_empty() {
        let xml = br#"<macros>
  <macro name="mod_ship_macro" class="ship_m">
    <properties>
      <identification basename="{99999,12}" makerrace="argon"/>
    </properties>
  </macro>
</macros>"#;
        assert_eq!(
            parse_macro_identification(xml).as_deref(),
            Some("{99999,12}")
        );

        let xml_empty_name = br#"<macros>
  <macro name="mod_ship_macro">
    <properties>
      <identification name="" basename="Fallback Cruiser"/>
    </properties>
  </macro>
</macros>"#;
        assert_eq!(
            parse_macro_identification(xml_empty_name).as_deref(),
            Some("Fallback Cruiser")
        );
    }

    #[test]
    fn returns_none_when_no_identification() {
        let xml = br#"<macros><macro name="x"><properties/></macro></macros>"#;
        assert_eq!(parse_macro_identification(xml), None);
    }

    #[test]
    fn returns_none_when_no_name_attr() {
        let xml = br#"<macros><macro><properties>
          <identification makerrace="x" />
        </properties></macro></macros>"#;
        assert_eq!(parse_macro_identification(xml), None);
    }

    #[test]
    fn first_identification_wins() {
        let xml = br#"<macros>
  <macro name="a"><properties><identification name="{20101,1}"/></properties></macro>
  <macro name="b"><properties><identification name="{20101,2}"/></properties></macro>
</macros>"#;
        assert_eq!(
            parse_macro_identification(xml).as_deref(),
            Some("{20101,1}")
        );
    }

    #[test]
    fn parse_all_identifications_handles_multi_macro_bundle_and_nested_refs() {
        let xml = br#"<?xml version="1.0" encoding="utf-8"?>
<macros>
  <macro name="Ship_Mod_Alpha_Macro" class="ship_l">
    <connections>
      <connection ref="con_turret">
        <macro ref="turret_arg_m_laser_01_macro" connection="space"/>
      </connection>
      <connection ref="con_cockpit">
        <macro ref="cockpit_generic_macro" connection="space">
          <properties/>
        </macro>
      </connection>
    </connections>
    <properties>
      <identification name="{99999,101}" makerrace="argon"/>
    </properties>
  </macro>
  <macro name="Ship_Mod_Beta_Macro" class="ship_m">
    <properties>
      <identification basename="Beta &amp; Co."/>
    </properties>
  </macro>
</macros>"#;
        let map = parse_all_macro_identifications(xml);
        assert_eq!(map.len(), 2);
        assert_eq!(
            map.get("ship_mod_alpha_macro").map(String::as_str),
            Some("{99999,101}")
        );
        assert_eq!(
            map.get("ship_mod_beta_macro").map(String::as_str),
            Some("Beta & Co.")
        );
    }

    #[test]
    fn parse_all_production_wares_handles_multi_macro_and_ware_variants() {
        let xml = br#"<macros>
  <macro name="Prod_Gen_EnergyCells_Macro" class="production">
    <properties><identification name="{20104,10801}"/></properties>
    <production wares="EnergyCells"><queue ware="energycells"/></production>
  </macro>
  <macro name="Prod_Mod_Kyber_Macro" class="production">
    <properties><identification name="Kyber Refinery"/></properties>
    <production ware="KyberCrystals, Water"/>
  </macro>
  <macro name="Ship_Not_Prod_Macro" class="ship_s">
    <properties><identification name="Scout"/></properties>
  </macro>
</macros>"#;
        let map = parse_all_macro_production_wares(xml);
        assert_eq!(map.len(), 2);
        assert_eq!(
            map.get("prod_gen_energycells_macro").map(String::as_str),
            Some("energycells")
        );
        assert_eq!(
            map.get("prod_mod_kyber_macro").map(String::as_str),
            Some("kybercrystals")
        );
    }

    #[test]
    fn parse_all_macro_stats_extracts_hull_shield_and_storage() {
        let xml = br#"<macros>
          <macro name="ship_arg_l_destroyer_01_a_macro" class="ship_l">
            <properties>
              <hull max="115000"/>
            </properties>
          </macro>
          <macro name="shield_arg_l_standard_01_mk2_macro" class="shieldgenerator">
            <properties>
              <recharge max="65688" rate="405" delay="15"/>
              <hull max="3000" threshold="0.2"/>
            </properties>
          </macro>
          <macro name="storage_arg_l_destroyer_01_a_macro" class="storage">
            <properties>
              <cargo max="3100" tags="container"/>
              <hull integrated="1"/>
            </properties>
          </macro>
          <macro name="ship_kha_m_fighter_01_a_macro" class="ship_m">
            <properties>
              <hull max="4000" scrapware="rawkhaakscrap"/>
            </properties>
          </macro>
        </macros>"#;
        let stats = parse_all_macro_stats(xml);
        assert_eq!(
            stats.hull_max.get("ship_arg_l_destroyer_01_a_macro"),
            Some(&115_000.0)
        );
        assert!(
            !stats
                .hull_max
                .contains_key("shield_arg_l_standard_01_mk2_macro"),
            "shieldgenerator surface hull must not pollute hull_max"
        );
        assert_eq!(
            stats.shield_max.get("shield_arg_l_standard_01_mk2_macro"),
            Some(&65_688.0)
        );
        let st = stats
            .storage
            .get("storage_arg_l_destroyer_01_a_macro")
            .unwrap();
        assert_eq!(st.max_volume, 3100);
        assert_eq!(st.tags, "container");
        assert_eq!(
            stats
                .scrap_ware
                .get("ship_kha_m_fighter_01_a_macro")
                .map(String::as_str),
            Some("rawkhaakscrap")
        );
    }

    #[test]
    fn parse_all_macro_stats_extracts_ship_roles_with_precedence_in_both_tag_orders() {
        let xml = br#"<macros>
          <!-- ship_type before purpose: lasertower beats fight -->
          <macro name="ship_gen_xs_lasertower_01_a_macro" class="ship_xs">
            <properties>
              <ship type="lasertower"/>
              <purpose primary="fight"/>
            </properties>
          </macro>
          <!-- purpose before ship_type: lasertower still beats fight -->
          <macro name="ship_gen_s_lasertower_01_a_macro" class="ship_s">
            <properties>
              <purpose primary="fight"/>
              <ship type="lasertower"/>
            </properties>
          </macro>
          <!-- purpose before ship_type: resupplier beats fight -->
          <macro name="ship_arg_xl_resupplier_01_a_macro" class="ship_xl">
            <properties>
              <purpose primary="fight"/>
              <ship type="resupplier"/>
            </properties>
          </macro>
          <!-- ship_type before purpose: resupplier beats fight -->
          <macro name="ship_par_xl_resupplier_01_a_macro" class="ship_xl">
            <properties>
              <ship type="resupplier"/>
              <purpose primary="fight"/>
            </properties>
          </macro>
          <!-- Drones (xsdrone / smalldrone / drone) -->
          <macro name="ship_gen_xs_cargodrone_01_a_macro" class="ship_xs">
            <properties>
              <ship type="xsdrone"/>
              <purpose primary="trade"/>
            </properties>
          </macro>
          <macro name="ship_gen_s_fightingdrone_01_a_macro" class="ship_s">
            <properties>
              <purpose primary="fight"/>
              <ship type="smalldrone"/>
            </properties>
          </macro>
          <!-- Combat & NonCombat vanilla ship types -->
          <macro name="ship_arg_l_destroyer_01_a_macro" class="ship_l">
            <properties>
              <ship type="destroyer"/>
              <purpose primary="fight"/>
            </properties>
          </macro>
          <macro name="ship_arg_xl_builder_01_a_macro" class="ship_xl">
            <properties>
              <ship type="builder"/>
              <purpose primary="build"/>
            </properties>
          </macro>
          <macro name="ship_ter_l_miner_solid_01_a_macro" class="ship_l">
            <properties>
              <ship type="largeminer"/>
              <purpose primary="mine"/>
            </properties>
          </macro>
          <!-- SWI / modded custom <ship type> falls back to <purpose primary> -->
          <macro name="ship_imp_xl_isd2_macro" class="ship_xl">
            <properties>
              <ship type="stardestroyer"/>
              <purpose primary="fight"/>
            </properties>
          </macro>
          <macro name="ship_reb_l_gr75_macro" class="ship_l">
            <properties>
              <purpose primary="trade"/>
              <ship type="mediumtransport"/>
            </properties>
          </macro>
          <!-- Purpose-only (no <ship> tag) -->
          <macro name="ship_mod_patrol_macro" class="ship_m">
            <properties>
              <purpose primary="patrol"/>
            </properties>
          </macro>
          <macro name="ship_mod_explore_macro" class="ship_s">
            <properties>
              <purpose primary="explore"/>
            </properties>
          </macro>
          <!-- Satellite has hull only, no ship role -->
          <macro name="eq_arg_satellite_01_macro" class="satellite">
            <properties>
              <hull max="100"/>
            </properties>
          </macro>
        </macros>"#;

        let stats = parse_all_macro_stats(xml);
        assert_eq!(
            stats.ship_roles.get("ship_gen_xs_lasertower_01_a_macro"),
            Some(&ShipRole::LaserTower)
        );
        assert_eq!(
            stats.ship_roles.get("ship_gen_s_lasertower_01_a_macro"),
            Some(&ShipRole::LaserTower)
        );
        assert_eq!(
            stats.ship_roles.get("ship_arg_xl_resupplier_01_a_macro"),
            Some(&ShipRole::NonCombat)
        );
        assert_eq!(
            stats.ship_roles.get("ship_par_xl_resupplier_01_a_macro"),
            Some(&ShipRole::NonCombat)
        );
        assert_eq!(
            stats.ship_roles.get("ship_gen_xs_cargodrone_01_a_macro"),
            Some(&ShipRole::Drone)
        );
        assert_eq!(
            stats.ship_roles.get("ship_gen_s_fightingdrone_01_a_macro"),
            Some(&ShipRole::Drone)
        );
        assert_eq!(
            stats.ship_roles.get("ship_arg_l_destroyer_01_a_macro"),
            Some(&ShipRole::Combat)
        );
        assert_eq!(
            stats.ship_roles.get("ship_arg_xl_builder_01_a_macro"),
            Some(&ShipRole::NonCombat)
        );
        assert_eq!(
            stats.ship_roles.get("ship_ter_l_miner_solid_01_a_macro"),
            Some(&ShipRole::NonCombat)
        );
        assert_eq!(
            stats.ship_roles.get("ship_imp_xl_isd2_macro"),
            Some(&ShipRole::Combat)
        );
        assert_eq!(
            stats.ship_roles.get("ship_reb_l_gr75_macro"),
            Some(&ShipRole::NonCombat)
        );
        assert_eq!(
            stats.ship_roles.get("ship_mod_patrol_macro"),
            Some(&ShipRole::Combat)
        );
        assert_eq!(
            stats.ship_roles.get("ship_mod_explore_macro"),
            Some(&ShipRole::NonCombat)
        );
        assert_eq!(
            stats.hull_max.get("eq_arg_satellite_01_macro"),
            Some(&100.0)
        );
        assert!(!stats.ship_roles.contains_key("eq_arg_satellite_01_macro"));
    }
}

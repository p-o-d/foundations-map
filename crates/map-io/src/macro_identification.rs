//! Extracts `<identification name/basename>` display refs and `<production wares>`
//! from single- and multi-macro X4 definition files.

use std::collections::HashMap;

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
}

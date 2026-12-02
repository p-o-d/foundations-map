//! Comprehensive synthetic integration tests for modded X4: Foundations games:
//! 1. Vanilla-galaxy expansion mod (loose files + RFC 5261 `<diff>` + non-vanilla
//!    cluster/sector/zone/gate/superhighway names + VRO-style ship macro diff +
//!    custom `assets/ships/` macro + neutral/localized translations with `&apos;` +
//!    custom faction/color alias + `resourceareas.xml` + `god.xml` zone offset +
//!    matching modded savegame with 64-bit EntityId & dynamic MD-created gates).
//! 2. Total-conversion custom galaxy (`subst_01.cat/dat` + `ext_01.cat/dat` +
//!    `maps/swi_galaxy/` + `<profile>/content.xml` disabled-mod exclusion + zero
//!    vanilla leakage + save-patch `missing_extensions` reporting).
//! 3. Non-English locale fallback chain (`t/0001.xml` -> `t/0001-l044.xml` ->
//!    `t/0001-l049.xml`) and `libraries/region_definitions.xml` yield fallback.

use std::path::Path;

use map_domain::objects::StaticObjectKind;
use map_domain::resources::ResourceTier;
use map_domain::translations::x4_display_name;
use map_domain::universe::GateType;
use map_io::save_parser;
use map_io::xml_parser::{GalaxyLoadOptions, parse_galaxy_from_game_with_options};

/// Build a valid `<stem>.cat` + `<stem>.dat` archive pair in `dir`.
fn write_cat_dat(dir: &Path, stem: &str, entries: &[(&str, &[u8])]) {
    std::fs::create_dir_all(dir).expect("create archive dir");
    let mut cat = String::new();
    let mut dat = Vec::new();
    for (vfs_path, data) in entries {
        cat.push_str(&format!(
            "{vfs_path} {} 0 00000000000000000000000000000000\n",
            data.len()
        ));
        dat.extend_from_slice(data);
    }
    std::fs::write(dir.join(format!("{stem}.cat")), cat).expect("write .cat");
    std::fs::write(dir.join(format!("{stem}.dat")), dat).expect("write .dat");
}

/// Write a loose file creating parent directories automatically.
fn write_loose(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create loose parent dir");
    }
    std::fs::write(&path, content).expect("write loose file");
}

#[test]
fn vanilla_galaxy_expansion_mod_end_to_end() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let game_dir = tmp.path().join("game");

    // -------------------------------------------------------------------------
    // Base game 01.cat/dat: minimal vanilla galaxy (Argon Prime + a cluster
    // that the mod will remove via `<diff><remove/>`).
    // -------------------------------------------------------------------------
    let base_t_044 = br#"<?xml version="1.0" encoding="utf-8"?>
<language id="44">
  <page id="20003">
    <t id="10001">Argon Prime</t>
  </page>
  <page id="20004">
    <t id="10011">Argon Prime</t>
  </page>
  <page id="20101">
    <t id="1001">Behemoth Vanguard</t>
  </page>
  <page id="20201">
    <t id="1101">Energy Cells(ware hint)</t>
  </page>
  <page id="20203">
    <t id="201">Argon Federation(faction)</t>
    <t id="203">ARG</t>
  </page>
</language>"#;

    let base_galaxy = br#"<?xml version="1.0" encoding="utf-8"?>
<macros>
  <macro name="xu_ep2_universe_macro" class="galaxy">
    <connections>
      <connection name="Cluster_01_connection" ref="clusters">
        <offset><position x="0" y="0" z="0"/></offset>
        <macro ref="Cluster_01_macro" connection="galaxy"/>
      </connection>
      <connection name="Cluster_99_removed_connection" ref="clusters">
        <offset><position x="5000000" y="0" z="0"/></offset>
        <macro ref="Cluster_99_removed_macro" connection="galaxy"/>
      </connection>
    </connections>
  </macro>
</macros>"#;

    let base_clusters = br#"<?xml version="1.0" encoding="utf-8"?>
<macros>
  <macro name="Cluster_01_macro" class="cluster">
    <connections>
      <connection name="Cluster_01_Sector001_connection" ref="sectors">
        <offset><position x="0" y="0" z="0"/></offset>
        <macro ref="Cluster_01_Sector001_macro" connection="cluster"/>
      </connection>
    </connections>
  </macro>
  <macro name="Cluster_99_removed_macro" class="cluster">
    <connections>
      <connection name="Cluster_99_Sector001_connection" ref="sectors">
        <offset><position x="0" y="0" z="0"/></offset>
        <macro ref="Cluster_99_Sector001_macro" connection="cluster"/>
      </connection>
    </connections>
  </macro>
</macros>"#;

    let base_sectors = br#"<?xml version="1.0" encoding="utf-8"?>
<macros>
  <macro name="Cluster_01_Sector001_macro" class="sector">
    <connections>
      <connection name="Zone001_Cluster_01_Sector001_connection" ref="zones">
        <offset><position x="20000" y="0" z="10000"/></offset>
        <macro ref="Zone001_Cluster_01_Sector001_macro" connection="sector"/>
      </connection>
    </connections>
  </macro>
</macros>"#;

    let base_zones = br#"<?xml version="1.0" encoding="utf-8"?>
<macros>
  <macro name="Zone001_Cluster_01_Sector001_macro" class="zone">
    <connections>
      <connection name="connection_ClusterGate001ToMod" ref="gates">
        <offset><position x="1000" y="0" z="2000"/></offset>
        <macro ref="props_gates_anc_gate_macro" connection="space"/>
      </connection>
    </connections>
  </macro>
</macros>"#;

    let base_mapdefaults = br#"<?xml version="1.0" encoding="utf-8"?>
<defaults>
  <dataset macro="Cluster_01_macro">
    <properties><identification name="{20003,10001}"/></properties>
  </dataset>
  <dataset macro="Cluster_01_Sector001_macro">
    <properties>
      <identification name="{20004,10011}"/>
      <resourceareas>
        <resourcearea amount="1" ref="sphere_large_ore_low_slow"/>
      </resourceareas>
    </properties>
  </dataset>
</defaults>"#;

    let base_wares = br#"<?xml version="1.0" encoding="utf-8"?>
<wares>
  <ware id="energycells" name="{20201,1101}" group="energy"/>
  <ware id="kyber_ore" name="Kyber Ore" group="minerals"/>
</wares>"#;

    let base_factions = br#"<?xml version="1.0" encoding="utf-8"?>
<factions>
  <faction id="argon" name="{20203,201}" shortname="{20203,203}"/>
</factions>"#;

    let base_colors = br#"<?xml version="1.0" encoding="utf-8"?>
<colormap>
  <colors>
    <color id="azure_dark" r="40" g="100" b="220" a="255"/>
    <color id="crimson_base" r="220" g="35" b="45" a="255"/>
  </colors>
  <mappings>
    <mapping id="faction_argon" ref="azure_dark"/>
  </mappings>
</colormap>"#;

    let base_index_macros = br#"<?xml version="1.0" encoding="utf-8"?>
<index>
  <entry name="xu_ep2_universe_macro" value="maps\xu_ep2_universe\galaxy"/>
  <entry name="ship_arg_l_destroyer_01_a_macro" value="assets\units\size_l\macros\ship_arg_l_destroyer_01_a_macro"/>
</index>"#;

    let base_destroyer_macro = br#"<?xml version="1.0" encoding="utf-8"?>
<macros>
  <macro name="ship_arg_l_destroyer_01_a_macro" class="ship_l">
    <properties>
      <identification name="{20101,1001}" makerrace="argon"/>
      <hull max="10000"/>
    </properties>
  </macro>
</macros>"#;

    write_cat_dat(
        &game_dir,
        "01",
        &[
            ("t/0001-l044.xml", base_t_044),
            ("maps/xu_ep2_universe/galaxy.xml", base_galaxy),
            ("maps/xu_ep2_universe/clusters.xml", base_clusters),
            ("maps/xu_ep2_universe/sectors.xml", base_sectors),
            ("maps/xu_ep2_universe/zones.xml", base_zones),
            ("libraries/mapdefaults.xml", base_mapdefaults),
            ("libraries/wares.xml", base_wares),
            ("libraries/factions.xml", base_factions),
            ("libraries/colors.xml", base_colors),
            ("index/macros.xml", base_index_macros),
            (
                "assets/units/size_l/macros/ship_arg_l_destroyer_01_a_macro.xml",
                base_destroyer_macro,
            ),
        ],
    );

    // -------------------------------------------------------------------------
    // Loose-file expansion mod in `extensions/my_expansion/`
    // -------------------------------------------------------------------------
    let mod_dir = game_dir.join("extensions/my_expansion");
    write_loose(
        &mod_dir,
        "content.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<content id="my_expansion" name="My Expansion" version="100" enabled="true"/>"#,
    );

    // Galaxy diff: removes Cluster_99_removed, adds custom cluster + non-vanilla gate link.
    write_loose(
        &mod_dir,
        "maps/xu_ep2_universe/galaxy.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<diff>
  <remove sel="/macros/macro[@name='xu_ep2_universe_macro']/connections/connection[@name='Cluster_99_removed_connection']"/>
  <add sel="/macros/macro[@name='xu_ep2_universe_macro']/connections">
    <connection name="mod_frontier_conn" ref="clusters">
      <offset><position x="15000000" y="0" z="-5000000"/></offset>
      <macro ref="mod_frontier_cluster_macro" connection="galaxy"/>
    </connection>
    <connection name="link_argon_to_mod" ref="destination" path="../Cluster_01_connection/Cluster_01_Sector001_connection/Zone001_Cluster_01_Sector001_connection/connection_ClusterGate001ToMod">
      <macro connection="destination" path="../../../../../mod_frontier_conn/mod_sec_alpha_conn/mod_zone_alpha_conn/mod_gate_north"/>
    </connection>
  </add>
</diff>"#,
    );

    // Clusters diff: adds 2-sector modded cluster with authored relative offsets + superhighway.
    write_loose(
        &mod_dir,
        "maps/xu_ep2_universe/clusters.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<diff>
  <add sel="/macros">
    <macro name="mod_frontier_cluster_macro" class="cluster">
      <connections>
        <connection name="mod_sec_alpha_conn" ref="sectors">
          <offset><position x="-40000" y="0" z="20000"/></offset>
          <macro ref="mod_sector_alpha_macro" connection="cluster"/>
        </connection>
        <connection name="mod_sec_beta_conn" ref="sectors">
          <offset><position x="40000" y="0" z="-20000"/></offset>
          <macro ref="mod_sector_beta_macro" connection="cluster"/>
        </connection>
        <connection name="mod_sh_alpha_to_beta_conn" ref="sechighways">
          <macro ref="mod_sh_alpha_to_beta_macro" connection="cluster">
            <connections>
              <connection ref="entrypoint">
                <macro ref="mod_sh_entry_zone" connection="space"/>
              </connection>
              <connection ref="exitpoint">
                <macro ref="mod_sh_exit_zone" connection="space"/>
              </connection>
            </connections>
          </macro>
        </connection>
      </connections>
    </macro>
  </add>
</diff>"#,
    );

    // Sectors diff: custom zone names (`mod_zone_alpha`, `mod_sh_entry_zone`, etc.).
    write_loose(
        &mod_dir,
        "maps/xu_ep2_universe/sectors.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<diff>
  <add sel="/macros">
    <macro name="mod_sector_alpha_macro" class="sector">
      <connections>
        <connection name="mod_zone_alpha_conn" ref="zones">
          <offset><position x="30000" y="1000" z="-15000"/></offset>
          <macro ref="mod_zone_alpha" connection="sector"/>
        </connection>
        <connection name="mod_sh_entry_conn" ref="zones">
          <offset><position x="50000" y="0" z="0"/></offset>
          <macro ref="mod_sh_entry_zone" connection="sector"/>
        </connection>
      </connections>
    </macro>
    <macro name="mod_sector_beta_macro" class="sector">
      <connections>
        <connection name="mod_zone_beta_conn" ref="zones">
          <offset><position x="-10000" y="0" z="25000"/></offset>
          <macro ref="mod_zone_beta" connection="sector"/>
        </connection>
        <connection name="mod_sh_exit_conn" ref="zones">
          <offset><position x="-50000" y="0" z="0"/></offset>
          <macro ref="mod_sh_exit_zone" connection="sector"/>
        </connection>
      </connections>
    </macro>
  </add>
</diff>"#,
    );

    // Zones diff: custom zone `mod_zone_alpha` with custom gate `mod_gate_north`.
    write_loose(
        &mod_dir,
        "maps/xu_ep2_universe/zones.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<diff>
  <add sel="/macros">
    <macro name="mod_zone_alpha" class="zone">
      <connections>
        <connection name="mod_gate_north" ref="gates">
          <offset>
            <position x="5000" y="0" z="5000"/>
            <quaternion qx="0" qy="0" qz="0" qw="0"/>
          </offset>
          <macro ref="props_gates_anc_gate_macro" connection="space"/>
        </connection>
      </connections>
    </macro>
  </add>
</diff>"#,
    );

    // VRO-style ship balance `<diff>` modifying only hull max — MUST preserve `<identification>`.
    write_loose(
        &mod_dir,
        "assets/units/size_l/macros/ship_arg_l_destroyer_01_a_macro.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<diff>
  <replace sel="//hull/@max">25000</replace>
</diff>"#,
    );

    // Brand-new modded ship macro in non-vanilla `assets/ships/` directory.
    write_loose(
        &mod_dir,
        "assets/ships/custom_corvette_macro.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<macros>
  <macro name="mod_corvette_mk1_macro" class="ship_m">
    <properties>
      <identification name="{99900,10}" makerrace="rebels"/>
    </properties>
  </macro>
</macros>"#,
    );

    // index/macros.xml diff registering the custom ship macro.
    write_loose(
        &mod_dir,
        "index/macros.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<diff>
  <add sel="/index">
    <entry name="mod_corvette_mk1_macro" value="extensions\my_expansion\assets\ships\custom_corvette_macro"/>
  </add>
</diff>"#,
    );

    // Language-neutral `t/0001.xml` + uppercase `t/0001-L044.xml` with `&apos;` & `&amp;`.
    write_loose(
        &mod_dir,
        "t/0001.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<language>
  <page id="99900">
    <t id="1">Neutral Alpha</t>
    <t id="2">Modded Beta</t>
    <t id="10">Neutral Corvette</t>
  </page>
</language>"#,
    );
    write_loose(
        &mod_dir,
        "t/0001-L044.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<language id="44">
  <page id="99900">
    <t id="1">Kestrel&apos;s Reach</t>
    <t id="10">Vanguard&apos;s Corvette &amp; Escort</t>
  </page>
</language>"#,
    );

    // Modded faction with literal name + `<color ref>` alias to base color.
    write_loose(
        &mod_dir,
        "libraries/factions.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<diff>
  <add sel="/factions">
    <faction id="rebels" name="Rebel Alliance" shortname="REB">
      <color ref="rebel_crimson"/>
    </faction>
  </add>
</diff>"#,
    );
    write_loose(
        &mod_dir,
        "libraries/colors.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<diff>
  <add sel="/colormap/colors">
    <color id="rebel_crimson" ref="crimson_base"/>
  </add>
</diff>"#,
    );

    // Custom `libraries/resourceareas.xml` + `<diff>` on `libraries/mapdefaults.xml`
    // replacing vanilla Argon Prime yields AND adding modded sector datasets.
    write_loose(
        &mod_dir,
        "libraries/resourceareas.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<resourceareas>
  <resourcearea id="mod_kyber_rich">
    <resource ware="Kyber_Ore" yield="veryhigh"/>
  </resourcearea>
</resourceareas>"#,
    );
    write_loose(
        &mod_dir,
        "libraries/mapdefaults.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<diff>
  <replace sel="/defaults/dataset[@macro='Cluster_01_Sector001_macro']/properties/resourceareas">
    <resourceareas>
      <resourcearea amount="4" ref="sphere_large_ore_high_slow"/>
    </resourceareas>
  </replace>
  <add sel="/defaults">
    <dataset macro="mod_frontier_cluster_macro">
      <properties><identification name="Outer Frontier"/></properties>
    </dataset>
    <dataset macro="mod_sector_alpha_macro">
      <properties>
        <identification name="{99900,1}"/>
        <resourceareas>
          <resourcearea amount="3" ref="mod_kyber_rich"/>
        </resourceareas>
      </properties>
    </dataset>
    <dataset macro="mod_sector_beta_macro">
      <properties>
        <identification name="{99900,2}"/>
        <resourceareas>
          <resourcearea amount="2" ref="sphere_large_raw_scrap_medium_slow"/>
        </resourceareas>
      </properties>
    </dataset>
  </add>
</diff>"#,
    );

    // `libraries/god.xml` placing a station inside `mod_zone_alpha` (zone-relative coords).
    write_loose(
        &mod_dir,
        "libraries/god.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<god>
  <objects>
    <object id="mod_outpost_01">
      <location class="zone" macro="mod_zone_alpha"/>
      <position x="2000" y="500" z="-5000"/>
      <object macro="mod_frontier_station_macro"/>
    </object>
  </objects>
</god>"#,
    );

    // -------------------------------------------------------------------------
    // Load modded galaxy via VFS + XML diff engine.
    // -------------------------------------------------------------------------
    let mut universe =
        parse_galaxy_from_game_with_options(&game_dir, 44, &GalaxyLoadOptions::default())
            .expect("parse modded vanilla-expansion galaxy");

    assert_eq!(universe.galaxy_macro, "xu_ep2_universe_macro");
    assert_eq!(universe.active_extensions, vec!["my_expansion".to_string()]);
    assert!(universe.missing_extensions.is_empty());
    assert_eq!(universe.available_locales, vec![44]);

    // Removed cluster must NOT appear at (0, 0).
    assert_eq!(universe.clusters.len(), 2);
    assert_eq!(universe.sectors.len(), 3);
    assert!(
        !universe
            .sector_macros
            .contains_key("cluster_99_sector001_macro"),
        "removed cluster's sector must not spawn"
    );

    let argon_id = universe.sector_macros["cluster_01_sector001_macro"];
    let alpha_id = universe.sector_macros["mod_sector_alpha_macro"];
    let beta_id = universe.sector_macros["mod_sector_beta_macro"];

    // Verify translations: neutral `t/0001.xml` + uppercase `t/0001-L044.xml` with `&apos;`.
    assert_eq!(universe.sector(argon_id).unwrap().name, "Argon Prime");
    assert_eq!(universe.sector(alpha_id).unwrap().name, "Kestrel's Reach");
    assert_eq!(universe.sector(beta_id).unwrap().name, "Modded Beta");

    // Verify authored relative sector positions preserved for multi-sector cluster.
    assert_eq!(
        universe.sector_relative_positions.get(&alpha_id).copied(),
        Some(glam::Vec2::new(-40_000.0, 20_000.0))
    );
    assert_eq!(
        universe.sector_relative_positions.get(&beta_id).copied(),
        Some(glam::Vec2::new(40_000.0, -20_000.0))
    );

    // Verify jumpgate link between vanilla Argon Prime and modded Kestrel's Reach.
    assert!(
        universe
            .connections
            .iter()
            .any(|c| c.gate_type == GateType::Standard
                && c.active
                && ((c.from == argon_id && c.to == alpha_id)
                    || (c.from == alpha_id && c.to == argon_id))),
        "standard jumpgate connection between vanilla and modded sector must resolve"
    );

    // Verify 3D gate in Kestrel's Reach has zone offset + gate offset = (35, 1, -10) km
    // and finite rotation even with zero quaternion `(0,0,0,0)`.
    let alpha_sec = universe.sector(alpha_id).unwrap();
    let north_gate = alpha_sec
        .static_objects
        .iter()
        .find(|o| o.kind == StaticObjectKind::Gate)
        .expect("mod_gate_north in Kestrel's Reach");
    assert_eq!(north_gate.name, "Gate → Argon Prime");
    assert!((north_gate.position.x - 35.0).abs() < 1e-3);
    assert!((north_gate.position.y - 1.0).abs() < 1e-3);
    assert!((north_gate.position.z - (-10.0)).abs() < 1e-3);
    let rot = north_gate.rotation.expect("gate rotation");
    assert!(rot.0.is_finite() && rot.1.is_finite() && rot.2.is_finite());

    // Verify god.xml station in `mod_zone_alpha` added zone_positions offset = (32, 1.5, -20) km.
    let god_station = alpha_sec
        .static_objects
        .iter()
        .find(|o| o.kind == StaticObjectKind::Station)
        .expect("god.xml station in Kestrel's Reach");
    assert!((god_station.position.x - 32.0).abs() < 1e-3);
    assert!((god_station.position.y - 1.5).abs() < 1e-3);
    assert!((god_station.position.z - (-20.0)).abs() < 1e-3);

    // Verify non-`shcon` superhighway from Kestrel's Reach -> Modded Beta.
    assert!(
        universe
            .connections
            .iter()
            .any(|c| c.gate_type == GateType::Superhighway
                && c.from == alpha_id
                && c.to == beta_id),
        "superhighway connection without shcon naming must resolve via zone_to_sector"
    );
    assert!(
        alpha_sec.static_objects.iter().any(|o| {
            o.kind == StaticObjectKind::Highway && o.name == "Superhighway Entry → Modded Beta"
        }),
        "superhighway entry object in Kestrel's Reach"
    );
    assert!(
        universe
            .sector(beta_id)
            .unwrap()
            .static_objects
            .iter()
            .any(|o| {
                o.kind == StaticObjectKind::Highway
                    && o.name == "Superhighway Exit ← Kestrel's Reach"
            }),
        "superhighway exit object in Modded Beta"
    );

    // Verify VRO-diffed vanilla destroyer retained `<identification>` AND new modded ship
    // in `assets/ships/` loaded cleanly with `&apos;` & `&amp;` intact.
    assert_eq!(
        universe
            .macro_identifications
            .get("ship_arg_l_destroyer_01_a_macro")
            .map(String::as_str),
        Some("{20101,1001}")
    );
    let corvette_ref = universe
        .macro_identifications
        .get("mod_corvette_mk1_macro")
        .expect("custom corvette macro identification loaded from assets/ships/");
    assert_eq!(corvette_ref, "{99900,10}");
    assert_eq!(
        x4_display_name(corvette_ref, &universe.translations),
        "Vanguard's Corvette & Escort"
    );

    // Verify ware name ran through `x4_display_name` (stripping `(ware hint)`).
    assert_eq!(
        universe.ware_names.get("energycells").map(String::as_str),
        Some("Energy Cells")
    );

    // Verify factions & color alias resolution.
    let argon_fid = universe.faction_strings["argon"];
    assert_eq!(
        universe.faction_table[&argon_fid].display_name,
        "Argon Federation"
    );
    assert_eq!(universe.faction_table[&argon_fid].short_name, "ARG");
    assert_eq!(
        universe.faction_table[&argon_fid].color,
        [40, 100, 220, 255]
    );

    let rebels_fid = universe.faction_strings["rebels"];
    assert_eq!(
        universe.faction_table[&rebels_fid].display_name,
        "Rebel Alliance"
    );
    assert_eq!(universe.faction_table[&rebels_fid].short_name, "REB");
    assert_eq!(
        universe.faction_table[&rebels_fid].color,
        [220, 35, 45, 255]
    );

    // Verify resources: Argon Prime replaced without duplication; modded sectors parsed
    // via `resourceareas.xml` and multi-word `sphere_` fallback.
    let argon_res = &universe.sector_resources[&argon_id];
    assert_eq!(
        argon_res.len(),
        1,
        "diff-replaced yields must not duplicate"
    );
    assert_eq!(argon_res[0].ware, "ore");
    assert_eq!(argon_res[0].tier, ResourceTier::High);
    assert_eq!(argon_res[0].amount, 4);

    let alpha_res = &universe.sector_resources[&alpha_id];
    assert_eq!(alpha_res.len(), 1);
    assert_eq!(alpha_res[0].ware, "kyber_ore");
    assert_eq!(alpha_res[0].tier, ResourceTier::VeryHigh);
    assert_eq!(alpha_res[0].amount, 3);

    let beta_res = &universe.sector_resources[&beta_id];
    assert_eq!(beta_res.len(), 1);
    assert_eq!(beta_res[0].ware, "raw_scrap");
    assert_eq!(beta_res[0].tier, ResourceTier::Medium);
    assert_eq!(beta_res[0].amount, 2);

    // -------------------------------------------------------------------------
    // Parse a matching synthetic modded savegame with:
    // - `<info><patches>`
    // - 64-bit entity ID `[0x100000042]` for a modded ship in `mod_sector_alpha_macro`
    // - Dynamic MD-created gate pair linking Argon Prime <-> Modded Beta
    // -------------------------------------------------------------------------
    let save_path = tmp.path().join("modded_save.xml");
    let save_xml = br#"<?xml version="1.0" encoding="utf-8"?>
<savegame>
  <info>
    <save name="Modded Test" date="1700000000"/>
    <game id="X4" version="900" build="600000" time="3600.5" modified="1"/>
    <player name="Commander" location="Kestrel&apos;s Reach" money="500000"/>
    <patches>
      <patch extension="my_expansion" version="100" name="My Expansion"/>
    </patches>
  </info>
  <universe>
    <component class="galaxy" macro="xu_ep2_universe_macro" id="[0x1]">
      <connections>
        <connection connection="clusters">
          <component class="cluster" macro="Cluster_01_macro" id="[0x10]">
            <connections>
              <connection connection="sectors">
                <component class="sector" macro="Cluster_01_Sector001_macro" id="[0x11]">
                  <connections>
                    <connection connection="zones">
                      <component class="zone" macro="tempzone" id="[0x12]">
                        <offset><position x="60000" y="0" z="-30000"/></offset>
                        <connections>
                          <connection connection="gates">
                            <component class="gate" macro="props_gates_anc_gate_macro" id="[0x100005001]">
                              <offset><position x="1000" y="2000" z="0"/></offset>
                              <object active="1"/>
                              <connections>
                                <connection connection="destination">
                                  <connected connection="[0x100005002]"/>
                                </connection>
                              </connections>
                            </component>
                          </connection>
                        </connections>
                      </component>
                    </connection>
                  </connections>
                </component>
              </connection>
            </connections>
          </component>
        </connection>
        <connection connection="clusters">
          <component class="cluster" macro="mod_frontier_cluster_macro" id="[0x20]">
            <connections>
              <connection connection="sectors">
                <component class="sector" macro="mod_sector_alpha_macro" id="[0x21]">
                  <connections>
                    <connection connection="zones">
                      <component class="zone" macro="mod_zone_alpha" id="[0x22]">
                        <connections>
                          <connection connection="ships">
                            <component class="ship_m" macro="mod_corvette_mk1_macro" code="REB-001" owner="rebels" id="[0x100000042]">
                              <offset><position x="2000" y="500" z="1000"/></offset>
                            </component>
                          </connection>
                        </connections>
                      </component>
                    </connection>
                  </connections>
                </component>
              </connection>
              <connection connection="sectors">
                <component class="sector" macro="mod_sector_beta_macro" id="[0x25]">
                  <connections>
                    <connection connection="zones">
                      <component class="zone" macro="tempzone" id="[0x26]">
                        <offset><position x="-40000" y="0" z="15000"/></offset>
                        <connections>
                          <connection connection="gates">
                            <component class="gate" macro="props_gates_anc_gate_macro" id="[0x100005002]">
                              <offset><position x="0" y="0" z="0"/></offset>
                              <object active="1"/>
                              <connections>
                                <connection connection="destination">
                                  <connected connection="[0x100005001]"/>
                                </connection>
                              </connections>
                            </component>
                          </connection>
                        </connections>
                      </component>
                    </connection>
                  </connections>
                </component>
              </connection>
            </connections>
          </component>
        </connection>
      </connections>
    </component>
  </universe>
</savegame>"#;
    std::fs::write(&save_path, save_xml).expect("write modded save");

    let mut next_fid = universe.faction_table.len() as u32 + 1;
    let (meta, world, _overrides) = save_parser::parse_save(
        &save_path,
        Some(&universe.sector_macros),
        &universe.zone_positions,
        &mut universe.faction_strings,
        &mut next_fid,
    )
    .expect("parse modded savegame");

    assert!(meta.is_modified);
    assert_eq!(meta.player_location_name, "Kestrel's Reach");
    assert_eq!(meta.galaxy_macro.as_deref(), Some("xu_ep2_universe_macro"));
    assert_eq!(meta.patches.len(), 1);
    assert_eq!(meta.patches[0].extension_id, "my_expansion");

    // 64-bit entity ID `[0x100000042]` placed in modded sector with `mod_zone_alpha` offset!
    let ship_id: u64 = 0x1_0000_0042;
    assert_eq!(world.sectors.get(&ship_id), Some(&alpha_id));
    assert_eq!(world.factions.get(&ship_id), Some(&rebels_fid));
    assert_eq!(
        world.names.get(&ship_id).map(String::as_str),
        Some("mod_corvette_mk1_macro")
    );
    let ship_pos = world.positions[&ship_id];
    // mod_zone_alpha is at (30, 1, -15) km + ship offset (2, 0.5, 1) km = (32, 1.5, -14) km.
    assert!((ship_pos.x - 32.0).abs() < 1e-3);
    assert!((ship_pos.y - 1.5).abs() < 1e-3);
    assert!((ship_pos.z - (-14.0)).abs() < 1e-3);

    // Dynamic MD-created gate pair links Argon Prime <-> Modded Beta in 2D & 3D!
    let static_conn_count = universe.connections.len();
    assert_eq!(world.live_gates.len(), 2);
    universe.apply_live_gates(&world.live_gates);

    assert_eq!(universe.connections.len(), static_conn_count + 1);
    assert!(
        universe
            .connections
            .iter()
            .any(|c| c.gate_type == GateType::Standard
                && c.active
                && ((c.from == argon_id && c.to == beta_id)
                    || (c.from == beta_id && c.to == argon_id))),
        "dynamic MD gate pair must add an active 2D connection"
    );
    assert!(
        universe
            .sector(argon_id)
            .unwrap()
            .static_objects
            .iter()
            .any(|o| o.kind == StaticObjectKind::Gate && o.name == "Gate → Modded Beta"),
        "dynamic MD gate 3D object must appear in Argon Prime"
    );
    assert!(
        universe
            .sector(beta_id)
            .unwrap()
            .static_objects
            .iter()
            .any(|o| o.kind == StaticObjectKind::Gate && o.name == "Gate → Argon Prime"),
        "dynamic MD gate 3D object must appear in Modded Beta"
    );

    // Reloading empty live gates resets cleanly back to static-only state.
    universe.apply_live_gates(&[]);
    assert_eq!(universe.connections.len(), static_conn_count);
    assert!(
        !universe
            .sector(beta_id)
            .unwrap()
            .static_objects
            .iter()
            .any(|o| o.kind == StaticObjectKind::Gate),
        "dynamic MD gates must be removed cleanly on reload"
    );
}

#[test]
fn total_conversion_custom_galaxy_subst_and_profile_toggles() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let game_dir = tmp.path().join("game");
    let profile_dir = tmp.path().join("profile");

    // -------------------------------------------------------------------------
    // Vanilla base 01.cat/dat (must NOT leak into the SWI total conversion!).
    // -------------------------------------------------------------------------
    write_cat_dat(
        &game_dir,
        "01",
        &[
            (
                "t/0001-l044.xml",
                br#"<language id="44">
                  <page id="20004"><t id="10011">Argon Prime</t></page>
                  <page id="20203"><t id="201">Argon Federation</t></page>
                </language>"#,
            ),
            (
                "index/macros.xml",
                br#"<index>
                  <entry name="xu_ep2_universe_macro" value="maps\xu_ep2_universe\galaxy"/>
                </index>"#,
            ),
            (
                "maps/xu_ep2_universe/galaxy.xml",
                br#"<macros>
                  <macro name="xu_ep2_universe_macro" class="galaxy">
                    <connections>
                      <connection name="Cluster_01_connection" ref="clusters">
                        <offset><position x="0" y="0" z="0"/></offset>
                        <macro ref="Cluster_01_macro" connection="galaxy"/>
                      </connection>
                    </connections>
                  </macro>
                </macros>"#,
            ),
            (
                "maps/xu_ep2_universe/clusters.xml",
                br#"<macros>
                  <macro name="Cluster_01_macro" class="cluster">
                    <connections>
                      <connection name="Cluster_01_Sector001_connection" ref="sectors">
                        <macro ref="Cluster_01_Sector001_macro" connection="cluster"/>
                      </connection>
                    </connections>
                  </macro>
                </macros>"#,
            ),
            (
                "libraries/factions.xml",
                br#"<factions><faction id="argon" name="{20203,201}"/></factions>"#,
            ),
            (
                "libraries/colors.xml",
                br#"<colormap><colors><color id="c_arg" r="40" g="90" b="200" a="255"/></colors><mappings><mapping id="faction_argon" ref="c_arg"/></mappings></colormap>"#,
            ),
        ],
    );

    // -------------------------------------------------------------------------
    // Total conversion mod `extensions/swi/` (`subst_01.cat/dat` + `ext_01.cat/dat`)
    // -------------------------------------------------------------------------
    let swi_dir = game_dir.join("extensions/swi");
    write_loose(
        &swi_dir,
        "content.xml",
        br#"<content id="sw_interworlds" name="Star Wars Interworlds" enabled="true"/>"#,
    );

    // `subst_01.cat/dat` replaces base `index/macros.xml` and `libraries/factions.xml`.
    write_cat_dat(
        &swi_dir,
        "subst_01",
        &[
            (
                "index/macros.xml",
                br#"<index>
                  <entry name="swi_galaxy_macro" value="maps\swi_galaxy\galaxy"/>
                </index>"#,
            ),
            (
                "libraries/factions.xml",
                br#"<factions>
                  <faction id="empire" name="Galactic Empire" shortname="IMP"><color ref="emp_white"/></faction>
                </factions>"#,
            ),
            (
                "libraries/colors.xml",
                br#"<colormap><colors><color id="emp_white" r="230" g="230" b="235" a="255"/></colors></colormap>"#,
            ),
        ],
    );

    // `ext_01.cat/dat` supplies the custom `maps/swi_galaxy/*` files.
    write_cat_dat(
        &swi_dir,
        "ext_01",
        &[
            (
                "t/0001-l044.xml",
                br#"<language id="44">
                  <page id="88001">
                    <t id="1">Coruscant</t>
                    <t id="2">Tatooine</t>
                  </page>
                </language>"#,
            ),
            (
                "maps/swi_galaxy/galaxy.xml",
                br#"<macros>
                  <macro name="swi_galaxy_macro" class="galaxy">
                    <connections>
                      <connection name="swi_core_conn" ref="clusters">
                        <offset><position x="0" y="0" z="0"/></offset>
                        <macro ref="swi_coruscant_cluster" connection="galaxy"/>
                      </connection>
                      <connection name="swi_rim_conn" ref="clusters">
                        <offset><position x="25000000" y="0" z="-10000000"/></offset>
                        <macro ref="swi_tatooine_cluster" connection="galaxy"/>
                      </connection>
                      <connection name="swi_hyperlane_1" ref="destination" path="../swi_core_conn/swi_coruscant_sec_conn/swi_coruscant_z_conn/swi_gate_rimward">
                        <macro connection="destination" path="../../../../../swi_rim_conn/swi_tatooine_sec_conn/swi_tatooine_z_conn/swi_gate_coreward"/>
                      </connection>
                    </connections>
                  </macro>
                </macros>"#,
            ),
            (
                "maps/swi_galaxy/clusters.xml",
                br#"<macros>
                  <macro name="swi_coruscant_cluster" class="cluster">
                    <connections>
                      <connection name="swi_coruscant_sec_conn" ref="sectors">
                        <macro ref="swi_coruscant_sector" connection="cluster"/>
                      </connection>
                    </connections>
                  </macro>
                  <macro name="swi_tatooine_cluster" class="cluster">
                    <connections>
                      <connection name="swi_tatooine_sec_conn" ref="sectors">
                        <macro ref="swi_tatooine_sector" connection="cluster"/>
                      </connection>
                    </connections>
                  </macro>
                </macros>"#,
            ),
            (
                "maps/swi_galaxy/sectors.xml",
                br#"<macros>
                  <macro name="swi_coruscant_sector" class="sector">
                    <connections>
                      <connection name="swi_coruscant_z_conn" ref="zones">
                        <offset><position x="10000" y="0" z="0"/></offset>
                        <macro ref="swi_coruscant_zone" connection="sector"/>
                      </connection>
                    </connections>
                  </macro>
                  <macro name="swi_tatooine_sector" class="sector">
                    <connections>
                      <connection name="swi_tatooine_z_conn" ref="zones">
                        <offset><position x="-10000" y="0" z="0"/></offset>
                        <macro ref="swi_tatooine_zone" connection="sector"/>
                      </connection>
                    </connections>
                  </macro>
                </macros>"#,
            ),
            (
                "maps/swi_galaxy/zones.xml",
                br#"<macros>
                  <macro name="swi_coruscant_zone" class="zone">
                    <connections>
                      <connection name="swi_gate_rimward" ref="gates">
                        <offset><position x="5000" y="0" z="0"/></offset>
                        <macro ref="props_gates_anc_gate_macro" connection="space"/>
                      </connection>
                    </connections>
                  </macro>
                  <macro name="swi_tatooine_zone" class="zone">
                    <connections>
                      <connection name="swi_gate_coreward" ref="gates">
                        <offset><position x="-5000" y="0" z="0"/></offset>
                        <macro ref="props_gates_anc_gate_macro" connection="space"/>
                      </connection>
                    </connections>
                  </macro>
                </macros>"#,
            ),
            (
                "libraries/mapdefaults.xml",
                br#"<defaults>
                  <dataset macro="swi_coruscant_sector"><properties><identification name="{88001,1}"/></properties></dataset>
                  <dataset macro="swi_tatooine_sector"><properties><identification name="{88001,2}"/></properties></dataset>
                </defaults>"#,
            ),
        ],
    );

    // -------------------------------------------------------------------------
    // Second extension that adds a 3rd sector — DISABLED in `<profile>/content.xml`
    // -------------------------------------------------------------------------
    let disabled_dir = game_dir.join("extensions/disabled_addon");
    write_loose(
        &disabled_dir,
        "content.xml",
        br#"<content id="disabled_addon" name="Disabled Addon" enabled="true"/>"#,
    );
    write_loose(
        &disabled_dir,
        "maps/swi_galaxy/galaxy.xml",
        br#"<diff>
          <add sel="/macros/macro[@name='swi_galaxy_macro']/connections">
            <connection name="swi_hoth_conn" ref="clusters">
              <offset><position x="-20000000" y="0" z="0"/></offset>
              <macro ref="swi_hoth_cluster" connection="galaxy"/>
            </connection>
          </add>
        </diff>"#,
    );
    write_loose(
        &disabled_dir,
        "maps/swi_galaxy/clusters.xml",
        br#"<diff>
          <add sel="/macros">
            <macro name="swi_hoth_cluster" class="cluster">
              <connections>
                <connection name="swi_hoth_sec_conn" ref="sectors">
                  <macro ref="swi_hoth_sector" connection="cluster"/>
                </connection>
              </connections>
            </macro>
          </add>
        </diff>"#,
    );

    // Profile `content.xml` disables `disabled_addon`.
    write_loose(
        &profile_dir,
        "content.xml",
        br#"<?xml version="1.0" encoding="utf-8"?>
<content>
  <extension id="disabled_addon" enabled="false"/>
</content>"#,
    );

    let universe = parse_galaxy_from_game_with_options(
        &game_dir,
        44,
        &GalaxyLoadOptions {
            profile_dir: Some(&profile_dir),
            active_extensions: None,
            galaxy_macro: None,
        },
    )
    .expect("parse SWI total conversion galaxy");

    // Non-vanilla galaxy macro selected automatically because `subst_01.cat` replaced
    // `index/macros.xml` removing `xu_ep2_universe_macro`!
    assert_eq!(universe.galaxy_macro, "swi_galaxy_macro");
    assert_eq!(
        universe.active_extensions,
        vec!["sw_interworlds".to_string()]
    );
    assert!(universe.missing_extensions.is_empty());

    // ZERO vanilla leakage AND disabled mod excluded.
    assert_eq!(universe.sectors.len(), 2);
    assert_eq!(universe.clusters.len(), 2);
    let names: Vec<&str> = universe.sectors.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"Coruscant"));
    assert!(names.contains(&"Tatooine"));
    assert!(
        !names.contains(&"Argon Prime"),
        "vanilla Argon Prime must NOT leak into total conversion"
    );
    assert!(
        !universe.sector_macros.contains_key("swi_hoth_sector"),
        "disabled mod's sector must be excluded"
    );

    // `subst_01.cat` replaced base `libraries/factions.xml`, so `argon` is gone and `empire` is present.
    assert!(!universe.faction_strings.contains_key("argon"));
    let emp_fid = universe.faction_strings["empire"];
    assert_eq!(
        universe.faction_table[&emp_fid].display_name,
        "Galactic Empire"
    );
    assert_eq!(universe.faction_table[&emp_fid].color, [230, 230, 235, 255]);

    // Jumpgate between Coruscant and Tatooine works cleanly.
    let cor_id = universe.sector_macros["swi_coruscant_sector"];
    let tat_id = universe.sector_macros["swi_tatooine_sector"];
    assert_eq!(universe.connections.len(), 1);
    assert!(universe.connections[0].active);
    assert!(
        (universe.connections[0].from == cor_id && universe.connections[0].to == tat_id)
            || (universe.connections[0].from == tat_id && universe.connections[0].to == cor_id)
    );

    // Save-patch mode: requesting a missing extension records it in `missing_extensions`.
    let requested = vec!["sw_interworlds".to_string(), "missing_mod_xyz".to_string()];
    let universe_patch = parse_galaxy_from_game_with_options(
        &game_dir,
        44,
        &GalaxyLoadOptions {
            profile_dir: Some(&profile_dir),
            active_extensions: Some(&requested),
            galaxy_macro: Some("swi_galaxy_macro"),
        },
    )
    .expect("parse SWI in save-patch mode");
    assert_eq!(
        universe_patch.active_extensions,
        vec!["sw_interworlds".to_string()]
    );
    assert_eq!(
        universe_patch.missing_extensions,
        vec!["missing_mod_xyz".to_string()]
    );
}

#[test]
fn non_english_locale_fallback_and_region_definitions_resources() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let game_dir = tmp.path().join("game");

    write_cat_dat(
        &game_dir,
        "01",
        &[
            // Neutral `t/0001.xml`: base fallback for all locales.
            (
                "t/0001.xml",
                br#"<language><page id="70001">
                  <t id="1">Neutral One</t>
                  <t id="2">Neutral Two</t>
                  <t id="3">Neutral Three</t>
                </page></language>"#,
            ),
            // English `t/0001-l044.xml`: overrides #1 and #2.
            (
                "t/0001-l044.xml",
                br#"<language id="44"><page id="70001">
                  <t id="1">English One</t>
                  <t id="2">English Two</t>
                </page></language>"#,
            ),
            // German `t/0001-l049.xml`: overrides only #1.
            (
                "t/0001-l049.xml",
                br#"<language id="49"><page id="70001">
                  <t id="1">Deutsch Eins</t>
                </page></language>"#,
            ),
            (
                "maps/custom/galaxy.xml",
                br#"<macros>
                  <macro name="custom_gal_macro" class="galaxy">
                    <connections>
                      <connection name="c1_conn" ref="clusters">
                        <offset><position x="0" y="0" z="0"/></offset>
                        <macro ref="c1_macro" connection="galaxy"/>
                      </connection>
                    </connections>
                  </macro>
                </macros>"#,
            ),
            (
                "maps/custom/clusters.xml",
                br#"<macros>
                  <macro name="c1_macro" class="cluster">
                    <connections>
                      <connection name="s1_conn" ref="sectors">
                        <macro ref="s1_macro" connection="cluster"/>
                      </connection>
                      <connection name="reg_conn" ref="regions">
                        <macro ref="region_asteroid_belt_macro" connection="cluster"/>
                      </connection>
                    </connections>
                  </macro>
                  <macro name="region_asteroid_belt_macro" class="region">
                    <properties><region ref="reg_def_belt"/></properties>
                  </macro>
                </macros>"#,
            ),
            (
                "libraries/region_definitions.xml",
                br#"<regions>
                  <region name="reg_def_belt">
                    <resources>
                      <resource ware="silicon" yield="high"/>
                      <resource ware="helium" yield="medium"/>
                    </resources>
                  </region>
                </regions>"#,
            ),
            (
                "libraries/mapdefaults.xml",
                br#"<defaults>
                  <dataset macro="s1_macro"><properties><identification name="{70001,1}"/></properties></dataset>
                </defaults>"#,
            ),
        ],
    );

    // Load with German locale (49):
    // #1 -> German ("Deutsch Eins"), #2 -> English fallback ("English Two"), #3 -> Neutral ("Neutral Three").
    let universe =
        parse_galaxy_from_game_with_options(&game_dir, 49, &GalaxyLoadOptions::default())
            .expect("parse with German locale");

    assert_eq!(universe.available_locales, vec![44, 49]);
    assert_eq!(universe.current_locale, 49);
    assert_eq!(
        universe.translations.get(&(70001, 1)).map(String::as_str),
        Some("Deutsch Eins")
    );
    assert_eq!(
        universe.translations.get(&(70001, 2)).map(String::as_str),
        Some("English Two")
    );
    assert_eq!(
        universe.translations.get(&(70001, 3)).map(String::as_str),
        Some("Neutral Three")
    );

    let s1_id = universe.sector_macros["s1_macro"];
    assert_eq!(universe.sector(s1_id).unwrap().name, "Deutsch Eins");

    // Verify `region_definitions.xml` fallback populated sector resources!
    let res = &universe.sector_resources[&s1_id];
    assert_eq!(res.len(), 2);
    assert!(
        res.iter()
            .any(|r| r.ware == "silicon" && r.tier == ResourceTier::High)
    );
    assert!(
        res.iter()
            .any(|r| r.ware == "helium" && r.tier == ResourceTier::Medium)
    );
}

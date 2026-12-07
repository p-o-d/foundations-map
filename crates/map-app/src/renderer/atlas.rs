//! Icon classification and human-readable object labels for the 3D sector view
//! and inspector panel.

use map_domain::objects::StaticObjectKind;
use map_domain::universe::{ShipRole, Universe};
use map_domain::world::{EntityId, LiveObjectKind, World};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconId {
    Factory,
    WharfShipyard,
    Defense,
    Trading,
    EquipDock,
    HQ,
    PlayerStation,
    GenericStation,
    XlCombat,
    XlNonCombat,
    LargeCombat,
    LargeNonCombat,
    Medium,
    Small,
    Transport,
    Drone,
    Turret,
    Satellite,
    Anomaly,
    ResourceZone,
    VaultClosed,
    VaultOpened,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SuperCategory {
    Station,
    Ship,
    Deployable,
    Static,
}

impl IconId {
    pub fn super_category(self) -> SuperCategory {
        match self {
            IconId::Factory
            | IconId::WharfShipyard
            | IconId::Defense
            | IconId::Trading
            | IconId::EquipDock
            | IconId::HQ
            | IconId::PlayerStation
            | IconId::GenericStation => SuperCategory::Station,

            IconId::XlCombat
            | IconId::XlNonCombat
            | IconId::LargeCombat
            | IconId::LargeNonCombat
            | IconId::Medium
            | IconId::Small
            | IconId::Transport => SuperCategory::Ship,

            IconId::Drone | IconId::Turret | IconId::Satellite => SuperCategory::Deployable,

            IconId::Anomaly | IconId::ResourceZone | IconId::VaultClosed | IconId::VaultOpened => {
                SuperCategory::Static
            }
        }
    }

    /// Clean human-readable label for tooltips and inspector badges.
    pub fn role_label(self) -> &'static str {
        match self {
            IconId::Factory => "Factory",
            IconId::WharfShipyard => "Wharf / Shipyard",
            IconId::Defense => "Defence Station",
            IconId::Trading => "Trade Station",
            IconId::EquipDock => "Equipment Dock",
            IconId::HQ => "Headquarters",
            IconId::PlayerStation => "Player Station",
            IconId::GenericStation => "Station",
            IconId::XlCombat => "XL Warship",
            IconId::XlNonCombat => "XL Utility Ship",
            IconId::LargeCombat => "L Warship",
            IconId::LargeNonCombat => "L Utility Ship",
            IconId::Medium => "Medium Ship",
            IconId::Small => "Small Ship",
            IconId::Transport => "Transport / Miner",
            IconId::Drone => "Drone",
            IconId::Turret => "Laser Tower",
            IconId::Satellite => "Satellite",
            IconId::Anomaly => "Anomaly",
            IconId::ResourceZone => "Resource Zone",
            IconId::VaultClosed => "Vault (Closed)",
            IconId::VaultOpened => "Vault (Opened)",
        }
    }
}

/// Human-readable display label for a `LiveObjectKind` (tests only; UI uses `Tr::live_kind`).
#[cfg(test)]
pub fn live_kind_label(kind: &LiveObjectKind) -> &'static str {
    match kind {
        LiveObjectKind::Station => "Station",
        LiveObjectKind::Vault => "Data Vault",
        LiveObjectKind::Satellite => "Satellite",
        LiveObjectKind::ShipExtraLarge => "XL Capital Ship",
        LiveObjectKind::ShipLarge => "L Capital Ship",
        LiveObjectKind::ShipMedium => "Medium Ship",
        LiveObjectKind::ShipSmall => "Small Ship",
        LiveObjectKind::ShipExtraSmall => "XS Ship / Drone",
    }
}

fn has_token(macro_lc: &str, token: &str) -> bool {
    macro_lc
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part == token)
}

/// Scoped strictly to `ShipExtraSmall | ShipSmall` so L/XL modded warships
/// such as `turret_frigate` never misclassify as deployable laser towers.
fn is_lasertower_macro(m: &str) -> bool {
    m.contains("lasertower")
        || m.contains("laser_tower")
        || has_token(m, "turret")
        || m.contains("weapontower")
}

fn is_non_combat(m: &str, role: Option<ShipRole>) -> bool {
    match role {
        Some(ShipRole::NonCombat) => return true,
        Some(ShipRole::Combat) => return false,
        Some(ShipRole::Drone | ShipRole::LaserTower) | None => {}
    }
    m.contains("trans")
        || m.contains("freight")
        || m.contains("miner")
        || m.contains("hauler")
        || m.contains("cargo")
        || m.contains("builder")
        || m.contains("resuppl")
        || m.contains("supply")
        || m.contains("auxiliary")
        || m.contains("salvager")
        || m.contains("scavenger")
        || m.contains("scrapper")
        || m.contains("compactor")
        || m.contains("trader")
        || m.contains("research")
        || m.contains("expeditionary")
        || m.contains("civilian")
        || m.contains("courier")
        || m.contains("tanker")
        || m.contains("collector")
        || has_token(m, "tug")
        || has_token(m, "aux")
        || has_token(m, "civ")
        || has_token(m, "cv")
}

pub fn classify_live_with_role(
    kind: LiveObjectKind,
    macro_name: &str,
    owner: Option<&str>,
    role: Option<ShipRole>,
) -> IconId {
    let m = macro_name.to_lowercase();
    match kind {
        LiveObjectKind::Station => {
            // Check specific station roles BEFORE generic `PlayerStation` so
            // player Wharfs, Shipyards, Trade stations, Defence platforms & HQs
            // display their exact tactical role icon.
            if m.contains("wharf") || m.contains("shipyard") {
                return IconId::WharfShipyard;
            }
            if m.contains("trading") || m.contains("tradestation") {
                return IconId::Trading;
            }
            if m.contains("defence") || m.contains("defense") {
                return IconId::Defense;
            }
            if m.contains("equip") || m.contains("dock") {
                return IconId::EquipDock;
            }
            if m.contains("hq") || m.contains("admin") || m.contains("headquarter") {
                return IconId::HQ;
            }
            if owner == Some("player") {
                return IconId::PlayerStation;
            }
            if m.contains("factory") || m.contains("refinery") || m.contains("production") {
                return IconId::Factory;
            }
            IconId::GenericStation
        }
        LiveObjectKind::Vault => IconId::VaultClosed,
        LiveObjectKind::Satellite => IconId::Satellite,
        LiveObjectKind::ShipExtraSmall => {
            if role == Some(ShipRole::LaserTower) || is_lasertower_macro(&m) {
                IconId::Turret
            } else if m.contains("spacesuit") || m.contains("escapepod") {
                IconId::Small
            } else {
                IconId::Drone
            }
        }
        LiveObjectKind::ShipSmall => {
            if role == Some(ShipRole::LaserTower) || is_lasertower_macro(&m) {
                IconId::Turret
            } else if role == Some(ShipRole::Drone) || m.contains("drone") {
                IconId::Drone
            } else if is_non_combat(&m, role) {
                IconId::Transport
            } else {
                IconId::Small
            }
        }
        LiveObjectKind::ShipMedium => {
            if role == Some(ShipRole::LaserTower) {
                IconId::Turret
            } else if is_non_combat(&m, role) {
                IconId::Transport
            } else {
                IconId::Medium
            }
        }
        LiveObjectKind::ShipLarge => {
            if role == Some(ShipRole::LaserTower) {
                IconId::Turret
            } else if is_non_combat(&m, role) {
                IconId::LargeNonCombat
            } else {
                IconId::LargeCombat
            }
        }
        LiveObjectKind::ShipExtraLarge => {
            if role == Some(ShipRole::LaserTower) {
                IconId::Turret
            } else if is_non_combat(&m, role) {
                IconId::XlNonCombat
            } else {
                IconId::XlCombat
            }
        }
    }
}

#[allow(dead_code)]
pub fn classify_live(kind: LiveObjectKind, macro_name: &str, owner: Option<&str>) -> IconId {
    classify_live_with_role(kind, macro_name, owner, None)
}

/// World-aware entity classifier that checks save-parsed `wharf_stations`,
/// `shipyard_stations`, `trade_stations`, `production_modules`,
/// `defence_stations`, and `universe.macro_ship_roles` in addition to macro
/// names — matching X4's station and ship role precedence.
pub fn classify_live_entity(
    world: &World,
    universe: &Universe,
    eid: EntityId,
    kind: LiveObjectKind,
    macro_name: &str,
    owner: Option<&str>,
) -> IconId {
    if matches!(kind, LiveObjectKind::Vault) {
        return if world.vault_state_of(eid).is_some_and(|v| v.is_opened) {
            IconId::VaultOpened
        } else {
            IconId::VaultClosed
        };
    }
    if matches!(kind, LiveObjectKind::Satellite) {
        return IconId::Satellite;
    }
    if matches!(kind, LiveObjectKind::Station) {
        if world.wharf_stations.contains(&eid) || world.shipyard_stations.contains(&eid) {
            return IconId::WharfShipyard;
        }
        if world.trade_stations.contains(&eid) {
            return IconId::Trading;
        }
        let m = macro_name.to_lowercase();
        if m.contains("wharf") || m.contains("shipyard") {
            return IconId::WharfShipyard;
        }
        if m.contains("trading") || m.contains("tradestation") {
            return IconId::Trading;
        }
        if m.contains("equip") || m.contains("dock") {
            return IconId::EquipDock;
        }
        if m.contains("hq") || m.contains("admin") || m.contains("headquarter") {
            return IconId::HQ;
        }
        if m.contains("defence") || m.contains("defense") {
            return IconId::Defense;
        }
        let has_prod = !world.production_modules.get(&eid).is_none_or(Vec::is_empty);
        if owner == Some("player") {
            if !has_prod && world.defence_stations.contains(&eid) {
                return IconId::Defense;
            }
            return IconId::PlayerStation;
        }
        if has_prod {
            return IconId::Factory;
        }
        if world.defence_stations.contains(&eid) {
            return IconId::Defense;
        }
        if m.contains("factory") || m.contains("refinery") || m.contains("production") {
            return IconId::Factory;
        }
        return IconId::GenericStation;
    }
    let role = universe
        .macro_ship_roles
        .get(&macro_name.to_lowercase())
        .copied();
    classify_live_with_role(kind, macro_name, owner, role)
}

pub fn classify_static(kind: &StaticObjectKind) -> Option<IconId> {
    match kind {
        StaticObjectKind::Anomaly => Some(IconId::Anomaly),
        StaticObjectKind::ResourceZone => Some(IconId::ResourceZone),
        StaticObjectKind::Station => Some(IconId::GenericStation),
        StaticObjectKind::Gate | StaticObjectKind::Highway => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_live_routes_factory_macro_to_factory_icon() {
        assert_eq!(
            classify_live(
                LiveObjectKind::Station,
                "station_arg_factory_food_01_macro",
                Some("argon")
            ),
            IconId::Factory
        );
    }

    #[test]
    fn classify_live_routes_tradestation_macro_to_trading_icon() {
        assert_eq!(
            classify_live(
                LiveObjectKind::Station,
                "station_arg_tradestation_base_01_macro",
                Some("argon")
            ),
            IconId::Trading
        );
    }

    #[test]
    fn classify_live_entity_respects_wharf_and_trade_sets() {
        let mut w = World::new();
        let u = Universe::default();
        w.wharf_stations.insert(10);
        w.trade_stations.insert(20);
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                10,
                LiveObjectKind::Station,
                "station_generic_01_macro",
                Some("argon")
            ),
            IconId::WharfShipyard
        );
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                20,
                LiveObjectKind::Station,
                "station_generic_02_macro",
                Some("argon")
            ),
            IconId::Trading
        );
    }

    #[test]
    fn classify_live_player_owner_wins_over_macro() {
        assert_eq!(
            classify_live(
                LiveObjectKind::Station,
                "station_arg_factory_food_01_macro",
                Some("player")
            ),
            IconId::PlayerStation
        );
    }

    #[test]
    fn classify_live_large_freighter_routes_to_large_non_combat() {
        assert_eq!(
            classify_live(
                LiveObjectKind::ShipLarge,
                "ship_arg_l_freighter_01_macro",
                Some("argon")
            ),
            IconId::LargeNonCombat
        );
    }

    #[test]
    fn classify_static_returns_none_for_gates_and_highways() {
        assert_eq!(classify_static(&StaticObjectKind::Gate), None);
        assert_eq!(classify_static(&StaticObjectKind::Highway), None);
    }

    #[test]
    fn super_category_station_variants() {
        for v in [
            IconId::Factory,
            IconId::WharfShipyard,
            IconId::Defense,
            IconId::Trading,
            IconId::EquipDock,
            IconId::HQ,
            IconId::PlayerStation,
            IconId::GenericStation,
        ] {
            assert_eq!(v.super_category(), SuperCategory::Station, "{:?}", v);
        }
    }

    #[test]
    fn super_category_ship_variants() {
        for v in [
            IconId::XlCombat,
            IconId::XlNonCombat,
            IconId::LargeCombat,
            IconId::LargeNonCombat,
            IconId::Medium,
            IconId::Small,
            IconId::Transport,
        ] {
            assert_eq!(v.super_category(), SuperCategory::Ship, "{:?}", v);
        }
    }

    #[test]
    fn super_category_deployable_variants() {
        for v in [IconId::Drone, IconId::Turret, IconId::Satellite] {
            assert_eq!(v.super_category(), SuperCategory::Deployable, "{:?}", v);
        }
    }

    #[test]
    fn super_category_static_variants() {
        for v in [
            IconId::Anomaly,
            IconId::ResourceZone,
            IconId::VaultClosed,
            IconId::VaultOpened,
        ] {
            assert_eq!(v.super_category(), SuperCategory::Static, "{:?}", v);
        }
    }

    #[test]
    fn classify_live_entity_distinguishes_closed_and_opened_vaults() {
        use map_domain::world::{VaultKind, VaultState};

        let mut w = World::new();
        let u = Universe::default();
        w.vault_states.insert(
            100,
            VaultState {
                kind: VaultKind::DataVault,
                is_opened: false,
                has_unlocked_tag: false,
                known_to_player: true,
                remaining_pickups: 3,
                has_data_leak: true,
                blueprint_ids: Vec::new(),
            },
        );
        w.vault_states.insert(
            101,
            VaultState {
                kind: VaultKind::ErlkingVault,
                is_opened: true,
                has_unlocked_tag: true,
                known_to_player: true,
                remaining_pickups: 0,
                has_data_leak: false,
                blueprint_ids: Vec::new(),
            },
        );
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                100,
                LiveObjectKind::Vault,
                "landmarks_vault_01_macro",
                Some("ownerless")
            ),
            IconId::VaultClosed
        );
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                101,
                LiveObjectKind::Vault,
                "landmarks_erlking_vault_02_macro",
                Some("ownerless")
            ),
            IconId::VaultOpened
        );
        // Without explicit state, defaults to VaultClosed.
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                102,
                LiveObjectKind::Vault,
                "landmarks_vault_03_macro",
                Some("ownerless")
            ),
            IconId::VaultClosed
        );
        assert_eq!(IconId::VaultClosed.role_label(), "Vault (Closed)");
        assert_eq!(IconId::VaultOpened.role_label(), "Vault (Opened)");
        assert_eq!(live_kind_label(&LiveObjectKind::Vault), "Data Vault");
        assert_eq!(live_kind_label(&LiveObjectKind::Satellite), "Satellite");
    }

    #[test]
    fn classify_live_entity_prioritizes_player_wharfs_defence_hq_and_prod_modules() {
        let mut w = World::new();
        let u = Universe::default();
        w.wharf_stations.insert(1);
        w.defence_stations.insert(2);
        w.production_modules
            .insert(3, vec!["prod_gen_energycells_macro".into()]);

        // Player Wharf beats generic PlayerStation.
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                1,
                LiveObjectKind::Station,
                "station_gen_factory_base_01_macro",
                Some("player")
            ),
            IconId::WharfShipyard
        );
        // Player Defence Platform beats generic PlayerStation.
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                2,
                LiveObjectKind::Station,
                "station_gen_factory_base_01_macro",
                Some("player")
            ),
            IconId::Defense
        );
        // Player HQ beats generic PlayerStation.
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                99,
                LiveObjectKind::Station,
                "station_pla_headquarters_base_01_macro",
                Some("player")
            ),
            IconId::HQ
        );
        // NPC station with production_modules classifies as Factory even with generic macro.
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                3,
                LiveObjectKind::Station,
                "station_mod_generic_01_macro",
                Some("argon")
            ),
            IconId::Factory
        );
    }

    #[test]
    fn factories_equipdocks_and_hqs_with_defence_modules_keep_primary_icon() {
        let mut w = World::new();
        let u = Universe::default();
        // NPC factory with turret defence discs attached.
        w.production_modules
            .insert(10, vec!["prod_gen_hullparts_macro".into()]);
        w.defence_stations.insert(10);
        // Equipment dock with turret defence discs attached.
        w.defence_stations.insert(11);
        // Player HQ with turret defence discs attached.
        w.defence_stations.insert(12);
        // Player factory with turret defence discs attached.
        w.production_modules
            .insert(13, vec!["prod_gen_energycells_macro".into()]);
        w.defence_stations.insert(13);
        // Pure NPC defence platform (no production modules).
        w.defence_stations.insert(14);

        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                10,
                LiveObjectKind::Station,
                "station_gen_factory_base_01_macro",
                Some("argon")
            ),
            IconId::Factory
        );
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                11,
                LiveObjectKind::Station,
                "station_arg_equipdock_01_macro",
                Some("argon")
            ),
            IconId::EquipDock
        );
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                12,
                LiveObjectKind::Station,
                "station_pla_headquarters_base_01_macro",
                Some("player")
            ),
            IconId::HQ
        );
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                13,
                LiveObjectKind::Station,
                "station_gen_factory_base_01_macro",
                Some("player")
            ),
            IconId::PlayerStation
        );
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                14,
                LiveObjectKind::Station,
                "station_gen_factory_base_01_macro",
                Some("argon")
            ),
            IconId::Defense
        );
    }

    #[test]
    fn classify_live_real_save_matrix_and_deployables() {
        // Satellites
        for mac in ["eq_arg_satellite_01_macro", "eq_arg_satellite_02_macro"] {
            assert_eq!(
                classify_live(LiveObjectKind::Satellite, mac, Some("player")),
                IconId::Satellite,
                "satellite macro {mac}"
            );
        }

        // Laser Towers Mk1 (XS) & Mk2 (S)
        assert_eq!(
            classify_live(
                LiveObjectKind::ShipExtraSmall,
                "ship_gen_xs_lasertower_01_a_macro",
                Some("player")
            ),
            IconId::Turret
        );
        assert_eq!(
            classify_live(
                LiveObjectKind::ShipSmall,
                "ship_gen_s_lasertower_01_a_macro",
                Some("player")
            ),
            IconId::Turret
        );

        // XS/S Drones (checked BEFORE non-combat!)
        for (kind, mac) in [
            (
                LiveObjectKind::ShipExtraSmall,
                "ship_gen_xs_cargodrone_01_a_macro",
            ),
            (
                LiveObjectKind::ShipExtraSmall,
                "ship_gen_xs_repairdrone_01_a_macro",
            ),
            (
                LiveObjectKind::ShipExtraSmall,
                "ship_gen_xs_builddrone_01_a_macro",
            ),
            (
                LiveObjectKind::ShipExtraSmall,
                "ship_gen_xs_miningdrone_01_a_macro",
            ),
            (
                LiveObjectKind::ShipExtraSmall,
                "ship_gen_xs_masstraffic_01_a_macro",
            ),
            (
                LiveObjectKind::ShipSmall,
                "ship_gen_s_fightingdrone_01_a_macro",
            ),
        ] {
            assert_eq!(
                classify_live(kind, mac, Some("argon")),
                IconId::Drone,
                "drone macro {mac}"
            );
        }

        // Spacesuit & escape pod remain Small
        assert_eq!(
            classify_live(
                LiveObjectKind::ShipExtraSmall,
                "character_player_spacesuit_macro",
                Some("player")
            ),
            IconId::Small
        );
        assert_eq!(
            classify_live(
                LiveObjectKind::ShipExtraSmall,
                "ship_gen_xs_escapepod_01_a_macro",
                Some("argon")
            ),
            IconId::Small
        );

        // S/M combat vs non-combat
        assert_eq!(
            classify_live(
                LiveObjectKind::ShipSmall,
                "ship_arg_s_fighter_01_a_macro",
                Some("argon")
            ),
            IconId::Small
        );
        assert_eq!(
            classify_live(
                LiveObjectKind::ShipSmall,
                "ship_arg_s_trans_container_01_a_macro",
                Some("argon")
            ),
            IconId::Transport
        );
        assert_eq!(
            classify_live(
                LiveObjectKind::ShipMedium,
                "ship_arg_m_frigate_01_a_macro",
                Some("argon")
            ),
            IconId::Medium
        );
        for mac in [
            "ship_arg_m_trans_container_01_a_macro",
            "ship_arg_m_miner_solid_01_a_macro",
            "ship_rip_m_salvager_01_a_macro",
            "ship_rip_m_tug_01_a_macro",
        ] {
            assert_eq!(
                classify_live(LiveObjectKind::ShipMedium, mac, Some("argon")),
                IconId::Transport,
                "M non-combat macro {mac}"
            );
        }

        // L Battle (Destroyers, Guppy light carrier, Xenon H terraformer)
        for mac in [
            "ship_arg_l_destroyer_01_a_macro",
            "ship_bor_l_carrier_01_a_macro",
            "ship_xen_l_terraformer_01_a_macro",
            "ship_mod_l_drone_carrier_01_macro",
            "ship_mod_l_turret_frigate_01_macro",
        ] {
            assert_eq!(
                classify_live(LiveObjectKind::ShipLarge, mac, Some("argon")),
                IconId::LargeCombat,
                "L combat macro {mac}"
            );
        }

        // L Non-Battle (Shuyaku, Magnetar, Teuta, Barbarossa/scavenger, compactor, research)
        for mac in [
            "ship_arg_l_trans_container_04_a_macro",
            "ship_arg_l_miner_solid_01_a_macro",
            "ship_pir_l_scavenger_01_a_macro",
            "ship_rip_l_compactor_01_a_macro",
            "ship_mod_l_hauler_01_macro",
            "ship_mod_l_research_01_macro",
            "ship_mod_l_expeditionary_01_macro",
        ] {
            assert_eq!(
                classify_live(LiveObjectKind::ShipLarge, mac, Some("argon")),
                IconId::LargeNonCombat,
                "L non-combat macro {mac}"
            );
        }

        // XL Battle (Colossus/Raptor carriers, Asgard/Erlking battleships, Xenon K & I)
        for mac in [
            "ship_arg_xl_carrier_01_a_macro",
            "ship_ter_xl_battleship_01_a_macro",
            "ship_pir_xl_battleship_01_a_macro",
            "ship_xen_xl_destroyer_01_a_macro",
            "ship_xen_xl_carrier_01_a_macro",
            "ship_mod_xl_drone_carrier_01_macro",
            "ship_mod_xl_turret_dreadnought_01_macro",
        ] {
            assert_eq!(
                classify_live(LiveObjectKind::ShipExtraLarge, mac, Some("argon")),
                IconId::XlCombat,
                "XL combat macro {mac}"
            );
        }

        // XL Non-Battle (Mammoth builder, Nomad/Atlas/Monitor resupplier, aux/cv tokens)
        for mac in [
            "ship_arg_xl_builder_01_a_macro",
            "ship_arg_xl_resupplier_01_a_macro",
            "ship_par_xl_resupplier_01_a_macro",
            "ship_mod_xl_aux_01_macro",
            "ship_mod_xl_cv_01_macro",
        ] {
            assert_eq!(
                classify_live(LiveObjectKind::ShipExtraLarge, mac, Some("argon")),
                IconId::XlNonCombat,
                "XL non-combat macro {mac}"
            );
        }
    }

    #[test]
    fn classify_live_entity_uses_universe_macro_ship_roles_for_modded_ships() {
        let w = World::new();
        let mut u = Universe::default();
        // SWI/VRO modded ships without English role tokens in macro name:
        u.macro_ship_roles
            .insert("ship_imp_xl_isd2_macro".into(), ShipRole::Combat);
        u.macro_ship_roles
            .insert("ship_reb_l_gr75_macro".into(), ShipRole::NonCombat);
        u.macro_ship_roles.insert(
            "ship_cis_xl_lucrehulk_supply_macro".into(),
            ShipRole::Combat,
        );
        u.macro_ship_roles
            .insert("ship_mod_m_sentry_macro".into(), ShipRole::LaserTower);
        u.macro_ship_roles
            .insert("ship_mod_s_buzzbot_macro".into(), ShipRole::Drone);

        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                1,
                LiveObjectKind::ShipExtraLarge,
                "SHIP_IMP_XL_ISD2_MACRO",
                Some("empire")
            ),
            IconId::XlCombat
        );
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                2,
                LiveObjectKind::ShipLarge,
                "ship_reb_l_gr75_macro",
                Some("rebels")
            ),
            IconId::LargeNonCombat
        );
        // Explicit Combat role overrides misleading "supply" substring in macro name.
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                3,
                LiveObjectKind::ShipExtraLarge,
                "ship_cis_xl_lucrehulk_supply_macro",
                Some("cis")
            ),
            IconId::XlCombat
        );
        // Explicit XML LaserTower role works on M/L/XL as well.
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                4,
                LiveObjectKind::ShipMedium,
                "ship_mod_m_sentry_macro",
                Some("argon")
            ),
            IconId::Turret
        );
        // Explicit XML Drone role on S ship without "drone" in macro.
        assert_eq!(
            classify_live_entity(
                &w,
                &u,
                5,
                LiveObjectKind::ShipSmall,
                "ship_mod_s_buzzbot_macro",
                Some("argon")
            ),
            IconId::Drone
        );
    }
}

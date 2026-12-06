//! Icon classification and human-readable object labels for the 3D sector view
//! and inspector panel.

use map_domain::objects::StaticObjectKind;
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
    Capital,
    Medium,
    Small,
    Transport,
    Anomaly,
    ResourceZone,
    VaultClosed,
    VaultOpened,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SuperCategory {
    Station,
    Ship,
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

            IconId::Capital | IconId::Medium | IconId::Small | IconId::Transport => {
                SuperCategory::Ship
            }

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
            IconId::Capital => "Capital Ship",
            IconId::Medium => "Medium Ship",
            IconId::Small => "Small Ship",
            IconId::Transport => "Transport / Miner",
            IconId::Anomaly => "Anomaly",
            IconId::ResourceZone => "Resource Zone",
            IconId::VaultClosed => "Vault (Closed)",
            IconId::VaultOpened => "Vault (Opened)",
        }
    }
}

/// Human-readable display label for a `LiveObjectKind` (never raw Rust Debug).
pub fn live_kind_label(kind: &LiveObjectKind) -> &'static str {
    match kind {
        LiveObjectKind::Station => "Station",
        LiveObjectKind::Vault => "Data Vault",
        LiveObjectKind::ShipExtraLarge => "XL Capital Ship",
        LiveObjectKind::ShipLarge => "L Capital Ship",
        LiveObjectKind::ShipMedium => "Medium Ship",
        LiveObjectKind::ShipSmall => "Small Ship",
        LiveObjectKind::ShipExtraSmall => "XS Ship / Drone",
    }
}

/// Human-readable display label for a `StaticObjectKind`.
pub fn static_kind_label(kind: &StaticObjectKind) -> &'static str {
    match kind {
        StaticObjectKind::Station => "Station",
        StaticObjectKind::Gate => "Jumpgate",
        StaticObjectKind::ResourceZone => "Resource Zone",
        StaticObjectKind::Anomaly => "Anomaly",
        StaticObjectKind::Highway => "Superhighway",
    }
}

pub fn classify_live(kind: LiveObjectKind, macro_name: &str, owner: Option<&str>) -> IconId {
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
        // Keep XS drones & mass traffic as Small even when their macro mentions
        // cargo/mining/repair roles.
        LiveObjectKind::ShipExtraSmall => IconId::Small,
        _ if m.contains("trans")
            || m.contains("freight")
            || m.contains("miner")
            || m.contains("hauler")
            || m.contains("cargo")
            || m.contains("builder")
            || m.contains("salvager")
            || m.contains("tug")
            || m.contains("supply") =>
        {
            IconId::Transport
        }
        LiveObjectKind::ShipExtraLarge | LiveObjectKind::ShipLarge => IconId::Capital,
        LiveObjectKind::ShipMedium => IconId::Medium,
        LiveObjectKind::ShipSmall => IconId::Small,
    }
}

/// World-aware entity classifier that checks save-parsed `wharf_stations`,
/// `shipyard_stations`, `trade_stations`, `production_modules`, and
/// `defence_stations` in addition to macro names — matching X4's station role
/// precedence so factories, equipment docks, and HQs that carry turret defence
/// modules still display their primary role icon rather than Defence Platform.
pub fn classify_live_entity(
    world: &World,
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
    classify_live(kind, macro_name, owner)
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
        w.wharf_stations.insert(10);
        w.trade_stations.insert(20);
        assert_eq!(
            classify_live_entity(
                &w,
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
    fn classify_live_transport_keyword_overrides_size() {
        assert_eq!(
            classify_live(
                LiveObjectKind::ShipLarge,
                "ship_arg_l_freighter_01_macro",
                Some("argon")
            ),
            IconId::Transport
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
            IconId::Capital,
            IconId::Medium,
            IconId::Small,
            IconId::Transport,
        ] {
            assert_eq!(v.super_category(), SuperCategory::Ship, "{:?}", v);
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
    }

    #[test]
    fn classify_live_entity_prioritizes_player_wharfs_defence_hq_and_prod_modules() {
        let mut w = World::new();
        w.wharf_stations.insert(1);
        w.defence_stations.insert(2);
        w.production_modules
            .insert(3, vec!["prod_gen_energycells_macro".into()]);

        // Player Wharf beats generic PlayerStation.
        assert_eq!(
            classify_live_entity(
                &w,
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
                3,
                LiveObjectKind::Station,
                "station_mod_generic_01_macro",
                Some("argon")
            ),
            IconId::Factory
        );
        // Broadened ship role heuristics & XS drone guard.
        for mac in [
            "ship_mod_l_hauler_01_macro",
            "ship_mod_m_cargo_01_macro",
            "ship_arg_xl_builder_01_macro",
            "ship_rip_m_salvager_01_macro",
        ] {
            assert_eq!(
                classify_live(LiveObjectKind::ShipLarge, mac, Some("argon")),
                IconId::Transport,
                "macro {mac} should classify as Transport"
            );
        }
        assert_eq!(
            classify_live(
                LiveObjectKind::ShipExtraSmall,
                "ship_gen_xs_cargodrone_01_a_macro",
                Some("argon")
            ),
            IconId::Small
        );
    }

    #[test]
    fn factories_equipdocks_and_hqs_with_defence_modules_keep_primary_icon() {
        let mut w = World::new();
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
                14,
                LiveObjectKind::Station,
                "station_gen_factory_base_01_macro",
                Some("argon")
            ),
            IconId::Defense
        );
    }
}

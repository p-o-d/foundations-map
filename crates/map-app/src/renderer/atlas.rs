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

            IconId::Anomaly | IconId::ResourceZone => SuperCategory::Static,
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
        }
    }
}

/// Human-readable display label for a `LiveObjectKind` (never raw Rust Debug).
pub fn live_kind_label(kind: &LiveObjectKind) -> &'static str {
    match kind {
        LiveObjectKind::Station => "Station",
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
            if owner == Some("player") {
                return IconId::PlayerStation;
            }
            if m.contains("wharf") || m.contains("shipyard") {
                return IconId::WharfShipyard;
            }
            if m.contains("defence") || m.contains("defense") {
                return IconId::Defense;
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
            if m.contains("factory") || m.contains("refinery") || m.contains("production") {
                return IconId::Factory;
            }
            IconId::GenericStation
        }
        _ if m.contains("trans") || m.contains("freight") || m.contains("miner") => {
            IconId::Transport
        }
        LiveObjectKind::ShipExtraLarge | LiveObjectKind::ShipLarge => IconId::Capital,
        LiveObjectKind::ShipMedium => IconId::Medium,
        LiveObjectKind::ShipSmall | LiveObjectKind::ShipExtraSmall => IconId::Small,
    }
}

/// World-aware entity classifier that respects save-parsed `wharf_stations`,
/// `shipyard_stations`, and `trade_stations` sets in addition to macro names.
pub fn classify_live_entity(
    world: &World,
    eid: EntityId,
    kind: LiveObjectKind,
    macro_name: &str,
    owner: Option<&str>,
) -> IconId {
    if matches!(kind, LiveObjectKind::Station) {
        if owner == Some("player") {
            return IconId::PlayerStation;
        }
        if world.wharf_stations.contains(&eid) || world.shipyard_stations.contains(&eid) {
            return IconId::WharfShipyard;
        }
        if world.trade_stations.contains(&eid) {
            return IconId::Trading;
        }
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
        for v in [IconId::Anomaly, IconId::ResourceZone] {
            assert_eq!(v.super_category(), SuperCategory::Static, "{:?}", v);
        }
    }
}

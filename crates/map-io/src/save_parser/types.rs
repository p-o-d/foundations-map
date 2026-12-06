//! Shared types for the parallel save parser.

use map_domain::world::{
    EntityHealthState, EntityId, LiveGateState, LiveObjectKind, ShipCargo, ShipModuleAttachment,
    StationModulePlacement, TradeOffer, VaultState,
};
use std::ops::Range;

/// Map sector_macro (lowercase) → faction owner string from `<sector owner="...">`.
/// Caller resolves owner string to FactionId.
pub type FactionOverrides = std::collections::HashMap<String, String>;

/// Byte range of one `<component class="sector" …>…</component>` subtree
/// inside the decompressed save buffer.
#[derive(Debug, Clone)]
pub struct SectorChunk {
    pub sector_macro: String, // lowercase
    pub byte_range: Range<usize>,
}

/// One ship or station extracted from a sector chunk by a Stage 3 worker.
/// Caller resolves `sector_macro` → SectorId and `owner` → FactionId.
#[derive(Debug, Clone)]
pub struct EntityRecord {
    pub id: EntityId, // parsed from "[0xHEX]"
    pub parent_id: Option<EntityId>,
    pub macro_name: String,
    pub code: Option<String>,
    pub kind: LiveObjectKind,
    pub owner: Option<String>,
    /// Sum of the offsets from the nearest enclosing zone down to this entity,
    /// in km. If `zone_has_save_offset` is `false`, `merge` adds
    /// `zone_positions[zone_macro]` to reach the true sector-relative position.
    pub position: glam::Vec3, // km (metres / 1000)
    pub sector_macro: String, // lowercase
    /// Lowercase macro of the nearest enclosing `<component class="zone">`, used
    /// to look up the zone's sector-relative position. `None` if no zone ancestor.
    pub zone_macro: Option<String>,
    /// `true` if the nearest enclosing zone carried an explicit `<offset><position .../>`
    /// in the savegame (so `position` already includes the zone's sector offset
    /// and `merge` must NOT double-count `zone_positions[zone_macro]`).
    pub zone_has_save_offset: bool,
    pub trade_offers: Vec<TradeOffer>,
    pub display_name_ref: Option<String>,
    /// All distinct production-module macros (lowercase, in construction order) on a station.
    pub production_module_macros: Vec<String>,
    /// Ordered structural module placements (macro + local position/rotation in metres)
    /// parsed from `<construction><sequence><entry>` for 3D multi-module station previews.
    pub station_modules: Vec<StationModulePlacement>,
    /// Installed visual ship equipment/module attachments parsed from a live ship's
    /// direct `<connections>` children for 3D ship previews.
    pub ship_modules: Vec<ShipModuleAttachment>,
    /// Station carries a wharf build-module (builds S/M ships).
    pub is_wharf: bool,
    /// Station carries a shipyard build-module (builds L/XL ships / carriers).
    pub is_shipyard: bool,
    /// Station macro identifies it as a trading station (`tradestation`, etc.).
    pub is_trade: bool,
    /// Station carries defence modules in its construction sequence or components.
    pub is_defence: bool,
    /// `nameindex` attribute → trailing roman numeral on generated names.
    pub name_index: Option<u32>,
    /// `job` id (lowercase) → job-name prefix for NPC ships.
    pub job: Option<String>,
    /// Entity carries `state="wreck"` — a destroyed hull, not a live ship.
    pub is_wreck: bool,
    /// Parsed live hull/shield state (or station module snapshots) for this entity.
    pub health_state: Option<EntityHealthState>,
    /// Parsed ship storage macros & cargo items (ships only).
    pub ship_cargo: Option<ShipCargo>,
    /// Parsed vault state (Data Vaults, Erlking Vaults, Timelines Vaults only).
    pub vault_state: Option<VaultState>,
}

/// Live gate record extracted from one `<component class="gate">` inside a sector chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct GateRecord {
    pub id: EntityId,
    pub sector_macro: String, // lowercase
    pub gate_conn: String,    // lowercase e.g. "connection_clustergate008to704"
    pub macro_name: String,   // lowercase e.g. "props_gates_anc_gate_anim_macro"
    pub position: glam::Vec3, // km (zone-relative until merge_gates adds zone_positions)
    pub zone_macro: Option<String>,
    pub zone_has_save_offset: bool,
    pub connected_id: Option<EntityId>,
    pub state: LiveGateState,
}

/// Combined output of parsing one sector chunk in Stage 3.
#[derive(Debug, Default)]
pub struct SectorChunkResult {
    pub entities: Vec<EntityRecord>,
    pub gates: Vec<GateRecord>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_domain::world::LiveObjectKind;

    #[test]
    fn sector_chunk_holds_range_and_macro() {
        let c = SectorChunk {
            sector_macro: "cluster_01_sector001_macro".into(),
            byte_range: 100..2000,
        };
        assert_eq!(c.byte_range.len(), 1900);
        assert!(c.sector_macro.starts_with("cluster_"));
    }

    #[test]
    fn entity_record_constructs() {
        let e = EntityRecord {
            id: 0x1_0000_0100,
            parent_id: None,
            macro_name: "station_arg_factory_01".into(),
            code: Some("YIB-942".into()),
            kind: LiveObjectKind::Station,
            owner: Some("argon".into()),
            position: glam::Vec3::new(0.0, 0.0, 0.0),
            sector_macro: "cluster_01_sector001_macro".into(),
            zone_macro: None,
            zone_has_save_offset: false,
            trade_offers: vec![],
            display_name_ref: Some("{20102,1701}".into()),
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
        };
        assert_eq!(e.id, 0x1_0000_0100);
        assert_eq!(e.display_name_ref.as_deref(), Some("{20102,1701}"));
        assert!(e.trade_offers.is_empty());
        assert!(e.production_module_macros.is_empty());
    }
}

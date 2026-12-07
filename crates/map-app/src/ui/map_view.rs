use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Stroke, Vec2};
use glam::Vec2 as GVec2;
use map_domain::filter::{
    FilterHit, MapFilterMode, SectorTradeHeatmap, TradeHeatmap, sector_vault_counts,
};
use map_domain::ids::{ClusterId, FactionId, SectorId};
use map_domain::resources::ResourceTier;
use map_domain::universe::{GateType, Universe};
use map_domain::world::{LiveObjectKind, TradeDirection, World};

use crate::i18n::Tr;
use crate::settings::AppSettings;
use crate::theme;

/// Flat-top regular hexagon apothem ratio (`sqrt(3) / 2`).
const SQRT_3_OVER_2: f32 = 0.866_025_4;

/// Precomputed unit vertices for a flat-top regular hexagon at angles `k * π/3`
/// (`k = 0..6`), matching the exact orientation of `FRAC_PI_3 * i` without
/// per-frame `cos`/`sin` calls.
const UNIT_HEX: [Vec2; 6] = [
    Vec2::new(1.0, 0.0),
    Vec2::new(0.5, SQRT_3_OVER_2),
    Vec2::new(-0.5, SQRT_3_OVER_2),
    Vec2::new(-1.0, 0.0),
    Vec2::new(-0.5, -SQRT_3_OVER_2),
    Vec2::new(0.5, -SQRT_3_OVER_2),
];

/// Build the 6 screen-space vertices of a flat-top regular hexagon.
#[inline]
fn hex_polygon(center: Pos2, radius: f32) -> Vec<Pos2> {
    let mut pts = Vec::with_capacity(6);
    for v in UNIT_HEX {
        pts.push(Pos2::new(center.x + radius * v.x, center.y + radius * v.y));
    }
    pts
}

/// Pixel-space layout offset for a sector inside its cluster (safe for `total == 0`).
#[allow(dead_code)]
pub(crate) fn hex_offset_pixels(index: u32, total: u32, r: f32) -> Vec2 {
    let total = total.max(1);
    match (total, index) {
        (1, _) => Vec2::ZERO,
        (2, 0) => Vec2::new(-r * 0.5, 0.0),
        (2, 1) => Vec2::new(r * 0.5, 0.0),
        (3, 0) => Vec2::new(0.0, -r * 0.6),
        (3, 1) => Vec2::new(-r * 0.55, r * 0.4),
        (3, 2) => Vec2::new(r * 0.55, r * 0.4),
        (_, i) => {
            let theta = (i % total) as f32 / total as f32 * std::f32::consts::TAU;
            Vec2::new(r * theta.cos(), r * theta.sin())
        }
    }
}

/// Packed pixel-space layout for all sectors inside a single cluster.
pub(crate) struct ClusterSectorLayout {
    pub cluster_radius_px: f32,
    pub sub_hex_r: f32,
    pub offsets: HashMap<SectorId, Vec2>,
}

/// Derive base sector hex circumradius from actual nearest-neighbour cluster
/// spacing in screen space, dropping the old `12.0` px floor so 250–400+ sector
/// modded galaxies stay crisp and non-overlapping when zoomed out.
pub(crate) fn compute_hex_r(zoom: f32, nn_spacing_u: f32) -> f32 {
    let nn_px = nn_spacing_u.max(0.5) * zoom;
    (nn_px * 0.24).clamp(1.5, 80.0)
}

/// Pack `sector_ids` compactly inside an enclosing flat-top cluster hex so
/// sibling hexes never overlap each other, never poke outside the cluster hex,
/// and never collide with the cluster title above. Preserves authored
/// `relative_positions` when available and non-degenerate; guards `total == 0`.
pub(crate) fn pack_cluster_sectors(
    sector_ids: &[SectorId],
    relative_positions: &HashMap<SectorId, GVec2>,
    hex_r: f32,
) -> ClusterSectorLayout {
    let total = sector_ids.len();
    let mut offsets = HashMap::with_capacity(total);
    if total == 0 {
        return ClusterSectorLayout {
            cluster_radius_px: hex_r,
            sub_hex_r: hex_r,
            offsets,
        };
    }
    if total == 1 {
        offsets.insert(sector_ids[0], Vec2::ZERO);
        return ClusterSectorLayout {
            cluster_radius_px: hex_r,
            sub_hex_r: hex_r,
            offsets,
        };
    }

    // Compact enclosing cluster circumradius scaled to `hex_r` so even 4+
    // sector clusters fit inside the inter-cluster spacing.
    let cluster_r = match total {
        2 => hex_r * 1.65,
        3 => hex_r * 1.85,
        _ => hex_r * 2.05,
    };
    // Flat-top hex apothem (inradius) minus inner margin so every sub-hex vertex
    // stays strictly inside the enclosing cluster hexagon.
    let pad = (cluster_r * 0.08).clamp(1.0, 5.0);
    let avail_r = (cluster_r * 0.866_025_4 - pad).max(1.0);

    // 1. Try preserving authored `sector_relative_positions` if all sectors in
    //    this cluster carry distinct positions.
    let authored: Vec<Option<Vec2>> = sector_ids
        .iter()
        .map(|id| relative_positions.get(id).map(|p| Vec2::new(p.x, -p.y)))
        .collect();
    if authored.iter().all(Option::is_some) {
        let raw: Vec<Vec2> = authored.into_iter().map(Option::unwrap).collect();
        let (mut lo_x, mut hi_x) = (f32::INFINITY, f32::NEG_INFINITY);
        let (mut lo_y, mut hi_y) = (f32::INFINITY, f32::NEG_INFINITY);
        for p in &raw {
            lo_x = lo_x.min(p.x);
            hi_x = hi_x.max(p.x);
            lo_y = lo_y.min(p.y);
            hi_y = hi_y.max(p.y);
        }
        let center = Vec2::new((lo_x + hi_x) * 0.5, (lo_y + hi_y) * 0.5);
        let centered: Vec<Vec2> = raw.into_iter().map(|p| p - center).collect();
        let max_rad = centered.iter().map(|p| p.length()).fold(0.0_f32, f32::max);
        let mut min_pair = f32::INFINITY;
        for i in 0..centered.len() {
            for j in (i + 1)..centered.len() {
                min_pair = min_pair.min((centered[i] - centered[j]).length());
            }
        }
        if max_rad > 1e-3 && min_pair.is_finite() && min_pair > max_rad * 0.12 {
            // Solve scale `s` and `sub_r` so:
            //   max_rad * s + sub_r <= avail_r   (strict containment)
            //   min_pair * s >= 2.08 * sub_r     (zero sibling overlap)
            let ratio = min_pair / max_rad;
            let k = (ratio / 2.08).min(0.62);
            let outer_r = avail_r / (1.0 + k);
            let sub_r = (avail_r - outer_r).min(hex_r * 0.78).max(1.0);
            let scale = (avail_r - sub_r) / max_rad;
            for (&sid, &p) in sector_ids.iter().zip(centered.iter()) {
                offsets.insert(sid, p * scale);
            }
            return ClusterSectorLayout {
                cluster_radius_px: cluster_r,
                sub_hex_r: sub_r,
                offsets,
            };
        }
    }

    // 2. Deterministic compact geometric packing fallback.
    let sub_r = match total {
        2 => {
            let sr = (avail_r * 0.46).min(hex_r * 0.80).max(1.0);
            let d = (avail_r - sr).max(sr * 1.06);
            offsets.insert(sector_ids[0], Vec2::new(-d, 0.0));
            offsets.insert(sector_ids[1], Vec2::new(d, 0.0));
            sr
        }
        3 => {
            let sr = (avail_r * 0.43).min(hex_r * 0.75).max(1.0);
            let d = (avail_r - sr).max(sr * 1.18);
            let angles = [
                -std::f32::consts::FRAC_PI_2,
                std::f32::consts::FRAC_PI_6,
                5.0 * std::f32::consts::FRAC_PI_6,
            ];
            for (&sid, a) in sector_ids.iter().zip(angles) {
                offsets.insert(sid, Vec2::new(d * a.cos(), d * a.sin()));
            }
            sr
        }
        4..=6 => {
            let s = (std::f32::consts::PI / total as f32).sin() / 1.08;
            let sr = (avail_r * s / (1.0 + s)).min(hex_r * 0.64).max(1.0);
            let ring_r = (avail_r - sr).max(0.0);
            let start = if total.is_multiple_of(2) {
                -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI / total as f32
            } else {
                -std::f32::consts::FRAC_PI_2
            };
            for (i, &sid) in sector_ids.iter().enumerate() {
                let a = start + (i as f32 / total as f32) * std::f32::consts::TAU;
                offsets.insert(sid, Vec2::new(ring_r * a.cos(), ring_r * a.sin()));
            }
            sr
        }
        7 => {
            let sr = (avail_r / 3.16).min(hex_r * 0.55).max(1.0);
            let ring_r = (avail_r - sr).max(sr * 2.08);
            offsets.insert(sector_ids[0], Vec2::ZERO);
            for (i, &sid) in sector_ids[1..].iter().enumerate() {
                let a = -std::f32::consts::FRAC_PI_2 + (i as f32 / 6.0) * std::f32::consts::TAU;
                offsets.insert(sid, Vec2::new(ring_r * a.cos(), ring_r * a.sin()));
            }
            sr
        }
        _ => {
            // Concentric rings: 1 center + ring 1 (6) + ring 2 (up to 12) + ring 3 (rest).
            let mut rings: Vec<Vec<SectorId>> = Vec::new();
            rings.push(vec![sector_ids[0]]);
            let mut cursor = 1usize;
            let mut cap = 6usize;
            while cursor < total {
                let take = (total - cursor).min(cap);
                rings.push(sector_ids[cursor..cursor + take].to_vec());
                cursor += take;
                cap += 6;
            }
            let num_outer = (rings.len() - 1).max(1) as f32;
            let max_ring_n = rings.iter().skip(1).map(Vec::len).max().unwrap_or(6);
            let radial_limit = avail_r / (1.0 + num_outer * 2.12);
            let angular_sin = (std::f32::consts::PI / max_ring_n as f32).sin();
            let angular_limit = avail_r * angular_sin / (1.08 + angular_sin);
            let sr = radial_limit.min(angular_limit).min(hex_r * 0.50).max(1.0);
            let max_ring_r = (avail_r - sr).max(0.0);
            offsets.insert(rings[0][0], Vec2::ZERO);
            for (ring_idx, members) in rings.iter().enumerate().skip(1) {
                let frac = ring_idx as f32 / num_outer;
                let r = max_ring_r * frac;
                let n = members.len().max(1);
                for (i, &sid) in members.iter().enumerate() {
                    let a = -std::f32::consts::FRAC_PI_2
                        + (i as f32 / n as f32) * std::f32::consts::TAU;
                    offsets.insert(sid, Vec2::new(r * a.cos(), r * a.sin()));
                }
            }
            sr
        }
    };

    ClusterSectorLayout {
        cluster_radius_px: cluster_r,
        sub_hex_r: sub_r,
        offsets,
    }
}

/// Resolved cluster/sector map positions after deterministically nudging any
/// clusters sharing identical `(0, 0)` (or identical) coordinates, plus the
/// representative nearest-neighbour spacing in universe units.
pub(crate) struct GalaxyLayoutMetrics {
    pub cluster_positions: HashMap<ClusterId, GVec2>,
    pub sector_cluster_positions: HashMap<SectorId, GVec2>,
    pub cluster_sectors: HashMap<ClusterId, Vec<SectorId>>,
    pub cluster_names: HashMap<ClusterId, String>,
    pub nn_spacing_u: f32,
}

fn nearest_neighbour_spacing(points: &[GVec2]) -> f32 {
    if points.len() < 2 {
        return 15.0;
    }
    let mut nn_dists: Vec<f32> = Vec::with_capacity(points.len());
    for (i, &p) in points.iter().enumerate() {
        let mut best = f32::INFINITY;
        for (j, &q) in points.iter().enumerate() {
            if i == j {
                continue;
            }
            let d = (p - q).length();
            if d > 1e-3 && d < best {
                best = d;
            }
        }
        if best.is_finite() {
            nn_dists.push(best);
        }
    }
    if nn_dists.is_empty() {
        return 15.0;
    }
    nn_dists.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    // 10th percentile resists a single malformed near-duplicate pair while
    // accurately matching uniform grid spacing on 300-400+ sector galaxies.
    let idx = ((nn_dists.len() - 1) as f32 * 0.10).floor() as usize;
    nn_dists[idx].max(1.0)
}

/// Compute deterministic nudged cluster coordinates (separating clusters stacked
/// at identical `(0, 0)` / identical coordinates), per-cluster sector lists, and
/// global nearest-neighbour spacing in universe units.
pub(crate) fn compute_galaxy_layout(universe: &Universe) -> GalaxyLayoutMetrics {
    let mut cluster_sectors: HashMap<ClusterId, Vec<SectorId>> = HashMap::new();
    for s in &universe.sectors {
        if let Some(cid) = s.cluster_id {
            cluster_sectors.entry(cid).or_default().push(s.id);
        }
    }
    // Keep sectors ordered deterministically by `index_in_cluster`, then `SectorId`.
    let sector_order: HashMap<SectorId, u32> = universe
        .sectors
        .iter()
        .map(|s| (s.id, s.index_in_cluster))
        .collect();
    for list in cluster_sectors.values_mut() {
        list.sort_by_key(|sid| (sector_order.get(sid).copied().unwrap_or(0), sid.0));
    }

    // Collect distinct node anchors: clusters plus standalone (unclustered) sectors.
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum AnchorKey {
        Cluster(u32),
        Standalone(u32),
    }

    let mut raw_nodes: Vec<(AnchorKey, GVec2)> = Vec::new();
    let mut seen_clusters: HashSet<ClusterId> = HashSet::new();
    for c in &universe.clusters {
        seen_clusters.insert(c.id);
        raw_nodes.push((AnchorKey::Cluster(c.id.0), c.map_position));
    }
    for s in &universe.sectors {
        match s.cluster_id {
            Some(cid) => {
                if seen_clusters.insert(cid) {
                    raw_nodes.push((AnchorKey::Cluster(cid.0), s.map_position));
                }
            }
            None => {
                raw_nodes.push((AnchorKey::Standalone(s.id.0), s.map_position));
            }
        }
    }

    let raw_pts: Vec<GVec2> = raw_nodes.iter().map(|(_, p)| *p).collect();
    let base_spacing = nearest_neighbour_spacing(&raw_pts);

    // Group anchors sharing identical quantized coordinates (e.g. `(0, 0)` default fallback).
    let mut buckets: HashMap<(i64, i64), Vec<(AnchorKey, GVec2)>> = HashMap::new();
    for (k, p) in raw_nodes {
        let q = ((p.x * 100.0).round() as i64, (p.y * 100.0).round() as i64);
        buckets.entry(q).or_default().push((k, p));
    }

    let mut cluster_positions: HashMap<ClusterId, GVec2> =
        HashMap::with_capacity(universe.clusters.len());
    let mut standalone_positions: HashMap<SectorId, GVec2> = HashMap::new();
    let mut nudged_pts: Vec<GVec2> = Vec::with_capacity(raw_pts.len());

    for mut group in buckets.into_values() {
        group.sort_by_key(|(k, _)| *k);
        let step = base_spacing.max(10.0);
        for (idx, (key, base_pos)) in group.into_iter().enumerate() {
            let pos = if idx == 0 {
                base_pos
            } else {
                // Deterministic hex-spiral ring around the shared anchor.
                let ring = (((3.0 + (9.0 + 12.0 * (idx as f32 - 1.0)).sqrt()) / 6.0).floor()
                    as usize)
                    .max(1);
                let prev_cap = 1 + 3 * ring * (ring - 1);
                let slot = idx - prev_cap;
                let ring_len = 6 * ring;
                let angle = (slot as f32 / ring_len as f32) * std::f32::consts::TAU;
                let r = ring as f32 * step;
                base_pos + GVec2::new(r * angle.cos(), r * angle.sin())
            };
            nudged_pts.push(pos);
            match key {
                AnchorKey::Cluster(cid) => {
                    cluster_positions.insert(ClusterId(cid), pos);
                }
                AnchorKey::Standalone(sid) => {
                    standalone_positions.insert(SectorId(sid), pos);
                }
            }
        }
    }

    let mut sector_cluster_positions: HashMap<SectorId, GVec2> =
        HashMap::with_capacity(universe.sectors.len());
    for s in &universe.sectors {
        let pos = match s.cluster_id {
            Some(cid) => cluster_positions
                .get(&cid)
                .copied()
                .unwrap_or(s.map_position),
            None => standalone_positions
                .get(&s.id)
                .copied()
                .unwrap_or(s.map_position),
        };
        sector_cluster_positions.insert(s.id, pos);
    }

    let cluster_names: HashMap<ClusterId, String> = universe
        .clusters
        .iter()
        .map(|c| (c.id, c.name.clone()))
        .collect();

    let nn_spacing_u = nearest_neighbour_spacing(&nudged_pts);
    GalaxyLayoutMetrics {
        cluster_positions,
        sector_cluster_positions,
        cluster_sectors,
        cluster_names,
        nn_spacing_u,
    }
}

fn faction_fill(universe: &Universe, id: FactionId) -> Color32 {
    let base = crate::colors::faction_color(universe, id);
    Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 74)
}

fn faction_border(universe: &Universe, id: FactionId) -> Color32 {
    let base = crate::colors::faction_color(universe, id);
    Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 175)
}

fn tier_color(tier: ResourceTier) -> Color32 {
    match tier {
        ResourceTier::VeryHigh | ResourceTier::High => theme::SUCCESS_GREEN,
        ResourceTier::Medium => theme::ACCENT,
        ResourceTier::Low => theme::WARN_AMBER,
        ResourceTier::VeryLow => theme::TEXT_MUTED,
    }
}

fn filter_tooltip_ui(
    ui: &mut egui::Ui,
    sector_name: &str,
    hits: &[FilterHit],
    universe: &Universe,
    world: Option<&World>,
    ownerless_fid: Option<FactionId>,
    tr: Tr,
) {
    ui.label(
        egui::RichText::new(sector_name)
            .size(13.0)
            .strong()
            .color(theme::TEXT_PRIMARY),
    );
    for hit in hits.iter().take(12) {
        ui.separator();
        match hit {
            FilterHit::Entity(eid) => {
                let Some(world) = world else { continue };
                let name =
                    crate::colors::resolve_entity_label_without_code_tr(world, universe, *eid, tr);
                let vault_state = world.vault_state_of(*eid);
                let is_vault = matches!(world.kinds.get(eid), Some(LiveObjectKind::Vault))
                    || vault_state.is_some();
                if is_vault {
                    let is_opened = vault_state.is_some_and(|v| v.is_opened);
                    let display = if name.is_empty() {
                        vault_state
                            .map(|v| tr.vault_kind(&v.kind).to_string())
                            .unwrap_or_else(|| tr.vault_data.to_string())
                    } else {
                        name
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(display)
                                .size(12.0)
                                .strong()
                                .color(theme::TEXT_PRIMARY),
                        );
                        theme::pill_badge(
                            ui,
                            if is_opened {
                                tr.vault_badge_opened
                            } else {
                                tr.vault_badge_closed
                            },
                            if is_opened {
                                theme::VAULT_OPENED
                            } else {
                                theme::VAULT_CLOSED
                            },
                        );
                    });
                    ui.horizontal(|ui| {
                        if let Some(code) = world.codes.get(eid) {
                            ui.label(
                                egui::RichText::new(code)
                                    .size(10.5)
                                    .monospace()
                                    .color(theme::TEXT_MUTED),
                            );
                        }
                        if let Some(vs) = vault_state {
                            let mut hints = Vec::new();
                            if vs.remaining_pickups > 0 {
                                hints.push(tr.plural_pickups(u64::from(vs.remaining_pickups)));
                            }
                            if vs.has_data_leak {
                                hints.push(tr.panel_vault_field_data_leak.to_string());
                            }
                            if !vs.blueprint_ids.is_empty() {
                                hints.push(tr.plural_blueprints(vs.blueprint_ids.len()));
                            }
                            if !hints.is_empty() {
                                if world.codes.contains_key(eid) {
                                    ui.label(egui::RichText::new("·").color(theme::TEXT_FAINT));
                                }
                                let hint_col = if is_opened {
                                    theme::VAULT_CLOSED
                                } else {
                                    theme::TEXT_SECONDARY
                                };
                                ui.label(
                                    egui::RichText::new(hints.join(" · "))
                                        .size(10.5)
                                        .color(hint_col),
                                );
                            }
                        }
                    });
                } else {
                    if !name.is_empty() {
                        ui.label(
                            egui::RichText::new(name)
                                .size(12.0)
                                .color(theme::TEXT_PRIMARY),
                        );
                    }
                    ui.horizontal(|ui| {
                        if let Some(code) = world.codes.get(eid) {
                            ui.label(
                                egui::RichText::new(code)
                                    .size(10.5)
                                    .monospace()
                                    .color(theme::TEXT_MUTED),
                            );
                        }
                        if let Some(fid) = world.factions.get(eid)
                            && Some(*fid) != ownerless_fid
                        {
                            let f_col = crate::colors::faction_color(universe, *fid);
                            let f_name = crate::colors::faction_name(universe, *fid, tr);
                            ui.label(egui::RichText::new("·").color(theme::TEXT_FAINT));
                            ui.label(egui::RichText::new(f_name).size(11.0).color(f_col));
                        }
                    });
                }
            }
            FilterHit::Resource(res) => {
                let ware = crate::colors::resolve_ware_name(universe, &res.ware);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(ware)
                            .size(12.0)
                            .color(theme::TEXT_PRIMARY),
                    );
                    theme::pill_badge(ui, tr.resource_tier(&res.tier), tier_color(res.tier));
                    ui.label(
                        egui::RichText::new(format!("×{}", res.amount))
                            .size(11.0)
                            .monospace()
                            .color(theme::TEXT_MUTED),
                    );
                });
            }
        }
    }
    if hits.len() > 12 {
        ui.separator();
        ui.label(
            egui::RichText::new(tr.fmt1(tr.map_filter_more_matches, hits.len() - 12))
                .size(10.5)
                .color(theme::TEXT_MUTED),
        );
    }
}

fn heatmap_tooltip_ui(
    ui: &mut egui::Ui,
    sector_name: &str,
    heatmap: &TradeHeatmap,
    entry: Option<&SectorTradeHeatmap>,
    universe: &Universe,
    world: Option<&World>,
    tr: Tr,
) {
    let ware_name = crate::colors::resolve_ware_name(universe, &heatmap.query.ware_id);

    ui.label(
        egui::RichText::new(sector_name)
            .size(13.0)
            .strong()
            .color(theme::TEXT_PRIMARY),
    );

    let Some(entry) = entry else {
        ui.add_space(2.0);
        let empty_msg = match heatmap.query.direction {
            TradeDirection::Sell => tr.fmt1(tr.map_heatmap_no_sellers, &ware_name),
            TradeDirection::Buy => tr.fmt1(tr.map_heatmap_no_buyers, &ware_name),
        };
        ui.label(
            egui::RichText::new(empty_msg)
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
        return;
    };

    let best = &entry.best_offer;
    let heat = heatmap.normalized_heat(entry);
    let heat_col = theme::heatmap_color(heat);
    let best_col = best
        .eval
        .map(|ev| theme::deal_tier_color(ev.tier))
        .unwrap_or(heat_col);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            egui::RichText::new(tr.fmt1(tr.map_heatmap_best_ware, &ware_name))
                .size(11.5)
                .color(theme::TEXT_SECONDARY),
        );
        ui.label(
            egui::RichText::new(theme::format_credits_exact(best.price_cents))
                .size(11.5)
                .monospace()
                .strong()
                .color(best_col),
        );
        if let Some(ev) = best.eval {
            ui.label(
                egui::RichText::new(format!(
                    "{} · {} {}",
                    theme::format_signed_pct_tenths(ev.price_delta_pct),
                    theme::deal_tier_glyph(ev.tier),
                    tr.deal_tier(&ev.tier),
                ))
                .size(10.5)
                .monospace()
                .strong()
                .color(best_col),
            );
        }
    });

    if let Some(wp) = heatmap.ware_price.filter(|wp| wp.average > 0) {
        ui.label(
            egui::RichText::new(tr.fmt3(
                tr.map_heatmap_ref_prices,
                theme::fmt_thousands(wp.min),
                theme::fmt_thousands(wp.average),
                theme::fmt_thousands(wp.max),
            ))
            .size(10.0)
            .monospace()
            .color(theme::TEXT_MUTED),
        );
    }

    let qty_summary = match heatmap.query.direction {
        TradeDirection::Sell => tr.fmt2(
            tr.map_heatmap_avail_across,
            theme::fmt_thousands(entry.total_amount.max(0) as u64),
            tr.plural_offers(entry.offer_count),
        ),
        TradeDirection::Buy => tr.fmt2(
            tr.map_heatmap_req_across,
            theme::fmt_thousands(entry.total_amount.max(0) as u64),
            tr.plural_offers(entry.offer_count),
        ),
    };
    ui.label(
        egui::RichText::new(qty_summary)
            .size(10.5)
            .color(theme::TEXT_SECONDARY),
    );

    if let Some(world) = world {
        ui.separator();
        for offer in &entry.top_offers {
            let station = crate::colors::resolve_entity_label_without_code_tr(
                world,
                universe,
                offer.entity_id,
                tr,
            );
            let price_rounded = (offer.price_cents as f64 / 100.0).round() as i64;
            let row_col = offer
                .eval
                .map(|ev| theme::deal_tier_color(ev.tier))
                .unwrap_or(theme::TEXT_PRIMARY);
            let delta = offer
                .eval
                .map(|ev| {
                    format!(
                        " ({})",
                        theme::format_signed_pct_rounded(ev.price_delta_pct)
                    )
                })
                .unwrap_or_default();
            let sup = if offer.is_supply {
                format!(" [{}]", tr.panel_trade_sup)
            } else {
                String::new()
            };
            let qty_short_tpl = match heatmap.query.direction {
                TradeDirection::Sell => tr.panel_trade_avail_short,
                TradeDirection::Buy => tr.panel_trade_req_short,
            };
            let qty_txt = tr.fmt1(
                qty_short_tpl,
                theme::fmt_thousands(offer.amount.max(0) as u64),
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    egui::RichText::new(format!("{station}{sup}"))
                        .size(11.0)
                        .color(theme::TEXT_PRIMARY),
                );
                ui.label(
                    egui::RichText::new(format!("{}{delta}", theme::format_credits(price_rounded)))
                        .size(10.5)
                        .monospace()
                        .strong()
                        .color(row_col),
                );
                ui.label(
                    egui::RichText::new(format!("· {qty_txt}"))
                        .size(10.0)
                        .monospace()
                        .color(theme::TEXT_MUTED),
                );
            });
        }
        if entry.offer_count > entry.top_offers.len() {
            ui.label(
                egui::RichText::new(
                    tr.format_more_offers_in_sector(entry.offer_count - entry.top_offers.len()),
                )
                .size(10.0)
                .color(theme::TEXT_MUTED),
            );
        }
    }
}

fn normal_tooltip_ui(
    ui: &mut egui::Ui,
    sector: &map_domain::universe::Sector,
    universe: &Universe,
    world: Option<&World>,
    player_fid: Option<FactionId>,
    is_player_here: bool,
    tr: Tr,
) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(&sector.name)
                .size(13.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        if is_player_here {
            theme::pill_badge(ui, tr.map_badge_you, theme::PLAYER_CYAN);
        }
    });
    if let Some(cid) = sector.cluster_id
        && let Some(cl) = universe.clusters.iter().find(|c| c.id == cid)
        && !cl.name.is_empty()
        && cl.name != sector.name
    {
        ui.label(
            egui::RichText::new(&cl.name)
                .size(10.5)
                .color(theme::TEXT_MUTED),
        );
    }
    if let Some(fid) = sector.faction {
        let f_col = crate::colors::faction_color(universe, fid);
        let f_name = crate::colors::faction_name(universe, fid, tr);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("●").size(9.0).color(f_col));
            ui.label(egui::RichText::new(f_name).size(11.5).color(f_col));
        });
    } else {
        ui.label(
            egui::RichText::new(tr.map_unclaimed_space)
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
    }

    if let Some(w) = world {
        let (mut stations, mut ships, mut player_assets) = (0usize, 0usize, 0usize);
        let (mut vaults_closed, mut vaults_opened) = (0usize, 0usize);
        let mut opened_vault_pickups: u32 = 0;
        let (mut has_wharf, mut has_shipyard, mut has_trade) = (false, false, false);
        for &eid in w.entities_in_sector(sector.id) {
            if w.wreck_entities.contains(&eid) {
                continue;
            }
            if player_fid.is_some() && w.factions.get(&eid).copied() == player_fid {
                player_assets += 1;
            }
            if w.parent_of(eid).is_some() {
                continue;
            }
            match w.kinds.get(&eid) {
                Some(LiveObjectKind::Station) => {
                    stations += 1;
                    if w.wharf_stations.contains(&eid) {
                        has_wharf = true;
                    }
                    if w.shipyard_stations.contains(&eid) {
                        has_shipyard = true;
                    }
                    if w.trade_stations.contains(&eid) {
                        has_trade = true;
                    }
                }
                Some(LiveObjectKind::Vault) => {
                    if let Some(vs) = w.vault_state_of(eid) {
                        if vs.is_opened {
                            vaults_opened += 1;
                            opened_vault_pickups = opened_vault_pickups
                                .saturating_add(u32::from(vs.remaining_pickups));
                        } else {
                            vaults_closed += 1;
                        }
                    } else {
                        vaults_closed += 1;
                    }
                }
                Some(k) if k.is_ship() => ships += 1,
                Some(_) | None => {}
            }
        }
        if stations > 0 || ships > 0 || player_assets > 0 {
            ui.add_space(2.0);
            let counts_txt = if player_assets > 0 {
                tr.fmt3(
                    tr.map_sector_counts_with_player,
                    stations,
                    ships,
                    player_assets,
                )
            } else {
                tr.fmt2(tr.map_sector_counts, stations, ships)
            };
            ui.label(
                egui::RichText::new(counts_txt)
                    .size(11.0)
                    .color(theme::TEXT_SECONDARY),
            );
        }
        if has_shipyard || has_wharf || has_trade || vaults_closed > 0 || vaults_opened > 0 {
            ui.horizontal_wrapped(|ui| {
                if has_shipyard {
                    theme::pill_badge(ui, tr.map_badge_shipyard, theme::ACCENT);
                }
                if has_wharf {
                    theme::pill_badge(ui, tr.map_badge_wharf, theme::SUCCESS_GREEN);
                }
                if has_trade {
                    theme::pill_badge(ui, tr.map_badge_trade, theme::WARN_AMBER);
                }
                if vaults_closed > 0 {
                    theme::pill_badge(
                        ui,
                        &format!("◆ {}", tr.plural_vaults(vaults_closed)),
                        theme::VAULT_CLOSED,
                    );
                }
                if vaults_opened > 0 {
                    theme::pill_badge(
                        ui,
                        &tr.fmt1(tr.map_badge_opened_count, vaults_opened),
                        theme::VAULT_OPENED,
                    );
                }
                if opened_vault_pickups > 0 {
                    theme::pill_badge(
                        ui,
                        &tr.fmt1(
                            tr.map_badge_pickups_left,
                            tr.plural_pickups(u64::from(opened_vault_pickups)),
                        ),
                        theme::VAULT_CLOSED,
                    );
                }
            });
        }
    }

    ui.add_space(2.0);
    ui.label(
        egui::RichText::new(tr.map_dblclick_3d_hint)
            .size(10.0)
            .color(theme::TEXT_FAINT),
    );
}

/// Returns quadratic bezier control point in universe space, or None if straight.
fn route_ctrl_point(
    from: GVec2,
    to: GVec2,
    obstacles: &[GVec2],
    clearance: f32,
    from_id: u32,
    to_id: u32,
) -> Option<GVec2> {
    let line = to - from;
    let clearance_sq = clearance * clearance;

    let mut left: f32 = 0.0;
    let mut right: f32 = 0.0;
    for &obs in obstacles {
        let ab = line;
        let ap = obs - from;
        let len_sq = ab.dot(ab);
        let dist_sq = if len_sq < 1e-6 {
            ap.length_squared()
        } else {
            let t = (ap.dot(ab) / len_sq).clamp(0.0, 1.0);
            (obs - (from + ab * t)).length_squared()
        };
        if dist_sq < clearance_sq {
            if line.x * ap.y - line.y * ap.x >= 0.0 {
                left += 1.0;
            } else {
                right += 1.0;
            }
        }
    }

    if left == 0.0 && right == 0.0 {
        return None;
    }

    let line_len = line.length().max(1e-6);
    let perp = GVec2::new(-line.y, line.x) / line_len;
    let sign: f32 = if left != right {
        if left > right { -1.0 } else { 1.0 }
    } else if from_id < to_id {
        1.0
    } else {
        -1.0
    };
    let mid = (from + to) * 0.5;
    Some(mid + perp * (line_len * 0.25 * sign))
}

const ROUTE_BEZIER_SEGMENTS: usize = 24;

#[inline]
fn scale_alpha(a: u8, factor: f32) -> u8 {
    ((a as f32) * factor).round().clamp(0.0, 255.0) as u8
}

/// Exact intersection of a ray starting at `center` in direction `dir` with a
/// flat-top regular hexagon of circumradius `hex_r` (vertices at angles `k * π/3`).
fn hex_perimeter_point(center: Pos2, dir: Vec2, hex_r: f32) -> Pos2 {
    let len = dir.length();
    if len < 1e-6 || hex_r <= 0.0 {
        return center;
    }
    let nx = dir.x / len;
    let ny = dir.y / len;
    let ux = nx.abs();
    let uy = ny.abs();
    let inv_sqrt3 = 1.0 / 3.0_f32.sqrt();
    // Flat-top hex half-spaces: |y| <= R * sqrt(3)/2  and  |x| + |y|/sqrt(3) <= R.
    let denom = (2.0 * uy * inv_sqrt3).max(ux + uy * inv_sqrt3);
    let dist = hex_r / denom;
    Pos2::new(center.x + nx * dist, center.y + ny * dist)
}

/// Sample a point on a straight segment (`ctrl == None`) or quadratic bezier (`ctrl == Some`).
#[inline]
fn sample_quad_bezier(p0: Pos2, ctrl: Option<Pos2>, p1: Pos2, t: f32) -> Pos2 {
    match ctrl {
        None => Pos2::new(p0.x + (p1.x - p0.x) * t, p0.y + (p1.y - p0.y) * t),
        Some(c) => {
            let u = 1.0 - t;
            Pos2::new(
                u * u * p0.x + 2.0 * u * t * c.x + t * t * p1.x,
                u * u * p0.y + 2.0 * u * t * c.y + t * t * p1.y,
            )
        }
    }
}

/// Sample the unit tangent vector pointing `p0 -> p1` along a straight segment or quadratic bezier.
#[inline]
fn sample_quad_bezier_tangent(p0: Pos2, ctrl: Option<Pos2>, p1: Pos2, t: f32) -> Vec2 {
    let raw = match ctrl {
        None => p1 - p0,
        Some(c) => {
            let u = 1.0 - t;
            let d0 = c - p0;
            let d1 = p1 - c;
            Vec2::new(2.0 * (u * d0.x + t * d1.x), 2.0 * (u * d0.y + t * d1.y))
        }
    };
    let len = raw.length();
    if len > 1e-6 {
        raw / len
    } else {
        let fallback = p1 - p0;
        let flen = fallback.length();
        if flen > 1e-6 {
            fallback / flen
        } else {
            Vec2::ZERO
        }
    }
}

/// Route geometry avoiding heap allocation for straight segments and allowing
/// zero-copy ownership transfer into `Shape::line` for curved routes.
enum RoutePath {
    Straight([Pos2; 2]),
    Curve(Vec<Pos2>),
}

impl RoutePath {
    #[inline]
    fn as_slice(&self) -> &[Pos2] {
        match self {
            Self::Straight(seg) => seg,
            Self::Curve(pts) => pts,
        }
    }
}

fn sample_route_path(p0: Pos2, ctrl: Option<Pos2>, p1: Pos2) -> RoutePath {
    match ctrl {
        None => RoutePath::Straight([p0, p1]),
        Some(_) => RoutePath::Curve(
            (0..=ROUTE_BEZIER_SEGMENTS)
                .map(|i| {
                    let t = i as f32 / ROUTE_BEZIER_SEGMENTS as f32;
                    sample_quad_bezier(p0, ctrl, p1, t)
                })
                .collect(),
        ),
    }
}

#[cfg(test)]
fn sample_route_points(p0: Pos2, ctrl: Option<Pos2>, p1: Pos2) -> Vec<Pos2> {
    sample_route_path(p0, ctrl, p1).as_slice().to_vec()
}

fn polyline_length(pts: &[Pos2]) -> f32 {
    pts.windows(2).map(|w| (w[1] - w[0]).length()).sum()
}

fn stroke_route_path_ref(painter: &egui::Painter, path: &RoutePath, stroke: Stroke) {
    match path {
        RoutePath::Straight(seg) => {
            painter.line_segment(*seg, stroke);
        }
        RoutePath::Curve(pts) if pts.len() > 2 => {
            painter.add(egui::Shape::line(pts.clone(), stroke));
        }
        RoutePath::Curve(pts) if pts.len() == 2 => {
            painter.line_segment([pts[0], pts[1]], stroke);
        }
        RoutePath::Curve(_) => {}
    }
}

fn stroke_route_path_owned(painter: &egui::Painter, path: RoutePath, stroke: Stroke) {
    match path {
        RoutePath::Straight(seg) => {
            painter.line_segment(seg, stroke);
        }
        RoutePath::Curve(pts) if pts.len() > 2 => {
            painter.add(egui::Shape::line(pts, stroke));
        }
        RoutePath::Curve(pts) if pts.len() == 2 => {
            painter.line_segment([pts[0], pts[1]], stroke);
        }
        RoutePath::Curve(_) => {}
    }
}

/// Stroke a polyline with crisp arc-length-parameterised dashes (used for
/// inactive/dormant jumpgate connections so they never read as active routes).
fn stroke_dashed_route_path(
    painter: &egui::Painter,
    pts: &[Pos2],
    stroke: Stroke,
    dash_len: f32,
    gap_len: f32,
) {
    if pts.len() < 2 || dash_len <= 0.0 {
        return;
    }
    let period = dash_len + gap_len.max(0.5);
    let mut dist = 0.0_f32;
    for seg in pts.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let d = b - a;
        let seg_len = d.length();
        if seg_len < 1e-4 {
            continue;
        }
        let dir = d / seg_len;
        let mut cursor = 0.0_f32;
        while cursor < seg_len {
            let phase = (dist + cursor) % period;
            if phase < dash_len {
                let take = (dash_len - phase).min(seg_len - cursor);
                let p0 = a + dir * cursor;
                let p1 = a + dir * (cursor + take);
                painter.line_segment([p0, p1], stroke);
                cursor += take;
            } else {
                cursor += (period - phase).min(seg_len - cursor);
            }
        }
        dist += seg_len;
    }
}

struct PreparedRoute {
    from: SectorId,
    to: SectorId,
    gate_type: GateType,
    active: bool,
    bidirectional_sh: bool,
    a_from: Pos2,
    a_to: Pos2,
    ctrl: Option<Pos2>,
    dir_from: Vec2,
    dir_to: Vec2,
    has_span: bool,
    show_pips: bool,
    is_highlighted: bool,
}

fn prepare_route(
    route: &CachedRoute,
    fp: Pos2,
    tp: Pos2,
    ctrl_screen: Option<Pos2>,
    from_hex_r: f32,
    to_hex_r: f32,
    is_highlighted: bool,
) -> PreparedRoute {
    // Only keep a bezier control point when it sits cleanly outside both sector hexes.
    let effective_ctrl = ctrl_screen
        .filter(|&c| (c - fp).length() > from_hex_r * 1.05 && (c - tp).length() > to_hex_r * 1.05);

    let dir_from = match effective_ctrl {
        Some(c) => c - fp,
        None => tp - fp,
    };
    let dir_to = match effective_ctrl {
        Some(c) => c - tp,
        None => fp - tp,
    };

    let mut a_from = hex_perimeter_point(fp, dir_from, from_hex_r);
    let mut a_to = hex_perimeter_point(tp, dir_to, to_hex_r);

    let (has_span, show_pips) = if effective_ctrl.is_none() {
        let chord = tp - fp;
        let chord_len = chord.length();
        let span = a_to - a_from;
        if span.dot(chord) <= 0.5 {
            // Hexes touch (e.g. tight cluster) or overlap at extreme zoom-out.
            let min_r = from_hex_r.min(to_hex_r);
            if chord_len >= min_r * 1.5 {
                let mid = Pos2::new((fp.x + tp.x) * 0.5, (fp.y + tp.y) * 0.5);
                a_from = mid;
                a_to = mid;
                (false, true)
            } else {
                (false, false)
            }
        } else {
            (true, true)
        }
    } else {
        ((a_to - a_from).length() > 1.0, true)
    };

    PreparedRoute {
        from: route.from,
        to: route.to,
        gate_type: route.gate_type.clone(),
        active: route.active,
        bidirectional_sh: route.bidirectional_sh,
        a_from,
        a_to,
        ctrl: effective_ctrl,
        dir_from,
        dir_to,
        has_span,
        show_pips,
        is_highlighted,
    }
}

fn draw_jumpgate_route(painter: &egui::Painter, route: &PreparedRoute, hex_r: f32, dim: f32) {
    if !route.has_span {
        return;
    }
    let path = sample_route_path(route.a_from, route.ctrl, route.a_to);
    let curve_len = polyline_length(path.as_slice());

    if !route.active {
        let alpha = if route.is_highlighted {
            155
        } else {
            scale_alpha(78, dim)
        };
        stroke_dashed_route_path(
            painter,
            path.as_slice(),
            Stroke::new(
                if route.is_highlighted { 1.3 } else { 1.05 },
                theme::with_alpha(theme::WRECK_SLATE, alpha),
            ),
            4.5,
            4.5,
        );
        return;
    }

    if route.is_highlighted {
        // Subtle hairline lift on active/hovered jumpgates — crisp and understated
        stroke_route_path_ref(
            painter,
            &path,
            Stroke::new(3.8, theme::with_alpha(theme::ACCENT, 24)),
        );
        stroke_route_path_owned(
            painter,
            path,
            Stroke::new(2.0, theme::with_alpha(theme::ACCENT, 234)),
        );
    } else {
        stroke_route_path_owned(
            painter,
            path,
            Stroke::new(
                1.3,
                theme::with_alpha(theme::GATE_BLUE, scale_alpha(152, dim)),
            ),
        );
    }

    // Precision jump-gate diamond emblem at the curve midpoint
    if (route.is_highlighted || hex_r >= 22.0) && curve_len >= 16.0 {
        let mid = sample_quad_bezier(route.a_from, route.ctrl, route.a_to, 0.5);
        let tan = sample_quad_bezier_tangent(route.a_from, route.ctrl, route.a_to, 0.5);
        if tan.length_sq() > 0.5 {
            let perp = Vec2::new(-tan.y, tan.x);
            let (rx, ry) = if route.is_highlighted {
                (3.8, 2.6)
            } else {
                (2.9, 2.0)
            };
            let diamond = vec![
                mid + tan * rx,
                mid + perp * ry,
                mid - tan * rx,
                mid - perp * ry,
            ];
            let bg_alpha = if route.is_highlighted {
                245
            } else {
                scale_alpha(232, dim)
            };
            let stroke_col = if route.is_highlighted {
                theme::with_alpha(theme::ACCENT, 240)
            } else {
                theme::with_alpha(theme::GATE_BLUE, scale_alpha(196, dim))
            };
            painter.add(egui::Shape::convex_polygon(
                diamond,
                theme::with_alpha(theme::BG_VOID, bg_alpha),
                Stroke::new(if route.is_highlighted { 1.25 } else { 1.0 }, stroke_col),
            ));
            if route.is_highlighted {
                painter.circle_filled(
                    mid,
                    1.0,
                    theme::lerp_color(theme::ACCENT, Color32::WHITE, 0.35),
                );
            }
        }
    }
}

fn draw_bidirectional_superhighway(painter: &egui::Painter, route: &PreparedRoute, dim: f32) {
    if !route.has_span {
        return;
    }
    let path = sample_route_path(route.a_from, route.ctrl, route.a_to);

    let (main_w, main_col, core_w, core_alpha) = if route.is_highlighted {
        (
            3.1,
            theme::with_alpha(
                theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.08),
                238,
            ),
            1.05,
            232u8,
        )
    } else {
        (
            2.5,
            theme::with_alpha(theme::GATE_GREEN, scale_alpha(198, dim)),
            0.9,
            scale_alpha(184, dim),
        )
    };

    let core_tint = theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.42);

    // Subtle hairline lift only when active/hovered (no heavy neon aura at rest)
    if route.is_highlighted {
        stroke_route_path_ref(
            painter,
            &path,
            Stroke::new(main_w + 2.4, theme::with_alpha(theme::GATE_GREEN, 28)),
        );
    }
    // Clean architectural emerald-teal conduit + razor-sharp inner rail filament
    stroke_route_path_ref(painter, &path, Stroke::new(main_w, main_col));
    stroke_route_path_owned(
        painter,
        path,
        Stroke::new(core_w, theme::with_alpha(core_tint, core_alpha)),
    );
}

fn draw_oneway_superhighway(
    painter: &egui::Painter,
    route: &PreparedRoute,
    hex_r: f32,
    dim: f32,
    time: f32,
    animate: bool,
) {
    if !route.has_span {
        return;
    }
    let path = sample_route_path(route.a_from, route.ctrl, route.a_to);
    let curve_len = polyline_length(path.as_slice());

    // Clean dimmed emerald base conduit rail (subtle hairline lift only on active/hovered)
    let (base_w, base_alpha) = if route.is_highlighted {
        stroke_route_path_ref(
            painter,
            &path,
            Stroke::new(3.6, theme::with_alpha(theme::GATE_GREEN, 22)),
        );
        (1.65, 142u8)
    } else {
        (1.3, scale_alpha(88, dim))
    };

    stroke_route_path_owned(
        painter,
        path,
        Stroke::new(base_w, theme::with_alpha(theme::GATE_GREEN, base_alpha)),
    );

    // Sharp directional chevrons (›) oriented strictly along the exact curve tangent (from -> to)
    if curve_len < 10.0 {
        return;
    }
    let spacing = (hex_r * 1.15).clamp(18.0, 32.0);
    let count = ((curve_len / spacing).floor() as usize).clamp(1, 14);
    let slot_offset = if animate {
        (time * 0.55).rem_euclid(1.0)
    } else {
        0.5
    };
    let margin = (6.0 / curve_len.max(12.0)).clamp(0.05, 0.16);
    let chev_len = if route.is_highlighted {
        4.0
    } else {
        (hex_r * 0.155).clamp(2.7, 3.6)
    };
    let chev_wing = chev_len * 0.86;
    let chev_stroke_w = if route.is_highlighted { 1.85 } else { 1.55 };
    let chev_tint = theme::lerp_color(
        theme::GATE_GREEN,
        Color32::WHITE,
        if route.is_highlighted { 0.42 } else { 0.25 },
    );

    for i in 0..count {
        let t = (i as f32 + slot_offset) / count as f32;
        if t < margin * 0.35 || t > 1.0 - margin * 0.35 {
            continue;
        }
        let fade_in = ((t - margin * 0.35) / (margin * 0.75)).clamp(0.0, 1.0);
        let fade_out = ((1.0 - margin * 0.35 - t) / (margin * 0.75)).clamp(0.0, 1.0);
        let edge_fade = fade_in.min(fade_out);
        if edge_fade <= 0.02 {
            continue;
        }

        let pos = sample_quad_bezier(route.a_from, route.ctrl, route.a_to, t);
        let tan = sample_quad_bezier_tangent(route.a_from, route.ctrl, route.a_to, t);
        if tan.length_sq() < 0.5 {
            continue;
        }
        let perp = Vec2::new(-tan.y, tan.x);

        let wing_l = pos - tan * chev_len + perp * chev_wing;
        let tip = pos + tan * (chev_len * 0.75);
        let wing_r = pos - tan * chev_len - perp * chev_wing;

        // Understated hairline lift behind active/hovered chevrons only
        if route.is_highlighted {
            let lift_alpha = scale_alpha(34, edge_fade);
            painter.add(egui::Shape::line(
                vec![wing_l, tip, wing_r],
                Stroke::new(
                    chev_stroke_w + 1.2,
                    theme::with_alpha(theme::GATE_GREEN, lift_alpha),
                ),
            ));
        }

        let chev_alpha = scale_alpha(
            if route.is_highlighted { 242 } else { 215 },
            if route.is_highlighted {
                edge_fade
            } else {
                dim * edge_fade
            },
        );
        painter.add(egui::Shape::line(
            vec![wing_l, tip, wing_r],
            Stroke::new(chev_stroke_w, theme::with_alpha(chev_tint, chev_alpha)),
        ));
    }
}

fn draw_gate_socket_pip(
    painter: &egui::Painter,
    pos: Pos2,
    outward_dir: Vec2,
    route: &PreparedRoute,
    hex_r: f32,
    is_active_sector_end: bool,
    dim: f32,
) {
    let is_highlighted = route.is_highlighted;
    let base_r = (hex_r * 0.085).clamp(2.0, 3.2);
    let pip_r = if is_highlighted {
        (base_r + 0.4).min(3.5)
    } else {
        base_r
    };
    let ring_alpha = if is_highlighted {
        245
    } else {
        scale_alpha(235, dim.max(0.55))
    };

    match route.gate_type {
        GateType::Standard if !route.active => {
            let slate_alpha = if is_highlighted {
                175
            } else {
                scale_alpha(105, dim)
            };
            painter.circle_filled(
                pos,
                pip_r + 0.8,
                theme::with_alpha(theme::BG_VOID, scale_alpha(200, dim.max(0.5))),
            );
            painter.circle_stroke(
                pos,
                pip_r * 0.9,
                Stroke::new(1.1, theme::with_alpha(theme::WRECK_SLATE, slate_alpha)),
            );
        }
        GateType::Standard => {
            let dot_col = if is_active_sector_end && is_highlighted {
                theme::SELECTION
            } else if is_highlighted {
                theme::ACCENT
            } else {
                theme::with_alpha(theme::GATE_BLUE, scale_alpha(220, dim))
            };
            if is_highlighted {
                painter.circle_filled(pos, pip_r + 1.9, theme::with_alpha(dot_col, 24));
            }
            painter.circle_filled(
                pos,
                pip_r + 1.2,
                theme::with_alpha(theme::BG_VOID, ring_alpha),
            );
            painter.circle_filled(pos, pip_r, dot_col);
            if is_highlighted {
                painter.circle_filled(
                    pos,
                    (pip_r * 0.38).max(0.9),
                    theme::lerp_color(dot_col, Color32::WHITE, 0.4),
                );
            }
        }
        GateType::Superhighway => {
            let tan = if outward_dir.length_sq() > 1e-6 {
                outward_dir.normalized()
            } else {
                Vec2::X
            };
            let perp = Vec2::new(-tan.y, tan.x);
            let outer_r = pip_r + 1.5;
            let inner_r = pip_r + 0.3;

            let diamond_pts =
                |r: f32| vec![pos + tan * r, pos + perp * r, pos - tan * r, pos - perp * r];

            let fill_col = if is_active_sector_end && is_highlighted {
                theme::SELECTION
            } else if is_highlighted {
                theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.18)
            } else {
                theme::with_alpha(theme::GATE_GREEN, scale_alpha(225, dim))
            };

            if is_highlighted {
                painter.circle_filled(pos, pip_r + 2.1, theme::with_alpha(fill_col, 26));
            }
            painter.add(egui::Shape::convex_polygon(
                diamond_pts(outer_r),
                theme::with_alpha(theme::BG_VOID, ring_alpha),
                Stroke::NONE,
            ));
            painter.add(egui::Shape::convex_polygon(
                diamond_pts(inner_r),
                fill_col,
                Stroke::NONE,
            ));
            if is_highlighted {
                let core_col = if is_active_sector_end {
                    theme::lerp_color(theme::SELECTION, Color32::WHITE, 0.35)
                } else {
                    theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.48)
                };
                painter.circle_filled(pos, (pip_r * 0.36).max(0.9), core_col);
            }
        }
    }
}

struct CachedRoute {
    from: SectorId,
    to: SectorId,
    gate_type: GateType,
    active: bool,
    bidirectional_sh: bool,
    ctrl_u: Option<GVec2>,
}

/// Cache key for the tactical background grid mesh: `(rect_px_bits, pan_bits, zoom_bits)`.
type GridCacheKey = ([u32; 4], [u32; 2], u32);

/// Minimum screen-space step (px) for the tactical background grid.
const MIN_GRID_STEP_PX: f32 = 32.0;

/// Upper bound on grid intersection dots to guarantee bounded mesh vertices
/// even on extreme zoom-out or oversized viewports.
const MAX_GRID_INTERSECTIONS: usize = 8192;

pub struct MapView {
    pub pan: Vec2,
    pub zoom: f32,
    min_zoom: f32,
    fit_zoom: f32,
    fit_pending: bool,
    last_rect_size: Vec2,

    // Smooth animated navigation target (triggered by search / player locate / connection jump)
    anim_goal_pan: Option<Vec2>,
    anim_goal_zoom: Option<f32>,
    pending_focus_sector: Option<SectorId>,

    // Cached nudged cluster layout & spacing metrics
    layout_cache_key: (usize, usize, u64),
    cached_layout: Option<GalaxyLayoutMetrics>,

    // Cached multi-sector cluster packings keyed by `(layout_cache_key, hex_r.to_bits())`
    cluster_pack_cache_key: Option<((usize, usize, u64), u32)>,
    cached_cluster_layouts: HashMap<ClusterId, ClusterSectorLayout>,

    // Cached obstacle-avoiding connection routes in universe space
    route_cache_key: (usize, usize, u64),
    cached_routes: Vec<CachedRoute>,

    // Cached per-sector badge counts `(total_non_wreck, player_ships)` keyed by `snapshot_gen`
    badge_cache_gen: Option<u64>,
    cached_badges: HashMap<SectorId, (usize, usize)>,

    // Cached single `egui::Mesh` for the tactical background grid
    grid_cache_key: Option<GridCacheKey>,
    cached_grid_mesh: Option<Arc<egui::Mesh>>,

    // Screen rects occupied by floating HUD overlays on the previous frame,
    // used to block hover/drag/click-through onto the underlying map canvas.
    last_hud_rects: Vec<Rect>,
}

impl Default for MapView {
    fn default() -> Self {
        Self {
            pan: Vec2::ZERO,
            zoom: 4.0,
            min_zoom: 0.05,
            fit_zoom: 4.0,
            fit_pending: true,
            last_rect_size: Vec2::ZERO,
            anim_goal_pan: None,
            anim_goal_zoom: None,
            pending_focus_sector: None,
            layout_cache_key: (0, 0, 0),
            cached_layout: None,
            cluster_pack_cache_key: None,
            cached_cluster_layouts: HashMap::new(),
            route_cache_key: (0, 0, 0),
            cached_routes: Vec::new(),
            badge_cache_gen: None,
            cached_badges: HashMap::new(),
            grid_cache_key: None,
            cached_grid_mesh: None,
            last_hud_rects: Vec::new(),
        }
    }
}

impl MapView {
    pub fn universe_to_screen(&self, rect: Rect, pos: GVec2) -> Pos2 {
        let center = rect.center();
        Pos2::new(
            center.x + self.pan.x + pos.x * self.zoom,
            center.y + self.pan.y - pos.y * self.zoom,
        )
    }

    fn max_zoom(&self) -> f32 {
        (400.0_f32).max(self.fit_zoom * 40.0)
    }

    /// Schedule a fit-to-universe camera reset on the next frame (used by the
    /// `Fit` button / `F` shortcut) without clearing layout, cluster pack,
    /// route, or badge caches.
    pub fn reset_camera_fit(&mut self) {
        self.fit_pending = true;
        self.anim_goal_pan = None;
        self.anim_goal_zoom = None;
        self.pending_focus_sector = None;
    }

    /// Clear cached universe layout, packed cluster layouts, routes, badges,
    /// and tactical grid mesh, and schedule a fit-to-universe reset on the next frame.
    pub fn invalidate_universe_caches(&mut self) {
        self.reset_camera_fit();
        self.layout_cache_key = (0, 0, 0);
        self.cached_layout = None;
        self.cluster_pack_cache_key = None;
        self.cached_cluster_layouts.clear();
        self.route_cache_key = (0, 0, 0);
        self.cached_routes.clear();
        self.badge_cache_gen = None;
        self.cached_badges.clear();
        self.grid_cache_key = None;
        self.cached_grid_mesh = None;
    }

    /// Backwards-compatible alias for [`Self::invalidate_universe_caches`].
    pub fn request_fit(&mut self) {
        self.invalidate_universe_caches();
    }

    /// Smoothly glide the 2D map to center and zoom comfortably onto `sector_id`.
    pub fn focus_sector(&mut self, sector_id: SectorId) {
        self.pending_focus_sector = Some(sector_id);
        self.fit_pending = false;
    }

    /// Step zoom in (`factor > 1.0`) or out (`factor < 1.0`) around viewport center.
    pub fn zoom_by(&mut self, factor: f32) {
        let old = self.zoom;
        let next = (old * factor).clamp(self.min_zoom, self.max_zoom());
        let scale = next / old;
        self.zoom = next;
        self.pan *= scale;
        self.anim_goal_pan = None;
        self.anim_goal_zoom = None;
    }

    fn ensure_layout_cache(&mut self, universe: &Universe) {
        let key = (
            universe.sectors.len(),
            universe.clusters.len(),
            universe.route_revision,
        );
        if self.layout_cache_key == key && self.cached_layout.is_some() {
            return;
        }
        self.layout_cache_key = key;
        self.cached_layout = Some(compute_galaxy_layout(universe));
        self.cluster_pack_cache_key = None;
        self.cached_cluster_layouts.clear();
    }

    /// Ensure multi-sector cluster packings are cached for the current layout
    /// and `hex_r`. Returns `true` when rebuilt, `false` on cache hit.
    fn ensure_cluster_pack_cache(&mut self, universe: &Universe, hex_r: f32) -> bool {
        self.ensure_layout_cache(universe);
        let key = (self.layout_cache_key, hex_r.to_bits());
        if self.cluster_pack_cache_key == Some(key) {
            return false;
        }
        self.cluster_pack_cache_key = Some(key);
        self.cached_cluster_layouts.clear();
        if let Some(layout) = self.cached_layout.as_ref() {
            self.cached_cluster_layouts
                .reserve(layout.cluster_sectors.len());
            for (&cid, sids) in &layout.cluster_sectors {
                if sids.len() >= 2 {
                    self.cached_cluster_layouts.insert(
                        cid,
                        pack_cluster_sectors(sids, &universe.sector_relative_positions, hex_r),
                    );
                }
            }
        }
        true
    }

    /// Return the cached tactical background grid mesh for `(rect, pan, zoom)`,
    /// rebuilding only when any of those inputs change.
    fn ensure_tactical_grid_mesh(&mut self, rect: Rect) -> Arc<egui::Mesh> {
        let key: GridCacheKey = (
            [
                rect.min.x.to_bits(),
                rect.min.y.to_bits(),
                rect.max.x.to_bits(),
                rect.max.y.to_bits(),
            ],
            [self.pan.x.to_bits(), self.pan.y.to_bits()],
            self.zoom.to_bits(),
        );
        if self.grid_cache_key == Some(key)
            && let Some(mesh) = self.cached_grid_mesh.as_ref()
        {
            return Arc::clone(mesh);
        }
        let mesh = Arc::new(build_tactical_grid_mesh(rect, self.pan, self.zoom));
        self.grid_cache_key = Some(key);
        self.cached_grid_mesh = Some(Arc::clone(&mesh));
        mesh
    }

    fn ensure_badge_cache(
        &mut self,
        universe: &Universe,
        world: Option<&World>,
        snapshot_gen: u64,
    ) {
        if self.badge_cache_gen == Some(snapshot_gen) {
            return;
        }
        self.badge_cache_gen = Some(snapshot_gen);
        self.cached_badges.clear();
        let Some(w) = world else {
            return;
        };
        let player_fid = universe.faction_strings.get("player").copied();
        for sector in &universe.sectors {
            let entities = w.entities_in_sector(sector.id);
            if entities.is_empty() {
                continue;
            }
            let mut total_count = 0usize;
            let mut player_count = 0usize;
            for &eid in entities {
                if w.wreck_entities.contains(&eid) {
                    continue;
                }
                if w.kinds.get(&eid).is_some_and(LiveObjectKind::is_satellite) {
                    continue;
                }
                total_count += 1;
                if let Some(pid) = player_fid
                    && w.factions.get(&eid).copied() == Some(pid)
                    && w.kinds.get(&eid).is_some_and(LiveObjectKind::is_ship)
                {
                    player_count += 1;
                }
            }
            if total_count > 0 || player_count > 0 {
                self.cached_badges
                    .insert(sector.id, (total_count, player_count));
            }
        }
    }

    pub(crate) fn fit_to(&mut self, universe: &Universe, rect: Rect) {
        if universe.sectors.is_empty() {
            return;
        }
        self.ensure_layout_cache(universe);
        let layout = self.cached_layout.as_ref().unwrap();
        let points: Vec<GVec2> = universe
            .sectors
            .iter()
            .map(|s| {
                layout
                    .sector_cluster_positions
                    .get(&s.id)
                    .copied()
                    .unwrap_or(s.map_position)
            })
            .collect();

        let (mut full_min_x, mut full_max_x) = (f32::INFINITY, f32::NEG_INFINITY);
        let (mut full_min_z, mut full_max_z) = (f32::INFINITY, f32::NEG_INFINITY);
        for &p in &points {
            full_min_x = full_min_x.min(p.x);
            full_max_x = full_max_x.max(p.x);
            full_min_z = full_min_z.min(p.y);
            full_max_z = full_max_z.max(p.y);
        }
        let pad_u = layout.nn_spacing_u * 0.65;
        let full_span_x = (full_max_x - full_min_x + pad_u * 2.0).max(1.0);
        let full_span_z = (full_max_z - full_min_z + pad_u * 2.0).max(1.0);
        let margin = 0.14;
        let full_fit_zoom = ((rect.width() / full_span_x).min(rect.height() / full_span_z)
            * (1.0 - margin))
            .clamp(0.005, 400.0);

        // Outlier-aware core framing: when a distant mission island sits well
        // outside the IQR fence (and >= 80% of sectors belong to the main galaxy),
        // frame the core galaxy nicely while keeping `min_zoom` low enough to
        // zoom out and see the outlier too.
        let (mut frame_min_x, mut frame_max_x) = (full_min_x, full_max_x);
        let (mut frame_min_z, mut frame_max_z) = (full_min_z, full_max_z);
        if points.len() >= 8 {
            let mut xs: Vec<f32> = points.iter().map(|p| p.x).collect();
            let mut zs: Vec<f32> = points.iter().map(|p| p.y).collect();
            xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            zs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let n = points.len();
            let q1_x = xs[n / 4];
            let q3_x = xs[(3 * n) / 4];
            let iqr_x = (q3_x - q1_x).max(layout.nn_spacing_u);
            let q1_z = zs[n / 4];
            let q3_z = zs[(3 * n) / 4];
            let iqr_z = (q3_z - q1_z).max(layout.nn_spacing_u);

            let lo_x = q1_x - 2.5 * iqr_x;
            let hi_x = q3_x + 2.5 * iqr_x;
            let lo_z = q1_z - 2.5 * iqr_z;
            let hi_z = q3_z + 2.5 * iqr_z;

            let inliers: Vec<GVec2> = points
                .iter()
                .copied()
                .filter(|p| p.x >= lo_x && p.x <= hi_x && p.y >= lo_z && p.y <= hi_z)
                .collect();
            if inliers.len() < n && inliers.len() * 10 >= n * 8 {
                let (mut c_min_x, mut c_max_x) = (f32::INFINITY, f32::NEG_INFINITY);
                let (mut c_min_z, mut c_max_z) = (f32::INFINITY, f32::NEG_INFINITY);
                for &p in &inliers {
                    c_min_x = c_min_x.min(p.x);
                    c_max_x = c_max_x.max(p.x);
                    c_min_z = c_min_z.min(p.y);
                    c_max_z = c_max_z.max(p.y);
                }
                let core_span_x = (c_max_x - c_min_x + pad_u * 2.0).max(1.0);
                let core_span_z = (c_max_z - c_min_z + pad_u * 2.0).max(1.0);
                if full_span_x > core_span_x * 1.4 || full_span_z > core_span_z * 1.4 {
                    frame_min_x = c_min_x;
                    frame_max_x = c_max_x;
                    frame_min_z = c_min_z;
                    frame_max_z = c_max_z;
                }
            }
        }

        let span_x = (frame_max_x - frame_min_x + pad_u * 2.0).max(1.0);
        let span_z = (frame_max_z - frame_min_z + pad_u * 2.0).max(1.0);
        self.zoom = ((rect.width() / span_x).min(rect.height() / span_z) * (1.0 - margin))
            .clamp(0.005, 400.0);
        self.fit_zoom = self.zoom;
        // Dynamically derived `min_zoom` with no `0.5` hard floor so huge modded
        // galaxies and distant mission islands can always be zoomed out cleanly.
        self.min_zoom = (full_fit_zoom.min(self.fit_zoom) * 0.65).max(0.002);
        let cx = (frame_min_x + frame_max_x) * 0.5;
        let cz = (frame_min_z + frame_max_z) * 0.5;
        self.pan = Vec2::new(-cx * self.zoom, cz * self.zoom);
    }

    fn ensure_route_cache(&mut self, universe: &Universe) {
        self.ensure_layout_cache(universe);
        let key = (
            universe.sectors.len(),
            universe.connections.len(),
            universe.route_revision,
        );
        if self.route_cache_key == key && !self.cached_routes.is_empty() {
            return;
        }
        self.route_cache_key = key;
        self.cached_routes.clear();

        let layout = self.cached_layout.as_ref().unwrap();
        let ref_hex_r_u = layout.nn_spacing_u * 0.24;

        // Compute effective universe-space sector centers including compact
        // cluster-scaled sector offsets for accurate route obstacle avoidance.
        let mut effective_sector_pos: HashMap<SectorId, GVec2> =
            HashMap::with_capacity(universe.sectors.len());
        for (&cid, sids) in &layout.cluster_sectors {
            let base = layout
                .cluster_positions
                .get(&cid)
                .copied()
                .unwrap_or(GVec2::ZERO);
            let packed =
                pack_cluster_sectors(sids, &universe.sector_relative_positions, ref_hex_r_u);
            for (&sid, &off_px) in &packed.offsets {
                // Convert screen-Y-down offset back to universe-Z-up offset.
                effective_sector_pos.insert(sid, base + GVec2::new(off_px.x, -off_px.y));
            }
        }
        for s in &universe.sectors {
            effective_sector_pos.entry(s.id).or_insert_with(|| {
                layout
                    .sector_cluster_positions
                    .get(&s.id)
                    .copied()
                    .unwrap_or(s.map_position)
            });
        }

        let sh_pairs: HashSet<(SectorId, SectorId)> = universe
            .connections
            .iter()
            .filter(|c| matches!(c.gate_type, GateType::Superhighway))
            .map(|c| (c.from, c.to))
            .collect();

        let all_positions: Vec<(SectorId, GVec2)> = universe
            .sectors
            .iter()
            .map(|s| {
                (
                    s.id,
                    effective_sector_pos
                        .get(&s.id)
                        .copied()
                        .unwrap_or(s.map_position),
                )
            })
            .collect();
        let obstacle_clearance_u = (layout.nn_spacing_u * 0.26).max(1.5);

        for conn in &universe.connections {
            let (Some(&from_pos), Some(&to_pos)) = (
                effective_sector_pos.get(&conn.from),
                effective_sector_pos.get(&conn.to),
            ) else {
                continue;
            };
            let is_sh = matches!(conn.gate_type, GateType::Superhighway);
            let reverse_exists = is_sh && sh_pairs.contains(&(conn.to, conn.from));
            if is_sh && reverse_exists && conn.from.0 > conn.to.0 {
                continue;
            }
            let obstacles_u: Vec<GVec2> = all_positions
                .iter()
                .filter(|(id, _)| *id != conn.from && *id != conn.to)
                .map(|(_, p)| *p)
                .collect();
            let ctrl_u = route_ctrl_point(
                from_pos,
                to_pos,
                &obstacles_u,
                obstacle_clearance_u,
                conn.from.0,
                conn.to.0,
            );
            self.cached_routes.push(CachedRoute {
                from: conn.from,
                to: conn.to,
                gate_type: conn.gate_type.clone(),
                active: conn.active,
                bidirectional_sh: reverse_exists,
                ctrl_u,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        universe: &Universe,
        world: Option<&World>,
        snapshot_gen: u64,
        selected: Option<SectorId>,
        player_sector: Option<SectorId>,
        filter_mode: MapFilterMode,
        filter: Option<&HashMap<SectorId, Vec<FilterHit>>>,
        trade_heatmap: Option<&TradeHeatmap>,
        settings: &AppSettings,
        tr: Tr,
    ) -> MapViewResponse {
        let avail = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(avail, Sense::click_and_drag());

        // Fit ONLY on initial load (or explicit request_fit) — never wipe out
        // user pan/zoom when opening or closing the side inspector panel!
        if self.fit_pending && rect.width() > 10.0 && rect.height() > 10.0 {
            self.fit_to(universe, rect);
            self.fit_pending = false;
        }
        self.last_rect_size = rect.size();

        // Ensure cached layout, routes & per-sector badges are up to date.
        if !universe.sectors.is_empty() {
            self.ensure_route_cache(universe);
            self.ensure_badge_cache(universe, world, snapshot_gen);
        }

        // Resolve pending focus_sector into smooth animation goals using local
        // nearest-neighbour spacing so zoomed-in focus feels right on any galaxy scale.
        if let Some(target_sid) = self.pending_focus_sector.take()
            && let Some(sec) = universe.sector(target_sid)
            && let Some(layout) = self.cached_layout.as_ref()
        {
            let base_pos = layout
                .sector_cluster_positions
                .get(&sec.id)
                .copied()
                .unwrap_or(sec.map_position);
            let local_nn_u = layout
                .cluster_positions
                .values()
                .map(|&p| (p - base_pos).length())
                .filter(|&d| d > 1e-3)
                .fold(f32::INFINITY, f32::min);
            let spacing_u = if local_nn_u.is_finite() {
                local_nn_u
            } else {
                layout.nn_spacing_u
            };
            let desired_zoom = (96.0 / spacing_u.max(1.0)).clamp(self.min_zoom, self.max_zoom());
            let target_zoom = self
                .zoom
                .max(desired_zoom)
                .clamp(self.min_zoom, self.max_zoom());
            let target_hex_r = compute_hex_r(target_zoom, layout.nn_spacing_u);
            let off = sec
                .cluster_id
                .and_then(|cid| layout.cluster_sectors.get(&cid))
                .and_then(|sids| {
                    let packed = pack_cluster_sectors(
                        sids,
                        &universe.sector_relative_positions,
                        target_hex_r,
                    );
                    packed.offsets.get(&sec.id).copied()
                })
                .unwrap_or(Vec2::ZERO);
            let goal_pan = Vec2::new(
                -base_pos.x * target_zoom - off.x,
                base_pos.y * target_zoom - off.y,
            );
            self.anim_goal_zoom = Some(target_zoom);
            self.anim_goal_pan = Some(goal_pan);
        }

        // Smooth animated pan/zoom tick
        if let (Some(g_pan), Some(g_zoom)) = (self.anim_goal_pan, self.anim_goal_zoom) {
            let dt = ui.input(|i| i.unstable_dt).clamp(0.0, 0.1);
            let t = 1.0 - (-11.0 * dt).exp();
            self.pan += (g_pan - self.pan) * t;
            self.zoom += (g_zoom - self.zoom) * t;
            if (g_pan - self.pan).length() < 0.5 && (g_zoom - self.zoom).abs() < 0.02 {
                self.pan = g_pan;
                self.zoom = g_zoom;
                self.anim_goal_pan = None;
                self.anim_goal_zoom = None;
            } else {
                ui.ctx().request_repaint();
            }
        }

        let painter = ui.painter_at(rect);

        // ── 1. Deep-Space Background + Subtle Tactical Coordinate Grid ────
        painter.rect_filled(rect, 0.0, theme::BG_VOID);
        let grid_mesh = self.ensure_tactical_grid_mesh(rect);
        if !grid_mesh.is_empty() {
            painter.add(egui::Shape::Mesh(grid_mesh));
        }

        // Clean empty-state onboarding when no X4 installation was detected
        if universe.sectors.is_empty() {
            draw_empty_universe_overlay(ui, rect, tr);
            return MapViewResponse {
                clicked_sector: None,
                double_clicked_sector: None,
                clicked_empty: false,
                clear_filter_clicked: false,
                toggle_trade_heatmap_direction: false,
                clear_trade_heatmap_clicked: false,
                response,
            };
        }

        let hex_r = {
            let layout = self.cached_layout.as_ref().unwrap();
            compute_hex_r(self.zoom, layout.nn_spacing_u)
        };
        // Reuse cached packed layouts for multi-sector clusters (invalidated only
        // when layout or `hex_r` changes, never during panning).
        self.ensure_cluster_pack_cache(universe, hex_r);

        let layout = self.cached_layout.as_ref().unwrap();
        let cluster_layouts = &self.cached_cluster_layouts;
        let player_faction_id = universe.faction_strings.get("player").copied();
        let ownerless_fid = universe.faction_strings.get("ownerless").copied();

        let mut sector_pos_map: HashMap<SectorId, Pos2> =
            HashMap::with_capacity(universe.sectors.len());
        let mut sector_rad_map: HashMap<SectorId, f32> =
            HashMap::with_capacity(universe.sectors.len());
        let sector_screens: Vec<(SectorId, Pos2, f32)> = universe
            .sectors
            .iter()
            .map(|s| {
                let base_pos = layout
                    .sector_cluster_positions
                    .get(&s.id)
                    .copied()
                    .unwrap_or(s.map_position);
                let cluster_center = self.universe_to_screen(rect, base_pos);
                let (offset, sec_r) = if let Some(cid) = s.cluster_id
                    && let Some(cl_layout) = cluster_layouts.get(&cid)
                {
                    (
                        cl_layout.offsets.get(&s.id).copied().unwrap_or(Vec2::ZERO),
                        cl_layout.sub_hex_r,
                    )
                } else {
                    (Vec2::ZERO, hex_r)
                };
                let pos = Pos2::new(cluster_center.x + offset.x, cluster_center.y + offset.y);
                sector_pos_map.insert(s.id, pos);
                sector_rad_map.insert(s.id, sec_r);
                (s.id, pos, sec_r)
            })
            .collect();

        // Hit detection helper (uses each sector's actual radius, ignoring HUD pills)
        let pick_at = |ptr: Pos2| -> Option<SectorId> {
            sector_screens
                .iter()
                .filter(|(_, p, sr)| (*p - ptr).length() < (*sr + 3.0))
                .min_by(|(_, a, _), (_, b, _)| {
                    (*a - ptr)
                        .length()
                        .partial_cmp(&(*b - ptr).length())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(id, _, _)| *id)
        };
        let effective_hover_pos = response
            .hover_pos()
            .filter(|p| !self.last_hud_rects.iter().any(|r| r.contains(*p)));
        let hovered_sector: Option<SectorId> = effective_hover_pos.and_then(pick_at);

        if hovered_sector.is_some() && !response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        // ── 2. Multi-Sector Cluster Hexagons ──────────────────────────────
        for cluster in &universe.clusters {
            let Some(cl_layout) = cluster_layouts.get(&cluster.id) else {
                continue;
            };
            let base_pos = layout
                .cluster_positions
                .get(&cluster.id)
                .copied()
                .unwrap_or(cluster.map_position);
            let center = self.universe_to_screen(rect, base_pos);
            let r_pixels = cl_layout.cluster_radius_px;
            if !rect.expand(r_pixels + 40.0).contains(center) {
                continue;
            }
            let pts = hex_polygon(center, r_pixels);
            painter.add(egui::Shape::convex_polygon(
                pts,
                Color32::from_rgba_unmultiplied(30, 44, 74, 34),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(78, 102, 148, 76)),
            ));
            if settings.show_cluster_labels && hex_r >= 13.0 {
                let top_apothem = r_pixels * SQRT_3_OVER_2;
                let label_col = theme::with_alpha(theme::TEXT_MUTED, 190);
                let galley = theme::layout_truncated_text(
                    &painter,
                    &cluster.name,
                    FontId::proportional(10.0),
                    label_col,
                    f32::INFINITY,
                );
                let anchor_pos = Pos2::new(center.x, center.y - top_apothem - 4.0);
                let text_rect = egui::Align2::CENTER_BOTTOM.anchor_size(anchor_pos, galley.size());
                painter.galley(text_rect.min, galley, label_col);
            }
        }

        // ── 3. Cached Gate & Superhighway Connections (Background + Highlighted Foreground) ──
        let time = ui.input(|i| i.time) as f32;
        let mut has_animated_sh = false;
        let active_focus = hovered_sector.or(selected);
        let bg_dim = if filter.is_some() {
            0.35
        } else if active_focus.is_some() {
            0.65
        } else {
            1.0
        };
        let route_cull_rect = rect.expand(hex_r + 28.0);

        let mut prepared_routes: Vec<PreparedRoute> = Vec::with_capacity(self.cached_routes.len());
        for route in &self.cached_routes {
            let (Some(&fp), Some(&tp)) = (
                sector_pos_map.get(&route.from),
                sector_pos_map.get(&route.to),
            ) else {
                continue;
            };
            let from_r = sector_rad_map.get(&route.from).copied().unwrap_or(hex_r);
            let to_r = sector_rad_map.get(&route.to).copied().unwrap_or(hex_r);
            let ctrl_screen = route.ctrl_u.map(|cu| self.universe_to_screen(rect, cu));

            // Viewport bounding-box cull (includes bezier control point)
            let mut min_x = fp.x.min(tp.x);
            let mut max_x = fp.x.max(tp.x);
            let mut min_y = fp.y.min(tp.y);
            let mut max_y = fp.y.max(tp.y);
            if let Some(c) = ctrl_screen {
                min_x = min_x.min(c.x);
                max_x = max_x.max(c.x);
                min_y = min_y.min(c.y);
                max_y = max_y.max(c.y);
            }
            let route_bounds = Rect::from_min_max(Pos2::new(min_x, min_y), Pos2::new(max_x, max_y));
            if !route_cull_rect.intersects(route_bounds) {
                continue;
            }

            let is_highlighted = active_focus == Some(route.from) || active_focus == Some(route.to);
            prepared_routes.push(prepare_route(
                route,
                fp,
                tp,
                ctrl_screen,
                from_r,
                to_r,
                is_highlighted,
            ));
        }

        // Draw background routes first, then active-focus routes in a crisp foreground pass
        for pass_highlighted in [false, true] {
            for route in &prepared_routes {
                if route.is_highlighted != pass_highlighted {
                    continue;
                }
                let dim = if pass_highlighted { 1.0 } else { bg_dim };
                match route.gate_type {
                    GateType::Standard => {
                        draw_jumpgate_route(&painter, route, hex_r, dim);
                    }
                    GateType::Superhighway if route.bidirectional_sh => {
                        draw_bidirectional_superhighway(&painter, route, dim);
                    }
                    GateType::Superhighway => {
                        draw_oneway_superhighway(
                            &painter,
                            route,
                            hex_r,
                            dim,
                            time,
                            settings.animate_highways,
                        );
                        if settings.animate_highways && route.has_span {
                            has_animated_sh = true;
                        }
                    }
                }
            }
        }

        if has_animated_sh && ui.ctx().input(|i| i.focused) {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }

        // ── 4a. Sector Hexagons & Specular Bevels ─────────────────────────
        let heatmap_active = trade_heatmap.is_some();
        for (sector, &(_, screen_pos, sec_r)) in universe.sectors.iter().zip(sector_screens.iter())
        {
            if !rect.expand(sec_r + 60.0).contains(screen_pos) {
                continue;
            }
            let is_selected = selected == Some(sector.id);
            let is_hovered = hovered_sector == Some(sector.id);
            let is_player_here = player_sector == Some(sector.id);
            let heatmap_hit = trade_heatmap.and_then(|hm| {
                hm.sectors.get(&sector.id).map(|entry| {
                    let heat = hm.normalized_heat(entry);
                    (entry, heat, theme::heatmap_color(heat))
                })
            });
            let filtered_out = if heatmap_active {
                heatmap_hit.is_none()
            } else {
                filter.map(|f| !f.contains_key(&sector.id)).unwrap_or(false)
            };
            let is_filter_match = !heatmap_active && filter.is_some() && !filtered_out;
            let vault_counts = if is_filter_match
                && filter_mode == MapFilterMode::Vaults
                && let (Some(fmap), Some(w)) = (filter, world)
                && let Some(hits) = fmap.get(&sector.id)
            {
                Some(sector_vault_counts(w, hits))
            } else {
                None
            };

            // Preserve faction, heatmap, or filter fill even when selected!
            let fill_color = if filtered_out {
                Color32::from_rgba_unmultiplied(18, 24, 34, 128)
            } else if let Some((_, _, heat_col)) = heatmap_hit {
                theme::with_alpha(heat_col, if is_hovered { 215 } else { 170 })
            } else if let Some((closed, _opened)) = vault_counts {
                if closed > 0 {
                    theme::with_alpha(theme::VAULT_CLOSED, if is_hovered { 205 } else { 165 })
                } else {
                    theme::with_alpha(theme::VAULT_OPENED, if is_hovered { 120 } else { 82 })
                }
            } else if is_filter_match {
                theme::with_alpha(theme::FILTER_MATCH, if is_hovered { 185 } else { 145 })
            } else if let Some(fid) = sector.faction {
                let c = faction_fill(universe, fid);
                if is_hovered {
                    theme::with_alpha(c, 120)
                } else {
                    c
                }
            } else if is_hovered {
                theme::BG_HOVER
            } else {
                theme::with_alpha(theme::BG_SURFACE, 210)
            };

            let (border_color, border_width) = if is_selected {
                (theme::SELECTION, 2.4)
            } else if is_hovered {
                (theme::ACCENT, 2.0)
            } else if let Some((_, _, heat_col)) = heatmap_hit {
                (heat_col, 1.9)
            } else if let Some((closed, _opened)) = vault_counts {
                if closed > 0 {
                    (theme::VAULT_CLOSED, 2.0)
                } else {
                    (theme::VAULT_OPENED, 1.3)
                }
            } else if is_filter_match {
                (theme::FILTER_MATCH, 1.8)
            } else if filtered_out {
                (theme::with_alpha(theme::BORDER_SUBTLE, 140), 1.0)
            } else if let Some(fid) = sector.faction {
                (
                    faction_border(universe, fid),
                    (sec_r * 0.08).clamp(0.8, 1.3),
                )
            } else {
                (theme::BORDER, (sec_r * 0.07).clamp(0.75, 1.1))
            };

            // Outer glow ring for selected, player, top-tier profitable, or unopened-vault sector
            if is_selected {
                let outer_r = sec_r + (sec_r * 0.22).clamp(2.0, 4.5);
                painter.add(egui::Shape::convex_polygon(
                    hex_polygon(screen_pos, outer_r),
                    theme::with_alpha(theme::SELECTION, 28),
                    Stroke::new(1.2, theme::with_alpha(theme::SELECTION, 145)),
                ));
            } else if is_player_here {
                let outer_r = sec_r + (sec_r * 0.20).clamp(1.8, 4.0);
                painter.add(egui::Shape::convex_polygon(
                    hex_polygon(screen_pos, outer_r),
                    theme::with_alpha(theme::PLAYER_CYAN, 26),
                    Stroke::new(1.4, theme::with_alpha(theme::PLAYER_CYAN, 210)),
                ));
            } else if let Some((_, heat, heat_col)) = heatmap_hit
                && heat >= 0.50
            {
                let outer_r = sec_r + (sec_r * 0.20).clamp(1.8, 3.8);
                painter.add(egui::Shape::convex_polygon(
                    hex_polygon(screen_pos, outer_r),
                    theme::with_alpha(heat_col, 24),
                    Stroke::new(1.2, theme::with_alpha(heat_col, 160)),
                ));
            } else if let Some((closed, _)) = vault_counts
                && closed > 0
            {
                let outer_r = sec_r + (sec_r * 0.20).clamp(1.8, 3.8);
                painter.add(egui::Shape::convex_polygon(
                    hex_polygon(screen_pos, outer_r),
                    theme::with_alpha(theme::VAULT_CLOSED, 24),
                    Stroke::new(1.2, theme::with_alpha(theme::VAULT_CLOSED, 165)),
                ));
            }

            // Sector flat-top hexagon
            painter.add(egui::Shape::convex_polygon(
                hex_polygon(screen_pos, sec_r),
                fill_color,
                Stroke::new(border_width, border_color),
            ));

            // Subtle inner hex bevel & upper-rim highlight for tactile depth
            if sec_r >= 13.0 && (is_selected || is_hovered || !filtered_out) {
                let inner_r = (sec_r - 2.4).max(6.0);
                if is_selected || is_hovered {
                    let inner_pts = hex_polygon(screen_pos, inner_r);
                    // Crisp top-edge specular bevel (left → top-left → top-right → right)
                    let rim = vec![inner_pts[3], inner_pts[4], inner_pts[5], inner_pts[0]];
                    let inner_col = if is_selected {
                        theme::with_alpha(theme::SELECTION, 90)
                    } else {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 58)
                    };
                    painter.add(egui::Shape::closed_line(
                        inner_pts,
                        Stroke::new(1.0, inner_col),
                    ));
                    painter.add(egui::Shape::line(
                        rim,
                        Stroke::new(
                            1.1,
                            Color32::from_rgba_unmultiplied(
                                255,
                                255,
                                255,
                                if is_selected { 110 } else { 88 },
                            ),
                        ),
                    ));
                } else if sec_r >= 19.0 {
                    // Subtle resting bevel on larger zoomed-in tiles (only the 4 rim vertices)
                    let rim = vec![
                        Pos2::new(
                            screen_pos.x + inner_r * UNIT_HEX[3].x,
                            screen_pos.y + inner_r * UNIT_HEX[3].y,
                        ),
                        Pos2::new(
                            screen_pos.x + inner_r * UNIT_HEX[4].x,
                            screen_pos.y + inner_r * UNIT_HEX[4].y,
                        ),
                        Pos2::new(
                            screen_pos.x + inner_r * UNIT_HEX[5].x,
                            screen_pos.y + inner_r * UNIT_HEX[5].y,
                        ),
                        Pos2::new(
                            screen_pos.x + inner_r * UNIT_HEX[0].x,
                            screen_pos.y + inner_r * UNIT_HEX[0].y,
                        ),
                    ];
                    painter.add(egui::Shape::line(
                        rim,
                        Stroke::new(0.9, Color32::from_rgba_unmultiplied(255, 255, 255, 22)),
                    ));
                }
            }
        }

        // ── 4b. Hex-Perimeter Gate Socket Pips (Background then Highlighted) ──
        if hex_r >= 13.0 {
            let pip_cull = rect.expand(14.0);
            for pass_highlighted in [false, true] {
                for route in &prepared_routes {
                    if route.is_highlighted != pass_highlighted || !route.show_pips {
                        continue;
                    }
                    let dim = if pass_highlighted { 1.0 } else { bg_dim };
                    let from_active = active_focus == Some(route.from);
                    let to_active = active_focus == Some(route.to);

                    // Paint active-focus socket second so warm SELECTION pip wins on shared vertices
                    let endpoints = if from_active && !to_active {
                        [
                            (route.a_to, route.dir_to, to_active),
                            (route.a_from, route.dir_from, from_active),
                        ]
                    } else {
                        [
                            (route.a_from, route.dir_from, from_active),
                            (route.a_to, route.dir_to, to_active),
                        ]
                    };

                    for (pip_pos, outward_dir, is_active_end) in endpoints {
                        if pip_cull.contains(pip_pos) {
                            draw_gate_socket_pip(
                                &painter,
                                pip_pos,
                                outward_dir,
                                route,
                                hex_r,
                                is_active_end,
                                dim,
                            );
                        }
                    }
                }
            }
        }

        // ── 4c. Player Beacons, Sector Labels & Cached Count Badges ───────
        for (sector, &(_, screen_pos, sec_r)) in universe.sectors.iter().zip(sector_screens.iter())
        {
            if !rect.expand(sec_r + 60.0).contains(screen_pos) {
                continue;
            }
            let is_selected = selected == Some(sector.id);
            let is_hovered = hovered_sector == Some(sector.id);
            let is_player_here = player_sector == Some(sector.id);
            let heatmap_hit = trade_heatmap.and_then(|hm| {
                hm.sectors.get(&sector.id).map(|entry| {
                    let heat = hm.normalized_heat(entry);
                    (entry, heat, theme::heatmap_color(heat))
                })
            });
            let filtered_out = if heatmap_active {
                heatmap_hit.is_none()
            } else {
                filter.map(|f| !f.contains_key(&sector.id)).unwrap_or(false)
            };
            let is_filter_match = (heatmap_active || filter.is_some()) && !filtered_out;

            // Player indicator dot at top vertex of player's current sector
            if is_player_here {
                let beacon_pos = Pos2::new(screen_pos.x, screen_pos.y - sec_r - 1.0);
                painter.circle_filled(beacon_pos, 4.0, theme::BG_VOID);
                painter.circle_filled(beacon_pos, 2.8, theme::PLAYER_CYAN);
            }

            // Sector name label with subtle dark pill backing so routes don't obscure text.
            // Multi-sector clusters strip the redundant cluster prefix (already drawn above
            // the cluster hex) and clamp width so adjacent sibling labels never collide.
            let show_label =
                sec_r >= 12.5 || is_selected || is_hovered || is_filter_match || is_player_here;
            if show_label {
                let label_col = if is_selected {
                    theme::SELECTION
                } else if is_hovered {
                    Color32::WHITE
                } else if filtered_out {
                    theme::with_alpha(theme::TEXT_FAINT, 150)
                } else {
                    theme::TEXT_PRIMARY
                };
                let font_size = (sec_r * 0.42).clamp(8.5, 12.0);
                let cluster_name = sector
                    .cluster_id
                    .and_then(|cid| layout.cluster_names.get(&cid).map(String::as_str));
                let raw_label = if is_selected || is_hovered {
                    sector.name.clone()
                } else {
                    sector_display_label(
                        &sector.name,
                        cluster_name,
                        sector.cluster_sector_count,
                        sec_r,
                        settings.show_cluster_labels,
                    )
                };
                let max_label_w = if is_selected || is_hovered {
                    240.0
                } else if sector.cluster_sector_count > 1 {
                    (sec_r * 1.85).max(38.0)
                } else {
                    (sec_r * 3.6).max(120.0)
                };
                let galley = theme::layout_truncated_text(
                    &painter,
                    &raw_label,
                    FontId::proportional(font_size),
                    label_col,
                    max_label_w,
                );
                let pill_sz = galley.size() + Vec2::new(6.0, 2.0);
                let pill_pos =
                    Pos2::new(screen_pos.x - pill_sz.x * 0.5, screen_pos.y + sec_r + 2.0);
                let pill_rect = Rect::from_min_size(pill_pos, pill_sz);
                painter.rect_filled(
                    pill_rect,
                    CornerRadius::same(3),
                    theme::with_alpha(theme::BG_VOID, 195),
                );
                painter.galley(pill_rect.min + Vec2::new(3.0, 1.0), galley, label_col);
            }

            // Inline profitability delta / price micro-pill centered inside matching heatmap hexes
            if let Some((entry, _, heat_col)) = heatmap_hit
                && (sec_r >= 22.0 || is_hovered || is_selected)
            {
                let chip_txt = if let Some(ev) = entry.best_offer.eval {
                    theme::format_signed_pct_rounded(ev.price_delta_pct)
                } else {
                    let rounded = (entry.best_offer.price_cents as f64 / 100.0).round() as i64;
                    theme::format_credits(rounded)
                };
                let chip_font = FontId::monospace((sec_r * 0.34).clamp(8.5, 11.0));
                let chip_galley = painter.layout_no_wrap(chip_txt, chip_font, heat_col);
                let chip_sz = chip_galley.size() + Vec2::new(7.0, 3.0);
                let chip_rect = Rect::from_center_size(screen_pos, chip_sz);
                painter.rect_filled(
                    chip_rect,
                    CornerRadius::same(4),
                    theme::with_alpha(theme::BG_VOID, 212),
                );
                painter.rect_stroke(
                    chip_rect,
                    CornerRadius::same(4),
                    Stroke::new(0.8, theme::with_alpha(heat_col, 165)),
                    egui::StrokeKind::Inside,
                );
                painter.galley(chip_rect.min + Vec2::new(3.5, 1.5), chip_galley, heat_col);
            } else if filter_mode == MapFilterMode::Vaults
                && !filtered_out
                && (sec_r >= 20.0 || is_hovered || is_selected)
                && let (Some(fmap), Some(w)) = (filter, world)
                && let Some(hits) = fmap.get(&sector.id)
            {
                let (closed, opened) = sector_vault_counts(w, hits);
                if closed > 0 || opened > 0 {
                    let (chip_txt, chip_col) = if closed > 0 {
                        (format!("◆ {closed}"), theme::VAULT_CLOSED)
                    } else {
                        ("✓".to_string(), theme::VAULT_OPENED)
                    };
                    let chip_font = FontId::monospace((sec_r * 0.34).clamp(8.5, 11.0));
                    let chip_galley = painter.layout_no_wrap(chip_txt, chip_font, chip_col);
                    let chip_sz = chip_galley.size() + Vec2::new(7.0, 3.0);
                    let chip_rect = Rect::from_center_size(screen_pos, chip_sz);
                    painter.rect_filled(
                        chip_rect,
                        CornerRadius::same(4),
                        theme::with_alpha(theme::BG_VOID, 216),
                    );
                    painter.rect_stroke(
                        chip_rect,
                        CornerRadius::same(4),
                        Stroke::new(0.85, theme::with_alpha(chip_col, 175)),
                        egui::StrokeKind::Inside,
                    );
                    painter.galley(chip_rect.min + Vec2::new(3.5, 1.5), chip_galley, chip_col);
                }
            }

            // Cached count badges (collision-free spacing, LOD at low zoom, hidden on filtered-out hexes)
            if settings.show_map_badges
                && (!filtered_out || is_selected || is_hovered)
                && (sec_r >= 13.5 || is_selected || is_hovered)
                && let Some(&(total_count, player_count)) = self.cached_badges.get(&sector.id)
            {
                let bx = (sec_r * 0.68).max(11.0);
                let by = -(sec_r * 0.60).max(8.5);
                if total_count > 0 {
                    draw_count_badge(
                        &painter,
                        screen_pos + Vec2::new(bx, by),
                        total_count,
                        theme::with_alpha(theme::BG_SURFACE, 235),
                        theme::TEXT_SECONDARY,
                        theme::BORDER_STRONG,
                    );
                }
                if player_count > 0 {
                    draw_count_badge(
                        &painter,
                        screen_pos + Vec2::new(-bx, by),
                        player_count,
                        theme::with_alpha(theme::PLAYER_CYAN, 225),
                        theme::contrast_text(theme::PLAYER_CYAN),
                        theme::PLAYER_CYAN,
                    );
                }
            }
        }

        // ── 4b. Crisp Subtle Radial Edge Vignette around 2D Canvas ───────
        draw_canvas_vignette(&painter, rect);

        // ── 5. Hover Tooltip (Heatmap OR Filter Mode OR Rich Normal Mode) ─
        if let Some(hid) = hovered_sector
            && let Some(sec) = universe.sector(hid)
        {
            let layer = ui.layer_id();
            if let Some(hm) = trade_heatmap {
                egui::Tooltip::always_open(
                    ui.ctx().clone(),
                    layer,
                    egui::Id::unique("sector_heatmap_tip"),
                    egui::PopupAnchor::Pointer,
                )
                .at_pointer()
                .show(|ui| {
                    heatmap_tooltip_ui(
                        ui,
                        &sec.name,
                        hm,
                        hm.sectors.get(&hid),
                        universe,
                        world,
                        tr,
                    );
                });
            } else if let Some(hits) = filter.and_then(|f| f.get(&hid)) {
                egui::Tooltip::always_open(
                    ui.ctx().clone(),
                    layer,
                    egui::Id::unique("sector_filter_tip"),
                    egui::PopupAnchor::Pointer,
                )
                .at_pointer()
                .show(|ui| {
                    filter_tooltip_ui(ui, &sec.name, hits, universe, world, ownerless_fid, tr);
                });
            } else if filter.is_none() {
                egui::Tooltip::always_open(
                    ui.ctx().clone(),
                    layer,
                    egui::Id::unique("sector_normal_tip"),
                    egui::PopupAnchor::Pointer,
                )
                .at_pointer()
                .show(|ui| {
                    normal_tooltip_ui(
                        ui,
                        sec,
                        universe,
                        world,
                        player_faction_id,
                        player_sector == Some(hid),
                        tr,
                    );
                });
            }
        }

        // ── 6. Pan & Pointer-Centered Zoom ────────────────────────────────
        let drag_started_on_hud = ui
            .input(|i| i.pointer.press_origin())
            .is_some_and(|p| self.last_hud_rects.iter().any(|r| r.contains(p)));
        if response.dragged() && !drag_started_on_hud {
            self.pan += response.drag_delta();
            self.anim_goal_pan = None;
            self.anim_goal_zoom = None;
        }

        if let Some(hover_pos) = effective_hover_pos {
            let scroll_delta = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll_delta != 0.0 {
                let zoom_factor = (scroll_delta * 0.0012).exp();
                let old_zoom = self.zoom;
                self.zoom = (self.zoom * zoom_factor).clamp(self.min_zoom, self.max_zoom());
                let center = rect.center();
                let mouse_offset = hover_pos - center;
                let scale_change = self.zoom / old_zoom;
                self.pan = mouse_offset + (self.pan - mouse_offset) * scale_change;
                self.anim_goal_pan = None;
                self.anim_goal_zoom = None;
            }
        }

        // ── 7. Floating Translucent Map HUD Overlays ──────────────────────
        let mut clear_filter_clicked = false;
        let mut toggle_trade_heatmap_direction = false;
        let mut clear_trade_heatmap_clicked = false;
        let mut hud_button_clicked = false;
        let mut hud_rects: Vec<Rect> = Vec::with_capacity(3);

        // Active Trade Profitability Heat Map Banner OR Active Filter Banner (top-center)
        if let Some(hm) = trade_heatmap {
            let ware_name = crate::colors::resolve_ware_name(universe, &hm.query.ware_id);
            let (mode_badge, mode_accent, switch_lbl) = match hm.query.direction {
                TradeDirection::Sell => (
                    tr.map_heatmap_badge_buy,
                    theme::WARN_AMBER,
                    tr.map_heatmap_switch_to_sell,
                ),
                TradeDirection::Buy => (
                    tr.map_heatmap_badge_sell,
                    theme::SUCCESS_GREEN,
                    tr.map_heatmap_switch_to_buy,
                ),
            };
            let banner_w = (rect.width() - 28.0).clamp(240.0, 740.0);
            let show_legend = banner_w >= 460.0;
            let banner_rect = Rect::from_center_size(
                Pos2::new(rect.center().x, rect.top() + 26.0),
                Vec2::new(banner_w, 34.0),
            );
            let mut banner_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(banner_rect)
                    .layout(egui::Layout::top_down(egui::Align::Center)),
            );
            let hud_resp = theme::hud_frame().show(&mut banner_ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    theme::pill_badge(ui, mode_badge, mode_accent);
                    ui.label(
                        egui::RichText::new(&ware_name)
                            .size(11.5)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    let stats_txt = if let Some(best_c) = hm.best_price_cents {
                        let rounded = (best_c as f64 / 100.0).round() as i64;
                        tr.fmt2(
                            tr.map_heatmap_stats_best,
                            tr.plural_sectors(hm.sectors.len()),
                            theme::format_credits(rounded),
                        )
                    } else {
                        format!("· {}", tr.plural_sectors(0))
                    };
                    ui.label(
                        egui::RichText::new(stats_txt)
                            .size(10.5)
                            .monospace()
                            .color(theme::TEXT_SECONDARY),
                    );

                    if show_legend {
                        ui.label(egui::RichText::new("·").color(theme::TEXT_FAINT));
                        ui.label(
                            egui::RichText::new(tr.deal_poor)
                                .size(9.5)
                                .color(theme::heatmap_color(-1.0)),
                        );
                        let (bar_rect, _) =
                            ui.allocate_exact_size(Vec2::new(54.0, 7.0), Sense::hover());
                        const SEGMENTS: usize = 9;
                        let seg_w = bar_rect.width() / SEGMENTS as f32;
                        for i in 0..SEGMENTS {
                            let s = -1.0 + 2.0 * (i as f32 + 0.5) / SEGMENTS as f32;
                            let seg_r = Rect::from_min_size(
                                Pos2::new(bar_rect.left() + i as f32 * seg_w, bar_rect.top()),
                                Vec2::new(seg_w + 0.5, bar_rect.height()),
                            );
                            let cr = if i == 0 {
                                CornerRadius {
                                    nw: 3,
                                    sw: 3,
                                    ne: 0,
                                    se: 0,
                                }
                            } else if i + 1 == SEGMENTS {
                                CornerRadius {
                                    nw: 0,
                                    sw: 0,
                                    ne: 3,
                                    se: 3,
                                }
                            } else {
                                CornerRadius::ZERO
                            };
                            ui.painter().rect_filled(seg_r, cr, theme::heatmap_color(s));
                        }
                        ui.label(
                            egui::RichText::new(tr.deal_great)
                                .size(9.5)
                                .color(theme::heatmap_color(1.0)),
                        );
                    }

                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(switch_lbl)
                                    .size(10.5)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BG_WIDGET)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(CornerRadius::same(4))
                            .min_size(Vec2::new(0.0, 18.0)),
                        )
                        .on_hover_text(tr.map_heatmap_toggle_tip)
                        .clicked()
                    {
                        toggle_trade_heatmap_direction = true;
                        hud_button_clicked = true;
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(tr.map_clear)
                                    .size(10.5)
                                    .color(theme::ACCENT),
                            )
                            .fill(theme::ACCENT_SOFT)
                            .stroke(Stroke::new(1.0, theme::with_alpha(theme::ACCENT, 120)))
                            .corner_radius(CornerRadius::same(4))
                            .min_size(Vec2::new(0.0, 18.0)),
                        )
                        .on_hover_text(tr.map_heatmap_exit_tip)
                        .clicked()
                    {
                        clear_trade_heatmap_clicked = true;
                        hud_button_clicked = true;
                    }
                });
            });
            hud_rects.push(hud_resp.response.rect);
        } else if let Some(fmap) = filter {
            let max_w = if filter_mode == MapFilterMode::Vaults {
                540.0
            } else {
                480.0
            };
            let banner_w = (rect.width() - 28.0).clamp(180.0, max_w);
            let banner_rect = Rect::from_center_size(
                Pos2::new(rect.center().x, rect.top() + 26.0),
                Vec2::new(banner_w, 32.0),
            );
            let mut banner_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(banner_rect)
                    .layout(egui::Layout::top_down(egui::Align::Center)),
            );
            let hud_resp = theme::hud_frame().show(&mut banner_ui, |ui| {
                ui.horizontal(|ui| {
                    if filter_mode == MapFilterMode::Vaults {
                        let (total_closed, total_opened) = if let Some(w) = world {
                            fmap.values().fold((0usize, 0usize), |(c, o), hits| {
                                let (sc, so) = sector_vault_counts(w, hits);
                                (c + sc, o + so)
                            })
                        } else {
                            (0, 0)
                        };
                        ui.label(
                            egui::RichText::new("●")
                                .size(9.0)
                                .color(theme::VAULT_CLOSED),
                        );
                        ui.label(
                            egui::RichText::new(tr.fmt1(tr.map_vault_banner_closed, total_closed))
                                .size(11.5)
                                .strong()
                                .color(theme::VAULT_CLOSED),
                        );
                        ui.label(egui::RichText::new("·").size(11.5).color(theme::TEXT_FAINT));
                        ui.label(
                            egui::RichText::new("●")
                                .size(9.0)
                                .color(theme::VAULT_OPENED),
                        );
                        ui.label(
                            egui::RichText::new(tr.fmt1(tr.map_vault_banner_opened, total_opened))
                                .size(11.5)
                                .strong()
                                .color(theme::VAULT_OPENED),
                        );
                        ui.label(
                            egui::RichText::new(format!("({})", tr.plural_sectors(fmap.len())))
                                .size(11.0)
                                .color(theme::TEXT_MUTED),
                        );
                    } else {
                        ui.label(
                            egui::RichText::new("●")
                                .size(9.0)
                                .color(theme::FILTER_MATCH),
                        );
                        ui.label(
                            egui::RichText::new(tr.format_filter_banner(&filter_mode, fmap.len()))
                                .size(11.5)
                                .strong()
                                .color(theme::TEXT_PRIMARY),
                        );
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(tr.map_clear)
                                    .size(10.5)
                                    .color(theme::ACCENT),
                            )
                            .fill(theme::ACCENT_SOFT)
                            .stroke(Stroke::new(1.0, theme::with_alpha(theme::ACCENT, 120)))
                            .corner_radius(CornerRadius::same(4))
                            .min_size(Vec2::new(0.0, 18.0)),
                        )
                        .clicked()
                    {
                        clear_filter_clicked = true;
                        hud_button_clicked = true;
                    }
                });
            });
            hud_rects.push(hud_resp.response.rect);
        }

        // Bottom-left Zoom & Fit Controls
        let zoom_hud_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 14.0, rect.bottom() - 48.0),
            Pos2::new(
                (rect.left() + 240.0).min(rect.right() - 14.0),
                rect.bottom() - 12.0,
            ),
        );
        let mut zoom_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(zoom_hud_rect)
                .layout(egui::Layout::bottom_up(egui::Align::LEFT)),
        );
        let zoom_resp = theme::hud_frame().show(&mut zoom_ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("−").size(13.0).strong())
                            .fill(theme::BG_WIDGET)
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(24.0, 22.0)),
                    )
                    .on_hover_text(tr.map_zoom_out_tip)
                    .clicked()
                {
                    self.zoom_by(1.0 / 1.25);
                    hud_button_clicked = true;
                }
                let zoom_pct = ((self.zoom / self.fit_zoom.max(0.002)) * 100.0).round() as i32;
                ui.label(
                    egui::RichText::new(format!("{zoom_pct}%"))
                        .size(11.0)
                        .monospace()
                        .color(theme::TEXT_SECONDARY),
                );
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("+").size(13.0).strong())
                            .fill(theme::BG_WIDGET)
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(24.0, 22.0)),
                    )
                    .on_hover_text(tr.map_zoom_in_tip)
                    .clicked()
                {
                    self.zoom_by(1.25);
                    hud_button_clicked = true;
                }
                ui.separator();
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(tr.map_fit)
                                .size(11.0)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_WIDGET)
                        .corner_radius(CornerRadius::same(5))
                        .min_size(Vec2::new(32.0, 22.0)),
                    )
                    .on_hover_text(tr.map_fit_galaxy_tip)
                    .clicked()
                {
                    self.reset_camera_fit();
                    hud_button_clicked = true;
                }
            });
        });
        hud_rects.push(zoom_resp.response.rect);

        // Bottom-right Compact Legend Pill (compacts gracefully on narrower viewports,
        // and hides below 480px so it never collides with the Zoom HUD).
        if rect.width() >= 480.0 {
            let full_legend = rect.width() >= 680.0;
            let max_leg_w = (if full_legend { 480.0_f32 } else { 290.0_f32 })
                .min((rect.width() - 250.0).max(160.0));
            let leg_rect = Rect::from_min_max(
                Pos2::new(rect.right() - max_leg_w, rect.bottom() - 48.0),
                Pos2::new(rect.right() - 14.0, rect.bottom() - 12.0),
            );
            let mut leg_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(leg_rect)
                    .layout(egui::Layout::bottom_up(egui::Align::RIGHT)),
            );
            let oneway_col = theme::lerp_color(theme::GATE_GREEN, Color32::WHITE, 0.35);
            let leg_resp = theme::hud_frame().show(&mut leg_ui, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        egui::RichText::new(tr.map_legend_gate)
                            .size(10.5)
                            .color(theme::GATE_BLUE),
                    );
                    ui.label(egui::RichText::new("·").size(10.5).color(theme::TEXT_FAINT));
                    ui.label(
                        egui::RichText::new(if full_legend {
                            tr.map_legend_highway
                        } else {
                            tr.map_legend_hwy_short
                        })
                        .size(10.5)
                        .color(theme::GATE_GREEN),
                    );
                    ui.label(egui::RichText::new("·").size(10.5).color(theme::TEXT_FAINT));
                    ui.label(
                        egui::RichText::new(tr.map_legend_oneway)
                            .size(10.5)
                            .color(oneway_col),
                    );
                    if full_legend {
                        ui.label(egui::RichText::new("·").size(10.5).color(theme::TEXT_FAINT));
                        ui.label(
                            egui::RichText::new(tr.map_legend_player)
                                .size(10.5)
                                .color(theme::PLAYER_CYAN),
                        );
                        ui.label(egui::RichText::new("·").size(10.5).color(theme::TEXT_FAINT));
                        ui.label(
                            egui::RichText::new(tr.map_legend_assets)
                                .size(10.5)
                                .color(theme::TEXT_MUTED),
                        );
                    }
                });
            });
            hud_rects.push(leg_resp.response.rect);
        }

        // Compute map click actions AFTER HUD overlays so clicking Zoom/Fit/Clear/Legend
        // never leaks through to the canvas or accidentally deselects the current sector.
        let over_hud = |p: Pos2| {
            hud_rects.iter().any(|r| r.contains(p))
                || self.last_hud_rects.iter().any(|r| r.contains(p))
        };
        let clicked_pos = (!hud_button_clicked && response.clicked())
            .then(|| response.interact_pointer_pos())
            .flatten()
            .filter(|p| !over_hud(*p));
        let dbl_clicked_pos = (!hud_button_clicked && response.double_clicked())
            .then(|| response.interact_pointer_pos())
            .flatten()
            .filter(|p| !over_hud(*p));

        let clicked_sector = clicked_pos.and_then(pick_at);
        let double_clicked_sector = dbl_clicked_pos.and_then(pick_at);

        self.last_hud_rects = hud_rects;

        MapViewResponse {
            clicked_sector,
            double_clicked_sector,
            clicked_empty: clicked_pos.is_some() && clicked_sector.is_none(),
            clear_filter_clicked,
            toggle_trade_heatmap_direction,
            clear_trade_heatmap_clicked,
            response,
        }
    }
}

/// Choose a concise, collision-free display label for a sector on the 2D map.
/// When a sector belongs to a multi-sector cluster whose title is already rendered
/// above the cluster hex, strips the redundant cluster name prefix (e.g.
/// `"Hatikvah's Choice III"` -> `"III"`) at medium/low zoom.
fn sector_display_label(
    sector_name: &str,
    cluster_name: Option<&str>,
    cluster_sector_count: u32,
    hex_r: f32,
    show_cluster_labels: bool,
) -> String {
    if cluster_sector_count > 1
        && show_cluster_labels
        && hex_r < 68.0
        && let Some(cname) = cluster_name
        && !cname.is_empty()
        && let Some(rest) = sector_name.strip_prefix(cname)
    {
        let trimmed = rest.trim_start_matches([' ', '-', '·', ':']);
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    sector_name.to_string()
}

/// Build a smooth 16-vertex radial-style edge vignette mesh around `rect`.
fn build_vignette_mesh(rect: Rect) -> Option<egui::Mesh> {
    if rect.width() < 24.0 || rect.height() < 24.0 {
        return None;
    }
    let inset_x = (rect.width() * 0.14)
        .clamp(10.0, 140.0)
        .min(rect.width() * 0.4);
    let inset_y = (rect.height() * 0.16)
        .clamp(10.0, 120.0)
        .min(rect.height() * 0.4);
    let inner = rect.shrink2(Vec2::new(inset_x, inset_y));

    let corner_col = Color32::from_rgba_unmultiplied(2, 4, 10, 132);
    let edge_col = Color32::from_rgba_unmultiplied(2, 4, 10, 60);
    let clear = Color32::TRANSPARENT;

    let ring_pts = |r: Rect| -> [Pos2; 8] {
        let c = r.center();
        [
            r.left_top(),
            Pos2::new(c.x, r.top()),
            r.right_top(),
            Pos2::new(r.right(), c.y),
            r.right_bottom(),
            Pos2::new(c.x, r.bottom()),
            r.left_bottom(),
            Pos2::new(r.left(), c.y),
        ]
    };

    let outer = ring_pts(rect);
    let inner_pts = ring_pts(inner);
    let mut mesh = egui::Mesh::default();
    mesh.vertices.reserve(16);
    mesh.indices.reserve(48);

    for (i, pos) in outer.into_iter().enumerate() {
        let color = if i.is_multiple_of(2) {
            corner_col
        } else {
            edge_col
        };
        mesh.vertices.push(egui::epaint::Vertex {
            pos,
            uv: egui::epaint::WHITE_UV,
            color,
        });
    }
    for pos in inner_pts {
        mesh.vertices.push(egui::epaint::Vertex {
            pos,
            uv: egui::epaint::WHITE_UV,
            color: clear,
        });
    }

    for i in 0..8u32 {
        let next = (i + 1) % 8;
        mesh.add_triangle(i, next, 8 + next);
        mesh.add_triangle(i, 8 + next, 8 + i);
    }

    Some(mesh)
}

/// Draw a subtle radial-style dark vignette around the 2D canvas border so the
/// galaxy map feels framed like a recessed tactical display.
fn draw_canvas_vignette(painter: &egui::Painter, rect: Rect) {
    if let Some(mesh) = build_vignette_mesh(rect) {
        painter.add(egui::Shape::mesh(mesh));
    }
}

#[inline]
fn push_mesh_quad(mesh: &mut egui::Mesh, p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2, color: Color32) {
    let base = mesh.vertices.len() as u32;
    let uv = egui::epaint::WHITE_UV;
    mesh.vertices
        .push(egui::epaint::Vertex { pos: p0, uv, color });
    mesh.vertices
        .push(egui::epaint::Vertex { pos: p1, uv, color });
    mesh.vertices
        .push(egui::epaint::Vertex { pos: p2, uv, color });
    mesh.vertices
        .push(egui::epaint::Vertex { pos: p3, uv, color });
    mesh.indices
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Build a single `egui::Mesh` containing all subtle deep-space tactical grid
/// lines (1px 2-triangle quads) and intersection cross-dots (2-triangle diamond
/// quads). Enforces a screen-space step floor and intersection cap so extreme
/// zoom-out or oversized viewports never generate unbounded vertices.
fn build_tactical_grid_mesh(rect: Rect, pan: Vec2, zoom: f32) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    if !rect.width().is_finite()
        || !rect.height().is_finite()
        || rect.width() <= 0.0
        || rect.height() <= 0.0
        || !pan.x.is_finite()
        || !pan.y.is_finite()
    {
        return mesh;
    }

    let safe_zoom = if zoom.is_finite() { zoom.max(0.0) } else { 0.0 };
    let mut step = (safe_zoom * 14.0).clamp(28.0, 96.0);
    while step < MIN_GRID_STEP_PX {
        step *= 2.0;
    }
    while ((rect.width() / step).ceil() * (rect.height() / step).ceil())
        > MAX_GRID_INTERSECTIONS as f32
    {
        step *= 2.0;
    }

    let origin = rect.center() + pan;
    let start_x = rect.left() + ((origin.x - rect.left()).rem_euclid(step));
    let start_y = rect.top() + ((origin.y - rect.top()).rem_euclid(step));

    let cols = if start_x < rect.right() {
        (((rect.right() - start_x) / step).floor() as usize) + 1
    } else {
        0
    };
    let rows = if start_y < rect.bottom() {
        (((rect.bottom() - start_y) / step).floor() as usize) + 1
    } else {
        0
    };
    let total_quads = cols + rows + cols.saturating_mul(rows);
    mesh.vertices.reserve(total_quads * 4);
    mesh.indices.reserve(total_quads * 6);

    let line_col = Color32::from_rgba_unmultiplied(30, 44, 72, 34);
    let dot_col = Color32::from_rgba_unmultiplied(74, 102, 148, 56);
    let half_line = 0.5_f32;
    let dot_r = 1.35_f32;

    for col in 0..cols {
        let x = start_x + col as f32 * step;
        if x >= rect.right() {
            break;
        }
        push_mesh_quad(
            &mut mesh,
            Pos2::new(x - half_line, rect.top()),
            Pos2::new(x + half_line, rect.top()),
            Pos2::new(x + half_line, rect.bottom()),
            Pos2::new(x - half_line, rect.bottom()),
            line_col,
        );
    }
    for row in 0..rows {
        let y = start_y + row as f32 * step;
        if y >= rect.bottom() {
            break;
        }
        push_mesh_quad(
            &mut mesh,
            Pos2::new(rect.left(), y - half_line),
            Pos2::new(rect.right(), y - half_line),
            Pos2::new(rect.right(), y + half_line),
            Pos2::new(rect.left(), y + half_line),
            line_col,
        );
    }

    // Subtle intersection cross dots as 2-triangle diamonds aligned with grid axes
    for col in 0..cols {
        let gx = start_x + col as f32 * step;
        if gx >= rect.right() {
            break;
        }
        for row in 0..rows {
            let gy = start_y + row as f32 * step;
            if gy >= rect.bottom() {
                break;
            }
            push_mesh_quad(
                &mut mesh,
                Pos2::new(gx, gy - dot_r),
                Pos2::new(gx + dot_r, gy),
                Pos2::new(gx, gy + dot_r),
                Pos2::new(gx - dot_r, gy),
                dot_col,
            );
        }
    }

    mesh
}

fn draw_empty_universe_overlay(ui: &mut egui::Ui, rect: Rect, tr: Tr) {
    let card_rect = Rect::from_center_size(rect.center(), Vec2::new(430.0, 175.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(card_rect));
    theme::popover_frame()
        .inner_margin(egui::Margin::same(18))
        .show(&mut child, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(
                    egui::RichText::new(tr.empty_universe_title)
                        .size(16.0)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(tr.empty_universe_body)
                        .size(12.5)
                        .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new(tr.empty_universe_hint)
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
            });
        });
}

pub struct MapViewResponse {
    pub clicked_sector: Option<SectorId>,
    pub double_clicked_sector: Option<SectorId>,
    pub clicked_empty: bool,
    pub clear_filter_clicked: bool,
    pub toggle_trade_heatmap_direction: bool,
    pub clear_trade_heatmap_clicked: bool,
    pub response: Response,
}

fn draw_count_badge(
    painter: &egui::Painter,
    center: Pos2,
    count: usize,
    bg: Color32,
    fg: Color32,
    border: Color32,
) {
    let label = if count > 999 {
        format!("{}k", count / 1000)
    } else {
        count.to_string()
    };
    let font = FontId::monospace(9.0);
    let galley = painter.layout_no_wrap(label, font, fg);
    let pad = Vec2::new(4.5, 1.5);
    let badge_size = galley.size() + pad * 2.0;
    let badge_rect = Rect::from_center_size(center, badge_size);
    painter.rect_filled(badge_rect, CornerRadius::same(5), bg);
    painter.rect_stroke(
        badge_rect,
        CornerRadius::same(5),
        Stroke::new(0.8, border),
        egui::StrokeKind::Inside,
    );
    painter.galley(badge_rect.min + pad, galley, fg);
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2 as GVec2;

    #[test]
    fn default_zoom_is_positive() {
        let mv = MapView::default();
        assert!(mv.zoom > 0.0);
    }

    #[test]
    fn universe_to_screen_center_at_origin() {
        let mv = MapView::default();
        let rect = Rect::from_center_size(Pos2::new(400.0, 300.0), Vec2::new(800.0, 600.0));
        let screen = mv.universe_to_screen(rect, GVec2::ZERO);
        assert_eq!(screen, Pos2::new(400.0, 300.0));
    }

    #[test]
    fn universe_to_screen_applies_zoom() {
        let mv = MapView {
            pan: Vec2::ZERO,
            zoom: 100.0,
            fit_pending: false,
            ..Default::default()
        };
        let rect = Rect::from_center_size(Pos2::new(400.0, 300.0), Vec2::new(800.0, 600.0));
        let screen = mv.universe_to_screen(rect, GVec2::new(1.0, 0.0));
        assert_eq!(screen.x, 500.0);
    }

    #[test]
    fn universe_to_screen_applies_pan() {
        let mv = MapView {
            pan: Vec2::new(50.0, -30.0),
            zoom: 80.0,
            fit_pending: false,
            ..Default::default()
        };
        let rect = Rect::from_center_size(Pos2::new(400.0, 300.0), Vec2::new(800.0, 600.0));
        let screen = mv.universe_to_screen(rect, GVec2::ZERO);
        assert_eq!(screen, Pos2::new(450.0, 270.0));
    }

    #[test]
    fn build_vignette_mesh_produces_valid_ring() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mesh = build_vignette_mesh(rect).expect("valid vignette mesh");
        assert_eq!(mesh.vertices.len(), 16);
        assert_eq!(mesh.indices.len(), 48);
        // Inner ring vertices fade completely to transparent.
        for v in &mesh.vertices[8..] {
            assert_eq!(v.color, Color32::TRANSPARENT);
        }
        // Tiny rects skip vignette safely.
        assert!(build_vignette_mesh(Rect::from_min_size(Pos2::ZERO, Vec2::splat(10.0))).is_none());
    }

    #[test]
    fn sector_display_label_strips_redundant_cluster_prefix() {
        assert_eq!(
            sector_display_label(
                "Hatikvah's Choice III",
                Some("Hatikvah's Choice"),
                2,
                18.0,
                true
            ),
            "III"
        );
        // Keeps full name when single-sector cluster, cluster labels off, or zoomed way in.
        assert_eq!(
            sector_display_label("Argon Prime", Some("Argon Prime"), 1, 18.0, true),
            "Argon Prime"
        );
        assert_eq!(
            sector_display_label(
                "Hatikvah's Choice III",
                Some("Hatikvah's Choice"),
                2,
                18.0,
                false
            ),
            "Hatikvah's Choice III"
        );
        assert_eq!(
            sector_display_label(
                "Hatikvah's Choice III",
                Some("Hatikvah's Choice"),
                2,
                72.0,
                true
            ),
            "Hatikvah's Choice III"
        );
    }

    #[test]
    fn hex_perimeter_point_cardinal_and_diagonal_exact() {
        let center = Pos2::new(100.0, 200.0);
        let r = 40.0_f32;
        let apothem = r * 3.0_f32.sqrt() * 0.5;
        let eps = 1e-4;

        // East & West hit the left/right vertices at exact circumradius R
        let east = hex_perimeter_point(center, Vec2::new(10.0, 0.0), r);
        assert!((east.x - (center.x + r)).abs() < eps);
        assert!((east.y - center.y).abs() < eps);

        let west = hex_perimeter_point(center, Vec2::new(-5.0, 0.0), r);
        assert!((west.x - (center.x - r)).abs() < eps);
        assert!((west.y - center.y).abs() < eps);

        // North & South hit the top/bottom flat edges at exact apothem R * sqrt(3)/2
        let north = hex_perimeter_point(center, Vec2::new(0.0, -3.0), r);
        assert!((north.x - center.x).abs() < eps);
        assert!((north.y - (center.y - apothem)).abs() < eps);

        let south = hex_perimeter_point(center, Vec2::new(0.0, 7.0), r);
        assert!((south.x - center.x).abs() < eps);
        assert!((south.y - (center.y + apothem)).abs() < eps);

        // All 6 hex vertices (k * 60°) land at exact distance R
        for k in 0..6 {
            let a = std::f32::consts::FRAC_PI_3 * k as f32;
            let p = hex_perimeter_point(center, Vec2::new(a.cos(), a.sin()), r);
            assert!(
                (p.x - (center.x + r * a.cos())).abs() < eps
                    && (p.y - (center.y + r * a.sin())).abs() < eps,
                "vertex {k} mismatch: {p:?}"
            );
        }

        // All 6 edge midpoints (30° + k * 60°) land at exact apothem distance R * sqrt(3)/2
        for k in 0..6 {
            let a = std::f32::consts::FRAC_PI_6 + std::f32::consts::FRAC_PI_3 * k as f32;
            let p = hex_perimeter_point(center, Vec2::new(a.cos(), a.sin()), r);
            let dist = (p - center).length();
            assert!(
                (dist - apothem).abs() < eps,
                "edge midpoint {k} dist={dist} expected={apothem}"
            );
        }

        // 45° diagonal satisfies slanted edge equation |dx| + |dy| / sqrt(3) == R
        let diag = hex_perimeter_point(center, Vec2::new(1.0, 1.0), r);
        let dx = (diag.x - center.x).abs();
        let dy = (diag.y - center.y).abs();
        assert!((dx - dy).abs() < eps);
        assert!(((dx + dy / 3.0_f32.sqrt()) - r).abs() < eps);
        assert!(dy <= apothem + eps);

        // Degenerate inputs safely return center without NaN
        assert_eq!(hex_perimeter_point(center, Vec2::ZERO, r), center);
        assert_eq!(hex_perimeter_point(center, Vec2::X, 0.0), center);
    }

    #[test]
    fn bezier_sampling_and_tangents_match_analytic_derivatives() {
        let p0 = Pos2::new(0.0, 0.0);
        let ctrl = Pos2::new(50.0, -50.0);
        let p1 = Pos2::new(100.0, 0.0);
        let eps = 1e-4;

        // Straight segment tangent is constant unit chord
        let t_straight = sample_quad_bezier_tangent(p0, None, Pos2::new(30.0, 40.0), 0.35);
        assert!((t_straight.x - 0.6).abs() < eps);
        assert!((t_straight.y - 0.8).abs() < eps);

        // Quadratic bezier endpoints & midpoint
        assert_eq!(sample_quad_bezier(p0, Some(ctrl), p1, 0.0), p0);
        assert_eq!(sample_quad_bezier(p0, Some(ctrl), p1, 1.0), p1);
        let mid = sample_quad_bezier(p0, Some(ctrl), p1, 0.5);
        assert!((mid.x - 50.0).abs() < eps);
        assert!((mid.y - (-25.0)).abs() < eps);

        // Departure tangent at t=0 points along (ctrl - p0) = (1, -1) / sqrt(2)
        let t0 = sample_quad_bezier_tangent(p0, Some(ctrl), p1, 0.0);
        let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
        assert!((t0.x - inv_sqrt2).abs() < eps);
        assert!((t0.y - (-inv_sqrt2)).abs() < eps);

        // Apex tangent at t=0.5 is purely horizontal +X
        let t_mid = sample_quad_bezier_tangent(p0, Some(ctrl), p1, 0.5);
        assert!((t_mid.x - 1.0).abs() < eps);
        assert!(t_mid.y.abs() < eps);

        // Arrival tangent at t=1 points along (p1 - ctrl) = (1, 1) / sqrt(2)
        let t1 = sample_quad_bezier_tangent(p0, Some(ctrl), p1, 1.0);
        assert!((t1.x - inv_sqrt2).abs() < eps);
        assert!((t1.y - inv_sqrt2).abs() < eps);

        // Sampled curve uses 24 segments (25 vertices)
        let pts = sample_route_points(p0, Some(ctrl), p1);
        assert_eq!(pts.len(), ROUTE_BEZIER_SEGMENTS + 1);
        assert_eq!(pts.first().copied(), Some(p0));
        assert_eq!(pts.last().copied(), Some(p1));
    }

    #[test]
    fn route_cache_invalidates_when_route_revision_changes() {
        use map_domain::universe::{Connection, Sector};
        let mut u = Universe::default();
        u.sectors.push(Sector {
            id: SectorId(1),
            name: "A".into(),
            faction: None,
            map_position: GVec2::new(0.0, 0.0),
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        u.sectors.push(Sector {
            id: SectorId(2),
            name: "B".into(),
            faction: None,
            map_position: GVec2::new(20.0, 0.0),
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        u.connections.push(Connection {
            from: SectorId(1),
            to: SectorId(2),
            gate_type: GateType::Standard,
            active: true,
        });

        let mut mv = MapView::default();
        mv.ensure_route_cache(&u);
        assert_eq!(mv.cached_routes.len(), 1);
        assert!(mv.cached_routes[0].active);

        // Flip active state & bump route_revision (as apply_gate_overrides does).
        u.connections[0].active = false;
        u.route_revision += 1;
        mv.ensure_route_cache(&u);
        assert_eq!(mv.cached_routes.len(), 1);
        assert!(!mv.cached_routes[0].active);
    }

    #[test]
    fn cluster_packing_4plus_sectors_stays_inside_hex_and_guards_total_zero() {
        // Guard `total == 0`: never produces NaN or panics.
        let z = hex_offset_pixels(0, 0, 24.0);
        assert!(z.x.is_finite() && z.y.is_finite());
        assert_eq!(z, Vec2::ZERO);

        let empty_pack = pack_cluster_sectors(&[], &HashMap::new(), 24.0);
        assert!(empty_pack.offsets.is_empty());
        assert!(empty_pack.cluster_radius_px.is_finite());
        assert!(empty_pack.sub_hex_r.is_finite());

        // 4, 5, 6, 7, 10 sector clusters: every sub-hex stays strictly inside
        // the enclosing cluster hex apothem and siblings never overlap.
        let base_hex_r = 28.0_f32;
        for count in [4usize, 5, 6, 7, 10] {
            let sids: Vec<SectorId> = (0..count).map(|i| SectorId(100 + i as u32)).collect();
            let packed = pack_cluster_sectors(&sids, &HashMap::new(), base_hex_r);
            assert_eq!(packed.offsets.len(), count);
            let apothem = packed.cluster_radius_px * 0.866_025_4;
            for &sid in &sids {
                let off = packed.offsets[&sid];
                assert!(off.x.is_finite() && off.y.is_finite());
                assert!(
                    off.length() + packed.sub_hex_r <= apothem + 1e-3,
                    "count={count}: sector {sid:?} offset {} + sub_r {} exceeded apothem {}",
                    off.length(),
                    packed.sub_hex_r,
                    apothem
                );
            }
            for i in 0..sids.len() {
                for j in (i + 1)..sids.len() {
                    let d = (packed.offsets[&sids[i]] - packed.offsets[&sids[j]]).length();
                    assert!(
                        d >= packed.sub_hex_r * 1.98,
                        "count={count}: siblings {i} & {j} overlapped (dist={d:.2}, 2*r={:.2})",
                        packed.sub_hex_r * 2.0
                    );
                }
            }
        }

        // Preserves authored `sector_relative_positions` orientation when provided.
        let sids = [SectorId(1), SectorId(2), SectorId(3), SectorId(4)];
        let mut rel = HashMap::new();
        rel.insert(SectorId(1), GVec2::new(-100.0, 100.0)); // NW in universe (+Y up -> -Y screen)
        rel.insert(SectorId(2), GVec2::new(100.0, 100.0)); // NE
        rel.insert(SectorId(3), GVec2::new(-100.0, -100.0)); // SW
        rel.insert(SectorId(4), GVec2::new(100.0, -100.0)); // SE
        let authored = pack_cluster_sectors(&sids, &rel, 30.0);
        assert!(authored.offsets[&SectorId(1)].x < 0.0 && authored.offsets[&SectorId(1)].y < 0.0);
        assert!(authored.offsets[&SectorId(2)].x > 0.0 && authored.offsets[&SectorId(2)].y < 0.0);
        assert!(authored.offsets[&SectorId(3)].x < 0.0 && authored.offsets[&SectorId(3)].y > 0.0);
        assert!(authored.offsets[&SectorId(4)].x > 0.0 && authored.offsets[&SectorId(4)].y > 0.0);
    }

    #[test]
    fn fit_to_300_sector_mod_galaxy_avoids_overlap_and_handles_outliers_and_stacked_origins() {
        use map_domain::universe::{Cluster, Sector};

        let mut u = Universe::default();
        let cols = 20;
        let rows = 15;
        let spacing = 12.0_f32;
        let mut id = 1u32;
        for r in 0..rows {
            for c in 0..cols {
                let pos = GVec2::new(c as f32 * spacing, r as f32 * spacing);
                u.clusters.push(Cluster {
                    id: ClusterId(id),
                    name: format!("Cluster {id}"),
                    map_position: pos,
                    radius: 1.0,
                });
                u.sectors.push(Sector {
                    id: SectorId(id),
                    name: format!("Sector {id}"),
                    faction: None,
                    map_position: pos,
                    static_objects: vec![],
                    cluster_id: Some(ClusterId(id)),
                    index_in_cluster: 0,
                    cluster_sector_count: 1,
                });
                id += 1;
            }
        }
        assert_eq!(u.sectors.len(), 300);

        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        let mut mv = MapView::default();
        mv.fit_to(&u, rect);
        let layout = mv.cached_layout.as_ref().unwrap();
        let hex_r = compute_hex_r(mv.zoom, layout.nn_spacing_u);
        let nn_px = layout.nn_spacing_u * mv.zoom;
        assert!(
            2.0 * hex_r < nn_px,
            "300-sector galaxy hexes must not overlap: 2*hex_r={:.2} >= nn_px={:.2}",
            2.0 * hex_r,
            nn_px
        );
        // Very wide galaxy scales down below old 1.0/0.5 hard floors when needed.
        let small_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 140.0));
        let mut mv_small = MapView::default();
        mv_small.fit_to(&u, small_rect);
        assert!(
            mv_small.zoom < 1.0 && mv_small.min_zoom < 0.5,
            "expected dynamic zoom/min_zoom below legacy 1.0/0.5 floors, got zoom={} min_zoom={}",
            mv_small.zoom,
            mv_small.min_zoom
        );

        // Outlier-aware framing: adding a faraway mission island keeps core zoom high
        // while lowering `min_zoom` so the user can zoom out to inspect the outlier.
        let core_zoom = mv.zoom;
        u.clusters.push(Cluster {
            id: ClusterId(999),
            name: "Mission Island".into(),
            map_position: GVec2::new(5000.0, 5000.0),
            radius: 1.0,
        });
        u.sectors.push(Sector {
            id: SectorId(999),
            name: "Mission Island".into(),
            faction: None,
            map_position: GVec2::new(5000.0, 5000.0),
            static_objects: vec![],
            cluster_id: Some(ClusterId(999)),
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        let mut mv_out = MapView::default();
        mv_out.fit_to(&u, rect);
        assert!(
            (mv_out.zoom - core_zoom).abs() < core_zoom * 0.15,
            "single distant mission island should not shrink core framing: core={} got={}",
            core_zoom,
            mv_out.zoom
        );
        assert!(
            mv_out.min_zoom < mv_out.zoom * 0.25,
            "min_zoom should still allow zooming out to view the distant island"
        );

        // Deterministically nudges clusters stacked at identical (0, 0) coordinates.
        let mut stacked = Universe::default();
        for i in 1..=3u32 {
            stacked.clusters.push(Cluster {
                id: ClusterId(i),
                name: format!("Origin {i}"),
                map_position: GVec2::ZERO,
                radius: 1.0,
            });
            stacked.sectors.push(Sector {
                id: SectorId(i),
                name: format!("Origin {i}"),
                faction: None,
                map_position: GVec2::ZERO,
                static_objects: vec![],
                cluster_id: Some(ClusterId(i)),
                index_in_cluster: 0,
                cluster_sector_count: 1,
            });
        }
        let metrics = compute_galaxy_layout(&stacked);
        let p1 = metrics.cluster_positions[&ClusterId(1)];
        let p2 = metrics.cluster_positions[&ClusterId(2)];
        let p3 = metrics.cluster_positions[&ClusterId(3)];
        assert!((p1 - p2).length() > 1.0);
        assert!((p1 - p3).length() > 1.0);
        assert!((p2 - p3).length() > 1.0);
    }

    #[test]
    fn unit_hex_matches_cos_sin_within_tolerance() {
        for (i, v) in UNIT_HEX.iter().enumerate() {
            let a = std::f32::consts::FRAC_PI_3 * i as f32;
            let expected = Vec2::new(a.cos(), a.sin());
            assert!(
                (v.x - expected.x).abs() < 1e-5 && (v.y - expected.y).abs() < 1e-5,
                "UNIT_HEX[{i}] = {v:?}, expected {expected:?}"
            );
        }
        let center = Pos2::new(120.0, -45.0);
        let r = 24.0;
        let poly = hex_polygon(center, r);
        assert_eq!(poly.len(), 6);
        for (i, p) in poly.iter().enumerate() {
            let a = std::f32::consts::FRAC_PI_3 * i as f32;
            assert!((p.x - (center.x + r * a.cos())).abs() < 1e-4);
            assert!((p.y - (center.y + r * a.sin())).abs() < 1e-4);
        }
    }

    #[test]
    fn tactical_grid_mesh_caches_invalidates_and_caps_vertices() {
        let mut mv = MapView {
            pan: Vec2::new(12.5, -8.0),
            zoom: 4.0,
            ..Default::default()
        };
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));

        // First call builds mesh; second call with identical state returns same Arc (cache hit)
        let m1 = mv.ensure_tactical_grid_mesh(rect);
        assert!(!m1.is_empty());
        assert_eq!(m1.vertices.len() % 4, 0);
        assert_eq!(m1.indices.len() % 6, 0);
        for &idx in &m1.indices {
            assert!((idx as usize) < m1.vertices.len());
        }
        let m2 = mv.ensure_tactical_grid_mesh(rect);
        assert!(Arc::ptr_eq(&m1, &m2), "expected cached grid mesh Arc hit");

        // Changing pan invalidates cache
        mv.pan.x += 5.0;
        let m_pan = mv.ensure_tactical_grid_mesh(rect);
        assert!(!Arc::ptr_eq(&m1, &m_pan));

        // Changing zoom invalidates cache
        mv.zoom *= 1.5;
        let m_zoom = mv.ensure_tactical_grid_mesh(rect);
        assert!(!Arc::ptr_eq(&m_pan, &m_zoom));

        // Changing rect invalidates cache
        let rect2 = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 900.0));
        let m_rect = mv.ensure_tactical_grid_mesh(rect2);
        assert!(!Arc::ptr_eq(&m_zoom, &m_rect));

        // Extreme zoom-out and giant viewport stay strictly bounded by vertex cap
        let max_expected_verts = (MAX_GRID_INTERSECTIONS + 256) * 4;
        for (test_rect, test_zoom) in [
            (rect, 1e-6_f32),
            (rect, 0.0_f32),
            (
                Rect::from_min_size(Pos2::ZERO, Vec2::new(24_000.0, 16_000.0)),
                0.001_f32,
            ),
        ] {
            let mesh = build_tactical_grid_mesh(test_rect, Vec2::ZERO, test_zoom);
            assert!(
                !mesh.is_empty() && mesh.vertices.len() <= max_expected_verts,
                "zoom={test_zoom}, rect={test_rect:?}: vertices={} exceeded cap {max_expected_verts}",
                mesh.vertices.len()
            );
        }

        // Degenerate / non-finite rects produce an empty mesh safely
        assert!(
            build_tactical_grid_mesh(Rect::from_min_size(Pos2::ZERO, Vec2::ZERO), Vec2::ZERO, 4.0)
                .is_empty()
        );
    }

    #[test]
    fn reset_camera_fit_preserves_caches_while_invalidate_clears_them() {
        use map_domain::universe::{Cluster, Connection, Sector};

        let mut u = Universe::default();
        u.clusters.push(Cluster {
            id: ClusterId(1),
            name: "Hatikvah's Choice".into(),
            map_position: GVec2::new(0.0, 0.0),
            radius: 1.0,
        });
        for i in 0..2u32 {
            u.sectors.push(Sector {
                id: SectorId(10 + i),
                name: format!("Hatikvah's Choice {}", i + 1),
                faction: None,
                map_position: GVec2::new(0.0, 0.0),
                static_objects: vec![],
                cluster_id: Some(ClusterId(1)),
                index_in_cluster: i,
                cluster_sector_count: 2,
            });
        }
        u.connections.push(Connection {
            from: SectorId(10),
            to: SectorId(11),
            gate_type: GateType::Standard,
            active: true,
        });

        let mut mv = MapView::default();
        mv.ensure_route_cache(&u);
        mv.ensure_cluster_pack_cache(&u, 24.0);
        mv.ensure_badge_cache(&u, None, 7);
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let _ = mv.ensure_tactical_grid_mesh(rect);
        mv.fit_pending = false;

        // Verify cluster_names is cached inside GalaxyLayoutMetrics
        assert_eq!(
            mv.cached_layout
                .as_ref()
                .unwrap()
                .cluster_names
                .get(&ClusterId(1))
                .map(String::as_str),
            Some("Hatikvah's Choice")
        );

        // `reset_camera_fit` schedules fit WITHOUT blowing away any caches
        mv.reset_camera_fit();
        assert!(mv.fit_pending);
        assert!(mv.cached_layout.is_some());
        assert!(!mv.cached_routes.is_empty());
        assert!(!mv.cached_cluster_layouts.is_empty());
        assert_eq!(mv.badge_cache_gen, Some(7));
        assert!(mv.cached_grid_mesh.is_some());

        // `invalidate_universe_caches` schedules fit AND clears all caches
        mv.fit_pending = false;
        mv.invalidate_universe_caches();
        assert!(mv.fit_pending);
        assert!(mv.cached_layout.is_none());
        assert!(mv.cached_routes.is_empty());
        assert!(mv.cached_cluster_layouts.is_empty());
        assert!(mv.cluster_pack_cache_key.is_none());
        assert!(mv.badge_cache_gen.is_none());
        assert!(mv.cached_grid_mesh.is_none());
    }

    #[test]
    fn cluster_pack_cache_hits_on_same_hex_r_and_invalidates_on_change() {
        use map_domain::universe::{Cluster, Sector};

        let mut u = Universe::default();
        u.clusters.push(Cluster {
            id: ClusterId(1),
            name: "Grand Exchange".into(),
            map_position: GVec2::new(10.0, 20.0),
            radius: 1.0,
        });
        for i in 0..3u32 {
            u.sectors.push(Sector {
                id: SectorId(1 + i),
                name: format!("Grand Exchange {}", i + 1),
                faction: None,
                map_position: GVec2::new(10.0, 20.0),
                static_objects: vec![],
                cluster_id: Some(ClusterId(1)),
                index_in_cluster: i,
                cluster_sector_count: 3,
            });
        }

        let mut mv = MapView::default();
        // Initial populate rebuilds
        assert!(mv.ensure_cluster_pack_cache(&u, 24.0));
        assert!(mv.cached_cluster_layouts.contains_key(&ClusterId(1)));

        // Panning with the same `hex_r` hits the cache (no rebuild)
        mv.pan += Vec2::new(100.0, -50.0);
        assert!(!mv.ensure_cluster_pack_cache(&u, 24.0));

        // Changing `hex_r` (zooming) invalidates and rebuilds
        assert!(mv.ensure_cluster_pack_cache(&u, 36.0));
        assert!(!mv.ensure_cluster_pack_cache(&u, 36.0));

        // Changing layout revision invalidates and rebuilds
        u.route_revision += 1;
        assert!(mv.ensure_cluster_pack_cache(&u, 36.0));
    }

    #[test]
    fn badge_cache_excludes_vaults_from_player_ship_count_and_vaults_filter_renders() {
        use map_domain::filter::matched_sectors;
        use map_domain::universe::Sector;
        use map_domain::world::{VaultKind, VaultState};

        let mut u = Universe::default();
        u.faction_strings.insert("player".into(), FactionId(1));
        u.faction_strings.insert("ownerless".into(), FactionId(9));
        u.sectors.push(Sector {
            id: SectorId(1),
            name: "Closed Vault Sector".into(),
            faction: None,
            map_position: GVec2::new(0.0, 0.0),
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });
        u.sectors.push(Sector {
            id: SectorId(2),
            name: "Opened Vault Sector".into(),
            faction: None,
            map_position: GVec2::new(100.0, 0.0),
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });

        let mut w = World::new();
        // Even if a vault somehow had player faction, it must never count as a player ship.
        w.insert_entity(
            10,
            "landmarks_vault_01_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(1)),
            glam::Vec3::ZERO,
            SectorId(1),
            None,
            Some("VLT-001".into()),
        );
        w.vault_states.insert(
            10,
            VaultState {
                kind: VaultKind::DataVault,
                is_opened: false,
                has_unlocked_tag: false,
                known_to_player: true,
                remaining_pickups: 2,
                has_data_leak: true,
                blueprint_ids: Vec::new(),
            },
        );
        w.insert_entity(
            11,
            "landmarks_erlking_vault_01_macro".into(),
            LiveObjectKind::Vault,
            Some(FactionId(9)),
            glam::Vec3::ZERO,
            SectorId(2),
            None,
            Some("VLT-002".into()),
        );
        w.vault_states.insert(
            11,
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

        let mut mv = MapView::default();
        mv.ensure_badge_cache(&u, Some(&w), 1);
        assert_eq!(mv.cached_badges.get(&SectorId(1)), Some(&(1, 0)));

        let filter_map = matched_sectors(MapFilterMode::Vaults, &u, Some(&w));
        assert_eq!(
            sector_vault_counts(&w, filter_map.get(&SectorId(1)).unwrap()),
            (1, 0)
        );
        assert_eq!(
            sector_vault_counts(&w, filter_map.get(&SectorId(2)).unwrap()),
            (0, 1)
        );

        // Smoke-render the 2D map with MapFilterMode::Vaults active and verify no panic.
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let settings = AppSettings::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                mv.show(
                    ui,
                    &u,
                    Some(&w),
                    1,
                    None,
                    None,
                    MapFilterMode::Vaults,
                    Some(&filter_map),
                    None,
                    &settings,
                    Tr::for_lang(crate::i18n::UiLang::En),
                );
            });
        });
        out.textures_delta.clear();
    }
}

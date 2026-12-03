//! Real-time 3D tactical holotable renderer (`wgpu 29`).
//!
//! Renders into an offscreen 4× MSAA color + Reversed-Z `Depth32Float` render
//! target inside `CallbackTrait::prepare()` and composites the resolved texture
//! into `egui`'s render pass in `CallbackTrait::paint()`.
//!
//! Sub-passes:
//!   1. Procedural deep-space skybox (multi-layer starfield + subtle faction
//!      nebula mist + radial vignette).
//!   2. Analytic `fwidth`-antialiased XZ tactical ecliptic grid, exact-km
//!      concentric range rings, cardinal axes, and X4-inspired sector boundary hexagon.
//!   3. Instanced 3D volumetric resource-field halos & pulsing violet anomaly rings.
//!   4. Reversed-Z depth-tested instanced ecliptic foot anchors (above-plane
//!      crosshair/dot rings vs below-plane hollow tactical diamonds) +
//!      volumetric camera-facing elevation ribbon beams (solid + ticks above,
//!      precision-dashed below, calm amber-gold beam on selection).
//!   5. Sculpted lit 3D Jumpgate, Superhighway accelerator, and directional
//!      transit chevron meshes (Reversed-Z depth write + Fresnel rim shading).
//!   6. Reversed-Z depth-tested 3D event-horizon portal vortex discs and
//!      horizontal 3D approach-lane ribbons.

use crate::renderer::mesh::{
    LitMesh, LitVertex, jumpgate_mesh, superhighway_mesh, transit_chevron_mesh,
};
use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu;
use eframe::egui_wgpu::wgpu;
use glam::{Mat4, Vec3};

const MSAA_SAMPLES: u32 = 4;
const INITIAL_STEM_CAPACITY: usize = 2_048;
const INITIAL_FOOT_CAPACITY: usize = 2_048;
const INITIAL_HALO_CAPACITY: usize = 256;
const INITIAL_GATE_MESH_CAPACITY: usize = 128;
const INITIAL_PORTAL_CAPACITY: usize = 256;

/// Compute three clean, human-readable concentric radar ring radii (in world km)
/// tailored to `sector_radius` so both the GPU range rings and projected 2D
/// distance labels share exact round km values (e.g. `50 km`, `100 km`, `200 km`).
pub fn radar_ring_radii(sector_radius: f32) -> [f32; 3] {
    let sec_r = sector_radius.max(30.0);
    let target = sec_r * 1.10;
    let mag = 10.0_f32.powf(target.log10().floor());
    let m = target / mag;
    let mults = if m < 1.5 {
        [0.25, 0.5, 1.0]
    } else if m < 2.0 {
        [0.5, 1.0, 1.5]
    } else if m < 3.0 {
        [0.5, 1.0, 2.0]
    } else if m < 4.0 {
        [1.0, 2.0, 3.0]
    } else if m < 5.0 {
        [1.0, 2.0, 4.0]
    } else if m < 7.5 {
        [1.0, 2.5, 5.0]
    } else {
        [2.5, 5.0, 7.5]
    };
    [mults[0] * mag, mults[1] * mag, mults[2] * mag]
}

// ── Shared GPU uniform structs (16-byte aligned for WGSL) ──────────────────

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameUniforms {
    vp: [[f32; 4]; 4],
    eye: [f32; 4],           // xyz = camera eye, w = camera distance
    cam_right: [f32; 4],     // xyz = camera right, w = aspect
    cam_up: [f32; 4],        // xyz = camera up, w = tan(fov/2)
    cam_forward: [f32; 4],   // xyz = camera forward, w = time (secs)
    sector_center: [f32; 4], // xyz = content center, w = sector radius
    faction_tint: [f32; 4],  // rgb = sector faction linear/srgb tint, w = is_srgb (0 or 1)
    flags: [f32; 4],         // x = show_starfield, y = show_grid, z = has_selection, w = unused
    selected_pos: [f32; 4],  // xyz = selected world pos, w = ring radius
    ring_radii: [f32; 4],    // xyz = 3 concentric radar ring radii (km), w = unused
}

/// One instanced camera-facing volumetric elevation ribbon beam connecting an
/// elevated object at `top_pos` to its ecliptic anchor at `bot_pos` (`Y = 0`).
///
/// `style` encodes the visual hierarchy:
/// - `0.0`: minor (small/medium ships, wrecks, minor statics) — soft-glow hairline
/// - `1.0`: capital ships & anomalies — sleek medium-thin luminous beam
/// - `2.0`: stations & gates — structured luminous beam with elevation ruler ticks
/// - `3.0`: selected target — calm, crisp, slender amber-gold elevation beam
///
/// `elevation_km` carries the signed Y coordinate:
/// - `> 0.0`: above ecliptic — solid tapered beam (+ ruler ticks on major/selected)
/// - `< 0.0`: below ecliptic — crisp precision-dashed holographic beam with cool undertone
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct StemInstance {
    pub top_pos: [f32; 3],
    pub width: f32,
    pub bot_pos: [f32; 3],
    pub style: f32,
    pub color: [f32; 4],
    pub alpha_top: f32,
    pub alpha_bot: f32,
    pub elevation_km: f32,
    pub _pad: f32,
}

/// One instanced ecliptic foot anchor placed on the Y=0 plane directly beneath
/// (or above) an elevated object.
///
/// `style` encodes the anchor geometry:
/// - `0.0`: Above (`+Y`) minor (ships/wrecks) — glowing solid dot + soft thin halo ring
/// - `1.0`: Above (`+Y`) major (stations/gates) — luminous ring + solid dot + 4 cardinal ticks
/// - `2.0`: Above (`+Y`) selected — brighter incandescent major anchor + cardinal ticks
/// - `-1.0`: Below (`-Y`) minor — crisp hollow 45° tactical diamond + 4-segment dashed ring
/// - `-2.0`: Below (`-Y`) major — brighter hollow tactical diamond + crisp 4-segment dashed ring
/// - `-3.0`: Below (`-Y`) selected — luminous amber-gold hollow tactical diamond + segmented ring
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct FootInstance {
    pub pos: [f32; 3],   // (x, 0.0, z)
    pub radius: f32,     // world km radius
    pub color: [f32; 4], // RGBA
    pub style: f32,
    pub _pad: [f32; 3],
}

/// One instanced 3D ecliptic landmark aura:
/// - `kind == 0.0`: soft volumetric translucent mineral/gas resource field halo
/// - `kind == 1.0`: pulsing violet anomaly energy rings
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct HaloInstance {
    pub pos: [f32; 3],   // world center (x, y, z)
    pub radius: f32,     // world km radius
    pub color: [f32; 4], // RGB + base alpha
    pub kind: f32,       // 0.0 = resource field, 1.0 = pulsing anomaly
    pub phase: f32,      // per-instance phase offset
    pub _pad: [f32; 2],
}

/// One instanced sculpted 3D gate, superhighway, or transit chevron mesh
/// oriented with an explicit orthonormal 3D basis `(basis_x, basis_y, basis_z)`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GateMeshInstance {
    pub pos: [f32; 3],
    pub scale: f32,
    pub basis_x: [f32; 3],
    pub kind: f32, // 0.0 = jumpgate, 1.0 = superhighway, 2.0 = transit chevron
    pub basis_y: [f32; 3],
    pub highlight: f32, // 0.0 = normal, 0.5 = hovered, 1.0 = selected
    pub basis_z: [f32; 3],
    pub emissive_mul: f32, // 0.0 = dormant/inactive, 1.0 = normal active, > 1.0 = boosted
    pub tint: [f32; 4],    // RGB tint + A intensity
}

/// One instanced 3D gate event-horizon portal disc or horizontal approach-lane ribbon.
/// - `kind == 0.0`: swirling cobalt-cyan Jumpgate event-horizon vortex disc in gate XY plane
/// - `kind == 1.0`: pulsing emerald-teal Superhighway energy aperture in gate XY plane
/// - `kind == 2.0`: translucent 3D horizontal approach-lane ribbon extending outward from gate
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct PortalInstance {
    pub pos: [f32; 3],
    pub radius: f32,
    pub basis_x: [f32; 3],
    pub kind: f32,
    pub basis_y: [f32; 3],
    pub phase: f32,
    pub tint: [f32; 4],
    pub highlight: f32,
    pub _pad: [f32; 3],
}

/// Per-frame parameters passed from `SectorView3D` into the wgpu callback.
pub struct SceneParams {
    pub vp_rev_z: Mat4,
    pub eye: Vec3,
    pub distance: f32,
    pub cam_right: Vec3,
    pub cam_up: Vec3,
    pub cam_forward: Vec3,
    pub aspect: f32,
    pub time: f32,
    pub sector_center: Vec3,
    pub sector_radius: f32,
    pub faction_tint: [f32; 3],
    pub show_starfield: bool,
    pub show_grid: bool,
    pub selected_pos: Option<Vec3>,
    pub stems: Vec<StemInstance>,
    pub feet: Vec<FootInstance>,
    pub halos: Vec<HaloInstance>,
    pub jumpgate_instances: Vec<GateMeshInstance>,
    pub superhighway_instances: Vec<GateMeshInstance>,
    pub chevron_instances: Vec<GateMeshInstance>,
    pub portals: Vec<PortalInstance>,
    pub viewport_px: [u32; 2],
    /// Logical viewport height in points, used for scale-adaptive world-per-px sizing.
    pub view_height_px: f32,
}

pub struct SceneCallback {
    pub params: SceneParams,
}

// ── WGSL Shaders ───────────────────────────────────────────────────────────

const SKYBOX_SHADER: &str = r#"
struct FrameUniforms {
    vp: mat4x4<f32>,
    eye: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    cam_forward: vec4<f32>,
    sector_center: vec4<f32>,
    faction_tint: vec4<f32>,
    flags: vec4<f32>,
    selected_pos: vec4<f32>,
    ring_radii: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: FrameUniforms;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs(@builtin(vertex_index) idx: u32) -> VOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    let p = pos[idx];
    return VOut(vec4<f32>(p, 0.0, 1.0), p * 0.5 + vec2<f32>(0.5, 0.5));
}

fn hash31(p3: vec3<f32>) -> f32 {
    var p = fract(p3 * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
}

fn hash33(p3: vec3<f32>) -> vec3<f32> {
    var p = fract(p3 * vec3<f32>(0.1031, 0.1030, 0.0973));
    p += dot(p, p.yxz + 33.33);
    return fract((p.xxy + p.yxx) * p.zyx);
}

fn value_noise(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let w = f * f * (3.0 - 2.0 * f);
    let n000 = hash31(i + vec3<f32>(0.0, 0.0, 0.0));
    let n100 = hash31(i + vec3<f32>(1.0, 0.0, 0.0));
    let n010 = hash31(i + vec3<f32>(0.0, 1.0, 0.0));
    let n110 = hash31(i + vec3<f32>(1.0, 1.0, 0.0));
    let n001 = hash31(i + vec3<f32>(0.0, 0.0, 1.0));
    let n101 = hash31(i + vec3<f32>(1.0, 0.0, 1.0));
    let n011 = hash31(i + vec3<f32>(0.0, 1.0, 1.0));
    let n111 = hash31(i + vec3<f32>(1.0, 1.0, 1.0));
    let nx00 = mix(n000, n100, w.x);
    let nx10 = mix(n010, n110, w.x);
    let nx01 = mix(n001, n101, w.x);
    let nx11 = mix(n011, n111, w.x);
    let nxy0 = mix(nx00, nx10, w.y);
    let nxy1 = mix(nx01, nx11, w.y);
    return mix(nxy0, nxy1, w.z);
}

fn fbm(p: vec3<f32>) -> f32 {
    var acc = 0.0;
    var amp = 0.55;
    var freq = 1.0;
    for (var i = 0; i < 4; i++) {
        acc += amp * value_noise(p * freq);
        freq *= 2.05;
        amp *= 0.48;
    }
    return acc;
}

fn star_layer(dir: vec3<f32>, scale: f32, threshold: f32) -> vec3<f32> {
    let p = dir * scale;
    let cell = floor(p);
    let local = fract(p) - 0.5;
    let rnd = hash33(cell);
    if (rnd.x < threshold) {
        return vec3<f32>(0.0);
    }
    let jitter = (rnd - 0.5) * 0.65;
    let d = length(local - jitter);
    let core = smoothstep(0.16, 0.015, d);
    let mag = pow((rnd.x - threshold) / (1.0 - threshold), 1.4);
    // Subtle stellar temperature palette (blue-white, pure white, soft amber)
    let tint = mix(vec3<f32>(0.72, 0.86, 1.0), vec3<f32>(1.0, 0.92, 0.78), rnd.y);
    return tint * core * (0.28 + 0.72 * mag);
}

fn to_output_space(srgb: vec3<f32>, is_srgb: f32) -> vec3<f32> {
    if (is_srgb > 0.5) {
        return pow(max(srgb, vec3<f32>(0.0)), vec3<f32>(2.2));
    }
    return srgb;
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    // Reconstruct world ray from screen UV (uv.y = 0 bottom, 1 top in NDC)
    let ndc = v.uv * 2.0 - vec2<f32>(1.0, 1.0);
    let tan_half = u.cam_up.w;
    let aspect = u.cam_right.w;
    let ray = normalize(
        u.cam_forward.xyz
        + u.cam_right.xyz * (ndc.x * aspect * tan_half)
        + u.cam_up.xyz * (ndc.y * tan_half)
    );

    // Base deep obsidian-space gradient
    let elev = abs(ray.y);
    var col = mix(vec3<f32>(0.036, 0.052, 0.095), vec3<f32>(0.018, 0.026, 0.048), smoothstep(0.0, 0.85, elev));

    if (u.flags.x > 0.5) {
        // Atmospheric galactic band + faction-tinted nebula clouds
        let band = exp(-abs(ray.y + 0.14 * sin(ray.x * 2.2)) * 3.1);
        let n1 = fbm(ray * 3.0 + vec3<f32>(1.7, 0.3, -2.1));
        let n2 = fbm(ray * 6.2 - vec3<f32>(0.9, 2.4, 1.1));
        let nebula = smoothstep(0.36, 0.84, n1 * 0.70 + n2 * 0.30);
        let faction_col = mix(vec3<f32>(0.20, 0.52, 0.84), u.faction_tint.rgb, 0.58);
        col += faction_col * nebula * (0.095 + 0.115 * band);
        col += vec3<f32>(0.11, 0.19, 0.34) * band * n2 * 0.11;

        // Multi-layer procedural starfield
        col += star_layer(ray, 92.0, 0.952) * 0.88;
        col += star_layer(ray, 185.0, 0.968) * 0.58;
    }

    // Gentle radial vignette focusing attention on the tactical holotable
    let r2 = dot(ndc, ndc);
    let vig = 1.0 - smoothstep(0.45, 2.15, r2) * 0.38;
    col *= vig;

    return vec4<f32>(to_output_space(col, u.faction_tint.w), 1.0);
}
"#;

const GRID_SHADER: &str = r#"
struct FrameUniforms {
    vp: mat4x4<f32>,
    eye: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    cam_forward: vec4<f32>,
    sector_center: vec4<f32>,
    faction_tint: vec4<f32>,
    flags: vec4<f32>,
    selected_pos: vec4<f32>,
    ring_radii: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: FrameUniforms;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_xz: vec2<f32>,
}

@vertex
fn vs(@builtin(vertex_index) idx: u32) -> VOut {
    // Large quad on the Y=0 ecliptic plane centered on the sector
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    // Large quad on the Y=0 ecliptic plane encompassing sector, camera eye, and
    // selected target so the grid & selection ecliptic ring never vanish when
    // focusing an object far outside `sector_center`.
    let eye_reach = length(u.eye.xz - u.sector_center.xz) + u.eye.w * 4.0;
    let sel_reach = select(
        0.0,
        length(u.selected_pos.xz - u.sector_center.xz) + max(u.selected_pos.w, 10.0) * 4.0,
        u.flags.z > 0.5,
    );
    let extent = max(u.sector_center.w * 4.5, max(eye_reach, sel_reach));
    let xz = u.sector_center.xz + corners[idx] * extent;
    let world = vec4<f32>(xz.x, 0.0, xz.y, 1.0);
    return VOut(u.vp * world, xz);
}

fn grid_line(coord: vec2<f32>, step: f32, width_px: f32) -> f32 {
    let p = coord / step;
    let deriv = fwidth(p);
    let g = abs(fract(p - 0.5) - 0.5) / max(deriv, vec2<f32>(1e-5));
    let line = min(g.x, g.y);
    return 1.0 - smoothstep(width_px * 0.5, width_px * 0.5 + 1.0, line);
}

fn ring_line(dist: f32, radius: f32, width_px: f32) -> f32 {
    let d = abs(dist - radius);
    let fw = max(fwidth(dist), 1e-4);
    return 1.0 - smoothstep(width_px * 0.5 * fw, (width_px * 0.5 + 1.1) * fw, d);
}

// Flat-top hexagon signed distance (circumradius = r)
fn hex_sdf(p: vec2<f32>, r: f32) -> f32 {
    let k = vec3<f32>(-0.8660254, 0.5, 0.57735027);
    var q = abs(p);
    q -= 2.0 * min(dot(k.xy, q), 0.0) * k.xy;
    q -= vec2<f32>(clamp(q.x, -k.z * r, k.z * r), r);
    return length(q) * sign(q.y);
}

fn to_output_space(srgb: vec3<f32>, is_srgb: f32) -> vec3<f32> {
    if (is_srgb > 0.5) {
        return pow(max(srgb, vec3<f32>(0.0)), vec3<f32>(2.2));
    }
    return srgb;
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    let rel = v.world_xz - u.sector_center.xz;
    let dist = length(rel);
    let sec_r = max(u.sector_center.w, 40.0);

    // Porter-Duff premultiplied accumulator; un-premultiplied right before sRGB→linear output
    // so straight ALPHA_BLENDING never double-darkens translucent grid lines.
    var pm_rgb = vec3<f32>(0.0);
    var alpha = 0.0;

    if (u.flags.y > 0.5) {
        // Adaptive two-octave grid based on camera distance
        let log_d = log2(max(u.eye.w, 12.0) / 14.0);
        let octave = floor(log_d);
        let blend = fract(log_d);
        let step_a = pow(2.0, octave) * 10.0;
        let step_b = step_a * 2.0;

        let minor_a = grid_line(rel, step_a, 0.9) * (1.0 - blend);
        let major_a = grid_line(rel, step_a * 4.0, 1.25) * (1.0 - blend * 0.45);
        let major_b = grid_line(rel, step_b * 4.0, 1.25) * blend;

        // Smooth radial envelope around sector & camera
        let hex_r = sec_r * 1.18;
        let radial_fade = 1.0 - smoothstep(hex_r * 0.85, hex_r * 2.1, dist);
        let cam_dist = length(v.world_xz - u.eye.xz);
        let horizon_fade = 1.0 - smoothstep(u.eye.w * 2.2, u.eye.w * 5.2, cam_dist);
        let env = radial_fade * horizon_fade;

        let minor_col = vec3<f32>(0.24, 0.36, 0.56);
        let major_col = vec3<f32>(0.34, 0.52, 0.78);

        let minor_a_val = minor_a * 0.17 * env;
        if (minor_a_val > 0.001) {
            pm_rgb = minor_col * minor_a_val + pm_rgb * (1.0 - minor_a_val);
            alpha = minor_a_val + alpha * (1.0 - minor_a_val);
        }
        let major_a_val = max(major_a, major_b) * 0.30 * env;
        if (major_a_val > 0.001) {
            pm_rgb = major_col * major_a_val + pm_rgb * (1.0 - major_a_val);
            alpha = major_a_val + alpha * (1.0 - major_a_val);
        }

        // Subtle cardinal crosshairs (+Z North highlighted in tactical cyan)
        let fw_x = max(fwidth(rel.x), 1e-4);
        let fw_z = max(fwidth(rel.y), 1e-4);
        let axis_ns = (1.0 - smoothstep(0.6 * fw_x, 1.7 * fw_x, abs(rel.x))) * env;
        let axis_ew = (1.0 - smoothstep(0.6 * fw_z, 1.7 * fw_z, abs(rel.y))) * env;
        let north_boost = select(0.24, 0.52, rel.y > 0.0);
        let axis_ns_col = select(vec3<f32>(0.36, 0.50, 0.72), vec3<f32>(0.22, 0.74, 0.97), rel.y > 0.0);
        let ns_a = axis_ns * north_boost;
        if (ns_a > 0.001) {
            pm_rgb = axis_ns_col * ns_a + pm_rgb * (1.0 - ns_a);
            alpha = ns_a + alpha * (1.0 - ns_a);
        }
        let ew_a = axis_ew * 0.24;
        if (ew_a > 0.001) {
            let ew_col = vec3<f32>(0.36, 0.50, 0.72);
            pm_rgb = ew_col * ew_a + pm_rgb * (1.0 - ew_a);
            alpha = ew_a + alpha * (1.0 - ew_a);
        }

        // Concentric exact-km radar range rings (matched to 2D projected distance labels)
        let r1 = ring_line(dist, u.ring_radii.x, 1.0);
        let r2 = ring_line(dist, u.ring_radii.y, 1.1);
        let r3 = ring_line(dist, u.ring_radii.z, 1.2);
        let rings_a = max(r1 * 0.26, max(r2 * 0.34, r3 * 0.44)) * horizon_fade;
        if (rings_a > 0.001) {
            let ring_col = vec3<f32>(0.26, 0.74, 0.96);
            pm_rgb = ring_col * rings_a + pm_rgb * (1.0 - rings_a);
            alpha = rings_a + alpha * (1.0 - rings_a);
        }

        // X4-inspired Sector Boundary Hexagon with subtle faction edge
        let hs = hex_sdf(rel, hex_r);
        let h_fw = max(fwidth(hs), 1e-4);
        let hex_edge = (1.0 - smoothstep(0.9 * h_fw, 2.3 * h_fw, abs(hs))) * horizon_fade;
        let hex_glow = exp(-abs(hs) / (sec_r * 0.024)) * 0.075 * horizon_fade;
        let hex_a = clamp(hex_edge * 0.72 + hex_glow, 0.0, 0.80);
        if (hex_a > 0.001) {
            let hex_tint = mix(vec3<f32>(0.22, 0.74, 0.97), u.faction_tint.rgb, 0.48);
            pm_rgb = hex_tint * hex_a + pm_rgb * (1.0 - hex_a);
            alpha = hex_a + alpha * (1.0 - hex_a);
        }
    }

    // Selected-entity crisp single hairline ecliptic circle
    if (u.flags.z > 0.5) {
        let sel_rel = v.world_xz - u.selected_pos.xz;
        let sel_dist = length(sel_rel);
        let base_r = max(u.selected_pos.w, 2.0);
        let sr = ring_line(sel_dist, base_r * 0.85, 1.35);
        let sel_a = sr * 0.82;
        if (sel_a > 0.001) {
            let sel_col = vec3<f32>(0.984, 0.749, 0.141); // theme::SELECTION amber-gold
            pm_rgb = sel_col * sel_a + pm_rgb * (1.0 - sel_a);
            alpha = sel_a + alpha * (1.0 - sel_a);
        }
    }

    if (alpha < 0.004) {
        discard;
    }
    let straight_rgb = pm_rgb / max(alpha, 1e-4);
    return vec4<f32>(to_output_space(straight_rgb, u.faction_tint.w), clamp(alpha, 0.0, 0.95));
}
"#;

const HALO_SHADER: &str = r#"
struct FrameUniforms {
    vp: mat4x4<f32>,
    eye: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    cam_forward: vec4<f32>,
    sector_center: vec4<f32>,
    faction_tint: vec4<f32>,
    flags: vec4<f32>,
    selected_pos: vec4<f32>,
    ring_radii: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: FrameUniforms;

struct InstIn {
    @location(0) inst_pos: vec3<f32>,
    @location(1) inst_radius: f32,
    @location(2) inst_col: vec4<f32>,
    @location(3) inst_kind: f32,
    @location(4) inst_phase: f32,
}

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) col: vec4<f32>,
    @location(2) kind: f32,
    @location(3) phase: f32,
}

fn to_output_space(srgb: vec3<f32>, is_srgb: f32) -> vec3<f32> {
    if (is_srgb > 0.5) {
        return pow(max(srgb, vec3<f32>(0.0)), vec3<f32>(2.2));
    }
    return srgb;
}

@vertex
fn vs(@builtin(vertex_index) vid: u32, inst: InstIn) -> VOut {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    let q = quad[vid];
    let world = vec3<f32>(
        inst.inst_pos.x + q.x * inst.inst_radius,
        inst.inst_pos.y + 0.03,
        inst.inst_pos.z + q.y * inst.inst_radius,
    );
    return VOut(u.vp * vec4<f32>(world, 1.0), q, inst.inst_col, inst.inst_kind, inst.inst_phase);
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    let r = length(v.local);
    if (r > 1.0) {
        discard;
    }
    let ang = atan2(v.local.y, v.local.x);
    let time = u.cam_forward.w;

    if (v.kind < 0.5) {
        // Volumetric resource-field aura disc on the ecliptic plane
        let wisp = 0.09 * sin(ang * 3.0 + v.phase + time * 0.18)
                 + 0.06 * cos(ang * 5.0 - v.phase * 1.4 - time * 0.12);
        let rw = clamp(r + wisp * smoothstep(0.15, 0.85, r), 0.0, 1.05);
        // Soft radial mist body + bright inner nebula core + subtle wispy perimeter ring
        let mist = pow(smoothstep(1.0, 0.08, rw), 1.45) * 0.58;
        let core = exp(-r * r * 6.5) * 0.42;
        let rim = smoothstep(0.95, 0.86, rw) * smoothstep(0.70, 0.84, rw) * 0.34;
        // Subtle radial speckle modulation (faded near center to avoid pinch)
        let grain = 0.88 + 0.12 * sin(r * 18.0 - v.phase + cos(ang * 4.0) * 1.5 * smoothstep(0.0, 0.28, r));
        let a = clamp((mist + core + rim) * grain, 0.0, 1.0) * v.col.a;
        if (a < 0.006) {
            discard;
        }
        let col = mix(v.col.rgb, vec3<f32>(1.0, 0.98, 0.94), core * 0.35);
        return vec4<f32>(to_output_space(col, u.faction_tint.w), a);
    } else {
        // Pulsing violet anomaly rings: dual expanding ripples + steady inner energy ring
        let t1 = fract(time * 0.36 + v.phase);
        let t2 = fract(time * 0.36 + v.phase + 0.5);
        let r_wave1 = 0.20 + t1 * 0.78;
        let r_wave2 = 0.20 + t2 * 0.78;
        let fw = max(fwidth(r), 0.008);

        let w1 = (1.0 - smoothstep(fw * 0.8, fw * 2.6 + 0.025, abs(r - r_wave1))) * (1.0 - t1);
        let w2 = (1.0 - smoothstep(fw * 0.8, fw * 2.6 + 0.025, abs(r - r_wave2))) * (1.0 - t2);

        // Steady inner vortex ring with subtle angular shimmer
        let shimmer = 0.80 + 0.20 * sin(ang * 4.0 - time * 2.6 + v.phase * 6.283);
        let inner_ring = (1.0 - smoothstep(fw * 0.9, fw * 2.5 + 0.022, abs(r - 0.30))) * shimmer;
        let glow = exp(-r * r * 7.0) * 0.32;

        let intensity = clamp(w1 * 0.88 + w2 * 0.88 + inner_ring * 0.92 + glow, 0.0, 1.0);
        let a = intensity * v.col.a;
        if (a < 0.008) {
            discard;
        }
        let col = mix(v.col.rgb, vec3<f32>(0.90, 0.82, 1.0), inner_ring * 0.38);
        return vec4<f32>(to_output_space(col, u.faction_tint.w), a);
    }
}
"#;

const STEM_SHADER: &str = r#"
struct FrameUniforms {
    vp: mat4x4<f32>,
    eye: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    cam_forward: vec4<f32>,
    sector_center: vec4<f32>,
    faction_tint: vec4<f32>,
    flags: vec4<f32>,
    selected_pos: vec4<f32>,
    ring_radii: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: FrameUniforms;

struct InstIn {
    @location(0) top_pos: vec3<f32>,
    @location(1) width: f32,
    @location(2) bot_pos: vec3<f32>,
    @location(3) style: f32,
    @location(4) col: vec4<f32>,
    @location(5) alpha_top: f32,
    @location(6) alpha_bot: f32,
    @location(7) elevation_km: f32,
}

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) col: vec4<f32>,
    @location(2) params: vec4<f32>,
}

fn to_output_space(srgb: vec3<f32>, is_srgb: f32) -> vec3<f32> {
    if (is_srgb > 0.5) {
        return pow(max(srgb, vec3<f32>(0.0)), vec3<f32>(2.2));
    }
    return srgb;
}

@vertex
fn vs(@builtin(vertex_index) vid: u32, inst: InstIn) -> VOut {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, 0.0),
        vec2<f32>( 1.0, 0.0),
        vec2<f32>( 1.0, 1.0),
        vec2<f32>(-1.0, 0.0),
        vec2<f32>( 1.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    let q = quad[vid];
    let center_pos = mix(inst.bot_pos, inst.top_pos, q.y);
    let to_eye = u.eye.xyz - center_pos;
    let to_eye_len2 = dot(to_eye, to_eye);
    let view_dir = select(
        vec3<f32>(0.0, 0.0, 1.0),
        to_eye * inverseSqrt(max(to_eye_len2, 1e-6)),
        to_eye_len2 > 1e-6,
    );
    let raw_side = cross(vec3<f32>(0.0, 1.0, 0.0), view_dir);
    let side_len2 = dot(raw_side, raw_side);
    let fallback_right = normalize(u.cam_right.xyz);
    let side = select(
        fallback_right,
        raw_side * inverseSqrt(max(side_len2, 1e-6)),
        side_len2 > 1e-4,
    );
    let world = center_pos + side * (q.x * inst.width);
    return VOut(
        u.vp * vec4<f32>(world, 1.0),
        q,
        inst.col,
        vec4<f32>(inst.style, inst.alpha_top, inst.alpha_bot, inst.elevation_km),
    );
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    let elev_signed = v.params.w;
    let elev_abs = max(abs(elev_signed), 0.001);
    let t = v.uv.y;
    let world_h = t * elev_abs;
    let fw_h = max(fwidth(world_h), 0.06);

    let u_raw = v.uv.x;
    let style = v.params.x;
    let alpha_top = v.params.y;
    let alpha_bot = v.params.z;
    let is_below = elev_signed < 0.0;
    let is_sel = style > 2.5;
    let is_major = style > 1.5;

    // Above-ecliptic beams taper smoothly toward the ecliptic plane; below-ecliptic dashes stay crisp.
    let taper = select(mix(0.70, 1.04, t), 0.94, is_below);
    let u_t = u_raw / taper;

    // Anti-aliased Gaussian luminous core + restrained outer aura + crisp technical filament
    let core = exp(-u_t * u_t * 10.5);
    let aura = exp(-u_t * u_t * 3.6) * select(0.20, 0.12, is_sel);
    let filament = exp(-u_t * u_t * 30.0);
    let edge_fade = 1.0 - smoothstep(0.80, 1.0, abs(u_raw));

    // Precision world-space altitude tick-marks on above-ecliptic stations, gates & selected targets.
    // Scales dynamically by powers of 10 above 50 km so tall stems in huge modded sectors stay crisp.
    let base_step = select(select(10.0, 20.0, elev_abs > 90.0), 50.0, elev_abs > 220.0);
    let pow10 = pow(10.0, floor(log2(max(elev_abs, 10.0)) / 3.321928));
    let scaled_step = select(
        pow10 * 0.2,
        select(pow10 * 0.5, pow10, elev_abs > pow10 * 5.0),
        elev_abs > pow10 * 2.0,
    );
    let tick_step = select(base_step, max(50.0, scaled_step), elev_abs > 500.0);
    let tick_phase = abs(fract(world_h / tick_step + 0.5) - 0.5) * tick_step;
    let tick_v = 1.0 - smoothstep(fw_h * 0.55, fw_h * 1.65 + 0.22, tick_phase);
    let tick_u = 1.0 - smoothstep(0.66, 0.94, abs(u_raw));
    let in_tick_span = step(tick_step * 0.35, world_h) * step(world_h, elev_abs - tick_step * 0.25);
    let tick_strength = select(
        0.0,
        select(0.58, 0.64, is_sel),
        !is_below && is_major && elev_abs >= 6.0,
    );
    let tick = tick_v * tick_u * in_tick_span * tick_strength;

    // Crisp evenly spaced world-space holographic dashes for objects BELOW the ecliptic plane
    let base_period = max(u.eye.w * 0.036, 1.8);
    let dash_period = min(base_period, max(elev_abs * 0.42, 0.55));
    let dash_cell = fract(world_h / dash_period + 0.22);
    let fw_d = clamp(fw_h / dash_period, 0.015, 0.20);
    let dash_on = smoothstep(0.14 - fw_d, 0.14 + fw_d, dash_cell)
                * (1.0 - smoothstep(0.74 - fw_d, 0.74 + fw_d, dash_cell));
    let dash_mask = select(1.0, dash_on, is_below);

    // Subtle base seating where above-ecliptic beams meet their ecliptic foot anchor
    let base_flare = select(exp(-t * 16.0) * 0.11, 0.0, is_below);

    let beam_profile = (core + aura) * edge_fade;
    let total_shape = clamp(beam_profile + tick * (1.0 - core * 0.45), 0.0, 1.0);
    let v_alpha = mix(alpha_bot, alpha_top, pow(t, 0.80)) + base_flare * alpha_bot;
    let top_soft = smoothstep(1.0, 0.94, t);
    let alpha = clamp(total_shape * v_alpha * dash_mask * top_soft, 0.0, 0.95);
    if (alpha < 0.008) {
        discard;
    }

    // Subtle cool violet-cyan undertone on below-ecliptic dashes for 1ms +/- plane recognition
    let below_cool = vec3<f32>(0.44, 0.56, 0.98);
    let core_rgb = select(
        v.col.rgb,
        mix(v.col.rgb, below_cool, select(0.28, 0.14, is_sel)),
        is_below,
    );
    let aura_rgb = select(
        v.col.rgb,
        mix(v.col.rgb, below_cool, select(0.55, 0.30, is_sel)),
        is_below,
    );
    let hot_white = select(vec3<f32>(0.94, 0.98, 1.0), vec3<f32>(1.0, 0.97, 0.85), is_sel);
    var rgb = mix(aura_rgb, core_rgb, clamp(core * 1.15, 0.0, 1.0));
    let fil_mix = clamp(filament * select(0.42, 0.48, is_sel), 0.0, 0.72);
    rgb = mix(rgb, hot_white, fil_mix);
    rgb = mix(rgb, hot_white, tick * 0.40);

    return vec4<f32>(to_output_space(rgb, u.faction_tint.w), alpha);
}
"#;

const FOOT_SHADER: &str = r#"
struct FrameUniforms {
    vp: mat4x4<f32>,
    eye: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    cam_forward: vec4<f32>,
    sector_center: vec4<f32>,
    faction_tint: vec4<f32>,
    flags: vec4<f32>,
    selected_pos: vec4<f32>,
    ring_radii: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: FrameUniforms;

struct InstIn {
    @location(0) inst_pos: vec3<f32>,
    @location(1) inst_radius: f32,
    @location(2) inst_col: vec4<f32>,
    @location(3) inst_style: f32,
}

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) col: vec4<f32>,
    @location(2) style: f32,
}

fn to_output_space(srgb: vec3<f32>, is_srgb: f32) -> vec3<f32> {
    if (is_srgb > 0.5) {
        return pow(max(srgb, vec3<f32>(0.0)), vec3<f32>(2.2));
    }
    return srgb;
}

@vertex
fn vs(@builtin(vertex_index) vid: u32, inst: InstIn) -> VOut {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    let q = quad[vid];
    let world = vec3<f32>(
        inst.inst_pos.x + q.x * inst.inst_radius,
        inst.inst_pos.y + 0.02,
        inst.inst_pos.z + q.y * inst.inst_radius,
    );
    return VOut(u.vp * vec4<f32>(world, 1.0), q, inst.inst_col, inst.inst_style);
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    let p = v.local;
    let ap = abs(p);
    let r = length(p);
    let d_l1 = ap.x + ap.y;

    // Screen-space derivatives computed in uniform control flow
    let fw_r = max(fwidth(r), 0.018);
    let fw_l1 = max(fwidth(d_l1), 0.022);
    let fw_x = max(fwidth(ap.x), 0.018);
    let fw_y = max(fwidth(ap.y), 0.018);

    if (r > 1.0) {
        discard;
    }

    var intensity = 0.0;
    var rgb = v.col.rgb;

    if (v.style < -0.5) {
        // BELOW ecliptic (-Y): crisp hollow 45-degree tactical diamond + 4-segment dashed ring (no center dot)
        let is_major = v.style < -1.5;
        let is_sel = v.style < -2.5;
        let diam_d = abs(d_l1 - 0.56);
        let diam_line = 1.0 - smoothstep(0.068, 0.068 + fw_l1 * 1.4, diam_d);
        let diam_glow = exp(-diam_d * diam_d * 34.0) * 0.30;

        let ang = atan2(p.y, p.x);
        let seg_mask = smoothstep(0.06, 0.26, -cos(ang * 4.0));
        let dash_ring_d = abs(r - 0.85);
        let dash_ring = (1.0 - smoothstep(0.052, 0.052 + fw_r * 1.4, dash_ring_d)) * seg_mask;

        let ring_w = select(0.55, 0.84, is_major);
        intensity = clamp(diam_line * 0.96 + diam_glow + dash_ring * ring_w, 0.0, 1.0);

        let below_tint = vec3<f32>(0.46, 0.58, 0.98);
        let base_rgb = mix(v.col.rgb, below_tint, select(0.32, 0.14, is_sel));
        let hot_col = select(vec3<f32>(0.88, 0.94, 1.0), vec3<f32>(1.0, 0.96, 0.84), is_sel);
        rgb = mix(base_rgb, hot_col, diam_line * select(0.28, 0.44, is_sel));
    } else if (v.style >= 0.5) {
        // ABOVE ecliptic (+Y) Major (Station / Gate / Selected):
        // luminous outer ring + crisp glowing solid center dot + 4 cardinal micro-crosshair ticks
        let is_sel = v.style > 1.5;
        let ring_d = abs(r - 0.64);
        let outer_ring = 1.0 - smoothstep(0.055, 0.055 + fw_r * 1.4, ring_d);
        let ring_glow = exp(-ring_d * ring_d * 42.0) * 0.34;

        let center_dot = 1.0 - smoothstep(0.21, 0.21 + fw_r * 1.3, r);
        let center_hot = exp(-r * r * 34.0);

        let tick_x = (1.0 - smoothstep(0.044, 0.044 + fw_y * 1.3, ap.y))
            * smoothstep(0.67, 0.73, ap.x)
            * (1.0 - smoothstep(0.92, 0.98, ap.x));
        let tick_z = (1.0 - smoothstep(0.044, 0.044 + fw_x * 1.3, ap.x))
            * smoothstep(0.67, 0.73, ap.y)
            * (1.0 - smoothstep(0.92, 0.98, ap.y));
        let ticks = max(tick_x, tick_z);

        intensity = clamp(
            center_dot * 0.96 + outer_ring * 0.86 + ring_glow + ticks * 0.90,
            0.0,
            1.0,
        );
        let hot_col = select(vec3<f32>(0.94, 0.98, 1.0), vec3<f32>(1.0, 0.97, 0.84), is_sel);
        rgb = mix(v.col.rgb, hot_col, clamp(center_hot * 0.58 + ticks * 0.22, 0.0, 0.78));
    } else {
        // ABOVE ecliptic (+Y) Minor (Ship / Wreck): clean glowing solid dot + soft thin halo ring
        let center_dot = 1.0 - smoothstep(0.25, 0.25 + fw_r * 1.4, r);
        let center_hot = exp(-r * r * 24.0);
        let ring_d = abs(r - 0.72);
        let halo_ring = (1.0 - smoothstep(0.048, 0.048 + fw_r * 1.5, ring_d)) * 0.60;
        let soft_glow = exp(-r * r * 4.6) * 0.24;

        intensity = clamp(center_dot * 0.92 + halo_ring + soft_glow, 0.0, 1.0);
        rgb = mix(v.col.rgb, vec3<f32>(0.92, 0.97, 1.0), center_hot * 0.42);
    }

    let a = intensity * v.col.a;
    if (a < 0.015) {
        discard;
    }
    return vec4<f32>(to_output_space(rgb, u.faction_tint.w), a);
}
"#;

const GATE_MESH_SHADER: &str = r#"
struct FrameUniforms {
    vp: mat4x4<f32>,
    eye: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    cam_forward: vec4<f32>,
    sector_center: vec4<f32>,
    faction_tint: vec4<f32>,
    flags: vec4<f32>,
    selected_pos: vec4<f32>,
    ring_radii: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: FrameUniforms;

struct VertIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) col: vec4<f32>,
}

struct InstIn {
    @location(3) inst_pos: vec3<f32>,
    @location(4) inst_scale: f32,
    @location(5) basis_x: vec3<f32>,
    @location(6) inst_kind: f32,
    @location(7) basis_y: vec3<f32>,
    @location(8) highlight: f32,
    @location(9) basis_z: vec3<f32>,
    @location(10) emissive_mul: f32,
    @location(11) inst_tint: vec4<f32>,
}

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) col: vec4<f32>,
    @location(3) tint: vec4<f32>,
    @location(4) params: vec4<f32>, // x = kind, y = highlight, z = emissive_mul
}

fn to_output_space(srgb: vec3<f32>, is_srgb: f32) -> vec3<f32> {
    if (is_srgb > 0.5) {
        return pow(max(srgb, vec3<f32>(0.0)), vec3<f32>(2.2));
    }
    return srgb;
}

@vertex
fn vs(v: VertIn, inst: InstIn) -> VOut {
    let local_world = inst.basis_x * v.pos.x + inst.basis_y * v.pos.y + inst.basis_z * v.pos.z;
    let world_pos = inst.inst_pos + local_world * inst.inst_scale;
    let world_n = normalize(
        inst.basis_x * v.normal.x + inst.basis_y * v.normal.y + inst.basis_z * v.normal.z
    );
    return VOut(
        u.vp * vec4<f32>(world_pos, 1.0),
        world_pos,
        world_n,
        v.col,
        inst.inst_tint,
        vec4<f32>(inst.inst_kind, inst.highlight, inst.emissive_mul, 0.0),
    );
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    let N = normalize(v.world_normal);
    let to_eye = u.eye.xyz - v.world_pos;
    let V = normalize(to_eye);

    let kind = v.params.x;
    let highlight = v.params.y;
    let is_dormant = v.params.z < 0.05;
    let emissive_mul = select(max(v.params.z, 0.25), 0.0, is_dormant);
    let is_chevron = kind > 1.5;
    let is_selected = highlight > 0.75;

    // Precision architectural lighting rig (brushed steel-titanium with clean separation from deep space)
    let L_key = normalize(vec3<f32>(0.46, 0.78, 0.42));
    let L_fill = normalize(vec3<f32>(-0.64, -0.24, -0.73));
    let ndl_key = max(dot(N, L_key), 0.0);
    let ndl_fill = max(dot(N, L_fill), 0.0);
    let ndl_cam = max(dot(N, V), 0.0);

    let H = normalize(L_key + V);
    let spec_sharp = pow(max(dot(N, H), 0.0), 32.0) * 0.56;
    let spec_broad = pow(max(dot(N, H), 0.0), 8.0) * 0.16;
    let spec = spec_sharp + spec_broad;
    let fresnel_base = 1.0 - clamp(abs(dot(N, V)), 0.0, 1.0);
    let fresnel = pow(fresnel_base, 2.4);
    let fresnel_grazing = pow(fresnel_base, 2.9);

    let hemi = mix(vec3<f32>(0.22, 0.27, 0.36), vec3<f32>(0.44, 0.53, 0.66), N.y * 0.5 + 0.5);
    let key_col = vec3<f32>(0.97, 0.99, 1.0) * 0.96;
    let fill_col = vec3<f32>(0.38, 0.54, 0.78) * 0.42;
    let cam_fill = vec3<f32>(0.34, 0.44, 0.58) * (0.24 * ndl_cam);

    let emissive = clamp(1.0 - v.col.a, 0.0, 1.0);

    var rgb = vec3<f32>(0.0);
    if (is_chevron) {
        // Sculpted 3D transit chevron prism: crisp brushed metallic-enamel finish in gate tint
        let facet_shade = 0.66 + 0.42 * ndl_key + 0.18 * ndl_fill + 0.14 * ndl_cam;
        let luma = dot(v.col.rgb, vec3<f32>(0.30, 0.59, 0.11));
        let enamel_hi = mix(v.tint.rgb, vec3<f32>(0.92, 0.97, 1.0), 0.28);
        let base_chev = mix(v.tint.rgb * 0.58, enamel_hi, clamp(luma * 1.12, 0.28, 1.0));
        let edge_lift = mix(v.tint.rgb, vec3<f32>(0.95, 0.98, 1.0), 0.48);
        rgb = base_chev * facet_shade * (0.94 + 0.24 * emissive) * emissive_mul
            + edge_lift * (spec_sharp * 0.52 + fresnel * (0.28 + 0.22 * highlight));
    } else if (is_dormant) {
        // Dormant / inactive gate: unpowered dark-slate steel ring with darkened graphite emitter groove
        let luma = dot(v.col.rgb, vec3<f32>(0.30, 0.59, 0.11));
        let slate_base = vec3<f32>(luma * 0.66, luma * 0.73, luma * 0.84);
        let groove_col = vec3<f32>(0.13, 0.16, 0.22);
        let albedo = mix(slate_base, groove_col, emissive);
        let lit_hull = albedo * (hemi * 0.76 + key_col * ndl_key * 0.68 + fill_col * ndl_fill * 0.55 + cam_fill * 0.70)
            + vec3<f32>(0.62, 0.70, 0.82) * (spec_sharp * 0.34 + spec_broad * 0.20) * (1.0 - emissive * 0.6);
        let rim_col = mix(vec3<f32>(0.42, 0.50, 0.64), v.tint.rgb, select(0.18, 0.92, highlight > 0.25));
        let rim_f = select(fresnel, fresnel_grazing, is_selected);
        let rim_strength = select(0.24 + 0.30 * highlight, 0.62, is_selected);
        rgb = lit_hull + rim_col * rim_f * rim_strength;
    } else {
        // Brushed metallic steel-titanium hull + crisp recessed emitter collar (serious architectural finish).
        // When selected, preserve the dark brushed metallic hull (minimal tint wash) and concentrate the
        // amber-gold signal on a crisp grazing rim highlight + recessed emitter collar accent.
        let hull_tint_mix = select(select(0.08, 0.12, highlight > 0.25), 0.04, is_selected);
        let albedo = mix(v.col.rgb, v.tint.rgb, hull_tint_mix);
        let spec_tint_mix = select(0.24, 0.10, is_selected);
        let shaded_hull = albedo * (hemi + key_col * ndl_key + fill_col * ndl_fill + cam_fill)
            + mix(vec3<f32>(0.84, 0.91, 0.98), v.tint.rgb, spec_tint_mix) * spec;

        // Crisp recessed inner emitter collar shifts cleanly into instance tint on select/hover
        let accent_col = mix(v.col.rgb, v.tint.rgb, select(0.55, 0.90, highlight > 0.25));
        let accent_lit = accent_col * (0.94 + 0.26 * ndl_key + 0.24 * spec_sharp) * emissive_mul;

        // Crisp grazing edge-rim definition separating geometry cleanly from deep space
        let rim_col = mix(vec3<f32>(0.68, 0.80, 0.94), v.tint.rgb, select(0.48, 0.92, highlight > 0.25));
        let rim_f = select(fresnel, fresnel_grazing, is_selected);
        let rim_strength = select(0.34 + 0.26 * highlight, 0.66, is_selected);
        let rim_glow = rim_col * rim_f * rim_strength;

        rgb = mix(shaded_hull, accent_lit, emissive) + rim_glow * (1.0 - emissive * 0.45);
    }

    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.08));
    return vec4<f32>(to_output_space(rgb, u.faction_tint.w), 1.0);
}
"#;

const PORTAL_VORTEX_SHADER: &str = r#"
struct FrameUniforms {
    vp: mat4x4<f32>,
    eye: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    cam_forward: vec4<f32>,
    sector_center: vec4<f32>,
    faction_tint: vec4<f32>,
    flags: vec4<f32>,
    selected_pos: vec4<f32>,
    ring_radii: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: FrameUniforms;

struct InstIn {
    @location(0) inst_pos: vec3<f32>,
    @location(1) inst_radius: f32,
    @location(2) basis_x: vec3<f32>,
    @location(3) inst_kind: f32,
    @location(4) basis_y: vec3<f32>,
    @location(5) phase: f32,
    @location(6) inst_tint: vec4<f32>,
    @location(7) highlight: f32,
}

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) tint: vec4<f32>,
    @location(2) params: vec4<f32>, // x = kind, y = phase, z = highlight
}

fn to_output_space(srgb: vec3<f32>, is_srgb: f32) -> vec3<f32> {
    if (is_srgb > 0.5) {
        return pow(max(srgb, vec3<f32>(0.0)), vec3<f32>(2.2));
    }
    return srgb;
}

@vertex
fn vs(@builtin(vertex_index) vid: u32, inst: InstIn) -> VOut {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    let q = quad[vid];
    var world = inst.inst_pos;
    if (inst.inst_kind < 1.5) {
        // Portal event-horizon disc directly in the gate's XY plane
        world = inst.inst_pos + (inst.basis_x * q.x + inst.basis_y * q.y) * inst.inst_radius;
    } else {
        // 3D horizontal approach-lane ribbon extending outward from the gate rim
        let t = q.y * 0.5 + 0.5;
        world = inst.inst_pos
            + inst.basis_x * (q.x * inst.inst_radius * 0.68)
            + inst.basis_y * ((0.74 + t * 3.05) * inst.inst_radius);
    }
    return VOut(
        u.vp * vec4<f32>(world, 1.0),
        q,
        inst.inst_tint,
        vec4<f32>(inst.inst_kind, inst.phase, inst.highlight, 0.0),
    );
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    // Compute screen-space derivatives in uniform control flow
    let r = length(v.local);
    let fw_r = max(fwidth(r), 0.014);
    let fw_u = max(fwidth(v.local.x), 0.014);
    let t_lane = v.local.y * 0.5 + 0.5;
    let fw_t = max(fwidth(t_lane), 0.014);

    let time = u.cam_forward.w;
    let kind = v.params.x;
    let phase = v.params.y;
    let highlight = v.params.z;

    if (kind < 0.5) {
        // Jumpgate: crisp cobalt-cyan event-horizon membrane legible at overview distance
        if (r > 1.0) {
            discard;
        }
        let ang = atan2(v.local.y, v.local.x);
        let swirl1 = 0.5 + 0.5 * sin(ang * 3.0 - r * 10.0 - time * 1.9 + phase * 6.283);
        let swirl2 = 0.5 + 0.5 * cos(ang * 5.0 + r * 7.0 + time * 1.25 - phase * 4.1);
        let plasma = mix(swirl1, swirl2, 0.42);

        // Clean optical field membrane with subtle spiral ripples & crisp inner seating line
        let edge_soft = smoothstep(1.0, 0.92, r);
        let rim_glow = exp(-pow((r - 0.91) / 0.06, 2.0)) * 0.46;
        let rim_line = 1.0 - smoothstep(0.028, 0.028 + fw_r * 1.5, abs(r - 0.94));
        let spiral_body = (0.22 + 0.40 * plasma) * smoothstep(0.06, 0.65, r) * (1.0 - smoothstep(0.86, 0.98, r));
        let core_well = exp(-r * r * 3.8) * 0.28;

        let alpha = clamp(
            (core_well + spiral_body * 0.72 + rim_glow + rim_line * 0.62)
                * edge_soft
                * v.tint.a
                * (1.0 + 0.22 * highlight),
            0.0,
            select(0.72, 0.84, highlight > 0.75),
        );
        if (alpha < 0.008) {
            discard;
        }

        let deep_core = v.tint.rgb * 0.30;
        let bright_crest = mix(v.tint.rgb, vec3<f32>(0.88, 0.96, 1.0), 0.48);
        var rgb = mix(deep_core, v.tint.rgb, clamp(r * 0.82 + plasma * 0.40, 0.0, 1.0));
        rgb = mix(rgb, bright_crest, clamp(rim_glow * 0.42 + rim_line * 0.66 + plasma * spiral_body * 0.30, 0.0, 0.82));
        return vec4<f32>(to_output_space(rgb, u.faction_tint.w), alpha);
    } else if (kind < 1.5) {
        // Superhighway: crisp emerald-teal accelerator aperture with clean concentric pulses
        if (r > 1.0) {
            discard;
        }
        let ang = atan2(v.local.y, v.local.x);
        let flow_dir = select(-1.0, 1.0, phase >= 0.0);
        let wave_p = fract(r * 2.8 - time * 1.05 * flow_dir + abs(phase));
        let pulse_ring = pow(max(1.0 - abs(wave_p * 2.0 - 1.0), 0.0), 3.4) * smoothstep(0.08, 0.30, r);
        let ang_shimmer = 0.88 + 0.12 * sin(ang * 6.0 - time * 2.2 * flow_dir);

        let edge_soft = smoothstep(1.0, 0.92, r);
        let rim_glow = exp(-pow((r - 0.90) / 0.06, 2.0)) * 0.48;
        let rim_line = 1.0 - smoothstep(0.030, 0.030 + fw_r * 1.5, abs(r - 0.94));
        let iris_fill = (0.18 + 0.40 * pulse_ring * ang_shimmer) * (1.0 - smoothstep(0.84, 0.98, r));
        let center_dot = exp(-r * r * 12.0) * 0.34;

        let alpha = clamp(
            (iris_fill + center_dot + rim_glow + rim_line * 0.66)
                * edge_soft
                * v.tint.a
                * (1.0 + 0.22 * highlight),
            0.0,
            select(0.74, 0.86, highlight > 0.75),
        );
        if (alpha < 0.008) {
            discard;
        }

        let hot_aqua = mix(v.tint.rgb, vec3<f32>(0.90, 0.99, 0.97), 0.48);
        var rgb = mix(v.tint.rgb * 0.34, v.tint.rgb, clamp(0.38 + r * 0.62, 0.0, 1.0));
        rgb = mix(rgb, hot_aqua, clamp(pulse_ring * 0.52 + rim_line * 0.64 + center_dot * 0.42, 0.0, 0.84));
        return vec4<f32>(to_output_space(rgb, u.faction_tint.w), alpha);
    } else {
        // 3D Horizontal Approach-Lane Ribbon: crisp technical guide rails (minimal bloom)
        let u_abs = abs(v.local.x);
        let fade_in = smoothstep(0.0, 0.09, t_lane);
        let fade_out = 1.0 - smoothstep(0.38, 1.0, t_lane);
        let env = fade_in * fade_out;

        // Crisp hairline outer lane guide rails (readable at overview zoom, zero neon haze)
        let rail = 1.0 - smoothstep(0.048, 0.048 + fw_u * 1.6, abs(u_abs - 0.78));
        let rail_glow = exp(-pow((u_abs - 0.78) / 0.09, 2.0)) * 0.10;
        let center_wash = exp(-u_abs * u_abs * 4.2) * 0.09;

        // Crisp directional flow ticks (superhighway) or dashed centerline (jumpgate)
        var pattern = 0.0;
        if (abs(phase) > 0.5) {
            let flow_dir = select(-1.0, 1.0, phase > 0.0);
            let chev_coord = t_lane * 3.2 - time * 0.85 * flow_dir + u_abs * 0.78 * flow_dir;
            let chev_d = abs(fract(chev_coord) - 0.5);
            let chev_line = 1.0 - smoothstep(0.060, 0.060 + fw_t * 2.2, chev_d);
            pattern = chev_line * smoothstep(0.72, 0.48, u_abs) * 0.66;
        } else {
            let dash_coord = t_lane * 4.0;
            let dash_d = abs(fract(dash_coord) - 0.5);
            let center_line = (1.0 - smoothstep(0.052, 0.052 + fw_u * 1.5, u_abs))
                * (1.0 - smoothstep(0.22, 0.22 + fw_t * 1.6, dash_d));
            pattern = center_line * 0.56;
        }

        let alpha = clamp(
            (rail * 0.72 + rail_glow + center_wash + pattern)
                * env
                * v.tint.a
                * (1.0 + 0.32 * highlight),
            0.0,
            select(0.64, 0.78, highlight > 0.75),
        );
        if (alpha < 0.008) {
            discard;
        }

        let hot = mix(v.tint.rgb, vec3<f32>(0.92, 0.97, 1.0), 0.42);
        let rgb = mix(v.tint.rgb, hot, clamp(rail * 0.42 + pattern * 0.54, 0.0, 0.78));
        return vec4<f32>(to_output_space(rgb, u.faction_tint.w), alpha);
    }
}
"#;

const BLIT_SHADER: &str = r#"
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_samp: sampler;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs(@builtin(vertex_index) idx: u32) -> VOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    let p = pos[idx];
    let uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return VOut(vec4<f32>(p, 0.0, 1.0), uv);
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    return textureSample(src_tex, src_samp, v.uv);
}
"#;

// ── Offscreen MSAA + Reversed-Z Render Target ──────────────────────────────

struct OffscreenTargets {
    width: u32,
    height: u32,
    msaa_color_view: wgpu::TextureView,
    resolve_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    blit_bind_group: wgpu::BindGroup,
}

impl OffscreenTargets {
    fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        blit_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
    ) -> Self {
        let size = wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        };

        let msaa_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("3d_msaa_color"),
            size,
            mip_level_count: 1,
            sample_count: MSAA_SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });

        let resolve_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("3d_resolve_color"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("3d_msaa_depth"),
            size,
            mip_level_count: 1,
            sample_count: MSAA_SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });

        let msaa_color_view = msaa_tex.create_view(&Default::default());
        let resolve_view = resolve_tex.create_view(&Default::default());
        let depth_view = depth_tex.create_view(&Default::default());

        let blit_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("3d_blit_bg"),
            layout: blit_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&resolve_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });

        Self {
            width: size.width,
            height: size.height,
            msaa_color_view,
            resolve_view,
            depth_view,
            blit_bind_group,
        }
    }
}

// ── Static Uploaded 3D Lit Mesh Buffers ────────────────────────────────────

struct GpuLitMesh {
    vb: wgpu::Buffer,
    ib: wgpu::Buffer,
    index_count: u32,
}

impl GpuLitMesh {
    fn upload(device: &wgpu::Device, label: &str, mesh: &LitMesh) -> Self {
        let vert_bytes = bytemuck::cast_slice(&mesh.vertices);
        let vb_size = ((vert_bytes.len() + 3) & !3).max(4) as u64;
        let vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("{label}_vb")),
            size: vb_size,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: true,
        });
        vb.slice(..vert_bytes.len() as u64)
            .get_mapped_range_mut()
            .expect("vertex buffer mapped at creation")
            .copy_from_slice(vert_bytes);
        vb.unmap();

        let idx_bytes = bytemuck::cast_slice(&mesh.indices);
        let ib_size = ((idx_bytes.len() + 3) & !3).max(4) as u64;
        let ib = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("{label}_ib")),
            size: ib_size,
            usage: wgpu::BufferUsages::INDEX,
            mapped_at_creation: true,
        });
        ib.slice(..idx_bytes.len() as u64)
            .get_mapped_range_mut()
            .expect("index buffer mapped at creation")
            .copy_from_slice(idx_bytes);
        ib.unmap();

        Self {
            vb,
            ib,
            index_count: mesh.indices.len() as u32,
        }
    }
}

/// Growable GPU vertex/instance buffer that doubles to the next power of two
/// whenever `write()` receives more instances than its current capacity, so
/// dense modded battles never truncate stations, gates, or selected targets.
struct DynamicInstanceBuffer {
    label: &'static str,
    stride: usize,
    capacity: usize,
    buffer: wgpu::Buffer,
}

impl DynamicInstanceBuffer {
    fn new<T: Pod>(device: &wgpu::Device, label: &'static str, initial_capacity: usize) -> Self {
        let cap = initial_capacity.max(16).next_power_of_two();
        let stride = std::mem::size_of::<T>();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (cap * stride) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            label,
            stride,
            capacity: cap,
            buffer,
        }
    }

    fn write<T: Pod>(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, data: &[T]) -> usize {
        if data.is_empty() {
            return 0;
        }
        if data.len() > self.capacity {
            let new_cap = data.len().next_power_of_two().max(64);
            self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size: (new_cap * self.stride) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.capacity = new_cap;
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(data));
        data.len()
    }

    fn slice(&self) -> wgpu::BufferSlice<'_> {
        self.buffer.slice(..)
    }
}

// ── Main GPU Scene Resource ────────────────────────────────────────────────

pub struct GpuScene {
    target_format: wgpu::TextureFormat,
    frame_buf: wgpu::Buffer,
    frame_bg: wgpu::BindGroup,

    skybox_pipeline: wgpu::RenderPipeline,
    grid_pipeline: wgpu::RenderPipeline,
    halo_pipeline: wgpu::RenderPipeline,
    stem_pipeline: wgpu::RenderPipeline,
    foot_pipeline: wgpu::RenderPipeline,
    gate_mesh_pipeline: wgpu::RenderPipeline,
    portal_vortex_pipeline: wgpu::RenderPipeline,

    jumpgate_mesh: GpuLitMesh,
    superhighway_mesh: GpuLitMesh,
    chevron_mesh: GpuLitMesh,

    stem_ib: DynamicInstanceBuffer,
    foot_ib: DynamicInstanceBuffer,
    halo_ib: DynamicInstanceBuffer,
    jumpgate_ib: DynamicInstanceBuffer,
    superhighway_ib: DynamicInstanceBuffer,
    chevron_ib: DynamicInstanceBuffer,
    portal_ib: DynamicInstanceBuffer,

    blit_bgl: wgpu::BindGroupLayout,
    blit_sampler: wgpu::Sampler,
    blit_pipeline: wgpu::RenderPipeline,

    targets: Option<OffscreenTargets>,
}

impl GpuScene {
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("3d_frame_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(
                        std::mem::size_of::<FrameUniforms>() as u64,
                    ),
                },
                count: None,
            }],
        });

        let frame_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("3d_frame_uniforms"),
            size: std::mem::size_of::<FrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let frame_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("3d_frame_bg"),
            layout: &frame_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_buf.as_entire_binding(),
            }],
        });

        let scene_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("3d_scene_layout"),
            bind_group_layouts: &[Some(&frame_bgl)],
            immediate_size: 0,
        });

        let msaa_state = wgpu::MultisampleState {
            count: MSAA_SAMPLES,
            mask: !0,
            alpha_to_coverage_enabled: false,
        };

        let rev_z_no_write = wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };

        let rev_z_always_no_write = wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        };

        // 1. Skybox pipeline
        let skybox_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d_skybox_wgsl"),
            source: wgpu::ShaderSource::Wgsl(SKYBOX_SHADER.into()),
        });
        let skybox_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d_skybox_pipeline"),
            layout: Some(&scene_layout),
            vertex: wgpu::VertexState {
                module: &skybox_mod,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &skybox_mod,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(rev_z_always_no_write),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 2. Analytic ecliptic grid + sector hex pipeline
        let grid_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d_grid_wgsl"),
            source: wgpu::ShaderSource::Wgsl(GRID_SHADER.into()),
        });
        let grid_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d_grid_pipeline"),
            layout: Some(&scene_layout),
            vertex: wgpu::VertexState {
                module: &grid_mod,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &grid_mod,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(rev_z_no_write.clone()),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 3. Instanced volumetric resource field halos & pulsing anomaly rings
        let halo_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d_halo_wgsl"),
            source: wgpu::ShaderSource::Wgsl(HALO_SHADER.into()),
        });
        let halo_vbl = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<HaloInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x3,
                1 => Float32,
                2 => Float32x4,
                3 => Float32,
                4 => Float32
            ],
        })];
        let halo_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d_halo_pipeline"),
            layout: Some(&scene_layout),
            vertex: wgpu::VertexState {
                module: &halo_mod,
                entry_point: Some("vs"),
                buffers: &halo_vbl,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &halo_mod,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(rev_z_no_write.clone()),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 4. Instanced volumetric elevation ribbon beams pipeline
        let stem_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d_stem_wgsl"),
            source: wgpu::ShaderSource::Wgsl(STEM_SHADER.into()),
        });
        let stem_vbl = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<StemInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x3,
                1 => Float32,
                2 => Float32x3,
                3 => Float32,
                4 => Float32x4,
                5 => Float32,
                6 => Float32,
                7 => Float32
            ],
        })];
        let stem_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d_stem_pipeline"),
            layout: Some(&scene_layout),
            vertex: wgpu::VertexState {
                module: &stem_mod,
                entry_point: Some("vs"),
                buffers: &stem_vbl,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &stem_mod,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(rev_z_no_write.clone()),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 5. Instanced ecliptic foot anchors pipeline
        let foot_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d_foot_wgsl"),
            source: wgpu::ShaderSource::Wgsl(FOOT_SHADER.into()),
        });
        let foot_vbl = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<FootInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x3,
                1 => Float32,
                2 => Float32x4,
                3 => Float32
            ],
        })];
        let foot_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d_foot_pipeline"),
            layout: Some(&scene_layout),
            vertex: wgpu::VertexState {
                module: &foot_mod,
                entry_point: Some("vs"),
                buffers: &foot_vbl,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &foot_mod,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(rev_z_no_write.clone()),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 6. Sculpted lit 3D Gate, Superhighway & Transit Chevron mesh pipeline (TRUE Reversed-Z depth write)
        let rev_z_write = wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let gate_mesh_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d_gate_mesh_wgsl"),
            source: wgpu::ShaderSource::Wgsl(GATE_MESH_SHADER.into()),
        });
        let gate_mesh_vbl = [
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<LitVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![
                    0 => Float32x3,
                    1 => Float32x3,
                    2 => Float32x4
                ],
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<GateMeshInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![
                    3 => Float32x3,
                    4 => Float32,
                    5 => Float32x3,
                    6 => Float32,
                    7 => Float32x3,
                    8 => Float32,
                    9 => Float32x3,
                    10 => Float32,
                    11 => Float32x4
                ],
            }),
        ];
        let gate_mesh_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d_gate_mesh_pipeline"),
            layout: Some(&scene_layout),
            vertex: wgpu::VertexState {
                module: &gate_mesh_mod,
                entry_point: Some("vs"),
                buffers: &gate_mesh_vbl,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &gate_mesh_mod,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(rev_z_write),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 7. Instanced 3D event-horizon portal vortex discs & approach-lane ribbons (depth-tested against 3D rings)
        let portal_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d_portal_vortex_wgsl"),
            source: wgpu::ShaderSource::Wgsl(PORTAL_VORTEX_SHADER.into()),
        });
        let portal_vbl = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<PortalInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x3,
                1 => Float32,
                2 => Float32x3,
                3 => Float32,
                4 => Float32x3,
                5 => Float32,
                6 => Float32x4,
                7 => Float32
            ],
        })];
        let portal_vortex_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("3d_portal_vortex_pipeline"),
                layout: Some(&scene_layout),
                vertex: wgpu::VertexState {
                    module: &portal_mod,
                    entry_point: Some("vs"),
                    buffers: &portal_vbl,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &portal_mod,
                    entry_point: Some("fs"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(rev_z_no_write),
                multisample: msaa_state,
                multiview_mask: None,
                cache: None,
            });

        // Upload static procedural 3D meshes once at scene creation
        let jumpgate_mesh = GpuLitMesh::upload(device, "3d_jumpgate_mesh", &jumpgate_mesh());
        let superhighway_mesh =
            GpuLitMesh::upload(device, "3d_superhighway_mesh", &superhighway_mesh());
        let chevron_mesh = GpuLitMesh::upload(device, "3d_chevron_mesh", &transit_chevron_mesh());

        let stem_ib =
            DynamicInstanceBuffer::new::<StemInstance>(device, "3d_stem_ib", INITIAL_STEM_CAPACITY);
        let foot_ib =
            DynamicInstanceBuffer::new::<FootInstance>(device, "3d_foot_ib", INITIAL_FOOT_CAPACITY);
        let halo_ib =
            DynamicInstanceBuffer::new::<HaloInstance>(device, "3d_halo_ib", INITIAL_HALO_CAPACITY);
        let jumpgate_ib = DynamicInstanceBuffer::new::<GateMeshInstance>(
            device,
            "3d_jumpgate_ib",
            INITIAL_GATE_MESH_CAPACITY,
        );
        let superhighway_ib = DynamicInstanceBuffer::new::<GateMeshInstance>(
            device,
            "3d_superhighway_ib",
            INITIAL_GATE_MESH_CAPACITY,
        );
        let chevron_ib = DynamicInstanceBuffer::new::<GateMeshInstance>(
            device,
            "3d_chevron_ib",
            INITIAL_GATE_MESH_CAPACITY,
        );
        let portal_ib = DynamicInstanceBuffer::new::<PortalInstance>(
            device,
            "3d_portal_ib",
            INITIAL_PORTAL_CAPACITY,
        );

        // 5. Fullscreen blit pipeline (runs inside egui's 1× main pass)
        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("3d_blit_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("3d_blit_layout"),
            bind_group_layouts: &[Some(&blit_bgl)],
            immediate_size: 0,
        });
        let blit_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d_blit_wgsl"),
            source: wgpu::ShaderSource::Wgsl(BLIT_SHADER.into()),
        });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d_blit_pipeline"),
            layout: Some(&blit_layout),
            vertex: wgpu::VertexState {
                module: &blit_mod,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &blit_mod,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("3d_blit_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        Self {
            target_format,
            frame_buf,
            frame_bg,
            skybox_pipeline,
            grid_pipeline,
            halo_pipeline,
            stem_pipeline,
            foot_pipeline,
            gate_mesh_pipeline,
            portal_vortex_pipeline,
            jumpgate_mesh,
            superhighway_mesh,
            chevron_mesh,
            stem_ib,
            foot_ib,
            halo_ib,
            jumpgate_ib,
            superhighway_ib,
            chevron_ib,
            portal_ib,
            blit_bgl,
            blit_sampler,
            blit_pipeline,
            targets: None,
        }
    }

    fn ensure_targets(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let w = width.clamp(1, 8192);
        let h = height.clamp(1, 8192);
        let needs_recreate = match &self.targets {
            Some(t) => t.width != w || t.height != h,
            None => true,
        };
        if needs_recreate {
            self.targets = Some(OffscreenTargets::new(
                device,
                self.target_format,
                &self.blit_bgl,
                &self.blit_sampler,
                w,
                h,
            ));
        }
    }
}

impl egui_wgpu::CallbackTrait for SceneCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(scene) = callback_resources.get_mut::<GpuScene>() else {
            return vec![];
        };

        let [w, h] = self.params.viewport_px;
        if w == 0 || h == 0 {
            return vec![];
        }
        scene.ensure_targets(device, w, h);

        let is_srgb = if scene.target_format.is_srgb() {
            1.0
        } else {
            0.0
        };
        let (has_sel, sel_pos) = match self.params.selected_pos {
            Some(p) => (1.0, p),
            None => (0.0, Vec3::ZERO),
        };
        // Scale-adaptive selection ecliptic ring derived from world-per-pixel
        // so it remains crisp and visible at 2,000+ km overview distances.
        let fov_factor = 2.0 * 30.0_f32.to_radians().tan();
        let safe_vh = self.params.view_height_px.max(300.0);
        let world_per_px = self.params.distance * fov_factor / safe_vh;
        let sel_ring_r = (20.0 * world_per_px).max(2.2);
        let [rr1, rr2, rr3] = radar_ring_radii(self.params.sector_radius);

        let uniforms = FrameUniforms {
            vp: self.params.vp_rev_z.to_cols_array_2d(),
            eye: [
                self.params.eye.x,
                self.params.eye.y,
                self.params.eye.z,
                self.params.distance,
            ],
            cam_right: [
                self.params.cam_right.x,
                self.params.cam_right.y,
                self.params.cam_right.z,
                self.params.aspect,
            ],
            cam_up: [
                self.params.cam_up.x,
                self.params.cam_up.y,
                self.params.cam_up.z,
                30f32.to_radians().tan(),
            ],
            cam_forward: [
                self.params.cam_forward.x,
                self.params.cam_forward.y,
                self.params.cam_forward.z,
                self.params.time,
            ],
            sector_center: [
                self.params.sector_center.x,
                self.params.sector_center.y,
                self.params.sector_center.z,
                self.params.sector_radius,
            ],
            faction_tint: [
                self.params.faction_tint[0],
                self.params.faction_tint[1],
                self.params.faction_tint[2],
                is_srgb,
            ],
            flags: [
                if self.params.show_starfield { 1.0 } else { 0.0 },
                if self.params.show_grid { 1.0 } else { 0.0 },
                has_sel,
                0.0,
            ],
            selected_pos: [sel_pos.x, sel_pos.y, sel_pos.z, sel_ring_r],
            ring_radii: [rr1, rr2, rr3, 0.0],
        };
        queue.write_buffer(&scene.frame_buf, 0, bytemuck::bytes_of(&uniforms));

        let halo_count = scene.halo_ib.write(device, queue, &self.params.halos);
        let stem_count = scene.stem_ib.write(device, queue, &self.params.stems);
        let foot_count = scene.foot_ib.write(device, queue, &self.params.feet);
        let jumpgate_count =
            scene
                .jumpgate_ib
                .write(device, queue, &self.params.jumpgate_instances);
        let superhighway_count =
            scene
                .superhighway_ib
                .write(device, queue, &self.params.superhighway_instances);
        let chevron_count =
            scene
                .chevron_ib
                .write(device, queue, &self.params.chevron_instances);
        let portal_count = scene.portal_ib.write(device, queue, &self.params.portals);

        let Some(targets) = scene.targets.as_ref() else {
            return vec![];
        };

        let mut pass = egui_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("3d_offscreen_holotable"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &targets.msaa_color_view,
                depth_slice: None,
                resolve_target: Some(&targets.resolve_view),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.01,
                        g: 0.015,
                        b: 0.03,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0), // Reversed-Z far = 0.0
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        // 1. Procedural space skybox + nebula + starfield
        pass.set_pipeline(&scene.skybox_pipeline);
        pass.set_bind_group(0, Some(&scene.frame_bg), &[]);
        pass.draw(0..3, 0..1);

        // 2. Analytic ecliptic grid, range rings, sector boundary hex, & selection holo-ring
        if self.params.show_grid || self.params.selected_pos.is_some() {
            pass.set_pipeline(&scene.grid_pipeline);
            pass.set_bind_group(0, Some(&scene.frame_bg), &[]);
            pass.draw(0..6, 0..1);
        }

        // 3. Instanced volumetric resource field halos & pulsing anomaly rings
        if halo_count > 0 {
            pass.set_pipeline(&scene.halo_pipeline);
            pass.set_bind_group(0, Some(&scene.frame_bg), &[]);
            pass.set_vertex_buffer(0, scene.halo_ib.slice());
            pass.draw(0..6, 0..halo_count as u32);
        }

        // 4. Instanced ecliptic foot markers
        if foot_count > 0 {
            pass.set_pipeline(&scene.foot_pipeline);
            pass.set_bind_group(0, Some(&scene.frame_bg), &[]);
            pass.set_vertex_buffer(0, scene.foot_ib.slice());
            pass.draw(0..6, 0..foot_count as u32);
        }

        // 5. Instanced volumetric elevation beams (stems)
        if stem_count > 0 {
            pass.set_pipeline(&scene.stem_pipeline);
            pass.set_bind_group(0, Some(&scene.frame_bg), &[]);
            pass.set_vertex_buffer(0, scene.stem_ib.slice());
            pass.draw(0..6, 0..stem_count as u32);
        }

        // 6. Sculpted lit 3D Jumpgate, Superhighway & Transit Chevron meshes (Reversed-Z depth write)
        if jumpgate_count > 0 || superhighway_count > 0 || chevron_count > 0 {
            pass.set_pipeline(&scene.gate_mesh_pipeline);
            pass.set_bind_group(0, Some(&scene.frame_bg), &[]);

            if jumpgate_count > 0 {
                pass.set_vertex_buffer(0, scene.jumpgate_mesh.vb.slice(..));
                pass.set_vertex_buffer(1, scene.jumpgate_ib.slice());
                pass.set_index_buffer(scene.jumpgate_mesh.ib.slice(..), wgpu::IndexFormat::Uint16);
                pass.draw_indexed(
                    0..scene.jumpgate_mesh.index_count,
                    0,
                    0..jumpgate_count as u32,
                );
            }
            if superhighway_count > 0 {
                pass.set_vertex_buffer(0, scene.superhighway_mesh.vb.slice(..));
                pass.set_vertex_buffer(1, scene.superhighway_ib.slice());
                pass.set_index_buffer(
                    scene.superhighway_mesh.ib.slice(..),
                    wgpu::IndexFormat::Uint16,
                );
                pass.draw_indexed(
                    0..scene.superhighway_mesh.index_count,
                    0,
                    0..superhighway_count as u32,
                );
            }
            if chevron_count > 0 {
                pass.set_vertex_buffer(0, scene.chevron_mesh.vb.slice(..));
                pass.set_vertex_buffer(1, scene.chevron_ib.slice());
                pass.set_index_buffer(scene.chevron_mesh.ib.slice(..), wgpu::IndexFormat::Uint16);
                pass.draw_indexed(
                    0..scene.chevron_mesh.index_count,
                    0,
                    0..chevron_count as u32,
                );
            }
        }

        // 7. 3D Event-Horizon Portal Vortex discs & Approach-Lane ribbons (depth-tested against 3D rings)
        if portal_count > 0 {
            pass.set_pipeline(&scene.portal_vortex_pipeline);
            pass.set_bind_group(0, Some(&scene.frame_bg), &[]);
            pass.set_vertex_buffer(0, scene.portal_ib.slice());
            pass.draw(0..6, 0..portal_count as u32);
        }

        vec![]
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(scene) = callback_resources.get::<GpuScene>() else {
            return;
        };
        let Some(targets) = scene.targets.as_ref() else {
            return;
        };
        render_pass.set_pipeline(&scene.blit_pipeline);
        render_pass.set_bind_group(0, Some(&targets.blit_bind_group), &[]);
        render_pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_uniforms_alignment_is_16_byte_multiple() {
        assert_eq!(std::mem::size_of::<FrameUniforms>() % 16, 0);
        assert_eq!(std::mem::size_of::<StemInstance>(), 64);
        assert_eq!(std::mem::size_of::<StemInstance>() % 16, 0);
        assert_eq!(std::mem::size_of::<FootInstance>(), 48);
        assert_eq!(std::mem::size_of::<FootInstance>() % 16, 0);
        assert_eq!(std::mem::size_of::<HaloInstance>(), 48);
        assert_eq!(std::mem::size_of::<LitVertex>(), 40);
        assert_eq!(std::mem::size_of::<GateMeshInstance>(), 80);
        assert_eq!(std::mem::size_of::<GateMeshInstance>() % 16, 0);
        assert_eq!(std::mem::size_of::<PortalInstance>(), 80);
        assert_eq!(std::mem::size_of::<PortalInstance>() % 16, 0);
    }

    #[test]
    fn radar_ring_radii_produce_strictly_increasing_round_km() {
        let r_med = radar_ring_radii(185.0);
        assert_eq!(r_med, [50.0, 100.0, 200.0]);
        for sec_r in [20.0_f32, 50.0, 100.0, 140.0, 280.0, 600.0, 1400.0] {
            let [r1, r2, r3] = radar_ring_radii(sec_r);
            assert!(
                r1 > 0.0 && r1 < r2 && r2 < r3,
                "sec_r={sec_r}: [{r1}, {r2}, {r3}]"
            );
            assert!(
                r3 <= sec_r.max(30.0) * 1.18,
                "outer ring {r3} should sit inside sector hex for sec_r={sec_r}"
            );
        }
    }

    #[test]
    fn gpu_scene_compiles_all_wgsl_shaders_when_adapter_available() {
        let instance = wgpu::Instance::default();
        let adapter = pollster_block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .ok()
        .or_else(|| {
            pollster_block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: true,
                apply_limit_buckets: false,
            }))
            .ok()
        });
        let Some(adapter) = adapter else {
            // Headless environment without Vulkan/llvmpipe — skip GPU compile check.
            return;
        };
        let Ok((device, queue)) =
            pollster_block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut scene = GpuScene::new(&device, wgpu::TextureFormat::Bgra8UnormSrgb);
        scene.ensure_targets(&device, 640, 480);
        // Upload valid frame uniforms + sample instanced stems, feet & halos
        let eye = Vec3::new(0.0, 90.0, -140.0);
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(
            60f32.to_radians(),
            640.0 / 480.0,
            0.5,
        );
        let uniforms = FrameUniforms {
            vp: (proj * view).to_cols_array_2d(),
            eye: [eye.x, eye.y, eye.z, eye.length()],
            cam_right: [1.0, 0.0, 0.0, 640.0 / 480.0],
            cam_up: [0.0, 0.84, 0.54, 30f32.to_radians().tan()],
            cam_forward: [0.0, -0.54, 0.84, 1.25],
            sector_center: [0.0, 0.0, 0.0, 120.0],
            faction_tint: [0.22, 0.74, 0.97, 1.0],
            flags: [1.0, 1.0, 1.0, 0.0],
            selected_pos: [0.0, 32.0, 0.0, 6.0],
            ring_radii: [50.0, 100.0, 150.0, 0.0],
        };
        queue.write_buffer(&scene.frame_buf, 0, bytemuck::bytes_of(&uniforms));

        let sample_stems = [
            // Above-ecliptic station beam with altitude ruler ticks
            StemInstance {
                top_pos: [24.0, 26.0, 10.0],
                width: 0.65,
                bot_pos: [24.0, 0.0, 10.0],
                style: 2.0,
                color: [0.22, 0.74, 0.97, 1.0],
                alpha_top: 0.80,
                alpha_bot: 0.36,
                elevation_km: 26.0,
                _pad: 0.0,
            },
            // Below-ecliptic precision-dashed beam with cool violet-cyan undertone
            StemInstance {
                top_pos: [-22.0, -18.0, 8.0],
                width: 0.50,
                bot_pos: [-22.0, 0.0, 8.0],
                style: 1.0,
                color: [0.95, 0.45, 0.35, 1.0],
                alpha_top: 0.68,
                alpha_bot: 0.26,
                elevation_km: -18.0,
                _pad: 0.0,
            },
            // Selected calm slender amber-gold elevation beam
            StemInstance {
                top_pos: [0.0, 32.0, 0.0],
                width: 0.95,
                bot_pos: [0.0, 0.0, 0.0],
                style: 3.0,
                color: [0.984, 0.749, 0.141, 1.0],
                alpha_top: 0.96,
                alpha_bot: 0.62,
                elevation_km: 32.0,
                _pad: 0.0,
            },
            // Minor ship delicate hairline beam
            StemInstance {
                top_pos: [12.0, 9.0, -14.0],
                width: 0.35,
                bot_pos: [12.0, 0.0, -14.0],
                style: 0.0,
                color: [0.35, 0.85, 0.62, 1.0],
                alpha_top: 0.44,
                alpha_bot: 0.16,
                elevation_km: 9.0,
                _pad: 0.0,
            },
        ];
        let sample_feet = [
            // Above major (+Y) with crosshair ticks
            FootInstance {
                pos: [24.0, 0.0, 10.0],
                radius: 2.2,
                color: [0.22, 0.74, 0.97, 0.85],
                style: 1.0,
                _pad: [0.0; 3],
            },
            // Below (-Y) hollow 45-degree tactical diamond + segmented ring
            FootInstance {
                pos: [-22.0, 0.0, 8.0],
                radius: 1.9,
                color: [0.95, 0.45, 0.35, 0.80],
                style: -2.0,
                _pad: [0.0; 3],
            },
            // Above selected (+Y)
            FootInstance {
                pos: [0.0, 0.0, 0.0],
                radius: 3.0,
                color: [0.984, 0.749, 0.141, 0.96],
                style: 2.0,
                _pad: [0.0; 3],
            },
            // Above minor (+Y)
            FootInstance {
                pos: [12.0, 0.0, -14.0],
                radius: 1.3,
                color: [0.35, 0.85, 0.62, 0.62],
                style: 0.0,
                _pad: [0.0; 3],
            },
        ];
        let sample_halos = [
            HaloInstance {
                pos: [25.0, 0.0, 15.0],
                radius: 22.0,
                color: [0.92, 0.68, 0.28, 0.30],
                kind: 0.0,
                phase: 0.2,
                _pad: [0.0; 2],
            },
            HaloInstance {
                pos: [-30.0, 4.0, -20.0],
                radius: 14.0,
                color: [0.66, 0.52, 0.97, 0.75],
                kind: 1.0,
                phase: 0.6,
                _pad: [0.0; 2],
            },
        ];
        let sample_jumpgates = [
            GateMeshInstance {
                pos: [60.0, 6.0, 0.0],
                scale: 7.5,
                basis_x: [0.0, 0.0, 1.0],
                kind: 0.0,
                basis_y: [0.0, 1.0, 0.0],
                highlight: 1.0,
                basis_z: [-1.0, 0.0, 0.0],
                emissive_mul: 1.15,
                tint: [0.984, 0.749, 0.141, 1.0],
            },
            // Dormant / inactive gate ring (emissive_mul == 0.0)
            GateMeshInstance {
                pos: [0.0, 0.0, 70.0],
                scale: 7.0,
                basis_x: [1.0, 0.0, 0.0],
                kind: 0.0,
                basis_y: [0.0, 1.0, 0.0],
                highlight: 0.0,
                basis_z: [0.0, 0.0, -1.0],
                emissive_mul: 0.0,
                tint: [0.41, 0.46, 0.56, 1.0],
            },
        ];
        let sample_superhighways = [GateMeshInstance {
            pos: [-55.0, -4.0, 20.0],
            scale: 6.5,
            basis_x: [0.0, 0.0, -1.0],
            kind: 1.0,
            basis_y: [0.0, 1.0, 0.0],
            highlight: 0.5,
            basis_z: [1.0, 0.0, 0.0],
            emissive_mul: 1.0,
            tint: [0.176, 0.831, 0.749, 1.0],
        }];
        let sample_chevrons = [
            GateMeshInstance {
                pos: [48.0, 6.0, 0.0],
                scale: 3.2,
                basis_x: [0.0, 0.0, 1.0],
                kind: 2.0,
                basis_y: [0.0, 1.0, 0.0],
                highlight: 1.0,
                basis_z: [-1.0, 0.0, 0.0],
                emissive_mul: 1.15,
                tint: [0.984, 0.749, 0.141, 1.0],
            },
            GateMeshInstance {
                pos: [-65.0, -4.0, 20.0],
                scale: 2.9,
                basis_x: [0.0, 0.0, 1.0],
                kind: 2.0,
                basis_y: [0.0, 1.0, 0.0],
                highlight: 0.5,
                basis_z: [-1.0, 0.0, 0.0],
                emissive_mul: 1.0,
                tint: [0.176, 0.831, 0.749, 1.0],
            },
        ];
        let sample_portals = [
            PortalInstance {
                pos: [60.0, 6.0, 0.0],
                radius: 6.0,
                basis_x: [0.0, 0.0, 1.0],
                kind: 0.0,
                basis_y: [0.0, 1.0, 0.0],
                phase: 0.15,
                tint: [0.376, 0.580, 0.957, 0.88],
                highlight: 1.0,
                _pad: [0.0; 3],
            },
            PortalInstance {
                pos: [-55.0, -4.0, 20.0],
                radius: 5.2,
                basis_x: [0.0, 0.0, -1.0],
                kind: 1.0,
                basis_y: [0.0, 1.0, 0.0],
                phase: 1.0,
                tint: [0.176, 0.831, 0.749, 0.88],
                highlight: 0.5,
                _pad: [0.0; 3],
            },
            PortalInstance {
                pos: [-55.0, -4.0, 20.0],
                radius: 6.5,
                basis_x: [0.0, 0.0, -1.0],
                kind: 2.0,
                basis_y: [-1.0, 0.0, 0.0],
                phase: 1.0,
                tint: [0.176, 0.831, 0.749, 0.72],
                highlight: 0.5,
                _pad: [0.0; 3],
            },
        ];
        scene.stem_ib.write(&device, &queue, &sample_stems);
        scene.foot_ib.write(&device, &queue, &sample_feet);
        // Verify DynamicInstanceBuffer grows beyond its initial capacity without truncation.
        let initial_halo_cap = scene.halo_ib.capacity;
        let many_halos = vec![sample_halos[0]; initial_halo_cap + 17];
        let written = scene.halo_ib.write(&device, &queue, &many_halos);
        assert_eq!(written, initial_halo_cap + 17);
        assert!(scene.halo_ib.capacity >= written);
        assert!(scene.halo_ib.capacity.is_power_of_two());
        scene.halo_ib.write(&device, &queue, &sample_halos);
        scene.jumpgate_ib.write(&device, &queue, &sample_jumpgates);
        scene
            .superhighway_ib
            .write(&device, &queue, &sample_superhighways);
        scene.chevron_ib.write(&device, &queue, &sample_chevrons);
        scene.portal_ib.write(&device, &queue, &sample_portals);

        // Verify offscreen render pass + blit pipeline compile & submit cleanly
        let blit_target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test_blit_target"),
            size: wgpu::Extent3d {
                width: 640,
                height: 480,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let blit_view = blit_target.create_view(&Default::default());

        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let targets = scene.targets.as_ref().unwrap();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("test_3d_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.msaa_color_view,
                    depth_slice: None,
                    resolve_target: Some(&targets.resolve_view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&scene.skybox_pipeline);
            pass.set_bind_group(0, Some(&scene.frame_bg), &[]);
            pass.draw(0..3, 0..1);
            pass.set_pipeline(&scene.grid_pipeline);
            pass.draw(0..6, 0..1);
            pass.set_pipeline(&scene.halo_pipeline);
            pass.set_vertex_buffer(0, scene.halo_ib.slice());
            pass.draw(0..6, 0..2);
            pass.set_pipeline(&scene.foot_pipeline);
            pass.set_vertex_buffer(0, scene.foot_ib.slice());
            pass.draw(0..6, 0..sample_feet.len() as u32);
            pass.set_pipeline(&scene.stem_pipeline);
            pass.set_vertex_buffer(0, scene.stem_ib.slice());
            pass.draw(0..6, 0..sample_stems.len() as u32);
            pass.set_pipeline(&scene.gate_mesh_pipeline);
            pass.set_vertex_buffer(0, scene.jumpgate_mesh.vb.slice(..));
            pass.set_vertex_buffer(1, scene.jumpgate_ib.slice());
            pass.set_index_buffer(scene.jumpgate_mesh.ib.slice(..), wgpu::IndexFormat::Uint16);
            pass.draw_indexed(
                0..scene.jumpgate_mesh.index_count,
                0,
                0..sample_jumpgates.len() as u32,
            );
            pass.set_vertex_buffer(0, scene.superhighway_mesh.vb.slice(..));
            pass.set_vertex_buffer(1, scene.superhighway_ib.slice());
            pass.set_index_buffer(
                scene.superhighway_mesh.ib.slice(..),
                wgpu::IndexFormat::Uint16,
            );
            pass.draw_indexed(
                0..scene.superhighway_mesh.index_count,
                0,
                0..sample_superhighways.len() as u32,
            );
            pass.set_vertex_buffer(0, scene.chevron_mesh.vb.slice(..));
            pass.set_vertex_buffer(1, scene.chevron_ib.slice());
            pass.set_index_buffer(scene.chevron_mesh.ib.slice(..), wgpu::IndexFormat::Uint16);
            pass.draw_indexed(
                0..scene.chevron_mesh.index_count,
                0,
                0..sample_chevrons.len() as u32,
            );
            pass.set_pipeline(&scene.portal_vortex_pipeline);
            pass.set_vertex_buffer(0, scene.portal_ib.slice());
            pass.draw(0..6, 0..sample_portals.len() as u32);
        }
        {
            let targets = scene.targets.as_ref().unwrap();
            let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("test_blit_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &blit_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            blit_pass.set_pipeline(&scene.blit_pipeline);
            blit_pass.set_bind_group(0, Some(&targets.blit_bind_group), &[]);
            blit_pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
        let err = pollster_block_on(guard.pop());
        assert!(err.is_none(), "wgpu validation error in GpuScene: {err:?}");
        eprintln!(
            "[test] GpuScene validated on adapter: {:?}",
            adapter.get_info().name
        );
    }

    fn pollster_block_on<F: std::future::Future>(fut: F) -> F::Output {
        use std::task::{Context, Poll, Waker};
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut fut = std::pin::pin!(fut);
        loop {
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(val) => return val,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }
}

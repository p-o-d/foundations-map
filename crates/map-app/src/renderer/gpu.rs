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
//!   4. Reversed-Z depth-tested 3D elevation drop-lines (stems) + glowing
//!      ecliptic foot markers & selected-object holo-beacon ring.

use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu;
use eframe::egui_wgpu::wgpu;
use glam::{Mat4, Vec3};

const MSAA_SAMPLES: u32 = 4;
const MAX_STEM_VERTS: usize = 32_768; // 16k elevation stems
const MAX_FOOT_INSTANCES: usize = 8_192;
const MAX_HALO_INSTANCES: usize = 1_024;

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

/// One vertex of a 3D line segment (elevation stems).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct StemVertex {
    pub pos: [f32; 3],
    pub color: [f32; 4],
}

/// One instanced ecliptic foot marker placed on the Y=0 plane directly beneath
/// an elevated object.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct FootInstance {
    pub pos: [f32; 3],   // (x, 0.0, z)
    pub radius: f32,     // world km radius
    pub color: [f32; 4], // RGBA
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
    pub stems: Vec<StemVertex>,
    pub feet: Vec<FootInstance>,
    pub halos: Vec<HaloInstance>,
    pub viewport_px: [u32; 2],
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
    let extent = max(u.sector_center.w * 4.5, u.eye.w * 4.0);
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

        // X4-inspired Sector Boundary Hexagon with subtle faction glow
        let hs = hex_sdf(rel, hex_r);
        let h_fw = max(fwidth(hs), 1e-4);
        let hex_edge = (1.0 - smoothstep(0.9 * h_fw, 2.3 * h_fw, abs(hs))) * horizon_fade;
        let hex_glow = exp(-abs(hs) / (sec_r * 0.035)) * 0.16 * horizon_fade;
        let hex_a = clamp(hex_edge * 0.74 + hex_glow, 0.0, 0.86);
        if (hex_a > 0.001) {
            let hex_tint = mix(vec3<f32>(0.22, 0.74, 0.97), u.faction_tint.rgb, 0.48);
            pm_rgb = hex_tint * hex_a + pm_rgb * (1.0 - hex_a);
            alpha = hex_a + alpha * (1.0 - hex_a);
        }
    }

    // Selected-entity animated ecliptic holo-beacon ring
    if (u.flags.z > 0.5) {
        let sel_rel = v.world_xz - u.selected_pos.xz;
        let sel_dist = length(sel_rel);
        let base_r = max(u.selected_pos.w, 2.0);
        let pulse = 1.0 + 0.08 * sin(u.cam_forward.w * 3.5);
        let sr_inner = ring_line(sel_dist, base_r * 0.65, 1.5);
        let sr_outer = ring_line(sel_dist, base_r * 1.15 * pulse, 1.3);
        let sr_glow = exp(-abs(sel_dist - base_r * 0.65) / (base_r * 0.35)) * 0.30;
        let sel_a = clamp(sr_inner * 0.92 + sr_outer * 0.62 + sr_glow, 0.0, 0.95);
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
        // Subtle radial speckle modulation
        let grain = 0.88 + 0.12 * sin(r * 18.0 - v.phase + cos(ang * 4.0) * 1.5);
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

struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) col: vec4<f32>,
}

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) col: vec4<f32>,
}

fn to_output_space(srgb: vec3<f32>, is_srgb: f32) -> vec3<f32> {
    if (is_srgb > 0.5) {
        return pow(max(srgb, vec3<f32>(0.0)), vec3<f32>(2.2));
    }
    return srgb;
}

@vertex
fn vs(v: VIn) -> VOut {
    return VOut(u.vp * vec4<f32>(v.pos, 1.0), v.col);
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    return vec4<f32>(to_output_space(v.col.rgb, u.faction_tint.w), v.col.a);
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
}

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) col: vec4<f32>,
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
    return VOut(u.vp * vec4<f32>(world, 1.0), q, inst.inst_col);
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    let r = length(v.local);
    if (r > 1.0) {
        discard;
    }
    // Crisp glowing center dot + outer ring
    let dot_a = smoothstep(0.45, 0.15, r);
    let ring_a = smoothstep(0.98, 0.80, r) * smoothstep(0.55, 0.72, r);
    let a = clamp(dot_a * 0.9 + ring_a * 0.75, 0.0, 1.0) * v.col.a;
    if (a < 0.02) {
        discard;
    }
    return vec4<f32>(to_output_space(v.col.rgb, u.faction_tint.w), a);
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

    stem_vb: wgpu::Buffer,
    foot_ib: wgpu::Buffer,
    halo_ib: wgpu::Buffer,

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
        let halo_vbl = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<HaloInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x3,
                1 => Float32,
                2 => Float32x4,
                3 => Float32,
                4 => Float32
            ],
        }];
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

        // 4. Elevation stem lines pipeline
        let stem_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d_stem_wgsl"),
            source: wgpu::ShaderSource::Wgsl(STEM_SHADER.into()),
        });
        let stem_vbl = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<StemVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
        }];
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
                topology: wgpu::PrimitiveTopology::LineList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(rev_z_no_write.clone()),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 4. Instanced ecliptic foot markers pipeline
        let foot_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("3d_foot_wgsl"),
            source: wgpu::ShaderSource::Wgsl(FOOT_SHADER.into()),
        });
        let foot_vbl = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<FootInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Float32x4],
        }];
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
            depth_stencil: Some(rev_z_no_write),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        let stem_vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("3d_stem_vb"),
            size: (MAX_STEM_VERTS * std::mem::size_of::<StemVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let foot_ib = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("3d_foot_ib"),
            size: (MAX_FOOT_INSTANCES * std::mem::size_of::<FootInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let halo_ib = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("3d_halo_ib"),
            size: (MAX_HALO_INSTANCES * std::mem::size_of::<HaloInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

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
            stem_vb,
            foot_ib,
            halo_ib,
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
        let sel_ring_r = (self.params.distance * 0.045).clamp(2.5, 40.0);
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

        let halo_count = self.params.halos.len().min(MAX_HALO_INSTANCES);
        if halo_count > 0 {
            queue.write_buffer(
                &scene.halo_ib,
                0,
                bytemuck::cast_slice(&self.params.halos[..halo_count]),
            );
        }

        let stem_count = self.params.stems.len().min(MAX_STEM_VERTS);
        if stem_count > 0 {
            queue.write_buffer(
                &scene.stem_vb,
                0,
                bytemuck::cast_slice(&self.params.stems[..stem_count]),
            );
        }

        let foot_count = self.params.feet.len().min(MAX_FOOT_INSTANCES);
        if foot_count > 0 {
            queue.write_buffer(
                &scene.foot_ib,
                0,
                bytemuck::cast_slice(&self.params.feet[..foot_count]),
            );
        }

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
            pass.set_vertex_buffer(0, scene.halo_ib.slice(..));
            pass.draw(0..6, 0..halo_count as u32);
        }

        // 4. Instanced ecliptic foot markers
        if foot_count > 0 {
            pass.set_pipeline(&scene.foot_pipeline);
            pass.set_bind_group(0, Some(&scene.frame_bg), &[]);
            pass.set_vertex_buffer(0, scene.foot_ib.slice(..));
            pass.draw(0..6, 0..foot_count as u32);
        }

        // 5. Elevation drop-lines (stems)
        if stem_count >= 2 {
            pass.set_pipeline(&scene.stem_pipeline);
            pass.set_bind_group(0, Some(&scene.frame_bg), &[]);
            pass.set_vertex_buffer(0, scene.stem_vb.slice(..));
            pass.draw(0..stem_count as u32, 0..1);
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
        assert_eq!(std::mem::size_of::<StemVertex>(), 28);
        assert_eq!(std::mem::size_of::<FootInstance>(), 32);
        assert_eq!(std::mem::size_of::<HaloInstance>(), 48);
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
        }))
        .ok()
        .or_else(|| {
            pollster_block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: true,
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
        // Upload sample stem + foot data and exercise all 4 offscreen pipelines
        let sample_stems = [
            StemVertex {
                pos: [0.0, 20.0, 0.0],
                color: [0.2, 0.7, 1.0, 0.8],
            },
            StemVertex {
                pos: [0.0, 0.0, 0.0],
                color: [0.2, 0.7, 1.0, 0.2],
            },
        ];
        let sample_feet = [FootInstance {
            pos: [0.0, 0.0, 0.0],
            radius: 2.0,
            color: [0.2, 0.7, 1.0, 0.8],
        }];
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
        queue.write_buffer(&scene.stem_vb, 0, bytemuck::cast_slice(&sample_stems));
        queue.write_buffer(&scene.foot_ib, 0, bytemuck::cast_slice(&sample_feet));
        queue.write_buffer(&scene.halo_ib, 0, bytemuck::cast_slice(&sample_halos));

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
            pass.set_vertex_buffer(0, scene.halo_ib.slice(..));
            pass.draw(0..6, 0..2);
            pass.set_pipeline(&scene.foot_pipeline);
            pass.set_vertex_buffer(0, scene.foot_ib.slice(..));
            pass.draw(0..6, 0..1);
            pass.set_pipeline(&scene.stem_pipeline);
            pass.set_vertex_buffer(0, scene.stem_vb.slice(..));
            pass.draw(0..2, 0..1);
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
        use std::task::{Context, Poll, Wake, Waker};
        struct NoopWake;
        impl Wake for NoopWake {
            fn wake(self: std::sync::Arc<Self>) {}
        }
        let waker = Waker::from(std::sync::Arc::new(NoopWake));
        let mut cx = Context::from_waker(&waker);
        let mut fut = std::pin::pin!(fut);
        loop {
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(val) => return val,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }
}

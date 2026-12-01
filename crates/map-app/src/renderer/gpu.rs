//! Real-time 3D tactical holotable renderer (`wgpu 29`).
//!
//! Renders into an offscreen 4× MSAA color + Reversed-Z `Depth32Float` render
//! target inside `CallbackTrait::prepare()` and composites the resolved texture
//! into `egui`'s render pass in `CallbackTrait::paint()`.
//!
//! Sub-passes:
//!   1. Procedural deep-space skybox (multi-layer starfield + subtle faction
//!      nebula mist + radial vignette).
//!   2. Analytic `fwidth`-antialiased XZ tactical ecliptic grid, concentric
//!      range rings, cardinal axes, and X4-inspired sector boundary hexagon.
//!   3. Reversed-Z depth-tested 3D elevation drop-lines (stems) + glowing
//!      ecliptic foot markers & selected-object holo-beacon ring.

use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu;
use eframe::egui_wgpu::wgpu;
use glam::{Mat4, Vec3};

const MSAA_SAMPLES: u32 = 4;
const MAX_STEM_VERTS: usize = 32_768; // 16k elevation stems
const MAX_FOOT_INSTANCES: usize = 8_192;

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
        // Subtle galactic band + faction-tinted nebula cloud
        let band = exp(-abs(ray.y + 0.12 * sin(ray.x * 2.2)) * 3.8);
        let n1 = fbm(ray * 3.2 + vec3<f32>(1.7, 0.3, -2.1));
        let n2 = fbm(ray * 6.5 - vec3<f32>(0.9, 2.4, 1.1));
        let nebula = smoothstep(0.42, 0.86, n1 * 0.72 + n2 * 0.28);
        let faction_col = mix(vec3<f32>(0.18, 0.45, 0.75), u.faction_tint.rgb, 0.55);
        col += faction_col * nebula * (0.045 + 0.055 * band);
        col += vec3<f32>(0.08, 0.14, 0.24) * band * n2 * 0.06;

        // Multi-layer procedural starfield
        col += star_layer(ray, 95.0, 0.965) * 0.75;
        col += star_layer(ray, 190.0, 0.975) * 0.48;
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

    var rgb = vec3<f32>(0.0);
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

        let minor_col = vec3<f32>(0.16, 0.24, 0.38);
        let major_col = vec3<f32>(0.24, 0.38, 0.58);

        let minor_a_val = minor_a * 0.20 * env;
        let major_a_val = max(major_a, major_b) * 0.34 * env;

        rgb += minor_col * minor_a_val + major_col * major_a_val;
        alpha = max(alpha, minor_a_val + major_a_val);

        // Subtle cardinal crosshairs (+Z North highlighted in tactical cyan)
        let fw_x = max(fwidth(rel.x), 1e-4);
        let fw_z = max(fwidth(rel.y), 1e-4);
        let axis_ns = (1.0 - smoothstep(0.6 * fw_x, 1.7 * fw_x, abs(rel.x))) * env;
        let axis_ew = (1.0 - smoothstep(0.6 * fw_z, 1.7 * fw_z, abs(rel.y))) * env;
        let north_boost = select(0.28, 0.55, rel.y > 0.0);
        let axis_ns_col = select(vec3<f32>(0.32, 0.44, 0.64), vec3<f32>(0.22, 0.74, 0.97), rel.y > 0.0);
        rgb = mix(rgb, axis_ns_col, axis_ns * north_boost);
        rgb = mix(rgb, vec3<f32>(0.32, 0.44, 0.64), axis_ew * 0.26);
        alpha = max(alpha, max(axis_ns * north_boost, axis_ew * 0.26));

        // Concentric radar range rings (0.38R, 0.72R, 1.05R)
        let r1 = ring_line(dist, sec_r * 0.38, 1.0);
        let r2 = ring_line(dist, sec_r * 0.72, 1.05);
        let r3 = ring_line(dist, sec_r * 1.05, 1.15);
        let rings = max(r1 * 0.24, max(r2 * 0.30, r3 * 0.36)) * horizon_fade;
        let ring_col = vec3<f32>(0.24, 0.68, 0.92);
        rgb = mix(rgb, ring_col, rings);
        alpha = max(alpha, rings);

        // X4-inspired Sector Boundary Hexagon with subtle faction glow
        let hs = hex_sdf(rel, hex_r);
        let h_fw = max(fwidth(hs), 1e-4);
        let hex_edge = (1.0 - smoothstep(0.9 * h_fw, 2.3 * h_fw, abs(hs))) * horizon_fade;
        let hex_glow = exp(-abs(hs) / (sec_r * 0.035)) * 0.14 * horizon_fade;
        let hex_tint = mix(vec3<f32>(0.22, 0.74, 0.97), u.faction_tint.rgb, 0.45);
        rgb = mix(rgb, hex_tint, clamp(hex_edge * 0.72 + hex_glow, 0.0, 1.0));
        alpha = max(alpha, clamp(hex_edge * 0.68 + hex_glow, 0.0, 0.85));
    }

    // Selected-entity animated ecliptic holo-beacon ring
    if (u.flags.z > 0.5) {
        let sel_rel = v.world_xz - u.selected_pos.xz;
        let sel_dist = length(sel_rel);
        let base_r = max(u.selected_pos.w, 2.0);
        let pulse = 1.0 + 0.08 * sin(u.cam_forward.w * 3.5);
        let sr_inner = ring_line(sel_dist, base_r * 0.65, 1.5);
        let sr_outer = ring_line(sel_dist, base_r * 1.15 * pulse, 1.3);
        let sr_glow = exp(-abs(sel_dist - base_r * 0.65) / (base_r * 0.35)) * 0.28;
        let sel_a = clamp(sr_inner * 0.92 + sr_outer * 0.60 + sr_glow, 0.0, 0.95);
        let sel_col = vec3<f32>(0.984, 0.749, 0.141); // theme::SELECTION amber-gold
        rgb = mix(rgb, sel_col, sel_a);
        alpha = max(alpha, sel_a);
    }

    if (alpha < 0.004) {
        discard;
    }
    return vec4<f32>(to_output_space(rgb, u.faction_tint.w), clamp(alpha, 0.0, 0.95));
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
    stem_pipeline: wgpu::RenderPipeline,
    foot_pipeline: wgpu::RenderPipeline,

    stem_vb: wgpu::Buffer,
    foot_ib: wgpu::Buffer,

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

        // 3. Elevation stem lines pipeline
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
            stem_pipeline,
            foot_pipeline,
            stem_vb,
            foot_ib,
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
        };
        queue.write_buffer(&scene.frame_buf, 0, bytemuck::bytes_of(&uniforms));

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

        // 3. Instanced ecliptic foot markers
        if foot_count > 0 {
            pass.set_pipeline(&scene.foot_pipeline);
            pass.set_bind_group(0, Some(&scene.frame_bg), &[]);
            pass.set_vertex_buffer(0, scene.foot_ib.slice(..));
            pass.draw(0..6, 0..foot_count as u32);
        }

        // 4. Elevation drop-lines (stems)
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
        queue.write_buffer(&scene.stem_vb, 0, bytemuck::cast_slice(&sample_stems));
        queue.write_buffer(&scene.foot_ib, 0, bytemuck::cast_slice(&sample_feet));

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

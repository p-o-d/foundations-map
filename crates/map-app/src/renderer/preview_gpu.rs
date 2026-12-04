//! Isolated 3D Model Preview renderer (`wgpu 29`).
//!
//! Renders a single selected ship, station, or static object mesh inside an
//! offscreen 4× MSAA color + Reversed-Z `Depth32Float` render target during
//! `CallbackTrait::prepare()`, then blits the resolved texture into `egui`'s
//! render pass during `CallbackTrait::paint()`.
//!
//! Completely decoupled from the main 3D holotable (`gpu.rs`): owns its own
//! `PreviewGpuScene` resource, offscreen targets, single cached `u32`-indexed
//! mesh buffer, and 3-pass studio pipeline:
//!   1. `preview_bg_pipeline` — fullscreen radial obsidian studio backdrop with
//!      subtle faction tint glow and vignette.
//!   2. `preview_mesh_pipeline` — canonical unit-sphere normalized double-sided
//!      studio-lit metallic hull with Reversed-Z depth test/write, `@builtin(front_facing)`
//!      normal flip, `dpdx`/`dpdy` flat-normal fallback, dual Blinn-Phong specular,
//!      and Fresnel grazing rim.
//!   3. `preview_stage_pipeline` — translucent horizontal holographic turntable
//!      pedestal seated just below normalized `bounds_min.y`, with `fwidth`-antialiased
//!      concentric calibration rings, hairline crosshairs, and soft contact shadow,
//!      depth-tested against the hull.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu;
use eframe::egui_wgpu::wgpu;
use glam::{Mat4, Vec3};

const DEFAULT_MSAA_SAMPLES: u32 = 4;
const MAX_OFFSCREEN_DIM: u32 = 4096;
const OFFSCREEN_BUCKET_PX: u32 = 128;

fn normalize_msaa_samples(sample_count: u32) -> u32 {
    if sample_count >= 4 { 4 } else { 1 }
}

fn bucket_offscreen_dim(dim: u32, max_dim: u32) -> u32 {
    let cap = max_dim.max(1);
    let clamped = dim.clamp(1, cap);
    (clamped.saturating_add(OFFSCREEN_BUCKET_PX - 1) & !(OFFSCREEN_BUCKET_PX - 1)).clamp(1, cap)
}

fn should_reallocate_targets(
    current_tex: Option<(u32, u32)>,
    req_w: u32,
    req_h: u32,
    max_dim: u32,
) -> bool {
    let Some((tex_w, tex_h)) = current_tex else {
        return true;
    };
    if req_w > tex_w || req_h > tex_h {
        return true;
    }
    let req_area = u64::from(req_w) * u64::from(req_h);
    let tex_area = u64::from(tex_w) * u64::from(tex_h);
    if req_area * 2 < tex_area {
        let new_w = bucket_offscreen_dim(req_w, max_dim);
        let new_h = bucket_offscreen_dim(req_h, max_dim);
        return new_w != tex_w || new_h != tex_h;
    }
    false
}

#[inline]
fn f32_key_bits(v: f32) -> u32 {
    if v == 0.0 { 0 } else { v.to_bits() }
}

fn check_mesh_buffer_limits(
    vertex_count: usize,
    index_count: usize,
    max_buffer_size: u64,
) -> Result<(u64, u64), &'static str> {
    let usable_indices = (index_count / 3) * 3;
    if vertex_count == 0 || usable_indices == 0 {
        return Err("mesh has no drawable triangles");
    }
    if usable_indices > u32::MAX as usize {
        return Err("index count exceeds u32::MAX");
    }
    let vert_bytes = (vertex_count as u64)
        .checked_mul(std::mem::size_of::<PreviewVertex>() as u64)
        .ok_or("vertex buffer byte size overflow")?;
    let idx_bytes = (usable_indices as u64)
        .checked_mul(std::mem::size_of::<u32>() as u64)
        .ok_or("index buffer byte size overflow")?;
    let vb_size = vert_bytes
        .checked_add(3)
        .map(|n| n & !3)
        .ok_or("vertex buffer aligned size overflow")?;
    let ib_size = idx_bytes
        .checked_add(3)
        .map(|n| n & !3)
        .ok_or("index buffer aligned size overflow")?;
    if vb_size == 0 || ib_size == 0 {
        return Err("buffer size is zero");
    }
    if vb_size > max_buffer_size {
        return Err("vertex buffer exceeds device max_buffer_size");
    }
    if ib_size > max_buffer_size {
        return Err("index buffer exceeds device max_buffer_size");
    }
    Ok((vb_size, ib_size))
}

/// Default hero 3/4 orbit yaw (radians).
pub const DEFAULT_PREVIEW_YAW: f32 = 2.45;
/// Default hero 3/4 orbit pitch (radians).
pub const DEFAULT_PREVIEW_PITCH: f32 = 0.36;
/// Default zoom multiplier (`1.0` = canonical unit-sphere framing).
pub const DEFAULT_PREVIEW_ZOOM: f32 = 1.0;
/// Gentle turntable rotation speed (radians/sec) when `auto_spin` is enabled.
pub const AUTO_SPIN_RAD_PER_SEC: f32 = 0.20;

const MAX_PITCH_RAD: f32 = 80.0_f32 * std::f32::consts::PI / 180.0;
const MIN_ZOOM: f32 = 0.38;
const MAX_ZOOM: f32 = 2.2;
const MIN_DISTANCE: f32 = 1.2;
const MAX_DISTANCE: f32 = 6.5;
const FOV_Y_RAD: f32 = 40.0_f32 * std::f32::consts::PI / 180.0;
const FIT_MARGIN: f32 = 1.15;
const NEAR_PLANE: f32 = 0.05;
const STAGE_Y_OFFSET: f32 = 0.08;

// ── Public Data Types ──────────────────────────────────────────────────────

/// Packed 24-byte vertex for 3D model preview meshes (`pos` + `normal`).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct PreviewVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
}

/// CPU-side 3D model preview geometry using `u32` indices so large ships and
/// station assemblies (>65k vertices) never overflow `u16`.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct PreviewMeshData {
    pub vertices: Vec<PreviewVertex>,
    pub indices: Vec<u32>,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
}

#[allow(dead_code)]
impl PreviewMeshData {
    /// Compute canonical unit-sphere normalization `(model_matrix, stage_y)` for
    /// this mesh's axis-aligned bounding box.
    ///
    /// Maps `(bounds_min + bounds_max) * 0.5` to the origin and scales by
    /// `1.0 / radius` where `radius = ((bounds_max - bounds_min) * 0.5).length().max(0.01)`,
    /// placing the entire bounding box strictly inside the unit sphere `r = 1.0`.
    /// `stage_y` places the turntable pedestal `0.08` normalized units below
    /// the normalized lowest point `(bounds_min.y - center.y) / radius`.
    pub fn normalization_transform(&self) -> (Mat4, f32) {
        normalization_from_bounds(self.bounds_min, self.bounds_max)
    }
}

/// Compute canonical unit-sphere normalization `(model_matrix, stage_y)` from
/// an arbitrary AABB `(bounds_min, bounds_max)`.
#[allow(dead_code)]
pub fn normalization_from_bounds(bounds_min: Vec3, bounds_max: Vec3) -> (Mat4, f32) {
    if !bounds_min.is_finite() || !bounds_max.is_finite() {
        return (Mat4::IDENTITY, -1.0 - STAGE_Y_OFFSET);
    }
    let lo = bounds_min.min(bounds_max);
    let hi = bounds_min.max(bounds_max);
    let center = (lo + hi) * 0.5;
    let radius = ((hi - lo) * 0.5).length().max(0.01);
    let model = Mat4::from_scale(Vec3::splat(1.0 / radius)) * Mat4::from_translation(-center);
    let stage_y = (lo.y - center.y) / radius - STAGE_Y_OFFSET;
    (model, stage_y)
}

/// Turntable orbit camera operating in canonical unit-sphere space around the origin.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewCamera {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub auto_spin: bool,
}

impl Default for PreviewCamera {
    fn default() -> Self {
        Self {
            yaw: DEFAULT_PREVIEW_YAW,
            pitch: DEFAULT_PREVIEW_PITCH,
            zoom: DEFAULT_PREVIEW_ZOOM,
            auto_spin: true,
        }
    }
}

#[allow(dead_code)]
impl PreviewCamera {
    /// Apply angular orbit deltas `(dx, dy)` in radians (yaw, pitch).
    /// Clamps pitch to `±80°` and pauses `auto_spin`.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        if dx.is_finite() {
            self.yaw = (self.yaw + dx).rem_euclid(std::f32::consts::TAU);
        }
        if dy.is_finite() {
            self.pitch = (self.pitch + dy).clamp(-MAX_PITCH_RAD, MAX_PITCH_RAD);
        }
        self.auto_spin = false;
    }

    /// Multiply `zoom` by `factor` (`< 1.0` zooms in, `> 1.0` zooms out),
    /// clamping `zoom` to `[0.38, 2.2]`.
    pub fn zoom_by(&mut self, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// Restore the hero 3/4 view (`yaw = 2.45`, `pitch = 0.36`, `zoom = 1.0`)
    /// and resume gentle turntable rotation (`0.20 rad/s`).
    pub fn reset(&mut self) {
        self.yaw = DEFAULT_PREVIEW_YAW;
        self.pitch = DEFAULT_PREVIEW_PITCH;
        self.zoom = DEFAULT_PREVIEW_ZOOM;
        self.auto_spin = true;
    }

    /// Advance the gentle turntable by `dt` seconds when `auto_spin` is enabled.
    /// Returns `true` if the camera rotated and another frame should be scheduled.
    pub fn tick(&mut self, dt: f32) -> bool {
        if !self.auto_spin {
            return false;
        }
        if dt.is_finite() && dt > 0.0 {
            let clamped = dt.clamp(0.0, 0.1);
            self.yaw =
                (self.yaw + AUTO_SPIN_RAD_PER_SEC * clamped).rem_euclid(std::f32::consts::TAU);
        }
        true
    }

    /// Effective unit-sphere camera distance for `aspect`, clamped to `[1.2, 6.5]`.
    pub fn distance_for_aspect(&self, aspect: f32) -> f32 {
        let safe_aspect = if aspect.is_finite() {
            aspect.max(0.01)
        } else {
            1.0
        };
        let fit_dist = (1.0 / (FOV_Y_RAD * 0.5).tan()) * FIT_MARGIN / safe_aspect.min(1.0);
        let z = if self.zoom.is_finite() {
            self.zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            DEFAULT_PREVIEW_ZOOM
        };
        (fit_dist * z).clamp(MIN_DISTANCE, MAX_DISTANCE)
    }

    /// Compute Left-Handed Y-up infinite Reversed-Z `(view_proj, eye)` for `aspect`.
    ///
    /// Uses `glam::camera::lh::view::look_at_mat4` and 40° vertical FOV
    /// `perspective_infinite_reverse` (`near = 0.05`), matching `camera.rs` & `gpu.rs`.
    pub fn view_proj_eye(&self, aspect: f32) -> (Mat4, Vec3) {
        let safe_aspect = if aspect.is_finite() {
            aspect.max(0.01)
        } else {
            1.0
        };
        let dist = self.distance_for_aspect(safe_aspect);
        let pitch = self.pitch.clamp(-MAX_PITCH_RAD, MAX_PITCH_RAD);
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        let eye = Vec3::new(cp * sy, sp, cp * cy) * dist;
        let view = glam::camera::lh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
        let proj = glam::camera::lh::proj::directx::perspective_infinite_reverse(
            FOV_Y_RAD,
            safe_aspect,
            NEAR_PLANE,
        );
        (proj * view, eye)
    }
}

/// Per-frame parameters passed from the preview card UI into `PreviewCallback`.
#[allow(dead_code)]
pub struct PreviewRenderParams {
    pub mesh_id: u64,
    pub mesh: Arc<PreviewMeshData>,
    pub camera: PreviewCamera,
    pub faction_tint: [f32; 3],
    pub is_wreck: bool,
    pub viewport_px: [u32; 2],
}

/// `egui_wgpu` paint callback rendering the selected 3D preview model.
#[allow(dead_code)]
pub struct PreviewCallback {
    pub params: PreviewRenderParams,
}

// ── Shared GPU Uniforms (16-byte aligned for WGSL) ─────────────────────────

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PreviewUniforms {
    vp: [[f32; 4]; 4],
    model: [[f32; 4]; 4],
    eye: [f32; 4],          // xyz = camera eye in unit-sphere space, w = distance
    faction_tint: [f32; 4], // rgb = faction tint (sRGB 0..1), w = is_srgb (0.0 or 1.0)
    flags: [f32; 4],        // x = is_wreck (0.0 or 1.0), y = stage_y, z = aspect, w = unused
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
struct BlitUniforms {
    uv_scale: [f32; 2], // [active_w / tex_w, active_h / tex_h]
    uv_max: [f32; 2],   // [(active_w - 0.5) / tex_w, (active_h - 0.5) / tex_h]
}

impl BlitUniforms {
    fn from_dims(active_w: u32, active_h: u32, tex_w: u32, tex_h: u32) -> Self {
        let aw = active_w.max(1) as f32;
        let ah = active_h.max(1) as f32;
        let tw = tex_w.max(1) as f32;
        let th = tex_h.max(1) as f32;
        Self {
            uv_scale: [aw / tw, ah / th],
            uv_max: [((aw - 0.5).max(0.5)) / tw, ((ah - 0.5).max(0.5)) / th],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PreviewRenderKey {
    mesh_id: u64,
    yaw_bits: u32,
    pitch_bits: u32,
    zoom_bits: u32,
    faction_tint_bits: [u32; 3],
    is_wreck: bool,
    viewport_px: [u32; 2],
}

impl PreviewRenderKey {
    fn from_params(params: &PreviewRenderParams, active_viewport_px: [u32; 2]) -> Self {
        Self {
            mesh_id: params.mesh_id,
            yaw_bits: f32_key_bits(params.camera.yaw),
            pitch_bits: f32_key_bits(params.camera.pitch),
            zoom_bits: f32_key_bits(params.camera.zoom),
            faction_tint_bits: [
                f32_key_bits(params.faction_tint[0]),
                f32_key_bits(params.faction_tint[1]),
                f32_key_bits(params.faction_tint[2]),
            ],
            is_wreck: params.is_wreck,
            viewport_px: active_viewport_px,
        }
    }
}

// ── WGSL Shaders ───────────────────────────────────────────────────────────

const PREVIEW_BG_SHADER: &str = r#"
struct PreviewUniforms {
    vp: mat4x4<f32>,
    model: mat4x4<f32>,
    eye: vec4<f32>,
    faction_tint: vec4<f32>,
    flags: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: PreviewUniforms;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
}

@vertex
fn vs(@builtin(vertex_index) idx: u32) -> VOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    let p = pos[idx];
    return VOut(vec4<f32>(p, 0.0, 1.0), p);
}

fn to_output_space(srgb: vec3<f32>, is_srgb: f32) -> vec3<f32> {
    if (is_srgb > 0.5) {
        return pow(max(srgb, vec3<f32>(0.0)), vec3<f32>(2.2));
    }
    return srgb;
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    let ndc = v.ndc;
    // Slightly elevated studio spotlight center behind the ship
    let radial = vec2<f32>(ndc.x * 0.90, ndc.y - 0.06);
    let r2 = dot(radial, radial);

    // Obsidian radial gradient: #060910 edge -> #0E1626 studio center
    let edge_col = vec3<f32>(0.0235, 0.0353, 0.0627);
    let center_col = vec3<f32>(0.0549, 0.0863, 0.1490);
    let center_glow = exp(-r2 * 1.45);
    var col = mix(edge_col, center_col, center_glow);

    // Subtle ~8% faction_tint studio glow (desaturated toward WRECK_SLATE for wrecks)
    let raw_tint = clamp(u.faction_tint.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let wreck_slate = vec3<f32>(0.580, 0.639, 0.722);
    let tint = mix(raw_tint, wreck_slate, u.flags.x * 0.75);
    col += tint * (0.08 * exp(-r2 * 1.85));

    // Gentle radial vignette focusing attention on the previewed vessel
    let vig = 1.0 - smoothstep(0.50, 1.90, dot(ndc, ndc)) * 0.34;
    col *= vig;

    return vec4<f32>(to_output_space(col, u.faction_tint.w), 1.0);
}
"#;

const PREVIEW_STAGE_SHADER: &str = r#"
struct PreviewUniforms {
    vp: mat4x4<f32>,
    model: mat4x4<f32>,
    eye: vec4<f32>,
    faction_tint: vec4<f32>,
    flags: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: PreviewUniforms;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local_xz: vec2<f32>,
}

@vertex
fn vs(@builtin(vertex_index) idx: u32) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    let extent = 1.55;
    let xz = corners[idx] * extent;
    let stage_y = u.flags.y;
    let world = vec4<f32>(xz.x, stage_y, xz.y, 1.0);
    return VOut(u.vp * world, xz);
}

fn to_output_space(srgb: vec3<f32>, is_srgb: f32) -> vec3<f32> {
    if (is_srgb > 0.5) {
        return pow(max(srgb, vec3<f32>(0.0)), vec3<f32>(2.2));
    }
    return srgb;
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    let p = v.local_xz;
    let r = length(p);

    // Compute all screen-space derivatives in uniform control flow
    let fw_r = max(fwidth(r), 1e-4);
    let fw_x = max(fwidth(p.x), 1e-4);
    let fw_z = max(fwidth(p.y), 1e-4);

    let outer_fade = 1.0 - smoothstep(1.18, 1.48, r);
    let view_dir = normalize(u.eye.xyz - vec3<f32>(p.x, u.flags.y, p.y));
    let edge_fade = smoothstep(0.02, 0.16, abs(view_dir.y));

    // fwidth-antialiased concentric calibration rings at r = 0.65 and r = 1.05
    let d_inner = abs(r - 0.65);
    let ring_inner = 1.0 - smoothstep(0.55 * fw_r, 1.65 * fw_r, d_inner);
    let d_outer = abs(r - 1.05);
    let ring_outer = 1.0 - smoothstep(0.65 * fw_r, 1.75 * fw_r, d_outer);

    // Hairline cardinal crosshairs extending cleanly across the calibration disc
    let cross_env = smoothstep(0.10, 0.24, r) * (1.0 - smoothstep(1.06, 1.18, r));
    let axis_x = (1.0 - smoothstep(0.45 * fw_z, 1.45 * fw_z, abs(p.y))) * cross_env;
    let axis_z = (1.0 - smoothstep(0.45 * fw_x, 1.45 * fw_x, abs(p.x))) * cross_env;
    let crosshair = max(axis_x, axis_z);

    // Subtle soft disc floor halo inside the outer ring
    let disc_glow = (1.0 - smoothstep(0.0, 1.05, r)) * 0.045;

    // Muted theme::ACCENT (#38BDF8) holographic lines in 18-26% alpha band
    let accent = vec3<f32>(0.220, 0.741, 0.973);
    let line_alpha = clamp(
        (ring_inner * 0.21 + ring_outer * 0.26 + crosshair * 0.18 + disc_glow)
            * outer_fade
            * edge_fade,
        0.0,
        0.30,
    );

    // Soft radial contact shadow directly beneath the normalized hull
    let shadow_alpha = exp(-r * r * 2.4) * 0.42 * outer_fade * edge_fade;
    let shadow_rgb = vec3<f32>(0.008, 0.012, 0.022);

    // Porter-Duff over: holographic ACCENT rings over soft dark contact shadow
    let out_a = line_alpha + shadow_alpha * (1.0 - line_alpha);
    if (out_a < 0.003) {
        discard;
    }
    let out_rgb = (accent * line_alpha + shadow_rgb * shadow_alpha * (1.0 - line_alpha)) / out_a;

    return vec4<f32>(to_output_space(out_rgb, u.faction_tint.w), out_a);
}
"#;

const PREVIEW_MESH_SHADER: &str = r#"
struct PreviewUniforms {
    vp: mat4x4<f32>,
    model: mat4x4<f32>,
    eye: vec4<f32>,
    faction_tint: vec4<f32>,
    flags: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: PreviewUniforms;

struct VertIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
}

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
}

fn to_output_space(srgb: vec3<f32>, is_srgb: f32) -> vec3<f32> {
    if (is_srgb > 0.5) {
        return pow(max(srgb, vec3<f32>(0.0)), vec3<f32>(2.2));
    }
    return srgb;
}

@vertex
fn vs(v: VertIn) -> VOut {
    let world_pos = (u.model * vec4<f32>(v.pos, 1.0)).xyz;
    // Uniform scale + translation preserves normal direction; pass raw normal
    // so fs can detect zero/missing normals (dot(n, n) < 0.01).
    return VOut(u.vp * vec4<f32>(world_pos, 1.0), world_pos, v.normal);
}

@fragment
fn fs(v: VOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    // Compute screen-space derivatives in uniform control flow for flat-normal fallback
    let dx = dpdx(v.world_pos);
    let dy = dpdy(v.world_pos);
    let face_cross = cross(dx, dy);
    let face_len2 = dot(face_cross, face_cross);
    let flat_n = select(
        vec3<f32>(0.0, 1.0, 0.0),
        face_cross * inverseSqrt(face_len2),
        face_len2 > 1e-12,
    );

    let to_eye = u.eye.xyz - v.world_pos;
    let V = normalize(to_eye);

    let n_len2 = dot(v.normal, v.normal);
    var N: vec3<f32>;
    if (n_len2 < 0.01) {
        // Belt-and-suspenders flat shading for normal-less mod meshes
        N = select(flat_n, -flat_n, dot(flat_n, V) < 0.0);
    } else {
        N = v.normal * inverseSqrt(n_len2);
        if (!front_facing) {
            N = -N;
        }
    }

    // Studio camera-aligned light rig so hero key/fill stay balanced as the
    // turntable spins or the user orbits around the model.
    let cam_dir = normalize(u.eye.xyz);
    let up_ref = vec3<f32>(0.0, 1.0, 0.0);
    let raw_right = cross(up_ref, -cam_dir);
    let right_len2 = dot(raw_right, raw_right);
    let cam_right = select(
        vec3<f32>(1.0, 0.0, 0.0),
        raw_right * inverseSqrt(right_len2),
        right_len2 > 1e-6,
    );

    let L_key = normalize(cam_right * 0.56 + up_ref * 0.72 + cam_dir * 0.41);
    let L_fill = normalize(-cam_right * 0.72 - up_ref * 0.26 + cam_dir * 0.64);

    let ndl_key = max(dot(N, L_key), 0.0);
    let ndl_fill = max(dot(N, L_fill), 0.0);

    let is_wreck = u.flags.x > 0.5;
    let raw_tint = clamp(u.faction_tint.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let accent = vec3<f32>(0.220, 0.741, 0.973);
    let wreck_slate = vec3<f32>(0.580, 0.639, 0.722);

    // Brushed titanium-slate hull base + 12% faction_tint (desaturated when wreck)
    let titanium_base = vec3<f32>(0.38, 0.44, 0.54);
    let wreck_base = mix(titanium_base, wreck_slate * 0.68, 0.65);
    let albedo = select(
        mix(titanium_base, raw_tint, 0.12),
        mix(wreck_base, wreck_slate * 0.60, 0.35),
        is_wreck,
    );

    // Obsidian-to-zenith hemisphere ambient + warm-white key + cool lower-left fill
    let hemi = mix(
        vec3<f32>(0.11, 0.15, 0.23),
        vec3<f32>(0.35, 0.44, 0.59),
        N.y * 0.5 + 0.5,
    );
    let key_col = vec3<f32>(1.0, 0.98, 0.94) * select(1.06, 0.78, is_wreck);
    let fill_col = vec3<f32>(0.36, 0.54, 0.80) * 0.44;

    // Dual Blinn-Phong specular: crisp metallic highlight (pow 48) + broad sheen (pow 10)
    let H = normalize(L_key + V);
    let ndh = max(dot(N, H), 0.0);
    let spec_crisp = pow(ndh, 48.0) * select(0.64, 0.22, is_wreck);
    let spec_sheen = pow(ndh, 10.0) * select(0.18, 0.08, is_wreck);
    let spec_col = mix(vec3<f32>(0.90, 0.95, 1.0), raw_tint, select(0.14, 0.0, is_wreck));
    let spec = spec_col * (spec_crisp + spec_sheen);

    // Crisp Fresnel grazing rim tinted mix(ACCENT, faction_tint, 0.55)
    let ndv = clamp(abs(dot(N, V)), 0.0, 1.0);
    let fresnel = pow(1.0 - ndv, 2.8);
    let rim_col = select(
        mix(accent, raw_tint, 0.55),
        mix(wreck_slate, accent, 0.25),
        is_wreck,
    );
    let rim = rim_col * fresnel * select(0.48, 0.28, is_wreck);

    var rgb = albedo * (hemi + key_col * ndl_key + fill_col * ndl_fill) + spec + rim;
    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.08));

    return vec4<f32>(to_output_space(rgb, u.faction_tint.w), 1.0);
}
"#;

const PREVIEW_BLIT_SHADER: &str = r#"
struct BlitUniforms {
    uv_scale: vec2<f32>,
    uv_max: vec2<f32>,
}
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_samp: sampler;
@group(0) @binding(2) var<uniform> blit: BlitUniforms;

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
    let scaled_uv = clamp(v.uv * blit.uv_scale, vec2<f32>(0.0), blit.uv_max);
    return textureSample(src_tex, src_samp, scaled_uv);
}
"#;

// ── Dedicated Offscreen MSAA/1× + Reversed-Z Render Targets ────────────────

struct PreviewOffscreenTargets {
    tex_width: u32,
    tex_height: u32,
    active_width: u32,
    active_height: u32,
    msaa_color_view: Option<wgpu::TextureView>,
    resolve_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    #[allow(dead_code)]
    blit_bind_group: wgpu::BindGroup,
}

impl PreviewOffscreenTargets {
    #[allow(clippy::too_many_arguments)]
    fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        sample_count: u32,
        blit_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        blit_buf: &wgpu::Buffer,
        tex_width: u32,
        tex_height: u32,
        active_width: u32,
        active_height: u32,
    ) -> Self {
        let size = wgpu::Extent3d {
            width: tex_width.max(1),
            height: tex_height.max(1),
            depth_or_array_layers: 1,
        };

        let msaa_color_view = if sample_count > 1 {
            let msaa_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("preview_msaa_color"),
                size,
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            Some(msaa_tex.create_view(&Default::default()))
        } else {
            None
        };

        let resolve_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("preview_resolve_color"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("preview_depth"),
            size,
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });

        let resolve_view = resolve_tex.create_view(&Default::default());
        let depth_view = depth_tex.create_view(&Default::default());

        let blit_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("preview_blit_bg"),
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
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: blit_buf.as_entire_binding(),
                },
            ],
        });

        Self {
            tex_width: size.width,
            tex_height: size.height,
            active_width: active_width.clamp(1, size.width),
            active_height: active_height.clamp(1, size.height),
            msaa_color_view,
            resolve_view,
            depth_view,
            blit_bind_group,
        }
    }
}

// ── Single Uploaded Preview Mesh (u32 indices) ─────────────────────────────

struct GpuPreviewMesh {
    vb: wgpu::Buffer,
    ib: wgpu::Buffer,
    index_count: u32,
}

impl GpuPreviewMesh {
    fn upload(device: &wgpu::Device, mesh: &PreviewMeshData) -> Option<Self> {
        let usable_indices = (mesh.indices.len() / 3) * 3;
        if mesh.vertices.is_empty() || usable_indices == 0 {
            return None;
        }

        let max_buf = device.limits().max_buffer_size;
        let (vb_size, ib_size) = match check_mesh_buffer_limits(
            mesh.vertices.len(),
            mesh.indices.len(),
            max_buf,
        ) {
            Ok(sizes) => sizes,
            Err(reason) => {
                eprintln!(
                    "[preview_gpu] skipping preview mesh upload ({reason}: verts={}, indices={}, max_buffer_size={max_buf})",
                    mesh.vertices.len(),
                    mesh.indices.len(),
                );
                return None;
            }
        };

        let vert_bytes = bytemuck::cast_slice(&mesh.vertices);
        let vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview_mesh_vb"),
            size: vb_size,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: true,
        });
        vb.slice(..vert_bytes.len() as u64)
            .get_mapped_range_mut()
            .expect("preview vertex buffer mapped at creation")
            .copy_from_slice(vert_bytes);
        vb.unmap();

        let idx_bytes = bytemuck::cast_slice(&mesh.indices[..usable_indices]);
        let ib = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview_mesh_ib"),
            size: ib_size,
            usage: wgpu::BufferUsages::INDEX,
            mapped_at_creation: true,
        });
        ib.slice(..idx_bytes.len() as u64)
            .get_mapped_range_mut()
            .expect("preview index buffer mapped at creation")
            .copy_from_slice(idx_bytes);
        ib.unmap();

        Some(Self {
            vb,
            ib,
            index_count: usable_indices as u32,
        })
    }
}

// ── Isolated Preview GPU Scene Resource ────────────────────────────────────

/// Dedicated `wgpu` resource registered in `egui_wgpu::CallbackResources`
/// alongside `GpuScene`. Completely isolated from the main 3D sector renderer.
pub struct PreviewGpuScene {
    target_format: wgpu::TextureFormat,
    sample_count: u32,
    uniform_buf: wgpu::Buffer,
    uniform_bg: wgpu::BindGroup,

    preview_bg_pipeline: wgpu::RenderPipeline,
    preview_stage_pipeline: wgpu::RenderPipeline,
    preview_mesh_pipeline: wgpu::RenderPipeline,

    blit_bgl: wgpu::BindGroupLayout,
    blit_sampler: wgpu::Sampler,
    blit_buf: wgpu::Buffer,
    #[allow(dead_code)]
    blit_pipeline: wgpu::RenderPipeline,

    uploaded: Option<(u64, Option<GpuPreviewMesh>)>,
    targets: Option<PreviewOffscreenTargets>,
    last_render_key: Option<PreviewRenderKey>,
    last_blit_dims: Option<(u32, u32, u32, u32)>,
}

#[allow(dead_code)]
impl PreviewGpuScene {
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        Self::new_with_samples(device, target_format, DEFAULT_MSAA_SAMPLES)
    }

    pub fn new_with_samples(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        sample_count: u32,
    ) -> Self {
        let sample_count = normalize_msaa_samples(sample_count);

        let uniform_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("preview_uniform_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(
                        std::mem::size_of::<PreviewUniforms>() as u64,
                    ),
                },
                count: None,
            }],
        });

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview_uniform_buf"),
            size: std::mem::size_of::<PreviewUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let uniform_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("preview_uniform_bg"),
            layout: &uniform_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            }],
        });

        let scene_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("preview_scene_layout"),
            bind_group_layouts: &[Some(&uniform_bgl)],
            immediate_size: 0,
        });

        let msaa_state = wgpu::MultisampleState {
            count: sample_count,
            mask: !0,
            alpha_to_coverage_enabled: false,
        };

        let rev_z_always_no_write = wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        };

        let rev_z_no_write = wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };

        let rev_z_write = wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };

        // 1. Studio backdrop pipeline
        let bg_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("preview_bg_wgsl"),
            source: wgpu::ShaderSource::Wgsl(PREVIEW_BG_SHADER.into()),
        });
        let preview_bg_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("preview_bg_pipeline"),
            layout: Some(&scene_layout),
            vertex: wgpu::VertexState {
                module: &bg_mod,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &bg_mod,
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

        // 2. Holographic turntable pedestal pipeline
        let stage_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("preview_stage_wgsl"),
            source: wgpu::ShaderSource::Wgsl(PREVIEW_STAGE_SHADER.into()),
        });
        let preview_stage_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("preview_stage_pipeline"),
                layout: Some(&scene_layout),
                vertex: wgpu::VertexState {
                    module: &stage_mod,
                    entry_point: Some("vs"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &stage_mod,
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

        // 3. Studio-lit metallic hull pipeline (double-sided + Reversed-Z depth write)
        let mesh_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("preview_mesh_wgsl"),
            source: wgpu::ShaderSource::Wgsl(PREVIEW_MESH_SHADER.into()),
        });
        let mesh_vbl = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<PreviewVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x3,
                1 => Float32x3
            ],
        })];
        let preview_mesh_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("preview_mesh_pipeline"),
                layout: Some(&scene_layout),
                vertex: wgpu::VertexState {
                    module: &mesh_mod,
                    entry_point: Some("vs"),
                    buffers: &mesh_vbl,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &mesh_mod,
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

        // 4. Fullscreen linear blit pipeline (runs inside egui's 1× main pass)
        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("preview_blit_bgl"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: std::num::NonZeroU64::new(
                            std::mem::size_of::<BlitUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
            ],
        });
        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("preview_blit_layout"),
            bind_group_layouts: &[Some(&blit_bgl)],
            immediate_size: 0,
        });
        let blit_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("preview_blit_wgsl"),
            source: wgpu::ShaderSource::Wgsl(PREVIEW_BLIT_SHADER.into()),
        });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("preview_blit_pipeline"),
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
            label: Some("preview_blit_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let blit_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview_blit_uniform_buf"),
            size: std::mem::size_of::<BlitUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            target_format,
            sample_count,
            uniform_buf,
            uniform_bg,
            preview_bg_pipeline,
            preview_stage_pipeline,
            preview_mesh_pipeline,
            blit_bgl,
            blit_sampler,
            blit_buf,
            blit_pipeline,
            uploaded: None,
            targets: None,
            last_render_key: None,
            last_blit_dims: None,
        }
    }

    /// Drop offscreen render target textures and clear cached render state to
    /// free VRAM when the 3D preview card is hidden, collapsed, or unselected.
    pub fn release_targets(&mut self) {
        self.targets = None;
        self.last_render_key = None;
        self.last_blit_dims = None;
    }

    fn ensure_targets(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
    ) -> (u32, u32) {
        let max_dim = MAX_OFFSCREEN_DIM
            .min(device.limits().max_texture_dimension_2d)
            .max(1);
        let active_w = width.clamp(1, max_dim);
        let active_h = height.clamp(1, max_dim);
        let current_tex = self.targets.as_ref().map(|t| (t.tex_width, t.tex_height));

        if should_reallocate_targets(current_tex, active_w, active_h, max_dim) {
            let tex_w = bucket_offscreen_dim(active_w, max_dim);
            let tex_h = bucket_offscreen_dim(active_h, max_dim);
            self.targets = Some(PreviewOffscreenTargets::new(
                device,
                self.target_format,
                self.sample_count,
                &self.blit_bgl,
                &self.blit_sampler,
                &self.blit_buf,
                tex_w,
                tex_h,
                active_w,
                active_h,
            ));
            self.last_render_key = None;
        } else if let Some(targets) = self.targets.as_mut() {
            targets.active_width = active_w;
            targets.active_height = active_h;
        }

        if let Some(targets) = self.targets.as_ref() {
            let blit_dims = (active_w, active_h, targets.tex_width, targets.tex_height);
            if self.last_blit_dims != Some(blit_dims) {
                let blit_uniforms = BlitUniforms::from_dims(
                    active_w,
                    active_h,
                    targets.tex_width,
                    targets.tex_height,
                );
                queue.write_buffer(&self.blit_buf, 0, bytemuck::bytes_of(&blit_uniforms));
                self.last_blit_dims = Some(blit_dims);
            }
        }
        (active_w, active_h)
    }

    fn ensure_mesh(&mut self, device: &wgpu::Device, mesh_id: u64, mesh: &PreviewMeshData) {
        let already_uploaded = matches!(&self.uploaded, Some((id, _)) if *id == mesh_id);
        if !already_uploaded {
            let gpu_mesh = GpuPreviewMesh::upload(device, mesh);
            self.uploaded = Some((mesh_id, gpu_mesh));
        }
    }

    /// Render the offscreen preview pass if inputs changed since the last render.
    /// Returns `true` when the offscreen pass executed, or `false` if skipped.
    fn prepare_offscreen(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        params: &PreviewRenderParams,
    ) -> bool {
        let [raw_w, raw_h] = params.viewport_px;
        if raw_w == 0 || raw_h == 0 {
            return false;
        }
        let max_dim = MAX_OFFSCREEN_DIM
            .min(device.limits().max_texture_dimension_2d)
            .max(1);
        let active_w = raw_w.clamp(1, max_dim);
        let active_h = raw_h.clamp(1, max_dim);

        let render_key = PreviewRenderKey::from_params(params, [active_w, active_h]);
        let mesh_matches = matches!(&self.uploaded, Some((id, _)) if *id == params.mesh_id);
        if self.targets.is_some() && mesh_matches && self.last_render_key == Some(render_key) {
            return false;
        }

        let (w, h) = self.ensure_targets(device, queue, active_w, active_h);
        self.ensure_mesh(device, params.mesh_id, &params.mesh);

        let aspect = (w as f32) / (h as f32);
        let (vp, eye) = params.camera.view_proj_eye(aspect);
        let (model, stage_y) = params.mesh.normalization_transform();
        let is_srgb = if self.target_format.is_srgb() {
            1.0
        } else {
            0.0
        };

        let uniforms = PreviewUniforms {
            vp: vp.to_cols_array_2d(),
            model: model.to_cols_array_2d(),
            eye: [eye.x, eye.y, eye.z, eye.length()],
            faction_tint: [
                params.faction_tint[0],
                params.faction_tint[1],
                params.faction_tint[2],
                is_srgb,
            ],
            flags: [
                if params.is_wreck { 1.0 } else { 0.0 },
                stage_y,
                aspect,
                0.0,
            ],
        };
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let Some(targets) = self.targets.as_ref() else {
            return false;
        };

        let (color_view, resolve_target, color_store) = match targets.msaa_color_view.as_ref() {
            Some(msaa_view) => (
                msaa_view,
                Some(&targets.resolve_view),
                wgpu::StoreOp::Discard,
            ),
            None => (&targets.resolve_view, None, wgpu::StoreOp::Store),
        };

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("preview_offscreen_studio"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                depth_slice: None,
                resolve_target,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.0235,
                        g: 0.0353,
                        b: 0.0627,
                        a: 1.0,
                    }),
                    store: color_store,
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
        pass.set_viewport(0.0, 0.0, w as f32, h as f32, 0.0, 1.0);
        pass.set_scissor_rect(0, 0, w, h);

        // 1. Studio obsidian radial backdrop
        pass.set_pipeline(&self.preview_bg_pipeline);
        pass.set_bind_group(0, Some(&self.uniform_bg), &[]);
        pass.draw(0..3, 0..1);

        // 2. Opaque studio-lit metallic hull (writes Reversed-Z depth so the
        //    translucent turntable pedestal below depth-tests cleanly from both
        //    above and underneath the ship)
        if let Some((_, Some(gpu_mesh))) = self.uploaded.as_ref()
            && gpu_mesh.index_count > 0
        {
            pass.set_pipeline(&self.preview_mesh_pipeline);
            pass.set_bind_group(0, Some(&self.uniform_bg), &[]);
            pass.set_vertex_buffer(0, gpu_mesh.vb.slice(..));
            pass.set_index_buffer(gpu_mesh.ib.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..gpu_mesh.index_count, 0, 0..1);
        }

        // 3. Holographic turntable pedestal (alpha-blended, Reversed-Z depth tested)
        pass.set_pipeline(&self.preview_stage_pipeline);
        pass.set_bind_group(0, Some(&self.uniform_bg), &[]);
        pass.draw(0..6, 0..1);

        drop(pass);
        self.last_render_key = Some(render_key);
        true
    }
}

impl egui_wgpu::CallbackTrait for PreviewCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(scene) = callback_resources.get_mut::<PreviewGpuScene>() else {
            return vec![];
        };
        scene.prepare_offscreen(device, queue, egui_encoder, &self.params);
        vec![]
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(scene) = callback_resources.get::<PreviewGpuScene>() else {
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

// ── Unit Tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_and_uniform_struct_sizes_and_alignment() {
        assert_eq!(std::mem::size_of::<PreviewVertex>(), 24);
        assert_eq!(std::mem::align_of::<PreviewVertex>(), 4);
        assert_eq!(std::mem::size_of::<PreviewUniforms>(), 176);
        assert_eq!(std::mem::size_of::<PreviewUniforms>() % 16, 0);
    }

    #[test]
    fn preview_camera_defaults_to_hero_three_quarter_view() {
        let cam = PreviewCamera::default();
        assert!((cam.yaw - 2.45).abs() < 1e-6);
        assert!((cam.pitch - 0.36).abs() < 1e-6);
        assert!((cam.zoom - 1.0).abs() < 1e-6);
        assert!(cam.auto_spin);

        // At 4:3 aspect, fit_dist ≈ 3.16
        let d = cam.distance_for_aspect(4.0 / 3.0);
        assert!(
            (d - 3.16).abs() < 0.02,
            "expected ~3.16 unit-sphere distance at 4:3, got {d}"
        );
    }

    #[test]
    fn preview_camera_orbit_clamps_pitch_and_pauses_auto_spin() {
        let mut cam = PreviewCamera::default();
        assert!(cam.auto_spin);

        cam.orbit(0.25, 0.15);
        assert!(!cam.auto_spin, "manual orbit must pause auto_spin");
        assert!((cam.yaw - (DEFAULT_PREVIEW_YAW + 0.25)).abs() < 1e-5);
        assert!((cam.pitch - (DEFAULT_PREVIEW_PITCH + 0.15)).abs() < 1e-5);

        // Extreme upward pitch clamps to +80°
        cam.orbit(0.0, 10.0);
        assert!(
            (cam.pitch - MAX_PITCH_RAD).abs() < 1e-5,
            "expected +80 deg clamp, got {}",
            cam.pitch.to_degrees()
        );

        // Extreme downward pitch clamps to -80°
        cam.orbit(0.0, -20.0);
        assert!(
            (cam.pitch + MAX_PITCH_RAD).abs() < 1e-5,
            "expected -80 deg clamp, got {}",
            cam.pitch.to_degrees()
        );
    }

    #[test]
    fn preview_camera_zoom_clamps_factor_and_effective_distance() {
        let mut cam = PreviewCamera::default();

        // Zoom way in -> zoom clamps to 0.38, effective distance >= 1.2
        cam.zoom_by(0.01);
        assert!((cam.zoom - MIN_ZOOM).abs() < 1e-6);
        assert!(cam.distance_for_aspect(4.0 / 3.0) >= MIN_DISTANCE - 1e-5);

        // Zoom way out -> zoom clamps to 2.2, effective distance <= 6.5
        cam.zoom_by(100.0);
        assert!((cam.zoom - MAX_ZOOM).abs() < 1e-6);
        assert!(cam.distance_for_aspect(4.0 / 3.0) <= MAX_DISTANCE + 1e-5);
        assert!(cam.distance_for_aspect(0.5) <= MAX_DISTANCE + 1e-5);

        // Invalid zoom factors are ignored cleanly
        let before = cam.zoom;
        cam.zoom_by(0.0);
        cam.zoom_by(-2.0);
        cam.zoom_by(f32::NAN);
        assert_eq!(cam.zoom, before);
    }

    #[test]
    fn preview_camera_reset_and_turntable_tick() {
        let mut cam = PreviewCamera::default();
        cam.orbit(1.2, 0.7);
        cam.zoom_by(0.5);
        assert!(!cam.auto_spin);
        assert!(
            !cam.tick(0.05),
            "paused camera must not spin or request tick"
        );

        cam.reset();
        assert!((cam.yaw - DEFAULT_PREVIEW_YAW).abs() < 1e-6);
        assert!((cam.pitch - DEFAULT_PREVIEW_PITCH).abs() < 1e-6);
        assert!((cam.zoom - DEFAULT_PREVIEW_ZOOM).abs() < 1e-6);
        assert!(cam.auto_spin);

        assert!(cam.tick(0.05));
        assert!(
            (cam.yaw - (DEFAULT_PREVIEW_YAW + AUTO_SPIN_RAD_PER_SEC * 0.05)).abs() < 1e-5,
            "expected 0.20 rad/s turntable advance"
        );
    }

    #[test]
    fn preview_camera_view_proj_uses_lh_infinite_reversed_z() {
        let cam = PreviewCamera::default();
        let (vp, eye) = cam.view_proj_eye(4.0 / 3.0);
        assert!(eye.length() >= MIN_DISTANCE && eye.length() <= MAX_DISTANCE);

        // Origin sits at screen center with positive Reversed-Z depth near / dist
        let origin_clip = vp * Vec3::ZERO.extend(1.0);
        assert!(origin_clip.w > 0.0);
        let ndc_x = origin_clip.x / origin_clip.w;
        let ndc_y = origin_clip.y / origin_clip.w;
        let z_origin = origin_clip.z / origin_clip.w;
        assert!(ndc_x.abs() < 1e-4 && ndc_y.abs() < 1e-4);
        assert!(
            (z_origin - NEAR_PLANE / eye.length()).abs() < 1e-4,
            "expected infinite reversed-Z depth near/dist, got {z_origin}"
        );

        // Point closer to the camera has strictly greater Reversed-Z depth
        let closer_pt = eye * 0.5;
        let closer_clip = vp * closer_pt.extend(1.0);
        let z_closer = closer_clip.z / closer_clip.w;
        assert!(
            z_closer > z_origin && z_closer < 1.0,
            "closer point depth {z_closer} must exceed origin depth {z_origin}"
        );

        // Point at near plane maps to z == 1.0
        let forward = (-eye).normalize();
        let near_pt = eye + forward * NEAR_PLANE;
        let near_clip = vp * near_pt.extend(1.0);
        assert!((near_clip.z / near_clip.w - 1.0).abs() < 1e-4);
    }

    #[test]
    fn unit_sphere_normalization_centers_and_fits_extreme_scales() {
        // 10 m fighter offset from origin
        let (m_small, stage_y_small) =
            normalization_from_bounds(Vec3::new(10.0, -2.0, -5.0), Vec3::new(20.0, 4.0, 5.0));
        let center_small = Vec3::new(15.0, 1.0, 0.0);
        assert!(m_small.transform_point3(center_small).length() < 1e-5);
        let corner_small = m_small.transform_point3(Vec3::new(20.0, 4.0, 5.0));
        assert!((corner_small.length() - 1.0).abs() < 1e-5);
        let lowest_small = m_small.transform_point3(Vec3::new(15.0, -2.0, 0.0)).y;
        assert!(
            (stage_y_small - (lowest_small - STAGE_Y_OFFSET)).abs() < 1e-5,
            "pedestal must sit 0.08 below normalized bounds_min.y"
        );

        // 15 km shipyard
        let (m_huge, stage_y_huge) = normalization_from_bounds(
            Vec3::new(-7_500.0, -3_000.0, -6_000.0),
            Vec3::new(7_500.0, 3_000.0, 6_000.0),
        );
        assert!(m_huge.transform_point3(Vec3::ZERO).length() < 1e-5);
        let corner_huge = m_huge.transform_point3(Vec3::new(7_500.0, 3_000.0, 6_000.0));
        assert!((corner_huge.length() - 1.0).abs() < 1e-5);
        assert!(stage_y_huge < 0.0 && stage_y_huge > -1.2);

        // Degenerate zero-volume mesh never produces NaN/Inf
        let (m_deg, stage_y_deg) = normalization_from_bounds(Vec3::splat(42.0), Vec3::splat(42.0));
        assert!(m_deg.is_finite());
        assert!(stage_y_deg.is_finite());
        assert!((stage_y_deg + STAGE_Y_OFFSET).abs() < 1e-5);
    }

    fn sample_unit_cube_mesh(with_normals: bool) -> PreviewMeshData {
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
            (
                [0.0, 0.0, 1.0],
                [
                    [-1.0, -1.0, 1.0],
                    [1.0, -1.0, 1.0],
                    [1.0, 1.0, 1.0],
                    [-1.0, 1.0, 1.0],
                ],
            ),
            (
                [0.0, 0.0, -1.0],
                [
                    [1.0, -1.0, -1.0],
                    [-1.0, -1.0, -1.0],
                    [-1.0, 1.0, -1.0],
                    [1.0, 1.0, -1.0],
                ],
            ),
            (
                [1.0, 0.0, 0.0],
                [
                    [1.0, -1.0, 1.0],
                    [1.0, -1.0, -1.0],
                    [1.0, 1.0, -1.0],
                    [1.0, 1.0, 1.0],
                ],
            ),
            (
                [-1.0, 0.0, 0.0],
                [
                    [-1.0, -1.0, -1.0],
                    [-1.0, -1.0, 1.0],
                    [-1.0, 1.0, 1.0],
                    [-1.0, 1.0, -1.0],
                ],
            ),
            (
                [0.0, 1.0, 0.0],
                [
                    [-1.0, 1.0, 1.0],
                    [1.0, 1.0, 1.0],
                    [1.0, 1.0, -1.0],
                    [-1.0, 1.0, -1.0],
                ],
            ),
            (
                [0.0, -1.0, 0.0],
                [
                    [-1.0, -1.0, -1.0],
                    [1.0, -1.0, -1.0],
                    [1.0, -1.0, 1.0],
                    [-1.0, -1.0, 1.0],
                ],
            ),
        ];
        for (normal, quad) in faces {
            let base = vertices.len() as u32;
            let n = if with_normals {
                normal
            } else {
                [0.0, 0.0, 0.0]
            };
            for pos in quad {
                vertices.push(PreviewVertex { pos, normal: n });
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        PreviewMeshData {
            vertices,
            indices,
            bounds_min: Vec3::splat(-1.0),
            bounds_max: Vec3::splat(1.0),
        }
    }

    #[test]
    fn preview_gpu_scene_compiles_all_wgsl_shaders_when_adapter_available() {
        // Isolate wgpu::Instance initialization in a child invocation of this exact
        // test so running in parallel with `gpu::tests::gpu_scene_compiles_*` never
        // races Mesa/Vulkan's non-thread-safe ICD loader `dlopen`/`dlclose`.
        const IN_PROCESS_ENV: &str = "PREVIEW_GPU_TEST_IN_PROCESS";
        const TEST_PATH: &str = "renderer::preview_gpu::tests::preview_gpu_scene_compiles_all_wgsl_shaders_when_adapter_available";
        if std::env::var_os(IN_PROCESS_ENV).is_none()
            && let Ok(exe) = std::env::current_exe()
        {
            let output = std::process::Command::new(exe)
                .env(IN_PROCESS_ENV, "1")
                .args(["--exact", TEST_PATH, "--nocapture", "--test-threads=1"])
                .output()
                .expect("failed to spawn isolated PreviewGpuScene wgpu test subprocess");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "isolated PreviewGpuScene wgpu test failed (status: {:?})\nstdout:\n{stdout}\nstderr:\n{stderr}",
                output.status
            );
            assert!(
                stdout.contains("1 passed"),
                "isolated PreviewGpuScene wgpu test did not run expected test\nstdout:\n{stdout}\nstderr:\n{stderr}"
            );
            return;
        }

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
        let mut scene = PreviewGpuScene::new(&device, wgpu::TextureFormat::Bgra8UnormSrgb);

        let mesh_normal = Arc::new(sample_unit_cube_mesh(true));
        let mesh_no_normals = Arc::new(sample_unit_cube_mesh(false));

        let params_1 = PreviewRenderParams {
            mesh_id: 1,
            mesh: Arc::clone(&mesh_normal),
            camera: PreviewCamera::default(),
            faction_tint: [0.22, 0.74, 0.97],
            is_wreck: false,
            viewport_px: [496, 376],
        };

        let blit_target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test_preview_blit_target"),
            size: wgpu::Extent3d {
                width: 496,
                height: 376,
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
        assert!(scene.prepare_offscreen(&device, &queue, &mut encoder, &params_1));
        assert_eq!(scene.uploaded.as_ref().map(|(id, _)| *id), Some(1));
        assert_eq!(
            scene.targets.as_ref().map(|t| (
                t.tex_width,
                t.tex_height,
                t.active_width,
                t.active_height
            )),
            Some((512, 384, 496, 376))
        );
        assert!(
            scene
                .targets
                .as_ref()
                .and_then(|t| t.msaa_color_view.as_ref())
                .is_some()
        );

        // Identical frame skips offscreen pass completely via dirty-key cache
        assert!(!scene.prepare_offscreen(&device, &queue, &mut encoder, &params_1));

        // Moderate shrink (>50% of allocated area) reuses existing 512x384 texture without realloc
        let params_hysteresis = PreviewRenderParams {
            mesh_id: 1,
            mesh: Arc::clone(&mesh_normal),
            camera: PreviewCamera::default(),
            faction_tint: [0.22, 0.74, 0.97],
            is_wreck: false,
            viewport_px: [400, 300],
        };
        assert!(scene.prepare_offscreen(&device, &queue, &mut encoder, &params_hysteresis));
        assert_eq!(
            scene.targets.as_ref().map(|t| (
                t.tex_width,
                t.tex_height,
                t.active_width,
                t.active_height
            )),
            Some((512, 384, 400, 300))
        );

        // Verify mesh swap (normal-less wreck) + >50% area shrink path without validation errors
        let params_2 = PreviewRenderParams {
            mesh_id: 2,
            mesh: Arc::clone(&mesh_no_normals),
            camera: PreviewCamera {
                pitch: -0.45, // view from underneath the pedestal
                ..PreviewCamera::default()
            },
            faction_tint: [0.95, 0.45, 0.35],
            is_wreck: true,
            viewport_px: [256, 200],
        };
        assert!(scene.prepare_offscreen(&device, &queue, &mut encoder, &params_2));
        assert_eq!(scene.uploaded.as_ref().map(|(id, _)| *id), Some(2));
        assert_eq!(
            scene.targets.as_ref().map(|t| (
                t.tex_width,
                t.tex_height,
                t.active_width,
                t.active_height
            )),
            Some((256, 256, 256, 200))
        );

        // Verify release_targets drops VRAM targets and invalidates dirty render key
        scene.release_targets();
        assert!(scene.targets.is_none());
        assert!(scene.last_render_key.is_none());
        assert!(scene.prepare_offscreen(&device, &queue, &mut encoder, &params_2));
        assert!(!scene.prepare_offscreen(&device, &queue, &mut encoder, &params_2));

        // Verify empty mesh & zero viewport are handled cleanly without panics or validation errors
        let params_empty = PreviewRenderParams {
            mesh_id: 3,
            mesh: Arc::new(PreviewMeshData {
                vertices: Vec::new(),
                indices: Vec::new(),
                bounds_min: Vec3::ZERO,
                bounds_max: Vec3::ZERO,
            }),
            camera: PreviewCamera::default(),
            faction_tint: [0.22, 0.74, 0.97],
            is_wreck: false,
            viewport_px: [256, 200],
        };
        assert!(scene.prepare_offscreen(&device, &queue, &mut encoder, &params_empty));
        assert_eq!(scene.uploaded.as_ref().map(|(id, _)| *id), Some(3));

        let params_zero_vp = PreviewRenderParams {
            mesh_id: 3,
            mesh: Arc::clone(&mesh_normal),
            camera: PreviewCamera::default(),
            faction_tint: [0.22, 0.74, 0.97],
            is_wreck: false,
            viewport_px: [0, 0],
        };
        assert!(!scene.prepare_offscreen(&device, &queue, &mut encoder, &params_zero_vp));

        // Verify fullscreen blit pass compiles & submits cleanly
        {
            let targets = scene.targets.as_ref().unwrap();
            let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("test_preview_blit_pass"),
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

        // Verify 1× non-MSAA fallback path renders directly to resolve_view without MSAA allocation
        let mut scene_1x =
            PreviewGpuScene::new_with_samples(&device, wgpu::TextureFormat::Bgra8UnormSrgb, 1);
        assert_eq!(scene_1x.sample_count, 1);
        assert!(scene_1x.prepare_offscreen(&device, &queue, &mut encoder, &params_1));
        assert!(
            scene_1x
                .targets
                .as_ref()
                .and_then(|t| t.msaa_color_view.as_ref())
                .is_none(),
            "1x non-MSAA path must not allocate a separate MSAA color texture"
        );
        {
            let targets = scene_1x.targets.as_ref().unwrap();
            let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("test_preview_blit_pass_1x"),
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
            blit_pass.set_pipeline(&scene_1x.blit_pipeline);
            blit_pass.set_bind_group(0, Some(&targets.blit_bind_group), &[]);
            blit_pass.draw(0..3, 0..1);
        }

        queue.submit([encoder.finish()]);
        let err = pollster_block_on(guard.pop());
        assert!(
            err.is_none(),
            "wgpu validation error in PreviewGpuScene: {err:?}"
        );
        eprintln!(
            "[test] PreviewGpuScene validated on adapter: {:?}",
            adapter.get_info().name
        );
    }

    #[test]
    fn blit_uniforms_alignment_and_uv_clamp_math() {
        assert_eq!(std::mem::size_of::<BlitUniforms>(), 16);
        assert_eq!(std::mem::size_of::<BlitUniforms>() % 16, 0);

        let u = BlitUniforms::from_dims(496, 376, 512, 384);
        assert!((u.uv_scale[0] - 496.0 / 512.0).abs() < 1e-6);
        assert!((u.uv_scale[1] - 376.0 / 384.0).abs() < 1e-6);
        assert!((u.uv_max[0] - 495.5 / 512.0).abs() < 1e-6);
        assert!((u.uv_max[1] - 375.5 / 384.0).abs() < 1e-6);
        assert!(u.uv_max[0] < u.uv_scale[0]);
        assert!(u.uv_max[1] < u.uv_scale[1]);

        let u_one = BlitUniforms::from_dims(1, 1, 128, 128);
        assert!((u_one.uv_max[0] - 0.5 / 128.0).abs() < 1e-6);
        assert!((u_one.uv_max[1] - 0.5 / 128.0).abs() < 1e-6);
    }

    #[test]
    fn msaa_sample_normalization_maps_to_1_or_4() {
        assert_eq!(normalize_msaa_samples(0), 1);
        assert_eq!(normalize_msaa_samples(1), 1);
        assert_eq!(normalize_msaa_samples(2), 1);
        assert_eq!(normalize_msaa_samples(3), 1);
        assert_eq!(normalize_msaa_samples(4), 4);
        assert_eq!(normalize_msaa_samples(8), 4);
    }

    #[test]
    fn bucket_dim_and_shrink_hysteresis_prevent_thrashing() {
        assert_eq!(bucket_offscreen_dim(1, 4096), 128);
        assert_eq!(bucket_offscreen_dim(128, 4096), 128);
        assert_eq!(bucket_offscreen_dim(129, 4096), 256);
        assert_eq!(bucket_offscreen_dim(496, 4096), 512);
        assert_eq!(bucket_offscreen_dim(5000, 4096), 4096);
        assert_eq!(bucket_offscreen_dim(3000, 2048), 2048);
        assert_eq!(bucket_offscreen_dim(190, 200), 200);

        // Initial allocation
        assert!(should_reallocate_targets(None, 496, 376, 4096));
        // Same or slightly smaller within 50% area -> no realloc
        assert!(!should_reallocate_targets(Some((512, 384)), 496, 376, 4096));
        assert!(!should_reallocate_targets(Some((512, 384)), 400, 300, 4096));
        // Growing past backing width or height -> realloc
        assert!(should_reallocate_targets(Some((512, 384)), 513, 376, 4096));
        assert!(should_reallocate_targets(Some((512, 384)), 496, 385, 4096));
        // Dropping below 50% area into a smaller bucket -> realloc
        assert!(should_reallocate_targets(Some((512, 384)), 256, 200, 4096));
        // Small viewport whose area is <50% of its own minimal bucket must NOT reallocate endlessly
        assert!(!should_reallocate_targets(Some((128, 128)), 50, 50, 4096));
        assert!(!should_reallocate_targets(Some((256, 256)), 130, 130, 4096));
    }

    #[test]
    fn preview_render_key_stability_and_invalidation() {
        let mesh = Arc::new(sample_unit_cube_mesh(true));
        let base = PreviewRenderParams {
            mesh_id: 42,
            mesh: Arc::clone(&mesh),
            camera: PreviewCamera::default(),
            faction_tint: [0.22, 0.74, 0.97],
            is_wreck: false,
            viewport_px: [496, 376],
        };
        let k0 = PreviewRenderKey::from_params(&base, [496, 376]);
        let k1 = PreviewRenderKey::from_params(&base, [496, 376]);
        assert_eq!(k0, k1);

        // -0.0 and +0.0 normalize identically
        let mut neg_zero = PreviewRenderParams {
            mesh_id: base.mesh_id,
            mesh: Arc::clone(&mesh),
            camera: PreviewCamera {
                yaw: -0.0,
                pitch: 0.0,
                zoom: 1.0,
                auto_spin: false,
            },
            faction_tint: [-0.0, 0.5, 1.0],
            is_wreck: false,
            viewport_px: [496, 376],
        };
        let k_neg = PreviewRenderKey::from_params(&neg_zero, [496, 376]);
        neg_zero.camera.yaw = 0.0;
        neg_zero.faction_tint[0] = 0.0;
        let k_pos = PreviewRenderKey::from_params(&neg_zero, [496, 376]);
        assert_eq!(k_neg, k_pos);

        // Any visual field change invalidates the key
        let mut diff_mesh = PreviewRenderParams {
            mesh_id: 43,
            mesh: Arc::clone(&mesh),
            camera: base.camera,
            faction_tint: base.faction_tint,
            is_wreck: base.is_wreck,
            viewport_px: base.viewport_px,
        };
        assert_ne!(k0, PreviewRenderKey::from_params(&diff_mesh, [496, 376]));

        diff_mesh.mesh_id = 42;
        diff_mesh.camera.yaw += 0.001;
        assert_ne!(k0, PreviewRenderKey::from_params(&diff_mesh, [496, 376]));

        diff_mesh.camera = base.camera;
        diff_mesh.camera.pitch += 0.001;
        assert_ne!(k0, PreviewRenderKey::from_params(&diff_mesh, [496, 376]));

        diff_mesh.camera = base.camera;
        diff_mesh.camera.zoom += 0.01;
        assert_ne!(k0, PreviewRenderKey::from_params(&diff_mesh, [496, 376]));

        diff_mesh.camera = base.camera;
        diff_mesh.faction_tint[1] = 0.5;
        assert_ne!(k0, PreviewRenderKey::from_params(&diff_mesh, [496, 376]));

        diff_mesh.faction_tint = base.faction_tint;
        diff_mesh.is_wreck = true;
        assert_ne!(k0, PreviewRenderKey::from_params(&diff_mesh, [496, 376]));

        diff_mesh.is_wreck = false;
        assert_ne!(k0, PreviewRenderKey::from_params(&diff_mesh, [495, 376]));
    }

    #[test]
    fn mesh_buffer_size_guard_rejects_empty_and_oversized_meshes() {
        // Normal valid cube mesh
        assert_eq!(
            check_mesh_buffer_limits(24, 36, 1024 * 1024),
            Ok((24 * 24, 36 * 4))
        );
        // Empty / <3 indices
        assert!(check_mesh_buffer_limits(0, 36, 1024 * 1024).is_err());
        assert!(check_mesh_buffer_limits(24, 2, 1024 * 1024).is_err());
        // Zero max_buffer_size
        assert!(check_mesh_buffer_limits(24, 36, 0).is_err());
        // Vertex buffer exceeds limit
        assert!(check_mesh_buffer_limits(100, 3, 100 * 24 - 1).is_err());
        assert!(check_mesh_buffer_limits(100, 3, 100 * 24).is_ok());
        // Index buffer exceeds limit
        assert!(check_mesh_buffer_limits(3, 300, 300 * 4 - 1).is_err());
        assert!(check_mesh_buffer_limits(3, 300, 300 * 4).is_ok());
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

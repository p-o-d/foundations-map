use glam::{Mat4, Vec3};

const MIN_DISTANCE: f32 = 2.0;
const MAX_DISTANCE: f32 = 1_500_000.0;
const MAX_PITCH_RAD: f32 = 85.0_f32 * std::f32::consts::PI / 180.0;
const DEFAULT_YAW: f32 = std::f32::consts::PI;
const DEFAULT_PITCH: f32 = 1.15; // ~66° tactical isometric elevation
const TOP_DOWN_PITCH: f32 = 1.46; // ~83.6° near top-down

/// Bounding-box centre of a set of points — the "sector content centre" that
/// `fit_all` frames and that gate arrows point toward. Empty slice → origin.
pub fn content_center(positions: &[Vec3]) -> Vec3 {
    let Some(&first) = positions.first() else {
        return Vec3::ZERO;
    };
    let (mut lo, mut hi) = (first, first);
    for &p in positions {
        lo = lo.min(p);
        hi = hi.max(p);
    }
    (lo + hi) * 0.5
}

/// Compute `(content_center, bounding_radius)` for a slice of 3D points.
/// Empty slice returns `(Vec3::ZERO, 100.0)`.
///
/// Outlier-resistant: when `positions.len() >= 4` and a single outlier sits
/// beyond `3×` the median radius from the componentwise median, uses the
/// 95th-percentile core points so one distant mission object never shrinks the
/// main sector to a dot.
pub fn content_bounds(positions: &[Vec3]) -> (Vec3, f32) {
    if positions.is_empty() {
        return (Vec3::ZERO, 100.0);
    }
    if positions.len() >= 4 {
        let n = positions.len();
        let mut xs: Vec<f32> = positions.iter().map(|p| p.x).collect();
        let mut ys: Vec<f32> = positions.iter().map(|p| p.y).collect();
        let mut zs: Vec<f32> = positions.iter().map(|p| p.z).collect();
        let cmp = |a: &f32, b: &f32| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal);
        xs.sort_by(cmp);
        ys.sort_by(cmp);
        zs.sort_by(cmp);
        let med = Vec3::new(xs[n / 2], ys[n / 2], zs[n / 2]);

        let mut dists: Vec<f32> = positions.iter().map(|p| (*p - med).length()).collect();
        dists.sort_by(cmp);
        let median_r = dists[n / 2].max(1.0);
        let max_r = dists[n - 1];
        if max_r > median_r * 3.0 {
            let p95_idx = (((n - 1) as f32) * 0.95).floor() as usize;
            let cutoff = dists[p95_idx];
            let core: Vec<Vec3> = positions
                .iter()
                .copied()
                .filter(|p| (*p - med).length() <= cutoff + 1e-4)
                .collect();
            if !core.is_empty() {
                let center = content_center(&core);
                let radius = core
                    .iter()
                    .map(|p| (*p - center).length())
                    .fold(0.0f32, f32::max);
                return (center, radius.max(25.0));
            }
        }
    }
    let center = content_center(positions);
    let radius = positions
        .iter()
        .map(|p| (*p - center).length())
        .fold(0.0f32, f32::max);
    (center, radius.max(25.0))
}

/// Shortest signed angular delta from `from` to `to` in `[-π, π]`.
fn shortest_angle_delta(from: f32, to: f32) -> f32 {
    let two_pi = std::f32::consts::TAU;
    let mut d = (to - from) % two_pi;
    if d > std::f32::consts::PI {
        d -= two_pi;
    } else if d < -std::f32::consts::PI {
        d += two_pi;
    }
    d
}

pub struct OrbitCamera {
    pub target: Vec3,
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    /// Active sector radius (in km), used to scale focus-on target distances
    /// proportionally on huge modded sectors.
    sector_radius: f32,

    // Smooth animation goals — `tick(dt)` eases live values toward these.
    goal_target: Vec3,
    goal_distance: f32,
    goal_yaw: f32,
    goal_pitch: f32,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            distance: 100.0,
            // Default yaw = π puts the eye on the -Z (south) side looking north.
            // With the left-handed view/proj below this yields east→right,
            // north(+Z)→up — matching the 2D map + in-game orientation.
            yaw: DEFAULT_YAW,
            pitch: DEFAULT_PITCH,
            sector_radius: 100.0,
            goal_target: Vec3::ZERO,
            goal_distance: 100.0,
            goal_yaw: DEFAULT_YAW,
            goal_pitch: DEFAULT_PITCH,
        }
    }
}

impl OrbitCamera {
    pub fn eye(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        self.target + self.distance * Vec3::new(cp * sy, sp, cp * cy)
    }

    /// Orthonormal camera basis `(right, up, forward)` in X4 left-handed world space.
    pub fn basis(&self) -> (Vec3, Vec3, Vec3) {
        let forward = (self.target - self.eye()).normalize_or_zero();
        // Left-handed: right = up × forward (so with forward = +Z, up = +Y → right = +X East)
        let right = Vec3::Y.cross(forward).normalize_or_zero();
        let up = forward.cross(right).normalize_or_zero();
        (right, up, forward)
    }

    pub fn view_matrix(&self) -> Mat4 {
        // Left-handed to match X4's left-handed engine coords. Using *_rh here
        // mirror-flips the scene (parity flip) relative to the game.
        glam::camera::lh::view::look_at_mat4(self.eye(), self.target, Vec3::Y)
    }

    pub fn proj_matrix(&self, aspect: f32) -> Mat4 {
        let near = (self.distance * 0.0005).clamp(0.1, 20.0);
        glam::camera::lh::proj::directx::perspective(
            60f32.to_radians(),
            aspect.max(0.01),
            near,
            2_000_000.0,
        )
    }

    /// Infinite Reversed-Z left-handed projection for rock-solid GPU depth
    /// precision across sector scales (1 km to 1,500,000 km). Produces identical
    /// `(ndc_x, ndc_y)` screen coordinates to `proj_matrix`.
    pub fn proj_matrix_reversed_z(&self, aspect: f32) -> Mat4 {
        let near = (self.distance * 0.0005).clamp(0.1, 20.0);
        glam::camera::lh::proj::directx::perspective_infinite_reverse(
            60f32.to_radians(),
            aspect.max(0.01),
            near,
        )
    }

    pub fn rotate(&mut self, dyaw: f32, dpitch: f32) {
        self.yaw += dyaw;
        self.pitch = (self.pitch + dpitch).clamp(-MAX_PITCH_RAD, MAX_PITCH_RAD);
        self.goal_yaw = self.yaw;
        self.goal_pitch = self.pitch;
    }

    /// Exponential scroll zoom — positive `delta` zooms in, negative zooms out.
    pub fn zoom(&mut self, delta: f32) {
        let factor = (-delta * 0.12).exp();
        self.distance = (self.distance * factor).clamp(MIN_DISTANCE, MAX_DISTANCE);
        self.goal_distance = self.distance;
    }

    /// Pan `target` on the camera-parallel plane by screen-space pixel delta.
    pub fn pan_screen(&mut self, dx_px: f32, dy_px: f32, viewport_height: f32) {
        let vh = viewport_height.max(1.0);
        let world_per_px = self.distance * 2.0 * 30f32.to_radians().tan() / vh;
        let (right, up, _) = self.basis();
        // Dragging right moves world right → camera target shifts left (-right).
        // Dragging down (+dy_px) moves world down → camera target shifts up (+up).
        let shift = (-right * dx_px + up * dy_px) * world_per_px;
        self.target += shift;
        self.goal_target = self.target;
    }

    /// Smoothly pan `goal_target` along the horizontal XZ ecliptic plane using
    /// keyboard WASD / arrow input (`right_input`, `forward_input` in `[-1, 1]`).
    /// Scales speed with camera distance and lets `tick(dt)` damp the motion.
    pub fn pan_keyboard(&mut self, right_input: f32, forward_input: f32, dt: f32, fast: bool) {
        let len = (right_input * right_input + forward_input * forward_input).sqrt();
        if len < 1e-4 || dt <= 0.0 {
            return;
        }
        let rx = right_input / len.max(1.0);
        let fz = forward_input / len.max(1.0);

        let (right, _, forward) = self.basis();
        let mut horiz_fwd = Vec3::new(forward.x, 0.0, forward.z);
        if horiz_fwd.length_squared() < 1e-5 {
            // Near top-down pitch: derive horizontal forward from camera yaw
            horiz_fwd = Vec3::new(-self.yaw.sin(), 0.0, -self.yaw.cos());
        } else {
            horiz_fwd = horiz_fwd.normalize();
        }
        let horiz_right = Vec3::new(right.x, 0.0, right.z).normalize_or_zero();

        let speed_mul = if fast { 2.3 } else { 1.0 };
        let speed = (self.distance * 0.85).max(12.0) * speed_mul;
        let shift = (horiz_right * rx + horiz_fwd * fz) * (speed * dt.clamp(0.0, 0.1));
        self.goal_target += shift;
    }

    /// Immediate framing (used on initial sector entry & deterministic tests).
    pub fn fit_all(&mut self, positions: &[Vec3]) {
        if positions.is_empty() {
            self.target = Vec3::ZERO;
            self.distance = 100.0;
            self.sector_radius = 100.0;
            self.yaw = DEFAULT_YAW;
            self.pitch = DEFAULT_PITCH;
            self.sync_goals();
            return;
        }
        let (center, radius) = content_bounds(positions);
        self.target = center;
        self.sector_radius = radius;
        self.distance =
            ((radius + 1.0) / 30f32.to_radians().tan() * 1.08).clamp(15.0, MAX_DISTANCE * 0.5);
        self.yaw = DEFAULT_YAW;
        self.pitch = DEFAULT_PITCH;
        self.sync_goals();
    }

    /// Smoothly glide the camera to frame all given positions.
    /// When `reset_angles` is false, preserves the user's current orbit angle.
    pub fn animate_fit_all(&mut self, positions: &[Vec3], reset_angles: bool) {
        if positions.is_empty() {
            self.goal_target = Vec3::ZERO;
            self.goal_distance = 100.0;
            self.sector_radius = 100.0;
        } else {
            let (center, radius) = content_bounds(positions);
            self.goal_target = center;
            self.sector_radius = radius;
            self.goal_distance =
                ((radius + 1.0) / 30f32.to_radians().tan() * 1.08).clamp(15.0, MAX_DISTANCE * 0.5);
        }
        if reset_angles {
            self.goal_yaw = DEFAULT_YAW;
            self.goal_pitch = DEFAULT_PITCH;
        }
    }

    /// Immediate focus around a single point.
    pub fn focus_on(&mut self, point: Vec3) {
        self.target = point;
        self.distance = (self.sector_radius * 0.22).max(35.0);
        self.sync_goals();
    }

    /// Smoothly glide to focus on `point`, scaling target inspection distance
    /// proportionally to the active `sector_radius` (so 2,000+ km modded sectors
    /// never snap harshly into a `[22, 65]` km window).
    pub fn animate_focus_on(&mut self, point: Vec3) {
        self.goal_target = point;
        let min_d = (self.sector_radius * 0.08).max(20.0);
        let max_d = (self.sector_radius * 0.32).max(65.0);
        self.goal_distance = self.distance.clamp(min_d, max_d);
    }

    /// Update the reference sector radius used to scale focus-on distances.
    pub fn set_sector_radius(&mut self, radius: f32) {
        self.sector_radius = radius.max(25.0);
    }

    /// Smoothly animate to a cardinal or tactical preset angle.
    pub fn animate_to_preset(&mut self, yaw: f32, pitch: f32) {
        self.goal_yaw = yaw;
        self.goal_pitch = pitch.clamp(-MAX_PITCH_RAD, MAX_PITCH_RAD);
    }

    /// Preset: near top-down tactical map view (North up).
    pub fn animate_top_down(&mut self) {
        self.animate_to_preset(DEFAULT_YAW, TOP_DOWN_PITCH);
    }

    /// Preset: 3D isometric tactical overview (North-East angled).
    pub fn animate_isometric(&mut self) {
        self.animate_to_preset(DEFAULT_YAW + 0.55, 0.72);
    }

    /// Advance exponential camera damping by `dt` seconds.
    /// Returns `true` if the camera is still moving and another frame should be requested.
    pub fn tick(&mut self, dt: f32) -> bool {
        let dt = dt.clamp(0.0, 0.1);
        let t = 1.0 - (-12.0 * dt).exp();

        let target_diff = self.goal_target - self.target;
        let dist_diff = self.goal_distance - self.distance;
        let yaw_diff = shortest_angle_delta(self.yaw, self.goal_yaw);
        let pitch_diff = self.goal_pitch - self.pitch;

        let pos_eps = (self.distance * 0.0005).max(0.01);
        let dist_eps = (self.distance * 0.001).max(0.02);
        let ang_eps = 0.0008;

        if target_diff.length() < pos_eps
            && dist_diff.abs() < dist_eps
            && yaw_diff.abs() < ang_eps
            && pitch_diff.abs() < ang_eps
        {
            self.target = self.goal_target;
            self.distance = self.goal_distance;
            self.yaw = self.goal_yaw;
            self.pitch = self.goal_pitch;
            return false;
        }

        self.target += target_diff * t;
        self.distance += dist_diff * t;
        self.yaw += yaw_diff * t;
        self.pitch = (self.pitch + pitch_diff * t).clamp(-MAX_PITCH_RAD, MAX_PITCH_RAD);
        true
    }

    /// Returns `true` when the camera has an active smooth transition in progress.
    pub fn is_animating(&self) -> bool {
        let pos_eps = (self.distance * 0.0005).max(0.01);
        let dist_eps = (self.distance * 0.001).max(0.02);
        (self.goal_target - self.target).length() >= pos_eps
            || (self.goal_distance - self.distance).abs() >= dist_eps
            || shortest_angle_delta(self.yaw, self.goal_yaw).abs() >= 0.0008
            || (self.goal_pitch - self.pitch).abs() >= 0.0008
    }

    fn sync_goals(&mut self) {
        self.goal_target = self.target;
        self.goal_distance = self.distance;
        self.goal_yaw = self.yaw;
        self.goal_pitch = self.pitch;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn default_eye_is_above_origin() {
        let cam = OrbitCamera::default();
        let eye = cam.eye();
        assert!(eye.y > 0.0, "eye must be above target");
        assert!(
            (eye - cam.target).length() > 0.0,
            "eye must not be at target"
        );
    }

    #[test]
    fn view_matrix_looks_at_target() {
        let cam = OrbitCamera::default();
        let view = cam.view_matrix();
        let t_view = view.transform_point3(cam.target);
        assert!(
            t_view.z > 0.0,
            "target must be in front (positive z in LH view)"
        );
    }

    #[test]
    fn proj_matrix_maps_center_to_zero() {
        let cam = OrbitCamera::default();
        let proj = cam.proj_matrix(16.0 / 9.0);
        assert!(
            proj.z_axis.w != 0.0,
            "projection must be perspective (non-zero z_axis.w)"
        );
    }

    #[test]
    fn reversed_z_matches_standard_ndc_xy() {
        let cam = OrbitCamera::default();
        let p = Vec3::new(15.0, 8.0, 22.0);
        let view = cam.view_matrix();
        let c1 = cam.proj_matrix(1.6) * view * p.extend(1.0);
        let c2 = cam.proj_matrix_reversed_z(1.6) * view * p.extend(1.0);
        assert!((c1.x / c1.w - c2.x / c2.w).abs() < 1e-4);
        assert!((c1.y / c1.w - c2.y / c2.w).abs() < 1e-4);
        // Reversed-Z maps near → 1, far → 0, so depth is in (0, 1).
        let z_rev = c2.z / c2.w;
        assert!(z_rev > 0.0 && z_rev < 1.0);
    }

    #[test]
    fn rotate_updates_yaw_pitch() {
        let mut cam = OrbitCamera::default();
        let old_yaw = cam.yaw;
        cam.rotate(0.1, 0.0);
        assert!((cam.yaw - old_yaw - 0.1).abs() < 1e-5);
    }

    #[test]
    fn pitch_clamps_to_avoid_gimbal() {
        let mut cam = OrbitCamera::default();
        cam.rotate(0.0, 10.0);
        assert!(cam.pitch <= 85f32.to_radians() + 1e-4);
    }

    #[test]
    fn zoom_changes_distance_and_stays_positive() {
        let mut cam = OrbitCamera::default();
        let old = cam.distance;
        cam.zoom(-1.0);
        assert!(cam.distance > old);
        // Huge positive scroll must never flip distance negative.
        cam.zoom(500.0);
        assert!(cam.distance >= MIN_DISTANCE);
    }

    #[test]
    fn pan_screen_shifts_target_horizontally() {
        let mut cam = OrbitCamera::default();
        let before = cam.target;
        cam.pan_screen(50.0, 0.0, 800.0);
        assert!(cam.target.x < before.x, "dragging right pans target west");
    }

    #[test]
    fn smooth_animation_converges_to_goal() {
        let mut cam = OrbitCamera::default();
        let pt = Vec3::new(80.0, 10.0, -40.0);
        cam.animate_focus_on(pt);
        assert!(cam.is_animating());
        for _ in 0..120 {
            cam.tick(1.0 / 60.0);
        }
        assert!((cam.target - pt).length() < 0.2);
    }

    #[test]
    fn fit_all_centers_on_objects() {
        let mut cam = OrbitCamera::default();
        let pts = vec![Vec3::new(10.0, 0.0, 0.0), Vec3::new(-10.0, 0.0, 0.0)];
        cam.fit_all(&pts);
        assert!((cam.target - Vec3::ZERO).length() < 1e-3);
        assert!(
            cam.distance > 10.0,
            "must be far enough to see ±10 unit spread"
        );
    }

    #[test]
    fn fit_all_empty_resets_to_default() {
        let mut cam = OrbitCamera::default();
        cam.fit_all(&[]);
        assert_eq!(cam.target, Vec3::ZERO);
    }

    #[test]
    fn focus_on_targets_point() {
        let mut cam = OrbitCamera::default();
        let pt = Vec3::new(42.0, 5.0, -17.0);
        cam.focus_on(pt);
        assert!((cam.target - pt).length() < 1e-3);
        assert!(cam.distance > 0.0);
    }

    /// Helper: project a world point to screen NDC (y-up). Returns (ndc_x, ndc_y).
    fn ndc(cam: &OrbitCamera, p: Vec3) -> (f32, f32) {
        let vp = cam.proj_matrix(1.6) * cam.view_matrix();
        let clip = vp * p.extend(1.0);
        (clip.x / clip.w, clip.y / clip.w)
    }

    #[test]
    fn cardinal_directions_map_correctly() {
        // X4 axes: +X east, +Z north, +Y up. Screen: +ndc_x right, +ndc_y up.
        let mut cam = OrbitCamera::default();
        cam.fit_all(&[Vec3::new(100.0, 0.0, 100.0), Vec3::new(-100.0, 0.0, -100.0)]);
        let (nx, ny) = ndc(&cam, Vec3::new(0.0, 0.0, 50.0)); // north
        let (sx, sy) = ndc(&cam, Vec3::new(0.0, 0.0, -50.0)); // south
        let (ex, _ey) = ndc(&cam, Vec3::new(50.0, 0.0, 0.0)); // east
        let (wx, _wy) = ndc(&cam, Vec3::new(-50.0, 0.0, 0.0)); // west
        assert!(ny > 0.0, "north (+Z) must be above center, got ndc_y={ny}");
        assert!(sy < 0.0, "south (-Z) must be below center, got ndc_y={sy}");
        assert!(
            ex > 0.0,
            "east (+X) must be right of center, got ndc_x={ex}"
        );
        assert!(wx < 0.0, "west (-X) must be left of center, got ndc_x={wx}");
        assert!(
            nx.abs() < 0.05 && sx.abs() < 0.05,
            "N/S must stay horizontally centered"
        );
    }

    #[test]
    fn fit_all_centres_on_content_not_origin() {
        let mut cam = OrbitCamera::default();
        cam.fit_all(&[Vec3::new(120.0, 0.0, 140.0), Vec3::new(100.0, 0.0, 160.0)]);
        assert!((cam.target - Vec3::new(110.0, 0.0, 150.0)).length() < 1e-3);
    }

    #[test]
    fn pan_keyboard_moves_smoothly_north_and_east_on_ecliptic() {
        let mut cam = OrbitCamera::default();
        let before = cam.target;
        cam.pan_keyboard(1.0, 1.0, 0.05, false);
        assert!(cam.is_animating(), "keyboard pan should drive smooth goal");
        for _ in 0..60 {
            cam.tick(1.0 / 60.0);
        }
        assert!(cam.target.x > before.x, "D/Right pans east (+X)");
        assert!(cam.target.z > before.z, "W/Up pans north (+Z)");
        assert!(
            (cam.target.y - before.y).abs() < 1e-4,
            "keyboard pan stays on horizontal ecliptic plane"
        );
    }

    #[test]
    fn content_bounds_ignores_single_distant_outlier_and_focus_scales_with_sector_radius() {
        let mut pts: Vec<Vec3> = (0..12)
            .map(|i| {
                let a = (i as f32 / 12.0) * std::f32::consts::TAU;
                Vec3::new(80.0 * a.cos(), 5.0, 80.0 * a.sin())
            })
            .collect();
        // Distant mission outlier 50× farther out than the core cluster.
        pts.push(Vec3::new(4000.0, 0.0, 4000.0));

        let (center, radius) = content_bounds(&pts);
        assert!(
            center.length() < 25.0,
            "outlier must not drag content_center far from core: {center:?}"
        );
        assert!(
            radius < 150.0,
            "outlier must not inflate bounding radius: got {radius}"
        );

        // In a 2,000 km modded sector, animate_focus_on must scale proportionally (not snap to 65 km).
        let mut cam = OrbitCamera::default();
        let huge_pts = [
            Vec3::new(-2000.0, 0.0, 0.0),
            Vec3::new(2000.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 2000.0),
        ];
        cam.fit_all(&huge_pts);
        cam.animate_focus_on(Vec3::new(500.0, 0.0, 200.0));
        assert!(
            cam.goal_distance > 150.0,
            "huge sector focus distance should scale proportionally, got {}",
            cam.goal_distance
        );
    }
}

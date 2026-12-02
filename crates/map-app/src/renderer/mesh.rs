#![allow(dead_code)]

use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub color: [f32; 4],
}

pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u16>,
}

/// Lit 3D mesh vertex with world/object normal and RGBA material color.
///
/// `color[3]` encodes surface emissiveness for the 3D holotable mesh shader:
/// - `1.0`: shaded metallic titanium hull (key/fill lighting + Fresnel rim)
/// - `< 0.99`: luminous accent/emitter strip (`emissive = 1.0 - color[3]`)
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct LitVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub color: [f32; 4],
}

pub struct LitMesh {
    pub vertices: Vec<LitVertex>,
    pub indices: Vec<u16>,
}

pub fn box_mesh(half_extents: [f32; 3], color: [f32; 4]) -> Mesh {
    let [hx, hy, hz] = half_extents;
    let faces: &[[[f32; 3]; 4]] = &[
        [
            [-hx, -hy, -hz],
            [hx, -hy, -hz],
            [hx, hy, -hz],
            [-hx, hy, -hz],
        ], // -Z
        [[-hx, -hy, hz], [-hx, hy, hz], [hx, hy, hz], [hx, -hy, hz]], // +Z
        [
            [-hx, -hy, -hz],
            [-hx, hy, -hz],
            [-hx, hy, hz],
            [-hx, -hy, hz],
        ], // -X
        [[hx, -hy, -hz], [hx, -hy, hz], [hx, hy, hz], [hx, hy, -hz]], // +X
        [
            [-hx, -hy, -hz],
            [-hx, -hy, hz],
            [hx, -hy, hz],
            [hx, -hy, -hz],
        ], // -Y
        [[-hx, hy, -hz], [hx, hy, -hz], [hx, hy, hz], [-hx, hy, hz]], // +Y
    ];
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for face in faces {
        let base = vertices.len() as u16;
        for &pos in face {
            vertices.push(Vertex {
                position: pos,
                color,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Mesh { vertices, indices }
}

/// Lat-long UV sphere.
pub fn sphere_mesh(radius: f32, stacks: u32, slices: u32, color: [f32; 4]) -> Mesh {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for i in 0..=stacks {
        let phi = std::f32::consts::PI * i as f32 / stacks as f32;
        let (sp, cp) = phi.sin_cos();
        for j in 0..=slices {
            let theta = 2.0 * std::f32::consts::PI * j as f32 / slices as f32;
            let (st, ct) = theta.sin_cos();
            vertices.push(Vertex {
                position: [radius * sp * ct, radius * cp, radius * sp * st],
                color,
            });
        }
    }
    for i in 0..stacks {
        for j in 0..slices {
            let a = (i * (slices + 1) + j) as u16;
            let b = a + slices as u16 + 1;
            indices.extend_from_slice(&[a, b, a + 1, b, b + 1, a + 1]);
        }
    }
    Mesh { vertices, indices }
}

/// Flat ring (torus cross-section = 0), oriented in XZ plane.
pub fn ring_mesh(inner: f32, outer: f32, segments: u32, color: [f32; 4]) -> Mesh {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for i in 0..=segments {
        let t = 2.0 * std::f32::consts::PI * i as f32 / segments as f32;
        let (st, ct) = t.sin_cos();
        vertices.push(Vertex {
            position: [inner * ct, 0.0, inner * st],
            color,
        });
        vertices.push(Vertex {
            position: [outer * ct, 0.0, outer * st],
            color,
        });
    }
    for i in 0..segments {
        let b = (i * 2) as u16;
        indices.extend_from_slice(&[b, b + 1, b + 2, b + 1, b + 3, b + 2]);
    }
    Mesh { vertices, indices }
}

// ── Sculpted Lit 3D Gate, Superhighway & Chevron Meshes ────────────────────

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn normalize3(v: [f32; 3]) -> Option<[f32; 3]> {
    let len2 = dot3(v, v);
    if len2 < 1e-12 {
        return None;
    }
    let inv = len2.sqrt().recip();
    Some([v[0] * inv, v[1] * inv, v[2] * inv])
}

#[inline]
fn polar_xy(r: f32, theta: f32, z: f32) -> [f32; 3] {
    let (s, c) = theta.sin_cos();
    [r * c, r * s, z]
}

fn push_tri_outward(mesh: &mut LitMesh, pts: [[f32; 3]; 3], centroid: [f32; 3], color: [f32; 4]) {
    let e1 = sub3(pts[1], pts[0]);
    let e2 = sub3(pts[2], pts[0]);
    let Some(mut n) = normalize3(cross3(e1, e2)) else {
        return;
    };
    let fc = [
        (pts[0][0] + pts[1][0] + pts[2][0]) / 3.0,
        (pts[0][1] + pts[1][1] + pts[2][1]) / 3.0,
        (pts[0][2] + pts[1][2] + pts[2][2]) / 3.0,
    ];
    let flipped = dot3(sub3(fc, centroid), n) < 0.0;
    if flipped {
        n = [-n[0], -n[1], -n[2]];
    }
    let base = mesh.vertices.len() as u16;
    for pos in pts {
        mesh.vertices.push(LitVertex {
            pos,
            normal: n,
            color,
        });
    }
    if flipped {
        mesh.indices.extend_from_slice(&[base, base + 2, base + 1]);
    } else {
        mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
    }
}

fn push_quad_outward(mesh: &mut LitMesh, pts: [[f32; 3]; 4], centroid: [f32; 3], color: [f32; 4]) {
    let e1 = sub3(pts[1], pts[0]);
    let e2 = sub3(pts[2], pts[0]);
    let Some(mut n) = normalize3(cross3(e1, e2)) else {
        return;
    };
    let fc = [
        (pts[0][0] + pts[1][0] + pts[2][0] + pts[3][0]) * 0.25,
        (pts[0][1] + pts[1][1] + pts[2][1] + pts[3][1]) * 0.25,
        (pts[0][2] + pts[1][2] + pts[2][2] + pts[3][2]) * 0.25,
    ];
    let flipped = dot3(sub3(fc, centroid), n) < 0.0;
    if flipped {
        n = [-n[0], -n[1], -n[2]];
    }
    let base = mesh.vertices.len() as u16;
    for pos in pts {
        mesh.vertices.push(LitVertex {
            pos,
            normal: n,
            color,
        });
    }
    if flipped {
        mesh.indices
            .extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
    } else {
        mesh.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// Push a closed 6-face tapered hexahedron (prism/strut) between `base_q` and `tip_q`.
/// `face_colors` order: `[base, tip, side0, side1, side2, side3]`.
fn push_hexahedron(
    mesh: &mut LitMesh,
    base_q: [[f32; 3]; 4],
    tip_q: [[f32; 3]; 4],
    face_colors: [[f32; 4]; 6],
) {
    let mut centroid = [0.0f32; 3];
    for p in base_q.iter().chain(tip_q.iter()) {
        centroid[0] += p[0];
        centroid[1] += p[1];
        centroid[2] += p[2];
    }
    centroid[0] *= 0.125;
    centroid[1] *= 0.125;
    centroid[2] *= 0.125;

    push_quad_outward(
        mesh,
        [base_q[0], base_q[3], base_q[2], base_q[1]],
        centroid,
        face_colors[0],
    );
    push_quad_outward(mesh, tip_q, centroid, face_colors[1]);
    for i in 0..4 {
        let j = (i + 1) % 4;
        push_quad_outward(
            mesh,
            [base_q[i], base_q[j], tip_q[j], tip_q[i]],
            centroid,
            face_colors[2 + i],
        );
    }
}

/// Sweep a closed 2D `(radius, z)` chamfered cross-section around the Z axis in the XY plane.
/// Each entry `(r, z, edge_color)` defines a cross-section corner and the color of the
/// beveled face from that corner to the next corner (with crisp cross-section crease normals
/// and smooth radial normals).
fn push_beveled_ring(
    mesh: &mut LitMesh,
    radial_segs: u32,
    z_offset: f32,
    profile: &[(f32, f32, [f32; 4])],
) {
    let n = profile.len();
    if n < 3 || radial_segs < 3 {
        return;
    }
    let inv_n = 1.0 / n as f32;
    let rc: f32 = profile.iter().map(|p| p.0).sum::<f32>() * inv_n;
    let zc: f32 = profile.iter().map(|p| p.1).sum::<f32>() * inv_n;

    for k in 0..n {
        let (r0, z0, col) = profile[k];
        let (r1, z1, _) = profile[(k + 1) % n];
        let dr = r1 - r0;
        let dz = z1 - z0;
        let len = (dr * dr + dz * dz).sqrt();
        if len < 1e-6 {
            continue;
        }
        let mut nr = dz / len;
        let mut nz = -dr / len;
        let mr = 0.5 * (r0 + r1) - rc;
        let mz = 0.5 * (z0 + z1) - zc;
        if nr * mr + nz * mz < 0.0 {
            nr = -nr;
            nz = -nz;
        }

        let base = mesh.vertices.len() as u16;
        for i in 0..=radial_segs {
            let theta = std::f32::consts::TAU * (i as f32) / (radial_segs as f32);
            let (st, ct) = theta.sin_cos();
            let normal = [nr * ct, nr * st, nz];
            mesh.vertices.push(LitVertex {
                pos: [r0 * ct, r0 * st, z0 + z_offset],
                normal,
                color: col,
            });
            mesh.vertices.push(LitVertex {
                pos: [r1 * ct, r1 * st, z1 + z_offset],
                normal,
                color: col,
            });
        }
        for i in 0..radial_segs {
            let b = base + (i * 2) as u16;
            mesh.indices
                .extend_from_slice(&[b, b + 1, b + 2, b + 1, b + 3, b + 2]);
        }
    }
}

/// Sculpted X4 Jumpgate 3D mesh centered at origin, lying in the XY plane with
/// portal normal along `+Z` and unit main ring outer radius `1.0`.
///
/// Features a 36-segment chamfered octagonal titanium-slate torus ring with
/// luminous inner portal rim emitters, 4 swept outer pylon docking nacelles at
/// diagonal angles, and 4 compact cardinal stabilizer clamps.
pub fn jumpgate_mesh() -> LitMesh {
    let mut mesh = LitMesh {
        vertices: Vec::with_capacity(1400),
        indices: Vec::with_capacity(3200),
    };

    let hull_dark = [0.15, 0.19, 0.27, 1.0];
    let hull_main = [0.21, 0.26, 0.35, 1.0];
    let hull_bevel = [0.31, 0.38, 0.49, 1.0];
    let rim_glow_soft = [0.44, 0.66, 0.86, 0.55];
    let rim_glow_hot = [0.52, 0.78, 0.96, 0.28];

    // 10-segment chamfered torus cross-section (outer r = 1.00, inner portal r = 0.78)
    let profile: [(f32, f32, [f32; 4]); 10] = [
        (1.00, -0.09, hull_main),     // outer rim band
        (1.00, 0.09, hull_bevel),     // front outer chamfer
        (0.94, 0.16, hull_main),      // front face
        (0.84, 0.16, rim_glow_soft),  // front inner emitter bevel
        (0.79, 0.09, rim_glow_hot),   // inner upper groove
        (0.78, 0.04, rim_glow_hot),   // inner core emitter strip
        (0.78, -0.04, rim_glow_hot),  // inner lower groove
        (0.79, -0.09, rim_glow_soft), // back inner emitter bevel
        (0.84, -0.16, hull_main),     // back face
        (0.94, -0.16, hull_bevel),    // back outer chamfer
    ];
    push_beveled_ring(&mut mesh, 36, 0.0, &profile);

    // 4 iconic X4 outer pylon fins / docking nacelles at 45°, 135°, 225°, 315°
    for i in 0..4 {
        let theta = (i as f32 + 0.5) * std::f32::consts::FRAC_PI_2;

        // Armored shoulder collar clasping the main torus
        let da_base = 0.145_f32;
        let da_mid = 0.115_f32;
        let collar_base = [
            polar_xy(0.92, theta - da_base, -0.19),
            polar_xy(0.92, theta + da_base, -0.19),
            polar_xy(0.92, theta + da_base, 0.19),
            polar_xy(0.92, theta - da_base, 0.19),
        ];
        let collar_mid = [
            polar_xy(1.11, theta - da_mid, -0.21),
            polar_xy(1.11, theta + da_mid, -0.21),
            polar_xy(1.11, theta + da_mid, 0.21),
            polar_xy(1.11, theta - da_mid, 0.21),
        ];
        push_hexahedron(
            &mut mesh,
            collar_base,
            collar_mid,
            [
                hull_dark, hull_bevel, hull_dark, hull_bevel, hull_dark, hull_bevel,
            ],
        );

        // Swept tapered outer nacelle blade extending to r = 1.34 with forward/aft sweep
        let da_tip = 0.055_f32;
        let fin_tip = [
            polar_xy(1.34, theta - da_tip, -0.25),
            polar_xy(1.34, theta + da_tip, -0.25),
            polar_xy(1.34, theta + da_tip, 0.25),
            polar_xy(1.34, theta - da_tip, 0.25),
        ];
        push_hexahedron(
            &mut mesh,
            collar_mid,
            fin_tip,
            [
                hull_dark,
                rim_glow_soft,
                hull_main,
                hull_bevel,
                hull_main,
                hull_bevel,
            ],
        );

        // Luminous inner/outer energy spine strips inset on +Z and -Z faces of the pylon
        for z_sign in [-1.0_f32, 1.0_f32] {
            let da_s0 = 0.042_f32;
            let da_s1 = 0.026_f32;
            let z_in = z_sign * 0.175;
            let z_out = z_sign * 0.235;
            let strip_base = [
                polar_xy(0.84, theta - da_s0, z_in),
                polar_xy(0.84, theta + da_s0, z_in),
                polar_xy(0.84, theta + da_s0, z_in + z_sign * 0.028),
                polar_xy(0.84, theta - da_s0, z_in + z_sign * 0.028),
            ];
            let strip_tip = [
                polar_xy(1.22, theta - da_s1, z_out),
                polar_xy(1.22, theta + da_s1, z_out),
                polar_xy(1.22, theta + da_s1, z_out + z_sign * 0.024),
                polar_xy(1.22, theta - da_s1, z_out + z_sign * 0.024),
            ];
            push_hexahedron(&mut mesh, strip_base, strip_tip, [rim_glow_hot; 6]);
        }
    }

    // 4 compact cardinal structural clamps at 0°, 90°, 180°, 270°
    for i in 0..4 {
        let theta = (i as f32) * std::f32::consts::FRAC_PI_2;
        let da0 = 0.085_f32;
        let da1 = 0.062_f32;
        let clamp_in = [
            polar_xy(0.95, theta - da0, -0.175),
            polar_xy(0.95, theta + da0, -0.175),
            polar_xy(0.95, theta + da0, 0.175),
            polar_xy(0.95, theta - da0, 0.175),
        ];
        let clamp_out = [
            polar_xy(1.09, theta - da1, -0.125),
            polar_xy(1.09, theta + da1, -0.125),
            polar_xy(1.09, theta + da1, 0.125),
            polar_xy(1.09, theta - da1, 0.125),
        ];
        push_hexahedron(
            &mut mesh,
            clamp_in,
            clamp_out,
            [
                hull_dark, hull_bevel, hull_main, hull_bevel, hull_main, hull_bevel,
            ],
        );
    }

    mesh
}

/// Sculpted X4 Superhighway Accelerator 3D mesh centered at origin, lying in
/// the XY plane with portal normal along `+Z` and unit outer radius `1.0`.
///
/// Features twin coaxial beveled accelerator rings offset along `±Z` connected
/// by 3 tri-symmetric longitudinal truss ribs with emerald-teal inner emitter rails.
pub fn superhighway_mesh() -> LitMesh {
    let mut mesh = LitMesh {
        vertices: Vec::with_capacity(1600),
        indices: Vec::with_capacity(3800),
    };

    let hull_dark = [0.13, 0.20, 0.24, 1.0];
    let hull_main = [0.18, 0.27, 0.31, 1.0];
    let hull_bevel = [0.27, 0.39, 0.44, 1.0];
    let emit_soft = [0.24, 0.74, 0.66, 0.55];
    let emit_hot = [0.28, 0.84, 0.74, 0.28];

    // Front coaxial accelerator ring (+Z = +0.25, outer r = 1.00, inner r = 0.80)
    let front_profile: [(f32, f32, [f32; 4]); 8] = [
        (1.00, -0.055, hull_main),
        (1.00, 0.055, hull_bevel),
        (0.95, 0.100, hull_main),
        (0.85, 0.100, emit_soft),
        (0.80, 0.048, emit_hot),
        (0.80, -0.048, emit_hot),
        (0.85, -0.100, emit_soft),
        (0.95, -0.100, hull_bevel),
    ];
    push_beveled_ring(&mut mesh, 36, 0.25, &front_profile);

    // Rear coaxial accelerator ring (-Z = -0.25, slightly tapered outer r = 0.95, inner r = 0.78)
    let rear_profile: [(f32, f32, [f32; 4]); 8] = [
        (0.95, -0.055, hull_main),
        (0.95, 0.055, hull_bevel),
        (0.90, 0.095, hull_main),
        (0.82, 0.095, emit_soft),
        (0.78, 0.045, emit_hot),
        (0.78, -0.045, emit_hot),
        (0.82, -0.095, emit_soft),
        (0.90, -0.095, hull_bevel),
    ];
    push_beveled_ring(&mut mesh, 36, -0.25, &rear_profile);

    // 3 sleek tri-symmetric longitudinal truss ribs at 90°, 210°, 330°
    for i in 0..3 {
        let theta = std::f32::consts::FRAC_PI_2 + (i as f32) * (std::f32::consts::TAU / 3.0);
        let da_rib = 0.085_f32;
        let da_tip = 0.042_f32;

        // Main longitudinal outer keel bridging rear (-0.32) to front (+0.32)
        let keel_rear = [
            polar_xy(0.92, theta - da_rib, -0.32),
            polar_xy(0.92, theta + da_rib, -0.32),
            polar_xy(1.13, theta + da_rib * 0.72, -0.30),
            polar_xy(1.13, theta - da_rib * 0.72, -0.30),
        ];
        let keel_front = [
            polar_xy(0.96, theta - da_rib, 0.32),
            polar_xy(0.96, theta + da_rib, 0.32),
            polar_xy(1.17, theta + da_rib * 0.72, 0.30),
            polar_xy(1.17, theta - da_rib * 0.72, 0.30),
        ];
        push_hexahedron(
            &mut mesh,
            keel_rear,
            keel_front,
            [
                hull_dark, hull_bevel, hull_dark, hull_main, hull_bevel, hull_main,
            ],
        );

        // Forward tapered accelerator prong tip (+Z = +0.32 -> +0.46)
        let prong_front_tip = [
            polar_xy(0.98, theta - da_tip, 0.46),
            polar_xy(0.98, theta + da_tip, 0.46),
            polar_xy(1.11, theta + da_tip * 0.65, 0.44),
            polar_xy(1.11, theta - da_tip * 0.65, 0.44),
        ];
        push_hexahedron(
            &mut mesh,
            keel_front,
            prong_front_tip,
            [
                hull_dark, emit_soft, hull_main, hull_bevel, hull_bevel, hull_bevel,
            ],
        );

        // Rear tapered stabilizer tip (-Z = -0.32 -> -0.44)
        let prong_rear_tip = [
            polar_xy(0.93, theta - da_tip, -0.44),
            polar_xy(0.93, theta + da_tip, -0.44),
            polar_xy(1.06, theta + da_tip * 0.65, -0.42),
            polar_xy(1.06, theta - da_tip * 0.65, -0.42),
        ];
        push_hexahedron(
            &mut mesh,
            prong_rear_tip,
            keel_rear,
            [
                hull_dark, hull_dark, hull_main, hull_bevel, hull_bevel, hull_bevel,
            ],
        );

        // Luminous emerald-teal inner accelerator emitter rail running between the twin rings
        let da_rail = 0.036_f32;
        let rail_rear = [
            polar_xy(0.84, theta - da_rail, -0.24),
            polar_xy(0.84, theta + da_rail, -0.24),
            polar_xy(0.92, theta + da_rail, -0.24),
            polar_xy(0.92, theta - da_rail, -0.24),
        ];
        let rail_front = [
            polar_xy(0.87, theta - da_rail, 0.24),
            polar_xy(0.87, theta + da_rail, 0.24),
            polar_xy(0.95, theta + da_rail, 0.24),
            polar_xy(0.95, theta - da_rail, 0.24),
        ];
        push_hexahedron(&mut mesh, rail_rear, rail_front, [emit_hot; 6]);
    }

    mesh
}

/// Sculpted 3D swept delta chevron / arrow prism centered at origin and pointing
/// along `+Z`. Placed along gate/superhighway travel vectors to indicate
/// bidirectional jumpgate or one-way superhighway flow in true 3D.
pub fn transit_chevron_mesh() -> LitMesh {
    let mut mesh = LitMesh {
        vertices: Vec::with_capacity(96),
        indices: Vec::with_capacity(144),
    };

    let nose = [0.0, 0.0, 0.58];
    let spine_top = [0.0, 0.13, 0.10];
    let spine_bot = [0.0, -0.13, 0.10];
    let notch_top = [0.0, 0.075, -0.14];
    let notch_bot = [0.0, -0.075, -0.14];

    let lead_edge = [0.84, 0.92, 0.98, 0.26];
    let top_front = [0.72, 0.86, 0.95, 0.36];
    let top_inner = [0.60, 0.78, 0.90, 0.46];
    let bot_front = [0.50, 0.68, 0.82, 0.54];
    let bot_inner = [0.42, 0.58, 0.72, 0.64];
    let wing_cap = [0.34, 0.46, 0.60, 0.75];
    let rear_facet = [0.24, 0.32, 0.44, 0.90];

    for side in [-1.0_f32, 1.0_f32] {
        let wl_top = [side * 0.50, 0.055, -0.26];
        let wl_bot = [side * 0.50, -0.055, -0.26];
        let wt_top = [side * 0.36, 0.042, -0.44];
        let wt_bot = [side * 0.36, -0.042, -0.44];
        let wing_centroid = [side * 0.20, 0.0, -0.04];

        // Upper beveled wing surfaces
        push_tri_outward(
            &mut mesh,
            [nose, spine_top, wl_top],
            wing_centroid,
            top_front,
        );
        push_quad_outward(
            &mut mesh,
            [spine_top, notch_top, wt_top, wl_top],
            wing_centroid,
            top_inner,
        );
        // Lower beveled wing surfaces
        push_tri_outward(
            &mut mesh,
            [nose, wl_bot, spine_bot],
            wing_centroid,
            bot_front,
        );
        push_quad_outward(
            &mut mesh,
            [spine_bot, wl_bot, wt_bot, notch_bot],
            wing_centroid,
            bot_inner,
        );
        // Razor leading-edge chamfer & outer wingtip cap
        push_tri_outward(&mut mesh, [nose, wl_top, wl_bot], wing_centroid, lead_edge);
        push_quad_outward(
            &mut mesh,
            [wl_top, wt_top, wt_bot, wl_bot],
            wing_centroid,
            wing_cap,
        );
        // Trailing rear bevel
        push_quad_outward(
            &mut mesh,
            [notch_top, notch_bot, wt_bot, wt_top],
            wing_centroid,
            rear_facet,
        );
    }

    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_mesh_has_correct_vertex_count() {
        let m = box_mesh([1.0, 1.0, 1.0], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(m.vertices.len(), 24);
        assert_eq!(m.indices.len(), 36);
    }

    #[test]
    fn sphere_mesh_has_triangles() {
        let m = sphere_mesh(1.0, 8, 8, [0.0, 1.0, 0.0, 1.0]);
        assert!(
            m.indices.len().is_multiple_of(3),
            "indices must be multiple of 3"
        );
        assert!(!m.vertices.is_empty());
    }

    #[test]
    fn ring_mesh_has_triangles() {
        let m = ring_mesh(0.5, 1.0, 16, [0.0, 0.8, 1.0, 1.0]);
        assert!(m.indices.len().is_multiple_of(3));
        assert!(!m.vertices.is_empty());
    }

    #[test]
    fn vertex_color_is_stored() {
        let m = box_mesh([1.0, 1.0, 1.0], [0.2, 0.4, 0.8, 1.0]);
        assert_eq!(m.vertices[0].color, [0.2, 0.4, 0.8, 1.0]);
    }

    #[test]
    fn lit_vertex_is_40_bytes() {
        assert_eq!(std::mem::size_of::<LitVertex>(), 40);
    }

    fn assert_valid_lit_mesh(name: &str, m: &LitMesh) {
        assert!(!m.vertices.is_empty(), "{name}: no vertices");
        assert!(!m.indices.is_empty(), "{name}: no indices");
        assert_eq!(m.indices.len() % 3, 0, "{name}: indices not multiple of 3");
        let n_verts = m.vertices.len();
        for &idx in &m.indices {
            assert!(
                (idx as usize) < n_verts,
                "{name}: index {idx} out of bounds"
            );
        }
        for (i, v) in m.vertices.iter().enumerate() {
            for c in v.pos.iter().chain(v.normal.iter()).chain(v.color.iter()) {
                assert!(c.is_finite(), "{name}: vertex {i} has non-finite float");
            }
            let nlen = (v.normal[0].powi(2) + v.normal[1].powi(2) + v.normal[2].powi(2)).sqrt();
            assert!(
                (nlen - 1.0).abs() < 1e-3,
                "{name}: vertex {i} normal length {nlen} is not unit"
            );
        }
    }

    #[test]
    fn sculpted_gate_meshes_are_valid_unit_scale_and_normalized() {
        let jg = jumpgate_mesh();
        assert_valid_lit_mesh("jumpgate", &jg);
        let jg_max_xy = jg
            .vertices
            .iter()
            .map(|v| (v.pos[0].powi(2) + v.pos[1].powi(2)).sqrt())
            .fold(0.0_f32, f32::max);
        assert!(
            (1.1..=1.5).contains(&jg_max_xy),
            "jumpgate pylons should extend past unit ring, got {jg_max_xy}"
        );
        assert!(
            jg.vertices.iter().any(|v| v.color[3] < 0.5),
            "jumpgate should include luminous inner rim accents"
        );

        let sh = superhighway_mesh();
        assert_valid_lit_mesh("superhighway", &sh);
        let sh_max_z = sh
            .vertices
            .iter()
            .map(|v| v.pos[2].abs())
            .fold(0.0_f32, f32::max);
        assert!(
            sh_max_z > 0.35,
            "superhighway twin rings + ribs should span 3D Z depth, got {sh_max_z}"
        );

        let ch = transit_chevron_mesh();
        assert_valid_lit_mesh("transit_chevron", &ch);
        let max_z = ch
            .vertices
            .iter()
            .map(|v| v.pos[2])
            .fold(f32::NEG_INFINITY, f32::max);
        let min_z = ch
            .vertices
            .iter()
            .map(|v| v.pos[2])
            .fold(f32::INFINITY, f32::min);
        assert!(max_z > 0.45 && min_z < -0.30, "chevron must point along +Z");
    }
}

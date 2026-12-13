//! Procedural 3D triangle meshes for the flagship MagLev speedcube and internal mechanics.

use std::f32::consts::TAU;

use bytemuck::{Pod, Zeroable};

use crate::math::{cross3, normalize3, sub3};

/// Interleaved vertex attributes uploaded to OpenGL VBOs (`pos` + unit `normal`).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
}

/// Indexed triangle mesh ready for `GL_TRIANGLES` / instanced draw calls.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshData {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

impl MeshData {
    fn push_tri_flat(&mut self, a: [f32; 3], b: [f32; 3], c: [f32; 3]) {
        let n = normalize3(cross3(sub3(b, a), sub3(c, a)));
        let base = self.vertices.len() as u32;
        self.vertices.push(Vertex { pos: a, normal: n });
        self.vertices.push(Vertex { pos: b, normal: n });
        self.vertices.push(Vertex { pos: c, normal: n });
        self.indices.extend_from_slice(&[base, base + 1, base + 2]);
    }

    fn push_quad_flat(&mut self, a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]) {
        let n = normalize3(cross3(sub3(b, a), sub3(c, a)));
        let base = self.vertices.len() as u32;
        self.vertices.push(Vertex { pos: a, normal: n });
        self.vertices.push(Vertex { pos: b, normal: n });
        self.vertices.push(Vertex { pos: c, normal: n });
        self.vertices.push(Vertex { pos: d, normal: n });
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

pub(crate) const CUBIE_HALF_EXTENT: f32 = 0.486;

/// Builds a flagship Florian-beveled cubie body centered at origin with half-extent `0.486`.
///
/// Uses an analytical rounded-box SDF offset (`bevel = 0.056`, flat plateau `±0.430`) so every
/// edge and corner receives smooth circular/spherical fillets and exact analytical unit normals,
/// while face centers remain strictly flat for flush sticker caps.
pub fn build_florian_cubie_mesh() -> MeshData {
    const HALF: f32 = CUBIE_HALF_EXTENT;
    const BEVEL: f32 = 0.056;
    const INNER: f32 = HALF - BEVEL;
    const STOPS: [f32; 9] = [
        -HALF, -0.470, -0.452, -INNER, 0.0, INNER, 0.452, 0.470, HALF,
    ];

    // 6 faces with orthonormal (normal, tangent_u, bitangent_v) satisfying U x V = N.
    const FACES: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
        ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), // +X
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]), // -X
        ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]), // +Y
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]), // -Y
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),  // +Z
        ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]), // -Z
    ];

    let n_stops = STOPS.len();
    let mut vertices = Vec::with_capacity(6 * n_stops * n_stops);
    let mut indices = Vec::with_capacity(6 * (n_stops - 1) * (n_stops - 1) * 6);

    for (normal, u_axis, v_axis) in FACES {
        let base_vertex = vertices.len() as u32;
        for &sv in &STOPS {
            for &su in &STOPS {
                let s = [
                    normal[0] * HALF + u_axis[0] * su + v_axis[0] * sv,
                    normal[1] * HALF + u_axis[1] * su + v_axis[1] * sv,
                    normal[2] * HALF + u_axis[2] * su + v_axis[2] * sv,
                ];
                let clamped = [
                    s[0].clamp(-INNER, INNER),
                    s[1].clamp(-INNER, INNER),
                    s[2].clamp(-INNER, INNER),
                ];
                let n = normalize3(sub3(s, clamped));
                let pos = [
                    clamped[0] + n[0] * BEVEL,
                    clamped[1] + n[1] * BEVEL,
                    clamped[2] + n[2] * BEVEL,
                ];
                vertices.push(Vertex { pos, normal: n });
            }
        }

        let stride = n_stops as u32;
        for row in 0..(stride - 1) {
            for col in 0..(stride - 1) {
                let i00 = base_vertex + row * stride + col;
                let i10 = i00 + 1;
                let i01 = i00 + stride;
                let i11 = i01 + 1;
                indices.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
            }
        }
    }

    MeshData { vertices, indices }
}

/// Builds a Florian rounded-corner UV sticker cap in the XY plane (`z = 0`, normal `+Z`).
pub fn build_sticker_mesh() -> MeshData {
    const HALF: f32 = 0.430;
    const RADIUS: f32 = 0.110;
    const INNER: f32 = HALF - RADIUS;
    const ARC_SEGS: usize = 6;

    let corners: [([f32; 2], f32); 4] = [
        ([INNER, INNER], 0.0),
        ([-INNER, INNER], std::f32::consts::FRAC_PI_2),
        ([-INNER, -INNER], std::f32::consts::PI),
        ([INNER, -INNER], 3.0 * std::f32::consts::FRAC_PI_2),
    ];

    let mut vertices = Vec::with_capacity(1 + 4 * (ARC_SEGS + 1));
    vertices.push(Vertex {
        pos: [0.0, 0.0, 0.0],
        normal: [0.0, 0.0, 1.0],
    });

    for (center, start_angle) in corners {
        for step in 0..=ARC_SEGS {
            let ang = start_angle + (step as f32 / ARC_SEGS as f32) * std::f32::consts::FRAC_PI_2;
            vertices.push(Vertex {
                pos: [
                    center[0] + RADIUS * ang.cos(),
                    center[1] + RADIUS * ang.sin(),
                    0.0,
                ],
                normal: [0.0, 0.0, 1.0],
            });
        }
    }

    let perimeter_count = (vertices.len() - 1) as u32;
    let mut indices = Vec::with_capacity(perimeter_count as usize * 3);
    for i in 0..perimeter_count {
        let curr = 1 + i;
        let next = 1 + ((i + 1) % perimeter_count);
        indices.extend_from_slice(&[0, curr, next]);
    }

    MeshData { vertices, indices }
}

/// Builds a unit-radius (`1.0`) sphere centered at the origin with exact outward unit normals.
pub fn build_sphere_mesh(rings: u32, sectors: u32) -> MeshData {
    let rings = rings.max(2);
    let sectors = sectors.max(3);
    let stride = sectors + 1;

    let mut vertices = Vec::with_capacity(((rings + 1) * stride) as usize);
    let mut indices = Vec::with_capacity((rings * sectors * 6) as usize);

    for r in 0..=rings {
        let phi = std::f32::consts::PI * (r as f32) / (rings as f32);
        let y = phi.cos();
        let sin_phi = phi.sin();
        for s in 0..=sectors {
            let theta = TAU * (s as f32) / (sectors as f32);
            let x = sin_phi * theta.sin();
            let z = sin_phi * theta.cos();
            let n = normalize3([x, y, z]);
            vertices.push(Vertex { pos: n, normal: n });
        }
    }

    for r in 0..rings {
        for s in 0..sectors {
            let v00 = r * stride + s;
            let v10 = (r + 1) * stride + s;
            let v11 = v10 + 1;
            let v01 = v00 + 1;
            if r != 0 {
                indices.extend_from_slice(&[v00, v10, v01]);
            }
            if r + 1 != rings {
                indices.extend_from_slice(&[v01, v10, v11]);
            }
        }
    }

    MeshData { vertices, indices }
}

/// Builds a torus ring lying in the XY plane (around `+Z`) with major/minor radii and `segs` segments.
pub fn build_ring_mesh(major_r: f32, minor_r: f32, segs: u32) -> MeshData {
    let major = if major_r.is_finite() && major_r > 0.01 {
        major_r
    } else {
        0.25
    };
    let minor = if minor_r.is_finite() && minor_r > 0.002 {
        minor_r
    } else {
        0.035
    };
    let major_segs = segs.max(6);
    let minor_segs = (segs / 2).clamp(8, 24);
    let stride = minor_segs + 1;

    let mut vertices = Vec::with_capacity(((major_segs + 1) * stride) as usize);
    let mut indices = Vec::with_capacity((major_segs * minor_segs * 6) as usize);

    for i in 0..=major_segs {
        let u = TAU * (i as f32) / (major_segs as f32);
        let cu = u.cos();
        let su = u.sin();
        for j in 0..=minor_segs {
            let v = TAU * (j as f32) / (minor_segs as f32);
            let cv = v.cos();
            let sv = v.sin();
            let normal = normalize3([cv * cu, cv * su, sv]);
            let ring_r = major + minor * cv;
            let pos = [ring_r * cu, ring_r * su, minor * sv];
            vertices.push(Vertex { pos, normal });
        }
    }

    for i in 0..major_segs {
        for j in 0..minor_segs {
            let v00 = i * stride + j;
            let v10 = (i + 1) * stride + j;
            let v11 = v10 + 1;
            let v01 = v00 + 1;
            indices.extend_from_slice(&[v00, v10, v11, v00, v11, v01]);
        }
    }

    MeshData { vertices, indices }
}

/// Builds a unit cylinder along `+Y` (`y` in `0.0..=1.0`, radius `1.0`) for struts and center stalks.
pub fn build_strut_mesh() -> MeshData {
    const SECTORS: u32 = 12;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();

    // Side wall
    let side_base = vertices.len() as u32;
    for i in 0..=SECTORS {
        let ang = TAU * (i as f32) / (SECTORS as f32);
        let nx = ang.sin();
        let nz = ang.cos();
        vertices.push(Vertex {
            pos: [nx, 0.0, nz],
            normal: [nx, 0.0, nz],
        });
        vertices.push(Vertex {
            pos: [nx, 1.0, nz],
            normal: [nx, 0.0, nz],
        });
    }
    for i in 0..SECTORS {
        let b0 = side_base + i * 2;
        let t0 = b0 + 1;
        let b1 = b0 + 2;
        let t1 = b0 + 3;
        indices.extend_from_slice(&[b0, b1, t1, b0, t1, t0]);
    }

    // Bottom cap (-Y) and top cap (+Y)
    let bot_center = vertices.len() as u32;
    vertices.push(Vertex {
        pos: [0.0, 0.0, 0.0],
        normal: [0.0, -1.0, 0.0],
    });
    for i in 0..=SECTORS {
        let ang = TAU * (i as f32) / (SECTORS as f32);
        vertices.push(Vertex {
            pos: [ang.sin(), 0.0, ang.cos()],
            normal: [0.0, -1.0, 0.0],
        });
    }
    for i in 0..SECTORS {
        indices.extend_from_slice(&[bot_center, bot_center + 1 + i + 1, bot_center + 1 + i]);
    }

    let top_center = vertices.len() as u32;
    vertices.push(Vertex {
        pos: [0.0, 1.0, 0.0],
        normal: [0.0, 1.0, 0.0],
    });
    for i in 0..=SECTORS {
        let ang = TAU * (i as f32) / (SECTORS as f32);
        vertices.push(Vertex {
            pos: [ang.sin(), 1.0, ang.cos()],
            normal: [0.0, 1.0, 0.0],
        });
    }
    for i in 0..SECTORS {
        indices.extend_from_slice(&[top_center, top_center + 1 + i, top_center + 1 + i + 1]);
    }

    MeshData { vertices, indices }
}

/// Builds a solid 3D curved turn-direction arrow orbiting counter-clockwise around `+Z` at unit radius.
pub fn build_arrow_mesh() -> MeshData {
    const SHAFT_START: f32 = -0.42;
    const SHAFT_END: f32 = 0.26;
    const TIP_ANGLE: f32 = 0.50;
    const SHAFT_SEGS: usize = 12;
    const SHAFT_HALF_R: f32 = 0.036;
    const SHAFT_HALF_Z: f32 = 0.022;
    const HEAD_HALF_R: f32 = 0.092;
    const HEAD_HALF_Z: f32 = 0.034;

    let mut mesh = MeshData {
        vertices: Vec::with_capacity(200),
        indices: Vec::with_capacity(240),
    };

    let ring_corners = |theta: f32, half_r: f32, half_z: f32| -> [[f32; 3]; 4] {
        let c = theta.cos();
        let s = theta.sin();
        let r_in = 1.0 - half_r;
        let r_out = 1.0 + half_r;
        [
            [r_out * c, r_out * s, -half_z], // 0: outer -Z
            [r_out * c, r_out * s, half_z],  // 1: outer +Z
            [r_in * c, r_in * s, half_z],    // 2: inner +Z
            [r_in * c, r_in * s, -half_z],   // 3: inner -Z
        ]
    };

    // Back cap of curved shaft (outward normal points along -tangent)
    let back = ring_corners(SHAFT_START, SHAFT_HALF_R, SHAFT_HALF_Z);
    mesh.push_quad_flat(back[3], back[0], back[1], back[2]);

    // Curved shaft segments
    for seg in 0..SHAFT_SEGS {
        let t0 = SHAFT_START + (SHAFT_END - SHAFT_START) * (seg as f32 / SHAFT_SEGS as f32);
        let t1 = SHAFT_START + (SHAFT_END - SHAFT_START) * ((seg + 1) as f32 / SHAFT_SEGS as f32);
        let a = ring_corners(t0, SHAFT_HALF_R, SHAFT_HALF_Z);
        let b = ring_corners(t1, SHAFT_HALF_R, SHAFT_HALF_Z);

        // Outer (+r), +Z, inner (-r), -Z faces with outward CCW winding
        mesh.push_quad_flat(a[0], b[0], b[1], a[1]);
        mesh.push_quad_flat(a[2], a[1], b[1], b[2]);
        mesh.push_quad_flat(a[3], a[2], b[2], b[3]);
        mesh.push_quad_flat(a[3], b[3], b[0], a[0]);
    }

    // 3D Pyramid Arrowhead
    let head_base = ring_corners(SHAFT_END, HEAD_HALF_R, HEAD_HALF_Z);
    let tip = [TIP_ANGLE.cos(), TIP_ANGLE.sin(), 0.0];

    mesh.push_quad_flat(head_base[3], head_base[0], head_base[1], head_base[2]);
    mesh.push_tri_flat(head_base[0], tip, head_base[1]);
    mesh.push_tri_flat(head_base[1], tip, head_base[2]);
    mesh.push_tri_flat(head_base[2], tip, head_base[3]);
    mesh.push_tri_flat(head_base[3], tip, head_base[0]);

    mesh
}

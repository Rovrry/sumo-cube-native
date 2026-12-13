//! Column-major 4x4 matrix and 3D vector math for `sumo-gl`.

use std::ops::Mul;

use bytemuck::{Pod, Zeroable};
use sumo_core::Quat;

/// Column-major 4x4 transformation matrix compatible with OpenGL / GLSL uniforms and vertex attributes.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct Mat4(pub [f32; 16]);

impl Default for Mat4 {
    fn default() -> Self {
        Self::identity()
    }
}

impl Mul<Mat4> for Mat4 {
    type Output = Self;

    fn mul(self, rhs: Mat4) -> Self::Output {
        Mat4::mul(self, rhs)
    }
}

impl Mat4 {
    /// Returns the 4x4 multiplicative identity matrix.
    pub const fn identity() -> Self {
        Self([
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0, //
        ])
    }

    /// Constructs a matrix directly from 16 column-major floats.
    pub const fn from_cols(cols: [f32; 16]) -> Self {
        Self(cols)
    }

    /// Returns the raw column-major `[f32; 16]` array slice.
    pub const fn as_slice(&self) -> &[f32; 16] {
        &self.0
    }

    /// Builds an orthonormal rotation/basis matrix from three column vectors (`X`, `Y`, `Z`).
    pub const fn from_basis(col_x: [f32; 3], col_y: [f32; 3], col_z: [f32; 3]) -> Self {
        Self([
            col_x[0], col_x[1], col_x[2], 0.0, //
            col_y[0], col_y[1], col_y[2], 0.0, //
            col_z[0], col_z[1], col_z[2], 0.0, //
            0.0, 0.0, 0.0, 1.0, //
        ])
    }

    /// Builds a pure translation matrix.
    pub const fn from_translation(t: [f32; 3]) -> Self {
        Self([
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            t[0], t[1], t[2], 1.0, //
        ])
    }

    /// Builds a non-uniform scale matrix.
    pub const fn from_scale(s: [f32; 3]) -> Self {
        Self([
            s[0], 0.0, 0.0, 0.0, //
            0.0, s[1], 0.0, 0.0, //
            0.0, 0.0, s[2], 0.0, //
            0.0, 0.0, 0.0, 1.0, //
        ])
    }

    /// Converts a `sumo_core::Quat` unit quaternion into a 4x4 rotation matrix.
    pub fn from_quat(q: Quat) -> Self {
        let q = q.normalize();
        let xx = q.x * q.x;
        let yy = q.y * q.y;
        let zz = q.z * q.z;
        let xy = q.x * q.y;
        let xz = q.x * q.z;
        let yz = q.y * q.z;
        let wx = q.w * q.x;
        let wy = q.w * q.y;
        let wz = q.w * q.z;

        Self([
            1.0 - 2.0 * (yy + zz),
            2.0 * (xy + wz),
            2.0 * (xz - wy),
            0.0,
            2.0 * (xy - wz),
            1.0 - 2.0 * (xx + zz),
            2.0 * (yz + wx),
            0.0,
            2.0 * (xz + wy),
            2.0 * (yz - wx),
            1.0 - 2.0 * (xx + yy),
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
        ])
    }

    /// Builds a right-handed OpenGL perspective projection matrix (`[-1, 1]` NDC Z).
    pub fn perspective(fovy_rad: f32, aspect: f32, near: f32, far: f32) -> Self {
        let safe_fovy = if fovy_rad.is_finite() && fovy_rad > 0.01 && fovy_rad < 3.1 {
            fovy_rad
        } else {
            0.663_225_1 // ~38 deg
        };
        let safe_aspect = if aspect.is_finite() && aspect > 1e-4 {
            aspect
        } else {
            1.0
        };
        let safe_near = if near.is_finite() && near > 1e-4 {
            near
        } else {
            0.1
        };
        let safe_far = if far.is_finite() && far > safe_near + 0.01 {
            far
        } else {
            safe_near + 100.0
        };

        let f = 1.0 / (safe_fovy * 0.5).tan();
        let nf = 1.0 / (safe_near - safe_far);

        Self([
            f / safe_aspect,
            0.0,
            0.0,
            0.0,
            0.0,
            f,
            0.0,
            0.0,
            0.0,
            0.0,
            (safe_far + safe_near) * nf,
            -1.0,
            0.0,
            0.0,
            2.0 * safe_far * safe_near * nf,
            0.0,
        ])
    }

    /// Builds a right-handed OpenGL view matrix looking from `eye` toward `target` with `up`.
    pub fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> Self {
        let fwd = sub3(target, eye);
        let fwd_len = length3(fwd);
        if !fwd_len.is_finite() || fwd_len < 1e-6 {
            return Self::from_translation([-eye[0], -eye[1], -eye[2]]);
        }
        let f = [fwd[0] / fwd_len, fwd[1] / fwd_len, fwd[2] / fwd_len];

        let mut side = cross3(f, up);
        if length3(side) < 1e-6 {
            let fallback_up = if f[1].abs() < 0.9 {
                [0.0, 1.0, 0.0]
            } else {
                [0.0, 0.0, 1.0]
            };
            side = cross3(f, fallback_up);
        }
        let s = normalize3(side);
        let u = normalize3(cross3(s, f));

        Self([
            s[0],
            u[0],
            -f[0],
            0.0,
            s[1],
            u[1],
            -f[1],
            0.0,
            s[2],
            u[2],
            -f[2],
            0.0,
            -dot3(s, eye),
            -dot3(u, eye),
            dot3(f, eye),
            1.0,
        ])
    }

    /// Matrix multiplication `self * rhs` (inherent method matching API contract alongside `Mul`).
    #[allow(clippy::should_implement_trait)]
    pub fn mul(self, rhs: Self) -> Self {
        let mut out = [0.0_f32; 16];
        for c in 0..4 {
            for r in 0..4 {
                out[c * 4 + r] = self.0[r] * rhs.0[c * 4]
                    + self.0[4 + r] * rhs.0[c * 4 + 1]
                    + self.0[8 + r] * rhs.0[c * 4 + 2]
                    + self.0[12 + r] * rhs.0[c * 4 + 3];
            }
        }
        Self(out)
    }
}

pub(crate) fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(crate) fn length3(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

pub(crate) fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len = length3(v);
    if !len.is_finite() || len < 1e-7 {
        [0.0, 0.0, 1.0]
    } else {
        [v[0] / len, v[1] / len, v[2] / len]
    }
}

/// Computes the shortest-arc unit quaternion rotating unit vector `from` to unit vector `to`.
pub(crate) fn quat_from_unit_vecs(from: [f32; 3], to: [f32; 3]) -> Quat {
    let f = normalize3(from);
    let t = normalize3(to);
    let d = dot3(f, t);
    if d > 0.99999 {
        return Quat::IDENTITY;
    }
    if d < -0.99999 {
        let ortho = if f[0].abs() < 0.9 {
            cross3(f, [1.0, 0.0, 0.0])
        } else {
            cross3(f, [0.0, 1.0, 0.0])
        };
        return Quat::from_axis_angle(ortho, std::f32::consts::PI);
    }
    let c = cross3(f, t);
    Quat::new(1.0 + d, c[0], c[1], c[2]).normalize()
}

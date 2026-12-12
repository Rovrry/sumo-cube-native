//! Gimbal-lock-free SO(3) unit quaternion math for 3D rendering, trackball drag, and gyro SLERP.

use std::f32::consts::{FRAC_PI_2, PI};
use std::ops::Mul;

use serde::{Deserialize, Serialize};

/// Tait-Bryan Y-X-Z Euler angles in radians (used for telemetry readout only).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EulerYxz {
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
}

/// SO(3) quaternion stored in `[w, x, y, z]` scalar-first convention.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Quat {
    pub w: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Default for Quat {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mul for Quat {
    type Output = Self;

    fn mul(self, rhs: Self) -> Self::Output {
        self.multiply(rhs)
    }
}

impl Quat {
    /// Identity unit quaternion `[1, 0, 0, 0]`.
    pub const IDENTITY: Self = Self {
        w: 1.0,
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    /// Constructs a quaternion from raw `(w, x, y, z)` components.
    pub const fn new(w: f32, x: f32, y: f32, z: f32) -> Self {
        Self { w, x, y, z }
    }

    /// Returns `true` when all four components are finite (non-NaN, non-infinite).
    pub fn is_finite(self) -> bool {
        self.w.is_finite() && self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    /// Euclidean 4D dot product.
    pub fn dot(self, other: Self) -> f32 {
        self.w * other.w + self.x * other.x + self.y * other.y + self.z * other.z
    }

    /// Returns the normalized unit quaternion, or [`Quat::IDENTITY`] on degenerate/non-finite input.
    pub fn normalize(self) -> Self {
        if !self.is_finite() {
            return Self::IDENTITY;
        }
        let len = (self.w * self.w + self.x * self.x + self.y * self.y + self.z * self.z).sqrt();
        if !len.is_finite() || len < 1e-8 {
            return Self::IDENTITY;
        }
        Self {
            w: self.w / len,
            x: self.x / len,
            y: self.y / len,
            z: self.z / len,
        }
    }

    /// Unit quaternion conjugate (inverse rotation).
    pub fn conjugate(self) -> Self {
        let n = self.normalize();
        Self {
            w: n.w,
            x: -n.x,
            y: -n.y,
            z: -n.z,
        }
    }

    /// Hamilton quaternion product `self * rhs`.
    pub fn multiply(self, rhs: Self) -> Self {
        Self {
            w: self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
            x: self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            y: self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            z: self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w,
        }
    }

    /// Builds a unit quaternion from an arbitrary 3D rotation axis and angle in radians.
    pub fn from_axis_angle(axis: [f32; 3], angle_rad: f32) -> Self {
        if !angle_rad.is_finite() || !axis.iter().all(|v| v.is_finite()) {
            return Self::IDENTITY;
        }
        let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
        if !len.is_finite() || len < 1e-8 {
            return Self::IDENTITY;
        }
        let half = angle_rad * 0.5;
        let s = half.sin() / len;
        Self {
            w: half.cos(),
            x: axis[0] * s,
            y: axis[1] * s,
            z: axis[2] * s,
        }
        .normalize()
    }

    /// Exact quaternion equivalent of `rotY(yaw)`, then `rotX(pitch)`, then `rotZ(roll)`.
    pub fn from_yaw_pitch_roll(yaw: f32, pitch: f32, roll: f32) -> Self {
        let qy = Self::from_axis_angle([0.0, 1.0, 0.0], yaw);
        let qx = Self::from_axis_angle([1.0, 0.0, 0.0], pitch);
        if roll == 0.0 {
            return qx.multiply(qy).normalize();
        }
        let qz = Self::from_axis_angle([0.0, 0.0, 1.0], roll);
        qz.multiply(qx.multiply(qy)).normalize()
    }

    /// Rotates a 3D vector `[x, y, z]` by this quaternion (normalized) without constructing a matrix.
    pub fn rotate_vec3(self, v: [f32; 3]) -> [f32; 3] {
        let q = self.normalize();
        let tx = 2.0 * (q.y * v[2] - q.z * v[1]);
        let ty = 2.0 * (q.z * v[0] - q.x * v[2]);
        let tz = 2.0 * (q.x * v[1] - q.y * v[0]);
        [
            v[0] + q.w * tx + (q.y * tz - q.z * ty),
            v[1] + q.w * ty + (q.z * tx - q.x * tz),
            v[2] + q.w * tz + (q.x * ty - q.y * tx),
        ]
    }

    /// Shortest-arc Spherical Linear Interpolation (SLERP) with automatic antipodal alignment
    /// (`q` vs `-q`) so double-cover sign flips never trigger 360-degree spin jumps.
    pub fn slerp(self, to: Self, t: f32) -> Self {
        let a = self.normalize();
        let mut b = to.normalize();
        let clamped_t = if t.is_finite() {
            t.clamp(0.0, 1.0)
        } else {
            1.0
        };

        let mut dot = a.dot(b);
        if dot < 0.0 {
            dot = -dot;
            b = Self {
                w: -b.w,
                x: -b.x,
                y: -b.y,
                z: -b.z,
            };
        }

        if dot > 0.9995 {
            return Self {
                w: a.w + (b.w - a.w) * clamped_t,
                x: a.x + (b.x - a.x) * clamped_t,
                y: a.y + (b.y - a.y) * clamped_t,
                z: a.z + (b.z - a.z) * clamped_t,
            }
            .normalize();
        }

        let theta0 = dot.clamp(-1.0, 1.0).acos();
        let sin_theta0 = theta0.sin();
        if sin_theta0 < 1e-6 {
            return b;
        }
        let theta = theta0 * clamped_t;
        let s0 = (theta0 - theta).sin() / sin_theta0;
        let s1 = theta.sin() / sin_theta0;
        Self {
            w: a.w * s0 + b.w * s1,
            x: a.x * s0 + b.x * s1,
            y: a.y * s0 + b.y * s1,
            z: a.z * s0 + b.z * s1,
        }
        .normalize()
    }

    /// Exact geodesic angle in radians `[0, PI]` between two orientations.
    pub fn angle_between(self, other: Self) -> f32 {
        let dot = self.normalize().dot(other.normalize()).abs();
        2.0 * dot.clamp(0.0, 1.0).acos()
    }

    /// Screen-space omnidirectional trackball drag update around camera Y and X axes.
    pub fn apply_screen_trackball_drag(self, dx_px: f32, dy_px: f32, sensitivity: f32) -> Self {
        if !dx_px.is_finite() || !dy_px.is_finite() || !sensitivity.is_finite() {
            return self.normalize();
        }
        if dx_px.abs() < 1e-6 && dy_px.abs() < 1e-6 {
            return self.normalize();
        }
        let qy = Self::from_axis_angle([0.0, 1.0, 0.0], dx_px * sensitivity);
        let qx = Self::from_axis_angle([1.0, 0.0, 0.0], dy_px * sensitivity);
        qx.multiply(qy).multiply(self).normalize()
    }

    /// Converts W3C DeviceOrientation intrinsic Z-X'-Y'' degrees `(alpha, beta, gamma)`
    /// into a stage-space unit quaternion (`+X right, +Y up, +Z front`).
    pub fn from_device_orientation(alpha_deg: f32, beta_deg: f32, gamma_deg: f32) -> Self {
        let deg_to_rad = PI / 180.0;
        let a = if alpha_deg.is_finite() {
            alpha_deg * deg_to_rad
        } else {
            0.0
        };
        let b = if beta_deg.is_finite() {
            beta_deg * deg_to_rad
        } else {
            0.0
        };
        let g = if gamma_deg.is_finite() {
            gamma_deg * deg_to_rad
        } else {
            0.0
        };

        let qz = Self::from_axis_angle([0.0, 0.0, 1.0], a);
        let qx = Self::from_axis_angle([1.0, 0.0, 0.0], b);
        let qy = Self::from_axis_angle([0.0, 1.0, 0.0], g);
        let q_device = qz.multiply(qx.multiply(qy));
        let q_earth_to_stage = Self::from_axis_angle([1.0, 0.0, 0.0], -FRAC_PI_2);
        q_earth_to_stage.multiply(q_device).normalize()
    }

    /// Extracts Y-X-Z Tait-Bryan angles (radians) for telemetry display without clamping yaw/roll.
    pub fn to_euler_yxz(self) -> EulerYxz {
        let q = self.normalize();
        let r21 = (2.0 * (q.y * q.z + q.w * q.x)).clamp(-1.0, 1.0);
        let pitch = r21.asin();

        let r20 = 2.0 * (q.x * q.z - q.w * q.y);
        let r22 = 1.0 - 2.0 * (q.x * q.x + q.y * q.y);
        let yaw = (-r20).atan2(r22);

        let r01 = 2.0 * (q.x * q.y - q.w * q.z);
        let r11 = 1.0 - 2.0 * (q.x * q.x + q.z * q.z);
        let roll = (-r01).atan2(r11);

        EulerYxz { yaw, pitch, roll }
    }
}

//! Deterministic scalar and SoA4 math used by the animation pipeline.
//!
//! Scalar types are `f32` only and every expression has a fixed evaluation
//! order. SoA4 lane operations delegate to the same scalar expressions so the
//! scalar and SoA paths match bit for bit. Conversion to `glam` happens only at
//! API boundaries.

use bytemuck::{Pod, Zeroable};

use crate::det_math::{self, finite_or, normalize_or as normalize_array, safe_rsqrt};

const NORMALIZE_EPSILON_SQ: f32 = 1e-12;

fn clean_zero(value: f32) -> f32 {
    if value == 0.0 { 0.0 } else { value }
}

fn clean_zero_vec3(value: Vec3) -> Vec3 {
    Vec3::new(
        clean_zero(value.x),
        clean_zero(value.y),
        clean_zero(value.z),
    )
}

fn clean_zero_quat(value: Quat) -> Quat {
    Quat::new(
        clean_zero(value.x),
        clean_zero(value.y),
        clean_zero(value.z),
        clean_zero(value.w),
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0);
    pub const ONE: Self = Self::new(1.0, 1.0, 1.0);
    pub const X: Self = Self::new(1.0, 0.0, 0.0);
    pub const Y: Self = Self::new(0.0, 1.0, 0.0);
    pub const Z: Self = Self::new(0.0, 0.0, 1.0);

    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    pub fn sanitize(self) -> Self {
        Self::new(
            finite_or(self.x, 0.0),
            finite_or(self.y, 0.0),
            finite_or(self.z, 0.0),
        )
    }

    pub fn add(self, other: Self) -> Self {
        let a = self.sanitize();
        let b = other.sanitize();
        Self::new(a.x + b.x, a.y + b.y, a.z + b.z).sanitize()
    }

    pub fn sub(self, other: Self) -> Self {
        let a = self.sanitize();
        let b = other.sanitize();
        Self::new(a.x - b.x, a.y - b.y, a.z - b.z).sanitize()
    }

    pub fn neg(self) -> Self {
        let a = self.sanitize();
        Self::new(-a.x, -a.y, -a.z).sanitize()
    }

    pub fn scale(self, factor: f32) -> Self {
        if !factor.is_finite() {
            return Self::ZERO;
        }
        let a = self.sanitize();
        Self::new(a.x * factor, a.y * factor, a.z * factor).sanitize()
    }

    pub fn dot(self, other: Self) -> f32 {
        let a = self.sanitize();
        let b = other.sanitize();
        let result = (a.x * b.x + a.y * b.y) + a.z * b.z;
        finite_or(result, 0.0)
    }

    pub fn cross(self, other: Self) -> Self {
        let a = self.sanitize();
        let b = other.sanitize();
        Self::new(
            a.y * b.z - a.z * b.y,
            a.z * b.x - a.x * b.z,
            a.x * b.y - a.y * b.x,
        )
        .sanitize()
    }

    pub fn length_sq(self) -> f32 {
        self.dot(self)
    }

    pub fn length(self) -> f32 {
        let len_sq = self.length_sq();
        if len_sq > 0.0 { len_sq.sqrt() } else { 0.0 }
    }

    pub fn normalize_or(self, fallback: Self) -> Self {
        let fallback = clean_zero_vec3(fallback.sanitize());
        if !self.is_finite() {
            return fallback;
        }
        let normalized = normalize_array(
            [self.x, self.y, self.z],
            [fallback.x, fallback.y, fallback.z],
        );
        Self::new(normalized[0], normalized[1], normalized[2])
    }

    pub fn lerp(from: Self, to: Self, alpha: f32) -> Self {
        if !alpha.is_finite() {
            return from.sanitize();
        }
        let a = from.sanitize();
        let b = to.sanitize();
        Self::new(
            (b.x - a.x) * alpha + a.x,
            (b.y - a.y) * alpha + a.y,
            (b.z - a.z) * alpha + a.z,
        )
        .sanitize()
    }

    pub fn to_glam(self) -> glam::Vec3 {
        glam::Vec3::new(self.x, self.y, self.z)
    }

    pub fn from_glam(value: glam::Vec3) -> Self {
        let [x, y, z] = value.to_array();
        Self::new(x, y, z)
    }
}

impl std::ops::Add for Vec3 {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Vec3::add(self, rhs)
    }
}

impl std::ops::Sub for Vec3 {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Vec3::sub(self, rhs)
    }
}

impl std::ops::Neg for Vec3 {
    type Output = Self;

    fn neg(self) -> Self {
        Vec3::neg(self)
    }
}

impl std::ops::Mul<f32> for Vec3 {
    type Output = Self;

    fn mul(self, rhs: f32) -> Self {
        Vec3::scale(self, rhs)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Default for Quat {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quat {
    pub const IDENTITY: Self = Self::new(0.0, 0.0, 0.0, 1.0);
    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0, 0.0);

    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite() && self.w.is_finite()
    }

    pub fn sanitize(self) -> Self {
        if self.is_finite() {
            self
        } else {
            Self::IDENTITY
        }
    }

    pub fn dot(self, other: Self) -> f32 {
        let a = self.sanitize();
        let b = other.sanitize();
        let result = ((a.x * b.x + a.y * b.y) + a.z * b.z) + a.w * b.w;
        finite_or(result, 0.0)
    }

    pub fn length_sq(self) -> f32 {
        self.dot(self)
    }

    pub fn conjugate(self) -> Self {
        let q = self.sanitize();
        Self::new(-q.x, -q.y, -q.z, q.w)
    }

    pub fn mul(self, other: Self) -> Self {
        let a = self.sanitize();
        let b = other.sanitize();
        let x = ((a.w * b.x + a.x * b.w) + a.y * b.z) - a.z * b.y;
        let y = ((a.w * b.y - a.x * b.z) + a.y * b.w) + a.z * b.x;
        let z = ((a.w * b.z + a.x * b.y) - a.y * b.x) + a.z * b.w;
        let w = ((a.w * b.w - a.x * b.x) - a.y * b.y) - a.z * b.z;
        Self::new(x, y, z, w).sanitize()
    }

    pub fn normalize_or(self, fallback: Self) -> Self {
        let fallback = if fallback.is_finite() && fallback.length_sq() > NORMALIZE_EPSILON_SQ {
            clean_zero_quat(fallback)
        } else {
            Self::IDENTITY
        };
        if !self.is_finite() {
            return fallback;
        }
        let len_sq = ((self.x * self.x + self.y * self.y) + self.z * self.z) + self.w * self.w;
        if !len_sq.is_finite() || !(len_sq > NORMALIZE_EPSILON_SQ) {
            return fallback;
        }
        let inv = safe_rsqrt(len_sq);
        let normalized = Self::new(self.x * inv, self.y * inv, self.z * inv, self.w * inv);
        if normalized.is_finite() {
            normalized
        } else {
            fallback
        }
    }

    pub fn nlerp(self, other: Self, alpha: f32) -> Self {
        if !alpha.is_finite() {
            return self.sanitize();
        }
        let a = self.sanitize();
        let mut b = other.sanitize();
        let dot = a.dot(b);
        if dot < 0.0 {
            b = b.neg();
        }
        let q = Self::new(
            (b.x - a.x) * alpha + a.x,
            (b.y - a.y) * alpha + a.y,
            (b.z - a.z) * alpha + a.z,
            (b.w - a.w) * alpha + a.w,
        );
        let fallback = if a.length_sq() > NORMALIZE_EPSILON_SQ {
            a
        } else {
            Self::IDENTITY
        };
        q.normalize_or(fallback)
    }

    pub fn neg(self) -> Self {
        let q = self.sanitize();
        Self::new(-q.x, -q.y, -q.z, -q.w)
    }

    pub fn positive_w(self) -> Self {
        let q = self.sanitize();
        if q.w < 0.0 { q.neg() } else { q }
    }

    /// Sign rule for hashing/comparison: `w > 0`, or `w == 0` with the first
    /// non-zero component of `(x, y, z)` positive; `-0.0` becomes `+0.0`.
    pub fn canonicalize(self) -> Self {
        let q = self.sanitize();
        let flip = q.w < 0.0
            || (q.w == 0.0
                && (q.x < 0.0 || (q.x == 0.0 && (q.y < 0.0 || (q.y == 0.0 && q.z < 0.0)))));
        let q = if flip { q.neg() } else { q };
        clean_zero_quat(q)
    }

    pub fn transform_vector(self, vector: Vec3) -> Vec3 {
        let v = vector.sanitize();
        if !self.is_finite() {
            return v;
        }
        let q = self;
        let qv = Vec3::new(q.x, q.y, q.z);
        let cross1 = qv.cross(v);
        let term1 = cross1.scale(2.0 * q.w);
        let cross2 = qv.cross(cross1);
        let term2 = cross2.scale(2.0);
        v.add(term1).add(term2).sanitize()
    }

    pub fn to_glam(self) -> glam::Quat {
        glam::Quat::from_xyzw(self.x, self.y, self.z, self.w)
    }

    pub fn from_glam(value: glam::Quat) -> Self {
        let [x, y, z, w] = value.to_array();
        Self::new(x, y, z, w)
    }
}

pub fn quat_conjugate(q: Quat) -> Quat {
    q.conjugate()
}

pub fn quat_mul(a: Quat, b: Quat) -> Quat {
    a.mul(b)
}

pub fn quat_normalize_or(q: Quat, fallback: Quat) -> Quat {
    q.normalize_or(fallback)
}

pub fn quat_positive_w(q: Quat) -> Quat {
    q.positive_w()
}

pub fn quat_canonical(q: Quat) -> Quat {
    q.canonicalize()
}

pub fn nlerp(from: Quat, to: Quat, alpha: f32) -> Quat {
    from.nlerp(to, alpha)
}

#[allow(clippy::excessive_precision)]
pub fn quat_from_cos_angle(axis: Vec3, cos_angle: f32) -> Quat {
    if cos_angle.is_nan() || !axis.is_finite() {
        return Quat::IDENTITY;
    }
    let c = if cos_angle > 1.0 {
        1.0
    } else if cos_angle < -1.0 {
        -1.0
    } else {
        cos_angle
    };
    let axis_len_sq = axis.length_sq();
    if !axis_len_sq.is_finite() || !(axis_len_sq > NORMALIZE_EPSILON_SQ) {
        return Quat::IDENTITY;
    }
    let inv = safe_rsqrt(axis_len_sq);
    let axis_n = Vec3::new(axis.x * inv, axis.y * inv, axis.z * inv);
    let half_cos2 = (1.0 + c) * 0.5;
    let half_sin2 = 1.0 - half_cos2;
    let half_cos = if half_cos2 > 0.0 {
        half_cos2.sqrt()
    } else {
        0.0
    };
    let half_sin = if half_sin2 > 0.0 {
        half_sin2.sqrt()
    } else {
        0.0
    };
    Quat::new(
        axis_n.x * half_sin,
        axis_n.y * half_sin,
        axis_n.z * half_sin,
        half_cos,
    )
    .normalize_or(Quat::IDENTITY)
}

#[allow(clippy::excessive_precision)]
pub fn quat_from_axis_angle(axis: Vec3, angle: f32) -> Quat {
    if angle.is_nan() || !axis.is_finite() {
        return Quat::IDENTITY;
    }
    let max_angle = det_math::TAU;
    let angle = if angle > max_angle {
        max_angle
    } else if angle < -max_angle {
        -max_angle
    } else {
        angle
    };
    let axis_len_sq = axis.length_sq();
    if !axis_len_sq.is_finite() || !(axis_len_sq > NORMALIZE_EPSILON_SQ) {
        return Quat::IDENTITY;
    }
    let inv = safe_rsqrt(axis_len_sq);
    let axis_n = Vec3::new(axis.x * inv, axis.y * inv, axis.z * inv);
    let half_angle = angle * 0.5;
    let (half_sin, half_cos) = det_math::sin_cos(half_angle);
    Quat::new(
        axis_n.x * half_sin,
        axis_n.y * half_sin,
        axis_n.z * half_sin,
        half_cos,
    )
    .normalize_or(Quat::IDENTITY)
}

pub fn quat_from_vectors(from: Vec3, to: Vec3) -> Quat {
    let a = from.sanitize();
    let b = to.sanitize();
    let norm = (a.length_sq() * b.length_sq()).sqrt();
    if !norm.is_finite() || norm < 1.0e-6 {
        return Quat::IDENTITY;
    }
    let real = norm + a.dot(b);
    let quat = if real < 1.0e-6 * norm {
        if a.x.abs() > a.z.abs() {
            Quat::new(-a.y, a.x, 0.0, 0.0)
        } else {
            Quat::new(0.0, -a.z, a.y, 0.0)
        }
    } else {
        let cross = a.cross(b);
        Quat::new(cross.x, cross.y, cross.z, real)
    };
    quat.normalize_or(Quat::IDENTITY)
}

#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct Mat4 {
    pub cols: [[f32; 4]; 4],
}

impl Default for Mat4 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat4 {
    pub const IDENTITY: Self = Self {
        cols: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    pub const fn from_cols(cols: [[f32; 4]; 4]) -> Self {
        Self { cols }
    }

    pub fn is_finite(self) -> bool {
        for col in self.cols {
            for value in col {
                if !value.is_finite() {
                    return false;
                }
            }
        }
        true
    }

    pub fn sanitize(self) -> Self {
        if self.is_finite() {
            self
        } else {
            Self::IDENTITY
        }
    }

    pub(crate) fn mul_raw(self, rhs: Self) -> Self {
        let mut cols = [[0.0f32; 4]; 4];
        for col in 0..4 {
            for row in 0..4 {
                let value = ((self.cols[0][row] * rhs.cols[col][0]
                    + self.cols[1][row] * rhs.cols[col][1])
                    + self.cols[2][row] * rhs.cols[col][2])
                    + self.cols[3][row] * rhs.cols[col][3];
                cols[col][row] = value;
            }
        }
        Self::from_cols(cols)
    }

    pub fn mul(self, rhs: Self) -> Self {
        let a = self.sanitize();
        let b = rhs.sanitize();
        a.mul_raw(b).sanitize()
    }

    pub fn transform_point(self, point: Vec3) -> Vec3 {
        let m = self.sanitize();
        let p = point.sanitize();
        let x = ((m.cols[0][0] * p.x + m.cols[1][0] * p.y) + m.cols[2][0] * p.z) + m.cols[3][0];
        let y = ((m.cols[0][1] * p.x + m.cols[1][1] * p.y) + m.cols[2][1] * p.z) + m.cols[3][1];
        let z = ((m.cols[0][2] * p.x + m.cols[1][2] * p.y) + m.cols[2][2] * p.z) + m.cols[3][2];
        Vec3::new(x, y, z).sanitize()
    }

    pub fn transform_vector(self, vector: Vec3) -> Vec3 {
        let m = self.sanitize();
        let v = vector.sanitize();
        let x = (m.cols[0][0] * v.x + m.cols[1][0] * v.y) + m.cols[2][0] * v.z;
        let y = (m.cols[0][1] * v.x + m.cols[1][1] * v.y) + m.cols[2][1] * v.z;
        let z = (m.cols[0][2] * v.x + m.cols[1][2] * v.y) + m.cols[2][2] * v.z;
        Vec3::new(x, y, z).sanitize()
    }

    pub fn to_glam(self) -> glam::Mat4 {
        glam::Mat4::from_cols_array_2d(&self.cols)
    }

    pub fn from_glam(value: glam::Mat4) -> Self {
        Self::from_cols(value.to_cols_array_2d())
    }
}

impl std::ops::Mul for Mat4 {
    type Output = Self;

    fn mul(self, rhs: Self) -> Self {
        Mat4::mul(self, rhs)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct Transform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform {
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    pub fn is_finite(self) -> bool {
        self.translation.is_finite() && self.rotation.is_finite() && self.scale.is_finite()
    }

    pub fn to_matrix(self) -> Mat4 {
        local_matrix(&self)
    }
}

fn translation_matrix(translation: Vec3) -> Mat4 {
    let t = translation.sanitize();
    Mat4::from_cols([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [t.x, t.y, t.z, 1.0],
    ])
}

fn scale_matrix(scale: Vec3) -> Mat4 {
    let s = scale.sanitize();
    Mat4::from_cols([
        [s.x, 0.0, 0.0, 0.0],
        [0.0, s.y, 0.0, 0.0],
        [0.0, 0.0, s.z, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
}

fn rotation_matrix_unit(q: Quat) -> Mat4 {
    let x = q.x;
    let y = q.y;
    let z = q.z;
    let w = q.w;
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    let xy = x * y;
    let xz = x * z;
    let yz = y * z;
    let wx = w * x;
    let wy = w * y;
    let wz = w * z;
    let r00 = 1.0 - 2.0 * (yy + zz);
    let r01 = 2.0 * (xy - wz);
    let r02 = 2.0 * (xz + wy);
    let r10 = 2.0 * (xy + wz);
    let r11 = 1.0 - 2.0 * (xx + zz);
    let r12 = 2.0 * (yz - wx);
    let r20 = 2.0 * (xz - wy);
    let r21 = 2.0 * (yz + wx);
    let r22 = 1.0 - 2.0 * (xx + yy);
    Mat4::from_cols([
        [r00, r10, r20, 0.0],
        [r01, r11, r21, 0.0],
        [r02, r12, r22, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
}

pub fn rotation_matrix(q: Quat) -> Mat4 {
    rotation_matrix_unit(q.normalize_or(Quat::IDENTITY)).sanitize()
}

fn normalize_quat_finite(q: Quat, fallback: Quat) -> Quat {
    let len_sq = ((q.x * q.x + q.y * q.y) + q.z * q.z) + q.w * q.w;
    if !len_sq.is_finite() || !(len_sq > NORMALIZE_EPSILON_SQ) {
        return fallback;
    }
    let inv = safe_rsqrt(len_sq);
    let normalized = Quat::new(q.x * inv, q.y * inv, q.z * inv, q.w * inv);
    if normalized.is_finite() {
        normalized
    } else {
        fallback
    }
}

pub(crate) fn lerp_vec3_finite(from: Vec3, to: Vec3, alpha: f32) -> Vec3 {
    if !from.is_finite() || !to.is_finite() || !alpha.is_finite() {
        return Vec3::lerp(from, to, alpha);
    }
    let out = Vec3::new(
        (to.x - from.x) * alpha + from.x,
        (to.y - from.y) * alpha + from.y,
        (to.z - from.z) * alpha + from.z,
    );
    if out.is_finite() {
        out
    } else {
        Vec3::lerp(from, to, alpha)
    }
}

pub(crate) fn nlerp_quat_finite(from: Quat, to: Quat, alpha: f32) -> Quat {
    if !from.is_finite() || !to.is_finite() || !alpha.is_finite() {
        return from.nlerp(to, alpha);
    }
    let mut b = to;
    let dot = ((from.x * b.x + from.y * b.y) + from.z * b.z) + from.w * b.w;
    if !dot.is_finite() {
        return from.nlerp(to, alpha);
    }
    if dot < 0.0 {
        b = Quat::new(-b.x, -b.y, -b.z, -b.w);
    }
    let qx = (b.x - from.x) * alpha + from.x;
    let qy = (b.y - from.y) * alpha + from.y;
    let qz = (b.z - from.z) * alpha + from.z;
    let qw = (b.w - from.w) * alpha + from.w;
    let len_sq = ((qx * qx + qy * qy) + qz * qz) + qw * qw;
    if !len_sq.is_finite() || !(len_sq > NORMALIZE_EPSILON_SQ) {
        return from.nlerp(to, alpha);
    }
    let inv = safe_rsqrt(len_sq);
    let normalized = Quat::new(qx * inv, qy * inv, qz * inv, qw * inv);
    if normalized.is_finite() {
        normalized
    } else {
        from.nlerp(to, alpha)
    }
}

pub(crate) fn normalize_quat_or_finite(q: Quat, fallback: Quat) -> Quat {
    let len_sq = ((q.x * q.x + q.y * q.y) + q.z * q.z) + q.w * q.w;
    if len_sq.is_finite() && len_sq > NORMALIZE_EPSILON_SQ {
        let inv = safe_rsqrt(len_sq);
        let normalized = Quat::new(q.x * inv, q.y * inv, q.z * inv, q.w * inv);
        if normalized.is_finite() {
            return normalized;
        }
    }
    if fallback.is_finite() && fallback.length_sq() > NORMALIZE_EPSILON_SQ {
        clean_zero_quat(fallback)
    } else {
        Quat::IDENTITY
    }
}

pub fn local_matrix(transform: &Transform) -> Mat4 {
    if !transform.is_finite() {
        let translation = transform.translation.sanitize();
        let scale = transform.scale.sanitize();
        let rotation = rotation_matrix_unit(transform.rotation.normalize_or(Quat::IDENTITY));
        return translation_matrix(translation)
            .mul(rotation)
            .mul(scale_matrix(scale))
            .sanitize();
    }
    let translation = transform.translation;
    let scale = transform.scale;
    let rotation = rotation_matrix_unit(normalize_quat_finite(
        transform.rotation,
        Quat::IDENTITY,
    ));
    let sx = scale.x;
    let sy = scale.y;
    let sz = scale.z;
    let out = Mat4::from_cols([
        [
            rotation.cols[0][0] * sx,
            rotation.cols[0][1] * sx,
            rotation.cols[0][2] * sx,
            0.0,
        ],
        [
            rotation.cols[1][0] * sy,
            rotation.cols[1][1] * sy,
            rotation.cols[1][2] * sy,
            0.0,
        ],
        [
            rotation.cols[2][0] * sz,
            rotation.cols[2][1] * sz,
            rotation.cols[2][2] * sz,
            0.0,
        ],
        [translation.x, translation.y, translation.z, 1.0],
    ]);
    if out.is_finite() { out } else { Mat4::IDENTITY }
}

/// `inverse_transpose_3x3(m)` embedded in a `Mat4` with zero translation and
/// the affine bottom row. Degenerate or non-finite input falls back to identity.
pub fn normal_matrix(matrix: Mat4) -> Mat4 {
    match normal_matrix_checked(matrix) {
        Some(normal) => normal,
        None => Mat4::IDENTITY,
    }
}

/// Checked variant of [`normal_matrix`]: `None` for non-finite or degenerate
/// upper 3x3 (absolute determinant `<= 1e-12`).
pub fn normal_matrix_checked(matrix: Mat4) -> Option<Mat4> {
    if !matrix.is_finite() {
        return None;
    }
    normal_matrix_checked_finite(matrix)
}

/// Same as [`normal_matrix_checked`] for a matrix already known to be finite.
pub(crate) fn normal_matrix_checked_finite(matrix: Mat4) -> Option<Mat4> {
    let m = matrix;
    let a00 = m.cols[0][0];
    let a01 = m.cols[1][0];
    let a02 = m.cols[2][0];
    let a10 = m.cols[0][1];
    let a11 = m.cols[1][1];
    let a12 = m.cols[2][1];
    let a20 = m.cols[0][2];
    let a21 = m.cols[1][2];
    let a22 = m.cols[2][2];

    let minor0 = a11 * a22 - a12 * a21;
    let minor1 = a10 * a22 - a12 * a20;
    let minor2 = a10 * a21 - a11 * a20;
    let det = (a00 * minor0 - a01 * minor1) + a02 * minor2;
    if !det.is_finite() || det.abs() <= NORMALIZE_EPSILON_SQ {
        return None;
    }
    let inv_det = 1.0 / det;
    let c00 = a11 * a22 - a12 * a21;
    let c01 = a12 * a20 - a10 * a22;
    let c02 = a10 * a21 - a11 * a20;
    let c10 = a02 * a21 - a01 * a22;
    let c11 = a00 * a22 - a02 * a20;
    let c12 = a01 * a20 - a00 * a21;
    let c20 = a01 * a12 - a02 * a11;
    let c21 = a02 * a10 - a00 * a12;
    let c22 = a00 * a11 - a01 * a10;

    let normal = Mat4::from_cols([
        [c00 * inv_det, c10 * inv_det, c20 * inv_det, 0.0],
        [c01 * inv_det, c11 * inv_det, c21 * inv_det, 0.0],
        [c02 * inv_det, c12 * inv_det, c22 * inv_det, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    if normal.is_finite() {
        Some(normal)
    } else {
        None
    }
}

/// Inverse of an affine `Mat4` (bottom row `0, 0, 0, 1`). Returns `None` for a
/// non-finite, non-affine or degenerate matrix (absolute determinant `<= 1e-12`).
pub fn affine_inverse(matrix: Mat4) -> Option<Mat4> {
    if !matrix.is_finite() {
        return None;
    }
    let m = matrix;
    if m.cols[0][3] != 0.0 || m.cols[1][3] != 0.0 || m.cols[2][3] != 0.0 || m.cols[3][3] != 1.0 {
        return None;
    }
    let a00 = m.cols[0][0];
    let a01 = m.cols[1][0];
    let a02 = m.cols[2][0];
    let a10 = m.cols[0][1];
    let a11 = m.cols[1][1];
    let a12 = m.cols[2][1];
    let a20 = m.cols[0][2];
    let a21 = m.cols[1][2];
    let a22 = m.cols[2][2];

    let c00 = a11 * a22 - a12 * a21;
    let c01 = a12 * a20 - a10 * a22;
    let c02 = a10 * a21 - a11 * a20;
    let c10 = a02 * a21 - a01 * a22;
    let c11 = a00 * a22 - a02 * a20;
    let c12 = a01 * a20 - a00 * a21;
    let c20 = a01 * a12 - a02 * a11;
    let c21 = a02 * a10 - a00 * a12;
    let c22 = a00 * a11 - a01 * a10;

    let det = (a00 * c00 + a01 * c01) + a02 * c02;
    if !det.is_finite() || det.abs() <= NORMALIZE_EPSILON_SQ {
        return None;
    }
    let inv_det = 1.0 / det;
    let b00 = c00 * inv_det;
    let b01 = c10 * inv_det;
    let b02 = c20 * inv_det;
    let b10 = c01 * inv_det;
    let b11 = c11 * inv_det;
    let b12 = c21 * inv_det;
    let b20 = c02 * inv_det;
    let b21 = c12 * inv_det;
    let b22 = c22 * inv_det;
    let tx = m.cols[3][0];
    let ty = m.cols[3][1];
    let tz = m.cols[3][2];
    let inv_tx = -((b00 * tx + b01 * ty) + b02 * tz);
    let inv_ty = -((b10 * tx + b11 * ty) + b12 * tz);
    let inv_tz = -((b20 * tx + b21 * ty) + b22 * tz);
    let inverse = Mat4::from_cols([
        [b00, b10, b20, 0.0],
        [b01, b11, b21, 0.0],
        [b02, b12, b22, 0.0],
        [inv_tx, inv_ty, inv_tz, 1.0],
    ]);
    if inverse.is_finite() {
        Some(inverse)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct Vec3x4 {
    pub x: [f32; 4],
    pub y: [f32; 4],
    pub z: [f32; 4],
}

impl Vec3x4 {
    pub const ZERO: Self = Self {
        x: [0.0; 4],
        y: [0.0; 4],
        z: [0.0; 4],
    };
    pub const ONE: Self = Self {
        x: [1.0; 4],
        y: [1.0; 4],
        z: [1.0; 4],
    };

    pub const fn splat(value: Vec3) -> Self {
        Self {
            x: [value.x; 4],
            y: [value.y; 4],
            z: [value.z; 4],
        }
    }

    pub fn lane(&self, index: usize) -> Vec3 {
        Vec3::new(self.x[index], self.y[index], self.z[index])
    }

    pub fn set_lane(&mut self, index: usize, value: Vec3) {
        self.x[index] = value.x;
        self.y[index] = value.y;
        self.z[index] = value.z;
    }

    pub fn from_lanes(lanes: [Vec3; 4]) -> Self {
        let mut out = Self::ZERO;
        for index in 0..4 {
            out.set_lane(index, lanes[index]);
        }
        out
    }

    pub fn to_lanes(&self) -> [Vec3; 4] {
        [self.lane(0), self.lane(1), self.lane(2), self.lane(3)]
    }

    pub fn add(self, other: Self) -> Self {
        let mut out = Self::ZERO;
        for index in 0..4 {
            out.set_lane(index, self.lane(index).add(other.lane(index)));
        }
        out
    }

    pub fn sub(self, other: Self) -> Self {
        let mut out = Self::ZERO;
        for index in 0..4 {
            out.set_lane(index, self.lane(index).sub(other.lane(index)));
        }
        out
    }

    pub fn scale(self, factor: f32) -> Self {
        let mut out = Self::ZERO;
        for index in 0..4 {
            out.set_lane(index, self.lane(index).scale(factor));
        }
        out
    }

    pub fn dot(self, other: Self) -> [f32; 4] {
        let mut out = [0.0f32; 4];
        for index in 0..4 {
            out[index] = self.lane(index).dot(other.lane(index));
        }
        out
    }

    pub fn cross(self, other: Self) -> Self {
        let mut out = Self::ZERO;
        for index in 0..4 {
            out.set_lane(index, self.lane(index).cross(other.lane(index)));
        }
        out
    }

    pub fn length_sq(self) -> [f32; 4] {
        self.dot(self)
    }

    pub fn normalize_or(self, fallback: Self) -> Self {
        let mut out = Self::ZERO;
        for index in 0..4 {
            out.set_lane(index, self.lane(index).normalize_or(fallback.lane(index)));
        }
        out
    }

    pub fn lerp(from: Self, to: Self, alpha: [f32; 4]) -> Self {
        let mut out = Self::ZERO;
        for index in 0..4 {
            out.set_lane(
                index,
                Vec3::lerp(from.lane(index), to.lane(index), alpha[index]),
            );
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct Quatx4 {
    pub x: [f32; 4],
    pub y: [f32; 4],
    pub z: [f32; 4],
    pub w: [f32; 4],
}

impl Default for Quatx4 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quatx4 {
    pub const IDENTITY: Self = Self {
        x: [0.0; 4],
        y: [0.0; 4],
        z: [0.0; 4],
        w: [1.0; 4],
    };

    pub const fn splat(value: Quat) -> Self {
        Self {
            x: [value.x; 4],
            y: [value.y; 4],
            z: [value.z; 4],
            w: [value.w; 4],
        }
    }

    pub fn lane(&self, index: usize) -> Quat {
        Quat::new(self.x[index], self.y[index], self.z[index], self.w[index])
    }

    pub fn set_lane(&mut self, index: usize, value: Quat) {
        self.x[index] = value.x;
        self.y[index] = value.y;
        self.z[index] = value.z;
        self.w[index] = value.w;
    }

    pub fn from_lanes(lanes: [Quat; 4]) -> Self {
        let mut out = Self::IDENTITY;
        for index in 0..4 {
            out.set_lane(index, lanes[index]);
        }
        out
    }

    pub fn to_lanes(&self) -> [Quat; 4] {
        [self.lane(0), self.lane(1), self.lane(2), self.lane(3)]
    }

    pub fn mul(self, other: Self) -> Self {
        let mut out = Self::IDENTITY;
        for index in 0..4 {
            out.set_lane(index, self.lane(index).mul(other.lane(index)));
        }
        out
    }

    pub fn conjugate(self) -> Self {
        let mut out = Self::IDENTITY;
        for index in 0..4 {
            out.set_lane(index, self.lane(index).conjugate());
        }
        out
    }

    pub fn dot(self, other: Self) -> [f32; 4] {
        let mut out = [0.0f32; 4];
        for index in 0..4 {
            out[index] = self.lane(index).dot(other.lane(index));
        }
        out
    }

    pub fn normalize_or(self, fallback: Self) -> Self {
        let mut out = Self::IDENTITY;
        for index in 0..4 {
            out.set_lane(index, self.lane(index).normalize_or(fallback.lane(index)));
        }
        out
    }

    pub fn nlerp(from: Self, to: Self, alpha: [f32; 4]) -> Self {
        let mut out = Self::IDENTITY;
        for index in 0..4 {
            out.set_lane(index, from.lane(index).nlerp(to.lane(index), alpha[index]));
        }
        out
    }

    pub fn positive_w(self) -> Self {
        let mut out = Self::IDENTITY;
        for index in 0..4 {
            out.set_lane(index, self.lane(index).positive_w());
        }
        out
    }

    pub fn canonicalize(self) -> Self {
        let mut out = Self::IDENTITY;
        for index in 0..4 {
            out.set_lane(index, self.lane(index).canonicalize());
        }
        out
    }

    pub fn transform_vector(self, vector: Vec3x4) -> Vec3x4 {
        let mut out = Vec3x4::ZERO;
        for index in 0..4 {
            out.set_lane(index, self.lane(index).transform_vector(vector.lane(index)));
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct Transformx4 {
    pub translation: Vec3x4,
    pub rotation: Quatx4,
    pub scale: Vec3x4,
}

impl Default for Transformx4 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transformx4 {
    pub const IDENTITY: Self = Self {
        translation: Vec3x4::ZERO,
        rotation: Quatx4::IDENTITY,
        scale: Vec3x4::ONE,
    };

    pub fn splat(value: Transform) -> Self {
        Self {
            translation: Vec3x4::splat(value.translation),
            rotation: Quatx4::splat(value.rotation),
            scale: Vec3x4::splat(value.scale),
        }
    }

    pub fn lane(&self, index: usize) -> Transform {
        Transform {
            translation: self.translation.lane(index),
            rotation: self.rotation.lane(index),
            scale: self.scale.lane(index),
        }
    }

    pub fn set_lane(&mut self, index: usize, value: Transform) {
        self.translation.set_lane(index, value.translation);
        self.rotation.set_lane(index, value.rotation);
        self.scale.set_lane(index, value.scale);
    }

    pub fn from_lanes(lanes: [Transform; 4]) -> Self {
        let mut out = Self::IDENTITY;
        for index in 0..4 {
            out.set_lane(index, lanes[index]);
        }
        out
    }

    pub fn to_lanes(&self) -> [Transform; 4] {
        [self.lane(0), self.lane(1), self.lane(2), self.lane(3)]
    }

    pub fn local_matrix_at(&self, index: usize) -> Mat4 {
        local_matrix(&self.lane(index))
    }
}

const _: () = assert!(core::mem::size_of::<Transformx4>() == 160);
const _: () = assert!(core::mem::size_of::<Transform>() == 40);
const _: () = assert!(core::mem::size_of::<Mat4>() == 64);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::det_math::is_finite;

    fn fnv1a(bytes: &[u8]) -> u64 {
        let mut hash = 0xcbf29ce484222325u64;
        for byte in bytes {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }

    fn quat_bits(q: Quat) -> [u32; 4] {
        [q.x.to_bits(), q.y.to_bits(), q.z.to_bits(), q.w.to_bits()]
    }

    fn vec_bits(v: Vec3) -> [u32; 3] {
        [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
    }

    fn mat_bits(m: Mat4) -> [u32; 16] {
        let mut out = [0u32; 16];
        for col in 0..4 {
            for row in 0..4 {
                out[col * 4 + row] = m.cols[col][row].to_bits();
            }
        }
        out
    }

    fn quat_angle(a: Quat, b: Quat) -> f32 {
        let dot = a.dot(b).abs().min(1.0) as f64;
        2.0 * dot.acos() as f32
    }

    fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    fn xorshift(state: &mut u32) -> u32 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *state = x;
        x
    }

    fn random_f32(state: &mut u32, min: f32, max: f32) -> f32 {
        let unit = (xorshift(state) as f32) / (u32::MAX as f32);
        min + (max - min) * unit
    }

    fn random_quat(state: &mut u32) -> Quat {
        let q = Quat::new(
            random_f32(state, -1.0, 1.0),
            random_f32(state, -1.0, 1.0),
            random_f32(state, -1.0, 1.0),
            random_f32(state, -1.0, 1.0),
        );
        q.normalize_or(Quat::IDENTITY)
    }

    #[test]
    fn quaternion_identities() {
        let q = quat_from_axis_angle(Vec3::new(0.3, -0.7, 0.5), 1.1);
        let id = Quat::IDENTITY;
        assert_eq!(id.mul(q), q);
        assert_eq!(q.mul(id), q);
        let conj = q.conjugate();
        let product = q.mul(conj);
        assert!(approx_eq(product.x, 0.0, 1e-5));
        assert!(approx_eq(product.y, 0.0, 1e-5));
        assert!(approx_eq(product.z, 0.0, 1e-5));
        assert!(approx_eq(product.w.abs(), 1.0, 1e-5));

        let a = quat_from_axis_angle(Vec3::Y, 0.5);
        let b = quat_from_axis_angle(Vec3::X, -0.8);
        let ab = a.mul(b);
        let v = Vec3::new(1.0, 2.0, -0.5);
        let left = ab.transform_vector(v);
        let right = a.transform_vector(b.transform_vector(v));
        assert!(approx_eq(left.x, right.x, 1e-5));
        assert!(approx_eq(left.y, right.y, 1e-5));
        assert!(approx_eq(left.z, right.z, 1e-5));
    }

    #[test]
    fn quaternion_rotation_matches_matrix() {
        let q = quat_from_axis_angle(Vec3::new(0.2, 0.9, -0.4), 1.3);
        let m = rotation_matrix(q);
        let v = Vec3::new(-1.5, 0.25, 2.0);
        let by_quat = q.transform_vector(v);
        let by_matrix = m.transform_vector(v);
        assert!(approx_eq(by_quat.x, by_matrix.x, 1e-5));
        assert!(approx_eq(by_quat.y, by_matrix.y, 1e-5));
        assert!(approx_eq(by_quat.z, by_matrix.z, 1e-5));

        let z = quat_from_axis_angle(Vec3::Z, core::f32::consts::FRAC_PI_2);
        let rotated = z.transform_vector(Vec3::X);
        assert!(approx_eq(rotated.x, 0.0, 1e-6));
        assert!(approx_eq(rotated.y, 1.0, 1e-6));
        assert!(approx_eq(rotated.z, 0.0, 1e-6));
    }

    #[test]
    fn quaternion_normalization_and_degenerate_fallbacks() {
        let fallback = Quat::new(0.0, 0.0, 0.0, 2.0);
        let zero = Quat::new(0.0, 0.0, 0.0, 0.0).normalize_or(fallback);
        assert_eq!(zero.w, 2.0);
        let nan = Quat::new(f32::NAN, 0.0, 0.0, 1.0).normalize_or(Quat::IDENTITY);
        assert_eq!(nan, Quat::IDENTITY);
        let tiny = Quat::new(0.0, 0.0, 0.0, 1e-8).normalize_or(fallback);
        assert_eq!(tiny.w, 2.0);

        let unit = Quat::new(0.0, 3.0, 0.0, 4.0).normalize_or(Quat::IDENTITY);
        assert!(approx_eq(unit.length_sq(), 1.0, 1e-6));

        let zero_axis = quat_from_axis_angle(Vec3::ZERO, 1.0);
        assert_eq!(zero_axis, Quat::IDENTITY);
        let nan_angle = quat_from_axis_angle(Vec3::X, f32::NAN);
        assert_eq!(nan_angle, Quat::IDENTITY);
        let cos_zero_axis = quat_from_cos_angle(Vec3::ZERO, 0.0);
        assert_eq!(cos_zero_axis, Quat::IDENTITY);
        let cos_nan = quat_from_cos_angle(Vec3::X, f32::NAN);
        assert_eq!(cos_nan, Quat::IDENTITY);
        let vectors_zero = quat_from_vectors(Vec3::ZERO, Vec3::X);
        assert_eq!(vectors_zero, Quat::IDENTITY);
        let vectors_nan = quat_from_vectors(Vec3::new(f32::NAN, 0.0, 0.0), Vec3::X);
        assert_eq!(vectors_nan, Quat::IDENTITY);
    }

    #[test]
    fn nlerp_uses_shortest_arc_and_fixed_zero_dot_rule() {
        let a = Quat::new(0.0, 0.0, 0.0, 1.0);
        let b = quat_from_axis_angle(Vec3::Z, 1.2);
        let opposite = b.neg();
        let x = a.nlerp(b, 0.35);
        let y = a.nlerp(opposite, 0.35);
        assert_eq!(quat_bits(x), quat_bits(y));

        let ortho_a = Quat::new(1.0, 0.0, 0.0, 0.0);
        let ortho_b = Quat::new(0.0, 1.0, 0.0, 0.0);
        let dot = ortho_a.dot(ortho_b);
        assert_eq!(dot, 0.0);
        let mid = ortho_a.nlerp(ortho_b, 0.5);
        assert!(mid.x > 0.0 && mid.y > 0.0 && mid.x == mid.y);
        assert_eq!(mid.z, 0.0);
        assert_eq!(mid.w, 0.0);

        let degenerate = a.nlerp(Quat::new(f32::NAN, 0.0, 0.0, 1.0), 0.5);
        assert_eq!(degenerate, Quat::IDENTITY);
        let bad_alpha = a.nlerp(b, f32::NAN);
        assert_eq!(bad_alpha, a);
        let zero_start = Quat::ZERO.nlerp(b, 0.5);
        assert!(zero_start.is_finite());
        assert!((zero_start.length_sq() - 1.0).abs() <= 1e-6);
        let zero_fallback = Quat::ZERO.normalize_or(Quat::ZERO);
        assert_eq!(zero_fallback, Quat::IDENTITY);
    }

    #[test]
    fn quaternion_sign_rules() {
        let q = Quat::new(0.0, 0.0, 1.0, -1.0);
        let flipped = q.positive_w();
        assert!(flipped.w > 0.0);
        assert_eq!(flipped.z, -1.0);

        let w_zero = Quat::new(-0.0, 0.0, -1.0, 0.0);
        let positive = w_zero.positive_w();
        assert_eq!(quat_bits(positive), quat_bits(w_zero));

        let canonical = w_zero.canonicalize();
        assert!(canonical.z > 0.0);
        assert_eq!(canonical.x.to_bits(), 0.0f32.to_bits());
        assert_eq!(canonical.w.to_bits(), 0.0f32.to_bits());

        let canonical_w = Quat::new(0.0, 0.0, 1.0, -1.0).canonicalize();
        assert!(canonical_w.w > 0.0);
        assert_eq!(canonical_w.z, -1.0);

        let negative_zero = Quat::new(-0.0, -0.0, -0.0, 1.0).canonicalize();
        assert_eq!(negative_zero.x.to_bits(), 0.0f32.to_bits());
        assert_eq!(negative_zero.y.to_bits(), 0.0f32.to_bits());
        assert_eq!(negative_zero.z.to_bits(), 0.0f32.to_bits());
    }

    #[test]
    fn from_vectors_handles_obtuse_and_opposite() {
        let from = Vec3::X;
        for degrees in [30.0f64, 90.0, 120.0, 170.0] {
            let radians = degrees.to_radians();
            let to = Vec3::new(radians.cos() as f32, radians.sin() as f32, 0.0);
            let q = quat_from_vectors(from, to);
            let angle = quat_angle(q, Quat::IDENTITY) as f64;
            assert!(
                (angle - radians).abs() <= 1e-4,
                "angle {degrees} mismatch: {angle} vs {radians}"
            );
            let mapped = q.transform_vector(from);
            assert!(approx_eq(mapped.x, to.x, 1e-4));
            assert!(approx_eq(mapped.y, to.y, 1e-4));
            assert!(approx_eq(mapped.z, to.z, 1e-4));
        }

        let opposite = quat_from_vectors(Vec3::X, Vec3::new(-1.0, 0.0, 0.0));
        let angle = quat_angle(opposite, Quat::IDENTITY);
        assert!((angle - core::f32::consts::PI).abs() <= 1e-4);
        let mapped = opposite.transform_vector(Vec3::X);
        assert!(approx_eq(mapped.x, -1.0, 1e-5));
        assert!(approx_eq(mapped.y, 0.0, 1e-5));
        assert!(approx_eq(mapped.z, 0.0, 1e-5));

        let same = quat_from_vectors(Vec3::Y, Vec3::Y);
        assert!(quat_angle(same, Quat::IDENTITY) <= 1e-5);
    }

    #[test]
    fn from_cos_and_axis_angle_cover_boundaries() {
        let identity = quat_from_cos_angle(Vec3::Z, 1.0);
        assert!(quat_angle(identity, Quat::IDENTITY) <= 1e-5);
        let clamped = quat_from_cos_angle(Vec3::Z, 5.0);
        assert!(quat_angle(clamped, Quat::IDENTITY) <= 1e-5);
        let half = quat_from_cos_angle(Vec3::Z, 0.0);
        let expected = quat_from_axis_angle(Vec3::Z, core::f32::consts::FRAC_PI_2);
        assert!(approx_eq(quat_angle(half, expected), 0.0, 1e-5));
        let pi_turn = quat_from_cos_angle(Vec3::Z, -1.0);
        let mapped = pi_turn.transform_vector(Vec3::X);
        assert!(approx_eq(mapped.x, -1.0, 1e-5));
        assert!(approx_eq(mapped.y, 0.0, 1e-5));

        let zero = quat_from_axis_angle(Vec3::Y, 0.0);
        assert_eq!(zero, Quat::IDENTITY);
        let unnormalized_axis = quat_from_axis_angle(Vec3::new(0.0, 2.0, 0.0), 1.0);
        let unit_axis = quat_from_axis_angle(Vec3::Y, 1.0);
        assert!(approx_eq(
            quat_angle(unnormalized_axis, unit_axis),
            0.0,
            1e-5
        ));
        let clamped_angle = quat_from_axis_angle(Vec3::Z, 100.0);
        assert!(clamped_angle.is_finite());
        assert!(approx_eq(
            quat_angle(clamped_angle, Quat::IDENTITY),
            0.0,
            1e-5
        ));
    }

    #[test]
    fn local_matrix_matches_trs_and_roundtrips() {
        let transform = Transform {
            translation: Vec3::new(1.5, -2.0, 0.75),
            rotation: quat_from_axis_angle(Vec3::new(0.3, 0.8, -0.5), 1.2),
            scale: Vec3::new(2.0, 0.5, 1.25),
        };
        let matrix = transform.to_matrix();
        let explicit_t = Mat4::from_cols([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [1.5, -2.0, 0.75, 1.0],
        ]);
        let explicit_r = rotation_matrix(transform.rotation);
        let explicit_s = Mat4::from_cols([
            [2.0, 0.0, 0.0, 0.0],
            [0.0, 0.5, 0.0, 0.0],
            [0.0, 0.0, 1.25, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        let reference = explicit_t.mul(explicit_r).mul(explicit_s);
        assert_eq!(mat_bits(matrix), mat_bits(reference));

        let point = Vec3::new(0.4, -0.2, 1.7);
        let by_matrix = matrix.transform_point(point);
        let scaled = Vec3::new(
            point.x * transform.scale.x,
            point.y * transform.scale.y,
            point.z * transform.scale.z,
        );
        let rotated = transform.rotation.transform_vector(scaled);
        let expected = rotated + transform.translation;
        assert!(approx_eq(by_matrix.x, expected.x, 1e-5));
        assert!(approx_eq(by_matrix.y, expected.y, 1e-5));
        assert!(approx_eq(by_matrix.z, expected.z, 1e-5));

        // Roundtrip: undo T, R and S to recover the original point.
        let untranslated = by_matrix - transform.translation;
        let unrotated = transform
            .rotation
            .conjugate()
            .transform_vector(untranslated);
        let recovered = Vec3::new(
            unrotated.x / transform.scale.x,
            unrotated.y / transform.scale.y,
            unrotated.z / transform.scale.z,
        );
        assert!(approx_eq(recovered.x, point.x, 1e-5));
        assert!(approx_eq(recovered.y, point.y, 1e-5));
        assert!(approx_eq(recovered.z, point.z, 1e-5));
    }

    #[test]
    fn matrix_multiply_transforms_points_left_to_right() {
        let a = Transform {
            translation: Vec3::new(1.0, 2.0, 3.0),
            rotation: quat_from_axis_angle(Vec3::Y, 0.7),
            scale: Vec3::new(1.0, 1.0, 1.0),
        }
        .to_matrix();
        let b = Transform {
            translation: Vec3::new(-0.5, 0.25, 2.0),
            rotation: quat_from_axis_angle(Vec3::X, -0.4),
            scale: Vec3::new(1.0, 1.0, 1.0),
        }
        .to_matrix();
        let point = Vec3::new(0.2, -0.8, 1.3);
        let composed = a.mul(b).transform_point(point);
        let sequential = a.transform_point(b.transform_point(point));
        assert!(approx_eq(composed.x, sequential.x, 1e-5));
        assert!(approx_eq(composed.y, sequential.y, 1e-5));
        assert!(approx_eq(composed.z, sequential.z, 1e-5));

        let vector = Vec3::new(0.3, 0.4, -0.5);
        let composed_v = a.mul(b).transform_vector(vector);
        let sequential_v = a.transform_vector(b.transform_vector(vector));
        assert!(approx_eq(composed_v.x, sequential_v.x, 1e-5));
        assert!(approx_eq(composed_v.y, sequential_v.y, 1e-5));
        assert!(approx_eq(composed_v.z, sequential_v.z, 1e-5));
    }

    #[test]
    fn normal_matrix_matches_geometric_normal() {
        let transform = Transform {
            translation: Vec3::new(4.0, -1.0, 2.0),
            rotation: quat_from_axis_angle(Vec3::new(1.0, 0.4, -0.2), 0.9),
            scale: Vec3::new(2.0, 0.5, 3.0),
        };
        let model = transform.to_matrix();
        let normal_mat = normal_matrix(model);
        let p0 = Vec3::new(0.0, 0.0, 0.0);
        let p1 = Vec3::new(1.0, 0.0, 0.0);
        let p2 = Vec3::new(0.0, 1.0, 0.0);
        let world0 = model.transform_point(p0);
        let world1 = model.transform_point(p1);
        let world2 = model.transform_point(p2);
        let geometric = world1
            .sub(world0)
            .cross(world2.sub(world0))
            .normalize_or(Vec3::Z);
        let local_normal = Vec3::Z;
        let transformed_normal = normal_mat
            .transform_vector(local_normal)
            .normalize_or(Vec3::Z);
        assert!(approx_eq(transformed_normal.x, geometric.x, 1e-5));
        assert!(approx_eq(transformed_normal.y, geometric.y, 1e-5));
        assert!(approx_eq(transformed_normal.z, geometric.z, 1e-5));

        let mirrored = Transform {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::new(-1.0, 2.0, 0.5),
        }
        .to_matrix();
        let mirrored_normal = normal_matrix(mirrored);
        let expected = Vec3::new(-1.0, 0.5, 0.0).normalize_or(Vec3::X);
        let got = mirrored_normal
            .transform_vector(Vec3::new(1.0, 1.0, 0.0))
            .normalize_or(Vec3::X);
        assert!(approx_eq(got.x, expected.x, 1e-5));
        assert!(approx_eq(got.y, expected.y, 1e-5));
        assert!(approx_eq(got.z, expected.z, 1e-5));
    }

    #[test]
    fn degenerate_math_returns_finite_values() {
        let zero_scale = Transform {
            translation: Vec3::new(f32::NAN, 1.0, 2.0),
            rotation: Quat::new(f32::NAN, 0.0, 0.0, 1.0),
            scale: Vec3::new(0.0, 0.0, 0.0),
        }
        .to_matrix();
        assert!(zero_scale.is_finite());
        assert!(normal_matrix(zero_scale).is_finite());

        let bad = Mat4::from_cols([[f32::NAN; 4]; 4]);
        assert_eq!(bad.sanitize(), Mat4::IDENTITY);
        assert!(bad.transform_point(Vec3::new(1.0, 2.0, 3.0)).is_finite());
        assert_eq!(
            normal_matrix(Mat4::from_cols([[0.0; 4]; 4])),
            Mat4::IDENTITY
        );

        let q = Quat::new(f32::NAN, 2.0, 0.0, 0.0);
        let v = Vec3::new(1.0, 2.0, 3.0);
        assert_eq!(q.transform_vector(v), v);
        assert!(q.mul(Quat::IDENTITY).is_finite());
        assert!(q.positive_w().is_finite());
        assert!(q.canonicalize().is_finite());
    }

    fn soa_pass(seed: u32) -> Vec<u8> {
        let mut state = seed;
        let mut bytes = Vec::new();
        for _ in 0..64 {
            let mut lanes = [Transform::IDENTITY; 4];
            let mut vecs_a = [Vec3::ZERO; 4];
            let mut vecs_b = [Vec3::ZERO; 4];
            let mut quats_b = [Quat::IDENTITY; 4];
            let mut alpha = [0.0f32; 4];
            for lane in 0..4 {
                lanes[lane] = Transform {
                    translation: Vec3::new(
                        random_f32(&mut state, -5.0, 5.0),
                        random_f32(&mut state, -5.0, 5.0),
                        random_f32(&mut state, -5.0, 5.0),
                    ),
                    rotation: random_quat(&mut state),
                    scale: Vec3::new(
                        random_f32(&mut state, 0.25, 3.0),
                        random_f32(&mut state, 0.25, 3.0),
                        random_f32(&mut state, 0.25, 3.0),
                    ),
                };
                vecs_a[lane] = Vec3::new(
                    random_f32(&mut state, -3.0, 3.0),
                    random_f32(&mut state, -3.0, 3.0),
                    random_f32(&mut state, -3.0, 3.0),
                );
                vecs_b[lane] = Vec3::new(
                    random_f32(&mut state, -3.0, 3.0),
                    random_f32(&mut state, -3.0, 3.0),
                    random_f32(&mut state, -3.0, 3.0),
                );
                quats_b[lane] = random_quat(&mut state);
                alpha[lane] = random_f32(&mut state, 0.0, 1.0);
            }
            let quats_a = [
                lanes[0].rotation,
                lanes[1].rotation,
                lanes[2].rotation,
                lanes[3].rotation,
            ];
            let soa_t = Transformx4::from_lanes(lanes);
            let soa_a = Vec3x4::from_lanes(vecs_a);
            let soa_b = Vec3x4::from_lanes(vecs_b);
            let soa_qa = Quatx4::from_lanes(quats_a);
            let soa_qb = Quatx4::from_lanes(quats_b);

            let soa_add = soa_a.add(soa_b);
            let soa_sub = soa_a.sub(soa_b);
            let soa_cross = soa_a.cross(soa_b);
            let soa_lerp = Vec3x4::lerp(soa_a, soa_b, alpha);
            let soa_norm = soa_a.normalize_or(Vec3x4::splat(Vec3::Z));
            let soa_dot = soa_a.dot(soa_b);
            let soa_len = soa_a.length_sq();
            let soa_mul = soa_qa.mul(soa_qb);
            let soa_conj = soa_qa.conjugate();
            let soa_nlerp = Quatx4::nlerp(soa_qa, soa_qb, alpha);
            let soa_qnorm = soa_qa.normalize_or(Quatx4::IDENTITY);
            let soa_pw = soa_qa.positive_w();
            let soa_tv = soa_qa.transform_vector(soa_a);

            for lane in 0..4 {
                assert_eq!(
                    vec_bits(vecs_a[lane].add(vecs_b[lane])),
                    vec_bits(soa_add.lane(lane))
                );
                assert_eq!(
                    vec_bits(vecs_a[lane].sub(vecs_b[lane])),
                    vec_bits(soa_sub.lane(lane))
                );
                assert_eq!(
                    vec_bits(vecs_a[lane].cross(vecs_b[lane])),
                    vec_bits(soa_cross.lane(lane))
                );
                assert_eq!(
                    vec_bits(Vec3::lerp(vecs_a[lane], vecs_b[lane], alpha[lane])),
                    vec_bits(soa_lerp.lane(lane))
                );
                assert_eq!(
                    vec_bits(vecs_a[lane].normalize_or(Vec3::Z)),
                    vec_bits(soa_norm.lane(lane))
                );
                assert_eq!(
                    vecs_a[lane].dot(vecs_b[lane]).to_bits(),
                    soa_dot[lane].to_bits()
                );
                assert_eq!(vecs_a[lane].length_sq().to_bits(), soa_len[lane].to_bits());
                assert_eq!(
                    quat_bits(quats_a[lane].mul(quats_b[lane])),
                    quat_bits(soa_mul.lane(lane))
                );
                assert_eq!(
                    quat_bits(quats_a[lane].conjugate()),
                    quat_bits(soa_conj.lane(lane))
                );
                assert_eq!(
                    quat_bits(quats_a[lane].nlerp(quats_b[lane], alpha[lane])),
                    quat_bits(soa_nlerp.lane(lane))
                );
                assert_eq!(
                    quat_bits(quats_a[lane].normalize_or(Quat::IDENTITY)),
                    quat_bits(soa_qnorm.lane(lane))
                );
                assert_eq!(
                    quat_bits(quats_a[lane].positive_w()),
                    quat_bits(soa_pw.lane(lane))
                );
                assert_eq!(
                    vec_bits(quats_a[lane].transform_vector(vecs_a[lane])),
                    vec_bits(soa_tv.lane(lane))
                );
                let scalar_mat = lanes[lane].to_matrix();
                assert_eq!(mat_bits(scalar_mat), mat_bits(soa_t.lane(lane).to_matrix()));
                assert_eq!(mat_bits(scalar_mat), mat_bits(soa_t.local_matrix_at(lane)));
                for value in vec_bits(soa_add.lane(lane)) {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                for value in quat_bits(soa_mul.lane(lane)) {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
        bytes
    }

    #[test]
    fn scalar_and_soa4_match_bitwise_and_repeat_identically() {
        let first = soa_pass(0x1234_5678);
        let second = soa_pass(0x1234_5678);
        assert_eq!(first, second);
        assert_eq!(fnv1a(&first), fnv1a(&second));
    }

    #[test]
    fn scalar_path_is_stable_across_runs() {
        let mut state = 0xdead_beefu32;
        let mut first = Vec::new();
        for _ in 0..32 {
            let q = random_quat(&mut state);
            let v = Vec3::new(
                random_f32(&mut state, -2.0, 2.0),
                random_f32(&mut state, -2.0, 2.0),
                random_f32(&mut state, -2.0, 2.0),
            );
            let r = q.transform_vector(v);
            for value in quat_bits(q) {
                first.extend_from_slice(&value.to_le_bytes());
            }
            for value in vec_bits(r) {
                first.extend_from_slice(&value.to_le_bytes());
            }
        }
        let mut state = 0xdead_beefu32;
        let mut second = Vec::new();
        for _ in 0..32 {
            let q = random_quat(&mut state);
            let v = Vec3::new(
                random_f32(&mut state, -2.0, 2.0),
                random_f32(&mut state, -2.0, 2.0),
                random_f32(&mut state, -2.0, 2.0),
            );
            let r = q.transform_vector(v);
            for value in quat_bits(q) {
                second.extend_from_slice(&value.to_le_bytes());
            }
            for value in vec_bits(r) {
                second.extend_from_slice(&value.to_le_bytes());
            }
        }
        assert_eq!(fnv1a(&first), fnv1a(&second));
    }

    #[test]
    fn soa4_layout_and_conversion_roundtrip() {
        assert_eq!(core::mem::size_of::<Transformx4>(), 160);
        assert_eq!(core::mem::size_of::<Transform>(), 40);
        let lanes = [
            Transform {
                translation: Vec3::new(1.0, 2.0, 3.0),
                rotation: quat_from_axis_angle(Vec3::Z, 0.4),
                scale: Vec3::new(1.0, 2.0, 3.0),
            },
            Transform::IDENTITY,
            Transform {
                translation: Vec3::new(-1.0, 0.5, 0.25),
                rotation: quat_from_axis_angle(Vec3::X, -1.1),
                scale: Vec3::new(0.5, 1.0, 2.0),
            },
            Transform {
                translation: Vec3::new(0.0, -3.0, 4.0),
                rotation: quat_from_axis_angle(Vec3::Y, 2.0),
                scale: Vec3::new(2.0, 2.0, 0.25),
            },
        ];
        let soa = Transformx4::from_lanes(lanes);
        assert_eq!(soa.to_lanes(), lanes);
        for index in 0..4 {
            let mut single = Transformx4::IDENTITY;
            single.set_lane(index, lanes[index]);
            assert_eq!(single.lane(index), lanes[index]);
        }
        assert_eq!(Transformx4::default(), Transformx4::IDENTITY);
        assert_eq!(Quatx4::default(), Quatx4::IDENTITY);
        let t = Transformx4::default();
        for index in 0..4 {
            assert_eq!(t.lane(index), Transform::IDENTITY);
        }
    }

    #[test]
    fn glam_boundary_roundtrip() {
        let v = Vec3::new(1.0, -2.0, 0.5);
        assert_eq!(Vec3::from_glam(v.to_glam()), v);
        let q = quat_from_axis_angle(Vec3::new(1.0, 2.0, 3.0), 0.75);
        let q_glam = q.to_glam();
        assert_eq!(Quat::from_glam(q_glam), q);
        let m = Transform {
            translation: Vec3::new(1.0, 2.0, 3.0),
            rotation: q,
            scale: Vec3::new(1.0, 2.0, 0.5),
        }
        .to_matrix();
        assert_eq!(Mat4::from_glam(m.to_glam()), m);
        assert!(is_finite(q.w));
    }

    #[test]
    fn finite_fast_paths_match_public_helpers_bitwise() {
        let mut state = 0x9E37_79B9u32;
        let old_local = |transform: &Transform| {
            translation_matrix(transform.translation)
                .mul(rotation_matrix_unit(transform.rotation.normalize_or(Quat::IDENTITY)))
                .mul(scale_matrix(transform.scale))
                .sanitize()
        };
        for _ in 0..200 {
            let transform = Transform {
                translation: Vec3::new(
                    random_f32(&mut state, -10.0, 10.0),
                    random_f32(&mut state, -10.0, 10.0),
                    random_f32(&mut state, -10.0, 10.0),
                ),
                rotation: random_quat(&mut state),
                scale: Vec3::new(
                    random_f32(&mut state, -3.0, 3.0),
                    random_f32(&mut state, -3.0, 3.0),
                    random_f32(&mut state, -3.0, 3.0),
                ),
            };
            assert_eq!(
                mat_bits(local_matrix(&transform)),
                mat_bits(old_local(&transform)),
                "{transform:?}"
            );

            let a = random_quat(&mut state);
            let b = random_quat(&mut state);
            let alpha = random_f32(&mut state, 0.0, 1.0);
            assert_eq!(
                quat_bits(nlerp_quat_finite(a, b, alpha)),
                quat_bits(a.nlerp(b, alpha))
            );
            let va = Vec3::new(
                random_f32(&mut state, -5.0, 5.0),
                random_f32(&mut state, -5.0, 5.0),
                random_f32(&mut state, -5.0, 5.0),
            );
            let vb = Vec3::new(
                random_f32(&mut state, -5.0, 5.0),
                random_f32(&mut state, -5.0, 5.0),
                random_f32(&mut state, -5.0, 5.0),
            );
            assert_eq!(
                vec_bits(lerp_vec3_finite(va, vb, alpha)),
                vec_bits(Vec3::lerp(va, vb, alpha))
            );
            let fallback = random_quat(&mut state);
            assert_eq!(
                quat_bits(normalize_quat_or_finite(a, fallback)),
                quat_bits(a.normalize_or(fallback))
            );
        }
    }
}

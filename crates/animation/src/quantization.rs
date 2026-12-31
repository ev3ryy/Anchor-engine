//! Quantized animation key values: IEEE binary16 vectors and 48-bit quaternions.

use crate::det_math::round_ties_even_i64;
use crate::error::{ClipError, Error};
use crate::math::{Quat, Vec3};

pub const FLOAT3_KEY_BYTES: usize = 6;
pub const QUAT_KEY_BYTES: usize = 6;
pub const F16_MAX_FINITE: f32 = 65504.0;

const F16_SIGN: u16 = 0x8000;
const F16_EXP_MASK: u16 = 0x7C00;
const F16_MANTISSA_MASK: u16 = 0x03FF;
const F16_BIAS_DELTA: u32 = (254 - 15) << 23;

const QUAT_KEY_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
const QUAT_KEY_VALUE_MASK: u64 = 0x7FFF;
const QUAT_KEY_SCALE: f32 = core::f32::consts::SQRT_2 / 32767.0;
const QUAT_KEY_OFFSET: f32 = -core::f32::consts::SQRT_2 / 2.0;
const QUAT_KEY_ENCODE_SCALE: f64 = 32767.0;
const QUAT_KEY_ENCODE_INV_SQRT_2: f64 = core::f64::consts::FRAC_1_SQRT_2;
const QUAT_KEY_ENCODE_SQRT_2: f64 = core::f64::consts::SQRT_2;

/// Decode IEEE binary16 bits to `f32`, matching `math.rs::f16_to_f32` from ozz.
pub fn decode_f16(bits: u16) -> f32 {
    let sign = u32::from(bits & F16_SIGN);
    let expo = u32::from(bits & F16_EXP_MASK);
    if expo == u32::from(F16_EXP_MASK) {
        let base = bits & F16_MANTISSA_MASK;
        if base != 0 {
            return f32::NAN;
        }
        return if sign == u32::from(F16_SIGN) {
            f32::NEG_INFINITY
        } else {
            f32::INFINITY
        };
    }
    let expmant = u32::from(bits & 0x7FFF);
    let magic = f32::from_bits(F16_BIAS_DELTA);
    let shifted = f32::from_bits(expmant << 13);
    let scaled = (shifted * magic).to_bits();
    f32::from_bits((sign << 16) | scaled)
}

/// Encode `f32` to IEEE binary16 with round-to-nearest-even. Non-finite values
/// and values outside the finite half range are rejected.
pub fn encode_f16(value: f32) -> Result<u16, Error> {
    if !value.is_finite() {
        return Err(ClipError::Quantization(format!("non-finite f16 input {value}")).into());
    }
    if value.abs() > F16_MAX_FINITE {
        return Err(ClipError::F16Overflow(format!("{value} exceeds {F16_MAX_FINITE}")).into());
    }
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mantissa = bits & 0x007F_FFFF;

    if exp == 0 {
        return Ok(sign);
    }

    let unbiased = exp - 127;
    if unbiased >= -14 {
        let mut half_exp = (unbiased + 15) as u32;
        let mut half_mant = mantissa >> 13;
        let remainder = mantissa & 0x1FFF;
        let halfway = 1u32 << 12;
        if remainder > halfway || (remainder == halfway && (half_mant & 1) != 0) {
            half_mant += 1;
        }
        if half_mant == 0x400 {
            half_mant = 0;
            half_exp += 1;
        }
        if half_exp >= 31 {
            return Err(ClipError::F16Overflow(format!("{value} rounds past f16 max")).into());
        }
        return Ok(sign | ((half_exp as u16) << 10) | (half_mant as u16));
    }

    let drop = (-unbiased - 1) as u32;
    if drop >= 32 {
        return Ok(sign);
    }
    let significand = mantissa | 0x0080_0000;
    let kept = significand >> drop;
    let halfway = 1u32 << (drop - 1);
    let remainder_mask = (1u32 << drop) - 1;
    let remainder = significand & remainder_mask;
    let mut rounded = kept;
    if remainder > halfway || (remainder == halfway && (kept & 1) != 0) {
        rounded += 1;
    }
    Ok(sign | rounded as u16)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Float3Key {
    raw: [u16; 3],
}

impl Float3Key {
    pub const fn from_raw(raw: [u16; 3]) -> Self {
        Self { raw }
    }

    pub const fn raw(self) -> [u16; 3] {
        self.raw
    }

    pub fn encode(value: Vec3) -> Result<Self, Error> {
        if !value.is_finite() {
            return Err(ClipError::Quantization(format!("non-finite vector {value:?}")).into());
        }
        let x = encode_f16(value.x)?;
        let y = encode_f16(value.y)?;
        let z = encode_f16(value.z)?;
        Ok(Self { raw: [x, y, z] })
    }

    pub fn decode(self) -> Vec3 {
        Vec3::new(
            decode_f16(self.raw[0]),
            decode_f16(self.raw[1]),
            decode_f16(self.raw[2]),
        )
    }

    pub fn to_bytes(self) -> [u8; FLOAT3_KEY_BYTES] {
        let [x, y, z] = self.raw;
        let x = x.to_le_bytes();
        let y = y.to_le_bytes();
        let z = z.to_le_bytes();
        [x[0], x[1], y[0], y[1], z[0], z[1]]
    }

    pub fn from_bytes(bytes: [u8; FLOAT3_KEY_BYTES]) -> Self {
        let x = u16::from_le_bytes([bytes[0], bytes[1]]);
        let y = u16::from_le_bytes([bytes[2], bytes[3]]);
        let z = u16::from_le_bytes([bytes[4], bytes[5]]);
        Self { raw: [x, y, z] }
    }
}

/// 48-bit quaternion key: 2 bits largest-component index, 1 sign bit for the
/// omitted component, three 15-bit quantized components.
///
/// Layout (little-endian bit numbering): `i` in bits 0..2, sign in bit 2,
/// then `k0` in bits 3..18, `k1` in bits 18..33 and `k2` in bits 33..48 for the
/// remaining components in ascending component order `(x, y, z, w)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuatKey {
    bits: u64,
}

impl QuatKey {
    pub fn from_raw(bits: u64) -> Option<Self> {
        if bits & !QUAT_KEY_MASK != 0 {
            None
        } else {
            Some(Self { bits })
        }
    }

    pub const fn bits(self) -> u64 {
        self.bits
    }

    pub fn encode(value: Quat) -> Result<Self, Error> {
        if !value.is_finite() {
            return Err(ClipError::Quantization("non-finite quaternion".to_string()).into());
        }
        let len_sq = value.length_sq();
        if !(len_sq > 1.0e-12) {
            return Err(ClipError::Quantization("zero quaternion".to_string()).into());
        }
        let normalized = value.normalize_or(Quat::IDENTITY);
        let components = [normalized.x, normalized.y, normalized.z, normalized.w];
        let mut largest = 0usize;
        let mut largest_abs = components[0].abs();
        for (index, value) in components.iter().enumerate().skip(1) {
            let magnitude = value.abs();
            if magnitude > largest_abs {
                largest = index;
                largest_abs = magnitude;
            }
        }
        let sign = u64::from(components[largest] < 0.0);
        let mut quantized = [0u64; 3];
        let mut slot = 0usize;
        for (index, value) in components.iter().enumerate() {
            if index == largest {
                continue;
            }
            let scaled = (f64::from(*value) + QUAT_KEY_ENCODE_INV_SQRT_2) * QUAT_KEY_ENCODE_SCALE
                / QUAT_KEY_ENCODE_SQRT_2;
            let rounded = round_ties_even_i64(scaled).clamp(0, 32767) as u64;
            if let Some(target) = quantized.get_mut(slot) {
                *target = rounded;
            }
            slot += 1;
        }
        let bits = (largest as u64)
            | (sign << 2)
            | (quantized[0] << 3)
            | (quantized[1] << 18)
            | (quantized[2] << 33);
        Ok(Self {
            bits: bits & QUAT_KEY_MASK,
        })
    }

    pub fn decode(self) -> Quat {
        let largest = (self.bits & 0x3) as usize;
        let sign = (self.bits >> 2) & 1;
        let values = [
            (self.bits >> 3) & QUAT_KEY_VALUE_MASK,
            (self.bits >> 18) & QUAT_KEY_VALUE_MASK,
            (self.bits >> 33) & QUAT_KEY_VALUE_MASK,
        ];
        let mut components = [0.0f32; 4];
        let mut slot = 0usize;
        for (index, component) in components.iter_mut().enumerate() {
            if index == largest {
                continue;
            }
            let encoded = values.get(slot).copied().unwrap_or(0);
            *component = QUAT_KEY_SCALE * (encoded as f32) + QUAT_KEY_OFFSET;
            slot += 1;
        }
        let sum_sq = ((components[0] * components[0] + components[1] * components[1])
            + components[2] * components[2])
            + components[3] * components[3];
        let remaining = 1.0 - sum_sq;
        let magnitude = if remaining > 0.0 {
            remaining.sqrt()
        } else {
            0.0
        };
        if let Some(target) = components.get_mut(largest) {
            *target = if sign != 0 { -magnitude } else { magnitude };
        }
        let decoded = Quat::new(
            components[0],
            components[1],
            components[2],
            components[3],
        );
        let length_sq = decoded.length_sq();
        if !decoded.is_finite() || !(length_sq > 1.0e-12) {
            Quat::IDENTITY
        } else {
            decoded.normalize_or(Quat::IDENTITY)
        }
    }

    pub fn to_bytes(self) -> [u8; QUAT_KEY_BYTES] {
        let bytes = self.bits.to_le_bytes();
        [bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]]
    }

    pub fn from_bytes(bytes: [u8; QUAT_KEY_BYTES]) -> Self {
        let mut raw = [0u8; 8];
        raw[..QUAT_KEY_BYTES].copy_from_slice(&bytes);
        let bits = u64::from_le_bytes(raw) & QUAT_KEY_MASK;
        Self { bits }
    }
}

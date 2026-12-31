//! Deterministic scalar math shared by simulation paths.
//!
//! `sin_cos`, `asin` and `acos` use the Jolt/ozz polynomial approximations and
//! contain no calls into the platform math library. `sin_cos` is accurate to
//! `1e-5` for `|x| <= 1024`; callers must bound angles (`quat_from_axis_angle`
//! clamps to `[-2*PI, 2*PI]`). Non-finite or unrecoverable inputs return a
//! finite fallback instead of NaN.

pub const PI: f32 = core::f32::consts::PI;
pub const FRAC_PI_2: f32 = core::f32::consts::FRAC_PI_2;
pub const FRAC_2_PI: f32 = core::f32::consts::FRAC_2_PI;
pub const TAU: f32 = core::f32::consts::TAU;

const SIGN_BIT: u32 = 0x8000_0000;
const NORMALIZE_EPSILON_SQ: f32 = 1e-12;

fn sign_mask(value: f32) -> u32 {
    if value < 0.0 { SIGN_BIT } else { 0 }
}

fn xor_sign(value: f32, mask: u32) -> f32 {
    f32::from_bits(value.to_bits() ^ mask)
}

#[inline]
pub fn is_finite(value: f32) -> bool {
    value.is_finite()
}

#[inline]
pub fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

#[inline]
pub fn sqrt(value: f32) -> f32 {
    if value > 0.0 { value.sqrt() } else { 0.0 }
}

/// `1 / sqrt(x)` with a finite fallback of `0.0` for non-positive or non-finite inputs.
#[inline]
pub fn safe_rsqrt(value: f32) -> f32 {
    if !(value > 0.0) {
        return 0.0;
    }
    let result = 1.0 / value.sqrt();
    finite_or(result, 0.0)
}

pub fn normalize_or(vector: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    if !is_finite(vector[0]) || !is_finite(vector[1]) || !is_finite(vector[2]) {
        return fallback;
    }
    let x = vector[0];
    let y = vector[1];
    let z = vector[2];
    let len_sq = (x * x + y * y) + z * z;
    if !(len_sq > NORMALIZE_EPSILON_SQ) || !len_sq.is_finite() {
        return fallback;
    }
    let inv = safe_rsqrt(len_sq);
    let normalized = [x * inv, y * inv, z * inv];
    if !is_finite(normalized[0]) || !is_finite(normalized[1]) || !is_finite(normalized[2]) {
        return fallback;
    }
    normalized
}

#[allow(clippy::excessive_precision)]
fn sin_cos_checked(value: f32) -> (f32, f32) {
    const N1: f32 = 1.5703125;
    const N2: f32 = 0.0004837512969970703125;
    const N3: f32 = 7.549789948768648e-8;

    const C1: f32 = 2.443315711809948e-5;
    const C2: f32 = 1.388731625493765e-3;
    const C3: f32 = 4.166664568298827e-2;

    const S1: f32 = -1.9515295891e-4;
    const S2: f32 = 8.3321608736e-3;
    const S3: f32 = 1.6666654611e-1;

    let mut sin_sign = sign_mask(value);
    let x_abs = value.abs();
    let quadrant = (FRAC_2_PI * x_abs + 0.5) as i32;
    let quadrant_f = quadrant as f32;
    let x = ((x_abs - quadrant_f * N1) - quadrant_f * N2) - quadrant_f * N3;
    let x2 = x * x;

    let taylor_cos = ((C1 * x2 - C2) * x2 + C3) * x2 * x2 - 0.5 * x2 + 1.0;
    let taylor_sin = ((S1 * x2 + S2) * x2 - S3) * x2 * x + x;

    let q = quadrant as u32;
    let bit1 = q << 31;
    let bit2 = (q << 30) & SIGN_BIT;
    let use_cos = bit1 == SIGN_BIT;

    let (sin_value, cos_value) = if use_cos {
        (taylor_cos, taylor_sin)
    } else {
        (taylor_sin, taylor_cos)
    };

    sin_sign ^= bit2;
    let cos_sign = bit1 ^ bit2;
    (xor_sign(sin_value, sin_sign), xor_sign(cos_value, cos_sign))
}

pub fn sin_cos(value: f32) -> (f32, f32) {
    if !value.is_finite() {
        return (0.0, 1.0);
    }
    let (sin_value, cos_value) = sin_cos_checked(value);
    if !sin_value.is_finite() || !cos_value.is_finite() {
        return (0.0, 1.0);
    }
    (sin_value, cos_value)
}

pub fn sin(value: f32) -> f32 {
    sin_cos(value).0
}

pub fn cos(value: f32) -> f32 {
    sin_cos(value).1
}

#[allow(clippy::excessive_precision)]
fn asin_checked(value: f32) -> f32 {
    const N1: f32 = 4.2163199048e-2;
    const N2: f32 = 2.4181311049e-2;
    const N3: f32 = 4.5470025998e-2;
    const N4: f32 = 7.4953002686e-2;
    const N5: f32 = 1.6666752422e-1;

    let asin_sign = sign_mask(value);
    let abs = value.abs();
    let a = if abs > 1.0 { 1.0 } else { abs };

    let z1 = a * a;
    let x1 = a;
    let z2 = 0.5 * (1.0 - a);
    let x2 = z2.sqrt();
    let greater = a > 0.5;

    let mut z = if greater { z2 } else { z1 };
    let x = if greater { x2 } else { x1 };

    z = ((((N1 * z + N2) * z + N3) * z + N4) * z + N5) * z * x + x;
    if greater {
        z = FRAC_PI_2 - (z + z);
    }
    xor_sign(z, asin_sign)
}

pub fn asin(value: f32) -> f32 {
    if value.is_nan() {
        return 0.0;
    }
    let result = asin_checked(value);
    if result.is_finite() { result } else { 0.0 }
}

pub fn acos(value: f32) -> f32 {
    if value.is_nan() {
        return FRAC_PI_2;
    }
    let result = FRAC_PI_2 - asin_checked(value);
    if result.is_finite() {
        result
    } else {
        FRAC_PI_2
    }
}

/// Round to nearest integer, ties to even, saturating outside the `i64` range.
pub fn round_ties_even_i64(value: f64) -> i64 {
    if value.is_nan() {
        return 0;
    }
    const I64_MIN_BOUND: f64 = -9_223_372_036_854_775_808.0;
    const I64_MAX_BOUND: f64 = 9_223_372_036_854_775_808.0;
    const EXACT_INTEGER_LIMIT: f64 = 4_503_599_627_370_496.0;
    if value >= I64_MAX_BOUND {
        return i64::MAX;
    }
    if value <= I64_MIN_BOUND {
        return i64::MIN;
    }
    if value >= EXACT_INTEGER_LIMIT || value <= -EXACT_INTEGER_LIMIT {
        return value as i64;
    }
    let truncated = value as i64;
    let diff = value - truncated as f64;
    if diff > 0.5 {
        truncated + 1
    } else if diff < -0.5 {
        truncated - 1
    } else if diff == 0.5 || diff == -0.5 {
        if truncated & 1 == 0 {
            truncated
        } else if diff > 0.0 {
            truncated + 1
        } else {
            truncated - 1
        }
    } else {
        truncated
    }
}

/// Round to nearest integer, ties to even, saturating outside the `i32` range.
pub fn round_ties_even_i32(value: f32) -> i32 {
    if value.is_nan() {
        return 0;
    }
    let rounded = round_ties_even_i64(value as f64);
    if rounded > i32::MAX as i64 {
        i32::MAX
    } else if rounded < i32::MIN as i64 {
        i32::MIN
    } else {
        rounded as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sin_cos_matches_f64_grid() {
        let mut x = -1024.0f32;
        while x <= 1024.0 {
            let (sin_value, cos_value) = sin_cos(x);
            let expected_sin = (x as f64).sin();
            let expected_cos = (x as f64).cos();
            assert!(
                (sin_value as f64 - expected_sin).abs() <= 1e-5,
                "sin mismatch at {x}: {sin_value} vs {expected_sin}"
            );
            assert!(
                (cos_value as f64 - expected_cos).abs() <= 1e-5,
                "cos mismatch at {x}: {cos_value} vs {expected_cos}"
            );
            x += 0.37;
        }
        let mut x = -8.0f32;
        while x <= 8.0 {
            let (sin_value, cos_value) = sin_cos(x);
            let expected_sin = (x as f64).sin();
            let expected_cos = (x as f64).cos();
            assert!((sin_value as f64 - expected_sin).abs() <= 1e-5);
            assert!((cos_value as f64 - expected_cos).abs() <= 1e-5);
            x += 0.001;
        }
        for x in [-1024.0f32, -1023.5, 1023.5, 1024.0] {
            let (sin_value, cos_value) = sin_cos(x);
            let expected_sin = (x as f64).sin();
            let expected_cos = (x as f64).cos();
            assert!((sin_value as f64 - expected_sin).abs() <= 1e-5);
            assert!((cos_value as f64 - expected_cos).abs() <= 1e-5);
        }
    }

    #[test]
    fn sin_cos_boundaries_near_quadrants() {
        for k in -660..=660 {
            let base = k as f64 * std::f64::consts::FRAC_PI_2;
            let x = base as f32;
            let (sin_value, cos_value) = sin_cos(x);
            let expected_sin = (x as f64).sin();
            let expected_cos = (x as f64).cos();
            assert!((sin_value as f64 - expected_sin).abs() <= 1e-5);
            assert!((cos_value as f64 - expected_cos).abs() <= 1e-5);
        }
    }

    #[test]
    fn asin_acos_match_f64_grid() {
        let mut i = -1000i32;
        while i <= 1000 {
            let x = i as f32 / 1000.0;
            let asin_value = asin(x);
            let acos_value = acos(x);
            let expected_asin = (x as f64).asin();
            let expected_acos = (x as f64).acos();
            assert!(
                (asin_value as f64 - expected_asin).abs() <= 1e-5,
                "asin mismatch at {x}: {asin_value} vs {expected_asin}"
            );
            assert!(
                (acos_value as f64 - expected_acos).abs() <= 1e-5,
                "acos mismatch at {x}: {acos_value} vs {expected_acos}"
            );
            i += 1;
        }
        assert!((asin(0.5) - (0.5f64).asin() as f32).abs() <= 1e-5);
        assert!((asin(1.0) - FRAC_PI_2).abs() <= 1e-5);
        assert!((asin(-1.0) + FRAC_PI_2).abs() <= 1e-5);
        assert!(acos(1.0) <= 1e-5);
        assert!((acos(-1.0) - PI).abs() <= 1e-5);
        assert!((asin(2.0) - FRAC_PI_2).abs() <= 1e-5);
        assert!((asin(-2.0) + FRAC_PI_2).abs() <= 1e-5);
        assert!(acos(2.0).abs() <= 1e-5);
        assert!((acos(-2.0) - PI).abs() <= 1e-5);
    }

    #[test]
    fn non_finite_inputs_return_finite_fallbacks() {
        assert_eq!(sin_cos(f32::NAN), (0.0, 1.0));
        assert_eq!(sin_cos(f32::INFINITY), (0.0, 1.0));
        assert_eq!(asin(f32::NAN), 0.0);
        assert!(acos(f32::NAN).is_finite());
        assert_eq!(safe_rsqrt(0.0), 0.0);
        assert_eq!(safe_rsqrt(-1.0), 0.0);
        assert_eq!(safe_rsqrt(f32::NAN), 0.0);
        assert_eq!(safe_rsqrt(f32::INFINITY), 0.0);
        assert_eq!(
            normalize_or([0.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            [0.0, 0.0, 1.0]
        );
        assert_eq!(
            normalize_or([f32::NAN, 0.0, 0.0], [0.0, 0.0, 1.0]),
            [0.0, 0.0, 1.0]
        );
    }

    #[test]
    fn safe_rsqrt_is_exact_division_by_sqrt() {
        for value in [1e-8f32, 0.25, 1.0, 2.0, 9.0, 1e8] {
            let result = safe_rsqrt(value);
            assert_eq!(result.to_bits(), (1.0 / value.sqrt()).to_bits());
        }
    }

    #[test]
    fn normalize_or_normalizes_and_preserves_direction() {
        let n = normalize_or([3.0, 4.0, 0.0], [0.0, 0.0, 1.0]);
        assert!((n[0] - 0.6).abs() <= 1e-6);
        assert!((n[1] - 0.8).abs() <= 1e-6);
        assert_eq!(n[2], 0.0);
    }

    #[test]
    fn rounding_is_ties_to_even() {
        assert_eq!(round_ties_even_i64(0.5), 0);
        assert_eq!(round_ties_even_i64(1.5), 2);
        assert_eq!(round_ties_even_i64(2.5), 2);
        assert_eq!(round_ties_even_i64(3.5), 4);
        assert_eq!(round_ties_even_i64(-0.5), 0);
        assert_eq!(round_ties_even_i64(-1.5), -2);
        assert_eq!(round_ties_even_i64(-2.5), -2);
        assert_eq!(round_ties_even_i64(-3.5), -4);
        assert_eq!(round_ties_even_i64(2.4), 2);
        assert_eq!(round_ties_even_i64(2.6), 3);
        assert_eq!(round_ties_even_i64(-2.4), -2);
        assert_eq!(round_ties_even_i64(-2.6), -3);
        assert_eq!(round_ties_even_i64(f64::NAN), 0);
        assert_eq!(round_ties_even_i64(f64::INFINITY), i64::MAX);
        assert_eq!(round_ties_even_i64(f64::NEG_INFINITY), i64::MIN);

        assert_eq!(round_ties_even_i32(0.5), 0);
        assert_eq!(round_ties_even_i32(1.5), 2);
        assert_eq!(round_ties_even_i32(-1.5), -2);
        assert_eq!(round_ties_even_i32(2.5), 2);
        assert_eq!(round_ties_even_i32(f32::NAN), 0);
        assert_eq!(round_ties_even_i32(1e30), i32::MAX);
        assert_eq!(round_ties_even_i32(-1e30), i32::MIN);
    }

    #[test]
    fn repeated_calls_are_bitwise_identical() {
        let first = sin_cos(1.2345);
        let second = sin_cos(1.2345);
        assert_eq!(first.0.to_bits(), second.0.to_bits());
        assert_eq!(first.1.to_bits(), second.1.to_bits());
        assert_eq!(asin(0.37).to_bits(), asin(0.37).to_bits());
        assert_eq!(acos(0.37).to_bits(), acos(0.37).to_bits());
    }
}

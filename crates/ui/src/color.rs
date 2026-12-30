use serde::{Deserialize, Serialize};

/// sRGB color with straight (non-premultiplied) alpha. Conversion to linear premultiplied
/// happens explicitly at paint/tessellation boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Default for Color {
    fn default() -> Self {
        Self::TRANSPARENT
    }
}

impl Color {
    pub const TRANSPARENT: Self = Self::new(0.0, 0.0, 0.0, 0.0);
    pub const BLACK: Self = Self::new(0.0, 0.0, 0.0, 1.0);
    pub const WHITE: Self = Self::new(1.0, 1.0, 1.0, 1.0);
    pub const RED: Self = Self::new(1.0, 0.0, 0.0, 1.0);
    pub const GREEN: Self = Self::new(0.0, 1.0, 0.0, 1.0);
    pub const BLUE: Self = Self::new(0.0, 0.0, 1.0, 1.0);

    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub const fn srgb(r: f32, g: f32, b: f32) -> Self {
        Self::new(r, g, b, 1.0)
    }

    pub const fn srgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self::new(r, g, b, a)
    }

    pub fn from_rgba8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self::new(
            r as f32 / 255.0,
            g as f32 / 255.0,
            b as f32 / 255.0,
            a as f32 / 255.0,
        )
    }

    pub fn from_rgb8(r: u8, g: u8, b: u8) -> Self {
        Self::from_rgba8(r, g, b, 255)
    }

    pub fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    pub fn is_finite(self) -> bool {
        self.r.is_finite() && self.g.is_finite() && self.b.is_finite() && self.a.is_finite()
    }

    pub fn is_transparent(self) -> bool {
        !self.is_finite() || self.a <= 0.0
    }

    pub fn to_rgba8(self) -> [u8; 4] {
        [
            channel_u8(self.r),
            channel_u8(self.g),
            channel_u8(self.b),
            channel_u8(self.a),
        ]
    }

    /// Bytes are packed RGBA low-to-high: r | g << 8 | b << 16 | a << 24.
    pub fn to_srgb_u32(self) -> u32 {
        let [r, g, b, a] = self.to_rgba8();
        u32::from_le_bytes([r, g, b, a])
    }

    pub fn from_srgb_u32(packed: u32) -> Self {
        let [r, g, b, a] = packed.to_le_bytes();
        Self::from_rgba8(r, g, b, a)
    }

    /// Linear RGB with straight alpha.
    pub fn to_linear(self) -> [f32; 4] {
        [
            srgb_to_linear(self.r),
            srgb_to_linear(self.g),
            srgb_to_linear(self.b),
            clamp_unit(self.a),
        ]
    }

    /// Linear premultiplied RGBA, the GPU pass input convention.
    pub fn to_premultiplied_linear(self) -> [f32; 4] {
        let [r, g, b, a] = self.to_linear();
        [r * a, g * a, b * a, a]
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = clamp_unit(t);
        Self::new(
            self.r + (other.r - self.r) * t,
            self.g + (other.g - self.g) * t,
            self.b + (other.b - self.b) * t,
            self.a + (other.a - self.a) * t,
        )
    }
}

fn channel_u8(value: f32) -> u8 {
    if !value.is_finite() {
        return 0;
    }
    (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub fn srgb_to_linear(channel: f32) -> f32 {
    let c = clamp_unit(channel);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb(channel: f32) -> f32 {
    let c = clamp_unit(channel);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_to_linear_matches_reference_points() {
        assert_eq!(srgb_to_linear(0.0), 0.0);
        assert_eq!(srgb_to_linear(1.0), 1.0);
        assert!((srgb_to_linear(0.5) - 0.214_041_14).abs() < 1e-6);
        assert!((srgb_to_linear(0.04045) - 0.003_130_8).abs() < 1e-7);
        assert_eq!(srgb_to_linear(-1.0), 0.0);
        assert_eq!(srgb_to_linear(f32::NAN), 0.0);
    }

    #[test]
    fn linear_to_srgb_round_trips_channel() {
        for step in 0..=255 {
            let c = step as f32 / 255.0;
            let round_trip = linear_to_srgb(srgb_to_linear(c));
            assert!((round_trip - c).abs() < 1e-4, "step {step}: {round_trip}");
        }
    }

    #[test]
    fn premultiplication_multiplies_linear_rgb_by_alpha() {
        let color = Color::from_rgba8(128, 255, 0, 128);
        let [r, g, b, a] = color.to_premultiplied_linear();
        assert!((a - 128.0 / 255.0).abs() < 1e-6);
        assert!((r - srgb_to_linear(128.0 / 255.0) * a).abs() < 1e-6);
        assert!((g - a).abs() < 1e-6);
        assert_eq!(b, 0.0);
    }

    #[test]
    fn pack_is_little_endian_rgba_and_round_trips() {
        let color = Color::from_rgba8(0x12, 0x34, 0x56, 0x78);
        let packed = color.to_srgb_u32();
        assert_eq!(packed, 0x7856_3412);
        let unpacked = Color::from_srgb_u32(packed);
        assert_eq!(unpacked.to_rgba8(), [0x12, 0x34, 0x56, 0x78]);
    }

    #[test]
    fn non_finite_color_packs_to_zero_and_is_transparent() {
        let color = Color::new(f32::NAN, 0.5, 0.5, 0.5);
        assert!(color.is_transparent());
        assert_eq!(color.to_rgba8(), [0, 128, 128, 128]);
    }
}

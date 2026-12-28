pub(crate) const MONO_GAIN: f32 = std::f32::consts::FRAC_1_SQRT_2;

pub(crate) fn clamp_sample(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Maps a stereo mixer frame to one output channel. Mono sums with -3 dB; devices with more than
/// two channels get stereo in the first two and silence everywhere else.
pub(crate) fn stereo_channel(left: f32, right: f32, channels: u16, channel: u16) -> f32 {
    match channels {
        0 => 0.0,
        1 => (left + right) * MONO_GAIN,
        2 => match channel {
            0 => left,
            1 => right,
            _ => 0.0,
        },
        _ => match channel {
            0 => left,
            1 => right,
            _ => 0.0,
        },
    }
}

fn signed(value: f32, bits: u32) -> i64 {
    let value = clamp_sample(value) as f64;
    let scale = 2.0f64.powi(bits as i32 - 1);
    let max = if bits == 64 { scale } else { scale - 1.0 };
    let min = -scale;
    let scaled = if value >= 0.0 {
        value * max
    } else {
        value * scale
    };
    let rounded = scaled.round().clamp(min, max);
    if rounded >= max {
        if bits == 64 { i64::MAX } else { rounded as i64 }
    } else {
        rounded as i64
    }
}

fn unsigned(value: f32, bits: u32) -> u64 {
    let value = clamp_sample(value) as f64;
    let scale = 2.0f64.powi(bits as i32);
    let max = if bits == 64 { scale } else { scale - 1.0 };
    let scaled = ((value * 0.5 + 0.5) * max).round().clamp(0.0, max);
    if bits == 64 && scaled >= max {
        u64::MAX
    } else {
        scaled as u64
    }
}

pub(crate) fn to_i8(value: f32) -> i8 {
    signed(value, 8) as i8
}

pub(crate) fn to_i16(value: f32) -> i16 {
    signed(value, 16) as i16
}

pub(crate) fn to_i24_value(value: f32) -> i32 {
    signed(value, 24) as i32
}

pub(crate) fn to_i32(value: f32) -> i32 {
    signed(value, 32) as i32
}

pub(crate) fn to_i64(value: f32) -> i64 {
    signed(value, 64)
}

pub(crate) fn to_u8(value: f32) -> u8 {
    unsigned(value, 8) as u8
}

pub(crate) fn to_u16(value: f32) -> u16 {
    unsigned(value, 16) as u16
}

pub(crate) fn to_u24_value(value: f32) -> u32 {
    unsigned(value, 24) as u32
}

pub(crate) fn to_u32(value: f32) -> u32 {
    unsigned(value, 32) as u32
}

pub(crate) fn to_u64(value: f32) -> u64 {
    unsigned(value, 64)
}

pub(crate) fn to_f32(value: f32) -> f32 {
    clamp_sample(value)
}

pub(crate) fn to_f64(value: f32) -> f64 {
    clamp_sample(value) as f64
}

pub(crate) trait OutputSample: Copy {
    fn silence() -> Self;

    fn from_stereo(left: f32, right: f32, channels: u16, channel: u16) -> Self;
}

macro_rules! impl_output_sample {
    ($($ty:ty: $convert:ident, $silence:expr;)*) => {
        $(
            impl OutputSample for $ty {
                fn silence() -> Self {
                    $silence
                }

                fn from_stereo(left: f32, right: f32, channels: u16, channel: u16) -> Self {
                    let value = stereo_channel(left, right, channels, channel);
                    $convert(value) as $ty
                }
            }
        )*
    };
}

impl_output_sample!(
    i8: to_i8, 0;
    i16: to_i16, 0;
    i32: to_i32, 0;
    i64: to_i64, 0;
    u8: to_u8, 128;
    u16: to_u16, 32_768;
    u32: to_u32, 2_147_483_648;
    u64: to_u64, 1u64 << 63;
);

impl OutputSample for f32 {
    fn silence() -> Self {
        0.0
    }

    fn from_stereo(left: f32, right: f32, channels: u16, channel: u16) -> Self {
        to_f32(stereo_channel(left, right, channels, channel))
    }
}

impl OutputSample for f64 {
    fn silence() -> Self {
        0.0
    }

    fn from_stereo(left: f32, right: f32, channels: u16, channel: u16) -> Self {
        to_f64(stereo_channel(left, right, channels, channel))
    }
}

pub(crate) fn write_frame<T: OutputSample>(frame: &mut [T], left: f32, right: f32, channels: u16) {
    for (channel, sample) in frame.iter_mut().enumerate() {
        let channel = u16::try_from(channel).unwrap_or(u16::MAX);
        *sample = T::from_stereo(left, right, channels, channel);
    }
}

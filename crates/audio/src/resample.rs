use std::sync::OnceLock;

use crate::clip::Clip;

pub(crate) const FRACTION_BITS: u32 = 32;
pub(crate) const FRACTION_ONE: u64 = 1 << FRACTION_BITS;
const FRACTION_MASK: u64 = FRACTION_ONE - 1;
pub const MIN_PITCH: f32 = 0.25;
pub const MAX_PITCH: f32 = 4.0;

const TAPS: usize = 16;
const HALF_TAPS: i64 = (TAPS / 2) as i64;
const PHASES: usize = 256;
const PHASE_BITS: u32 = 8;
const PHASE_MASK: u64 = (1 << PHASE_BITS) - 1;
const CUTOFF_BINS: usize = 32;
const TABLE_LEN: usize = (CUTOFF_BINS + 1) * PHASES * TAPS;

/// Fixed 32.32 source-frame advance per output frame.
pub(crate) fn step_fixed(source_rate: u32, output_rate: u32, pitch: f32) -> u64 {
    let output_rate = output_rate.max(1) as f64;
    let source_rate = source_rate as f64;
    let pitch = if pitch.is_finite() {
        pitch.clamp(MIN_PITCH, MAX_PITCH) as f64
    } else {
        1.0
    };
    let ratio = source_rate / output_rate * pitch;
    let step = (ratio * FRACTION_ONE as f64).round();
    if !step.is_finite() || step < 1.0 {
        1
    } else if step >= u64::MAX as f64 {
        u64::MAX
    } else {
        step as u64
    }
}

fn cutoff_for_step(step: u64) -> f32 {
    let step = step as f64 / FRACTION_ONE as f64;
    let cutoff = if step > 1.0 { 1.0 / step } else { 1.0 };
    cutoff.clamp(1.0 / CUTOFF_BINS as f64, 1.0) as f32
}

fn sinc(value: f32) -> f32 {
    if value.abs() < 1.0e-7 {
        1.0
    } else {
        let angle = std::f32::consts::PI * value;
        angle.sin() / angle
    }
}

fn window(position: f32) -> f32 {
    if position.abs() >= 1.0 {
        return 0.0;
    }
    let a = std::f32::consts::PI * position;
    0.42 + 0.5 * a.cos() + 0.08 * (2.0 * a).cos()
}

fn build_table() -> Vec<f32> {
    let mut table = vec![0.0f32; TABLE_LEN];
    for bin in 1..=CUTOFF_BINS {
        let cutoff = bin as f32 / CUTOFF_BINS as f32;
        for phase in 0..PHASES {
            let fraction = phase as f32 / PHASES as f32;
            let row = (bin * PHASES + phase) * TAPS;
            let mut sum = 0.0f32;
            for tap in 0..TAPS {
                let distance = tap as f32 - (HALF_TAPS - 1) as f32 - fraction;
                let value = cutoff * sinc(cutoff * distance) * window(distance / HALF_TAPS as f32);
                table[row + tap] = value;
                sum += value;
            }
            if sum.is_finite() && sum.abs() > 1.0e-6 {
                let inv = 1.0 / sum;
                for tap in 0..TAPS {
                    table[row + tap] *= inv;
                }
            } else {
                for tap in 0..TAPS {
                    table[row + tap] = if tap as i64 == HALF_TAPS - 1 {
                        1.0
                    } else {
                        0.0
                    };
                }
            }
        }
    }
    table
}

fn table() -> &'static [f32] {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    TABLE.get_or_init(build_table).as_slice()
}

/// Builds the shared polyphase kernel before the callback starts, so the audio thread never
/// allocates on its first frame.
pub(crate) fn warm_up() {
    let _ = table();
}

struct SourceView<'a> {
    clip: &'a Clip,
    looping: bool,
    loop_start: i64,
    loop_end: i64,
    looped: bool,
}

impl SourceView<'_> {
    fn frame(&self, index: i64) -> (f32, f32) {
        let frames = self.clip.frames as i64;
        let Some(index) = self.map_index(index, frames) else {
            return (0.0, 0.0);
        };
        let channels = self.clip.channels as usize;
        let base = index * channels;
        let left = self.clip.pcm.get(base).copied().unwrap_or(0.0);
        if channels == 1 {
            (left, left)
        } else {
            let right = self.clip.pcm.get(base + 1).copied().unwrap_or(0.0);
            (left, right)
        }
    }

    fn map_index(&self, index: i64, frames: i64) -> Option<usize> {
        if self.looping && self.loop_end > self.loop_start && self.loop_start >= 0 {
            let length = self.loop_end - self.loop_start;
            if self.loop_start == 0 || self.looped {
                let mapped = (index - self.loop_start).rem_euclid(length) + self.loop_start;
                return (mapped >= 0 && mapped < frames).then_some(mapped as usize);
            }
            if index >= self.loop_end {
                let mapped = (index - self.loop_end).rem_euclid(length) + self.loop_start;
                return (mapped >= 0 && mapped < frames).then_some(mapped as usize);
            }
        }
        (index >= 0 && index < frames).then_some(index as usize)
    }
}

/// Samples one stereo frame from a clip. `loop_region` is in 32.32 fixed point frames.
pub(crate) fn sample(
    clip: &Clip,
    cursor: u64,
    step: u64,
    loop_region: Option<(u64, u64)>,
    looped: bool,
) -> (f32, f32) {
    let frames = clip.frames as i64;
    if frames <= 0 {
        return (0.0, 0.0);
    }
    let loop_region = loop_region.and_then(|(start, end)| {
        let start = (start >> FRACTION_BITS) as i64;
        let end = (end >> FRACTION_BITS) as i64;
        (start >= 0 && start < end && end <= frames).then_some((start, end))
    });
    let source = SourceView {
        clip,
        looping: loop_region.is_some(),
        loop_start: loop_region.map_or(0, |(start, _)| start),
        loop_end: loop_region.map_or(frames, |(_, end)| end),
        looped,
    };
    sample_provider(|index| source.frame(index), cursor, step)
}

/// Same polyphase kernel over an arbitrary frame provider, used by the streaming ring buffer.
pub(crate) fn sample_provider<F>(frame_at: F, cursor: u64, step: u64) -> (f32, f32)
where
    F: Fn(i64) -> (f32, f32),
{
    let fraction = cursor & FRACTION_MASK;
    if step == FRACTION_ONE && fraction == 0 {
        return frame_at((cursor >> FRACTION_BITS) as i64);
    }
    let cutoff = cutoff_for_step(step);
    let bin = ((cutoff * CUTOFF_BINS as f32).round() as usize).clamp(1, CUTOFF_BINS);
    let cursor32 = (cursor >> FRACTION_BITS) as i64;
    let phase = ((fraction >> (FRACTION_BITS - PHASE_BITS)) as usize) & PHASE_MASK as usize;
    let blend_bits = FRACTION_MASK >> PHASE_BITS;
    let blend = (fraction & blend_bits) as f32 / (blend_bits + 1) as f32;
    let table = table();
    let row_offset = bin * PHASES * TAPS;
    let row0 = row_offset + phase * TAPS;
    let next_phase = if phase + 1 < PHASES {
        Some(row_offset + (phase + 1) * TAPS)
    } else {
        None
    };
    let mut left = 0.0f32;
    let mut right = 0.0f32;
    for tap in 0..TAPS {
        let value0 = table.get(row0 + tap).copied().unwrap_or(0.0);
        let value1 = match next_phase {
            Some(offset) => table.get(offset + tap).copied().unwrap_or(0.0),
            None => {
                if tap == 0 {
                    0.0
                } else {
                    table.get(row_offset + tap - 1).copied().unwrap_or(0.0)
                }
            }
        };
        let coeff = value0 + (value1 - value0) * blend;
        let tap_index = cursor32 - (HALF_TAPS - 1) + tap as i64;
        let (sample_l, sample_r) = frame_at(tap_index);
        left += sample_l * coeff;
        right += sample_r * coeff;
    }
    (
        if left.is_finite() { left } else { 0.0 },
        if right.is_finite() { right } else { 0.0 },
    )
}

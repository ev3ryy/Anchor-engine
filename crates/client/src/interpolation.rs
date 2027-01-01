//! Remote entity interpolation timeline and adaptive delay.
//!
//! Snapshots are stored by their server tick. Rendering samples between the two neighboring
//! snapshots at `estimated_server_tick - delay`; targets are never extrapolated past the latest
//! authoritative sample. The delay adapts to the observed snapshot interval and arrival jitter.

use std::collections::{BTreeMap, VecDeque};

use replication::{NetId, TransformState, WorldState};
use scene::{Quat, Vec3};

pub const TICK_MS: f64 = 1000.0 / 64.0;

#[derive(Clone, Copy, Debug)]
pub struct InterpolationConfig {
    pub max_samples: usize,
    /// Extra ticks kept on top of one snapshot interval and measured arrival jitter.
    pub reorder_margin_ticks: u32,
    pub max_jitter_ticks: u32,
    pub teleport_distance: f32,
}

impl Default for InterpolationConfig {
    fn default() -> Self {
        Self {
            max_samples: 64,
            reorder_margin_ticks: 1,
            max_jitter_ticks: 12,
            teleport_distance: 4.0,
        }
    }
}

#[derive(Clone)]
struct Sample {
    tick: u64,
    arrival_ms: u64,
    state: WorldState,
}

pub struct Interpolation {
    config: InterpolationConfig,
    samples: VecDeque<Sample>,
    interval_ticks: u32,
    jitter_ms: f32,
    delay_ticks: u32,
}

impl Interpolation {
    pub fn new(config: InterpolationConfig) -> Self {
        let config = InterpolationConfig {
            max_samples: config.max_samples.max(2),
            ..config
        };
        let delay_ticks = config.reorder_margin_ticks.saturating_add(1);
        Self {
            config,
            samples: VecDeque::new(),
            interval_ticks: 1,
            jitter_ms: 0.0,
            delay_ticks,
        }
    }

    pub fn clear(&mut self) {
        self.samples.clear();
        self.interval_ticks = 1;
        self.jitter_ms = 0.0;
        self.delay_ticks = self.config.reorder_margin_ticks.saturating_add(1);
    }

    pub fn delay_ticks(&self) -> u32 {
        self.delay_ticks
    }

    pub fn delay_ms(&self) -> f32 {
        self.delay_ticks as f32 * TICK_MS as f32
    }

    pub fn interval_ticks(&self) -> u32 {
        self.interval_ticks
    }

    pub fn jitter_ms(&self) -> f32 {
        self.jitter_ms
    }

    pub fn samples(&self) -> usize {
        self.samples.len()
    }

    /// Adds an applied snapshot. Older/duplicate ticks are ignored, so the timeline is monotone.
    pub fn push(&mut self, tick: u64, arrival_ms: u64, state: WorldState) -> bool {
        if let Some(last) = self.samples.back() {
            if tick <= last.tick {
                return false;
            }
            let delta_ticks = (tick - last.tick).min(64) as u32;
            self.interval_ticks = delta_ticks.max(1);
            let expected_ms = delta_ticks as f32 * TICK_MS as f32;
            let arrival_delta = arrival_ms.saturating_sub(last.arrival_ms) as f32;
            let deviation = (arrival_delta - expected_ms).abs();
            self.jitter_ms = self.jitter_ms * 0.75 + deviation * 0.25;
        }
        // Millisecond arrival quantization is not real network jitter; ignore sub-2 ms noise so
        // a clean 64 Hz link sits at one interval plus the reorder margin (2 ticks).
        let jitter_ticks = if self.jitter_ms < 2.0 {
            0
        } else {
            ((self.jitter_ms / TICK_MS as f32).ceil() as u32).min(self.config.max_jitter_ticks)
        };
        self.delay_ticks = self
            .interval_ticks
            .saturating_add(jitter_ticks)
            .saturating_add(self.config.reorder_margin_ticks)
            .max(1);
        self.samples.push_back(Sample {
            tick,
            arrival_ms,
            state,
        });
        while self.samples.len() > self.config.max_samples {
            self.samples.pop_front();
        }
        true
    }

    pub fn latest_tick(&self) -> Option<(u64, u64)> {
        self.samples.back().map(|sample| (sample.tick, sample.arrival_ms))
    }

    /// Estimated current server tick from the latest sample and elapsed local time.
    pub fn estimated_server_tick(&self, now_ms: u64) -> f64 {
        let Some(last) = self.samples.back() else {
            return 0.0;
        };
        let elapsed = now_ms.saturating_sub(last.arrival_ms) as f64;
        last.tick as f64 + elapsed / TICK_MS
    }

    pub fn render_tick(&self, now_ms: u64) -> f64 {
        (self.estimated_server_tick(now_ms) - f64::from(self.delay_ticks)).max(0.0)
    }

    /// Interpolated transforms for all remote entities at the render tick. Entities in
    /// `exclude` (the predicted local owner) are omitted.
    pub fn sample(&self, now_ms: u64, exclude: Option<NetId>) -> Vec<(NetId, TransformState)> {
        self.sample_at_tick(self.render_tick(now_ms), exclude)
    }

    pub fn sample_at_tick(
        &self,
        tick: f64,
        exclude: Option<NetId>,
    ) -> Vec<(NetId, TransformState)> {
        let Some(first) = self.samples.front() else {
            return Vec::new();
        };
        let Some(last) = self.samples.back() else {
            return Vec::new();
        };
        if tick >= last.tick as f64 {
            return collect_transforms(&last.state, exclude);
        }
        if tick <= first.tick as f64 {
            return collect_transforms(&first.state, exclude);
        }
        let mut iter = self.samples.iter().peekable();
        let mut previous = match iter.next() {
            Some(sample) => sample,
            None => return Vec::new(),
        };
        while let Some(next) = iter.peek() {
            if tick <= next.tick as f64 {
                let span = (next.tick - previous.tick).max(1) as f64;
                let alpha = ((tick - previous.tick as f64) / span).clamp(0.0, 1.0) as f32;
                return sample_between(previous, next, alpha, self.config.teleport_distance, exclude);
            }
            previous = match iter.next() {
                Some(sample) => sample,
                None => break,
            };
        }
        collect_transforms(&last.state, exclude)
    }
}

fn collect_transforms(state: &WorldState, exclude: Option<NetId>) -> Vec<(NetId, TransformState)> {
    state
        .iter()
        .filter(|(id, _)| exclude != Some(**id))
        .map(|(id, entity)| (*id, snap_transform(entity.transform)))
        .collect()
}

fn state_transform(state: &WorldState, id: NetId) -> Option<TransformState> {
    state.get(id).map(|entity| entity.transform)
}

fn sample_between(
    a: &Sample,
    b: &Sample,
    alpha: f32,
    teleport_distance: f32,
    exclude: Option<NetId>,
) -> Vec<(NetId, TransformState)> {
    let mut ids: BTreeMap<NetId, ()> = BTreeMap::new();
    for id in a.state.ids() {
        ids.insert(id, ());
    }
    for id in b.state.ids() {
        ids.insert(id, ());
    }
    let mut out = Vec::with_capacity(ids.len());
    for (id, ()) in ids {
        if exclude == Some(id) {
            continue;
        }
        match (state_transform(&a.state, id), state_transform(&b.state, id)) {
            (Some(from), Some(to)) => {
                if (from.translation - to.translation).length() > teleport_distance {
                    out.push((id, snap_transform(from)));
                } else {
                    out.push((id, interpolate_transform(from, to, alpha)));
                }
            }
            // A newly visible entity appears immediately at its first sample.
            (None, Some(to)) | (Some(to), None) => out.push((id, snap_transform(to))),
            (None, None) => {}
        }
    }
    out
}

fn snap_transform(transform: TransformState) -> TransformState {
    TransformState {
        translation: finite_vec(transform.translation, Vec3::ZERO),
        rotation: finite_quat(transform.rotation),
        scale: finite_vec(transform.scale, Vec3::ONE),
    }
}

fn interpolate_transform(from: TransformState, to: TransformState, alpha: f32) -> TransformState {
    let from = snap_transform(from);
    let to = snap_transform(to);
    TransformState {
        translation: from.translation.lerp(to.translation, alpha),
        rotation: from.rotation.slerp(to.rotation, alpha).normalize_or_identity(),
        scale: from.scale.lerp(to.scale, alpha),
    }
}

fn finite_vec(value: Vec3, fallback: Vec3) -> Vec3 {
    if value.is_finite() { value } else { fallback }
}

fn finite_quat(value: Quat) -> Quat {
    if value.is_finite() && value.length_squared() > 1.0e-8 {
        value.normalize()
    } else {
        Quat::IDENTITY
    }
}

trait QuatFallback {
    fn normalize_or_identity(self) -> Quat;
}

impl QuatFallback for Quat {
    fn normalize_or_identity(self) -> Quat {
        finite_quat(self)
    }
}

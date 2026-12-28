use scene::{AudioBus, Vec3};

use crate::clip::{Clip, ClipId, ClipLoop, ClipMeta};
use crate::command::{LoopMode, VoiceGroup, VoiceId, VoiceParams};
use crate::dsp::{Ramp, StereoBiquad, flush, sanitize};
use crate::resample::{self, FRACTION_ONE, MAX_PITCH, MIN_PITCH, step_fixed};
use crate::spatial::{self, ListenerFrame, SpatialParams};
use crate::stream::StreamSlot;

pub(crate) const FADE_SECONDS: f64 = 0.005;
pub(crate) const PARAM_SMOOTH_SECONDS: f64 = 0.010;

pub(crate) fn fade_samples(sample_rate: u32) -> u32 {
    ((sample_rate as f64 * FADE_SECONDS).round() as u32).max(1)
}

pub(crate) fn smooth_samples(sample_rate: u32) -> u32 {
    ((sample_rate as f64 * PARAM_SMOOTH_SECONDS).round() as u32).max(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VoiceMode {
    Playing,
    Pausing,
    Paused,
    Stopping,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct VoiceFrame {
    pub left: f32,
    pub right: f32,
    pub finished: bool,
}

pub(crate) struct Voice {
    pub id: VoiceId,
    pub clip: ClipId,
    pub group: VoiceGroup,
    pub mode: VoiceMode,
    pub cursor: u64,
    pub loop_mode: LoopMode,
    pub loop_region: Option<(u64, u64)>,
    pub looped: bool,
    pub position: Vec3,
    pub spatial: SpatialParams,
    pub bus: AudioBus,
    pub stream_slot: Option<u32>,
    previous_bus: AudioBus,
    bus_blend: Ramp,
    env: f32,
    fade_step: f32,
    fade_samples_count: u32,
    pitch: Ramp,
    volume: Ramp,
    left_gain: Ramp,
    right_gain: Ramp,
    spatial_gain: Ramp,
    low_pass: StereoBiquad,
    low_pass_active: bool,
    block_peak: f32,
}

impl Voice {
    pub(crate) fn new(
        id: VoiceId,
        clip_id: ClipId,
        meta: ClipMeta,
        params: VoiceParams,
        start_cursor: u64,
        output_rate: u32,
        listener: ListenerFrame,
        game_paused: bool,
        stream_slot: Option<u32>,
    ) -> Self {
        let params = params.sanitized();
        let loop_region = if stream_slot.is_some() {
            None
        } else {
            loop_region_for(meta, params.loop_mode)
        };
        let frames_fp = (meta.frames as u64) << 32;
        let mut cursor = if stream_slot.is_some() {
            0
        } else {
            start_cursor.min(if frames_fp == 0 {
                0
            } else {
                frames_fp.saturating_sub(1)
            })
        };
        let mut looped = false;
        if let Some((start, end)) = loop_region {
            if cursor >= end {
                let length = end.saturating_sub(start);
                if length > 0 {
                    cursor = start + (cursor - end) % length;
                } else {
                    cursor = start;
                }
                looped = true;
            }
        } else if stream_slot.is_none() && cursor >= frames_fp {
            cursor = frames_fp;
        }
        let mode = if game_paused && params.group == VoiceGroup::Game {
            VoiceMode::Paused
        } else {
            VoiceMode::Playing
        };
        let spatial_output =
            spatial::evaluate(listener, params.position, params.spatial, output_rate);
        let fade_samples_count = fade_samples(output_rate);
        let mut low_pass = StereoBiquad::new();
        let low_pass_active = spatial_output.low_pass_cutoff.is_some();
        if let Some(cutoff) = spatial_output.low_pass_cutoff {
            low_pass.set_lowpass(output_rate as f32, cutoff, 0.707);
        }
        Self {
            id,
            clip: clip_id,
            group: params.group,
            mode,
            cursor,
            loop_mode: params.loop_mode,
            loop_region,
            looped,
            position: params.position,
            spatial: params.spatial,
            bus: params.bus,
            stream_slot,
            previous_bus: params.bus,
            bus_blend: Ramp::new(1.0),
            env: 0.0,
            fade_step: 1.0 / fade_samples_count as f32,
            fade_samples_count,
            pitch: Ramp::new(params.pitch),
            volume: Ramp::new(params.volume),
            left_gain: Ramp::new(spatial_output.left),
            right_gain: Ramp::new(spatial_output.right),
            spatial_gain: Ramp::new(spatial_output.attenuation),
            low_pass,
            low_pass_active,
            block_peak: 0.0,
        }
    }

    pub(crate) fn set_volume(&mut self, volume: f32, smooth: u32) {
        let volume = if volume.is_finite() {
            volume.clamp(0.0, crate::MAX_VOLUME)
        } else {
            0.0
        };
        self.volume.set_target(volume, smooth);
    }

    pub(crate) fn set_pitch(&mut self, pitch: f32, smooth: u32) {
        let pitch = if pitch.is_finite() {
            pitch.clamp(MIN_PITCH, MAX_PITCH)
        } else {
            1.0
        };
        self.pitch.set_target(pitch, smooth);
    }

    pub(crate) fn set_bus(&mut self, bus: AudioBus, smooth: u32) {
        if bus == self.bus {
            return;
        }
        self.previous_bus = self.bus;
        self.bus = bus;
        self.bus_blend.snap(0.0);
        self.bus_blend.set_target(1.0, smooth);
    }

    pub(crate) fn set_position(&mut self, position: Vec3) {
        if position.is_finite() {
            self.position = position;
        }
    }

    pub(crate) fn set_spatial(&mut self, spatial: SpatialParams) {
        self.spatial = spatial.sanitized();
    }

    pub(crate) fn set_loop_mode(&mut self, loop_mode: LoopMode, meta: ClipMeta) {
        self.loop_mode = loop_mode;
        if self.stream_slot.is_some() {
            return;
        }
        self.loop_region = loop_region_for(meta, loop_mode);
        let frames_fp = (meta.frames as u64) << 32;
        if let Some((start, end)) = self.loop_region {
            if self.cursor >= end {
                let length = end.saturating_sub(start);
                if length > 0 {
                    self.cursor = start + (self.cursor - end) % length;
                } else {
                    self.cursor = start;
                }
                self.looped = true;
            } else if self.cursor < start {
                self.looped = false;
            }
        } else if self.cursor > frames_fp {
            self.cursor = frames_fp;
        }
    }

    pub(crate) fn reset_stream_playback(&mut self) {
        self.cursor = 0;
        self.looped = false;
        self.low_pass.reset();
    }

    pub(crate) fn seek(&mut self, frame: u32, meta: ClipMeta) {
        if self.stream_slot.is_some() {
            self.reset_stream_playback();
            return;
        }
        let frames_fp = (meta.frames as u64) << 32;
        let mut cursor = ((frame as u64) << 32).min(frames_fp);
        let mut looped = false;
        if let Some((start, end)) = self.loop_region {
            if cursor >= end {
                let length = end.saturating_sub(start);
                if length > 0 {
                    cursor = start + (cursor - end) % length;
                } else {
                    cursor = start;
                }
                looped = true;
            } else if cursor >= start && start > 0 {
                looped = true;
            }
        }
        self.cursor = cursor;
        self.looped = looped;
        self.low_pass.reset();
    }

    pub(crate) fn start_pause(&mut self) {
        if self.mode == VoiceMode::Playing {
            self.mode = VoiceMode::Pausing;
        }
    }

    pub(crate) fn resume(&mut self) {
        if matches!(self.mode, VoiceMode::Paused | VoiceMode::Pausing) {
            self.mode = VoiceMode::Playing;
        }
    }

    pub(crate) fn stop(&mut self) {
        if self.mode != VoiceMode::Stopping {
            self.mode = VoiceMode::Stopping;
        }
    }

    pub(crate) fn hold_paused(&mut self) {
        if self.group == VoiceGroup::Game && self.mode != VoiceMode::Stopping {
            self.mode = VoiceMode::Paused;
            self.env = 0.0;
        }
    }

    pub(crate) fn is_stream_consuming(&self) -> bool {
        self.mode != VoiceMode::Paused && !(self.mode == VoiceMode::Stopping && self.env <= 0.0)
    }

    pub(crate) fn prepare_block(
        &mut self,
        listener: ListenerFrame,
        sample_rate: u32,
        smooth_samples: u32,
    ) {
        self.block_peak = 0.0;
        let output = spatial::evaluate(listener, self.position, self.spatial, sample_rate);
        self.left_gain.set_target(output.left, smooth_samples);
        self.right_gain.set_target(output.right, smooth_samples);
        self.spatial_gain
            .set_target(output.attenuation, smooth_samples);
        match output.low_pass_cutoff {
            Some(cutoff) => {
                self.low_pass.set_lowpass(sample_rate as f32, cutoff, 0.707);
                self.low_pass_active = true;
            }
            None => {
                if self.low_pass_active {
                    self.low_pass.reset();
                    self.low_pass_active = false;
                }
            }
        }
    }

    fn finish_output(
        &mut self,
        left: f32,
        right: f32,
        natural_fade: f32,
        env: f32,
        volume: f32,
        spatial_gain: f32,
        pan_left: f32,
        pan_right: f32,
    ) -> (f32, f32) {
        let gain = env * volume * spatial_gain * natural_fade;
        let left = sanitize(left * gain * pan_left);
        let right = sanitize(right * gain * pan_right);
        self.block_peak = self.block_peak.max(left.abs()).max(right.abs());
        (flush(left), flush(right))
    }

    fn advance_envelope(&mut self, env: f32, finished: &mut bool) {
        match self.mode {
            VoiceMode::Playing => {
                self.env = (env + self.fade_step).min(1.0);
            }
            VoiceMode::Pausing => {
                let next = (env - self.fade_step).max(0.0);
                self.env = next;
                if next <= 0.0 {
                    self.mode = VoiceMode::Paused;
                }
            }
            VoiceMode::Stopping => {
                let next = (env - self.fade_step).max(0.0);
                self.env = next;
                if next <= 0.0 {
                    *finished = true;
                }
            }
            VoiceMode::Paused => {}
        }
    }

    pub(crate) fn render_sample(&mut self, clip: &Clip, output_rate: u32) -> VoiceFrame {
        if self.mode == VoiceMode::Paused {
            return VoiceFrame {
                left: 0.0,
                right: 0.0,
                finished: false,
            };
        }
        if self.mode == VoiceMode::Stopping && self.env <= 0.0 {
            return VoiceFrame {
                left: 0.0,
                right: 0.0,
                finished: true,
            };
        }
        if clip.frames == 0 {
            return VoiceFrame {
                left: 0.0,
                right: 0.0,
                finished: true,
            };
        }
        let pitch = self.pitch.next();
        let step = step_fixed(clip.sample_rate, output_rate, pitch);
        let volume = self.volume.next();
        let spatial_gain = self.spatial_gain.next();
        let pan_left = self.left_gain.next();
        let pan_right = self.right_gain.next();
        self.bus_blend.next();
        let (mut left, mut right) =
            resample::sample(clip, self.cursor, step, self.loop_region, self.looped);
        if self.low_pass_active {
            let filtered = self.low_pass.process(left, right);
            left = filtered.0;
            right = filtered.1;
        }
        let frames_fp = (clip.frames as u64) << 32;
        let natural_fade = if self.loop_region.is_none() {
            let remaining = frames_fp.saturating_sub(self.cursor) as f64 / FRACTION_ONE as f64;
            let step_frames = step as f64 / FRACTION_ONE as f64;
            let fade_span = (self.fade_samples_count as f64 * step_frames).max(1.0e-9);
            if remaining < fade_span {
                (remaining / fade_span).clamp(0.0, 1.0) as f32
            } else {
                1.0
            }
        } else {
            1.0
        };
        let env = self.env;
        let (left, right) = self.finish_output(
            left,
            right,
            natural_fade,
            env,
            volume,
            spatial_gain,
            pan_left,
            pan_right,
        );

        let next_cursor = self.cursor.saturating_add(step);
        let mut finished = false;
        if let Some((start, end)) = self.loop_region {
            if next_cursor >= end {
                let length = end.saturating_sub(start);
                if length > 0 {
                    self.cursor = start + (next_cursor - end) % length;
                    self.looped = true;
                } else {
                    self.cursor = start;
                    finished = true;
                }
            } else {
                self.cursor = next_cursor;
            }
        } else if next_cursor >= frames_fp {
            self.cursor = frames_fp;
            finished = true;
        } else {
            self.cursor = next_cursor;
        }
        self.advance_envelope(env, &mut finished);
        VoiceFrame {
            left,
            right,
            finished,
        }
    }

    pub(crate) fn render_stream_sample(
        &mut self,
        stream: &mut StreamSlot,
        meta: ClipMeta,
        output_rate: u32,
    ) -> VoiceFrame {
        if self.mode == VoiceMode::Paused {
            return VoiceFrame {
                left: 0.0,
                right: 0.0,
                finished: false,
            };
        }
        if self.mode == VoiceMode::Stopping && self.env <= 0.0 {
            return VoiceFrame {
                left: 0.0,
                right: 0.0,
                finished: true,
            };
        }
        let pitch = self.pitch.next();
        let step = step_fixed(meta.sample_rate, output_rate, pitch);
        let volume = self.volume.next();
        let spatial_gain = self.spatial_gain.next();
        let pan_left = self.left_gain.next();
        let pan_right = self.right_gain.next();
        self.bus_blend.next();
        let (mut left, mut right) = stream.sample(self.cursor, step);
        if self.low_pass_active {
            let filtered = self.low_pass.process(left, right);
            left = filtered.0;
            right = filtered.1;
        }
        let natural_fade = if self.loop_mode == LoopMode::None {
            let source = stream.snapshot_source(self.cursor);
            let remaining = meta.frames.saturating_sub(source) as f64;
            let step_frames = step as f64 / FRACTION_ONE as f64;
            let fade_span = (self.fade_samples_count as f64 * step_frames).max(1.0e-9);
            if remaining < fade_span {
                (remaining / fade_span).clamp(0.0, 1.0) as f32
            } else {
                1.0
            }
        } else {
            1.0
        };
        let env = self.env;
        let (left, right) = self.finish_output(
            left,
            right,
            natural_fade,
            env,
            volume,
            spatial_gain,
            pan_left,
            pan_right,
        );
        let next_cursor = self.cursor.saturating_add(step);
        let mut finished = false;
        if stream.ended() && !stream.ended_error() && (next_cursor >> 32) >= stream.end_seq() {
            self.cursor = next_cursor.min(stream.end_seq().saturating_mul(FRACTION_ONE));
            finished = true;
        } else {
            self.cursor = next_cursor;
        }
        if self.loop_mode != LoopMode::None && stream.ended_error() {
            self.stop();
        }
        self.advance_envelope(env, &mut finished);
        VoiceFrame {
            left,
            right,
            finished,
        }
    }

    pub(crate) fn route_weights(&self) -> (AudioBus, f32, Option<(AudioBus, f32)>) {
        let blend = self.bus_blend.current().clamp(0.0, 1.0);
        if self.previous_bus == self.bus || blend >= 1.0 {
            (self.bus, 1.0, None)
        } else if blend <= 0.0 {
            (self.previous_bus, 1.0, None)
        } else {
            (self.previous_bus, 1.0 - blend, Some((self.bus, blend)))
        }
    }

    pub(crate) fn snapshot_cursor(&self) -> u64 {
        self.cursor
    }

    pub(crate) fn take_peak(&mut self) -> f32 {
        let peak = self.block_peak;
        self.block_peak = 0.0;
        peak
    }
}

pub(crate) fn loop_region_for(meta: ClipMeta, loop_mode: LoopMode) -> Option<(u64, u64)> {
    if meta.frames == 0 || loop_mode == LoopMode::None {
        return None;
    }
    let frames_fp = (meta.frames as u64) << 32;
    match loop_mode {
        LoopMode::None => None,
        LoopMode::Whole => Some((0, frames_fp)),
        LoopMode::Markers => match meta.loop_region {
            Some(ClipLoop { start, end }) if start < end && end <= meta.frames => {
                Some(((start as u64) << 32, (end as u64) << 32))
            }
            _ => Some((0, frames_fp)),
        },
    }
}

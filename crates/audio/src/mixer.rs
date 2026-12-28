use std::sync::Arc;

use rtrb::{Producer, PushError};
use scene::AudioBus;

use crate::AudioConfig;
use crate::bus::{BUS_COUNT, Buses};
use crate::clip::{Clip, ClipId};
use crate::command::{ClipUpload, Command, Event, RetiredClip, VoiceId, VoiceParams};
use crate::limiter::Limiter;
use crate::spatial::{Listener, ListenerFrame};
use crate::transport::{EventBus, VoiceShared};
use crate::voice::{Voice, smooth_samples};

struct ClipSlot {
    generation: u32,
    clip: Option<Arc<Clip>>,
    retiring: bool,
}

struct VoiceSlot {
    active: Option<Voice>,
    pending: Option<Voice>,
}

pub(crate) struct Mixer {
    sample_rate: u32,
    clips: Vec<ClipSlot>,
    voices: Vec<VoiceSlot>,
    listener: Listener,
    listener_frame: ListenerFrame,
    buses: Buses,
    limiter: Limiter,
    game_paused: bool,
    smooth_samples: u32,
    shared: Arc<VoiceShared>,
}

impl Mixer {
    pub(crate) fn new(config: &AudioConfig, shared: Arc<VoiceShared>) -> Self {
        crate::resample::warm_up();
        let listener = Listener::default();
        let listener_frame = listener.frame();
        let clips = (0..config.max_clips)
            .map(|_| ClipSlot {
                generation: 0,
                clip: None,
                retiring: false,
            })
            .collect();
        let voices = (0..config.max_voices)
            .map(|_| VoiceSlot {
                active: None,
                pending: None,
            })
            .collect();
        Self {
            sample_rate: config.sample_rate,
            clips,
            voices,
            listener,
            listener_frame,
            buses: Buses::new(),
            limiter: Limiter::new(config.sample_rate),
            game_paused: false,
            smooth_samples: smooth_samples(config.sample_rate),
            shared,
        }
    }

    pub(crate) fn latency_frames(&self) -> usize {
        self.limiter.latency_frames()
    }

    pub(crate) fn install_clip(&mut self, upload: ClipUpload, retired: &mut Producer<RetiredClip>) {
        let Some(slot) = self.clips.get_mut(upload.clip.index as usize) else {
            let _ = retired.push(RetiredClip {
                clip: upload.clip,
                data: upload.data,
            });
            return;
        };
        if let Some(old) = slot.clip.take() {
            let old_id = ClipId {
                index: upload.clip.index,
                generation: slot.generation,
            };
            match retired.push(RetiredClip {
                clip: old_id,
                data: old,
            }) {
                Ok(()) => {}
                Err(PushError::Full(item)) => {
                    slot.clip = Some(item.data);
                    return;
                }
            }
        }
        slot.generation = upload.clip.generation;
        slot.retiring = false;
        slot.clip = Some(upload.data);
    }

    fn clip_referenced(&self, id: ClipId) -> bool {
        self.voices.iter().any(|slot| {
            slot.active.as_ref().is_some_and(|voice| voice.clip == id)
                || slot.pending.as_ref().is_some_and(|voice| voice.clip == id)
        })
    }

    pub(crate) fn retire_pending(&mut self, retired: &mut Producer<RetiredClip>) {
        for index in 0..self.clips.len() {
            let Some(slot) = self.clips.get(index) else {
                continue;
            };
            let id = ClipId {
                index: index as u32,
                generation: slot.generation,
            };
            if !slot.retiring || slot.clip.is_none() || self.clip_referenced(id) {
                continue;
            }
            let Some(data) = self.clips.get_mut(index).and_then(|slot| slot.clip.take()) else {
                continue;
            };
            match retired.push(RetiredClip { clip: id, data }) {
                Ok(()) => {
                    if let Some(slot) = self.clips.get_mut(index) {
                        slot.retiring = false;
                    }
                }
                Err(PushError::Full(item)) => {
                    if let Some(slot) = self.clips.get_mut(index) {
                        slot.clip = Some(item.data);
                    }
                    break;
                }
            }
        }
    }

    fn clip_for_play(&self, id: ClipId) -> Option<&Arc<Clip>> {
        let slot = self.clips.get(id.index as usize)?;
        if slot.generation != id.generation || slot.retiring {
            return None;
        }
        slot.clip.as_ref()
    }

    fn clip_for_render(&self, id: ClipId) -> Option<&Clip> {
        let slot = self.clips.get(id.index as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        slot.clip.as_deref()
    }

    fn start_voice(
        &mut self,
        voice: VoiceId,
        clip_id: ClipId,
        params: VoiceParams,
        start_cursor: u64,
        events: &mut EventBus,
    ) {
        let Some(clip) = self.clip_for_play(clip_id).cloned() else {
            events.send(Event::VoiceEnded { voice });
            return;
        };
        let Some(index) = usize::try_from(voice.index).ok() else {
            return;
        };
        if index >= self.voices.len() {
            return;
        }
        let new_voice = Voice::new(
            voice,
            clip_id,
            &clip,
            params,
            start_cursor,
            self.sample_rate,
            self.listener_frame,
            self.game_paused,
        );
        let Some(slot) = self.voices.get_mut(index) else {
            return;
        };
        if slot
            .active
            .as_ref()
            .is_some_and(|existing| existing.id == voice)
        {
            slot.active = Some(new_voice);
            events.send(Event::VoiceStarted { voice });
            return;
        }
        if let Some(existing) = slot.active.as_mut() {
            existing.stop();
        }
        if let Some(old_pending) = slot.pending.take() {
            events.send(Event::VoiceEnded {
                voice: old_pending.id,
            });
        }
        if slot.active.is_some() {
            slot.pending = Some(new_voice);
        } else {
            slot.active = Some(new_voice);
        }
        events.send(Event::VoiceStarted { voice });
    }

    fn for_each_voice(&mut self, id: VoiceId, mut apply: impl FnMut(&mut Voice)) {
        for slot in &mut self.voices {
            if let Some(voice) = slot.active.as_mut()
                && voice.id == id
            {
                apply(voice);
            }
            if let Some(voice) = slot.pending.as_mut()
                && voice.id == id
            {
                apply(voice);
            }
        }
    }

    pub(crate) fn apply_command(
        &mut self,
        command: Command,
        retired: &mut Producer<RetiredClip>,
        events: &mut EventBus,
    ) {
        match command {
            Command::Play {
                voice,
                clip,
                params,
                start_cursor,
            } => self.start_voice(voice, clip, params, start_cursor, events),
            Command::Stop { voice } => {
                let Some(index) = usize::try_from(voice.index).ok() else {
                    return;
                };
                let Some(slot) = self.voices.get_mut(index) else {
                    return;
                };
                if let Some(active) = slot.active.as_mut()
                    && active.id == voice
                {
                    active.stop();
                }
                if let Some(pending) = slot.pending.as_ref()
                    && pending.id == voice
                {
                    let pending = slot.pending.take();
                    if let Some(pending) = pending {
                        events.send(Event::VoiceEnded { voice: pending.id });
                    }
                }
            }
            Command::StopGroup { group } => {
                for slot in &mut self.voices {
                    if let Some(active) = slot.active.as_mut()
                        && group.is_none_or(|group| active.group == group)
                    {
                        active.stop();
                    }
                    if let Some(pending) = slot.pending.as_ref()
                        && group.is_none_or(|group| pending.group == group)
                    {
                        let pending = slot.pending.take();
                        if let Some(pending) = pending {
                            events.send(Event::VoiceEnded { voice: pending.id });
                        }
                    }
                }
            }
            Command::SetVolume { voice, volume } => {
                let smooth = self.smooth_samples;
                self.for_each_voice(voice, |voice| voice.set_volume(volume, smooth));
            }
            Command::SetPitch { voice, pitch } => {
                let smooth = self.smooth_samples;
                self.for_each_voice(voice, |voice| voice.set_pitch(pitch, smooth));
            }
            Command::SetBus { voice, bus } => {
                let smooth = self.smooth_samples;
                self.for_each_voice(voice, |voice| voice.set_bus(bus, smooth));
            }
            Command::SetLoopMode { voice, loop_mode } => {
                let clip_id = self.voices.iter().find_map(|slot| {
                    let active = slot
                        .active
                        .as_ref()
                        .filter(|candidate| candidate.id == voice);
                    let pending = slot
                        .pending
                        .as_ref()
                        .filter(|candidate| candidate.id == voice);
                    active.or(pending).map(|found| found.clip)
                });
                let Some(clip_id) = clip_id else {
                    return;
                };
                let clip = self.clip_for_render(clip_id).cloned();
                let Some(clip) = clip else {
                    return;
                };
                self.for_each_voice(voice, |voice| voice.set_loop_mode(loop_mode, &clip));
            }
            Command::SetPosition { voice, position } => {
                if !position.is_finite() {
                    return;
                }
                self.for_each_voice(voice, |voice| voice.set_position(position));
            }
            Command::SetSpatial { voice, spatial } => {
                let spatial = spatial.sanitized();
                self.for_each_voice(voice, |voice| voice.set_spatial(spatial));
            }
            Command::SetBusVolume { bus, volume } => {
                let smooth = self.smooth_samples;
                self.buses.set_volume(bus, volume, smooth);
            }
            Command::SetBusMute { bus, mute } => {
                let smooth = self.smooth_samples;
                self.buses.set_mute(bus, mute, smooth);
            }
            Command::SetListener {
                position,
                forward,
                up,
            } => {
                self.listener = Listener::new(position, forward, up);
                self.listener_frame = self.listener.frame();
            }
            Command::PauseGame { paused } => {
                self.game_paused = paused;
                for slot in &mut self.voices {
                    if let Some(active) = slot.active.as_mut() {
                        if active.group == crate::command::VoiceGroup::Game {
                            if paused {
                                active.start_pause();
                            } else {
                                active.resume();
                            }
                        }
                    }
                    if let Some(pending) = slot.pending.as_mut() {
                        if pending.group == crate::command::VoiceGroup::Game {
                            if paused {
                                pending.hold_paused();
                            } else {
                                pending.resume();
                            }
                        }
                    }
                }
            }
            Command::RemoveClip { clip } => {
                let Some(slot) = self.clips.get_mut(clip.index as usize) else {
                    return;
                };
                if slot.generation != clip.generation || slot.clip.is_none() {
                    return;
                }
                slot.retiring = true;
                self.retire_pending(retired);
            }
        }
    }

    pub(crate) fn begin_block(&mut self) {
        let listener = self.listener_frame;
        let sample_rate = self.sample_rate;
        let smooth = self.smooth_samples;
        for slot in &mut self.voices {
            if let Some(active) = slot.active.as_mut() {
                active.prepare_block(listener, sample_rate, smooth);
            }
            if let Some(pending) = slot.pending.as_mut() {
                pending.prepare_block(listener, sample_rate, smooth);
            }
        }
    }

    pub(crate) fn next_frame(&mut self, events: &mut EventBus) -> (f32, f32) {
        let mut bus_left = [0.0f32; BUS_COUNT];
        let mut bus_right = [0.0f32; BUS_COUNT];
        let sample_rate = self.sample_rate;
        let clips = &self.clips;
        for slot in &mut self.voices {
            let mut finished = false;
            if let Some(voice) = slot.active.as_mut() {
                let clip = clips
                    .get(voice.clip.index as usize)
                    .filter(|clip_slot| clip_slot.generation == voice.clip.generation)
                    .and_then(|clip_slot| clip_slot.clip.as_deref());
                if let Some(clip) = clip {
                    let frame = voice.render_sample(clip, sample_rate);
                    let (bus_a, weight_a, bus_b) = voice.route_weights();
                    add_bus(
                        &mut bus_left,
                        &mut bus_right,
                        bus_a,
                        weight_a,
                        frame.left,
                        frame.right,
                    );
                    if let Some((bus_b, weight_b)) = bus_b {
                        add_bus(
                            &mut bus_left,
                            &mut bus_right,
                            bus_b,
                            weight_b,
                            frame.left,
                            frame.right,
                        );
                    }
                    finished = frame.finished;
                } else {
                    finished = true;
                }
            }
            if finished && let Some(voice) = slot.active.take() {
                events.send(Event::VoiceEnded { voice: voice.id });
            }
            if slot.active.is_none()
                && let Some(pending) = slot.pending.take()
            {
                slot.active = Some(pending);
            }
        }
        let gains = self.buses.advance();
        let mut left = bus_left[0];
        let mut right = bus_right[0];
        for index in 1..BUS_COUNT {
            left += bus_left[index] * gains[index];
            right += bus_right[index] * gains[index];
        }
        let master = gains[0];
        left *= master;
        right *= master;
        self.limiter.process_frame(left, right)
    }

    pub(crate) fn publish_snapshots(&mut self) {
        for (index, slot) in self.voices.iter_mut().enumerate() {
            let mut cursor = 0u64;
            let mut level = 0.0f32;
            if let Some(active) = slot.active.as_mut() {
                let peak = active.take_peak();
                if slot.pending.is_none() {
                    cursor = active.snapshot_cursor();
                    level = peak;
                }
            }
            if let Some(pending) = slot.pending.as_mut() {
                let peak = pending.take_peak();
                cursor = pending.snapshot_cursor();
                level = peak;
            }
            self.shared.write(index, cursor, level);
        }
    }
}

fn add_bus(
    left: &mut [f32; BUS_COUNT],
    right: &mut [f32; BUS_COUNT],
    bus: AudioBus,
    weight: f32,
    voice_left: f32,
    voice_right: f32,
) {
    if !weight.is_finite() || weight <= 0.0 {
        return;
    }
    let index = bus.index() as usize;
    if let (Some(left_slot), Some(right_slot)) = (left.get_mut(index), right.get_mut(index)) {
        *left_slot += voice_left * weight;
        *right_slot += voice_right * weight;
    }
}

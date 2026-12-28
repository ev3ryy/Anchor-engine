use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use rtrb::{Consumer, Producer, PushError};
use scene::AudioBus;

use crate::AudioConfig;
use crate::bus::{BUS_COUNT, Buses};
use crate::clip::{Clip, ClipId, ClipMeta};
use crate::command::{
    ClipUpload, ClipUploadData, Command, Event, LoopMode, RetiredClip, VoiceId, VoiceParams,
};
use crate::limiter::Limiter;
use crate::spatial::{Listener, ListenerFrame};
use crate::stream::{StreamItem, StreamSlot};
use crate::transport::{EventBus, VoiceShared};
use crate::voice::{Voice, smooth_samples};

#[derive(Clone)]
enum ClipData {
    Resident(Arc<Clip>),
    Stream(ClipMeta),
}

impl ClipData {
    fn meta(&self) -> ClipMeta {
        match self {
            Self::Resident(clip) => clip.meta(),
            Self::Stream(meta) => *meta,
        }
    }
}

struct ClipSlot {
    generation: u32,
    data: Option<ClipData>,
    retiring: bool,
}

struct VoiceSlot {
    active: Option<Voice>,
    pending: Option<Voice>,
}

pub(crate) struct Mixer {
    sample_rate: u32,
    clips: Vec<ClipSlot>,
    streams: Vec<StreamSlot>,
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
    pub(crate) fn new(
        config: &AudioConfig,
        shared: Arc<VoiceShared>,
        stream_consumers: Vec<(Consumer<StreamItem>, Arc<AtomicU32>)>,
    ) -> Self {
        crate::resample::warm_up();
        let listener = Listener::default();
        let listener_frame = listener.frame();
        let clips = (0..config.max_clips)
            .map(|_| ClipSlot {
                generation: 0,
                data: None,
                retiring: false,
            })
            .collect();
        let streams = stream_consumers
            .into_iter()
            .map(|(consumer, ack)| StreamSlot::new(consumer, ack))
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
            streams,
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
            let data = match upload.data {
                ClipUploadData::Resident(data) => Some(data),
                ClipUploadData::Stream(_) => None,
            };
            let _ = retired.push(RetiredClip {
                clip: upload.clip,
                data,
            });
            return;
        };
        let incoming = match upload.data {
            ClipUploadData::Resident(data) => ClipData::Resident(data),
            ClipUploadData::Stream(meta) => ClipData::Stream(meta),
        };
        if let Some(old) = slot.data.take() {
            let old_id = ClipId {
                index: upload.clip.index,
                generation: slot.generation,
            };
            match old {
                ClipData::Resident(data) => {
                    if let Err(PushError::Full(retired_clip)) = retired.push(RetiredClip {
                        clip: old_id,
                        data: Some(data),
                    }) {
                        slot.data = retired_clip.data.map(ClipData::Resident);
                        return;
                    }
                }
                ClipData::Stream(meta) => {
                    if retired
                        .push(RetiredClip {
                            clip: old_id,
                            data: None,
                        })
                        .is_err()
                    {
                        slot.data = Some(ClipData::Stream(meta));
                        return;
                    }
                }
            }
        }
        slot.generation = upload.clip.generation;
        slot.retiring = false;
        slot.data = Some(incoming);
    }

    fn clip_referenced(&self, id: ClipId) -> bool {
        self.voices.iter().any(|slot| {
            slot.active.as_ref().is_some_and(|voice| voice.clip == id)
                || slot.pending.as_ref().is_some_and(|voice| voice.clip == id)
        })
    }

    pub(crate) fn retire_pending(&mut self, retired: &mut Producer<RetiredClip>) {
        for index in 0..self.clips.len() {
            if retired.slots() == 0 {
                break;
            }
            let Some(slot) = self.clips.get(index) else {
                continue;
            };
            let id = ClipId {
                index: index as u32,
                generation: slot.generation,
            };
            if !slot.retiring || slot.data.is_none() || self.clip_referenced(id) {
                continue;
            }
            if retired.slots() == 0 {
                break;
            }
            let Some(data) = self.clips.get(index).and_then(|slot| slot.data.as_ref()) else {
                continue;
            };
            let old_data = match data {
                ClipData::Resident(data) => Some(Arc::clone(data)),
                ClipData::Stream(_) => None,
            };
            match retired.push(RetiredClip {
                clip: id,
                data: old_data,
            }) {
                Ok(()) => {
                    if let Some(slot) = self.clips.get_mut(index) {
                        slot.data = None;
                        slot.retiring = false;
                    }
                }
                Err(PushError::Full(_)) => break,
            }
        }
    }

    fn clip_data_for_play(&self, id: ClipId) -> Option<&ClipData> {
        let slot = self.clips.get(id.index as usize)?;
        if slot.generation != id.generation || slot.retiring {
            return None;
        }
        slot.data.as_ref()
    }

    fn clip_data(&self, id: ClipId) -> Option<&ClipData> {
        let slot = self.clips.get(id.index as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        slot.data.as_ref()
    }

    fn clip_meta(&self, id: ClipId) -> Option<ClipMeta> {
        self.clip_data(id).map(ClipData::meta)
    }

    fn place_voice(&mut self, index: usize, new_voice: Voice, events: &mut EventBus) {
        let voice_id = new_voice.id;
        let Some(slot) = self.voices.get_mut(index) else {
            return;
        };
        if slot
            .active
            .as_ref()
            .is_some_and(|existing| existing.id == voice_id)
        {
            slot.active = Some(new_voice);
            events.send(Event::VoiceStarted { voice: voice_id });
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
        events.send(Event::VoiceStarted { voice: voice_id });
    }

    fn start_voice(
        &mut self,
        voice: VoiceId,
        clip_id: ClipId,
        params: VoiceParams,
        start_cursor: u64,
        events: &mut EventBus,
    ) {
        let Some(clip) = self.clip_data_for_play(clip_id).cloned() else {
            events.send(Event::VoiceEnded { voice });
            return;
        };
        let ClipData::Resident(clip) = clip else {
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
            clip.meta(),
            params,
            start_cursor,
            self.sample_rate,
            self.listener_frame,
            self.game_paused,
            None,
        );
        self.place_voice(index, new_voice, events);
    }

    fn start_stream_voice(
        &mut self,
        voice: VoiceId,
        clip_id: ClipId,
        stream_slot: u32,
        generation: u32,
        start_source: u32,
        params: VoiceParams,
        events: &mut EventBus,
    ) {
        let Some(ClipData::Stream(meta)) = self.clip_data_for_play(clip_id) else {
            events.send(Event::VoiceEnded { voice });
            return;
        };
        let meta = *meta;
        let Some(index) = usize::try_from(voice.index).ok() else {
            return;
        };
        if index >= self.voices.len() {
            return;
        }
        let Some(stream_index) = usize::try_from(stream_slot).ok() else {
            events.send(Event::VoiceEnded { voice });
            return;
        };
        let Some(stream) = self.streams.get_mut(stream_index) else {
            events.send(Event::VoiceEnded { voice });
            return;
        };
        stream.begin(generation, start_source);
        stream.set_ignore_end(params.loop_mode != LoopMode::None && meta.frames > 0);
        let new_voice = Voice::new(
            voice,
            clip_id,
            meta,
            params,
            0,
            self.sample_rate,
            self.listener_frame,
            self.game_paused,
            Some(stream_slot),
        );
        self.place_voice(index, new_voice, events);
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

    fn voice_clip(&self, id: VoiceId) -> Option<ClipId> {
        self.voices.iter().find_map(|slot| {
            let active = slot.active.as_ref().filter(|candidate| candidate.id == id);
            let pending = slot.pending.as_ref().filter(|candidate| candidate.id == id);
            active.or(pending).map(|voice| voice.clip)
        })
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
            Command::PlayStream {
                voice,
                clip,
                slot,
                generation,
                start_source,
                params,
            } => {
                self.start_stream_voice(voice, clip, slot, generation, start_source, params, events)
            }
            Command::Seek { voice, frame } => {
                let Some(clip_id) = self.voice_clip(voice) else {
                    return;
                };
                let Some(meta) = self.clip_meta(clip_id) else {
                    return;
                };
                self.for_each_voice(voice, |voice| voice.seek(frame, meta));
            }
            Command::StreamSeek {
                voice,
                slot,
                generation,
                start_source,
            } => {
                let Some(stream_index) = usize::try_from(slot).ok() else {
                    return;
                };
                let Some(stream) = self.streams.get_mut(stream_index) else {
                    return;
                };
                stream.begin(generation, start_source);
                self.for_each_voice(voice, |voice| {
                    if voice.stream_slot == Some(slot) {
                        voice.reset_stream_playback();
                    }
                });
            }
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
                let Some(clip_id) = self.voice_clip(voice) else {
                    return;
                };
                let Some(meta) = self.clip_meta(clip_id) else {
                    return;
                };
                let mut stream_slot = None;
                self.for_each_voice(voice, |voice| {
                    voice.set_loop_mode(loop_mode, meta);
                    if voice.stream_slot.is_some() {
                        stream_slot = voice.stream_slot;
                    }
                });
                if let Some(slot) = stream_slot
                    && let Some(stream) = self.streams.get_mut(slot as usize)
                {
                    let looping = loop_mode != LoopMode::None && meta.frames > 0;
                    stream.set_ignore_end(looping);
                    if looping {
                        stream.revive();
                    }
                }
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
                if slot.generation != clip.generation || slot.data.is_none() {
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

    pub(crate) fn stream_wait_needed(&mut self) -> bool {
        let streams = &mut self.streams;
        for slot in &self.voices {
            let Some(voice) = slot.active.as_ref() else {
                continue;
            };
            let Some(stream_index) = voice
                .stream_slot
                .and_then(|slot| usize::try_from(slot).ok())
            else {
                continue;
            };
            if !voice.is_stream_consuming() {
                continue;
            }
            let Some(stream) = streams.get_mut(stream_index) else {
                continue;
            };
            if stream.wait_for_data(voice.cursor) {
                return true;
            }
        }
        false
    }

    pub(crate) fn next_frame(&mut self, events: &mut EventBus) -> (f32, f32) {
        let mut bus_left = [0.0f32; BUS_COUNT];
        let mut bus_right = [0.0f32; BUS_COUNT];
        let sample_rate = self.sample_rate;
        let clips = &self.clips;
        let streams = &mut self.streams;
        for slot in &mut self.voices {
            let mut finished = false;
            if let Some(voice) = slot.active.as_mut() {
                let data = clips
                    .get(voice.clip.index as usize)
                    .filter(|clip_slot| clip_slot.generation == voice.clip.generation)
                    .and_then(|clip_slot| clip_slot.data.as_ref());
                match data {
                    Some(ClipData::Resident(clip)) => {
                        let frame = voice.render_sample(clip, sample_rate);
                        route_frame(
                            &mut bus_left,
                            &mut bus_right,
                            voice,
                            frame.left,
                            frame.right,
                        );
                        finished = frame.finished;
                    }
                    Some(ClipData::Stream(meta)) => {
                        let mut rendered = None;
                        if let Some(stream_index) = voice
                            .stream_slot
                            .and_then(|slot| usize::try_from(slot).ok())
                            && let Some(stream) = streams.get_mut(stream_index)
                        {
                            stream.prepare(voice.cursor);
                            if stream.take_stream_error() {
                                events.send(Event::StreamError {
                                    clip: voice.clip,
                                    voice: voice.id,
                                });
                                voice.stop();
                            }
                            let frame = voice.render_stream_sample(stream, *meta, sample_rate);
                            if stream.take_stream_error() {
                                events.send(Event::StreamError {
                                    clip: voice.clip,
                                    voice: voice.id,
                                });
                                voice.stop();
                            }
                            rendered = Some(frame);
                        }
                        if let Some(frame) = rendered {
                            route_frame(
                                &mut bus_left,
                                &mut bus_right,
                                voice,
                                frame.left,
                                frame.right,
                            );
                            finished = frame.finished;
                        } else {
                            finished = true;
                        }
                    }
                    None => finished = true,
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

    pub(crate) fn counts(&self) -> (u32, u32) {
        let mut voices = 0u32;
        let mut streams = 0u32;
        for slot in &self.voices {
            let active = slot.active.as_ref();
            let pending = slot.pending.as_ref();
            if active.is_some() || pending.is_some() {
                voices = voices.saturating_add(1);
            }
            let has_stream = active.is_some_and(|voice| voice.stream_slot.is_some())
                || pending.is_some_and(|voice| voice.stream_slot.is_some());
            if has_stream {
                streams = streams.saturating_add(1);
            }
        }
        (voices, streams)
    }

    pub(crate) fn publish_snapshots(&mut self) {
        let streams = &mut self.streams;
        for (index, slot) in self.voices.iter_mut().enumerate() {
            let has_pending = slot.pending.is_some();
            let mut cursor = 0u64;
            let mut level = 0.0f32;
            if let Some(active) = slot.active.as_mut() {
                let peak = active.take_peak();
                if !has_pending {
                    cursor = snapshot_cursor(active, streams);
                    level = peak;
                }
            }
            if let Some(pending) = slot.pending.as_mut() {
                let peak = pending.take_peak();
                cursor = snapshot_cursor(pending, streams);
                level = peak;
            }
            self.shared.write(index, cursor, level);
        }
    }
}

fn snapshot_cursor(voice: &mut Voice, streams: &mut [StreamSlot]) -> u64 {
    if let Some(stream_index) = voice
        .stream_slot
        .and_then(|slot| usize::try_from(slot).ok())
    {
        if let Some(stream) = streams.get_mut(stream_index) {
            return u64::from(stream.snapshot_source(voice.cursor)) << 32;
        }
    }
    voice.snapshot_cursor()
}

fn route_frame(
    bus_left: &mut [f32; BUS_COUNT],
    bus_right: &mut [f32; BUS_COUNT],
    voice: &Voice,
    left: f32,
    right: f32,
) {
    let (bus_a, weight_a, bus_b) = voice.route_weights();
    add_bus(bus_left, bus_right, bus_a, weight_a, left, right);
    if let Some((bus_b, weight_b)) = bus_b {
        add_bus(bus_left, bus_right, bus_b, weight_b, left, right);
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

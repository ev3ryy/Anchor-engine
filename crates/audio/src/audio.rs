use std::sync::Arc;

use scene::{AudioBus, Vec3};

#[cfg(feature = "device")]
use crate::backend::cpal::DeviceBackend;
use crate::backend::offline::Offline;
use crate::bus::BUS_COUNT;
use crate::clip::{Clip, ClipId};
use crate::command::{
    ClipUpload, Command, Event, LoopMode, RetiredClip, VoiceGroup, VoiceId, VoiceParams,
};
use crate::resample::{MAX_PITCH, MIN_PITCH};
use crate::spatial::{Listener, SpatialParams};
use crate::stats::{AudioStats, Metrics};
use crate::transport::{Endpoints, VoiceShared, split_queues};
use crate::{AudioConfig, AudioEvent, Error, MAX_VOLUME, OutputStatus, validate_config};

struct Session {
    commands: rtrb::Producer<Command>,
    events: rtrb::Consumer<Event>,
    uploads: rtrb::Producer<ClipUpload>,
    retired: rtrb::Consumer<RetiredClip>,
}

impl Session {
    fn new(endpoints: Endpoints) -> Self {
        Self {
            commands: endpoints.commands,
            events: endpoints.events,
            uploads: endpoints.uploads,
            retired: endpoints.retired,
        }
    }
}

enum ClipState {
    Free,
    Resident(#[cfg_attr(not(any(feature = "device", test)), allow(dead_code))] Arc<Clip>),
    Retiring,
}

struct ClipEntry {
    generation: u32,
    state: ClipState,
}

struct VoiceMirror {
    id: VoiceId,
    #[cfg_attr(not(any(feature = "device", test)), allow(dead_code))]
    clip: ClipId,
    params: VoiceParams,
    start_seq: u64,
    stopping: bool,
}

struct VoiceSlotFront {
    generation: u32,
    voice: Option<VoiceMirror>,
}

enum Backend {
    Offline(Offline),
    #[cfg(feature = "device")]
    Device(DeviceBackend),
    Silent,
}

#[cfg(any(feature = "device", test))]
struct RestoreVoice {
    voice: VoiceId,
    clip: ClipId,
    params: VoiceParams,
    start_cursor: u64,
}

pub struct Audio {
    config: AudioConfig,
    shared: Arc<VoiceShared>,
    metrics: Arc<Metrics>,
    session: Option<Session>,
    backend: Backend,
    clips: Vec<ClipEntry>,
    voices: Vec<VoiceSlotFront>,
    listener: Listener,
    bus_volumes: [f32; BUS_COUNT],
    bus_muted: [bool; BUS_COUNT],
    paused: bool,
    next_start_seq: u64,
    events: Vec<AudioEvent>,
    output_status: OutputStatus,
    status_message: Option<String>,
    latency_frames: usize,
}

impl Audio {
    fn base(config: AudioConfig) -> Self {
        let shared = Arc::new(VoiceShared::new(config.max_voices));
        let metrics = Arc::new(Metrics::new());
        let clips = (0..config.max_clips)
            .map(|_| ClipEntry {
                generation: 0,
                state: ClipState::Free,
            })
            .collect();
        let voices = (0..config.max_voices)
            .map(|_| VoiceSlotFront {
                generation: 0,
                voice: None,
            })
            .collect();
        Self {
            config,
            shared,
            metrics,
            session: None,
            backend: Backend::Silent,
            clips,
            voices,
            listener: Listener::default(),
            bus_volumes: [1.0; BUS_COUNT],
            bus_muted: [false; BUS_COUNT],
            paused: false,
            next_start_seq: 0,
            events: Vec::new(),
            output_status: OutputStatus::Silent,
            status_message: None,
            latency_frames: 0,
        }
    }

    pub fn new_offline(config: AudioConfig) -> Result<Self, Error> {
        validate_config(&config)?;
        let mut audio = Self::base(config);
        audio.open_offline_backend();
        Ok(audio)
    }

    #[cfg(feature = "device")]
    pub fn new(config: AudioConfig) -> Result<Self, Error> {
        validate_config(&config)?;
        let mut audio = Self::base(config);
        if let Err(error) = audio.open_device_backend() {
            audio.session = None;
            audio.backend = Backend::Silent;
            audio.output_status = OutputStatus::Silent;
            audio.latency_frames = 0;
            audio.status_message = Some(error.to_string());
        }
        Ok(audio)
    }

    pub fn new_silent(config: AudioConfig) -> Result<Self, Error> {
        validate_config(&config)?;
        Ok(Self::base(config))
    }

    fn open_offline_backend(&mut self) {
        let (endpoints, thread_ends) = split_queues(&self.config);
        let offline = Offline::new(
            &self.config,
            Arc::clone(&self.shared),
            thread_ends,
            Arc::clone(&self.metrics),
        );
        self.latency_frames = offline.latency_frames();
        self.session = Some(Session::new(endpoints));
        self.backend = Backend::Offline(offline);
        self.output_status = OutputStatus::Offline;
    }

    #[cfg(feature = "device")]
    fn open_device_backend(&mut self) -> Result<(), Error> {
        let (backend, endpoints, info) = crate::backend::cpal::open_output(
            &self.config,
            Arc::clone(&self.shared),
            Arc::clone(&self.metrics),
        )?;
        self.session = Some(Session::new(endpoints));
        self.latency_frames = info.latency_frames;
        self.backend = Backend::Device(backend);
        self.output_status = OutputStatus::Running;
        Ok(())
    }

    pub fn status(&self) -> OutputStatus {
        self.output_status
    }

    /// Returns the device-open failure message once; `None` afterwards.
    pub fn take_status_message(&mut self) -> Option<String> {
        self.status_message.take()
    }

    /// Look-ahead limiter delay in output frames (about 1.5 ms at 48 kHz).
    pub fn latency_frames(&self) -> usize {
        self.latency_frames
    }

    pub fn stats(&self) -> AudioStats {
        self.metrics.snapshot()
    }

    pub fn events(&self) -> &[AudioEvent] {
        &self.events
    }

    pub fn take_events(&mut self) -> Vec<AudioEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    fn is_silent(&self) -> bool {
        matches!(self.backend, Backend::Silent)
    }

    fn poll_queues(&mut self) {
        loop {
            let retired = self
                .session
                .as_mut()
                .and_then(|session| session.retired.pop().ok());
            let Some(retired) = retired else {
                break;
            };
            self.finish_retired(retired);
        }
        loop {
            let event = self
                .session
                .as_mut()
                .and_then(|session| session.events.pop().ok());
            let Some(event) = event else {
                break;
            };
            self.handle_event(event);
        }
    }

    fn finish_retired(&mut self, retired: RetiredClip) {
        let RetiredClip { clip, data } = retired;
        drop(data);
        let retired = match self.clips.get_mut(clip.index as usize) {
            Some(entry)
                if entry.generation == clip.generation
                    && matches!(entry.state, ClipState::Retiring) =>
            {
                entry.state = ClipState::Free;
                true
            }
            _ => false,
        };
        if retired {
            self.events.push(AudioEvent::ClipRetired { clip });
        }
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::VoiceStarted { voice } => {
                let current = self
                    .voices
                    .iter()
                    .any(|slot| slot.voice.as_ref().is_some_and(|mirror| mirror.id == voice));
                if current {
                    self.events.push(AudioEvent::VoiceStarted { voice });
                }
            }
            Event::VoiceEnded { voice } => {
                let mut ended = false;
                if let Some(slot) = self.voices.get_mut(voice.index as usize)
                    && slot.voice.as_ref().is_some_and(|mirror| mirror.id == voice)
                {
                    slot.voice = None;
                    ended = true;
                }
                if ended {
                    self.events.push(AudioEvent::VoiceEnded { voice });
                }
            }
        }
    }

    #[cfg(feature = "device")]
    fn check_device_loss(&mut self) {
        let lost = match &mut self.backend {
            Backend::Device(device) => device.take_lost(),
            _ => false,
        };
        if lost {
            self.recover_output();
        }
    }

    #[cfg(not(feature = "device"))]
    fn check_device_loss(&mut self) {}

    fn poll_all(&mut self) {
        self.poll_queues();
        self.check_device_loss();
        self.poll_queues();
    }

    pub fn pump(&mut self) {
        self.poll_all();
    }

    fn try_command(&mut self, command: Command) -> bool {
        if self.is_silent() {
            return true;
        }
        let pushed = self
            .session
            .as_mut()
            .is_some_and(|session| session.commands.push(command).is_ok());
        if !pushed {
            self.metrics.drop_command();
        }
        pushed
    }

    fn push_upload(&mut self, clip: ClipId, data: Arc<Clip>) -> bool {
        let pushed = self
            .session
            .as_mut()
            .is_some_and(|session| session.uploads.push(ClipUpload { clip, data }).is_ok());
        if !pushed {
            self.metrics.drop_command();
        }
        pushed
    }

    fn clip_resident(&self, clip: ClipId) -> bool {
        self.clips.get(clip.index as usize).is_some_and(|entry| {
            entry.generation == clip.generation && matches!(entry.state, ClipState::Resident(_))
        })
    }

    fn next_generation(generation: u32) -> u32 {
        let next = generation.wrapping_add(1);
        if next == 0 { 1 } else { next }
    }

    pub fn add_clip(&mut self, clip: Clip) -> Result<ClipId, Error> {
        let Some(index) = self
            .clips
            .iter()
            .position(|entry| matches!(entry.state, ClipState::Free))
        else {
            return Err(Error::ClipLimit);
        };
        let Some(entry) = self.clips.get(index) else {
            return Err(Error::ClipLimit);
        };
        let generation = Self::next_generation(entry.generation);
        let id = ClipId {
            index: index as u32,
            generation,
        };
        let data = Arc::new(clip);
        if !self.is_silent() && !self.push_upload(id, Arc::clone(&data)) {
            return Err(Error::QueueFull);
        }
        if let Some(entry) = self.clips.get_mut(index) {
            entry.generation = generation;
            entry.state = ClipState::Resident(data);
        }
        Ok(id)
    }

    pub fn unload_clip(&mut self, clip: ClipId) -> Result<(), Error> {
        let valid = self.clips.get(clip.index as usize).is_some_and(|entry| {
            entry.generation == clip.generation && matches!(entry.state, ClipState::Resident(_))
        });
        if !valid {
            return Err(Error::StaleClip);
        }
        if self.is_silent() {
            if let Some(entry) = self.clips.get_mut(clip.index as usize) {
                entry.state = ClipState::Free;
            }
            self.events.push(AudioEvent::ClipRetired { clip });
            return Ok(());
        }
        if !self.try_command(Command::RemoveClip { clip }) {
            return Err(Error::QueueFull);
        }
        if let Some(entry) = self.clips.get_mut(clip.index as usize) {
            entry.state = ClipState::Retiring;
        }
        Ok(())
    }

    fn validate_params(params: &VoiceParams) -> Result<(), Error> {
        if !params.volume.is_finite()
            || !params.pitch.is_finite()
            || !params.position.is_finite()
            || !params.spatial.min_distance.is_finite()
            || !params.spatial.max_distance.is_finite()
            || !params.spatial.rolloff.is_finite()
            || !params.spatial.spread.is_finite()
        {
            return Err(Error::NonFinite);
        }
        Ok(())
    }

    fn validate_spatial(spatial: &SpatialParams) -> Result<(), Error> {
        if !spatial.min_distance.is_finite()
            || !spatial.max_distance.is_finite()
            || !spatial.rolloff.is_finite()
            || !spatial.spread.is_finite()
        {
            return Err(Error::NonFinite);
        }
        Ok(())
    }

    fn allocate_voice(&self, new_priority: u32) -> Result<(usize, u32), Error> {
        if let Some((index, slot)) = self
            .voices
            .iter()
            .enumerate()
            .find(|(_, slot)| slot.voice.is_none())
        {
            return Ok((index, Self::next_generation(slot.generation)));
        }
        let mut victim: Option<(usize, u32, bool, f32, u64)> = None;
        for (index, slot) in self.voices.iter().enumerate() {
            let Some(voice) = slot.voice.as_ref() else {
                continue;
            };
            let priority = voice.params.priority;
            let stopping = voice.stopping;
            let level = self.shared.level(index);
            let seq = voice.start_seq;
            let replace = match victim {
                None => true,
                Some((_, best_priority, best_stopping, best_level, best_seq)) => {
                    let stopping_rank = if stopping { 0u8 } else { 1u8 };
                    let best_stopping_rank = if best_stopping { 0u8 } else { 1u8 };
                    (priority, stopping_rank, level, seq)
                        < (best_priority, best_stopping_rank, best_level, best_seq)
                }
            };
            if replace {
                victim = Some((index, priority, stopping, level, seq));
            }
        }
        let Some((index, priority, stopping, _, _)) = victim else {
            return Err(Error::VoiceCapacity);
        };
        if new_priority < priority && !stopping {
            return Err(Error::VoiceCapacity);
        }
        let generation = self
            .voices
            .get(index)
            .map(|slot| Self::next_generation(slot.generation))
            .ok_or(Error::VoiceCapacity)?;
        Ok((index, generation))
    }

    /// Starts a voice. Higher `priority` values win when the voice pool is full; among equal
    /// priorities the quietest then oldest voice is stolen, and a lower-priority request is
    /// rejected with [`Error::VoiceCapacity`].
    pub fn play(&mut self, clip: ClipId, params: VoiceParams) -> Result<VoiceId, Error> {
        self.poll_all();
        Self::validate_params(&params)?;
        let params = params.sanitized();
        if !self.clip_resident(clip) {
            return Err(Error::StaleClip);
        }
        if self.is_silent() {
            return Ok(VoiceId::INERT);
        }
        let (slot_index, generation) = self.allocate_voice(params.priority)?;
        let voice = VoiceId::new(slot_index as u32, generation);
        if !self.try_command(Command::Play {
            voice,
            clip,
            params,
            start_cursor: 0,
        }) {
            return Err(Error::QueueFull);
        }
        let start_seq = self.next_start_seq;
        self.next_start_seq = self.next_start_seq.wrapping_add(1);
        if let Some(slot) = self.voices.get_mut(slot_index) {
            slot.generation = generation;
            slot.voice = Some(VoiceMirror {
                id: voice,
                clip,
                params,
                start_seq,
                stopping: false,
            });
        }
        Ok(voice)
    }

    fn find_voice_index(&mut self, voice: VoiceId) -> Result<usize, Error> {
        self.poll_queues();
        self.voices
            .iter()
            .position(|slot| slot.voice.as_ref().is_some_and(|mirror| mirror.id == voice))
            .ok_or(Error::StaleVoice)
    }

    pub fn stop(&mut self, voice: VoiceId) -> Result<(), Error> {
        if voice.is_inert() {
            return Ok(());
        }
        let index = self.find_voice_index(voice)?;
        if !self.try_command(Command::Stop { voice }) {
            return Err(Error::QueueFull);
        }
        if let Some(mirror) = self
            .voices
            .get_mut(index)
            .and_then(|slot| slot.voice.as_mut())
        {
            mirror.stopping = true;
        }
        Ok(())
    }

    pub fn stop_all(&mut self, group: Option<VoiceGroup>) -> Result<(), Error> {
        if self.is_silent() {
            return Ok(());
        }
        if !self.try_command(Command::StopGroup { group }) {
            return Err(Error::QueueFull);
        }
        for slot in &mut self.voices {
            if let Some(mirror) = slot.voice.as_mut()
                && group.is_none_or(|group| mirror.params.group == group)
            {
                mirror.stopping = true;
            }
        }
        Ok(())
    }

    pub fn set_volume(&mut self, voice: VoiceId, volume: f32) -> Result<(), Error> {
        if !volume.is_finite() {
            return Err(Error::NonFinite);
        }
        if voice.is_inert() {
            return Ok(());
        }
        let index = self.find_voice_index(voice)?;
        let volume = volume.clamp(0.0, MAX_VOLUME);
        if !self.try_command(Command::SetVolume { voice, volume }) {
            return Err(Error::QueueFull);
        }
        if let Some(mirror) = self
            .voices
            .get_mut(index)
            .and_then(|slot| slot.voice.as_mut())
        {
            mirror.params.volume = volume;
        }
        Ok(())
    }

    pub fn set_pitch(&mut self, voice: VoiceId, pitch: f32) -> Result<(), Error> {
        if !pitch.is_finite() {
            return Err(Error::NonFinite);
        }
        if voice.is_inert() {
            return Ok(());
        }
        let index = self.find_voice_index(voice)?;
        let pitch = pitch.clamp(MIN_PITCH, MAX_PITCH);
        if !self.try_command(Command::SetPitch { voice, pitch }) {
            return Err(Error::QueueFull);
        }
        if let Some(mirror) = self
            .voices
            .get_mut(index)
            .and_then(|slot| slot.voice.as_mut())
        {
            mirror.params.pitch = pitch;
        }
        Ok(())
    }

    pub fn set_bus(&mut self, voice: VoiceId, bus: AudioBus) -> Result<(), Error> {
        if voice.is_inert() {
            return Ok(());
        }
        let index = self.find_voice_index(voice)?;
        if !self.try_command(Command::SetBus { voice, bus }) {
            return Err(Error::QueueFull);
        }
        if let Some(mirror) = self
            .voices
            .get_mut(index)
            .and_then(|slot| slot.voice.as_mut())
        {
            mirror.params.bus = bus;
        }
        Ok(())
    }

    pub fn set_loop_mode(&mut self, voice: VoiceId, loop_mode: LoopMode) -> Result<(), Error> {
        if voice.is_inert() {
            return Ok(());
        }
        let index = self.find_voice_index(voice)?;
        if !self.try_command(Command::SetLoopMode { voice, loop_mode }) {
            return Err(Error::QueueFull);
        }
        if let Some(mirror) = self
            .voices
            .get_mut(index)
            .and_then(|slot| slot.voice.as_mut())
        {
            mirror.params.loop_mode = loop_mode;
        }
        Ok(())
    }

    pub fn set_position(&mut self, voice: VoiceId, position: Vec3) -> Result<(), Error> {
        if !position.is_finite() {
            return Err(Error::NonFinite);
        }
        if voice.is_inert() {
            return Ok(());
        }
        let index = self.find_voice_index(voice)?;
        if !self.try_command(Command::SetPosition { voice, position }) {
            return Err(Error::QueueFull);
        }
        if let Some(mirror) = self
            .voices
            .get_mut(index)
            .and_then(|slot| slot.voice.as_mut())
        {
            mirror.params.position = position;
        }
        Ok(())
    }

    pub fn set_spatial(&mut self, voice: VoiceId, spatial: SpatialParams) -> Result<(), Error> {
        Self::validate_spatial(&spatial)?;
        if voice.is_inert() {
            return Ok(());
        }
        let index = self.find_voice_index(voice)?;
        let spatial = spatial.sanitized();
        if !self.try_command(Command::SetSpatial { voice, spatial }) {
            return Err(Error::QueueFull);
        }
        if let Some(mirror) = self
            .voices
            .get_mut(index)
            .and_then(|slot| slot.voice.as_mut())
        {
            mirror.params.spatial = spatial;
        }
        Ok(())
    }

    pub fn set_bus_volume(&mut self, bus: AudioBus, volume: f32) -> Result<(), Error> {
        if !volume.is_finite() {
            return Err(Error::NonFinite);
        }
        let volume = volume.clamp(0.0, MAX_VOLUME);
        let index = bus.index() as usize;
        if self.bus_volumes.get(index).is_none() {
            return Err(Error::InvalidConfig("unknown audio bus".to_string()));
        }
        if !self.try_command(Command::SetBusVolume { bus, volume }) {
            return Err(Error::QueueFull);
        }
        if let Some(slot) = self.bus_volumes.get_mut(index) {
            *slot = volume;
        }
        Ok(())
    }

    pub fn set_bus_mute(&mut self, bus: AudioBus, mute: bool) -> Result<(), Error> {
        let index = bus.index() as usize;
        if self.bus_muted.get(index).is_none() {
            return Err(Error::InvalidConfig("unknown audio bus".to_string()));
        }
        if !self.try_command(Command::SetBusMute { bus, mute }) {
            return Err(Error::QueueFull);
        }
        if let Some(slot) = self.bus_muted.get_mut(index) {
            *slot = mute;
        }
        Ok(())
    }

    pub fn reset_buses(&mut self) -> Result<(), Error> {
        for bus in AudioBus::ALL {
            self.set_bus_volume(bus, 1.0)?;
            self.set_bus_mute(bus, false)?;
        }
        Ok(())
    }

    pub fn set_listener(&mut self, listener: Listener) -> Result<(), Error> {
        let listener = Listener::new(listener.position, listener.forward, listener.up);
        if !self.try_command(Command::SetListener {
            position: listener.position,
            forward: listener.forward,
            up: listener.up,
        }) {
            return Err(Error::QueueFull);
        }
        self.listener = listener;
        Ok(())
    }

    /// Pauses `VoiceGroup::Game` voices with a short fade while keeping their positions and
    /// leaves `VoiceGroup::Preview` voices untouched.
    pub fn set_paused(&mut self, paused: bool) -> Result<(), Error> {
        if !self.try_command(Command::PauseGame { paused }) {
            return Err(Error::QueueFull);
        }
        self.paused = paused;
        Ok(())
    }

    /// Renders stereo interleaved `f32` frames for an offline output; fails for device outputs.
    pub fn render_offline(&mut self, out: &mut [f32]) -> Result<(), Error> {
        if out.len() % 2 != 0 {
            return Err(Error::InvalidBuffer);
        }
        let Backend::Offline(offline) = &mut self.backend else {
            return Err(Error::NotOffline);
        };
        offline.render(out);
        Ok(())
    }

    #[cfg(any(feature = "device", test))]
    fn prepare_recovery(&mut self) -> Vec<RestoreVoice> {
        let mut restore = Vec::new();
        for index in 0..self.clips.len() {
            let retired = match self.clips.get_mut(index) {
                Some(entry) if matches!(entry.state, ClipState::Retiring) => {
                    entry.state = ClipState::Free;
                    Some(ClipId {
                        index: index as u32,
                        generation: entry.generation,
                    })
                }
                _ => None,
            };
            if let Some(clip) = retired {
                self.events.push(AudioEvent::ClipRetired { clip });
            }
        }
        for index in 0..self.voices.len() {
            let decision = {
                let Some(slot) = self.voices.get(index) else {
                    continue;
                };
                let Some(voice) = slot.voice.as_ref() else {
                    continue;
                };
                let resident = self
                    .clips
                    .get(voice.clip.index as usize)
                    .is_some_and(|entry| {
                        entry.generation == voice.clip.generation
                            && matches!(entry.state, ClipState::Resident(_))
                    });
                if voice.stopping || voice.params.loop_mode == LoopMode::None || !resident {
                    Err(voice.id)
                } else {
                    Ok(RestoreVoice {
                        voice: voice.id,
                        clip: voice.clip,
                        params: voice.params,
                        start_cursor: self.shared.position(index),
                    })
                }
            };
            match decision {
                Ok(item) => restore.push(item),
                Err(voice) => {
                    if let Some(slot) = self.voices.get_mut(index) {
                        slot.voice = None;
                    }
                    self.events.push(AudioEvent::VoiceEnded { voice });
                }
            }
        }
        restore
    }

    #[cfg(any(feature = "device", test))]
    fn abort_restore(&mut self, restore: Vec<RestoreVoice>) {
        for item in restore {
            if let Some(slot) = self.voices.get_mut(item.voice.index as usize)
                && slot
                    .voice
                    .as_ref()
                    .is_some_and(|mirror| mirror.id == item.voice)
            {
                slot.voice = None;
            }
            self.events
                .push(AudioEvent::VoiceEnded { voice: item.voice });
        }
    }

    #[cfg(any(feature = "device", test))]
    fn send_restore(&mut self, restore: &[RestoreVoice]) {
        for index in 0..self.clips.len() {
            let upload = match self.clips.get(index) {
                Some(entry) if matches!(entry.state, ClipState::Resident(_)) => {
                    if let ClipState::Resident(data) = &entry.state {
                        Some((
                            ClipId {
                                index: index as u32,
                                generation: entry.generation,
                            },
                            Arc::clone(data),
                        ))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some((clip, data)) = upload {
                let _ = self.push_upload(clip, data);
            }
        }
        let listener = self.listener;
        let _ = self.try_command(Command::SetListener {
            position: listener.position,
            forward: listener.forward,
            up: listener.up,
        });
        for bus in AudioBus::ALL {
            let index = bus.index() as usize;
            let volume = self.bus_volumes.get(index).copied().unwrap_or(1.0);
            let mute = self.bus_muted.get(index).copied().unwrap_or(false);
            let _ = self.try_command(Command::SetBusVolume { bus, volume });
            let _ = self.try_command(Command::SetBusMute { bus, mute });
        }
        let _ = self.try_command(Command::PauseGame {
            paused: self.paused,
        });
        for item in restore {
            let pushed = self.try_command(Command::Play {
                voice: item.voice,
                clip: item.clip,
                params: item.params,
                start_cursor: item.start_cursor,
            });
            if !pushed {
                if let Some(slot) = self.voices.get_mut(item.voice.index as usize)
                    && slot
                        .voice
                        .as_ref()
                        .is_some_and(|mirror| mirror.id == item.voice)
                {
                    slot.voice = None;
                }
                self.events
                    .push(AudioEvent::VoiceEnded { voice: item.voice });
            }
        }
    }

    #[cfg(any(feature = "device", test))]
    fn recover_output(&mut self) {
        self.poll_queues();
        let was_offline = matches!(self.backend, Backend::Offline(_));
        let restore = self.prepare_recovery();
        self.session = None;
        self.backend = Backend::Silent;
        self.output_status = OutputStatus::Silent;
        let reopened = if was_offline {
            self.open_offline_backend();
            true
        } else {
            #[cfg(feature = "device")]
            {
                match self.open_device_backend() {
                    Ok(()) => true,
                    Err(error) => {
                        self.status_message = Some(error.to_string());
                        false
                    }
                }
            }
            #[cfg(not(feature = "device"))]
            {
                false
            }
        };
        if reopened {
            self.send_restore(&restore);
        } else {
            self.abort_restore(restore);
        }
    }

    #[cfg(test)]
    pub(crate) fn simulate_output_loss(&mut self) {
        self.recover_output();
    }

    #[cfg(test)]
    pub(crate) fn cursor_of(&self, voice: VoiceId) -> u64 {
        self.shared.position(voice.index as usize)
    }
}

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::SystemTime;

use asset::SndHeader;
use rtrb::Producer;
use scene::{AudioBus, Vec3};

#[cfg(feature = "device")]
use crate::backend::cpal::DeviceBackend;
use crate::backend::offline::Offline;
use crate::bus::BUS_COUNT;
use crate::clip::{Clip, ClipId, ClipMeta};
use crate::command::{
    ClipUpload, ClipUploadData, Command, Event, LoopMode, RetiredClip, VoiceGroup, VoiceId,
    VoiceParams,
};
use crate::resample::{MAX_PITCH, MIN_PITCH};
use crate::spatial::{Listener, SpatialParams};
use crate::stats::{AudioStats, Metrics};
use crate::stream::{StreamItem, StreamMessage, StreamStart, StreamWorker, normalize_frame};
use crate::transport::{Endpoints, VoiceShared, split_queues};
use crate::{AudioConfig, AudioEvent, Error, MAX_VOLUME, OutputStatus, validate_config};

struct Session {
    commands: rtrb::Producer<Command>,
    events: rtrb::Consumer<Event>,
    uploads: rtrb::Producer<ClipUpload>,
    retired: rtrb::Consumer<RetiredClip>,
    streams: Vec<Option<(Producer<StreamItem>, Arc<AtomicU32>)>>,
}

impl Session {
    fn new(endpoints: Endpoints) -> Self {
        Self {
            commands: endpoints.commands,
            events: endpoints.events,
            uploads: endpoints.uploads,
            retired: endpoints.retired,
            streams: endpoints.streams.into_iter().map(Some).collect(),
        }
    }
}

#[derive(Clone)]
struct StreamSpec {
    path: PathBuf,
    header: SndHeader,
    modified: Option<SystemTime>,
    #[cfg_attr(not(any(feature = "device", test)), allow(dead_code))]
    meta: ClipMeta,
}

enum ClipState {
    Free,
    Resident(#[cfg_attr(not(any(feature = "device", test)), allow(dead_code))] Arc<Clip>),
    Stream(StreamSpec),
    Retiring,
    Failed(String),
}

struct ClipEntry {
    generation: u32,
    state: ClipState,
}

#[derive(Clone, Copy)]
enum StreamSlotState {
    Free,
    Active { owner: VoiceId, generation: u32 },
}

struct VoiceMirror {
    id: VoiceId,
    clip: ClipId,
    #[cfg_attr(not(any(feature = "device", test)), allow(dead_code))]
    params: VoiceParams,
    start_seq: u64,
    stopping: bool,
    stream_slot: Option<u32>,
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
enum RestoreVoice {
    Resident {
        voice: VoiceId,
        clip: ClipId,
        params: VoiceParams,
        start_cursor: u64,
    },
    Stream {
        voice: VoiceId,
        clip: ClipId,
        params: VoiceParams,
        source_frame: u32,
    },
}

enum PlayClip {
    Resident,
    Stream(StreamSpec),
}

pub struct Audio {
    config: AudioConfig,
    shared: Arc<VoiceShared>,
    metrics: Arc<Metrics>,
    session: Option<Session>,
    backend: Backend,
    clips: Vec<ClipEntry>,
    voices: Vec<VoiceSlotFront>,
    streams: Vec<StreamSlotState>,
    stream_worker: Option<StreamWorker>,
    pending_stream_stops: Vec<(u32, u32)>,
    next_stream_generation: u32,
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

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop_stream_worker();
        self.session = None;
        self.backend = Backend::Silent;
    }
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
        let streams = (0..config.max_streams)
            .map(|_| StreamSlotState::Free)
            .collect();
        Self {
            config,
            shared,
            metrics,
            session: None,
            backend: Backend::Silent,
            clips,
            voices,
            streams,
            stream_worker: None,
            pending_stream_stops: Vec::new(),
            next_stream_generation: 1,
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

    fn ensure_stream_worker(&mut self) -> Result<(), Error> {
        if self.stream_worker.is_some() {
            return Ok(());
        }
        let inputs = {
            let Some(session) = self.session.as_mut() else {
                return Err(Error::Stream("no output session".to_string()));
            };
            if session.streams.is_empty() || session.streams.iter().any(|slot| slot.is_none()) {
                return Err(Error::Stream("stream reader unavailable".to_string()));
            }
            session
                .streams
                .iter_mut()
                .filter_map(|slot| slot.take())
                .collect()
        };
        match StreamWorker::spawn(inputs) {
            Ok(worker) => {
                self.stream_worker = Some(worker);
                Ok(())
            }
            Err((error, inputs)) => {
                if let Some(session) = self.session.as_mut() {
                    for (slot, input) in session.streams.iter_mut().zip(inputs) {
                        if slot.is_none() {
                            *slot = Some(input);
                        }
                    }
                }
                Err(error)
            }
        }
    }

    fn send_stream(&self, message: StreamMessage) -> bool {
        self.stream_worker
            .as_ref()
            .is_some_and(|worker| worker.send(message))
    }

    fn send_stream_stop(&mut self, slot: u32, generation: u32) {
        if self.send_stream(StreamMessage::Stop { slot, generation }) {
            return;
        }
        if let Some(entry) = self
            .pending_stream_stops
            .iter_mut()
            .find(|(pending, _)| *pending == slot)
        {
            entry.1 = generation;
        } else {
            self.pending_stream_stops.push((slot, generation));
        }
    }

    fn clear_pending_stream_stop(&mut self, slot: u32) {
        self.pending_stream_stops
            .retain(|(pending, _)| *pending != slot);
    }

    fn flush_pending_stream_stops(&mut self) {
        if self.stream_worker.is_none() {
            self.pending_stream_stops.clear();
            return;
        }
        let mut index = 0;
        while index < self.pending_stream_stops.len() {
            let (slot, generation) = self.pending_stream_stops[index];
            if self.send_stream(StreamMessage::Stop { slot, generation }) {
                self.pending_stream_stops.swap_remove(index);
            } else {
                index += 1;
            }
        }
    }

    fn stop_stream_worker(&mut self) {
        self.pending_stream_stops.clear();
        self.stream_worker = None;
    }

    fn free_stream_slot(&self) -> Option<usize> {
        self.streams
            .iter()
            .position(|slot| matches!(slot, StreamSlotState::Free))
    }

    fn fresh_stream_generation(&mut self) -> u32 {
        let generation = self.next_stream_generation;
        let next = generation.wrapping_add(1);
        self.next_stream_generation = if next == 0 { 1 } else { next };
        generation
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

    fn release_stream_for_voice(&mut self, voice: VoiceId) {
        for index in 0..self.streams.len() {
            let Some(StreamSlotState::Active { owner, generation }) =
                self.streams.get(index).copied()
            else {
                continue;
            };
            if owner != voice {
                continue;
            }
            if let Some(slot) = self.streams.get_mut(index) {
                *slot = StreamSlotState::Free;
            }
            self.send_stream_stop(index as u32, generation);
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
                self.release_stream_for_voice(voice);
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
            Event::StreamError { clip, voice } => {
                let mut failed = false;
                if let Some(entry) = self.clips.get_mut(clip.index as usize)
                    && entry.generation == clip.generation
                    && let ClipState::Stream(_) = &entry.state
                {
                    entry.state = ClipState::Failed("stream read failed".to_string());
                    failed = true;
                }
                if failed {
                    self.status_message = Some("audio: stream read failed".to_string());
                }
                self.events.push(AudioEvent::StreamError { clip, voice });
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
        self.flush_pending_stream_stops();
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

    fn ensure_command_slots(&mut self, needed: usize) -> bool {
        if self.is_silent() {
            return true;
        }
        if self
            .session
            .as_ref()
            .is_some_and(|session| session.commands.slots() >= needed)
        {
            return true;
        }
        self.metrics.drop_command();
        false
    }

    fn ensure_command_space(&mut self) -> bool {
        self.ensure_command_slots(1)
    }

    fn push_upload(&mut self, clip: ClipId, data: ClipUploadData) -> bool {
        let pushed = self
            .session
            .as_mut()
            .is_some_and(|session| session.uploads.push(ClipUpload { clip, data }).is_ok());
        if !pushed {
            self.metrics.drop_command();
        }
        pushed
    }

    fn next_generation(generation: u32) -> u32 {
        let next = generation.wrapping_add(1);
        if next == 0 { 1 } else { next }
    }

    fn allocate_clip_slot(&mut self) -> Option<(usize, u32)> {
        let index = self
            .clips
            .iter()
            .position(|entry| matches!(entry.state, ClipState::Free))?;
        let generation = Self::next_generation(self.clips.get(index)?.generation);
        Some((index, generation))
    }

    pub fn add_clip(&mut self, clip: Clip) -> Result<ClipId, Error> {
        self.poll_queues();
        let Some((index, generation)) = self.allocate_clip_slot() else {
            return Err(Error::ClipLimit);
        };
        let id = ClipId {
            index: index as u32,
            generation,
        };
        let data = Arc::new(clip);
        if !self.is_silent() && !self.push_upload(id, ClipUploadData::Resident(Arc::clone(&data))) {
            return Err(Error::QueueFull);
        }
        if let Some(entry) = self.clips.get_mut(index) {
            entry.generation = generation;
            entry.state = ClipState::Resident(data);
        }
        Ok(id)
    }

    /// Registers a cooked `SND1` file for streaming playback. Only the header is read on the
    /// main thread; PCM chunks are read by the background stream worker.
    pub fn add_stream(&mut self, path: impl AsRef<Path>) -> Result<ClipId, Error> {
        let path = path.as_ref().to_path_buf();
        let header = asset::read_snd_header(&path).map_err(Error::Asset)?;
        let meta = ClipMeta::from_header(&header);
        let modified = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok();
        self.poll_queues();
        let Some((index, generation)) = self.allocate_clip_slot() else {
            return Err(Error::ClipLimit);
        };
        let id = ClipId {
            index: index as u32,
            generation,
        };
        if !self.is_silent() && !self.push_upload(id, ClipUploadData::Stream(meta)) {
            return Err(Error::QueueFull);
        }
        if let Some(entry) = self.clips.get_mut(index) {
            entry.generation = generation;
            entry.state = ClipState::Stream(StreamSpec {
                path,
                header,
                modified,
                meta,
            });
        }
        Ok(id)
    }

    pub fn unload_clip(&mut self, clip: ClipId) -> Result<(), Error> {
        self.poll_queues();
        let is_stream = match self.clips.get(clip.index as usize) {
            Some(entry) if entry.generation == clip.generation => match &entry.state {
                ClipState::Resident(_) => false,
                ClipState::Stream(_) | ClipState::Failed(_) => true,
                ClipState::Free | ClipState::Retiring => return Err(Error::StaleClip),
            },
            _ => return Err(Error::StaleClip),
        };
        if self.is_silent() {
            if let Some(entry) = self.clips.get_mut(clip.index as usize) {
                entry.state = ClipState::Free;
            }
            self.events.push(AudioEvent::ClipRetired { clip });
            return Ok(());
        }
        let stop_voices: Vec<(usize, VoiceId)> = if is_stream {
            self.voices
                .iter()
                .enumerate()
                .filter_map(|(index, slot)| {
                    slot.voice
                        .as_ref()
                        .filter(|mirror| mirror.clip == clip && !mirror.stopping)
                        .map(|mirror| (index, mirror.id))
                })
                .collect()
        } else {
            Vec::new()
        };
        if !self.ensure_command_slots(stop_voices.len() + 1) {
            return Err(Error::QueueFull);
        }
        for (_, voice) in &stop_voices {
            if !self.try_command(Command::Stop { voice: *voice }) {
                return Err(Error::QueueFull);
            }
        }
        if !self.try_command(Command::RemoveClip { clip }) {
            return Err(Error::QueueFull);
        }
        for (index, _) in &stop_voices {
            if let Some(mirror) = self
                .voices
                .get_mut(*index)
                .and_then(|slot| slot.voice.as_mut())
            {
                mirror.stopping = true;
            }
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

    fn clip_play_info(&self, clip: ClipId) -> Result<PlayClip, Error> {
        let Some(entry) = self.clips.get(clip.index as usize) else {
            return Err(Error::StaleClip);
        };
        if entry.generation != clip.generation {
            return Err(Error::StaleClip);
        }
        match &entry.state {
            ClipState::Resident(_) => Ok(PlayClip::Resident),
            ClipState::Stream(spec) => Ok(PlayClip::Stream(spec.clone())),
            ClipState::Failed(message) => Err(Error::ClipFailed(message.clone())),
            ClipState::Free | ClipState::Retiring => Err(Error::StaleClip),
        }
    }

    /// Starts a voice. Higher `priority` values win when the voice pool is full; among equal
    /// priorities the quietest then oldest voice is stolen, and a lower-priority request is
    /// rejected with [`Error::VoiceCapacity`].
    pub fn play(&mut self, clip: ClipId, params: VoiceParams) -> Result<VoiceId, Error> {
        self.poll_all();
        Self::validate_params(&params)?;
        let params = params.sanitized();
        let play_clip = self.clip_play_info(clip)?;
        if self.is_silent() {
            return Ok(VoiceId::INERT);
        }
        match play_clip {
            PlayClip::Resident => {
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
                let replaced = self.voices.get_mut(slot_index).and_then(|slot| {
                    slot.generation = generation;
                    slot.voice
                        .replace(VoiceMirror {
                            id: voice,
                            clip,
                            params,
                            start_seq,
                            stopping: false,
                            stream_slot: None,
                        })
                        .map(|old| old.id)
                });
                if let Some(old) = replaced {
                    self.events.push(AudioEvent::VoiceEnded { voice: old });
                }
                Ok(voice)
            }
            PlayClip::Stream(spec) => {
                let Some(stream_slot) = self.free_stream_slot() else {
                    return Err(Error::StreamCapacity);
                };
                if !self.ensure_command_space() {
                    return Err(Error::QueueFull);
                }
                self.ensure_stream_worker()?;
                let (slot_index, generation) = self.allocate_voice(params.priority)?;
                let voice = VoiceId::new(slot_index as u32, generation);
                let stream_generation = self.fresh_stream_generation();
                self.clear_pending_stream_stop(stream_slot as u32);
                let started = self.send_stream(StreamMessage::Start(StreamStart {
                    slot: stream_slot as u32,
                    generation: stream_generation,
                    path: spec.path,
                    header: spec.header,
                    modified: spec.modified,
                    loop_mode: params.loop_mode,
                    start_frame: 0,
                }));
                if !started {
                    return Err(Error::Stream("reader unavailable".to_string()));
                }
                if !self.try_command(Command::PlayStream {
                    voice,
                    clip,
                    slot: stream_slot as u32,
                    generation: stream_generation,
                    start_source: 0,
                    params,
                }) {
                    self.send_stream_stop(stream_slot as u32, stream_generation);
                    return Err(Error::QueueFull);
                }
                let start_seq = self.next_start_seq;
                self.next_start_seq = self.next_start_seq.wrapping_add(1);
                if let Some(slot) = self.streams.get_mut(stream_slot) {
                    *slot = StreamSlotState::Active {
                        owner: voice,
                        generation: stream_generation,
                    };
                }
                let replaced = self.voices.get_mut(slot_index).and_then(|slot| {
                    slot.generation = generation;
                    slot.voice
                        .replace(VoiceMirror {
                            id: voice,
                            clip,
                            params,
                            start_seq,
                            stopping: false,
                            stream_slot: Some(stream_slot as u32),
                        })
                        .map(|old| old.id)
                });
                if let Some(old) = replaced {
                    self.events.push(AudioEvent::VoiceEnded { voice: old });
                }
                Ok(voice)
            }
        }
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

    /// Moves an active voice to `frame`, in source frames. Streamed clips seek the file reader
    /// and loop from that point; in-memory clips wrap within their active loop region.
    pub fn seek(&mut self, voice: VoiceId, frame: u32) -> Result<(), Error> {
        if voice.is_inert() {
            return Ok(());
        }
        let index = self.find_voice_index(voice)?;
        let (clip, stream_slot, loop_mode) = {
            let Some(mirror) = self.voices.get(index).and_then(|slot| slot.voice.as_ref()) else {
                return Err(Error::StaleVoice);
            };
            (mirror.clip, mirror.stream_slot, mirror.params.loop_mode)
        };
        let stream = match self.clips.get(clip.index as usize) {
            Some(entry) if entry.generation == clip.generation => match &entry.state {
                ClipState::Resident(_) => None,
                ClipState::Stream(spec) => Some(spec.clone()),
                ClipState::Failed(message) => {
                    return Err(Error::ClipFailed(message.clone()));
                }
                ClipState::Free | ClipState::Retiring => return Err(Error::StaleClip),
            },
            _ => return Err(Error::StaleClip),
        };
        if let Some(spec) = stream {
            let Some(slot) = stream_slot else {
                return Err(Error::StaleVoice);
            };
            let normalized = normalize_frame(&spec.header, loop_mode, frame);
            let generation = self.fresh_stream_generation();
            if !self.ensure_command_space() {
                return Err(Error::QueueFull);
            }
            if !self.send_stream(StreamMessage::Seek {
                slot,
                generation,
                frame: normalized,
            }) {
                return Err(Error::Stream("reader unavailable".to_string()));
            }
            if !self.try_command(Command::StreamSeek {
                voice,
                slot,
                generation,
                start_source: normalized,
            }) {
                return Err(Error::QueueFull);
            }
            if let Some(entry) = self.streams.get_mut(slot as usize) {
                *entry = StreamSlotState::Active {
                    owner: voice,
                    generation,
                };
            }
            Ok(())
        } else {
            if !self.try_command(Command::Seek { voice, frame }) {
                return Err(Error::QueueFull);
            }
            Ok(())
        }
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
        let stream = {
            let Some(mirror) = self.voices.get(index).and_then(|slot| slot.voice.as_ref()) else {
                return Err(Error::StaleVoice);
            };
            mirror
                .stream_slot
                .and_then(|slot| match self.streams.get(slot as usize) {
                    Some(StreamSlotState::Active {
                        owner, generation, ..
                    }) if *owner == voice => Some((slot, *generation)),
                    _ => None,
                })
        };
        if let Some((slot, generation)) = stream {
            if !self.ensure_command_space() {
                return Err(Error::QueueFull);
            }
            if !self.send_stream(StreamMessage::SetLoop {
                slot,
                generation,
                loop_mode,
            }) {
                return Err(Error::Stream("reader unavailable".to_string()));
            }
        }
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
        let needed = AudioBus::ALL.len() * 2;
        if !self.ensure_command_slots(needed) {
            return Err(Error::QueueFull);
        }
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
                let clip_state = self
                    .clips
                    .get(voice.clip.index as usize)
                    .filter(|entry| entry.generation == voice.clip.generation)
                    .map(|entry| &entry.state);
                let looping = !voice.stopping && voice.params.loop_mode != LoopMode::None;
                match clip_state {
                    Some(ClipState::Resident(_)) if looping => Ok(RestoreVoice::Resident {
                        voice: voice.id,
                        clip: voice.clip,
                        params: voice.params,
                        start_cursor: self.shared.position(index),
                    }),
                    Some(ClipState::Stream(_)) if looping => {
                        let position = self.shared.position(index);
                        Ok(RestoreVoice::Stream {
                            voice: voice.id,
                            clip: voice.clip,
                            params: voice.params,
                            source_frame: (position >> 32) as u32,
                        })
                    }
                    _ => Err(voice.id),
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
            let voice = match item {
                RestoreVoice::Resident { voice, .. } => voice,
                RestoreVoice::Stream { voice, .. } => voice,
            };
            if let Some(slot) = self.voices.get_mut(voice.index as usize)
                && slot.voice.as_ref().is_some_and(|mirror| mirror.id == voice)
            {
                slot.voice = None;
            }
            self.events.push(AudioEvent::VoiceEnded { voice });
        }
    }

    #[cfg(any(feature = "device", test))]
    fn finish_restore_voice(&mut self, voice: VoiceId) {
        if let Some(slot) = self.voices.get_mut(voice.index as usize)
            && slot.voice.as_ref().is_some_and(|mirror| mirror.id == voice)
        {
            slot.voice = None;
        }
        self.events.push(AudioEvent::VoiceEnded { voice });
    }

    #[cfg(any(feature = "device", test))]
    fn send_restore(&mut self, restore: &[RestoreVoice]) {
        for index in 0..self.clips.len() {
            let upload = match self.clips.get(index) {
                Some(entry) => {
                    let data = match &entry.state {
                        ClipState::Resident(data) => {
                            Some(ClipUploadData::Resident(Arc::clone(data)))
                        }
                        ClipState::Stream(spec) => Some(ClipUploadData::Stream(spec.meta)),
                        _ => None,
                    };
                    data.map(|data| {
                        (
                            ClipId {
                                index: index as u32,
                                generation: entry.generation,
                            },
                            data,
                        )
                    })
                }
                None => None,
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
            match item {
                RestoreVoice::Resident {
                    voice,
                    clip,
                    params,
                    start_cursor,
                } => {
                    let pushed = self.try_command(Command::Play {
                        voice: *voice,
                        clip: *clip,
                        params: *params,
                        start_cursor: *start_cursor,
                    });
                    if !pushed {
                        self.finish_restore_voice(*voice);
                    }
                }
                RestoreVoice::Stream {
                    voice,
                    clip,
                    params,
                    source_frame,
                } => {
                    let spec = match self.clips.get(clip.index as usize) {
                        Some(entry) if entry.generation == clip.generation => match &entry.state {
                            ClipState::Stream(spec) => Some(spec.clone()),
                            _ => None,
                        },
                        _ => None,
                    };
                    let Some(spec) = spec else {
                        self.finish_restore_voice(*voice);
                        continue;
                    };
                    if self.ensure_stream_worker().is_err() {
                        self.finish_restore_voice(*voice);
                        continue;
                    }
                    let Some(stream_slot) = self.free_stream_slot() else {
                        self.finish_restore_voice(*voice);
                        continue;
                    };
                    let generation = self.fresh_stream_generation();
                    let normalized = normalize_frame(&spec.header, params.loop_mode, *source_frame);
                    self.clear_pending_stream_stop(stream_slot as u32);
                    let started = self.send_stream(StreamMessage::Start(StreamStart {
                        slot: stream_slot as u32,
                        generation,
                        path: spec.path,
                        header: spec.header,
                        modified: spec.modified,
                        loop_mode: params.loop_mode,
                        start_frame: normalized,
                    }));
                    if !started {
                        self.finish_restore_voice(*voice);
                        continue;
                    }
                    let pushed = self.try_command(Command::PlayStream {
                        voice: *voice,
                        clip: *clip,
                        slot: stream_slot as u32,
                        generation,
                        start_source: normalized,
                        params: *params,
                    });
                    if !pushed {
                        self.send_stream_stop(stream_slot as u32, generation);
                        self.finish_restore_voice(*voice);
                        continue;
                    }
                    if let Some(slot) = self.streams.get_mut(stream_slot) {
                        *slot = StreamSlotState::Active {
                            owner: *voice,
                            generation,
                        };
                    }
                    if let Some(slot) = self.voices.get_mut(voice.index as usize)
                        && let Some(mirror) = slot.voice.as_mut()
                        && mirror.id == *voice
                    {
                        mirror.stream_slot = Some(stream_slot as u32);
                    }
                }
            }
        }
    }

    #[cfg(any(feature = "device", test))]
    fn recover_output(&mut self) {
        self.poll_queues();
        let was_offline = matches!(self.backend, Backend::Offline(_));
        let restore = self.prepare_recovery();
        self.stop_stream_worker();
        for slot in &mut self.streams {
            *slot = StreamSlotState::Free;
        }
        self.session = None;
        self.backend = Backend::Silent;
        self.output_status = OutputStatus::Silent;
        self.latency_frames = 0;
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

    #[cfg(test)]
    pub(crate) fn source_frame_of(&self, voice: VoiceId) -> u32 {
        (self.shared.position(voice.index as usize) >> 32) as u32
    }
}

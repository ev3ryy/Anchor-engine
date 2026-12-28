use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use audio::{
    Audio, AudioConfig, AudioEvent, AudioSettings, Clip, ClipId, Listener, LoopMode, MAX_PITCH,
    MAX_VOLUME, MIN_PITCH, OutputStatus, SpatialParams, VoiceGroup, VoiceId, VoiceParams,
};
use editor::browser::Roots;
use scene::{AssetId, AudioBus, AudioListener, AudioSource, Entity, Scene, Vec3};
use script::{AudioCommand, SoundId, Target};

use crate::jobs::Jobs;

const STREAM_SECONDS: u32 = 5;
const MIN_DISTANCE_LIMIT: f32 = 0.0;
const MAX_DISTANCE_LIMIT: f32 = 100_000.0;
const MAX_ROLLOFF: f32 = 32.0;
const MAX_PENDING_SOUNDS: usize = 16;
const SCRIPT_PENDING_DEADLINE: f32 = 5.0;

pub(crate) struct LoadedAudio {
    pub snd: PathBuf,
    pub streaming: bool,
    pub clip: Option<Clip>,
}

pub(crate) fn load_audio(source: &Path) -> Result<LoadedAudio, String> {
    let cooked = asset::ensure_audio_cooked(source).map_err(|err| err.to_string())?;
    load_cooked_audio(cooked)
}

/// Preview playback may target a file that has not been added to the project yet.
pub(crate) fn load_audio_preview(source: &Path) -> Result<LoadedAudio, String> {
    let cooked = asset::prepare_audio(source).map_err(|err| err.to_string())?;
    load_cooked_audio(cooked)
}

fn load_cooked_audio(cooked: asset::CookedAudio) -> Result<LoadedAudio, String> {
    let header = asset::read_snd_header(&cooked.snd).map_err(|err| err.to_string())?;
    let stream_frames = u64::from(header.sample_rate) * u64::from(STREAM_SECONDS);
    let streaming = u64::from(header.frames) > stream_frames;
    if streaming {
        Ok(LoadedAudio {
            snd: cooked.snd,
            streaming: true,
            clip: None,
        })
    } else {
        let clip = Clip::load_snd(&cooked.snd).map_err(|err| err.to_string())?;
        Ok(LoadedAudio {
            snd: cooked.snd,
            streaming: false,
            clip: Some(clip),
        })
    }
}

enum LoadState {
    Unloaded,
    Loading,
    Ready(ClipId),
    Failed,
}

struct Entry {
    source: PathBuf,
    state: LoadState,
}

enum LoadResult {
    Ready(ClipId),
    Pending,
    Failed,
    Missing,
}

#[derive(Default)]
pub(crate) struct AudioTable {
    entries: HashMap<AssetId, Entry>,
    status: Option<String>,
}

impl AudioTable {
    pub fn files(&self) -> Vec<(AssetId, PathBuf)> {
        self.entries
            .iter()
            .filter(|(_, entry)| {
                !matches!(entry.state, LoadState::Failed) && !entry.source.as_os_str().is_empty()
            })
            .map(|(id, entry)| (*id, entry.source.clone()))
            .collect()
    }

    fn take_status(&mut self) -> Option<String> {
        self.status.take()
    }

    fn note(&mut self, message: String) {
        if self.status.is_none() {
            self.status = Some(message);
        }
    }

    fn note_audio(&mut self, message: String) {
        if message.starts_with("audio:") {
            self.note(message);
        } else {
            self.note(format!("audio: {message}"));
        }
    }

    fn replace_sources(&mut self, sources: HashMap<AssetId, PathBuf>) -> Vec<ClipId> {
        let mut unload = Vec::new();
        let mut next = HashMap::new();
        for (id, source) in sources {
            let kept = self.entries.remove(&id).and_then(|mut entry| {
                if asset::path_key(&entry.source) != asset::path_key(&source) {
                    if let LoadState::Ready(clip) = entry.state {
                        unload.push(clip);
                    }
                    return None;
                }
                if matches!(entry.state, LoadState::Loading) {
                    entry.state = LoadState::Unloaded;
                }
                entry.source = source.clone();
                Some(entry)
            });
            next.insert(
                id,
                kept.unwrap_or(Entry {
                    source,
                    state: LoadState::Unloaded,
                }),
            );
        }
        for (_, entry) in self.entries.drain() {
            if let LoadState::Ready(clip) = entry.state {
                unload.push(clip);
            }
        }
        self.entries = next;
        unload
    }

    fn reset_failed(&mut self) {
        for entry in self.entries.values_mut() {
            if matches!(entry.state, LoadState::Failed) {
                entry.state = LoadState::Unloaded;
            }
        }
    }

    fn reset_for_new_output(&mut self) {
        for entry in self.entries.values_mut() {
            entry.state = LoadState::Unloaded;
        }
    }

    fn insert_source(&mut self, id: AssetId, source: PathBuf) -> Option<ClipId> {
        if let Some(entry) = self.entries.get_mut(&id) {
            if asset::path_key(&entry.source) == asset::path_key(&source) {
                if matches!(entry.state, LoadState::Failed) {
                    entry.state = LoadState::Unloaded;
                }
                return None;
            }
            let replacement = match entry.state {
                LoadState::Ready(clip) => Some(clip),
                _ => None,
            };
            entry.source = source;
            entry.state = LoadState::Unloaded;
            replacement
        } else {
            self.entries.insert(
                id,
                Entry {
                    source,
                    state: LoadState::Unloaded,
                },
            );
            None
        }
    }

    fn mark_clip_failed(&mut self, failed: ClipId) {
        for entry in self.entries.values_mut() {
            if let LoadState::Ready(clip) = entry.state
                && clip == failed
            {
                entry.state = LoadState::Failed;
                return;
            }
        }
    }

    fn ensure(&mut self, id: AssetId, jobs: &Jobs, generation: u64) -> LoadResult {
        let Some(entry) = self.entries.get_mut(&id) else {
            return LoadResult::Missing;
        };
        match &entry.state {
            LoadState::Ready(clip) => return LoadResult::Ready(*clip),
            LoadState::Loading => return LoadResult::Pending,
            LoadState::Failed => return LoadResult::Failed,
            LoadState::Unloaded => {}
        }
        entry.state = LoadState::Loading;
        let source = entry.source.clone();
        match jobs.submit(crate::jobs::Job::LoadAudio {
            generation,
            id,
            source,
        }) {
            Ok(()) => LoadResult::Pending,
            Err(err) => {
                let message = format!("audio: {err}");
                if let Some(entry) = self.entries.get_mut(&id) {
                    entry.state = LoadState::Failed;
                }
                self.note(message);
                LoadResult::Failed
            }
        }
    }

    fn complete_load(
        &mut self,
        id: AssetId,
        source: &Path,
        result: Result<LoadedAudio, String>,
        audio: &mut Audio,
    ) {
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        if asset::path_key(&entry.source) != asset::path_key(source) {
            return;
        }
        if !matches!(entry.state, LoadState::Loading) {
            return;
        }
        let outcome = match result {
            Ok(loaded) => {
                if loaded.streaming {
                    audio.add_stream(&loaded.snd).map_err(|err| err.to_string())
                } else {
                    match loaded.clip {
                        Some(clip) => audio.add_clip(clip).map_err(|err| err.to_string()),
                        None => Err("audio: resident load produced no clip".to_string()),
                    }
                }
            }
            Err(err) => Err(err),
        };
        match outcome {
            Ok(clip) => {
                if let Some(entry) = self.entries.get_mut(&id) {
                    entry.state = LoadState::Ready(clip);
                }
            }
            Err(message) => {
                if let Some(entry) = self.entries.get_mut(&id) {
                    entry.state = LoadState::Failed;
                }
                self.note_audio(message);
            }
        }
    }

    fn apply_moves(&mut self, moved: &[(PathBuf, PathBuf)], rewritten: &[PathBuf]) -> Vec<ClipId> {
        let moved_map: HashMap<String, PathBuf> = moved
            .iter()
            .map(|(old, new)| (asset::path_key(old), new.clone()))
            .collect();
        let rewritten: HashSet<String> =
            rewritten.iter().map(|path| asset::path_key(path)).collect();
        let mut unload = Vec::new();
        for entry in self.entries.values_mut() {
            if entry.source.as_os_str().is_empty() {
                continue;
            }
            let key = asset::path_key(&entry.source);
            let moved_to = moved_map.get(&key).cloned();
            let changed = moved_to.is_some() || rewritten.contains(&key);
            if let Some(path) = moved_to {
                entry.source = path;
            }
            if changed {
                if let LoadState::Ready(clip) = entry.state {
                    unload.push(clip);
                }
                entry.state = LoadState::Unloaded;
            }
        }
        unload
    }

    fn remove_paths(&mut self, paths: &[PathBuf]) -> Vec<ClipId> {
        let keys: HashSet<String> = paths.iter().map(|path| asset::path_key(path)).collect();
        let ids: Vec<AssetId> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                !entry.source.as_os_str().is_empty()
                    && keys.contains(&asset::path_key(&entry.source))
            })
            .map(|(id, _)| *id)
            .collect();
        let mut unload = Vec::new();
        for id in ids {
            if let Some(entry) = self.entries.remove(&id)
                && let LoadState::Ready(clip) = entry.state
            {
                unload.push(clip);
            }
        }
        unload
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Sent {
    volume: f32,
    pitch: f32,
    bus: AudioBus,
    looping: bool,
    spatial: SpatialParams,
}

struct Track {
    clip: Option<AssetId>,
    voice: Option<VoiceId>,
    clip_id: Option<ClipId>,
    wants: bool,
    autoplay_pending: bool,
    warned: Option<AssetId>,
    sent: Option<Sent>,
    last_position: Vec3,
}

impl Track {
    fn new(source: &AudioSource, position: Vec3) -> Self {
        Self {
            clip: source.clip,
            voice: None,
            clip_id: None,
            wants: false,
            autoplay_pending: source.autoplay,
            warned: None,
            sent: None,
            last_position: position,
        }
    }

    fn clear_voice(&mut self) {
        self.voice = None;
        self.clip_id = None;
        self.sent = None;
    }
}

struct ScriptSound {
    clip: AssetId,
    bus: AudioBus,
    volume: f32,
    pitch: f32,
    looping: bool,
    spatial: bool,
    min_distance: f32,
    max_distance: f32,
    priority: u32,
    position: Vec3,
    parent: Option<Entity>,
    state: ScriptSoundState,
}

enum ScriptSoundState {
    Pending {
        deadline: f32,
    },
    Active {
        voice: VoiceId,
        clip_id: ClipId,
        sent: Option<Sent>,
        last_position: Vec3,
    },
    Inert,
}

impl ScriptSound {
    fn desired(&self, listener: Option<Listener>) -> Sent {
        let volume = if self.spatial && listener.is_none() {
            0.0
        } else {
            finite_or(self.volume, 1.0).clamp(0.0, MAX_VOLUME)
        };
        let min_distance =
            finite_or(self.min_distance, 1.0).clamp(MIN_DISTANCE_LIMIT, MAX_DISTANCE_LIMIT);
        let max_distance = finite_or(self.max_distance, 50.0)
            .clamp(MIN_DISTANCE_LIMIT, MAX_DISTANCE_LIMIT)
            .max(min_distance + 1.0e-3);
        Sent {
            volume,
            pitch: finite_or(self.pitch, 1.0).clamp(MIN_PITCH, MAX_PITCH),
            bus: self.bus,
            looping: self.looping,
            spatial: SpatialParams {
                enabled: self.spatial,
                min_distance,
                max_distance,
                rolloff: 1.0,
                spread: 1.0,
                low_pass: false,
            },
        }
    }
}

enum UpdateError {
    Stale,
    Note(String),
}

struct PreviewState {
    path: Option<PathBuf>,
    volume: f32,
    token: u64,
    loading: bool,
    voice: Option<VoiceId>,
    clip: Option<ClipId>,
}

impl PreviewState {
    fn new() -> Self {
        Self {
            path: None,
            volume: 1.0,
            token: 0,
            loading: false,
            voice: None,
            clip: None,
        }
    }
}

pub(crate) struct AudioRuntime {
    audio: Audio,
    settings: AudioSettings,
    table: AudioTable,
    tracks: HashMap<Entity, Track>,
    script_sounds: HashMap<SoundId, ScriptSound>,
    forced_play: HashSet<Entity>,
    forced_stop: HashSet<Entity>,
    finished_sounds: Vec<SoundId>,
    last_listener: Option<Listener>,
    status: Option<String>,
    preview: PreviewState,
    preview_unavailable: Option<String>,
    preview_dirty: bool,
    pending_unloads: Vec<ClipId>,
    pending_stops: Vec<VoiceId>,
    bus_volumes_dirty: bool,
    reset_buses_pending: bool,
}

fn open_audio(settings: &AudioSettings) -> (Audio, Option<String>, Option<String>) {
    match Audio::new(settings.config()) {
        Ok(mut audio) => {
            let reason = if matches!(audio.status(), OutputStatus::Silent) {
                Some(
                    audio
                        .take_status_message()
                        .unwrap_or_else(|| "no audio output device".to_string()),
                )
            } else {
                None
            };
            (audio, reason.clone(), reason)
        }
        Err(err) => {
            let status = Some(err.to_string());
            let (audio, reason) = match Audio::new(AudioSettings::default().config()) {
                Ok(mut audio) => {
                    let reason = if matches!(audio.status(), OutputStatus::Silent) {
                        Some(
                            audio
                                .take_status_message()
                                .unwrap_or_else(|| err.to_string()),
                        )
                    } else {
                        None
                    };
                    (audio, reason)
                }
                Err(_) => {
                    let audio = Audio::new_silent(AudioConfig::default())
                        .expect("default audio config is valid");
                    (audio, Some(err.to_string()))
                }
            };
            (audio, status, reason)
        }
    }
}

impl AudioRuntime {
    pub(crate) fn new(settings: &AudioSettings) -> Self {
        let (audio, status, preview_unavailable) = open_audio(settings);
        let mut runtime = Self {
            audio,
            settings: settings.clone(),
            table: AudioTable::default(),
            tracks: HashMap::new(),
            script_sounds: HashMap::new(),
            forced_play: HashSet::new(),
            forced_stop: HashSet::new(),
            finished_sounds: Vec::new(),
            last_listener: None,
            status,
            preview: PreviewState::new(),
            preview_unavailable,
            preview_dirty: false,
            pending_unloads: Vec::new(),
            pending_stops: Vec::new(),
            bus_volumes_dirty: true,
            reset_buses_pending: false,
        };
        runtime.flush_bus_volumes();
        runtime
    }

    #[cfg(test)]
    fn silent(settings: &AudioSettings) -> Self {
        let audio = match Audio::new_silent(settings.config()) {
            Ok(audio) => audio,
            Err(_) => {
                Audio::new_silent(AudioConfig::default()).expect("default audio config is valid")
            }
        };
        let mut runtime = Self {
            audio,
            settings: settings.clone(),
            table: AudioTable::default(),
            tracks: HashMap::new(),
            script_sounds: HashMap::new(),
            forced_play: HashSet::new(),
            forced_stop: HashSet::new(),
            finished_sounds: Vec::new(),
            last_listener: None,
            status: None,
            preview: PreviewState::new(),
            preview_unavailable: Some("no audio output device".to_string()),
            preview_dirty: false,
            pending_unloads: Vec::new(),
            pending_stops: Vec::new(),
            bus_volumes_dirty: true,
            reset_buses_pending: false,
        };
        runtime.flush_bus_volumes();
        runtime
    }

    #[cfg(test)]
    fn offline(settings: &AudioSettings) -> Self {
        let audio =
            Audio::new_offline(settings.config()).expect("default offline audio config is valid");
        let mut runtime = Self {
            audio,
            settings: settings.clone(),
            table: AudioTable::default(),
            tracks: HashMap::new(),
            script_sounds: HashMap::new(),
            forced_play: HashSet::new(),
            forced_stop: HashSet::new(),
            finished_sounds: Vec::new(),
            last_listener: None,
            status: None,
            preview: PreviewState::new(),
            preview_unavailable: None,
            preview_dirty: false,
            pending_unloads: Vec::new(),
            pending_stops: Vec::new(),
            bus_volumes_dirty: true,
            reset_buses_pending: false,
        };
        runtime.flush_bus_volumes();
        runtime
    }

    pub(crate) fn audio_mut(&mut self) -> &mut Audio {
        &mut self.audio
    }

    pub(crate) fn apply_settings(&mut self, settings: &AudioSettings) {
        if *settings == self.settings {
            return;
        }
        let config_changed = self.settings.config() != settings.config();
        if config_changed {
            self.stop_preview();
        }
        self.settings = settings.clone();
        if config_changed {
            let (audio, status, preview_unavailable) = open_audio(&self.settings);
            if status.is_some() {
                self.status = status;
            }
            self.audio = audio;
            let token = self.preview.token;
            self.preview = PreviewState::new();
            self.preview.token = token;
            self.preview_unavailable = preview_unavailable;
            self.preview_dirty = true;
            self.tracks.clear();
            self.finished_sounds
                .extend(self.script_sounds.keys().copied());
            self.script_sounds.clear();
            self.forced_play.clear();
            self.forced_stop.clear();
            self.last_listener = None;
            self.table.reset_for_new_output();
            self.pending_unloads.clear();
            self.pending_stops.clear();
            self.reset_buses_pending = false;
        }
        self.bus_volumes_dirty = true;
        self.flush_bus_volumes();
    }

    fn flush_bus_volumes(&mut self) {
        if !self.bus_volumes_dirty && !self.reset_buses_pending {
            return;
        }
        if self.reset_buses_pending {
            match self.audio.reset_buses() {
                Ok(()) => self.reset_buses_pending = false,
                Err(audio::Error::QueueFull) => return,
                Err(err) => {
                    self.reset_buses_pending = false;
                    self.note_audio(err.to_string());
                }
            }
        }
        if !self.bus_volumes_dirty {
            return;
        }
        for bus in AudioBus::ALL {
            let volume = self.settings.bus_volume(bus);
            let volume = if volume.is_finite() {
                volume.clamp(0.0, MAX_VOLUME)
            } else {
                1.0
            };
            match self.audio.set_bus_volume(bus, volume) {
                Ok(()) => {}
                Err(audio::Error::QueueFull) => return,
                Err(err) => self.note_audio(err.to_string()),
            }
        }
        self.bus_volumes_dirty = false;
    }

    fn queue_stop_voice(&mut self, voice: VoiceId) {
        match self.audio.stop(voice) {
            Ok(()) | Err(audio::Error::StaleVoice) => {}
            Err(audio::Error::QueueFull) => {
                if !self.pending_stops.contains(&voice) {
                    self.pending_stops.push(voice);
                }
            }
            Err(err) => self.note_audio(err.to_string()),
        }
    }

    fn flush_pending_stops(&mut self) {
        if self.pending_stops.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_stops);
        for voice in pending {
            match self.audio.stop(voice) {
                Ok(()) | Err(audio::Error::StaleVoice) => {}
                Err(audio::Error::QueueFull) => self.pending_stops.push(voice),
                Err(err) => self.note_audio(err.to_string()),
            }
        }
    }

    fn tracked_voices(&self, group: Option<VoiceGroup>) -> Vec<VoiceId> {
        let mut voices = Vec::new();
        let game = group.is_none_or(|group| group == VoiceGroup::Game);
        let preview = group.is_none_or(|group| group == VoiceGroup::Preview);
        if game {
            voices.extend(self.tracks.values().filter_map(|track| track.voice));
            for sound in self.script_sounds.values() {
                if let ScriptSoundState::Active { voice, .. } = sound.state {
                    voices.push(voice);
                }
            }
        }
        if preview && let Some(voice) = self.preview.voice {
            voices.push(voice);
        }
        voices
    }

    fn stop_all_group(&mut self, group: Option<VoiceGroup>) {
        let tracked = self.tracked_voices(group);
        match self.audio.stop_all(group) {
            Ok(()) => {}
            Err(audio::Error::QueueFull) => {
                for voice in tracked {
                    self.queue_stop_voice(voice);
                }
            }
            Err(err) => self.note_audio(err.to_string()),
        }
    }

    pub(crate) fn busy(&self) -> bool {
        self.bus_volumes_dirty
            || self.reset_buses_pending
            || !self.pending_stops.is_empty()
            || !self.pending_unloads.is_empty()
    }

    pub(crate) fn files(&self) -> Vec<(AssetId, PathBuf)> {
        self.table.files()
    }

    pub(crate) fn take_status(&mut self) -> Option<String> {
        if let Some(status) = self.status.take() {
            return Some(status);
        }
        if let Some(status) = self.table.take_status() {
            return Some(status);
        }
        self.audio.take_status_message()
    }

    pub(crate) fn register_source(&mut self, id: AssetId, source: PathBuf) {
        if let Some(clip) = self.table.insert_source(id, source) {
            self.unload_or_queue(clip);
        }
    }

    pub(crate) fn stats(&self) -> audio::AudioStats {
        self.audio.stats()
    }

    fn unload_or_queue(&mut self, clip: ClipId) {
        match self.audio.unload_clip(clip) {
            Ok(()) | Err(audio::Error::StaleClip) => {}
            Err(audio::Error::QueueFull) => self.pending_unloads.push(clip),
            Err(err) => self.note_audio(err.to_string()),
        }
    }

    fn flush_unloads(&mut self) {
        if self.pending_unloads.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_unloads);
        for clip in pending {
            self.unload_or_queue(clip);
        }
    }

    pub(crate) fn preview_available(&self) -> bool {
        !matches!(self.audio.status(), OutputStatus::Silent)
    }

    pub(crate) fn preview_unavailable_reason(&self) -> Option<&str> {
        if self.preview_available() {
            return None;
        }
        Some(
            self.preview_unavailable
                .as_deref()
                .unwrap_or("no audio output device"),
        )
    }

    pub(crate) fn preview_active_path(&self) -> Option<&Path> {
        self.preview.path.as_deref()
    }

    pub(crate) fn preview_active(&self) -> bool {
        self.preview.loading || self.preview.voice.is_some()
    }

    pub(crate) fn take_preview_dirty(&mut self) -> bool {
        std::mem::take(&mut self.preview_dirty)
    }

    pub(crate) fn play_preview(&mut self, path: &Path, volume: f32, jobs: &Jobs, generation: u64) {
        self.stop_preview();
        if !self.preview_available() {
            let reason = self
                .preview_unavailable_reason()
                .unwrap_or("no audio output device")
                .to_string();
            self.note(format!("audio: preview unavailable: {reason}"));
            return;
        }
        let volume = if volume.is_finite() {
            volume.clamp(0.0, MAX_VOLUME)
        } else {
            1.0
        };
        self.preview.token = self.preview.token.wrapping_add(1);
        let token = self.preview.token;
        self.preview.path = Some(path.to_path_buf());
        self.preview.volume = volume;
        self.preview.loading = true;
        self.preview_dirty = true;
        if let Err(err) = jobs.submit(crate::jobs::Job::LoadAudioPreview {
            generation,
            token,
            source: path.to_path_buf(),
        }) {
            self.preview.loading = false;
            self.preview.path = None;
            self.note(format!("audio: {err}"));
        }
    }

    pub(crate) fn stop_preview(&mut self) {
        self.preview.token = self.preview.token.wrapping_add(1);
        self.preview.loading = false;
        self.preview.path = None;
        if let Some(voice) = self.preview.voice.take() {
            self.queue_stop_voice(voice);
        }
        if let Some(clip) = self.preview.clip.take() {
            self.unload_or_queue(clip);
        }
        self.preview_dirty = true;
    }

    pub(crate) fn set_preview_volume(&mut self, volume: f32) {
        if !volume.is_finite() {
            return;
        }
        let volume = volume.clamp(0.0, MAX_VOLUME);
        self.preview.volume = volume;
        if let Some(voice) = self.preview.voice
            && let Err(err) = self.audio.set_volume(voice, volume)
            && !matches!(err, audio::Error::StaleVoice)
        {
            self.note_audio(err.to_string());
        }
    }

    pub(crate) fn complete_preview_load(
        &mut self,
        token: u64,
        source: &Path,
        result: Result<LoadedAudio, String>,
    ) {
        if self.preview.token != token
            || !self.preview.loading
            || self.preview.path.as_deref() != Some(source)
        {
            return;
        }
        self.preview.loading = false;
        self.preview_dirty = true;
        if !self.preview_available() {
            self.preview.path = None;
            let reason = self
                .preview_unavailable_reason()
                .unwrap_or("no audio output device")
                .to_string();
            self.note(format!("audio: preview unavailable: {reason}"));
            return;
        }
        let loaded = match result {
            Ok(loaded) => loaded,
            Err(err) => {
                self.preview.path = None;
                self.note_audio(format!("preview: {err}"));
                return;
            }
        };
        let clip = if loaded.streaming {
            self.audio.add_stream(&loaded.snd)
        } else {
            match loaded.clip {
                Some(clip) => self.audio.add_clip(clip),
                None => Err(audio::Error::Clip(
                    "preview load produced no clip".to_string(),
                )),
            }
        };
        let clip = match clip {
            Ok(clip) => clip,
            Err(err) => {
                self.preview.path = None;
                self.note_audio(err.to_string());
                return;
            }
        };
        let params = VoiceParams {
            bus: AudioBus::Ui,
            volume: self.preview.volume,
            pitch: 1.0,
            loop_mode: LoopMode::None,
            spatial: SpatialParams::default(),
            position: Vec3::ZERO,
            priority: u32::MAX,
            group: VoiceGroup::Preview,
        };
        match self.audio.play(clip, params) {
            Ok(voice) => {
                self.preview.voice = Some(voice);
                self.preview.clip = Some(clip);
            }
            Err(err) => {
                self.unload_or_queue(clip);
                self.preview.path = None;
                self.note_audio(err.to_string());
            }
        }
    }

    fn note(&mut self, message: String) {
        if self.status.is_none() {
            self.status = Some(message);
        }
    }

    fn note_audio(&mut self, message: String) {
        if message.starts_with("audio:") {
            self.note(message);
        } else {
            self.note(format!("audio: {message}"));
        }
    }

    pub(crate) fn begin_play(&mut self, scene: &Scene, jobs: &Jobs, generation: u64) {
        self.stop_all_group(Some(VoiceGroup::Game));
        let _ = self.audio.set_paused(false);
        self.reset_buses_pending = true;
        self.bus_volumes_dirty = true;
        self.flush_bus_volumes();
        self.tracks.clear();
        self.script_sounds.clear();
        self.forced_play.clear();
        self.forced_stop.clear();
        self.finished_sounds.clear();
        self.table.reset_failed();
        self.preload(scene, jobs, generation);
    }

    fn preload(&mut self, scene: &Scene, jobs: &Jobs, generation: u64) {
        let clips: Vec<AssetId> = scene
            .iter::<AudioSource>()
            .filter_map(|(_, source)| source.clip)
            .collect();
        for clip in clips {
            let _ = self.table.ensure(clip, jobs, generation);
        }
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        if let Err(err) = self.audio.set_paused(paused) {
            self.note(err.to_string());
        }
    }

    pub(crate) fn stop_game(&mut self) {
        let _ = self.audio.set_paused(false);
        self.stop_all_group(Some(VoiceGroup::Game));
        self.tracks.clear();
        self.script_sounds.clear();
        self.forced_play.clear();
        self.forced_stop.clear();
    }

    pub(crate) fn scene_changed(&mut self, sources: HashMap<AssetId, PathBuf>) {
        self.stop_preview();
        let _ = self.audio.set_paused(false);
        self.stop_all_group(None);
        self.tracks.clear();
        self.script_sounds.clear();
        self.forced_play.clear();
        self.forced_stop.clear();
        self.finished_sounds.clear();
        self.last_listener = None;
        self.status = None;
        self.table.status = None;
        let clips = self.table.replace_sources(sources);
        self.unload_clips(&clips);
    }

    pub(crate) fn complete_load(
        &mut self,
        id: AssetId,
        source: &Path,
        result: Result<LoadedAudio, String>,
    ) {
        self.table
            .complete_load(id, source, result, &mut self.audio);
    }

    pub(crate) fn apply_moves(&mut self, moved: &[(PathBuf, PathBuf)], rewritten: &[PathBuf]) {
        if let Some(path) = self.preview.path.clone() {
            let key = asset::path_key(&path);
            if moved
                .iter()
                .any(|(old, new)| asset::path_key(old) == key || asset::path_key(new) == key)
                || rewritten
                    .iter()
                    .any(|candidate| asset::path_key(candidate) == key)
            {
                self.stop_preview();
            }
        }
        let clips = self.table.apply_moves(moved, rewritten);
        self.unload_clips(&clips);
    }

    pub(crate) fn remove_paths(&mut self, removed: &[PathBuf]) {
        if let Some(path) = self.preview.path.clone() {
            let key = asset::path_key(&path);
            if removed
                .iter()
                .any(|candidate| asset::path_key(candidate) == key)
            {
                self.stop_preview();
            }
        }
        let clips = self.table.remove_paths(removed);
        self.unload_clips(&clips);
    }

    fn unload_clips(&mut self, clips: &[ClipId]) {
        for &clip in clips {
            let mut stops = Vec::new();
            for track in self.tracks.values_mut() {
                if track.clip_id == Some(clip) {
                    if let Some(voice) = track.voice.take() {
                        stops.push(voice);
                    }
                    track.clear_voice();
                    track.wants = false;
                }
            }
            let removed: Vec<SoundId> = self
                .script_sounds
                .iter()
                .filter_map(|(id, sound)| match &sound.state {
                    ScriptSoundState::Active { clip_id, .. } if *clip_id == clip => Some(*id),
                    _ => None,
                })
                .collect();
            for id in removed {
                if let Some(sound) = self.script_sounds.remove(&id) {
                    if let ScriptSoundState::Active { voice, .. } = sound.state {
                        stops.push(voice);
                    }
                    self.finished_sounds.push(id);
                }
            }
            for voice in stops {
                self.queue_stop_voice(voice);
            }
            self.unload_or_queue(clip);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync(
        &mut self,
        state: editor::PlaybackState,
        scene: &Scene,
        camera: Option<Entity>,
        jobs: &Jobs,
        generation: u64,
        dt: f32,
        commands: &[AudioCommand],
        resolve: impl Fn(Target) -> Option<Entity>,
    ) {
        self.flush_pending_stops();
        self.flush_unloads();
        self.flush_bus_volumes();
        let desired_paused = state == editor::PlaybackState::Paused;
        if self.audio.is_paused() != desired_paused
            && let Err(err) = self.audio.set_paused(desired_paused)
        {
            self.note(err.to_string());
        }
        let listener = resolve_listener(scene, camera);
        if listener != self.last_listener {
            match listener {
                Some(listener) => match self.audio.set_listener(listener) {
                    Ok(()) => self.last_listener = Some(listener),
                    Err(err) => self.note(err.to_string()),
                },
                None => self.last_listener = None,
            }
        }
        if state == editor::PlaybackState::Stopped {
            return;
        }
        self.apply_audio_commands(commands, scene, &resolve);
        let stale: Vec<Entity> = self
            .tracks
            .keys()
            .copied()
            .filter(|entity| !matches!(scene.get::<AudioSource>(*entity), Ok(Some(_))))
            .collect();
        for entity in stale {
            self.forced_play.remove(&entity);
            self.forced_stop.remove(&entity);
            if let Some(mut track) = self.tracks.remove(&entity)
                && let Some(voice) = track.voice.take()
            {
                self.queue_stop_voice(voice);
            }
        }
        let mut sources: Vec<(Entity, AudioSource)> = scene
            .iter::<AudioSource>()
            .map(|(entity, source)| (entity, *source))
            .collect();
        sources.sort_unstable_by_key(|(entity, _)| entity.index());
        for (entity, source) in sources {
            let position = scene
                .world(entity)
                .ok()
                .map(|world| world.w_axis.truncate())
                .filter(|position| position.is_finite())
                .unwrap_or(Vec3::ZERO);
            let mut track = match self.tracks.remove(&entity) {
                Some(track) => track,
                None => Track::new(&source, position),
            };
            let force_play = self.forced_play.remove(&entity);
            let force_stop = self.forced_stop.remove(&entity);
            if force_play {
                if let Some(voice) = track.voice.take() {
                    self.queue_stop_voice(voice);
                }
                track.clear_voice();
                track.autoplay_pending = false;
                track.wants = true;
                track.warned = None;
            }
            if force_stop {
                if let Some(voice) = track.voice.take() {
                    self.queue_stop_voice(voice);
                }
                track.clear_voice();
                track.autoplay_pending = false;
                track.wants = false;
            }
            self.sync_track(
                &source, position, listener, state, jobs, generation, &mut track,
            );
            self.tracks.insert(entity, track);
        }
        self.forced_play.clear();
        self.forced_stop.clear();
        self.sync_script_sounds(dt, scene, listener, jobs, generation);
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_track(
        &mut self,
        source: &AudioSource,
        position: Vec3,
        listener: Option<Listener>,
        state: editor::PlaybackState,
        jobs: &Jobs,
        generation: u64,
        track: &mut Track,
    ) {
        if track.autoplay_pending && state == editor::PlaybackState::Playing {
            track.autoplay_pending = false;
            track.wants = true;
        }
        if track.clip != source.clip {
            track.clip = source.clip;
            if let Some(voice) = track.voice.take() {
                self.queue_stop_voice(voice);
            }
            track.clip_id = None;
            track.sent = None;
            track.warned = None;
        }
        if let Some(voice) = track.voice {
            match self.update_voice(voice, source, position, listener, track) {
                Ok(()) => {}
                Err(UpdateError::Stale) => {
                    track.clear_voice();
                    track.wants = false;
                    track.last_position = position;
                }
                Err(UpdateError::Note(message)) => {
                    self.note_audio(message);
                }
            }
            return;
        }
        if track.wants {
            self.start_track(source, position, listener, jobs, generation, track);
        }
        track.last_position = position;
    }

    fn effective_volume(source: &AudioSource, listener: Option<Listener>) -> f32 {
        if source.spatial && listener.is_none() {
            0.0
        } else {
            finite_or(source.volume, 1.0).clamp(0.0, MAX_VOLUME)
        }
    }

    fn sanitized_spatial(source: &AudioSource) -> SpatialParams {
        let min_distance =
            finite_or(source.min_distance, 1.0).clamp(MIN_DISTANCE_LIMIT, MAX_DISTANCE_LIMIT);
        let max_distance =
            finite_or(source.max_distance, 50.0).clamp(MIN_DISTANCE_LIMIT, MAX_DISTANCE_LIMIT);
        let max_distance = max_distance.max(min_distance + 1.0e-3);
        let rolloff = finite_or(source.rolloff, 1.0).clamp(0.0, MAX_ROLLOFF);
        SpatialParams {
            enabled: source.spatial,
            min_distance,
            max_distance,
            rolloff,
            spread: 1.0,
            low_pass: false,
        }
    }

    fn update_voice(
        &mut self,
        voice: VoiceId,
        source: &AudioSource,
        position: Vec3,
        listener: Option<Listener>,
        track: &mut Track,
    ) -> Result<(), UpdateError> {
        let desired = Sent {
            volume: Self::effective_volume(source, listener),
            pitch: finite_or(source.pitch, 1.0).clamp(MIN_PITCH, MAX_PITCH),
            bus: source.bus,
            looping: source.looping,
            spatial: Self::sanitized_spatial(source),
        };
        let mut sent = track.sent;
        apply_voice_sent(
            &mut self.audio,
            voice,
            &mut sent,
            desired,
            position,
            track.last_position,
        )?;
        track.sent = sent;
        Ok(())
    }

    fn apply_audio_commands(
        &mut self,
        commands: &[AudioCommand],
        scene: &Scene,
        resolve: &impl Fn(Target) -> Option<Entity>,
    ) {
        for command in commands {
            match command {
                AudioCommand::Play {
                    sound,
                    clip,
                    bus,
                    volume,
                    pitch,
                    looping,
                    spatial,
                    position,
                    parent,
                    min_distance,
                    max_distance,
                    priority,
                } => {
                    if let Some(old) = self.script_sounds.remove(sound)
                        && let ScriptSoundState::Active { voice, .. } = old.state
                    {
                        self.queue_stop_voice(voice);
                    }
                    let parent = match parent {
                        Some(target) => match resolve(*target) {
                            Some(entity) if scene.dense_of(entity).is_some() => Some(entity),
                            _ => {
                                self.note("audio: play parent did not resolve".to_string());
                                self.script_sounds.insert(
                                    *sound,
                                    ScriptSound {
                                        clip: *clip,
                                        bus: *bus,
                                        volume: *volume,
                                        pitch: *pitch,
                                        looping: *looping,
                                        spatial: *spatial,
                                        min_distance: *min_distance,
                                        max_distance: *max_distance,
                                        priority: *priority,
                                        position: position.unwrap_or(Vec3::ZERO),
                                        parent: None,
                                        state: ScriptSoundState::Inert,
                                    },
                                );
                                continue;
                            }
                        },
                        None => None,
                    };
                    let position = match parent {
                        Some(entity) => scene
                            .world(entity)
                            .ok()
                            .map(|world| world.w_axis.truncate())
                            .filter(|position| position.is_finite())
                            .unwrap_or(Vec3::ZERO),
                        None => position.unwrap_or(Vec3::ZERO),
                    };
                    let pending = self
                        .script_sounds
                        .values()
                        .filter(|sound| matches!(sound.state, ScriptSoundState::Pending { .. }))
                        .count();
                    let state = if pending >= MAX_PENDING_SOUNDS {
                        self.note(format!(
                            "audio: pending sound queue is full; dropped {}",
                            clip.canonical()
                        ));
                        ScriptSoundState::Inert
                    } else {
                        ScriptSoundState::Pending {
                            deadline: SCRIPT_PENDING_DEADLINE,
                        }
                    };
                    self.script_sounds.insert(
                        *sound,
                        ScriptSound {
                            clip: *clip,
                            bus: *bus,
                            volume: *volume,
                            pitch: *pitch,
                            looping: *looping,
                            spatial: *spatial,
                            min_distance: *min_distance,
                            max_distance: *max_distance,
                            priority: *priority,
                            position,
                            parent,
                            state,
                        },
                    );
                }
                AudioCommand::SetBusVolume { bus, volume } => {
                    if let Err(err) = self.audio.set_bus_volume(*bus, *volume) {
                        self.note_audio(err.to_string());
                    }
                }
                AudioCommand::StopAll => {
                    self.stop_all_group(Some(VoiceGroup::Game));
                    self.script_sounds.clear();
                    for track in self.tracks.values_mut() {
                        track.clear_voice();
                        track.wants = false;
                        track.autoplay_pending = false;
                    }
                    self.forced_play.clear();
                    self.forced_stop.clear();
                }
                AudioCommand::Stop { sound } => {
                    if let Some(sound) = self.script_sounds.remove(sound)
                        && let ScriptSoundState::Active { voice, .. } = sound.state
                    {
                        self.queue_stop_voice(voice);
                    }
                }
                AudioCommand::SetVolume { sound, volume } => {
                    if let Some(sound) = self.script_sounds.get_mut(sound) {
                        sound.volume = *volume;
                    }
                }
                AudioCommand::SetPitch { sound, pitch } => {
                    if let Some(sound) = self.script_sounds.get_mut(sound) {
                        sound.pitch = *pitch;
                    }
                }
                AudioCommand::SetPosition { sound, position } => {
                    if let Some(sound) = self.script_sounds.get_mut(sound) {
                        sound.position = *position;
                        sound.parent = None;
                    }
                }
                AudioCommand::SetParent { sound, parent } => {
                    if let Some(sound) = self.script_sounds.get_mut(sound) {
                        match parent {
                            None => sound.parent = None,
                            Some(target) => {
                                let resolved = resolve(*target)
                                    .filter(|entity| scene.dense_of(*entity).is_some());
                                if let Some(entity) = resolved {
                                    sound.parent = Some(entity);
                                } else {
                                    self.note_audio(
                                        "set_parent target did not resolve".to_string(),
                                    );
                                }
                            }
                        }
                    }
                }
                AudioCommand::EntityPlay { target } => {
                    if let Some(entity) = resolve(*target)
                        && matches!(scene.get::<AudioSource>(entity), Ok(Some(_)))
                    {
                        self.forced_stop.remove(&entity);
                        self.forced_play.insert(entity);
                    }
                }
                AudioCommand::EntityStop { target } => {
                    if let Some(entity) = resolve(*target)
                        && matches!(scene.get::<AudioSource>(entity), Ok(Some(_)))
                    {
                        self.forced_play.remove(&entity);
                        self.forced_stop.insert(entity);
                    }
                }
            }
        }
    }

    fn sync_script_sounds(
        &mut self,
        dt: f32,
        scene: &Scene,
        listener: Option<Listener>,
        jobs: &Jobs,
        generation: u64,
    ) {
        let ids: Vec<SoundId> = self.script_sounds.keys().copied().collect();
        for id in ids {
            let Some(mut sound) = self.script_sounds.remove(&id) else {
                continue;
            };
            match sound.state {
                ScriptSoundState::Pending { mut deadline } => {
                    deadline -= dt.max(0.0);
                    if deadline <= 0.0 {
                        self.note(format!(
                            "audio: clip load timed out: {}",
                            sound.clip.canonical()
                        ));
                        sound.state = ScriptSoundState::Inert;
                        self.script_sounds.insert(id, sound);
                        continue;
                    }
                    match self.table.ensure(sound.clip, jobs, generation) {
                        LoadResult::Pending => {
                            sound.state = ScriptSoundState::Pending { deadline };
                            self.script_sounds.insert(id, sound);
                        }
                        LoadResult::Missing => {
                            self.note(format!("audio: missing clip {}", sound.clip.canonical()));
                            sound.state = ScriptSoundState::Inert;
                            self.script_sounds.insert(id, sound);
                        }
                        LoadResult::Failed => {
                            self.note(format!("audio: failed clip {}", sound.clip.canonical()));
                            sound.state = ScriptSoundState::Inert;
                            self.script_sounds.insert(id, sound);
                        }
                        LoadResult::Ready(clip_id) => {
                            if let Some(parent) = sound.parent {
                                match scene.world(parent).ok() {
                                    Some(world) => {
                                        let position = world.w_axis.truncate();
                                        if position.is_finite() {
                                            sound.position = position;
                                        }
                                    }
                                    None => {
                                        self.finished_sounds.push(id);
                                        continue;
                                    }
                                }
                            }
                            let desired = sound.desired(listener);
                            let position = sound.position;
                            let params = VoiceParams {
                                bus: desired.bus,
                                volume: desired.volume,
                                pitch: desired.pitch,
                                loop_mode: if desired.looping {
                                    LoopMode::Whole
                                } else {
                                    LoopMode::None
                                },
                                spatial: desired.spatial,
                                position,
                                priority: sound.priority,
                                group: VoiceGroup::Game,
                            };
                            match self.audio.play(clip_id, params) {
                                Ok(voice) => {
                                    sound.state = ScriptSoundState::Active {
                                        voice,
                                        clip_id,
                                        sent: Some(desired),
                                        last_position: position,
                                    };
                                }
                                Err(err) => {
                                    self.note_audio(err.to_string());
                                    sound.state = if matches!(err, audio::Error::QueueFull) {
                                        ScriptSoundState::Pending { deadline }
                                    } else {
                                        ScriptSoundState::Inert
                                    };
                                }
                            }
                            self.script_sounds.insert(id, sound);
                        }
                    }
                }
                ScriptSoundState::Active {
                    voice,
                    clip_id,
                    mut sent,
                    mut last_position,
                } => {
                    if let Some(parent) = sound.parent {
                        match scene.world(parent).ok() {
                            Some(world) => {
                                let position = world.w_axis.truncate();
                                if position.is_finite() {
                                    sound.position = position;
                                }
                            }
                            None => {
                                self.queue_stop_voice(voice);
                                self.finished_sounds.push(id);
                                continue;
                            }
                        }
                    }
                    let position = if sound.position.is_finite() {
                        sound.position
                    } else {
                        Vec3::ZERO
                    };
                    let desired = sound.desired(listener);
                    match apply_voice_sent(
                        &mut self.audio,
                        voice,
                        &mut sent,
                        desired,
                        position,
                        last_position,
                    ) {
                        Ok(()) => {
                            last_position = position;
                            sound.state = ScriptSoundState::Active {
                                voice,
                                clip_id,
                                sent,
                                last_position,
                            };
                            self.script_sounds.insert(id, sound);
                        }
                        Err(UpdateError::Stale) => {
                            self.finished_sounds.push(id);
                        }
                        Err(UpdateError::Note(message)) => {
                            self.note_audio(message);
                            sound.state = ScriptSoundState::Active {
                                voice,
                                clip_id,
                                sent,
                                last_position,
                            };
                            self.script_sounds.insert(id, sound);
                        }
                    }
                }
                ScriptSoundState::Inert => {
                    self.script_sounds.insert(id, sound);
                }
            }
        }
    }

    pub(crate) fn take_finished_sounds(&mut self) -> Vec<SoundId> {
        std::mem::take(&mut self.finished_sounds)
    }

    #[allow(clippy::too_many_arguments)]
    fn start_track(
        &mut self,
        source: &AudioSource,
        position: Vec3,
        listener: Option<Listener>,
        jobs: &Jobs,
        generation: u64,
        track: &mut Track,
    ) {
        let Some(clip_asset) = source.clip else {
            return;
        };
        let clip_id = match self.table.ensure(clip_asset, jobs, generation) {
            LoadResult::Ready(clip) => clip,
            LoadResult::Pending => return,
            LoadResult::Missing => {
                if track.warned != Some(clip_asset) {
                    track.warned = Some(clip_asset);
                    self.note(format!("audio: missing clip {}", clip_asset.canonical()));
                }
                track.wants = false;
                return;
            }
            LoadResult::Failed => {
                if track.warned != Some(clip_asset) {
                    track.warned = Some(clip_asset);
                    self.note(format!("audio: failed clip {}", clip_asset.canonical()));
                }
                track.wants = false;
                return;
            }
        };
        if source.spatial && listener.is_none() {
            return;
        }
        let spatial = Self::sanitized_spatial(source);
        let volume = Self::effective_volume(source, listener);
        let pitch = finite_or(source.pitch, 1.0).clamp(MIN_PITCH, MAX_PITCH);
        let params = VoiceParams {
            bus: source.bus,
            volume,
            pitch,
            loop_mode: if source.looping {
                LoopMode::Whole
            } else {
                LoopMode::None
            },
            spatial,
            position,
            priority: source.priority,
            group: VoiceGroup::Game,
        };
        match self.audio.play(clip_id, params) {
            Ok(voice) => {
                track.voice = Some(voice);
                track.clip_id = Some(clip_id);
                track.sent = Some(Sent {
                    volume,
                    pitch,
                    bus: source.bus,
                    looping: source.looping,
                    spatial,
                });
                track.last_position = position;
            }
            Err(err) => {
                if track.warned != Some(clip_asset) {
                    track.warned = Some(clip_asset);
                    self.note(err.to_string());
                }
                track.wants = matches!(err, audio::Error::QueueFull);
            }
        }
    }

    pub(crate) fn handle_events(&mut self) {
        let events = self.audio.take_events();
        for event in events {
            match event {
                AudioEvent::VoiceEnded { voice } => {
                    if self.preview.voice == Some(voice) {
                        self.preview.voice = None;
                        self.preview.path = None;
                        self.preview.loading = false;
                        if let Some(clip) = self.preview.clip.take() {
                            self.unload_or_queue(clip);
                        }
                        self.preview_dirty = true;
                    }
                    for track in self.tracks.values_mut() {
                        if track.voice == Some(voice) {
                            track.clear_voice();
                            track.wants = false;
                        }
                    }
                    let finished: Vec<SoundId> = self
                        .script_sounds
                        .iter()
                        .filter_map(|(id, sound)| match &sound.state {
                            ScriptSoundState::Active { voice: active, .. } if *active == voice => {
                                Some(*id)
                            }
                            _ => None,
                        })
                        .collect();
                    for id in finished {
                        self.script_sounds.remove(&id);
                        self.finished_sounds.push(id);
                    }
                }
                AudioEvent::StreamError { clip, .. } => {
                    self.table.mark_clip_failed(clip);
                    self.unload_or_queue(clip);
                    self.note("audio: stream read failed".to_string());
                }
                AudioEvent::VoiceStarted { .. } | AudioEvent::ClipRetired { .. } => {}
            }
        }
    }
}

fn apply_voice_sent(
    audio: &mut Audio,
    voice: VoiceId,
    sent: &mut Option<Sent>,
    desired: Sent,
    position: Vec3,
    last_position: Vec3,
) -> Result<(), UpdateError> {
    let previous = *sent;
    let mut next = previous.unwrap_or(desired);
    let mut changed = false;
    let apply = |result: Result<(), audio::Error>| -> Result<(), UpdateError> {
        match result {
            Ok(()) => Ok(()),
            Err(audio::Error::StaleVoice) => Err(UpdateError::Stale),
            Err(err) => Err(UpdateError::Note(err.to_string())),
        }
    };
    if previous.is_none_or(|sent| sent.volume != desired.volume) {
        apply(audio.set_volume(voice, desired.volume))?;
        next.volume = desired.volume;
        changed = true;
    }
    if previous.is_none_or(|sent| sent.pitch != desired.pitch) {
        apply(audio.set_pitch(voice, desired.pitch))?;
        next.pitch = desired.pitch;
        changed = true;
    }
    if previous.is_none_or(|sent| sent.bus != desired.bus) {
        apply(audio.set_bus(voice, desired.bus))?;
        next.bus = desired.bus;
        changed = true;
    }
    if previous.is_none_or(|sent| sent.looping != desired.looping) {
        let loop_mode = if desired.looping {
            LoopMode::Whole
        } else {
            LoopMode::None
        };
        apply(audio.set_loop_mode(voice, loop_mode))?;
        next.looping = desired.looping;
        changed = true;
    }
    let spatial_changed = previous.is_none_or(|sent| sent.spatial != desired.spatial);
    if spatial_changed {
        apply(audio.set_spatial(voice, desired.spatial))?;
        next.spatial = desired.spatial;
        changed = true;
    }
    let need_position = desired.spatial.enabled && (last_position != position || spatial_changed);
    if need_position {
        apply(audio.set_position(voice, position))?;
        changed = true;
    }
    if changed {
        *sent = Some(next);
    }
    Ok(())
}

fn finite_or(value: f32, default: f32) -> f32 {
    if value.is_finite() { value } else { default }
}

pub(crate) fn resolve_listener(scene: &Scene, camera: Option<Entity>) -> Option<Listener> {
    let best = scene
        .iter::<AudioListener>()
        .filter(|(_, listener)| listener.enabled)
        .filter_map(|(entity, _)| {
            extract_listener(scene, entity).map(|listener| (entity, listener))
        })
        .min_by_key(|(entity, _)| entity.index())
        .map(|(_, listener)| listener);
    best.or_else(|| camera.and_then(|entity| extract_listener(scene, entity)))
}

fn extract_listener(scene: &Scene, entity: Entity) -> Option<Listener> {
    let world = scene.world(entity).ok()?;
    if !world.is_finite() {
        return None;
    }
    let position = world.w_axis.truncate();
    let z_axis = world.z_axis.truncate();
    let y_axis = world.y_axis.truncate();
    if z_axis.length_squared() <= 1.0e-8 || y_axis.length_squared() <= 1.0e-8 {
        return None;
    }
    let forward = -z_axis.normalize();
    let up = y_axis.normalize();
    if !position.is_finite() || !forward.is_finite() || !up.is_finite() {
        return None;
    }
    Some(Listener::new(position, forward, up))
}

fn canonical_with_existing_ancestor(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return asset::absolute_path(&canonical);
    }
    let mut suffix = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(canonical) = std::fs::canonicalize(cursor) {
            let mut out = asset::absolute_path(&canonical);
            for part in suffix.iter().rev() {
                out.push(part);
            }
            return asset::lexical_absolute(&out);
        }
        let Some(name) = cursor.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            break;
        };
        cursor = parent;
    }
    asset::lexical_absolute(path)
}

pub(crate) fn resolve_scene_sound_path(stored: &str, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let refs: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
    let resolved = asset::resolve_stored_in(stored, &refs);
    let canonical = canonical_with_existing_ancestor(&resolved);
    let allowed = roots
        .iter()
        .any(|root| asset::is_within(&canonical, &asset::absolute_path(root)));
    if !allowed {
        return Err(format!("audio outside project: {stored}"));
    }
    if std::fs::symlink_metadata(&resolved).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(format!("audio symlink rejected: {stored}"));
    }
    Ok(canonical)
}

pub(crate) fn scan_sources(roots: &Roots) -> HashMap<AssetId, PathBuf> {
    let mut scan_roots: Vec<PathBuf> = Vec::new();
    for candidate in [&roots.project, &roots.assets, &roots.scripts] {
        if candidate.as_os_str().is_empty() {
            continue;
        }
        let candidate = asset::lexical_absolute(candidate);
        if scan_roots
            .iter()
            .any(|existing| asset::is_within(&candidate, existing))
        {
            continue;
        }
        scan_roots.retain(|existing| !asset::is_within(existing, &candidate));
        scan_roots.push(candidate);
    }
    let mut sources = HashMap::new();
    let mut files = Vec::new();
    for root in scan_roots {
        walk_audio_files(&root, &mut files);
    }
    files.sort();
    for path in files {
        let Ok(Some(settings)) = asset::read_audio_import_settings(&path) else {
            continue;
        };
        let Some(id) = AssetId::parse(&settings.guid) else {
            continue;
        };
        sources.entry(id).or_insert(path);
    }
    sources
}

fn walk_audio_files(directory: &Path, files: &mut Vec<PathBuf>) {
    let Ok(listing) = std::fs::read_dir(directory) else {
        return;
    };
    let mut children: Vec<PathBuf> = listing.flatten().map(|entry| entry.path()).collect();
    children.sort();
    for path in children {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if meta.is_dir() {
            if skipped(&name) {
                continue;
            }
            walk_audio_files(&path, files);
        } else if meta.is_file() && !name.starts_with('.') {
            let extension = path
                .extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or("");
            if extension.eq_ignore_ascii_case("wav") || extension.eq_ignore_ascii_case("ogg") {
                files.push(path);
            }
        }
    }
}

fn skipped(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "target" | "src" | "cooked" | "node_modules" | ".git" | ".idea" | ".vscode"
        )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::jobs::Jobs;

    const OGG_BEEP: &[u8] = include_bytes!("../../asset/src/audio/testdata/beep.ogg");

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("engine-sounds-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets/audio")).unwrap();
        std::fs::create_dir_all(root.join("scripts")).unwrap();
        root
    }

    fn roots(project: &Path) -> Roots {
        Roots {
            project: project.to_path_buf(),
            assets: project.join("assets"),
            scripts: project.join("scripts"),
        }
    }

    fn jobs() -> Jobs {
        Jobs::new(Arc::new(|| {}))
    }

    #[test]
    fn scan_sources_reads_audio_sidecars_and_load_audio_decodes_them() {
        let root = temp_root("scan");
        let source = root.join("assets/audio/beep.ogg");
        std::fs::write(&source, OGG_BEEP).unwrap();
        let cooked = asset::prepare_audio(&source).unwrap();
        let scanned = scan_sources(&roots(&root));
        assert_eq!(scanned.get(&cooked.id), Some(&source));

        let loaded = load_audio(&source).expect("beep cooks and decodes");
        assert!(!loaded.streaming);
        assert!(loaded.clip.as_ref().is_some_and(|clip| clip.frames() > 0));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scene_sound_paths_cannot_escape_project_roots() {
        let root = temp_root("scene-path");
        let outside =
            std::env::temp_dir().join(format!("engine-sounds-outside-{}.wav", std::process::id()));
        std::fs::write(&outside, b"not audio").unwrap();
        let roots = vec![root.join("assets"), root.clone()];
        assert!(resolve_scene_sound_path("../../escape.wav", &roots).is_err());
        assert!(resolve_scene_sound_path(&outside.display().to_string(), &roots).is_err());
        let inside = root.join("assets/audio/clip.wav");
        assert_eq!(
            resolve_scene_sound_path("audio/clip.wav", &roots).unwrap(),
            asset::absolute_path(&inside)
        );
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn audio_source_autoplay_starts_and_despawn_stops_the_track() {
        let root = temp_root("runtime");
        let source_path = root.join("assets/audio/beep.ogg");
        std::fs::write(&source_path, OGG_BEEP).unwrap();
        let cooked = asset::prepare_audio(&source_path).unwrap();
        let mut runtime = AudioRuntime::silent(&AudioSettings::default());
        let mut sources = HashMap::new();
        sources.insert(cooked.id, source_path.clone());
        runtime.scene_changed(sources);
        runtime
            .table
            .entries
            .get_mut(&cooked.id)
            .expect("source is registered")
            .state = LoadState::Loading;
        let loaded = load_audio(&source_path).unwrap();
        runtime.complete_load(cooked.id, &source_path, Ok(loaded));

        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                AudioSource {
                    clip: Some(cooked.id),
                    autoplay: true,
                    spatial: false,
                    ..AudioSource::default()
                },
            )
            .unwrap();
        scene.update();
        let jobs = jobs();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            0.0,
            &[],
            |_| None,
        );
        assert!(
            runtime
                .tracks
                .get(&entity)
                .and_then(|track| track.voice)
                .is_some()
        );
        runtime.audio.pump();
        runtime.handle_events();

        let spatial = scene.spawn();
        scene
            .insert(
                spatial,
                AudioSource {
                    clip: Some(cooked.id),
                    autoplay: true,
                    spatial: true,
                    ..AudioSource::default()
                },
            )
            .unwrap();
        scene.update();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            0.0,
            &[],
            |_| None,
        );
        assert!(
            runtime
                .tracks
                .get(&spatial)
                .is_some_and(|track| track.voice.is_none())
        );
        let listener = scene.spawn();
        scene.insert(listener, AudioListener::default()).unwrap();
        scene.update();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            0.0,
            &[],
            |_| None,
        );
        assert!(
            runtime
                .tracks
                .get(&spatial)
                .and_then(|track| track.voice)
                .is_some()
        );

        scene.despawn(entity).unwrap();
        scene.update();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            0.0,
            &[],
            |_| None,
        );
        assert!(runtime.tracks.get(&entity).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_clip_warns_once_and_a_listenerless_spatial_source_stays_pending() {
        let mut runtime = AudioRuntime::silent(&AudioSettings::default());
        let missing = AssetId([9; 16]);
        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                AudioSource {
                    clip: Some(missing),
                    autoplay: true,
                    spatial: false,
                    ..AudioSource::default()
                },
            )
            .unwrap();
        scene.update();
        let jobs = jobs();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            0.0,
            &[],
            |_| None,
        );
        let status = runtime.take_status().expect("missing clip status");
        assert!(status.contains("missing clip"), "{status}");
        assert!(runtime.take_status().is_none());

        let spatial = scene.spawn();
        scene
            .insert(
                spatial,
                AudioSource {
                    clip: Some(missing),
                    autoplay: true,
                    spatial: true,
                    ..AudioSource::default()
                },
            )
            .unwrap();
        scene.update();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            0.0,
            &[],
            |_| None,
        );
        assert!(
            runtime
                .tracks
                .get(&spatial)
                .is_some_and(|track| track.voice.is_none())
        );
    }

    fn loaded_runtime(source: &Path, cooked: &asset::CookedAudio) -> AudioRuntime {
        let mut runtime = AudioRuntime::silent(&AudioSettings::default());
        let mut sources = HashMap::new();
        sources.insert(cooked.id, source.to_path_buf());
        runtime.scene_changed(sources);
        runtime
            .table
            .entries
            .get_mut(&cooked.id)
            .expect("source is registered")
            .state = LoadState::Loading;
        let loaded = load_audio(source).unwrap();
        runtime.complete_load(cooked.id, source, Ok(loaded));
        runtime
    }

    #[test]
    fn script_sounds_play_follow_parent_and_stop_through_audio_commands() {
        let root = temp_root("script-sounds-active");
        let source = root.join("assets/audio/beep.ogg");
        std::fs::write(&source, OGG_BEEP).unwrap();
        let cooked = asset::prepare_audio(&source).unwrap();
        let script = format!(
            r#"
local M = {{}}
function M.start(world, self, me)
    self.sound = audio.play("{}", {{ spatial = true, parent = me, volume = 0.5 }})
end
function M.update(world, self, dt)
    if world.tick == 1 then self.sound:set_volume(0.25) end
    if world.tick == 2 then self.sound:stop() end
end
return M
"#,
            cooked.id.canonical()
        );
        std::fs::write(root.join("scripts/audio.luau"), script).unwrap();
        let mut scene = Scene::new();
        let listener = scene.spawn();
        scene.insert(listener, AudioListener::default()).unwrap();
        let speaker = scene.spawn();
        scene
            .insert(
                speaker,
                scene::Script {
                    module: "audio.luau".to_string(),
                },
            )
            .unwrap();
        scene
            .set_local_position(speaker, Vec3::new(1.0, 0.0, 0.0))
            .unwrap();
        scene.update();
        let mut game = game::Game::new(&game::GameSettings::default()).unwrap();
        game.set_script_root(&root.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        let mut runtime = loaded_runtime(&source, &cooked);
        let jobs = jobs();

        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            game::Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let commands = game.take_audio_commands();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            1.0 / 64.0,
            &commands,
            |target| game.resolve_target(target),
        );
        assert_eq!(runtime.script_sounds.len(), 1);
        let sound = *runtime.script_sounds.keys().next().unwrap();
        assert!(matches!(
            runtime.script_sounds.get(&sound).unwrap().state,
            ScriptSoundState::Active { .. }
        ));
        assert_eq!(
            runtime.script_sounds.get(&sound).unwrap().position,
            Vec3::new(1.0, 0.0, 0.0)
        );

        scene
            .set_local_position(speaker, Vec3::new(5.0, 0.0, 0.0))
            .unwrap();
        scene.update();
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            game::Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let commands = game.take_audio_commands();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            1.0 / 64.0,
            &commands,
            |target| game.resolve_target(target),
        );
        let sound_entry = runtime.script_sounds.get(&sound).unwrap();
        assert_eq!(sound_entry.volume, 0.25);
        match &sound_entry.state {
            ScriptSoundState::Active { last_position, .. } => {
                assert_eq!(*last_position, Vec3::new(5.0, 0.0, 0.0));
            }
            _ => panic!("sound must remain active"),
        }

        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            game::Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let commands = game.take_audio_commands();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            1.0 / 64.0,
            &commands,
            |target| game.resolve_target(target),
        );
        assert!(runtime.script_sounds.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn spatial_script_sound_starts_silent_without_listener_and_regains_volume() {
        let root = temp_root("script-spatial-listener");
        let source = root.join("assets/audio/beep.ogg");
        std::fs::write(&source, OGG_BEEP).unwrap();
        let cooked = asset::prepare_audio(&source).unwrap();
        let script = format!(
            r#"
local M = {{}}
function M.update(world, self, dt)
    if world.tick == 0 then
        audio.play("{}", {{ spatial = true, volume = 0.75 }})
    end
end
return M
"#,
            cooked.id.canonical()
        );
        std::fs::write(root.join("scripts/audio.luau"), script).unwrap();
        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                scene::Script {
                    module: "audio.luau".to_string(),
                },
            )
            .unwrap();
        scene.update();
        let mut game = game::Game::new(&game::GameSettings::default()).unwrap();
        game.set_script_root(&root.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        let mut runtime = loaded_runtime(&source, &cooked);
        let jobs = jobs();
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            game::Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let commands = game.take_audio_commands();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            1.0 / 64.0,
            &commands,
            |target| game.resolve_target(target),
        );
        let sound = *runtime.script_sounds.keys().next().expect("sound queued");
        let state = &runtime.script_sounds.get(&sound).unwrap().state;
        match state {
            ScriptSoundState::Active { sent, .. } => {
                assert_eq!(sent.map(|sent| sent.volume), Some(0.0));
            }
            _ => panic!("spatial sound should start silently without a listener"),
        }

        let listener = scene.spawn();
        scene.insert(listener, AudioListener::default()).unwrap();
        scene.update();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            1.0 / 64.0,
            &[],
            |target| game.resolve_target(target),
        );
        let state = &runtime.script_sounds.get(&sound).unwrap().state;
        match state {
            ScriptSoundState::Active { sent, .. } => {
                assert_eq!(sent.map(|sent| sent.volume), Some(0.75));
            }
            _ => panic!("sound should stay active once a listener exists"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn script_sounds_wait_for_clips_and_missing_or_slow_clips_become_inert() {
        let root = temp_root("script-sounds-pending");
        let source = root.join("assets/audio/beep.ogg");
        std::fs::write(&source, OGG_BEEP).unwrap();
        let cooked = asset::prepare_audio(&source).unwrap();
        let script = format!(
            r#"
local M = {{}}
function M.update(world, self, dt)
    if world.tick == 0 then audio.play("{}") end
end
return M
"#,
            cooked.id.canonical()
        );
        std::fs::write(root.join("scripts/audio.luau"), script).unwrap();
        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                scene::Script {
                    module: "audio.luau".to_string(),
                },
            )
            .unwrap();
        scene.update();
        let mut game = game::Game::new(&game::GameSettings::default()).unwrap();
        game.set_script_root(&root.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        let mut runtime = AudioRuntime::silent(&AudioSettings::default());
        let mut sources = HashMap::new();
        sources.insert(cooked.id, source.clone());
        runtime.scene_changed(sources);
        runtime.table.entries.get_mut(&cooked.id).unwrap().state = LoadState::Loading;
        let jobs = jobs();
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            game::Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let commands = game.take_audio_commands();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            0.0,
            &commands,
            |target| game.resolve_target(target),
        );
        let sound = *runtime.script_sounds.keys().next().unwrap();
        assert!(matches!(
            runtime.script_sounds.get(&sound).unwrap().state,
            ScriptSoundState::Pending { .. }
        ));
        let loaded = load_audio(&source).unwrap();
        runtime.complete_load(cooked.id, &source, Ok(loaded));
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            1.0 / 64.0,
            &[],
            |_| None,
        );
        assert!(matches!(
            runtime.script_sounds.get(&sound).unwrap().state,
            ScriptSoundState::Active { .. }
        ));

        // A pending sound whose load never completes expires into an inert handle.
        let script = format!(
            r#"
local M = {{}}
function M.update(world, self, dt)
    if world.tick == 0 then audio.play("{}") end
end
return M
"#,
            cooked.id.canonical()
        );
        std::fs::write(root.join("scripts/audio.luau"), script).unwrap();
        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                scene::Script {
                    module: "audio.luau".to_string(),
                },
            )
            .unwrap();
        scene.update();
        let mut game = game::Game::new(&game::GameSettings::default()).unwrap();
        game.set_script_root(&root.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        let mut runtime = AudioRuntime::silent(&AudioSettings::default());
        let mut sources = HashMap::new();
        sources.insert(cooked.id, source);
        runtime.scene_changed(sources);
        runtime.table.entries.get_mut(&cooked.id).unwrap().state = LoadState::Loading;
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            game::Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let commands = game.take_audio_commands();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            10.0,
            &commands,
            |target| game.resolve_target(target),
        );
        let sound = *runtime.script_sounds.keys().next().unwrap();
        assert!(matches!(
            runtime.script_sounds.get(&sound).unwrap().state,
            ScriptSoundState::Inert
        ));
        let status = runtime.take_status().expect("timeout warning");
        assert!(status.contains("timed out"), "{status}");

        // A valid GUID absent from the project is inert and warned.
        let missing = "99999999-9999-4999-8999-999999999999";
        let script = format!(
            r#"
local M = {{}}
function M.update(world, self, dt)
    if world.tick == 0 then audio.play("{missing}") end
end
return M
"#
        );
        std::fs::write(root.join("scripts/audio.luau"), script).unwrap();
        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                scene::Script {
                    module: "audio.luau".to_string(),
                },
            )
            .unwrap();
        scene.update();
        let mut game = game::Game::new(&game::GameSettings::default()).unwrap();
        game.set_script_root(&root.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        let mut runtime = AudioRuntime::silent(&AudioSettings::default());
        runtime.scene_changed(HashMap::new());
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            game::Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let commands = game.take_audio_commands();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            0.0,
            &commands,
            |target| game.resolve_target(target),
        );
        let sound = *runtime.script_sounds.keys().next().unwrap();
        assert!(matches!(
            runtime.script_sounds.get(&sound).unwrap().state,
            ScriptSoundState::Inert
        ));
        let status = runtime.take_status().expect("missing warning");
        assert!(status.contains("missing clip"), "{status}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn entity_audio_commands_start_and_stop_an_audio_source() {
        let root = temp_root("script-sounds-entity");
        let source = root.join("assets/audio/beep.ogg");
        std::fs::write(&source, OGG_BEEP).unwrap();
        let cooked = asset::prepare_audio(&source).unwrap();
        std::fs::write(
            root.join("scripts/audio.luau"),
            r#"
local M = {}
function M.update(world, self, dt, me)
    if world.tick == 0 then me:play_audio() end
    if world.tick == 1 then me:stop_audio() end
end
return M
"#,
        )
        .unwrap();
        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                AudioSource {
                    clip: Some(cooked.id),
                    spatial: false,
                    ..AudioSource::default()
                },
            )
            .unwrap();
        scene
            .insert(
                entity,
                scene::Script {
                    module: "audio.luau".to_string(),
                },
            )
            .unwrap();
        scene.update();
        let mut game = game::Game::new(&game::GameSettings::default()).unwrap();
        game.set_script_root(&root.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        let mut runtime = loaded_runtime(&source, &cooked);
        let jobs = jobs();
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            game::Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let commands = game.take_audio_commands();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            1.0 / 64.0,
            &commands,
            |target| game.resolve_target(target),
        );
        assert!(
            runtime
                .tracks
                .get(&entity)
                .and_then(|track| track.voice)
                .is_some()
        );
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            game::Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let commands = game.take_audio_commands();
        runtime.sync(
            editor::PlaybackState::Playing,
            &scene,
            None,
            &jobs,
            0,
            1.0 / 64.0,
            &commands,
            |target| game.resolve_target(target),
        );
        let track = runtime.tracks.get(&entity).unwrap();
        assert!(track.voice.is_none());
        assert!(!track.wants);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preview_loads_on_the_ui_bus_and_survives_game_pause_and_stop() {
        let root = temp_root("preview");
        let source = root.join("assets/audio/beep.ogg");
        std::fs::write(&source, OGG_BEEP).unwrap();
        let jobs = jobs();
        let mut runtime = AudioRuntime::offline(&AudioSettings::default());
        assert!(runtime.preview_available());

        runtime.play_preview(&source, 0.5, &jobs, 1);
        assert_eq!(runtime.preview_active_path(), Some(source.as_path()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut loaded = None;
        while std::time::Instant::now() < deadline && loaded.is_none() {
            for item in jobs.poll() {
                if let crate::jobs::Done::AudioPreviewLoaded {
                    token,
                    source,
                    result,
                    ..
                } = item
                {
                    loaded = Some((token, source, result));
                }
            }
            if loaded.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        let (token, path, result) = loaded.expect("preview audio load completes");
        runtime.complete_preview_load(token, &path, result);
        assert!(runtime.preview_active());
        assert_eq!(runtime.preview_active_path(), Some(source.as_path()));

        runtime.set_paused(true);
        runtime.stop_game();
        assert!(
            runtime.preview_active(),
            "game pause and stop must not stop preview voices"
        );
        runtime.stop_preview();
        assert!(!runtime.preview_active());
        assert_eq!(runtime.preview_active_path(), None);

        let silent = AudioRuntime::silent(&AudioSettings::default());
        assert!(!silent.preview_available());
        assert!(silent.preview_unavailable_reason().is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn queue_full_stop_retries_and_finishes_the_voice() {
        let mut runtime = AudioRuntime::offline(&AudioSettings::default());
        let clip = runtime
            .audio_mut()
            .add_clip(Clip::from_samples(1, 48_000, vec![0.5; 48_000], None).unwrap())
            .unwrap();
        let voice = runtime
            .audio_mut()
            .play(clip, VoiceParams::default())
            .unwrap();
        let mut full = false;
        for _ in 0..500 {
            match runtime.audio_mut().set_bus_volume(AudioBus::Master, 0.5) {
                Ok(()) => {}
                Err(audio::Error::QueueFull) => {
                    full = true;
                    break;
                }
                Err(other) => panic!("unexpected error {other}"),
            }
        }
        assert!(full, "command queue never filled");
        runtime.queue_stop_voice(voice);
        assert_eq!(runtime.pending_stops, vec![voice]);
        let mut drain = vec![0.0f32; 4];
        runtime.audio_mut().render_offline(&mut drain).unwrap();
        let scene = Scene::new();
        let jobs = jobs();
        runtime.sync(
            editor::PlaybackState::Stopped,
            &scene,
            None,
            &jobs,
            0,
            0.0,
            &[],
            |_| None,
        );
        assert!(runtime.pending_stops.is_empty());
        let mut fade = vec![0.0f32; 2_400];
        runtime.audio_mut().render_offline(&mut fade).unwrap();
        runtime.audio_mut().pump();
        runtime.handle_events();
        assert!(matches!(
            runtime.audio_mut().set_volume(voice, 0.5),
            Err(audio::Error::StaleVoice)
        ));
    }

    #[test]
    fn stale_or_stopped_preview_loads_are_ignored() {
        let root = temp_root("preview-stale");
        let source = root.join("assets/audio/beep.ogg");
        std::fs::write(&source, OGG_BEEP).unwrap();
        let jobs = jobs();
        let loaded = load_audio_preview(&source).expect("beep loads");
        let mut runtime = AudioRuntime::offline(&AudioSettings::default());
        runtime.play_preview(&source, 0.5, &jobs, 1);
        let token = runtime.preview.token;
        runtime.stop_preview();
        runtime.complete_preview_load(token, &source, Ok(loaded));
        assert!(!runtime.preview_active());
        assert_eq!(runtime.preview_active_path(), None);

        let cooked = asset::prepare_audio(&source).unwrap();
        let mut runtime = AudioRuntime::offline(&AudioSettings::default());
        runtime.register_source(cooked.id, source.clone());
        assert!(
            runtime
                .files()
                .iter()
                .any(|(id, path)| *id == cooked.id && *path == source)
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

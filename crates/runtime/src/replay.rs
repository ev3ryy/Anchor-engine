//! Versioned deterministic replay format and shared driver.
//!
//! The old host and the launcher both load the same replay file, apply identical frame deltas and
//! input order, and sample the shared diagnostics hashes through [`crate::diagnostics`]. A replay
//! deliberately does not read wall clocks or platform input while driving frames.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Runtime, diagnostics};

/// Version of the replay file schema parsed by this build.
pub const REPLAY_FORMAT_VERSION: u32 = 1;

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayMode {
    Host,
    FixedTick,
    Provider,
}

impl ReplayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::FixedTick => "fixed_tick",
            Self::Provider => "provider",
        }
    }
}

/// One full platform input payload, in the same numbering as `runtime::InputEvent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayInputEvent {
    pub kind: u32,
    pub device: u32,
    pub code: u32,
    pub a: i32,
    pub b: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReplayCapture {
    pub keyboard: bool,
    pub pointer: bool,
}

/// One frame of the recorded trace: exact delta and ordered input events.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReplayFrame {
    pub dt_ns: u64,
    pub focus: Option<bool>,
    pub dropped: u64,
    pub input: Vec<ReplayInputEvent>,
    pub capture: ReplayCapture,
}

/// A gameplay event stamped with the tick that consumes it. The schema is versioned now; project
/// delivery is added with the project-linked runtime acceptance fixture.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayTickEvent {
    pub tick: u64,
    pub kind: String,
    pub payload: Vec<u8>,
}

/// A scheduled asset/job completion with a frame index and deterministic payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayAssetCompletion {
    pub frame: u64,
    pub kind: String,
    pub status: i32,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReplayStop {
    pub frames: Option<u64>,
    pub ticks: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayFile {
    pub format_version: u32,
    pub project: String,
    pub content_revision: String,
    pub seed: u64,
    pub mode: ReplayMode,
    pub stop: ReplayStop,
    pub frames: Vec<ReplayFrame>,
    /// Whether hash reports are computed and emitted for this replay. Benchmark replays disable
    /// diagnostics so hash work does not pollute frame timing; acceptance replays leave it on.
    #[serde(default = "default_true")]
    pub diagnostics: bool,
    #[serde(default)]
    pub tick_events: Vec<ReplayTickEvent>,
    #[serde(default)]
    pub asset_completions: Vec<ReplayAssetCompletion>,
}

/// FNV-1a 64 fingerprint of all regular files under the project root (excluding `target`, `.git`
/// and `exclude`), with forward-slash relative paths. The replay tooling mirrors this exact
/// encoding; a mismatch rejects the replay before any frame runs.
pub fn project_fingerprint(root: &Path, exclude: Option<&Path>) -> Result<String, String> {
    let excluded = exclude.and_then(|path| fs::canonicalize(path).ok());
    let mut files = Vec::new();
    collect_files(root, root, excluded.as_deref(), &mut files)?;
    files.sort_by(|left, right| left.0.cmp(&right.0));
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    absorb_u64(&mut hash, files.len() as u64);
    for (relative, path) in files {
        let bytes = relative.as_bytes();
        absorb_u64(&mut hash, bytes.len() as u64);
        absorb_bytes(&mut hash, bytes);
        let contents = fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        absorb_u64(&mut hash, contents.len() as u64);
        absorb_bytes(&mut hash, &contents);
    }
    Ok(format!("{hash:016x}"))
}

fn collect_files(
    root: &Path,
    directory: &Path,
    excluded: Option<&Path>,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let entries = fs::read_dir(directory).map_err(|err| format!("{}: {err}", directory.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|err| err.to_string())?;
        if file_type.is_dir() {
            let name = entry.file_name();
            if name == "target" || name == ".git" {
                continue;
            }
            collect_files(root, &path, excluded, out)?;
        } else if file_type.is_file() {
            if let Some(excluded) = excluded {
                let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if canonical == excluded {
                    continue;
                }
            }
            let relative = path
                .strip_prefix(root)
                .map_err(|err| err.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            out.push((relative, path));
        }
    }
    Ok(())
}

fn absorb_bytes(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x100_0000_01b3);
    }
}

fn absorb_u64(hash: &mut u64, value: u64) {
    absorb_bytes(hash, &value.to_le_bytes());
}

/// Result of one replay frame, shared by the old host and launcher output.
#[derive(Clone, Debug)]
pub struct ReplayFrameOutput {
    pub tick_reports: Vec<diagnostics::HashReport>,
    pub frame_report: Option<diagnostics::HashReport>,
    pub messages: Vec<String>,
    pub done: bool,
}

impl ReplayFrameOutput {
    pub fn emit(&self) {
        for report in &self.tick_reports {
            println!("{}", report.line());
        }
        if let Some(report) = &self.frame_report {
            println!("{}", report.line());
        }
        for message in &self.messages {
            eprintln!("runtime: {message}");
        }
    }
}

/// Loaded replay bound to one runtime session.
#[derive(Debug)]
pub struct ReplaySession {
    file: ReplayFile,
    project_path: PathBuf,
    frame_index: u64,
    ticks_run: u64,
    done: bool,
    prepared: bool,
}

impl ReplaySession {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
        let file: ReplayFile = ron::from_str(&text).map_err(|err| format!("parse replay: {err}"))?;
        if file.format_version != REPLAY_FORMAT_VERSION {
            return Err(format!(
                "unsupported replay format version {} (expected {})",
                file.format_version, REPLAY_FORMAT_VERSION
            ));
        }
        let frames_stop = file.stop.frames.is_some();
        let ticks_stop = file.stop.ticks.is_some();
        if frames_stop == ticks_stop {
            return Err("replay stop must set exactly one of frames or ticks".to_string());
        }
        if file.stop.frames == Some(0) || file.stop.ticks == Some(0) {
            return Err("replay stop count must be positive".to_string());
        }
        if file.content_revision.is_empty() {
            return Err("replay content_revision is empty".to_string());
        }
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let raw_project = PathBuf::from(&file.project);
        let mut project_path = if raw_project.is_absolute() {
            raw_project
        } else {
            parent.join(raw_project)
        };
        if project_path.is_dir() {
            project_path = project_path.join("project.ron");
        }
        if !project_path.is_file() {
            return Err(format!("replay project '{}' does not exist", project_path.display()));
        }
        let root = project_path.parent().unwrap_or_else(|| Path::new("."));
        let actual = project_fingerprint(root, Some(path))?;
        if actual != file.content_revision {
            return Err(format!(
                "replay content revision mismatch: file {}, project {actual}",
                file.content_revision
            ));
        }
        Ok(Self {
            file,
            project_path,
            frame_index: 0,
            ticks_run: 0,
            done: false,
            prepared: false,
        })
    }

    pub fn project_path(&self) -> &Path {
        &self.project_path
    }

    pub fn mode(&self) -> ReplayMode {
        self.file.mode
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn frames_run(&self) -> u64 {
        self.frame_index
    }

    pub fn ticks_run(&self) -> u64 {
        self.ticks_run
    }

    /// Validates the runtime against the replay header, disables hot reload and enters Play.
    pub fn prepare<P: game::Project>(&mut self, runtime: &mut Runtime<P>) -> Result<(), String> {
        if !self.file.tick_events.is_empty() {
            return Err(
                "replay tick_events are not supported by this runtime build (project tick event delivery is not implemented)"
                    .to_string(),
            );
        }
        if !self.file.asset_completions.is_empty() {
            return Err(
                "replay asset_completions are not supported by this runtime build; declare a non-deterministic pressure scenario instead"
                    .to_string(),
            );
        }
        let seed = runtime.game.settings().seed;
        if seed != self.file.seed {
            return Err(format!(
                "replay seed {} does not match project game seed {seed}",
                self.file.seed
            ));
        }
        runtime.game.set_hot_reload(false);
        if runtime.playback.state != crate::PlaybackState::Playing
            && let Some(message) =
                runtime.set_playback(crate::PlaybackState::Playing, game::Capture::default())
        {
            return Err(format!("failed to start scripts: {message}"));
        }
        self.prepared = true;
        Ok(())
    }

    /// Drives one recorded frame: ingests its input, simulates with its exact `dt_ns` and samples
    /// per-tick hashes at tick boundaries plus the frame-boundary hash.
    pub fn run_frame<P: game::Project>(
        &mut self,
        runtime: &mut Runtime<P>,
    ) -> Result<ReplayFrameOutput, String> {
        if !self.prepared {
            return Err("replay session was not prepared".to_string());
        }
        if self.done {
            return Err("replay has already finished".to_string());
        }
        let tick_limit = match self.file.stop.ticks {
            Some(target) => {
                if self.ticks_run >= target {
                    self.done = true;
                    return Err("replay tick target already reached".to_string());
                }
                Some(target - self.ticks_run)
            }
            None => None,
        };
        let frame = self
            .file
            .frames
            .get(self.frame_index as usize)
            .cloned()
            .ok_or_else(|| {
                format!(
                    "replay frames exhausted at frame {} before stop condition",
                    self.frame_index
                )
            })?;
        let events: Vec<crate::InputEvent> = frame
            .input
            .iter()
            .map(|event| crate::InputEvent {
                kind: event.kind,
                device: event.device,
                code: event.code,
                a: event.a,
                b: event.b,
            })
            .collect();
        let _stats = crate::ingest_batch(
            &mut runtime.input,
            &events,
            frame.dropped,
            frame.focus,
        );
        let capture = game::Capture {
            keyboard: frame.capture.keyboard,
            pointer: frame.capture.pointer,
        };
        let diagnostics_enabled = self.file.diagnostics;
        runtime.metrics.begin_frame(frame.dt_ns);
        let mut tick_reports = Vec::new();
        let report = runtime.simulate_frame_limited(frame.dt_ns, capture, tick_limit, |rt, _| {
            if diagnostics_enabled {
                tick_reports.push(diagnostics::tick_state_hash(rt));
            }
        });
        let frame_report = diagnostics_enabled.then(|| diagnostics::frame_state_hash(runtime));
        runtime.end_input_frame();
        runtime.metrics.mark_frame_submitted();
        runtime.metrics.end_frame();
        self.frame_index = self.frame_index.saturating_add(1);
        self.ticks_run = self.ticks_run.saturating_add(u64::from(report.ticks));
        self.done = match self.file.stop {
            ReplayStop {
                frames: Some(frames),
                ..
            } => self.frame_index >= frames,
            ReplayStop {
                ticks: Some(ticks),
                ..
            } => self.ticks_run >= ticks,
            _ => false,
        };
        if let Some(target) = self.file.stop.ticks
            && self.ticks_run > target
        {
            return Err(format!(
                "replay passed exact tick target {target}: ran {}",
                self.ticks_run
            ));
        }
        if !self.done && self.frame_index as usize >= self.file.frames.len() {
            return Err(format!(
                "replay frames exhausted after frame {} before stop condition",
                self.frame_index
            ));
        }
        Ok(ReplayFrameOutput {
            tick_reports,
            frame_report,
            messages: report.messages,
            done: self.done,
        })
    }

    /// Runs every frame until the stop condition; convenient for the old headless host.
    pub fn run_all<P: game::Project>(
        &mut self,
        runtime: &mut Runtime<P>,
    ) -> Result<Vec<ReplayFrameOutput>, String> {
        self.prepare(runtime)?;
        let mut outputs = Vec::new();
        while !self.is_done() {
            outputs.push(self.run_frame(runtime)?);
        }
        Ok(outputs)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "anchor-replay-{name}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("project.ron"), "(version: 1)").unwrap();
        root
    }

    fn replay_text(revision: &str) -> String {
        let project = "project.ron".replace('\\', "/");
        format!(
            r#"(
                format_version: 1,
                project: "{project}",
                content_revision: "{revision}",
                seed: 7,
                mode: host,
                stop: (frames: Some(1)),
                frames: [(dt_ns: 1000, input: [(kind: 1, device: 0, code: 65, a: 1, b: 0)])],
            )"#
        )
    }

    #[test]
    fn fingerprint_tracks_content_and_replay_version_is_strict() {
        let root = temp_root("strict");
        let replay = root.join("replay.ron");
        let revision = project_fingerprint(&root, Some(&replay)).unwrap();
        fs::write(&replay, replay_text(&revision)).unwrap();
        let session = ReplaySession::load(&replay).unwrap();
        assert_eq!(session.mode(), ReplayMode::Host);
        assert_eq!(session.project_path(), root.join("project.ron"));

        let bad_revision = replay_text("0000000000000000");
        fs::write(&replay, bad_revision).unwrap();
        assert!(ReplaySession::load(&replay).unwrap_err().contains("content revision"));

        let v2 = replay_text(&revision).replace("format_version: 1", "format_version: 2");
        fs::write(&replay, v2).unwrap();
        assert!(ReplaySession::load(&replay).unwrap_err().contains("format version 2"));

        let unknown = replay_text(&revision).replace("seed: 7", "seed: 7, bogus: true");
        fs::write(&replay, unknown).unwrap();
        assert!(ReplaySession::load(&replay).is_err());

        fs::write(root.join("project.ron"), "(version: 1, name: \"changed\")").unwrap();
        fs::write(&replay, replay_text(&revision)).unwrap();
        assert!(ReplaySession::load(&replay).unwrap_err().contains("content revision"));
        let _ = fs::remove_dir_all(&root);
    }
}

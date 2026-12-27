//! Structured, opt-in frame metrics shared by the old host and the launcher runtime.
//!
//! All timings use `std::time::Instant` (monotonic). Definitions:
//! - `frame_ms`: monotonic wall time from host frame begin to host frame end, including GPU fence
//!   waits and parallel-prep coordination inside that frame.
//! - `wait_ms`: monotonic gap between the previous frame end and this frame begin (idle/scheduling
//!   time outside the frame work).
//! - `cpu_ms`: sum of explicitly measured engine phases in this frame (runtime simulation,
//!   input/editor conversion, frame extract/pack, render work after the explicit fence wait, and
//!   other measured host work). It is never `frame_ms - wait_ms` and never subtracts scheduling.
//! - `gpu_ms`: the renderer's Vulkan timestamp result for the last submitted frame, when valid.
//! - `render_wait_ms`: explicit wait for the previous frame's GPU fence inside the renderer.
//! - `prep_wait_ms`: time spent inside the `launcher.jobs` run_chunks call for frame prep.
//!
//! Reports are written only when `--metrics <path>` (or the old host environment hook) is enabled;
//! per-frame data is never printed to stdout. Lifecycle markers are single `runtime lifecycle ...`
//! lines emitted only while metrics are enabled.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const METRICS_FORMAT_VERSION: u32 = 1;
pub const CLOCK_NAME: &str = "std::time::Instant (monotonic)";

#[derive(Clone, Copy, Debug)]
pub enum Phase {
    Scene,
    ProjectUpdate,
    Scripts,
    PhysicsSync,
    PhysicsTick,
    PhysicsWriteback,
    PostPhysics,
    Assets,
    Input,
    Editor,
    Extract,
    Prep,
    RenderService,
    RenderCpu,
    RenderWait,
    HostOther,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PhaseMetrics {
    pub scene_ms: f64,
    pub project_update_ms: f64,
    pub scripts_ms: f64,
    pub physics_sync_ms: f64,
    pub physics_tick_ms: f64,
    pub physics_writeback_ms: f64,
    pub post_physics_ms: f64,
    pub assets_ms: f64,
    pub input_ms: f64,
    pub editor_ms: f64,
    pub extract_ms: f64,
    pub prep_ms: f64,
    pub render_service_ms: f64,
    pub render_cpu_ms: f64,
    pub render_wait_ms: f64,
    pub host_other_ms: f64,
}

impl PhaseMetrics {
    /// Sum of explicitly measured work phases. `render_service_ms` and `prep_ms` (parallel prep
    /// wall coordination, which can include waiting for workers) are reported separately; render
    /// fence wait is excluded and jobs wait is in `jobs.prep_wait_ms`.
    pub fn cpu_ms(&self) -> f64 {
        self.scene_ms
            + self.project_update_ms
            + self.scripts_ms
            + self.physics_sync_ms
            + self.physics_tick_ms
            + self.physics_writeback_ms
            + self.post_physics_ms
            + self.assets_ms
            + self.input_ms
            + self.editor_ms
            + self.extract_ms
            + self.render_cpu_ms
            + self.host_other_ms
    }

    fn slot(&mut self, phase: Phase) -> &mut f64 {
        match phase {
            Phase::Scene => &mut self.scene_ms,
            Phase::ProjectUpdate => &mut self.project_update_ms,
            Phase::Scripts => &mut self.scripts_ms,
            Phase::PhysicsSync => &mut self.physics_sync_ms,
            Phase::PhysicsTick => &mut self.physics_tick_ms,
            Phase::PhysicsWriteback => &mut self.physics_writeback_ms,
            Phase::PostPhysics => &mut self.post_physics_ms,
            Phase::Assets => &mut self.assets_ms,
            Phase::Input => &mut self.input_ms,
            Phase::Editor => &mut self.editor_ms,
            Phase::Extract => &mut self.extract_ms,
            Phase::Prep => &mut self.prep_ms,
            Phase::RenderService => &mut self.render_service_ms,
            Phase::RenderCpu => &mut self.render_cpu_ms,
            Phase::RenderWait => &mut self.render_wait_ms,
            Phase::HostOther => &mut self.host_other_ms,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderCounters {
    pub draws: u32,
    pub batches: u32,
    pub streaming: bool,
    pub textures: u32,
    pub meshes: u32,
    pub materials: u32,
    pub queued_completions: u32,
    pub prep_mode: String,
    pub prep_jobs: bool,
    pub prep_serial: bool,
    pub prep_fallback: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct JobMetrics {
    pub prep_wait_ms: f64,
    pub used_jobs: bool,
    pub fallback_serial: bool,
    pub asset_queue_full_events: u64,
    pub asset_unavailable_events: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FrameMetrics {
    pub frame: u64,
    pub dt_ns: u64,
    pub frame_ms: f64,
    pub wait_ms: f64,
    pub cpu_ms: f64,
    pub gpu_ms: Option<f64>,
    pub ticks: u32,
    pub phases: PhaseMetrics,
    pub jobs: JobMetrics,
    pub render: RenderCounters,
    pub asset_ready_total: u64,
    pub asset_failed_total: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LifecycleMetrics {
    pub entry_initialized_ms: Option<f64>,
    pub first_frame_submitted_ms: Option<f64>,
    pub first_frame_presented_ms: Option<f64>,
    pub warmup_complete_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MetricsReport {
    pub format_version: u32,
    pub clock: String,
    pub warmup_frames: u64,
    pub frame_count: u64,
    pub total_ticks: u64,
    pub lifecycle: LifecycleMetrics,
    pub frames: Vec<FrameMetrics>,
}

#[derive(Default)]
struct FrameBuilder {
    frame: u64,
    dt_ns: u64,
    wait_ms: f64,
    gpu_ms: Option<f64>,
    ticks: u32,
    phases: PhaseMetrics,
    jobs: JobMetrics,
    render: RenderCounters,
    asset_ready_total: u64,
    asset_failed_total: u64,
}

pub struct Metrics {
    enabled: bool,
    started: Instant,
    warmup_frames: u64,
    frame_start: Option<Instant>,
    last_frame_end: Option<Instant>,
    current: Option<FrameBuilder>,
    frames: Vec<FrameMetrics>,
    lifecycle: LifecycleMetrics,
    submitted_emitted: bool,
    presented_emitted: bool,
    entry_emitted: bool,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics {
    pub fn new() -> Self {
        Self {
            enabled: false,
            started: Instant::now(),
            warmup_frames: 0,
            frame_start: None,
            last_frame_end: None,
            current: None,
            frames: Vec::new(),
            lifecycle: LifecycleMetrics::default(),
            submitted_emitted: false,
            presented_emitted: false,
            entry_emitted: false,
        }
    }

    pub fn enable(&mut self, warmup_frames: u64) {
        self.enabled = true;
        self.started = Instant::now();
        self.warmup_frames = warmup_frames;
        self.frames.clear();
        self.lifecycle = LifecycleMetrics::default();
        self.frame_start = None;
        self.last_frame_end = None;
        self.current = None;
        self.submitted_emitted = false;
        self.presented_emitted = false;
        self.entry_emitted = false;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn begin_frame(&mut self, dt_ns: u64) {
        if !self.enabled {
            return;
        }
        let now = Instant::now();
        let wait_ms = self
            .last_frame_end
            .map(|previous| now.saturating_duration_since(previous).as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        self.frame_start = Some(now);
        self.current = Some(FrameBuilder {
            frame: self.frames.len() as u64 + 1,
            dt_ns,
            wait_ms,
            ..FrameBuilder::default()
        });
    }

    pub fn add_phase(&mut self, phase: Phase, duration: Duration) {
        if let Some(current) = self.current.as_mut() {
            *current.phases.slot(phase) += duration.as_secs_f64() * 1000.0;
        }
    }

    pub fn set_ticks(&mut self, ticks: u32) {
        if let Some(current) = self.current.as_mut() {
            current.ticks = ticks;
        }
    }

    pub fn set_gpu_ms(&mut self, gpu_ms: Option<f64>) {
        if let Some(current) = self.current.as_mut() {
            current.gpu_ms = gpu_ms;
        }
    }

    pub fn note_prep(&mut self, jobs_used: bool, fallback_serial: bool, wait: Duration, mode: &str) {
        if let Some(current) = self.current.as_mut() {
            current.jobs.used_jobs = jobs_used;
            current.jobs.fallback_serial = fallback_serial;
            current.jobs.prep_wait_ms = wait.as_secs_f64() * 1000.0;
            current.render.prep_mode = mode.to_string();
            current.render.prep_jobs = jobs_used;
            current.render.prep_serial = !jobs_used;
            current.render.prep_fallback = fallback_serial;
        }
    }

    pub fn set_render(&mut self, counters: RenderCounters) {
        if let Some(current) = self.current.as_mut() {
            let prep_mode = std::mem::take(&mut current.render.prep_mode);
            let prep_jobs = current.render.prep_jobs;
            let prep_serial = current.render.prep_serial;
            let prep_fallback = current.render.prep_fallback;
            current.render = RenderCounters {
                prep_mode,
                prep_jobs,
                prep_serial,
                prep_fallback,
                ..counters
            };
        }
    }

    pub fn set_render_counts(
        &mut self,
        draws: u32,
        batches: u32,
        streaming: bool,
        textures: u32,
        meshes: u32,
        materials: u32,
        queued_completions: u32,
    ) {
        if let Some(current) = self.current.as_mut() {
            current.render.draws = draws;
            current.render.batches = batches;
            current.render.streaming = streaming;
            current.render.textures = textures;
            current.render.meshes = meshes;
            current.render.materials = materials;
            current.render.queued_completions = queued_completions;
        }
    }

    pub fn note_asset_queue_full(&mut self) {
        if let Some(current) = self.current.as_mut() {
            current.jobs.asset_queue_full_events =
                current.jobs.asset_queue_full_events.saturating_add(1);
        }
    }

    pub fn note_asset_unavailable(&mut self) {
        if let Some(current) = self.current.as_mut() {
            current.jobs.asset_unavailable_events =
                current.jobs.asset_unavailable_events.saturating_add(1);
        }
    }

    pub fn set_asset_totals(&mut self, ready: u64, failed: u64) {
        if let Some(current) = self.current.as_mut() {
            current.asset_ready_total = ready;
            current.asset_failed_total = failed;
        }
    }

    pub fn mark_entry_initialized(&mut self) {
        if !self.enabled || self.entry_emitted {
            return;
        }
        self.entry_emitted = true;
        let elapsed = self.started.elapsed().as_secs_f64() * 1000.0;
        self.lifecycle.entry_initialized_ms = Some(elapsed);
        emit_lifecycle("entry_initialized", elapsed);
    }

    pub fn mark_frame_submitted(&mut self) {
        if !self.enabled || self.submitted_emitted {
            return;
        }
        self.submitted_emitted = true;
        let elapsed = self.started.elapsed().as_secs_f64() * 1000.0;
        self.lifecycle.first_frame_submitted_ms = Some(elapsed);
        emit_lifecycle("first_frame_submitted", elapsed);
    }

    pub fn mark_frame_presented(&mut self) {
        if !self.enabled || self.presented_emitted {
            return;
        }
        self.presented_emitted = true;
        let elapsed = self.started.elapsed().as_secs_f64() * 1000.0;
        self.lifecycle.first_frame_presented_ms = Some(elapsed);
        emit_lifecycle("first_frame_presented", elapsed);
    }

    pub fn end_frame(&mut self) {
        if !self.enabled {
            return;
        }
        let Some(start) = self.frame_start.take() else {
            self.current = None;
            return;
        };
        let Some(current) = self.current.take() else {
            return;
        };
        let frame_ms = start.elapsed().as_secs_f64() * 1000.0;
        let sample = FrameMetrics {
            frame: current.frame,
            dt_ns: current.dt_ns,
            frame_ms,
            wait_ms: current.wait_ms,
            cpu_ms: current.phases.cpu_ms(),
            gpu_ms: current.gpu_ms,
            ticks: current.ticks,
            phases: current.phases,
            jobs: current.jobs,
            render: current.render,
            asset_ready_total: current.asset_ready_total,
            asset_failed_total: current.asset_failed_total,
        };
        self.frames.push(sample);
        self.last_frame_end = Some(Instant::now());
        if self.warmup_frames > 0
            && self.frames.len() as u64 == self.warmup_frames
            && self.lifecycle.warmup_complete_ms.is_none()
        {
            let elapsed = self.started.elapsed().as_secs_f64() * 1000.0;
            self.lifecycle.warmup_complete_ms = Some(elapsed);
            emit_lifecycle("warmup_complete", elapsed);
        }
    }

    pub fn report(&self) -> MetricsReport {
        MetricsReport {
            format_version: METRICS_FORMAT_VERSION,
            clock: CLOCK_NAME.to_string(),
            warmup_frames: self.warmup_frames,
            frame_count: self.frames.len() as u64,
            total_ticks: self.frames.iter().map(|frame| u64::from(frame.ticks)).sum(),
            lifecycle: self.lifecycle.clone(),
            frames: self.frames.clone(),
        }
    }

    pub fn write_json(&self, path: &Path) -> Result<(), String> {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        let text = serde_json::to_string_pretty(&self.report())
            .map_err(|err| err.to_string())?;
        fs::write(path, text).map_err(|err| err.to_string())
    }
}

fn emit_lifecycle(event: &str, elapsed_ms: f64) {
    println!(
        "runtime lifecycle {{\"event\":\"{event}\",\"elapsed_ms\":{elapsed_ms:.3}}}"
    );
}

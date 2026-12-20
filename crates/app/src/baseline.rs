use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

const REPORT_ENV: &str = "ANCHOR_BASELINE_REPORT";
const FRAMES_ENV: &str = "ANCHOR_BASELINE_FRAMES";
const WARMUP_ENV: &str = "ANCHOR_BASELINE_WARMUP";
const DEFAULT_FRAMES: u32 = 300;
const DEFAULT_WARMUP: u32 = 30;

struct Frame {
    frame_ms: f32,
    cpu_ms: f32,
    gpu_ms: Option<f32>,
    ticks: u32,
    allocs: u64,
    reallocs: u64,
    deallocs: u64,
}

/// Optional old-launch probe for `tools/baseline`: env-driven, no overhead unless a report path is
/// set. Drives redraw for a fixed number of frames, then writes JSON plus a per-frame CSV and asks
/// the event loop to exit.
pub(crate) struct Recorder {
    report: PathBuf,
    warmup: u32,
    frames: u32,
    seen: u32,
    started: Instant,
    startup_ms: Option<f64>,
    recorded: Vec<Frame>,
    previous_allocations: profile::AllocationStats,
    finished: bool,
}

impl Recorder {
    pub(crate) fn from_env(started: Instant) -> Option<Self> {
        let report = std::env::var_os(REPORT_ENV).map(PathBuf::from)?;
        let frames = env_u32(FRAMES_ENV, DEFAULT_FRAMES);
        let warmup = env_u32(WARMUP_ENV, DEFAULT_WARMUP);
        Some(Self {
            report,
            warmup,
            frames,
            seen: 0,
            started,
            startup_ms: None,
            recorded: Vec::with_capacity(frames as usize),
            previous_allocations: profile::allocation_stats(),
            finished: false,
        })
    }

    pub(crate) fn on_frame(
        &mut self,
        frame_ms: f32,
        wait_ms: f32,
        gpu_ms: Option<f32>,
        ticks: u32,
    ) -> bool {
        if self.seen == 0 {
            self.startup_ms = Some(self.started.elapsed().as_secs_f64() * 1000.0);
        }
        let index = self.seen;
        self.seen = self.seen.saturating_add(1);
        let allocations = profile::allocation_stats();
        let allocs = allocations
            .allocs
            .wrapping_sub(self.previous_allocations.allocs);
        let reallocs = allocations
            .reallocs
            .wrapping_sub(self.previous_allocations.reallocs);
        let deallocs = allocations
            .deallocs
            .wrapping_sub(self.previous_allocations.deallocs);
        self.previous_allocations = allocations;
        let end = self.warmup.saturating_add(self.frames);
        if index >= self.warmup && index < end {
            self.recorded.push(Frame {
                frame_ms,
                cpu_ms: (frame_ms - wait_ms).max(0.0),
                gpu_ms,
                ticks,
                allocs,
                reallocs,
                deallocs,
            });
        }
        if self.seen >= end {
            self.write();
            self.finished = true;
        }
        self.finished
    }

    fn write(&self) {
        let parent = self.report.parent().unwrap_or_else(|| Path::new("."));
        if let Err(err) = fs::create_dir_all(parent) {
            eprintln!("baseline report: {err}");
            return;
        }
        let text = self.json();
        if let Err(err) = fs::write(&self.report, text) {
            eprintln!("baseline report: {err}");
            return;
        }
        let csv_path = csv_path(&self.report);
        if let Err(err) = fs::write(csv_path, self.csv()) {
            eprintln!("baseline report: {err}");
        }
    }

    fn json(&self) -> String {
        let mut frame: Vec<f32> = self.recorded.iter().map(|frame| frame.frame_ms).collect();
        let mut cpu: Vec<f32> = self.recorded.iter().map(|frame| frame.cpu_ms).collect();
        let mut gpu: Vec<f32> = self
            .recorded
            .iter()
            .filter_map(|frame| frame.gpu_ms)
            .collect();
        let mut events: Vec<u32> = self
            .recorded
            .iter()
            .map(|frame| (frame.allocs + frame.reallocs).min(u64::from(u32::MAX)) as u32)
            .collect();
        let ticks: u64 = self
            .recorded
            .iter()
            .map(|frame| u64::from(frame.ticks))
            .sum();
        let tick_frames = self.recorded.iter().filter(|frame| frame.ticks > 0).count();
        let total_allocs: u64 = self.recorded.iter().map(|frame| frame.allocs).sum();
        let total_reallocs: u64 = self.recorded.iter().map(|frame| frame.reallocs).sum();
        let total_deallocs: u64 = self.recorded.iter().map(|frame| frame.deallocs).sum();
        let startup = self.startup_ms.unwrap_or(0.0);
        format!(
            "{{\n  \"warmup\": {},\n  \"frames\": {},\n  \"startup_ms\": {startup:.3},\n  \"frame_ms\": {},\n  \"cpu_ms\": {},\n  \"gpu_ms\": {},\n  \"allocation_events_per_frame\": {},\n  \"total_allocs\": {total_allocs},\n  \"total_reallocs\": {total_reallocs},\n  \"total_deallocs\": {total_deallocs},\n  \"ticks\": {ticks},\n  \"tick_frames\": {tick_frames}\n}}\n",
            self.warmup,
            self.recorded.len(),
            summary(&mut frame),
            summary(&mut cpu),
            summary(&mut gpu),
            count_summary(&mut events),
        )
    }

    fn csv(&self) -> String {
        let mut out = String::from("frame,frame_ms,cpu_ms,gpu_ms,ticks,allocs,reallocs,deallocs\n");
        for (index, frame) in self.recorded.iter().enumerate() {
            let gpu = frame
                .gpu_ms
                .map(|value| format!("{value:.4}"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "{index},{:.4},{:.4},{gpu},{},{},{},{}",
                frame.frame_ms,
                frame.cpu_ms,
                frame.ticks,
                frame.allocs,
                frame.reallocs,
                frame.deallocs
            );
        }
        out
    }
}

fn csv_path(report: &Path) -> PathBuf {
    let mut name = report.as_os_str().to_os_string();
    name.push(".frames.csv");
    PathBuf::from(name)
}

fn env_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

fn summary(values: &mut Vec<f32>) -> String {
    let count = values.len();
    if count == 0 {
        return "{\"n\": 0}".to_string();
    }
    values.sort_by(|a, b| a.total_cmp(b));
    format!(
        "{{\"n\": {count}, \"p50_ms\": {:.3}, \"p95_ms\": {:.3}, \"p99_ms\": {:.3}, \"max_ms\": {:.3}}}",
        percentile(values, 0.50),
        percentile(values, 0.95),
        percentile(values, 0.99),
        values[count - 1],
    )
}

fn percentile(sorted: &[f32], fraction: f64) -> f64 {
    let rank = (sorted.len().saturating_sub(1) as f64) * fraction;
    let low = rank.floor() as usize;
    let high = rank.ceil() as usize;
    let weight = rank - low as f64;
    let low_value = sorted.get(low).copied().unwrap_or(0.0) as f64;
    let high_value = sorted.get(high).copied().unwrap_or(0.0) as f64;
    low_value * (1.0 - weight) + high_value * weight
}

fn count_summary(values: &mut [u32]) -> String {
    let count = values.len();
    if count == 0 {
        return "{\"n\": 0}".to_string();
    }
    values.sort_unstable();
    let pick = |fraction: f64| -> u32 {
        let rank = (count.saturating_sub(1) as f64 * fraction).round() as usize;
        values.get(rank).copied().unwrap_or(0)
    };
    let max = values.get(count - 1).copied().unwrap_or(0);
    format!(
        "{{\"n\": {count}, \"p50\": {}, \"p95\": {}, \"p99\": {}, \"max\": {max}}}",
        pick(0.50),
        pick(0.95),
        pick(0.99),
    )
}

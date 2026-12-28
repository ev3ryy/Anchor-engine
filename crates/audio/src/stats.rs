use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AudioStats {
    pub dropped_commands: u64,
    pub dropped_events: u64,
    pub active_voices: u32,
    pub active_streams: u32,
    pub last_mix_ms: f32,
    pub max_mix_ms: f32,
}

pub(crate) struct Metrics {
    dropped_commands: AtomicU64,
    dropped_events: AtomicU64,
    active_voices: AtomicU32,
    active_streams: AtomicU32,
    last_mix_ns: AtomicU64,
    max_mix_ns: AtomicU64,
}

impl Metrics {
    pub(crate) fn new() -> Self {
        Self {
            dropped_commands: AtomicU64::new(0),
            dropped_events: AtomicU64::new(0),
            active_voices: AtomicU32::new(0),
            active_streams: AtomicU32::new(0),
            last_mix_ns: AtomicU64::new(0),
            max_mix_ns: AtomicU64::new(0),
        }
    }

    pub(crate) fn drop_command(&self) {
        self.dropped_commands.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn drop_event(&self) {
        self.dropped_events.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn set_counts(&self, voices: u32, streams: u32) {
        self.active_voices.store(voices, Ordering::Relaxed);
        self.active_streams.store(streams, Ordering::Relaxed);
    }

    pub(crate) fn record_mix(&self, elapsed: Duration) {
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        self.last_mix_ns.store(nanos, Ordering::Relaxed);
        self.max_mix_ns.fetch_max(nanos, Ordering::Relaxed);
    }

    pub(crate) fn snapshot(&self) -> AudioStats {
        let millis = |nanos: u64| nanos as f64 / 1_000_000.0;
        AudioStats {
            dropped_commands: self.dropped_commands.load(Ordering::Relaxed),
            dropped_events: self.dropped_events.load(Ordering::Relaxed),
            active_voices: self.active_voices.load(Ordering::Relaxed),
            active_streams: self.active_streams.load(Ordering::Relaxed),
            last_mix_ms: millis(self.last_mix_ns.load(Ordering::Relaxed)) as f32,
            max_mix_ms: millis(self.max_mix_ns.load(Ordering::Relaxed)) as f32,
        }
    }
}

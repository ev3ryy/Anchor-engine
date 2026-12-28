use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioStats {
    pub dropped_commands: u64,
    pub dropped_events: u64,
}

pub(crate) struct Metrics {
    dropped_commands: AtomicU64,
    dropped_events: AtomicU64,
}

impl Metrics {
    pub(crate) fn new() -> Self {
        Self {
            dropped_commands: AtomicU64::new(0),
            dropped_events: AtomicU64::new(0),
        }
    }

    pub(crate) fn drop_command(&self) {
        self.dropped_commands.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn drop_event(&self) {
        self.dropped_events.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn snapshot(&self) -> AudioStats {
        AudioStats {
            dropped_commands: self.dropped_commands.load(Ordering::Relaxed),
            dropped_events: self.dropped_events.load(Ordering::Relaxed),
        }
    }
}

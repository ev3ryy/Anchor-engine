use std::sync::Arc;

use crate::AudioConfig;
use crate::mixer::Mixer;
use crate::stats::Metrics;
use crate::transport::{AudioThread, ThreadEnds, VoiceShared};

pub(crate) struct Offline {
    thread: AudioThread,
}

impl Offline {
    pub(crate) fn new(
        config: &AudioConfig,
        shared: Arc<VoiceShared>,
        ends: ThreadEnds,
        metrics: Arc<Metrics>,
    ) -> Self {
        let mixer = Mixer::new(config, shared);
        let thread = AudioThread::new(mixer, ends, metrics);
        Self { thread }
    }

    pub(crate) fn latency_frames(&self) -> usize {
        self.thread.latency_frames()
    }

    pub(crate) fn render(&mut self, out: &mut [f32]) {
        self.thread.render_interleaved(out);
    }
}

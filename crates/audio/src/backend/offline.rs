use std::sync::Arc;
use std::time::Duration;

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
        mut ends: ThreadEnds,
        metrics: Arc<Metrics>,
    ) -> Self {
        let streams = std::mem::take(&mut ends.streams);
        let mixer = Mixer::new(config, shared, streams);
        let thread = AudioThread::new(mixer, ends, metrics);
        Self { thread }
    }

    pub(crate) fn latency_frames(&self) -> usize {
        self.thread.latency_frames()
    }

    pub(crate) fn render(&mut self, out: &mut [f32]) {
        self.thread.prepare_block();
        let mut chunks = out.chunks_exact_mut(2);
        let mut spins = 0u32;
        for frame in &mut chunks {
            while self.thread.stream_wait_needed() {
                if spins < 8 {
                    std::thread::yield_now();
                    spins += 1;
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            let (left, right) = self.thread.next_frame();
            frame[0] = left;
            frame[1] = right;
        }
        for sample in chunks.into_remainder() {
            *sample = 0.0;
        }
        self.thread.finish_block();
    }
}

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::AudioConfig;
use crate::command::{ClipUpload, Command, Event, RetiredClip};
use crate::mixer::Mixer;
use crate::stats::Metrics;

pub(crate) struct VoiceShared {
    positions: Box<[AtomicU64]>,
    levels: Box<[AtomicU32]>,
}

impl VoiceShared {
    pub(crate) fn new(max_voices: usize) -> Self {
        let positions = (0..max_voices)
            .map(|_| AtomicU64::new(0))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let levels = (0..max_voices)
            .map(|_| AtomicU32::new(0))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self { positions, levels }
    }

    pub(crate) fn write(&self, slot: usize, cursor: u64, level: f32) {
        if let (Some(position), Some(level_slot)) =
            (self.positions.get(slot), self.levels.get(slot))
        {
            position.store(cursor, Ordering::Release);
            let level = if level.is_finite() { level } else { 0.0 };
            level_slot.store(level.to_bits(), Ordering::Release);
        }
    }

    #[cfg(any(feature = "device", test))]
    pub(crate) fn position(&self, slot: usize) -> u64 {
        self.positions
            .get(slot)
            .map(|slot| slot.load(Ordering::Acquire))
            .unwrap_or(0)
    }

    pub(crate) fn level(&self, slot: usize) -> f32 {
        self.levels
            .get(slot)
            .map(|slot| f32::from_bits(slot.load(Ordering::Acquire)))
            .filter(|level| level.is_finite())
            .unwrap_or(0.0)
    }
}

pub(crate) struct Endpoints {
    pub commands: Producer<Command>,
    pub events: Consumer<Event>,
    pub uploads: Producer<ClipUpload>,
    pub retired: Consumer<RetiredClip>,
}

pub(crate) struct ThreadEnds {
    pub commands: Consumer<Command>,
    pub events: Producer<Event>,
    pub uploads: Consumer<ClipUpload>,
    pub retired: Producer<RetiredClip>,
}

pub(crate) fn split_queues(config: &AudioConfig) -> (Endpoints, ThreadEnds) {
    let command_capacity = config.max_voices.saturating_add(64).max(64);
    let upload_capacity = config.max_clips.saturating_add(64).max(64);
    let event_capacity = config
        .max_voices
        .saturating_add(64)
        .saturating_mul(2)
        .saturating_add(64)
        .max(64);
    let retired_capacity = config.max_clips.saturating_add(64).max(64);
    let (command_producer, command_consumer) = RingBuffer::new(command_capacity);
    let (upload_producer, upload_consumer) = RingBuffer::new(upload_capacity);
    let (event_producer, event_consumer) = RingBuffer::new(event_capacity);
    let (retired_producer, retired_consumer) = RingBuffer::new(retired_capacity);
    (
        Endpoints {
            commands: command_producer,
            events: event_consumer,
            uploads: upload_producer,
            retired: retired_consumer,
        },
        ThreadEnds {
            commands: command_consumer,
            events: event_producer,
            uploads: upload_consumer,
            retired: retired_producer,
        },
    )
}

pub(crate) struct EventBus {
    producer: Producer<Event>,
    metrics: Arc<Metrics>,
}

impl EventBus {
    pub(crate) fn new(producer: Producer<Event>, metrics: Arc<Metrics>) -> Self {
        Self { producer, metrics }
    }

    pub(crate) fn send(&mut self, event: Event) {
        if self.producer.push(event).is_err() {
            self.metrics.drop_event();
        }
    }
}

pub(crate) struct AudioThread {
    mixer: Mixer,
    commands: Consumer<Command>,
    uploads: Consumer<ClipUpload>,
    events: EventBus,
    retired: Producer<RetiredClip>,
}

impl AudioThread {
    pub(crate) fn new(mixer: Mixer, ends: ThreadEnds, metrics: Arc<Metrics>) -> Self {
        Self {
            mixer,
            commands: ends.commands,
            uploads: ends.uploads,
            events: EventBus::new(ends.events, metrics),
            retired: ends.retired,
        }
    }

    pub(crate) fn latency_frames(&self) -> usize {
        self.mixer.latency_frames()
    }

    pub(crate) fn prepare_block(&mut self) {
        while let Ok(upload) = self.uploads.pop() {
            self.mixer.install_clip(upload, &mut self.retired);
        }
        while let Ok(command) = self.commands.pop() {
            self.mixer
                .apply_command(command, &mut self.retired, &mut self.events);
        }
        self.mixer.retire_pending(&mut self.retired);
        self.mixer.begin_block();
    }

    pub(crate) fn next_frame(&mut self) -> (f32, f32) {
        self.mixer.next_frame(&mut self.events)
    }

    pub(crate) fn finish_block(&mut self) {
        self.mixer.retire_pending(&mut self.retired);
        self.mixer.publish_snapshots();
    }

    pub(crate) fn render_interleaved(&mut self, out: &mut [f32]) {
        self.prepare_block();
        let mut chunks = out.chunks_exact_mut(2);
        for frame in &mut chunks {
            let (left, right) = self.next_frame();
            frame[0] = left;
            frame[1] = right;
        }
        for sample in chunks.into_remainder() {
            *sample = 0.0;
        }
        self.finish_block();
    }
}

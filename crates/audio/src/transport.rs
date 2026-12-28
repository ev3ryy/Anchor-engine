use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::AudioConfig;
use crate::command::{ClipUpload, Command, Event, RetiredClip};
use crate::mixer::Mixer;
use crate::stats::Metrics;
use crate::stream::{STREAM_RING_FRAMES, StreamItem};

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
    pub streams: Vec<(Producer<StreamItem>, Arc<AtomicU32>)>,
}

pub(crate) struct ThreadEnds {
    pub commands: Consumer<Command>,
    pub events: Producer<Event>,
    pub uploads: Consumer<ClipUpload>,
    pub retired: Producer<RetiredClip>,
    pub streams: Vec<(Consumer<StreamItem>, Arc<AtomicU32>)>,
}

pub(crate) fn split_queues(config: &AudioConfig) -> (Endpoints, ThreadEnds) {
    let command_capacity = config.max_voices.saturating_add(64).max(64);
    let upload_capacity = config.max_clips.saturating_add(64).max(64);
    // One command can emit two events (replacing a pending voice) and one block can end every
    // active voice with a stream error plus a completion, so size for the command worst case.
    let event_capacity = config
        .max_voices
        .saturating_mul(5)
        .saturating_add(192)
        .max(64);
    let retired_capacity = config
        .max_clips
        .saturating_mul(3)
        .saturating_add(128)
        .max(64);
    let (command_producer, command_consumer) = RingBuffer::new(command_capacity);
    let (upload_producer, upload_consumer) = RingBuffer::new(upload_capacity);
    let (event_producer, event_consumer) = RingBuffer::new(event_capacity);
    let (retired_producer, retired_consumer) = RingBuffer::new(retired_capacity);
    let mut stream_producers = Vec::with_capacity(config.max_streams);
    let mut stream_consumers = Vec::with_capacity(config.max_streams);
    for _ in 0..config.max_streams {
        let (producer, consumer) = RingBuffer::new(STREAM_RING_FRAMES);
        let ack = Arc::new(AtomicU32::new(0));
        stream_producers.push((producer, Arc::clone(&ack)));
        stream_consumers.push((consumer, ack));
    }
    (
        Endpoints {
            commands: command_producer,
            events: event_consumer,
            uploads: upload_producer,
            retired: retired_consumer,
            streams: stream_producers,
        },
        ThreadEnds {
            commands: command_consumer,
            events: event_producer,
            uploads: upload_consumer,
            retired: retired_producer,
            streams: stream_consumers,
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
    metrics: Arc<Metrics>,
    block_start: Option<Instant>,
}

impl AudioThread {
    pub(crate) fn new(mixer: Mixer, ends: ThreadEnds, metrics: Arc<Metrics>) -> Self {
        Self {
            mixer,
            commands: ends.commands,
            uploads: ends.uploads,
            events: EventBus::new(ends.events, Arc::clone(&metrics)),
            retired: ends.retired,
            metrics,
            block_start: None,
        }
    }

    pub(crate) fn latency_frames(&self) -> usize {
        self.mixer.latency_frames()
    }

    pub(crate) fn prepare_block(&mut self) {
        self.block_start = Some(Instant::now());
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
        let (voices, streams) = self.mixer.counts();
        self.metrics.set_counts(voices, streams);
        if let Some(started) = self.block_start.take() {
            self.metrics.record_mix(started.elapsed());
        }
    }

    pub(crate) fn stream_wait_needed(&mut self) -> bool {
        self.mixer.stream_wait_needed()
    }
}

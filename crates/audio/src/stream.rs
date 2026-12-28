use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use asset::{SND_HEADER_SIZE, SndHeader};
use rtrb::{Consumer, Producer, PushError};

use crate::Error;
use crate::command::LoopMode;
use crate::resample;

pub(crate) const STREAM_RING_FRAMES: usize = 16_384;
pub(crate) const STREAM_WINDOW_FRAMES: usize = 256;
const STREAM_CHUNK_FRAMES: usize = 4_096;
const STREAM_MESSAGE_CAPACITY: usize = 256;
const END_KIND: bool = true;

#[derive(Clone, Copy, Debug)]
pub(crate) struct StreamItem {
    pub generation: u32,
    pub source_frame: u32,
    pub left: f32,
    pub right: f32,
    pub end: bool,
    pub error: bool,
}

impl StreamItem {
    pub(crate) fn frame(generation: u32, source_frame: u32, left: f32, right: f32) -> Self {
        Self {
            generation,
            source_frame,
            left,
            right,
            end: false,
            error: false,
        }
    }

    pub(crate) fn end(generation: u32, error: bool) -> Self {
        Self {
            generation,
            source_frame: 0,
            left: 0.0,
            right: 0.0,
            end: END_KIND,
            error,
        }
    }
}

pub(crate) struct StreamStart {
    pub slot: u32,
    pub generation: u32,
    pub path: PathBuf,
    pub header: SndHeader,
    pub modified: Option<SystemTime>,
    pub loop_mode: LoopMode,
    pub start_frame: u32,
}

pub(crate) enum StreamMessage {
    Start(StreamStart),
    Seek {
        slot: u32,
        generation: u32,
        frame: u32,
    },
    SetLoop {
        slot: u32,
        generation: u32,
        loop_mode: LoopMode,
    },
    Stop {
        slot: u32,
        generation: u32,
    },
}

pub(crate) struct StreamWorker {
    sender: Option<SyncSender<StreamMessage>>,
    join: Option<JoinHandle<()>>,
}

impl StreamWorker {
    /// Returns the readers back on failure so the caller can restore its stream slots.
    pub(crate) fn spawn(
        inputs: Vec<(Producer<StreamItem>, Arc<AtomicU32>)>,
    ) -> Result<Self, (Error, Vec<(Producer<StreamItem>, Arc<AtomicU32>)>)> {
        let (sender, receiver) = sync_channel(STREAM_MESSAGE_CAPACITY);
        let (start_tx, start_rx) =
            std::sync::mpsc::channel::<Vec<(Producer<StreamItem>, Arc<AtomicU32>)>>();
        let join = match thread::Builder::new()
            .name("audio-stream".to_string())
            .spawn(move || {
                let Ok(inputs) = start_rx.recv() else {
                    return;
                };
                let (producers, acks): (Vec<_>, Vec<_>) = inputs.into_iter().unzip();
                run_worker(producers, acks, receiver);
            }) {
            Ok(join) => join,
            Err(error) => {
                return Err((Error::Stream(format!("spawn reader: {error}")), inputs));
            }
        };
        if let Err(error) = start_tx.send(inputs) {
            let inputs = error.0;
            let _ = join.join();
            return Err((
                Error::Stream("spawn reader: worker exited before start".to_string()),
                inputs,
            ));
        }
        Ok(Self {
            sender: Some(sender),
            join: Some(join),
        })
    }

    pub(crate) fn send(&self, message: StreamMessage) -> bool {
        self.sender
            .as_ref()
            .is_some_and(|sender| sender.try_send(message).is_ok())
    }

    pub(crate) fn shutdown(&mut self) {
        self.sender.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for StreamWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(crate) fn loop_region_for_header(
    header: &SndHeader,
    loop_mode: LoopMode,
) -> Option<(u32, u32)> {
    if header.frames == 0 || loop_mode == LoopMode::None {
        return None;
    }
    match loop_mode {
        LoopMode::None => None,
        LoopMode::Whole => Some((0, header.frames)),
        LoopMode::Markers => match (header.loop_start, header.loop_end) {
            (Some(start), Some(end)) if start < end && end <= header.frames => Some((start, end)),
            _ => Some((0, header.frames)),
        },
    }
}

pub(crate) fn normalize_frame(header: &SndHeader, loop_mode: LoopMode, frame: u32) -> u32 {
    if header.frames == 0 {
        return 0;
    }
    if let Some((start, end)) = loop_region_for_header(header, loop_mode) {
        if frame >= end {
            let length = end.saturating_sub(start);
            if length > 0 {
                return start + (frame - end) % length;
            }
            return start;
        }
        return frame.min(header.frames);
    }
    frame.min(header.frames)
}

fn read_header_file(
    path: &Path,
    expected: &SndHeader,
    expected_modified: Option<SystemTime>,
) -> Result<File, ()> {
    let mut file = File::open(path).map_err(|_| ())?;
    let meta = file.metadata().map_err(|_| ())?;
    if let Some(expected) = expected_modified {
        let modified = meta.modified().map_err(|_| ())?;
        if modified != expected {
            return Err(());
        }
    }
    let mut bytes = [0u8; SND_HEADER_SIZE];
    file.read_exact(&mut bytes).map_err(|_| ())?;
    let header = asset::parse_snd_header(&bytes).map_err(|_| ())?;
    if header != *expected || header.validate_file_len(meta.len()).is_err() {
        return Err(());
    }
    Ok(file)
}

struct Job {
    generation: u32,
    path: PathBuf,
    header: SndHeader,
    file: Option<File>,
    expected_modified: Option<SystemTime>,
    read_frame: u32,
    loop_mode: LoopMode,
    scratch: Vec<u8>,
    end_pending: Option<bool>,
    last_end_error: bool,
    done: bool,
}

impl Job {
    fn new(start: StreamStart) -> Self {
        let mut job = Self {
            generation: start.generation,
            path: start.path,
            header: start.header,
            file: None,
            expected_modified: start.modified,
            read_frame: normalize_frame(&start.header, start.loop_mode, start.start_frame),
            loop_mode: start.loop_mode,
            scratch: Vec::with_capacity(STREAM_CHUNK_FRAMES * 4),
            end_pending: None,
            last_end_error: false,
            done: false,
        };
        if job.header.frames == 0 {
            job.end_pending = Some(false);
        } else if job.open_file().is_err() {
            job.end_pending = Some(true);
        }
        job
    }

    fn open_file(&mut self) -> Result<(), ()> {
        let file = read_header_file(&self.path, &self.header, self.expected_modified)?;
        self.file = Some(file);
        Ok(())
    }

    fn file_unchanged(&self) -> bool {
        let Ok(meta) = fs::metadata(&self.path) else {
            return false;
        };
        if self.header.validate_file_len(meta.len()).is_err() {
            return false;
        }
        if let Some(expected) = self.expected_modified {
            match meta.modified() {
                Ok(modified) if modified == expected => {}
                _ => return false,
            }
        }
        true
    }

    fn push_end(&mut self, producer: &mut Producer<StreamItem>, error: bool) -> bool {
        if producer.slots() == 0 {
            return false;
        }
        match producer.push(StreamItem::end(self.generation, error)) {
            Ok(()) => {
                self.end_pending = None;
                self.last_end_error = error;
                self.done = true;
                true
            }
            Err(PushError::Full(_)) => false,
        }
    }

    fn pump(&mut self, producer: &mut Producer<StreamItem>, ack: &AtomicU32) -> bool {
        if ack.load(Ordering::Acquire) != self.generation {
            return false;
        }
        if let Some(error) = self.end_pending {
            return self.push_end(producer, error);
        }
        if self.done {
            return false;
        }
        if self.file.is_none() {
            if self.open_file().is_err() {
                self.end_pending = Some(true);
                return true;
            }
        }
        if self.header.frames == 0 {
            self.end_pending = Some(false);
            return true;
        }
        let free = producer.slots();
        if free == 0 {
            return false;
        }
        if !self.file_unchanged() {
            self.end_pending = Some(true);
            return true;
        }
        let frames = self.header.frames;
        let loop_region = loop_region_for_header(&self.header, self.loop_mode);
        if let Some((start, end)) = loop_region {
            if self.read_frame >= end {
                let length = end.saturating_sub(start);
                if length == 0 {
                    self.end_pending = Some(false);
                    return true;
                }
                self.read_frame = start + (self.read_frame - end) % length;
            }
        } else if self.read_frame >= frames {
            self.end_pending = Some(false);
            return true;
        }
        let boundary = loop_region.map_or(frames, |(_, end)| end);
        if self.read_frame >= boundary {
            self.end_pending = Some(false);
            return true;
        }
        let mut frames_to_read = free.min(STREAM_CHUNK_FRAMES);
        frames_to_read = frames_to_read.min((boundary - self.read_frame) as usize);
        if frames_to_read == 0 {
            return false;
        }
        let channels = self.header.channels as usize;
        let byte_len = match frames_to_read
            .checked_mul(channels)
            .and_then(|value| value.checked_mul(2))
        {
            Some(value) => value,
            None => {
                self.end_pending = Some(true);
                return true;
            }
        };
        let offset = (SND_HEADER_SIZE as u64)
            .saturating_add((self.read_frame as u64).saturating_mul((channels * 2) as u64));
        let Some(file) = self.file.as_mut() else {
            self.end_pending = Some(true);
            return true;
        };
        if file.seek(SeekFrom::Start(offset)).is_err() {
            self.end_pending = Some(true);
            return true;
        }
        self.scratch.resize(byte_len, 0);
        if file.read_exact(&mut self.scratch[..byte_len]).is_err() {
            self.end_pending = Some(true);
            return true;
        }
        let mut pushed = 0usize;
        for frame_index in 0..frames_to_read {
            let base = frame_index * channels * 2;
            let Some(left_bytes) = self.scratch.get(base..base + 2) else {
                break;
            };
            let left = i16::from_le_bytes([left_bytes[0], left_bytes[1]]) as f32 / 32768.0;
            let right = if channels == 2 {
                let Some(right_bytes) = self.scratch.get(base + 2..base + 4) else {
                    break;
                };
                i16::from_le_bytes([right_bytes[0], right_bytes[1]]) as f32 / 32768.0
            } else {
                left
            };
            let source_frame = self.read_frame.saturating_add(frame_index as u32);
            let item = StreamItem::frame(self.generation, source_frame, left, right);
            match producer.push(item) {
                Ok(()) => pushed += 1,
                Err(PushError::Full(_)) => break,
            }
        }
        self.read_frame = self.read_frame.saturating_add(pushed as u32);
        true
    }

    fn seek(&mut self, generation: u32, frame: u32) {
        self.generation = generation;
        self.done = false;
        self.end_pending = None;
        self.last_end_error = false;
        self.read_frame = normalize_frame(&self.header, self.loop_mode, frame);
        if self.header.frames == 0 {
            self.end_pending = Some(false);
        } else if self.file.is_none() && self.open_file().is_err() {
            self.end_pending = Some(true);
        }
    }

    fn set_loop(&mut self, generation: u32, loop_mode: LoopMode) {
        if self.generation != generation {
            return;
        }
        let previous = self.loop_mode;
        self.loop_mode = loop_mode;
        if previous == loop_mode || loop_mode == LoopMode::None || self.header.frames == 0 {
            return;
        }
        let natural_end = match self.end_pending {
            Some(error) => !error,
            None => self.done && !self.last_end_error,
        };
        if !natural_end {
            return;
        }
        self.done = false;
        self.end_pending = None;
        self.last_end_error = false;
        self.read_frame = normalize_frame(&self.header, loop_mode, self.read_frame);
    }
}

fn apply_message(jobs: &mut [Option<Job>], message: StreamMessage) {
    match message {
        StreamMessage::Start(start) => {
            let Some(index) = usize::try_from(start.slot).ok() else {
                return;
            };
            if index >= jobs.len() {
                return;
            }
            jobs[index] = Some(Job::new(start));
        }
        StreamMessage::Seek {
            slot,
            generation,
            frame,
        } => {
            let Some(job) = usize::try_from(slot)
                .ok()
                .and_then(|index| jobs.get_mut(index))
                .and_then(|job| job.as_mut())
            else {
                return;
            };
            job.seek(generation, frame);
        }
        StreamMessage::SetLoop {
            slot,
            generation,
            loop_mode,
        } => {
            let Some(job) = usize::try_from(slot)
                .ok()
                .and_then(|index| jobs.get_mut(index))
                .and_then(|job| job.as_mut())
            else {
                return;
            };
            job.set_loop(generation, loop_mode);
        }
        StreamMessage::Stop { slot, generation } => {
            let Some(index) = usize::try_from(slot).ok() else {
                return;
            };
            let matches = jobs
                .get(index)
                .and_then(|job| job.as_ref())
                .is_some_and(|job| job.generation == generation);
            if matches && let Some(entry) = jobs.get_mut(index) {
                *entry = None;
            }
        }
    }
}

fn run_worker(
    producers: Vec<Producer<StreamItem>>,
    acks: Vec<Arc<AtomicU32>>,
    receiver: Receiver<StreamMessage>,
) {
    let mut producers = producers.into_iter().map(Some).collect::<Vec<_>>();
    let mut jobs = (0..producers.len()).map(|_| None).collect::<Vec<_>>();
    loop {
        let mut disconnected = false;
        loop {
            match receiver.try_recv() {
                Ok(message) => apply_message(&mut jobs, message),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            break;
        }
        let mut worked = false;
        for index in 0..jobs.len() {
            let Some(job) = jobs[index].as_mut() else {
                continue;
            };
            let Some(producer) = producers[index].as_mut() else {
                continue;
            };
            let Some(ack) = acks.get(index) else {
                continue;
            };
            if job.pump(producer, ack) {
                worked = true;
            }
        }
        if !worked {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

#[derive(Clone, Copy)]
struct BufferedFrame {
    seq: u64,
    source_frame: u32,
    left: f32,
    right: f32,
}

const EMPTY_FRAME: BufferedFrame = BufferedFrame {
    seq: 0,
    source_frame: 0,
    left: 0.0,
    right: 0.0,
};

struct StreamWindow {
    frames: [BufferedFrame; STREAM_WINDOW_FRAMES],
    head: usize,
    len: usize,
    start_seq: u64,
}

impl StreamWindow {
    fn new() -> Self {
        Self {
            frames: [EMPTY_FRAME; STREAM_WINDOW_FRAMES],
            head: 0,
            len: 0,
            start_seq: 0,
        }
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.start_seq = 0;
    }

    fn len(&self) -> usize {
        self.len
    }

    fn push(&mut self, frame: BufferedFrame) -> bool {
        if self.len >= STREAM_WINDOW_FRAMES {
            return false;
        }
        if self.len == 0 {
            self.start_seq = frame.seq;
        }
        let offset = (self.head + self.len) % STREAM_WINDOW_FRAMES;
        self.frames[offset] = frame;
        self.len += 1;
        true
    }

    fn drop_before(&mut self, seq: u64) {
        while self.len > 0 && self.start_seq < seq {
            self.head = (self.head + 1) % STREAM_WINDOW_FRAMES;
            self.len -= 1;
            self.start_seq += 1;
        }
    }

    fn get(&self, seq: i64) -> Option<(f32, f32, u32)> {
        if seq < 0 {
            return None;
        }
        let seq = seq as u64;
        if seq < self.start_seq || seq >= self.start_seq.saturating_add(self.len as u64) {
            return None;
        }
        let offset = (self.head + (seq - self.start_seq) as usize) % STREAM_WINDOW_FRAMES;
        let frame = self.frames.get(offset)?;
        Some((frame.left, frame.right, frame.source_frame))
    }

    fn nearest_source(&self, seq: u64) -> Option<u32> {
        if self.len == 0 {
            return None;
        }
        let mut best: Option<(u64, u32)> = None;
        for offset in 0..self.len {
            let frame = self
                .frames
                .get((self.head + offset) % STREAM_WINDOW_FRAMES)?;
            if frame.seq <= seq {
                if best.is_none_or(|(best_seq, _)| frame.seq >= best_seq) {
                    best = Some((frame.seq, frame.source_frame));
                }
            } else if best.is_none() {
                best = Some((frame.seq, frame.source_frame));
                break;
            }
        }
        best.map(|(_, source)| source)
    }
}

pub(crate) struct StreamSlot {
    consumer: Consumer<StreamItem>,
    ack: Arc<AtomicU32>,
    generation: u32,
    origin_source: u32,
    window: StreamWindow,
    next_seq: u64,
    ended: bool,
    ended_error: bool,
    error_reported: bool,
    started: bool,
    ignore_end: bool,
}

impl StreamSlot {
    pub(crate) fn new(consumer: Consumer<StreamItem>, ack: Arc<AtomicU32>) -> Self {
        Self {
            consumer,
            ack,
            generation: 0,
            origin_source: 0,
            window: StreamWindow::new(),
            next_seq: 0,
            ended: false,
            ended_error: false,
            error_reported: false,
            started: false,
            ignore_end: false,
        }
    }

    pub(crate) fn begin(&mut self, generation: u32, origin_source: u32) {
        self.generation = generation;
        self.origin_source = origin_source;
        self.window.clear();
        self.next_seq = 0;
        self.ended = false;
        self.ended_error = false;
        self.error_reported = false;
        self.started = true;
        self.ack.store(generation, Ordering::Release);
    }

    pub(crate) fn set_ignore_end(&mut self, ignore: bool) {
        self.ignore_end = ignore;
    }

    pub(crate) fn revive(&mut self) {
        if self.ended && !self.ended_error {
            self.ended = false;
        }
    }

    fn pull(&mut self, cursor: u64) {
        let floor = cursor >> 32;
        let keep_from = floor.saturating_sub(8);
        self.window.drop_before(keep_from);
        while !self.ended && self.window.len() < STREAM_WINDOW_FRAMES {
            let Ok(item) = self.consumer.pop() else {
                break;
            };
            if item.generation != self.generation {
                continue;
            }
            if item.end {
                if item.error || !self.ignore_end {
                    self.ended = true;
                    self.ended_error = item.error;
                    break;
                }
                continue;
            }
            let seq = self.next_seq;
            self.next_seq = self.next_seq.saturating_add(1);
            // Large pitch or sample-rate ratios advance the cursor faster than the window refills;
            // drop frames behind the window instead of letting the sequence run away from it.
            if seq < keep_from {
                continue;
            }
            let frame = BufferedFrame {
                seq,
                source_frame: item.source_frame,
                left: item.left,
                right: item.right,
            };
            if !self.window.push(frame) {
                break;
            }
        }
    }

    pub(crate) fn sample(&mut self, cursor: u64, step: u64) -> (f32, f32) {
        if !self.started {
            return (0.0, 0.0);
        }
        self.pull(cursor);
        let window = &self.window;
        resample::sample_provider(
            |index| {
                window
                    .get(index)
                    .map_or((0.0, 0.0), |(left, right, _)| (left, right))
            },
            cursor,
            step,
        )
    }

    pub(crate) fn prepare(&mut self, cursor: u64) {
        if self.started {
            self.pull(cursor);
        }
    }

    pub(crate) fn snapshot_source(&mut self, cursor: u64) -> u32 {
        if !self.started {
            return self.origin_source;
        }
        self.pull(cursor);
        let floor = (cursor >> 32) as u64;
        self.window
            .nearest_source(floor)
            .unwrap_or(self.origin_source)
    }

    pub(crate) fn take_stream_error(&mut self) -> bool {
        if self.ended_error && !self.error_reported {
            self.error_reported = true;
            true
        } else {
            false
        }
    }

    pub(crate) fn ended(&self) -> bool {
        self.ended
    }

    pub(crate) fn ended_error(&self) -> bool {
        self.ended_error
    }

    pub(crate) fn end_seq(&self) -> u64 {
        self.next_seq
    }

    pub(crate) fn wait_for_data(&mut self, cursor: u64) -> bool {
        if !self.started || self.ended {
            return false;
        }
        self.pull(cursor);
        if self.ended {
            return false;
        }
        let needed = (cursor >> 32) as i64 + 8;
        needed >= 0 && self.window.get(needed).is_none()
    }
}

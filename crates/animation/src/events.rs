//! Deterministic event selection over a playback tick, including loop,
//! ping-pong and backward playback.

use crate::clip::{Clip, Looping, MAX_EVENTS};
use crate::controller::{ClipHandle, MAX_TOTAL_LAYERS, PlaybackAdvance};

pub const MAX_EVENTS_PER_TICK: usize = 256;
const MAX_STREAMS: usize = MAX_EVENTS * 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnimationEvent {
    pub clip: ClipHandle,
    pub layer: u8,
    pub event_index: u16,
    pub time_units: u32,
}

impl AnimationEvent {
    pub const EMPTY: Self = Self {
        clip: ClipHandle(0),
        layer: 0,
        event_index: 0,
        time_units: 0,
    };
}

#[derive(Clone, Copy, Debug, Default)]
struct EventStream {
    next: i64,
    period: i64,
    remaining: u64,
    event_index: u16,
    time_units: u32,
}

#[derive(Clone, Copy, Debug, Default)]
struct EventCandidate {
    clip: ClipHandle,
    layer: u8,
    event_index: u16,
    time_units: u32,
    offset: i64,
    span: i64,
}

pub(crate) struct EventScratch {
    streams: Box<[EventStream]>,
    stream_count: usize,
    candidates: Box<[EventCandidate]>,
}

impl EventScratch {
    pub(crate) fn new() -> Self {
        let streams = vec![EventStream::default(); MAX_STREAMS].into_boxed_slice();
        let candidates =
            vec![EventCandidate::default(); MAX_TOTAL_LAYERS * MAX_EVENTS_PER_TICK]
                .into_boxed_slice();
        Self {
            streams,
            stream_count: 0,
            candidates,
        }
    }

    pub(crate) fn collect_layer(
        &mut self,
        layer: u8,
        clip: &Clip,
        clip_handle: ClipHandle,
        looping: Looping,
        advance: PlaybackAdvance,
    ) -> (u16, u64) {
        if advance.delta_units == 0 || clip.events().is_empty() {
            return (0, 0);
        }
        self.stream_count_reset();
        let old = advance.old_position;
        let new = advance.new_position;
        let delta = advance.delta_units;
        let forward = delta > 0;
        let duration = clip.duration_units() as i64;
        let mut total = 0u64;
        let base_slot = usize::from(layer) * MAX_EVENTS_PER_TICK;

        for (index, event) in clip.events().iter().enumerate() {
            let event_index = index as u16;
            let time = event.time_units as i64;
            match looping {
                Looping::Once => {
                    let valid = if forward {
                        let include_high = advance.once_reached_end;
                        time >= old && (time < new || (include_high && time == new))
                    } else {
                        time > new && time <= old
                    };
                    if valid {
                        total = total.saturating_add(1);
                        self.push_stream(EventStream {
                            next: time,
                            period: 0,
                            remaining: 1,
                            event_index,
                            time_units: event.time_units,
                        });
                    }
                }
                Looping::Loop => {
                    let stream = periodic_stream(
                        time,
                        duration,
                        event_index,
                        event.time_units,
                        old,
                        new,
                        forward,
                    );
                    if let Some(stream) = stream {
                        total = total.saturating_add(stream.remaining);
                        self.push_stream(stream);
                    }
                }
                Looping::PingPong => {
                    let period = 2 * duration;
                    let bases: [i64; 2];
                    let count;
                    if time == 0 {
                        bases = [0, 0];
                        count = 1;
                    } else if time == duration {
                        bases = [duration, 0];
                        count = 1;
                    } else {
                        bases = [time, period - time];
                        count = 2;
                    }
                    for base in bases.into_iter().take(count) {
                        let stream = periodic_stream(
                            base,
                            period,
                            event_index,
                            event.time_units,
                            old,
                            new,
                            forward,
                        );
                        if let Some(stream) = stream {
                            total = total.saturating_add(stream.remaining);
                            self.push_stream(stream);
                        }
                    }
                }
            }
        }

        let stream_count = self.stream_count;
        if stream_count == 0 {
            return (0, 0);
        }
        let streams = &mut self.streams;
        let candidates = &mut self.candidates;
        let mut generated = 0u16;
        for output in 0..MAX_EVENTS_PER_TICK {
            let mut best: Option<(usize, i64, u16)> = None;
            for index in 0..stream_count {
                let stream = streams[index];
                if stream.remaining == 0 {
                    continue;
                }
                let offset = if forward {
                    stream.next.saturating_sub(old)
                } else {
                    old.saturating_sub(stream.next)
                };
                let better = match best {
                    None => true,
                    Some((_, best_offset, best_event)) => {
                        offset < best_offset
                            || (offset == best_offset && stream.event_index < best_event)
                    }
                };
                if better {
                    best = Some((index, offset, stream.event_index));
                }
            }
            let Some((index, offset, _)) = best else {
                break;
            };
            let stream = &mut streams[index];
            let candidate = EventCandidate {
                clip: clip_handle,
                layer,
                event_index: stream.event_index,
                time_units: stream.time_units,
                offset,
                span: delta.abs(),
            };
            if let Some(slot) = candidates.get_mut(base_slot + output) {
                *slot = candidate;
            }
            stream.remaining -= 1;
            if stream.remaining > 0 && stream.period > 0 {
                stream.next = if forward {
                    stream.next.saturating_add(stream.period)
                } else {
                    stream.next.saturating_sub(stream.period)
                };
            }
            generated = generated.saturating_add(1);
        }
        (generated, total)
    }

    fn stream_count_reset(&mut self) {
        self.stream_count = 0;
    }

    fn push_stream(&mut self, stream: EventStream) {
        if let Some(slot) = self.streams.get_mut(self.stream_count) {
            *slot = stream;
            self.stream_count += 1;
        }
    }

    pub(crate) fn merge_into(
        &self,
        lengths: &[u16; MAX_TOTAL_LAYERS],
        totals: &[u64; MAX_TOTAL_LAYERS],
        events: &mut [AnimationEvent; MAX_EVENTS_PER_TICK],
        event_count: &mut u16,
        dropped: &mut u64,
    ) {
        let mut heads = [0u16; MAX_TOTAL_LAYERS];
        let mut total_all = 0u64;
        for total in totals {
            total_all = total_all.saturating_add(*total);
        }
        let mut emitted = 0u16;
        for output in 0..MAX_EVENTS_PER_TICK {
            let mut best: Option<(usize, EventCandidate)> = None;
            for layer in 0..MAX_TOTAL_LAYERS {
                let head = heads[layer];
                if head >= lengths[layer] {
                    continue;
                }
                let index = layer * MAX_EVENTS_PER_TICK + head as usize;
                let Some(candidate) = self.candidates.get(index) else {
                    continue;
                };
                let take = match best {
                    None => true,
                    Some((_, best_candidate)) => candidate_better(candidate, &best_candidate),
                };
                if take {
                    best = Some((layer, *candidate));
                }
            }
            let Some((layer, candidate)) = best else {
                break;
            };
            if let Some(slot) = events.get_mut(output) {
                *slot = AnimationEvent {
                    clip: candidate.clip,
                    layer: candidate.layer,
                    event_index: candidate.event_index,
                    time_units: candidate.time_units,
                };
                emitted += 1;
                heads[layer] += 1;
            }
        }
        *event_count = emitted;
        *dropped = dropped.saturating_add(total_all.saturating_sub(u64::from(emitted)));
    }
}

fn candidate_better(a: &EventCandidate, b: &EventCandidate) -> bool {
    let left = i128::from(a.offset) * i128::from(b.span);
    let right = i128::from(b.offset) * i128::from(a.span);
    match left.cmp(&right) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => {
            if a.event_index != b.event_index {
                a.event_index < b.event_index
            } else {
                a.layer < b.layer
            }
        }
    }
}

fn periodic_stream(
    base: i64,
    period: i64,
    event_index: u16,
    time_units: u32,
    old: i64,
    new: i64,
    forward: bool,
) -> Option<EventStream> {
    if period <= 0 {
        return None;
    }
    let base = i128::from(base);
    let period_wide = i128::from(period);
    let old = i128::from(old);
    let new = i128::from(new);
    let (first, count) = if forward {
        let k_min = ceil_div(old - base, period_wide);
        let k_max = ceil_div(new - base, period_wide) - 1;
        if k_max < k_min {
            return None;
        }
        let count = (k_max - k_min + 1) as u64;
        (base + k_min * period_wide, count)
    } else {
        let k_min = floor_div(new - base, period_wide) + 1;
        let k_max = floor_div(old - base, period_wide);
        if k_max < k_min {
            return None;
        }
        let count = (k_max - k_min + 1) as u64;
        (base + k_max * period_wide, count)
    };
    let first = first.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
    Some(EventStream {
        next: first,
        period,
        remaining: count,
        event_index,
        time_units,
    })
}

fn floor_div(a: i128, b: i128) -> i128 {
    a.div_euclid(b)
}

fn ceil_div(a: i128, b: i128) -> i128 {
    let q = a.div_euclid(b);
    if a.rem_euclid(b) == 0 { q } else { q + 1 }
}

//! Incoming fragmentation, deduplication and channel sequencing.

use std::collections::BTreeMap;

use crate::payload::{Fragment, ReliableAck};
use crate::{Channel, Error};

pub struct Assembly {
    total_len: u32,
    count: u16,
    received: u16,
    bytes: u32,
    parts: BTreeMap<u16, Vec<u8>>,
    updated_ms: u64,
}

impl Assembly {
    pub fn new(
        total_len: u32,
        count: u16,
        max_message_bytes: usize,
        max_fragments: usize,
        now_ms: u64,
    ) -> Result<Self, Error> {
        if total_len as usize > max_message_bytes {
            return Err(Error::Protocol("message exceeds limit"));
        }
        if count == 0
            || count as usize > max_fragments
            || count as usize > total_len.max(1) as usize
        {
            return Err(Error::Protocol("invalid fragment count"));
        }
        Ok(Self {
            total_len,
            count,
            received: 0,
            bytes: 0,
            parts: BTreeMap::new(),
            updated_ms: now_ms,
        })
    }

    pub fn is_complete(&self) -> bool {
        self.received == self.count
    }

    pub fn add(&mut self, index: u16, data: &[u8], now_ms: u64) -> Result<bool, Error> {
        if index >= self.count {
            return Err(Error::Protocol("fragment index out of range"));
        }
        self.updated_ms = now_ms;
        if self.parts.contains_key(&index) {
            return Ok(self.is_complete());
        }
        let new_bytes = self
            .bytes
            .checked_add(data.len() as u32)
            .ok_or(Error::Protocol("fragment byte overflow"))?;
        if new_bytes > self.total_len {
            return Err(Error::Protocol("fragments exceed total length"));
        }
        self.bytes = new_bytes;
        self.received += 1;
        self.parts.insert(index, data.to_vec());
        Ok(self.is_complete())
    }

    pub fn finish(mut self) -> Result<Vec<u8>, Error> {
        if self.received != self.count {
            return Err(Error::Protocol("incomplete assembly"));
        }
        let mut out = Vec::with_capacity(self.total_len as usize);
        for index in 0..self.count {
            let part = self
                .parts
                .remove(&index)
                .ok_or(Error::Protocol("missing fragment"))?;
            out.extend_from_slice(&part);
        }
        if out.len() != self.total_len as usize {
            return Err(Error::Protocol("fragment total mismatch"));
        }
        Ok(out)
    }
}

pub struct Delivered {
    pub channel: Channel,
    pub data: Vec<u8>,
}

struct UnreliableRecv {
    highest: Option<u32>,
    completed: bool,
    assembly: Option<Assembly>,
}

impl UnreliableRecv {
    fn new() -> Self {
        Self {
            highest: None,
            completed: false,
            assembly: None,
        }
    }
}

enum ReliableEntry {
    Assembly(Assembly),
    Complete(Option<Vec<u8>>),
}

struct ReliableRecv {
    ordered: bool,
    base: u32,
    entries: BTreeMap<u32, ReliableEntry>,
    dirty_ack: bool,
}

impl ReliableRecv {
    fn new(ordered: bool) -> Self {
        Self {
            ordered,
            base: 0,
            entries: BTreeMap::new(),
            dirty_ack: false,
        }
    }

    fn ack(&self) -> ReliableAck {
        let (kind, _) = (if self.ordered { 2 } else { 1 }, 0);
        let mut bits = 0u64;
        for (seq, entry) in &self.entries {
            if !matches!(entry, ReliableEntry::Complete(_)) {
                continue;
            }
            if *seq < self.base {
                continue;
            }
            let delta = *seq - self.base;
            if delta < 64 {
                bits |= 1u64 << delta;
            }
        }
        ReliableAck {
            kind,
            lane: 0,
            prefix: self.base,
            bits,
        }
    }

    fn advance_unordered_base(&mut self) {
        while matches!(
            self.entries.get(&self.base),
            Some(ReliableEntry::Complete(_))
        ) {
            self.entries.remove(&self.base);
            self.base = self.base.wrapping_add(1);
        }
    }
}

pub struct RecvChannels {
    unreliable: BTreeMap<u8, UnreliableRecv>,
    reliable: BTreeMap<(u8, u8), ReliableRecv>,
    max_message_bytes: usize,
    max_fragments: usize,
    max_window: usize,
}

impl RecvChannels {
    pub fn new(max_message_bytes: usize, max_fragments: usize, max_window: usize) -> Self {
        Self {
            unreliable: BTreeMap::new(),
            reliable: BTreeMap::new(),
            max_message_bytes,
            max_fragments,
            max_window: max_window.max(1),
        }
    }

    pub fn push(&mut self, fragment: Fragment<'_>, now_ms: u64) -> Result<Vec<Delivered>, Error> {
        let channel = Channel::from_parts(fragment.kind, fragment.lane)
            .ok_or(Error::Protocol("unknown channel kind"))?;
        let mut delivered = Vec::new();
        match channel {
            Channel::Unreliable(lane) => {
                let state = self
                    .unreliable
                    .entry(lane)
                    .or_insert_with(UnreliableRecv::new);
                match state.highest {
                    Some(highest) if fragment.seq < highest => return Ok(delivered),
                    Some(highest) if fragment.seq == highest => {
                        if state.completed {
                            return Ok(delivered);
                        }
                        if state.assembly.is_none() {
                            state.assembly = Some(Assembly::new(
                                fragment.total_len,
                                fragment.count,
                                self.max_message_bytes,
                                self.max_fragments,
                                now_ms,
                            )?);
                        }
                        let assembly = state
                            .assembly
                            .as_mut()
                            .ok_or(Error::Protocol("missing unreliable assembly"))?;
                        if assembly.add(fragment.index, fragment.data, now_ms)? {
                            let done = state
                                .assembly
                                .take()
                                .ok_or(Error::Protocol("missing unreliable assembly"))?;
                            let data = done.finish()?;
                            state.completed = true;
                            delivered.push(Delivered { channel, data });
                        }
                    }
                    _ => {
                        let mut assembly = Assembly::new(
                            fragment.total_len,
                            fragment.count,
                            self.max_message_bytes,
                            self.max_fragments,
                            now_ms,
                        )?;
                        state.highest = Some(fragment.seq);
                        state.completed = false;
                        let done = assembly.add(fragment.index, fragment.data, now_ms)?;
                        if done {
                            let data = assembly.finish()?;
                            state.completed = true;
                            state.assembly = None;
                            delivered.push(Delivered { channel, data });
                        } else {
                            state.assembly = Some(assembly);
                        }
                    }
                }
            }
            Channel::ReliableUnordered(lane) => {
                let state = self
                    .reliable
                    .entry((1, lane))
                    .or_insert_with(|| ReliableRecv::new(false));
                Self::push_reliable(
                    state,
                    channel,
                    fragment,
                    now_ms,
                    &mut delivered,
                    self.max_message_bytes,
                    self.max_fragments,
                    self.max_window,
                )?;
                state.advance_unordered_base();
            }
            Channel::ReliableOrdered(lane) => {
                let state = self
                    .reliable
                    .entry((2, lane))
                    .or_insert_with(|| ReliableRecv::new(true));
                Self::push_reliable(
                    state,
                    channel,
                    fragment,
                    now_ms,
                    &mut delivered,
                    self.max_message_bytes,
                    self.max_fragments,
                    self.max_window,
                )?;
                loop {
                    let Some(ReliableEntry::Complete(_)) = state.entries.get(&state.base) else {
                        break;
                    };
                    let Some(ReliableEntry::Complete(payload)) = state.entries.remove(&state.base)
                    else {
                        break;
                    };
                    state.base = state.base.wrapping_add(1);
                    if let Some(data) = payload {
                        delivered.push(Delivered { channel, data });
                    }
                }
            }
        }
        Ok(delivered)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_reliable(
        state: &mut ReliableRecv,
        channel: Channel,
        fragment: Fragment<'_>,
        now_ms: u64,
        delivered: &mut Vec<Delivered>,
        max_message_bytes: usize,
        max_fragments: usize,
        max_window: usize,
    ) -> Result<(), Error> {
        if fragment.seq < state.base {
            state.dirty_ack = true;
            return Ok(());
        }
        if !state.entries.contains_key(&fragment.seq) {
            if state.entries.len() >= max_window {
                return Err(Error::Protocol("reliable receive window overflow"));
            }
            let assembly = Assembly::new(
                fragment.total_len,
                fragment.count,
                max_message_bytes,
                max_fragments,
                now_ms,
            )?;
            state
                .entries
                .insert(fragment.seq, ReliableEntry::Assembly(assembly));
        }
        match state
            .entries
            .get_mut(&fragment.seq)
            .ok_or(Error::Protocol("missing reliable entry"))?
        {
            ReliableEntry::Complete(_) => {
                state.dirty_ack = true;
                return Ok(());
            }
            ReliableEntry::Assembly(assembly) => {
                let complete = assembly.add(fragment.index, fragment.data, now_ms)?;
                if complete {
                    let done = match state.entries.remove(&fragment.seq) {
                        Some(ReliableEntry::Assembly(assembly)) => assembly.finish()?,
                        _ => return Err(Error::Protocol("missing reliable assembly")),
                    };
                    state.dirty_ack = true;
                    if state.ordered {
                        state
                            .entries
                            .insert(fragment.seq, ReliableEntry::Complete(Some(done)));
                    } else {
                        state
                            .entries
                            .insert(fragment.seq, ReliableEntry::Complete(None));
                        delivered.push(Delivered {
                            channel,
                            data: done,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    pub fn has_dirty_reliable_acks(&self) -> bool {
        self.reliable.values().any(|state| state.dirty_ack)
    }

    /// Returns ACK blocks for channels whose receive state changed since the last call.
    pub fn take_reliable_acks(&mut self, limit: usize) -> Vec<ReliableAck> {
        let mut out = Vec::new();
        for (&(kind, lane), state) in &mut self.reliable {
            if out.len() >= limit {
                break;
            }
            if state.dirty_ack {
                state.dirty_ack = false;
                let mut ack = state.ack();
                ack.kind = kind;
                ack.lane = lane;
                out.push(ack);
            }
        }
        out
    }

    pub fn cleanup(&mut self, now_ms: u64, timeout_ms: u64) {
        for state in self.unreliable.values_mut() {
            if let Some(assembly) = &state.assembly {
                if now_ms.saturating_sub(assembly.updated_ms) >= timeout_ms {
                    state.assembly = None;
                }
            }
        }
        for state in self.reliable.values_mut() {
            state.entries.retain(|_, entry| match entry {
                ReliableEntry::Complete(_) => true,
                ReliableEntry::Assembly(assembly) => {
                    now_ms.saturating_sub(assembly.updated_ms) < timeout_ms
                }
            });
            if !state.ordered {
                state.advance_unordered_base();
            }
        }
    }
}

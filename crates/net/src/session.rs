//! Established encrypted session: AEAD datagrams, anti-replay, ACKs, reliability and pacing.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use crate::congestion::{Aimd, TokenBucket};
use crate::crypto::{RecvKeys, SendKeys};
use crate::payload::{self, AckBlock, Fragment, MAX_RELIABLE_ACKS, ReliableAck};
use crate::reassembly::RecvChannels;
use crate::wire::{self, DATA_HEADER_LEN};
use crate::{Channel, DisconnectReason, Error, NetConfig, Priority};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnectionId(pub u32);

impl fmt::Display for ConnectionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Message { channel: Channel, data: Vec<u8> },
    Disconnected(DisconnectReason),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SessionMetrics {
    pub packets_sent: u64,
    pub packets_received: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub packets_lost: u64,
    pub packets_acked: u64,
    pub duplicates: u64,
    pub auth_failures: u64,
    pub malformed: u64,
    pub dropped_priority: u64,
    pub reliable_enqueued: u64,
    pub reliable_retransmits: u64,
    pub reliable_acked: u64,
    pub unreliable_enqueued: u64,
    pub rekeys: u64,
    pub rtt_ms: u32,
    pub srtt_ms: u32,
    pub rttvar_ms: u32,
    pub loss_permille: u32,
    pub snapshot_hz: u16,
    pub key_generation: u16,
}

#[derive(Default)]
struct ReplayWindow {
    highest: u64,
    seen: u128,
}

impl ReplayWindow {
    fn is_new(&self, packet_number: u64) -> bool {
        if packet_number > self.highest {
            return true;
        }
        let delta = self.highest - packet_number;
        if delta >= 128 {
            return false;
        }
        self.seen & (1u128 << delta) == 0
    }

    fn mark(&mut self, packet_number: u64) {
        if packet_number > self.highest {
            let delta = packet_number - self.highest;
            if delta >= 128 {
                self.seen = 1;
            } else {
                self.seen = (self.seen << delta) | 1;
            }
            self.highest = packet_number;
        } else {
            let delta = self.highest - packet_number;
            if delta < 128 {
                self.seen |= 1u128 << delta;
            }
        }
    }

    fn ack_block(&self) -> Option<AckBlock> {
        if self.highest == 0 {
            return None;
        }
        Some(AckBlock {
            latest: self.highest,
            bits: (self.seen >> 1) as u64,
        })
    }
}

struct RttEstimator {
    srtt_ms: f64,
    rttvar_ms: f64,
    latest_ms: Option<f64>,
}

impl RttEstimator {
    fn new() -> Self {
        Self {
            srtt_ms: 0.0,
            rttvar_ms: 0.0,
            latest_ms: None,
        }
    }

    fn has_sample(&self) -> bool {
        self.latest_ms.is_some()
    }

    fn sample(&mut self, rtt_ms: f64) {
        if !self.has_sample() {
            self.srtt_ms = rtt_ms;
            self.rttvar_ms = rtt_ms / 2.0;
        } else {
            let diff = (self.srtt_ms - rtt_ms).abs();
            self.rttvar_ms = 0.75 * self.rttvar_ms + 0.25 * diff;
            self.srtt_ms = 0.875 * self.srtt_ms + 0.125 * rtt_ms;
        }
        self.latest_ms = Some(rtt_ms);
    }

    fn rto_ms(&self, min_ms: u64, max_ms: u64) -> u64 {
        if !self.has_sample() {
            return min_ms;
        }
        let rto = self.srtt_ms + (4.0 * self.rttvar_ms).max(10.0);
        (rto.ceil() as u64).clamp(min_ms, max_ms.max(min_ms))
    }
}

struct ReliableMessage {
    total_len: u32,
    fragments: Vec<Vec<u8>>,
    next_send: usize,
    retransmit_at: Option<u64>,
    priority: Priority,
}

struct SendReliable {
    next_seq: u32,
    messages: BTreeMap<u32, ReliableMessage>,
}

struct UnreliableMessage {
    channel: u8,
    seq: u32,
    total_len: u32,
    fragments: Vec<Vec<u8>>,
    next_send: usize,
    priority: Priority,
}

struct DisconnectState {
    code: u16,
    started_ms: u64,
    peer_seen: bool,
    event_emitted: bool,
}

pub struct Session {
    config: NetConfig,
    conn_id: ConnectionId,
    send_keys: SendKeys,
    recv_keys: RecvKeys,
    next_packet_number: u64,
    replay: ReplayWindow,
    ack_dirty: bool,
    force_send: bool,
    last_recv_ms: u64,
    last_send_ms: u64,

    reliable_out: BTreeMap<(u8, u8), SendReliable>,
    reliable_count: usize,
    unreliable_out: BTreeMap<u64, UnreliableMessage>,
    next_unreliable_id: u64,
    unreliable_seq: BTreeMap<u8, u32>,
    recv: RecvChannels,
    frag_size: usize,
    sched_start: usize,
    bucket: TokenBucket,
    rtt: RttEstimator,
    aimd: Aimd,
    events: VecDeque<Event>,
    disconnect: Option<DisconnectState>,
    sent_history: VecDeque<(u64, u64)>,
    max_ack_latest: u64,
    acked_total: u64,
    lost_total: u64,
    metrics: SessionMetrics,
}

impl Session {
    pub fn new(
        config: NetConfig,
        conn_id: ConnectionId,
        send_key: [u8; 32],
        recv_key: [u8; 32],
        now_ms: u64,
    ) -> Self {
        let plaintext_limit = config
            .mtu
            .saturating_sub(DATA_HEADER_LEN)
            .saturating_sub(16);
        let frag_size = plaintext_limit.saturating_sub(300).max(64);
        let bucket = if config.send_budget_bytes_per_sec == 0 {
            TokenBucket::unlimited()
        } else {
            TokenBucket::new(
                config.send_budget_bytes_per_sec,
                config
                    .send_burst_bytes
                    .max(config.send_budget_bytes_per_sec),
                now_ms,
            )
        };
        let aimd = Aimd::new(config.snapshot_hz_min, config.snapshot_hz_max, now_ms);
        let metrics = SessionMetrics {
            snapshot_hz: aimd.hz(),
            ..SessionMetrics::default()
        };
        Self {
            send_keys: SendKeys::new(
                send_key,
                now_ms,
                config.rekey_after_packets,
                config.rekey_after_ms,
            ),
            recv_keys: RecvKeys::new(recv_key),
            config: config.clone(),
            conn_id,
            next_packet_number: 1,
            replay: ReplayWindow::default(),
            ack_dirty: false,
            force_send: false,
            last_recv_ms: now_ms,
            last_send_ms: now_ms,
            reliable_out: BTreeMap::new(),
            reliable_count: 0,
            unreliable_out: BTreeMap::new(),
            next_unreliable_id: 1,
            unreliable_seq: BTreeMap::new(),
            recv: RecvChannels::new(
                config.max_message_bytes,
                config.max_fragments,
                config.max_reliable_queue,
            ),
            frag_size,
            sched_start: 0,
            bucket,
            rtt: RttEstimator::new(),
            aimd,
            events: VecDeque::new(),
            disconnect: None,
            sent_history: VecDeque::new(),
            max_ack_latest: 0,
            acked_total: 0,
            lost_total: 0,
            metrics,
        }
    }

    pub fn config(&self) -> &NetConfig {
        &self.config
    }

    pub fn connection_id(&self) -> ConnectionId {
        self.conn_id
    }

    pub fn pop_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    pub fn metrics(&self) -> SessionMetrics {
        let mut metrics = self.metrics;
        metrics.rtt_ms = self.rtt.latest_ms.unwrap_or(0.0).round() as u32;
        metrics.srtt_ms = self.rtt.srtt_ms.round() as u32;
        metrics.rttvar_ms = self.rtt.rttvar_ms.round() as u32;
        metrics.loss_permille = if self.acked_total + self.lost_total == 0 {
            0
        } else {
            ((self.lost_total * 1000) / (self.acked_total + self.lost_total)) as u32
        };
        metrics.rekeys = self.send_keys.rekeys();
        metrics.key_generation = self.send_keys.generation();
        metrics.snapshot_hz = self.aimd.hz();
        metrics
    }

    pub fn snapshot_hz(&self) -> u16 {
        self.aimd.hz()
    }

    pub fn last_recv_ms(&self) -> u64 {
        self.last_recv_ms
    }

    /// Forces an encrypted packet on the next poll even when there is nothing to acknowledge.
    pub fn kick(&mut self) {
        self.force_send = true;
    }

    pub fn is_closing(&self) -> bool {
        self.disconnect.is_some()
    }

    pub fn is_finished(&self, now_ms: u64) -> bool {
        self.disconnect.as_ref().is_some_and(|state| {
            now_ms.saturating_sub(state.started_ms) >= self.config.disconnect_linger_ms
        })
    }

    fn split(&self, data: &[u8]) -> Result<Vec<Vec<u8>>, Error> {
        if data.len() > self.config.max_message_bytes {
            return Err(Error::MessageTooLarge {
                len: data.len(),
                max: self.config.max_message_bytes,
            });
        }
        if data.is_empty() {
            return Ok(vec![Vec::new()]);
        }
        let count = data.len().div_ceil(self.frag_size);
        if count > self.config.max_fragments {
            return Err(Error::TooManyFragments {
                fragments: count,
                max: self.config.max_fragments,
            });
        }
        Ok(data
            .chunks(self.frag_size)
            .map(|chunk| chunk.to_vec())
            .collect())
    }

    pub fn send(
        &mut self,
        channel: Channel,
        priority: Priority,
        data: &[u8],
        now_ms: u64,
    ) -> Result<(), Error> {
        if self.disconnect.is_some() {
            return Err(Error::ChannelClosed);
        }
        match channel {
            Channel::Unreliable(lane) => {
                if self.unreliable_out.len() >= self.config.max_unreliable_queue {
                    return Err(Error::QueueFull);
                }
                let fragments = self.split(data)?;
                let seq = self.unreliable_seq.entry(lane).or_insert(0);
                let message_seq = *seq;
                *seq = seq.wrapping_add(1);
                let id = self.next_unreliable_id;
                self.next_unreliable_id += 1;
                self.unreliable_out.insert(
                    id,
                    UnreliableMessage {
                        channel: lane,
                        seq: message_seq,
                        total_len: data.len() as u32,
                        fragments,
                        next_send: 0,
                        priority,
                    },
                );
                self.metrics.unreliable_enqueued += 1;
                Ok(())
            }
            Channel::ReliableUnordered(lane) => {
                self.enqueue_reliable(1, lane, priority, data, now_ms)
            }
            Channel::ReliableOrdered(lane) => {
                self.enqueue_reliable(2, lane, priority, data, now_ms)
            }
        }
    }

    /// Replaces any unsent/unfinished unreliable messages on `lane` with a newer one.
    pub fn send_latest(
        &mut self,
        lane: u8,
        priority: Priority,
        data: &[u8],
        now_ms: u64,
    ) -> Result<(), Error> {
        if self.disconnect.is_some() {
            return Err(Error::ChannelClosed);
        }
        if self.unreliable_out.len() >= self.config.max_unreliable_queue {
            let before = self.unreliable_out.len();
            self.unreliable_out.retain(|_, msg| msg.channel != lane);
            if self.unreliable_out.len() == before {
                return Err(Error::QueueFull);
            }
        } else {
            self.unreliable_out.retain(|_, msg| msg.channel != lane);
        }
        self.send(Channel::Unreliable(lane), priority, data, now_ms)
    }

    fn enqueue_reliable(
        &mut self,
        kind: u8,
        lane: u8,
        priority: Priority,
        data: &[u8],
        _now_ms: u64,
    ) -> Result<(), Error> {
        if self.reliable_count >= self.config.max_reliable_queue {
            return Err(Error::QueueFull);
        }
        let fragments = self.split(data)?;
        let channel = self
            .reliable_out
            .entry((kind, lane))
            .or_insert_with(|| SendReliable {
                next_seq: 0,
                messages: BTreeMap::new(),
            });
        let seq = channel.next_seq;
        channel.next_seq = channel.next_seq.wrapping_add(1);
        channel.messages.insert(
            seq,
            ReliableMessage {
                total_len: data.len() as u32,
                fragments,
                next_send: 0,
                retransmit_at: None,
                priority,
            },
        );
        self.reliable_count += 1;
        self.metrics.reliable_enqueued += 1;
        Ok(())
    }

    pub fn disconnect(&mut self, code: u16, now_ms: u64) {
        if self.disconnect.is_some() {
            return;
        }
        self.reliable_out.clear();
        self.reliable_count = 0;
        self.unreliable_out.clear();
        self.disconnect = Some(DisconnectState {
            code,
            started_ms: now_ms,
            peer_seen: false,
            event_emitted: false,
        });
        self.force_send = true;
    }

    pub fn update(&mut self, now_ms: u64) {
        self.recv.cleanup(now_ms, self.config.reassembly_timeout_ms);
    }

    pub fn timed_out(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.last_recv_ms) >= self.config.idle_timeout_ms
    }

    fn rto_ms(&self) -> u64 {
        self.rtt.rto_ms(
            self.config.reliable_rto_min_ms,
            self.config.reliable_rto_max_ms,
        )
    }

    fn prepare_retransmits(&mut self, now_ms: u64) {
        let mut retransmits = 0u64;
        for channel in self.reliable_out.values_mut() {
            for message in channel.messages.values_mut() {
                if let Some(deadline) = message.retransmit_at {
                    if deadline <= now_ms {
                        message.next_send = 0;
                        message.retransmit_at = None;
                        retransmits += 1;
                    }
                }
            }
        }
        self.metrics.reliable_retransmits += retransmits;
    }

    fn has_sendable(&self, now_ms: u64) -> bool {
        if !self.unreliable_out.is_empty() {
            return true;
        }
        for channel in self.reliable_out.values() {
            for message in channel.messages.values() {
                if message.next_send < message.fragments.len() {
                    return true;
                }
                if message
                    .retransmit_at
                    .is_some_and(|deadline| deadline <= now_ms)
                {
                    return true;
                }
            }
        }
        false
    }

    fn deliver(&mut self, channel: Channel, data: Vec<u8>) -> Result<(), Error> {
        if self.events.len() >= self.config.max_receive_queue {
            return Err(Error::QueueFull);
        }
        self.events.push_back(Event::Message { channel, data });
        Ok(())
    }

    fn on_ack(&mut self, ack: AckBlock, now_ms: u64) {
        let advance = ack.latest > self.max_ack_latest;
        if advance {
            self.max_ack_latest = ack.latest;
        }
        let mut newly_acked_largest: Option<(u64, u64)> = None;
        let mut lost_this_ack = 0u64;
        let mut keep = VecDeque::with_capacity(self.sent_history.len());
        while let Some((number, sent_ms)) = self.sent_history.pop_front() {
            if ack.acked(number) {
                self.acked_total += 1;
                self.metrics.packets_acked += 1;
                if newly_acked_largest.is_none_or(|(largest, _)| number > largest) {
                    newly_acked_largest = Some((number, sent_ms));
                }
            } else if advance && number < ack.latest {
                lost_this_ack += 1;
                self.lost_total += 1;
                self.metrics.packets_lost += 1;
            } else {
                keep.push_back((number, sent_ms));
            }
        }
        self.sent_history = keep;
        if let Some((_, sent_ms)) = newly_acked_largest {
            let rtt = now_ms.saturating_sub(sent_ms) as f64;
            self.rtt.sample(rtt);
        }
        if self.rtt.has_sample() {
            self.aimd
                .observe(now_ms, self.rtt.srtt_ms.round() as u64, lost_this_ack > 0);
        }
    }

    fn on_reliable_acks(&mut self, acks: &[ReliableAck]) {
        for ack in acks {
            let Some(channel) = self.reliable_out.get_mut(&(ack.kind, ack.lane)) else {
                continue;
            };
            let before = channel.messages.len();
            channel.messages.retain(|seq, _| !ack.acked(*seq));
            let removed = before - channel.messages.len();
            self.reliable_count = self.reliable_count.saturating_sub(removed);
            self.metrics.reliable_acked += removed as u64;
        }
    }

    pub fn handle_datagram(&mut self, bytes: &[u8], now_ms: u64) -> Result<(), Error> {
        let _span = profile::span!("net.handle_datagram", profile::COLOR_GAME);
        let (header, ciphertext) = wire::decode_data(bytes)?;
        if header.conn_id != self.conn_id.0 {
            return Err(Error::Protocol("wrong connection id"));
        }
        if !self.replay.is_new(header.packet_number) {
            self.metrics.duplicates += 1;
            return Ok(());
        }
        let aad = &bytes[..DATA_HEADER_LEN];
        let plaintext =
            match self
                .recv_keys
                .open(header.key_generation, header.packet_number, aad, ciphertext)
            {
                Ok(plaintext) => plaintext,
                Err(err) => {
                    self.metrics.auth_failures += 1;
                    return Err(err);
                }
            };
        self.replay.mark(header.packet_number);
        self.ack_dirty = true;
        self.last_recv_ms = now_ms;
        self.metrics.packets_received += 1;
        self.metrics.bytes_received += bytes.len() as u64;

        let decoded = payload::decode(
            &plaintext,
            self.config.max_fragments,
            self.config.max_message_bytes,
        )?;
        if let Some(ack) = decoded.ack {
            self.on_ack(ack, now_ms);
        }
        self.on_reliable_acks(&decoded.reliable_acks);
        if let Some(code) = decoded.disconnect {
            let mut emit = false;
            if let Some(state) = self.disconnect.as_mut() {
                state.peer_seen = true;
                if !state.event_emitted {
                    state.event_emitted = true;
                    emit = true;
                }
            } else {
                self.disconnect = Some(DisconnectState {
                    code,
                    started_ms: now_ms,
                    peer_seen: true,
                    event_emitted: true,
                });
                self.reliable_out.clear();
                self.reliable_count = 0;
                self.unreliable_out.clear();
                self.force_send = true;
                emit = true;
            }
            if emit {
                let reason = if code == 0 {
                    DisconnectReason::PeerShutdown
                } else {
                    DisconnectReason::PeerClosed(code)
                };
                self.events.push_back(Event::Disconnected(reason));
            }
        }
        for fragment in decoded.fragments {
            let delivered = self.recv.push(fragment, now_ms)?;
            for item in delivered {
                self.deliver(item.channel, item.data)?;
            }
        }
        Ok(())
    }

    pub fn poll_transmit(&mut self, now_ms: u64) -> Result<Option<Vec<u8>>, Error> {
        let _span = profile::span!("net.poll_transmit", profile::COLOR_GAME);
        if self.disconnect.as_ref().is_some_and(|state| {
            now_ms.saturating_sub(state.started_ms) >= self.config.disconnect_linger_ms
        }) {
            return Ok(None);
        }
        self.prepare_retransmits(now_ms);
        let heartbeat_due = now_ms.saturating_sub(self.last_send_ms) >= self.config.heartbeat_ms;
        let had_reliable_acks = self.recv.has_dirty_reliable_acks();
        if !self.ack_dirty
            && !self.force_send
            && !heartbeat_due
            && !self.has_sendable(now_ms)
            && !had_reliable_acks
        {
            return Ok(None);
        }

        let ack = if self.ack_dirty || self.replay.ack_block().is_some() {
            self.replay.ack_block()
        } else {
            None
        };
        let disconnect_code = self.disconnect.as_ref().map(|state| state.code);

        let plaintext_limit = self
            .config
            .mtu
            .saturating_sub(DATA_HEADER_LEN)
            .saturating_sub(16);
        let fragment_reserve = 16 + self.frag_size;
        let max_acks =
            ((plaintext_limit.saturating_sub(24 + fragment_reserve)) / 14).min(MAX_RELIABLE_ACKS);
        let acks = if had_reliable_acks {
            self.recv.take_reliable_acks(max_acks)
        } else {
            Vec::new()
        };

        let base_overhead = 1
            + if ack.is_some() { 17 } else { 0 }
            + if disconnect_code.is_some() { 2 } else { 0 }
            + 1
            + acks.len() * 14
            + 2;

        let mut owned: Vec<OwnedMeta> = Vec::new();
        let mut used = base_overhead;
        let mut sent_fragments = false;
        let mut error: Option<Error> = None;

        if self.disconnect.is_none() {
            'fill: loop {
                let mut added_any = false;
                for offset in 0..6 {
                    let class = (self.sched_start + offset) % 6;
                    match self.take_fragment(
                        class,
                        now_ms,
                        plaintext_limit.saturating_sub(used),
                        &mut owned,
                        &mut used,
                    ) {
                        Ok(true) => {
                            added_any = true;
                            sent_fragments = true;
                            break;
                        }
                        Ok(false) => {}
                        Err(err) => {
                            error = Some(err);
                            break 'fill;
                        }
                    }
                }
                if !added_any {
                    break;
                }
            }
        }
        if let Some(err) = error {
            return Err(err);
        }
        if sent_fragments {
            self.sched_start = (self.sched_start + 1) % 6;
        }

        let has_payload =
            ack.is_some() || disconnect_code.is_some() || !acks.is_empty() || !owned.is_empty();
        if !has_payload && !heartbeat_due && !self.force_send {
            return Ok(None);
        }

        let wire_fragments: Vec<Fragment<'_>> = owned
            .iter()
            .map(|frag| Fragment {
                kind: frag.kind,
                lane: frag.lane,
                seq: frag.seq,
                total_len: frag.total_len,
                index: frag.index,
                count: frag.count,
                data: &frag.data,
            })
            .collect();
        let plaintext = payload::encode(ack, disconnect_code, &acks, &wire_fragments);
        if plaintext.len() > plaintext_limit {
            return Err(Error::Protocol("payload exceeds mtu"));
        }

        let packet_number = self.next_packet_number;
        let key_generation = self.send_keys.begin_packet(now_ms);
        let header = wire::DataHeader {
            conn_id: self.conn_id.0,
            packet_number,
            key_generation,
            flags: 0,
        };
        let header_bytes = wire::encode_data_header(header);
        let ciphertext = self
            .send_keys
            .seal(packet_number, &header_bytes, &plaintext)?;
        if header_bytes.len() + ciphertext.len() > self.config.mtu {
            return Err(Error::Protocol("datagram exceeds mtu"));
        }
        self.next_packet_number += 1;
        self.last_send_ms = now_ms;
        self.ack_dirty = false;
        self.force_send = false;
        self.metrics.packets_sent += 1;
        self.metrics.bytes_sent += (header_bytes.len() + ciphertext.len()) as u64;
        self.sent_history.push_back((packet_number, now_ms));
        while self.sent_history.len() > 1024 {
            self.sent_history.pop_front();
        }
        let mut datagram = Vec::with_capacity(header_bytes.len() + ciphertext.len());
        datagram.extend_from_slice(&header_bytes);
        datagram.extend_from_slice(&ciphertext);
        Ok(Some(datagram))
    }

    fn take_fragment(
        &mut self,
        class: usize,
        now_ms: u64,
        remaining: usize,
        out: &mut Vec<OwnedMeta>,
        used: &mut usize,
    ) -> Result<bool, Error> {
        let (reliable, priority) = match class {
            0 => (true, Priority::High),
            1 => (false, Priority::High),
            2 => (true, Priority::Normal),
            3 => (false, Priority::Normal),
            4 => (true, Priority::Low),
            _ => (false, Priority::Low),
        };
        if reliable {
            self.take_reliable_fragment(priority, now_ms, remaining, out, used)
        } else {
            self.take_unreliable_fragment(priority, now_ms, remaining, out, used)
        }
    }

    fn take_reliable_fragment(
        &mut self,
        priority: Priority,
        now_ms: u64,
        remaining: usize,
        out: &mut Vec<OwnedMeta>,
        used: &mut usize,
    ) -> Result<bool, Error> {
        let mut chosen: Option<((u8, u8), u32)> = None;
        for (&key, channel) in &self.reliable_out {
            for (&seq, message) in &channel.messages {
                if message.priority != priority || message.next_send >= message.fragments.len() {
                    continue;
                }
                let cost = 16 + message.fragments[message.next_send].len();
                if cost <= remaining {
                    chosen = Some((key, seq));
                    break;
                }
            }
            if chosen.is_some() {
                break;
            }
        }
        let Some((key, seq)) = chosen else {
            return Ok(false);
        };
        let cost = {
            let message = self
                .reliable_out
                .get(&key)
                .and_then(|channel| channel.messages.get(&seq))
                .ok_or(Error::Protocol("reliable message vanished"))?;
            let index = message.next_send;
            16 + message.fragments[index].len()
        };
        if priority != Priority::High && !self.bucket.try_consume(now_ms, cost + 32) {
            return Ok(false);
        }
        let rto = self.rto_ms();
        let (frag, finished) = {
            let message = self
                .reliable_out
                .get_mut(&key)
                .and_then(|channel| channel.messages.get_mut(&seq))
                .ok_or(Error::Protocol("reliable message vanished"))?;
            let index = message.next_send;
            let data = message.fragments[index].clone();
            let total = message.fragments.len() as u16;
            let frag = OwnedMeta {
                kind: key.0,
                lane: key.1,
                seq,
                total_len: message.total_len,
                index: index as u16,
                count: total,
                data,
            };
            message.next_send += 1;
            let finished = message.next_send == message.fragments.len();
            if finished {
                message.retransmit_at = Some(now_ms.saturating_add(rto));
            }
            (frag, finished)
        };
        let _ = finished;
        *used += cost;
        out.push(frag);
        Ok(true)
    }

    fn take_unreliable_fragment(
        &mut self,
        priority: Priority,
        now_ms: u64,
        remaining: usize,
        out: &mut Vec<OwnedMeta>,
        used: &mut usize,
    ) -> Result<bool, Error> {
        let mut chosen: Option<u64> = None;
        let mut cost_estimate = 0usize;
        for (&id, message) in &self.unreliable_out {
            if message.priority != priority || message.next_send >= message.fragments.len() {
                continue;
            }
            let cost = 16 + message.fragments[message.next_send].len();
            if cost <= remaining {
                chosen = Some(id);
                cost_estimate = cost;
                break;
            }
        }
        let Some(id) = chosen else {
            return Ok(false);
        };
        if priority != Priority::High && !self.bucket.try_consume(now_ms, cost_estimate + 32) {
            if priority == Priority::Low {
                self.unreliable_out.remove(&id);
                self.metrics.dropped_priority += 1;
            }
            return Ok(false);
        }
        let message = self
            .unreliable_out
            .get_mut(&id)
            .ok_or(Error::Protocol("unreliable message vanished"))?;
        let index = message.next_send;
        let data = message.fragments[index].clone();
        let frag = OwnedMeta {
            kind: 0,
            lane: message.channel,
            seq: message.seq,
            total_len: message.total_len,
            index: index as u16,
            count: message.fragments.len() as u16,
            data,
        };
        message.next_send += 1;
        if message.next_send == message.fragments.len() {
            self.unreliable_out.remove(&id);
        }
        *used += cost_estimate;
        out.push(frag);
        Ok(true)
    }
}

struct OwnedMeta {
    kind: u8,
    lane: u8,
    seq: u32,
    total_len: u32,
    index: u16,
    count: u16,
    data: Vec<u8>,
}

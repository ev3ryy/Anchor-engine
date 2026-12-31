//! Deterministic virtual network with virtual time: RTT, jitter, loss, duplication, bandwidth
//! and link blocking. Tests never sleep and never touch real sockets.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque};
use std::net::SocketAddr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkProfile {
    pub latency_ms: u32,
    pub jitter_ms: u32,
    pub loss_permille: u16,
    pub duplicate_permille: u16,
    /// 0 means unlimited.
    pub bandwidth_bytes_per_sec: u64,
}

impl LinkProfile {
    pub fn perfect() -> Self {
        Self::default()
    }

    pub fn with_latency(latency_ms: u32) -> Self {
        Self {
            latency_ms,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VirtualStats {
    pub sent: u64,
    pub delivered: u64,
    pub dropped: u64,
    pub duplicated: u64,
}

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range(&mut self, max_exclusive: u64) -> u64 {
        if max_exclusive == 0 {
            0
        } else {
            self.next_u64() % max_exclusive
        }
    }

    fn chance(&mut self, permille: u16) -> bool {
        if permille == 0 {
            false
        } else {
            self.range(1000) < u64::from(permille)
        }
    }
}

#[derive(Clone)]
struct Scheduled {
    deliver_at: u64,
    order: u64,
    from: SocketAddr,
    to: SocketAddr,
    data: Vec<u8>,
}

impl PartialEq for Scheduled {
    fn eq(&self, other: &Self) -> bool {
        self.deliver_at == other.deliver_at && self.order == other.order
    }
}

impl Eq for Scheduled {}

impl PartialOrd for Scheduled {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Scheduled {
    fn cmp(&self, other: &Self) -> Ordering {
        self.deliver_at
            .cmp(&other.deliver_at)
            .then_with(|| self.order.cmp(&other.order))
    }
}

pub struct VirtualNetwork {
    profile: LinkProfile,
    rng: Rng,
    queue: BinaryHeap<std::cmp::Reverse<Scheduled>>,
    ready: BTreeMap<SocketAddr, VecDeque<(SocketAddr, Vec<u8>)>>,
    next_tx_ms: BTreeMap<(SocketAddr, SocketAddr), u64>,
    blocked: BTreeSet<(SocketAddr, SocketAddr)>,
    order: u64,
    stats: VirtualStats,
}

impl VirtualNetwork {
    pub fn new(seed: u64, profile: LinkProfile) -> Self {
        Self {
            profile,
            rng: Rng::new(seed),
            queue: BinaryHeap::new(),
            ready: BTreeMap::new(),
            next_tx_ms: BTreeMap::new(),
            blocked: BTreeSet::new(),
            order: 0,
            stats: VirtualStats::default(),
        }
    }

    pub fn set_profile(&mut self, profile: LinkProfile) {
        self.profile = profile;
    }

    pub fn profile(&self) -> LinkProfile {
        self.profile
    }

    pub fn block(&mut self, from: SocketAddr, to: SocketAddr, blocked: bool) {
        if blocked {
            self.blocked.insert((from, to));
        } else {
            self.blocked.remove(&(from, to));
        }
    }

    pub fn stats(&self) -> VirtualStats {
        self.stats
    }

    fn schedule(&mut self, from: SocketAddr, to: SocketAddr, data: Vec<u8>, now_ms: u64) {
        let profile = self.profile;
        let bytes = data.len() as u64;
        let key = (from, to);
        let start = self
            .next_tx_ms
            .get(&key)
            .map(|next| (*next).max(now_ms))
            .unwrap_or(now_ms);
        let tx_ms = if profile.bandwidth_bytes_per_sec == 0 {
            0
        } else {
            (bytes * 1000).div_ceil(profile.bandwidth_bytes_per_sec)
        };
        let finish = start.saturating_add(tx_ms);
        self.next_tx_ms.insert(key, finish);
        let jitter = if profile.jitter_ms == 0 {
            0
        } else {
            self.rng.range(u64::from(profile.jitter_ms) + 1)
        };
        let deliver_at = finish
            .saturating_add(u64::from(profile.latency_ms))
            .saturating_add(jitter);
        let order = self.order;
        self.order += 1;
        self.queue.push(std::cmp::Reverse(Scheduled {
            deliver_at,
            order,
            from,
            to,
            data,
        }));
        self.stats.sent += 1;
    }

    pub fn send(&mut self, from: SocketAddr, to: SocketAddr, now_ms: u64, data: Vec<u8>) {
        if self.blocked.contains(&(from, to)) {
            self.stats.dropped += 1;
            return;
        }
        if self.rng.chance(self.profile.loss_permille) {
            self.stats.dropped += 1;
            return;
        }
        let duplicate = self.rng.chance(self.profile.duplicate_permille);
        self.schedule(from, to, data, now_ms);
        if duplicate {
            self.stats.duplicated += 1;
            let Some(last) = self.queue.peek().map(|item| item.0.clone()) else {
                return;
            };
            let extra = 1 + self.rng.range(u64::from(self.profile.jitter_ms.max(1)) + 1);
            let order = self.order;
            self.order += 1;
            self.queue.push(std::cmp::Reverse(Scheduled {
                deliver_at: last.deliver_at.saturating_add(extra),
                order,
                from: last.from,
                to: last.to,
                data: last.data,
            }));
        }
    }

    pub fn advance(&mut self, now_ms: u64) {
        while let Some(item) = self.queue.peek() {
            if item.0.deliver_at > now_ms {
                break;
            }
            let Some(packet) = self.queue.pop().map(|item| item.0) else {
                break;
            };
            self.ready
                .entry(packet.to)
                .or_default()
                .push_back((packet.from, packet.data));
            self.stats.delivered += 1;
        }
    }

    pub fn recv(&mut self, at: SocketAddr, now_ms: u64) -> Option<(SocketAddr, Vec<u8>)> {
        self.advance(now_ms);
        let queue = self.ready.get_mut(&at)?;
        let packet = queue.pop_front();
        if queue.is_empty() {
            self.ready.remove(&at);
        }
        packet
    }

    pub fn has_pending(&self) -> bool {
        !self.queue.is_empty() || self.ready.values().any(|queue| !queue.is_empty())
    }
}

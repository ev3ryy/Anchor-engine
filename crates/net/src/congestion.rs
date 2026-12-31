//! Byte pacing (token bucket) and adaptive snapshot rate (AIMD).

#[derive(Clone, Debug)]
pub struct TokenBucket {
    bytes_per_sec: u64,
    capacity_milli: u64,
    tokens_milli: u64,
    last_refill_ms: u64,
    dropped: u64,
}

impl TokenBucket {
    pub fn new(bytes_per_sec: u64, burst_bytes: u64, now_ms: u64) -> Self {
        let capacity_milli = burst_bytes.max(bytes_per_sec).saturating_mul(1000);
        Self {
            bytes_per_sec,
            capacity_milli,
            tokens_milli: capacity_milli,
            last_refill_ms: now_ms,
            dropped: 0,
        }
    }

    pub fn unlimited() -> Self {
        Self {
            bytes_per_sec: 0,
            capacity_milli: 0,
            tokens_milli: 0,
            last_refill_ms: 0,
            dropped: 0,
        }
    }

    pub fn is_unlimited(&self) -> bool {
        self.bytes_per_sec == 0
    }

    fn refill(&mut self, now_ms: u64) {
        if self.bytes_per_sec == 0 || now_ms <= self.last_refill_ms {
            return;
        }
        let elapsed = now_ms - self.last_refill_ms;
        let added = elapsed.saturating_mul(self.bytes_per_sec);
        self.tokens_milli = self
            .tokens_milli
            .saturating_add(added)
            .min(self.capacity_milli);
        self.last_refill_ms = now_ms;
    }

    pub fn try_consume(&mut self, now_ms: u64, bytes: usize) -> bool {
        if self.is_unlimited() {
            return true;
        }
        self.refill(now_ms);
        let cost = (bytes as u64).saturating_mul(1000);
        if self.tokens_milli >= cost {
            self.tokens_milli -= cost;
            true
        } else {
            false
        }
    }

    pub fn available_bytes(&mut self, now_ms: u64) -> u64 {
        if self.is_unlimited() {
            return u64::MAX;
        }
        self.refill(now_ms);
        self.tokens_milli / 1000
    }

    pub fn note_dropped(&mut self) {
        self.dropped += 1;
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

/// Additive-increase/multiplicative-decrease snapshot rate bounded by the configured range.
#[derive(Clone, Debug)]
pub struct Aimd {
    min_hz: u16,
    max_hz: u16,
    hz: u16,
    min_rtt_ms: Option<u64>,
    last_reduce_ms: Option<u64>,
    last_increase_ms: u64,
    reductions: u64,
    increases: u64,
}

impl Aimd {
    pub fn new(min_hz: u16, max_hz: u16, now_ms: u64) -> Self {
        let min_hz = min_hz.max(1);
        let max_hz = max_hz.max(min_hz);
        Self {
            min_hz,
            max_hz,
            hz: max_hz,
            min_rtt_ms: None,
            last_reduce_ms: None,
            last_increase_ms: now_ms,
            reductions: 0,
            increases: 0,
        }
    }

    pub fn hz(&self) -> u16 {
        self.hz
    }

    pub fn min_hz(&self) -> u16 {
        self.min_hz
    }

    pub fn max_hz(&self) -> u16 {
        self.max_hz
    }

    pub fn reductions(&self) -> u64 {
        self.reductions
    }

    pub fn increases(&self) -> u64 {
        self.increases
    }

    /// Feeds one RTT/loss observation. Loss or persistent queue growth halves the rate; a clean
    /// period restores one step per second.
    pub fn observe(&mut self, now_ms: u64, rtt_ms: u64, loss_detected: bool) {
        self.min_rtt_ms = Some(match self.min_rtt_ms {
            Some(min) => min.min(rtt_ms),
            None => rtt_ms,
        });
        let base = self.min_rtt_ms.unwrap_or(rtt_ms);
        let queue_growth = rtt_ms > base.saturating_add(base / 2 + 20);
        if loss_detected || queue_growth {
            let next = (self.hz / 2).max(self.min_hz);
            if next < self.hz {
                self.hz = next;
                self.reductions += 1;
            } else {
                self.hz = self.min_hz;
            }
            self.last_reduce_ms = Some(now_ms);
            return;
        }
        let since_reduce = self
            .last_reduce_ms
            .map(|at| now_ms.saturating_sub(at))
            .unwrap_or(now_ms.saturating_sub(self.last_increase_ms));
        let since_increase = now_ms.saturating_sub(self.last_increase_ms);
        if since_reduce >= 500 && since_increase >= 1_000 && self.hz < self.max_hz {
            self.hz += 1;
            self.increases += 1;
            self.last_increase_ms = now_ms;
        }
    }

    pub fn snapshot_interval_ticks(&self, tick_hz: u16) -> u16 {
        let tick_hz = tick_hz.max(1);
        ((tick_hz + self.hz - 1) / self.hz).max(1)
    }
}

//! Deterministic contiguous range planning. This is the seam for a future job
//! system; execution here is synchronous and never spawns threads.

use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangePlan {
    total: usize,
    max_shards: usize,
    ranges: Vec<Range<usize>>,
}

impl RangePlan {
    pub fn new(total: usize, max_shards: usize) -> Self {
        let max_shards = max_shards.max(1);
        let shard_count = max_shards.min(total);
        let mut ranges = Vec::with_capacity(shard_count);
        if shard_count > 0 {
            let base = total / shard_count;
            let remainder = total % shard_count;
            let mut start = 0usize;
            for shard in 0..shard_count {
                let len = base + usize::from(shard < remainder);
                let end = start + len;
                ranges.push(start..end);
                start = end;
            }
        }
        Self {
            total,
            max_shards,
            ranges,
        }
    }

    pub fn total(&self) -> usize {
        self.total
    }

    pub fn max_shards(&self) -> usize {
        self.max_shards
    }

    pub fn shard_count(&self) -> usize {
        self.ranges.len()
    }

    pub fn ranges(&self) -> &[Range<usize>] {
        &self.ranges
    }

    pub fn range(&self, shard: usize) -> Option<Range<usize>> {
        self.ranges.get(shard).cloned()
    }

    /// Runs `f` for every shard in `shard_range`, in ascending shard order.
    /// Out-of-range shard indices are ignored.
    pub fn run_range<F: FnMut(Range<usize>)>(&self, shard_range: Range<usize>, mut f: F) {
        let start = shard_range.start.min(self.ranges.len());
        let end = shard_range.end.min(self.ranges.len());
        if start >= end {
            return;
        }
        for range in &self.ranges[start..end] {
            f(range.clone());
        }
    }

    pub fn run_all<F: FnMut(Range<usize>)>(&self, f: F) {
        self.run_range(0..self.ranges.len(), f);
    }
}

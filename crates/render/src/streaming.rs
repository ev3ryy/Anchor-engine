use crate::texture::{TextureFormat, level_byte_count, level_extent};

pub const BASE_EXTENT: u32 = 256;
const MIN_TEXTURE_BUDGET: u64 = 512 * 1024 * 1024;
const MIN_HEADROOM: u64 = 384 * 1024 * 1024;

/// Smallest mip level whose larger extent is at most [`BASE_EXTENT`].
pub fn base_level(width: u32, height: u32, levels: u32) -> u32 {
    let mut level = 0;
    while level + 1 < levels {
        let (w, h) = level_extent(width, height, level);
        if w.max(h) <= BASE_EXTENT {
            break;
        }
        level += 1;
    }
    level
}

/// Compressed bytes of the mip tail `[from .. levels)`.
pub fn tail_bytes(
    format: TextureFormat,
    width: u32,
    height: u32,
    from: u32,
    levels: u32,
) -> u64 {
    let mut total = 0u64;
    for level in from..levels {
        let (w, h) = level_extent(width, height, level);
        total += level_byte_count(format, w, h) as u64;
    }
    total
}

pub fn texture_budget_target(
    driver_limit: u64,
    heap_size: u64,
    device_bytes: u64,
    texture_bytes: u64,
    override_mb: u32,
) -> u64 {
    let headroom = (heap_size / 20).max(MIN_HEADROOM);
    let engine_other = device_bytes.saturating_sub(texture_bytes);
    let floor = MIN_TEXTURE_BUDGET.min(driver_limit);
    let mut target = driver_limit
        .saturating_sub(engine_other)
        .saturating_sub(headroom)
        .clamp(floor, driver_limit);
    if override_mb > 0 {
        let cap = u64::from(override_mb).saturating_mul(1024 * 1024);
        target = target.min(cap);
    }
    target
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TextureStats {
    pub streaming: bool,
    pub heap_size: u64,
    pub driver_limit: u64,
    pub headroom: u64,
    pub engine_other: u64,
    pub target: u64,
    pub resident_bytes: u64,
    pub pinned_bytes: u64,
    pub resident_count: usize,
    pub pending_loads: u32,
    pub promotions: u32,
    pub demotions: u32,
    pub releases: u32,
}

pub struct Streaming {
    enabled: bool,
    override_mb: u32,
    driver_limit: u64,
    heap_size: u64,
    target: u64,
    headroom: u64,
    engine_other: u64,
    promotions: u32,
    demotions: u32,
    releases: u32,
}

impl Streaming {
    pub fn new(enabled: bool, override_mb: u32) -> Self {
        Self {
            enabled,
            override_mb,
            driver_limit: 0,
            heap_size: 0,
            target: 0,
            headroom: 0,
            engine_other: 0,
            promotions: 0,
            demotions: 0,
            releases: 0,
        }
    }

    pub fn configure(&mut self, enabled: bool, override_mb: u32) {
        self.enabled = enabled;
        self.override_mb = override_mb;
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_limits(&mut self, driver_limit: u64, heap_size: u64) {
        self.driver_limit = driver_limit;
        self.heap_size = heap_size;
    }

    pub fn refresh(&mut self, device_bytes: u64, texture_bytes: u64) {
        self.headroom = (self.heap_size / 20).max(MIN_HEADROOM);
        self.engine_other = device_bytes.saturating_sub(texture_bytes);
        self.target = texture_budget_target(
            self.driver_limit,
            self.heap_size,
            device_bytes,
            texture_bytes,
            self.override_mb,
        );
    }

    pub fn target_bytes(&self) -> u64 {
        self.target
    }

    pub fn note_promotion(&mut self) {
        self.promotions = self.promotions.saturating_add(1);
    }

    pub fn note_demotion(&mut self) {
        self.demotions = self.demotions.saturating_add(1);
    }

    pub fn note_release(&mut self) {
        self.releases = self.releases.saturating_add(1);
    }

    pub fn stats(
        &self,
        resident_bytes: u64,
        pinned_bytes: u64,
        resident_count: usize,
        pending_loads: u32,
    ) -> TextureStats {
        TextureStats {
            streaming: self.enabled,
            heap_size: self.heap_size,
            driver_limit: self.driver_limit,
            headroom: self.headroom,
            engine_other: self.engine_other,
            target: self.target,
            resident_bytes,
            pinned_bytes,
            resident_count,
            pending_loads,
            promotions: self.promotions,
            demotions: self.demotions,
            releases: self.releases,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_level_keeps_the_larger_extent_within_256() {
        assert_eq!(base_level(2048, 2048, 12), 3);
        assert_eq!(base_level(2048, 1024, 12), 3);
        assert_eq!(base_level(256, 128, 9), 0);
        assert_eq!(base_level(128, 128, 8), 0);
        assert_eq!(base_level(4096, 4096, 13), 4);
    }

    #[test]
    fn tail_bytes_shrink_geometrically() {
        let full = tail_bytes(TextureFormat::Bc7Srgb, 2048, 2048, 0, 12);
        let base = tail_bytes(TextureFormat::Bc7Srgb, 2048, 2048, 3, 12);
        let half = tail_bytes(TextureFormat::Bc7Srgb, 2048, 2048, 1, 12);
        assert!(full > 5_000_000 && full < 5_600_000, "{full}");
        assert!(base < 100_000, "{base}");
        assert!(full - half > 3_000_000);
    }

    #[test]
    fn budget_reserves_headroom_and_respects_the_override() {
        let heap = 8u64 * 1024 * 1024 * 1024;
        let target = texture_budget_target(heap, heap, 0, 0, 0);
        assert_eq!(target, heap - (heap / 20));
        let capped = texture_budget_target(heap, heap, 0, 0, 4096);
        assert_eq!(capped, 4096 * 1024 * 1024);
        let used = texture_budget_target(heap, heap, 1u64 << 30, 512u64 << 20, 0);
        assert_eq!(used, heap - (heap / 20) - (512u64 << 20));
    }

    #[test]
    fn override_below_minimum_is_still_honored() {
        let heap = 4u64 * 1024 * 1024 * 1024;
        let target = texture_budget_target(heap, heap, 0, 0, 256);
        assert_eq!(target, 256 * 1024 * 1024);
    }
}

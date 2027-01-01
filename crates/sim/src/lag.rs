//! Server-authoritative lag compensation history and hitscan resolution.
//!
//! The history is a preallocated ring of per-tick target hitboxes and dynamic occluder poses.
//! Records are immutable once committed: spawn/despawn remove a target from future queries,
//! teleport/shape change never rewrites past samples, and an epoch change clears the ring.
//! Resolution runs inside the fixed tick and allocates nothing: every lookup is an O(1) ring
//! slot index plus bounded slice scans. Not scriptable: lag compensation is a server network
//! mechanism and is never exposed to gameplay Lua.

use physics::Physics;
use scene::{CollisionLayer, Quat, Vec3};

use crate::NetId;
use crate::combat::{
    BlockReason, HitResult, HitShape, Hitbox, HitscanRequest, LagCompMode, ShotOutcome,
    normalize_quat,
};

const FIXED_ONE: i64 = 65_536;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LagConfig {
    /// Maximum rewind window in ticks. Default is 200 ms rounded up to 13 ticks at 64 Hz.
    pub max_rewind_ticks: u32,
    /// Extra history kept beyond the rewind window (default 64 ticks).
    pub extra_history_ticks: u32,
    /// Reject hits that current static geometry or a currently closed door fully covers.
    pub cover_guard: bool,
    pub max_targets: usize,
    pub max_hitboxes_per_target: usize,
    pub max_occluders: usize,
}

impl Default for LagConfig {
    fn default() -> Self {
        Self {
            max_rewind_ticks: 13,
            extra_history_ticks: 64,
            cover_guard: true,
            max_targets: 256,
            max_hitboxes_per_target: 8,
            max_occluders: 128,
        }
    }
}

impl LagConfig {
    pub fn history_capacity(&self) -> usize {
        (self.max_rewind_ticks as usize)
            .saturating_add(self.extra_history_ticks as usize)
            .saturating_add(2)
            .max(2)
    }

    fn normalized(mut self) -> Self {
        self.max_targets = self.max_targets.max(1);
        self.max_hitboxes_per_target = self.max_hitboxes_per_target.max(1);
        self.max_occluders = self.max_occluders.max(1);
        self
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LagMetrics {
    pub recorded_ticks: u64,
    pub target_hitboxes_recorded: u64,
    pub occluders_recorded: u64,
    pub dropped_hitboxes: u64,
    pub shots: u64,
    pub hits: u64,
    pub blocked_static: u64,
    pub blocked_occluder: u64,
    pub cover_guard_rejections: u64,
    pub rewind_clamped: u64,
    pub max_rewind_used_ticks: u32,
}

#[derive(Clone, Copy, Debug)]
struct TargetEntry {
    net_id: NetId,
    order: u32,
    hitbox: Hitbox,
}

#[derive(Clone, Copy, Debug)]
struct OccluderEntry {
    net_id: NetId,
    order: u32,
    shape: HitShape,
    position: Vec3,
    rotation: Quat,
}

struct LagSlot {
    tick: u64,
    valid: bool,
    targets: Vec<TargetEntry>,
    occluders: Vec<OccluderEntry>,
}

impl Default for LagSlot {
    fn default() -> Self {
        Self {
            tick: 0,
            valid: false,
            targets: Vec::new(),
            occluders: Vec::new(),
        }
    }
}

#[derive(Clone, Copy)]
struct SampleRef<'a> {
    targets: &'a [TargetEntry],
    occluders: &'a [OccluderEntry],
}

/// Ring of committed tick samples plus the live frame being filled by the current tick.
pub struct LagHistory {
    config: LagConfig,
    slots: Vec<LagSlot>,
    current_tick: u64,
    in_tick: bool,
    current_targets: Vec<TargetEntry>,
    current_occluders: Vec<OccluderEntry>,
    current_target_count: usize,
    target_order: u32,
    occluder_order: u32,
    current_dirty: bool,
    metrics: LagMetrics,
}

impl Default for LagHistory {
    fn default() -> Self {
        Self::new(LagConfig::default())
    }
}

impl LagHistory {
    pub fn new(config: LagConfig) -> Self {
        let config = config.normalized();
        let mut slots = Vec::with_capacity(config.history_capacity());
        for _ in 0..config.history_capacity() {
            slots.push(LagSlot::default());
        }
        Self {
            config,
            slots,
            current_tick: 0,
            in_tick: false,
            current_targets: Vec::new(),
            current_occluders: Vec::new(),
            current_target_count: 0,
            target_order: 0,
            occluder_order: 0,
            current_dirty: false,
            metrics: LagMetrics::default(),
        }
    }

    pub fn config(&self) -> &LagConfig {
        &self.config
    }

    /// Replaces the history configuration; changes clear the ring. Same config is a no-op.
    pub fn set_config(&mut self, config: LagConfig) {
        let config = config.normalized();
        if self.config == config {
            return;
        }
        self.config = config;
        self.slots.clear();
        self.slots.reserve(self.config.history_capacity());
        for _ in 0..self.config.history_capacity() {
            self.slots.push(LagSlot::default());
        }
        self.clear();
    }

    pub fn metrics(&self) -> LagMetrics {
        self.metrics
    }

    /// Clears all recorded samples and the live frame. Despawn/epoch resets use this.
    pub fn clear(&mut self) {
        for slot in &mut self.slots {
            slot.valid = false;
            slot.tick = 0;
            slot.targets.clear();
            slot.occluders.clear();
        }
        self.current_targets.clear();
        self.current_occluders.clear();
        self.current_target_count = 0;
        self.in_tick = false;
        self.current_dirty = false;
        self.target_order = 0;
        self.occluder_order = 0;
    }

    /// Starts a new live frame for `tick`. Called by [`crate::SimWorld`] before the tick runs.
    pub fn begin_tick(&mut self, tick: u64) {
        self.current_tick = tick;
        self.in_tick = true;
        self.current_targets.clear();
        self.current_occluders.clear();
        self.current_target_count = 0;
        self.target_order = 0;
        self.occluder_order = 0;
        self.current_dirty = false;
    }

    /// Commits the live frame as the immutable sample for `tick` and swaps it into the ring.
    pub fn commit_tick(&mut self, tick: u64) {
        if tick != self.current_tick {
            return;
        }
        self.ensure_sorted();
        if self.slots.is_empty() {
            return;
        }
        self.metrics.recorded_ticks += 1;
        self.metrics.target_hitboxes_recorded += self.current_targets.len() as u64;
        self.metrics.occluders_recorded += self.current_occluders.len() as u64;
        let index = (tick as usize) % self.slots.len();
        let Self {
            slots,
            current_targets,
            current_occluders,
            ..
        } = self;
        let slot = &mut slots[index];
        std::mem::swap(&mut slot.targets, current_targets);
        std::mem::swap(&mut slot.occluders, current_occluders);
        current_targets.clear();
        current_occluders.clear();
        slot.tick = tick;
        slot.valid = true;
        self.in_tick = false;
        self.current_target_count = 0;
    }

    /// Adds one hitbox for `net_id` in the live frame. Invalid or over-limit hitboxes are
    /// dropped and counted; the tick never panics on bad project data.
    pub fn push_target(&mut self, net_id: NetId, hitbox: Hitbox) -> bool {
        let Some(hitbox) = hitbox.sanitized() else {
            self.metrics.dropped_hitboxes += 1;
            return false;
        };
        let mut existing_target = false;
        let mut hitbox_count = 0usize;
        for entry in &self.current_targets {
            if entry.net_id == net_id {
                existing_target = true;
                hitbox_count += 1;
            }
        }
        if !existing_target && self.current_target_count >= self.config.max_targets {
            self.metrics.dropped_hitboxes += 1;
            return false;
        }
        if hitbox_count >= self.config.max_hitboxes_per_target {
            self.metrics.dropped_hitboxes += 1;
            return false;
        }
        if !existing_target {
            self.current_target_count += 1;
        }
        let order = self.target_order;
        self.target_order = self.target_order.wrapping_add(1);
        self.current_targets.push(TargetEntry {
            net_id,
            order,
            hitbox,
        });
        self.current_dirty = true;
        true
    }

    /// Adds one dynamic occluder (door, moving platform) pose to the live frame.
    pub fn push_occluder(
        &mut self,
        net_id: NetId,
        shape: HitShape,
        position: Vec3,
        rotation: Quat,
    ) -> bool {
        if !shape.is_valid()
            || !position.is_finite()
            || !rotation.is_finite()
            || rotation.length_squared() <= 1.0e-10
        {
            self.metrics.dropped_hitboxes += 1;
            return false;
        }
        let mut count_for_net = 0usize;
        for entry in &self.current_occluders {
            if entry.net_id == net_id {
                count_for_net += 1;
            }
        }
        if count_for_net >= self.config.max_hitboxes_per_target
            || self.current_occluders.len() >= self.config.max_occluders
        {
            self.metrics.dropped_hitboxes += 1;
            return false;
        }
        let order = self.occluder_order;
        self.occluder_order = self.occluder_order.wrapping_add(1);
        self.current_occluders.push(OccluderEntry {
            net_id,
            order,
            shape,
            position,
            rotation: normalize_quat(rotation),
        });
        self.current_dirty = true;
        true
    }

    /// Resolves one hitscan/melee ray against historical target hitboxes, current static
    /// geometry, historical dynamic occluders and the optional current-state `cover_guard`.
    pub fn resolve_hitscan(&mut self, request: &HitscanRequest, physics: &Physics) -> ShotOutcome {
        self.ensure_sorted();
        let (outcome, rewind_ticks, clamped) = self.resolve_inner(request, physics);
        self.metrics.shots += 1;
        if clamped {
            self.metrics.rewind_clamped += 1;
        }
        if rewind_ticks > self.metrics.max_rewind_used_ticks {
            self.metrics.max_rewind_used_ticks = rewind_ticks;
        }
        match outcome {
            ShotOutcome::Hit(_) => self.metrics.hits += 1,
            ShotOutcome::Blocked(BlockReason::StaticWorld) => self.metrics.blocked_static += 1,
            ShotOutcome::Blocked(BlockReason::Occluder) => self.metrics.blocked_occluder += 1,
            ShotOutcome::Blocked(BlockReason::CoverGuard) => {
                self.metrics.cover_guard_rejections += 1
            }
            ShotOutcome::Miss => {}
        }
        outcome
    }

    fn ensure_sorted(&mut self) {
        if !self.current_dirty {
            return;
        }
        self.current_targets
            .sort_unstable_by_key(|entry| (entry.net_id, entry.order));
        self.current_occluders
            .sort_unstable_by_key(|entry| (entry.net_id, entry.order));
        self.current_dirty = false;
    }

    fn sample(&self, tick: u64) -> Option<SampleRef<'_>> {
        if tick > self.current_tick {
            return None;
        }
        if self.in_tick && tick == self.current_tick {
            return Some(SampleRef {
                targets: &self.current_targets,
                occluders: &self.current_occluders,
            });
        }
        if self.slots.is_empty() {
            return None;
        }
        let slot = self.slots.get((tick as usize) % self.slots.len())?;
        (slot.valid && slot.tick == tick).then_some(SampleRef {
            targets: &slot.targets,
            occluders: &slot.occluders,
        })
    }

    fn resolve_inner(
        &self,
        request: &HitscanRequest,
        physics: &Physics,
    ) -> (ShotOutcome, u32, bool) {
        if !request.origin.is_finite()
            || !request.direction.is_finite()
            || !(request.max_distance.is_finite() && request.max_distance > 0.0)
        {
            return (ShotOutcome::Miss, 0, false);
        }
        let length = request.direction.length();
        if length <= f32::EPSILON {
            return (ShotOutcome::Miss, 0, false);
        }
        let direction = request.direction / length;
        let now_tick = self.current_tick;
        let now_fixed = fixed_of_tick(now_tick);
        let requested_fixed =
            i64::from(request.view_time.tick) * FIXED_ONE + i64::from(request.view_time.fraction);
        let (effective_fixed, rewind_ticks, clamped) = match request.lag_comp {
            LagCompMode::None => (now_fixed, 0, false),
            LagCompMode::TargetRewind { max_ticks } => {
                let rewind_limit = max_ticks.min(self.config.max_rewind_ticks) as u64;
                let earliest_tick = now_tick.saturating_sub(rewind_limit);
                let earliest_fixed = fixed_of_tick(earliest_tick);
                let effective = requested_fixed.clamp(earliest_fixed, now_fixed);
                let clamped = effective != requested_fixed;
                let delta = (now_fixed - effective).max(0);
                let ticks = ((delta + FIXED_ONE - 1) / FIXED_ONE) as u32;
                (effective, ticks, clamped)
            }
        };
        let floor_tick = (effective_fixed / FIXED_ONE).max(0) as u64;
        let fraction = (effective_fixed % FIXED_ONE).clamp(0, FIXED_ONE - 1) as u16;
        let Some(floor_sample) = self.sample(floor_tick) else {
            return (ShotOutcome::Miss, rewind_ticks, clamped);
        };
        let (ceil_sample, alpha) = if fraction == 0 {
            (floor_sample, 0.0)
        } else {
            let ceil_tick = floor_tick.saturating_add(1).min(now_tick);
            match self.sample(ceil_tick) {
                Some(sample) if ceil_tick > floor_tick => {
                    (sample, f32::from(fraction) / FIXED_ONE as f32)
                }
                _ => (floor_sample, 0.0),
            }
        };
        let current_sample = self.sample(now_tick).unwrap_or(floor_sample);

        let world_hit = physics
            .raycast(
                request.origin,
                direction,
                request.max_distance,
                Some(CollisionLayer::World),
            )
            .ok()
            .flatten()
            .map(|hit| hit.distance);

        let mut best: Option<HitResult> = None;
        let alive_targets = current_sample.targets;
        let mut cursor = 0usize;
        while cursor < alive_targets.len() {
            let net_id = alive_targets[cursor].net_id;
            while cursor < alive_targets.len() && alive_targets[cursor].net_id == net_id {
                cursor += 1;
            }
            if request.shooter == Some(net_id) {
                continue;
            }
            let floor_entries = target_range(floor_sample.targets, net_id);
            let ceil_entries = target_range(ceil_sample.targets, net_id);
            let count = floor_entries.len().max(ceil_entries.len());
            for index in 0..count {
                let hitbox = match (floor_entries.get(index), ceil_entries.get(index)) {
                    (Some(a), Some(b)) => interpolate_hitbox(a.hitbox, b.hitbox, alpha),
                    (Some(a), None) => a.hitbox,
                    (None, Some(b)) => b.hitbox,
                    (None, None) => continue,
                };
                let Some(distance) =
                    hitbox.ray_hit(request.origin, direction, request.max_distance)
                else {
                    continue;
                };
                let closer = best
                    .as_ref()
                    .is_none_or(|current| distance < current.distance);
                if closer {
                    best = Some(HitResult {
                        target: net_id,
                        zone: hitbox.zone,
                        multiplier: hitbox.multiplier,
                        distance,
                        point: request.origin + direction * distance,
                    });
                }
            }
        }
        let Some(hit) = best else {
            return (ShotOutcome::Miss, rewind_ticks, clamped);
        };
        if let Some(static_distance) = world_hit {
            if static_distance < hit.distance {
                return (
                    ShotOutcome::Blocked(BlockReason::StaticWorld),
                    rewind_ticks,
                    clamped,
                );
            }
        }
        if let Some(occluder_distance) = nearest_historical_occluder(
            floor_sample.occluders,
            ceil_sample.occluders,
            alpha,
            request.origin,
            direction,
            hit.distance,
        ) {
            if occluder_distance < hit.distance {
                return (
                    ShotOutcome::Blocked(BlockReason::Occluder),
                    rewind_ticks,
                    clamped,
                );
            }
        }
        if self.config.cover_guard {
            if let Some(current_distance) = nearest_current_occluder(
                current_sample.occluders,
                request.origin,
                direction,
                hit.distance,
            ) {
                if current_distance < hit.distance {
                    return (
                        ShotOutcome::Blocked(BlockReason::CoverGuard),
                        rewind_ticks,
                        clamped,
                    );
                }
            }
        }
        (ShotOutcome::Hit(hit), rewind_ticks, clamped)
    }
}

fn fixed_of_tick(tick: u64) -> i64 {
    (tick.min(i64::MAX as u64 / FIXED_ONE as u64) as i64) * FIXED_ONE
}

fn target_range(entries: &[TargetEntry], net_id: NetId) -> &[TargetEntry] {
    let start = entries.partition_point(|entry| entry.net_id < net_id);
    let end = entries.partition_point(|entry| entry.net_id <= net_id);
    &entries[start..end]
}

fn interpolate_hitbox(a: Hitbox, b: Hitbox, alpha: f32) -> Hitbox {
    let nearest = alpha < 0.5;
    let shape = if a.shape == b.shape {
        a.shape
    } else if nearest {
        a.shape
    } else {
        b.shape
    };
    let zone = if a.zone == b.zone || nearest {
        a.zone
    } else {
        b.zone
    };
    let multiplier = if a.multiplier == b.multiplier || nearest {
        a.multiplier
    } else {
        b.multiplier
    };
    Hitbox {
        zone,
        multiplier,
        shape,
        position: a.position.lerp(b.position, alpha),
        rotation: normalize_quat(a.rotation.slerp(b.rotation, alpha)),
    }
}

fn occluder_pose(a: &OccluderEntry, b: &OccluderEntry, alpha: f32) -> (HitShape, Vec3, Quat) {
    let nearest = alpha < 0.5;
    let shape = if a.shape == b.shape {
        a.shape
    } else if nearest {
        a.shape
    } else {
        b.shape
    };
    (
        shape,
        a.position.lerp(b.position, alpha),
        normalize_quat(a.rotation.slerp(b.rotation, alpha)),
    )
}

fn test_occluder(
    shape: HitShape,
    position: Vec3,
    rotation: Quat,
    origin: Vec3,
    direction: Vec3,
    max_distance: f32,
    best: &mut Option<f32>,
) {
    if let Some(distance) = shape.ray_hit(origin, direction, max_distance, position, rotation) {
        if best.is_none_or(|current| distance < current) {
            *best = Some(distance);
        }
    }
}

fn nearest_historical_occluder(
    floor: &[OccluderEntry],
    ceil: &[OccluderEntry],
    alpha: f32,
    origin: Vec3,
    direction: Vec3,
    max_distance: f32,
) -> Option<f32> {
    let mut best = None;
    let mut i = 0usize;
    let mut j = 0usize;
    while i < floor.len() || j < ceil.len() {
        match (floor.get(i), ceil.get(j)) {
            (Some(a), Some(b)) => {
                let key_a = (a.net_id, a.order);
                let key_b = (b.net_id, b.order);
                if key_a < key_b {
                    test_occluder(
                        a.shape,
                        a.position,
                        a.rotation,
                        origin,
                        direction,
                        max_distance,
                        &mut best,
                    );
                    i += 1;
                } else if key_b < key_a {
                    test_occluder(
                        b.shape,
                        b.position,
                        b.rotation,
                        origin,
                        direction,
                        max_distance,
                        &mut best,
                    );
                    j += 1;
                } else {
                    let (shape, position, rotation) = occluder_pose(a, b, alpha);
                    test_occluder(
                        shape,
                        position,
                        rotation,
                        origin,
                        direction,
                        max_distance,
                        &mut best,
                    );
                    i += 1;
                    j += 1;
                }
            }
            (Some(a), None) => {
                test_occluder(
                    a.shape,
                    a.position,
                    a.rotation,
                    origin,
                    direction,
                    max_distance,
                    &mut best,
                );
                i += 1;
            }
            (None, Some(b)) => {
                test_occluder(
                    b.shape,
                    b.position,
                    b.rotation,
                    origin,
                    direction,
                    max_distance,
                    &mut best,
                );
                j += 1;
            }
            (None, None) => break,
        }
    }
    best
}

fn nearest_current_occluder(
    entries: &[OccluderEntry],
    origin: Vec3,
    direction: Vec3,
    max_distance: f32,
) -> Option<f32> {
    let mut best = None;
    for entry in entries {
        test_occluder(
            entry.shape,
            entry.position,
            entry.rotation,
            origin,
            direction,
            max_distance,
            &mut best,
        );
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::{BlockReason, HitShape, Hitbox, HitscanRequest, LagCompMode, ShotOutcome};
    use crate::{NetId, ViewTime};
    use physics::{Physics, PhysicsSettings};

    fn physics() -> Physics {
        Physics::new(&PhysicsSettings {
            worker_threads: 1,
            ..PhysicsSettings::default()
        })
        .unwrap()
    }

    fn body_hitbox(position: Vec3) -> Hitbox {
        Hitbox {
            zone: 1,
            multiplier: 1.0,
            shape: HitShape::Capsule {
                half_height: 0.6,
                radius: 0.3,
            },
            position,
            rotation: Quat::IDENTITY,
        }
    }

    fn shoot(history: &mut LagHistory, physics: &Physics, view_tick: u32) -> ShotOutcome {
        let request = HitscanRequest {
            shooter: None,
            origin: Vec3::new(0.0, 1.0, 0.0),
            direction: Vec3::new(0.0, 0.0, -1.0),
            max_distance: 50.0,
            view_time: ViewTime::new(view_tick, 0),
            lag_comp: LagCompMode::TargetRewind { max_ticks: 13 },
        };
        history.resolve_hitscan(&request, physics)
    }

    #[test]
    fn interpolates_target_between_two_ticks() {
        let physics = physics();
        let mut history = LagHistory::new(LagConfig::default());
        history.begin_tick(10);
        history.push_target(NetId(2), body_hitbox(Vec3::new(0.0, 1.0, -4.0)));
        history.commit_tick(10);
        history.begin_tick(11);
        history.push_target(NetId(2), body_hitbox(Vec3::new(4.0, 1.0, -4.0)));
        history.commit_tick(11);

        // At tick 10.5 the target is at x = 2, which a ray along -Z from x = 2 hits.
        history.begin_tick(12);
        history.push_target(NetId(2), body_hitbox(Vec3::new(4.0, 1.0, -4.0)));
        let request = HitscanRequest {
            shooter: None,
            origin: Vec3::new(2.0, 1.0, 0.0),
            direction: Vec3::new(0.0, 0.0, -1.0),
            max_distance: 50.0,
            view_time: ViewTime::new(10, 0x8000),
            lag_comp: LagCompMode::TargetRewind { max_ticks: 13 },
        };
        let outcome = history.resolve_hitscan(&request, &physics);
        match outcome {
            ShotOutcome::Hit(hit) => {
                assert_eq!(hit.target, NetId(2));
                assert!((hit.distance - 3.7).abs() < 0.05, "hit={hit:?}");
            }
            other => panic!("expected interpolated hit, got {other:?}"),
        }
    }

    #[test]
    fn static_wall_blocks_even_when_target_history_has_line() {
        let mut physics = physics();
        let mut scene = scene::Scene::new();
        let wall = scene.spawn();
        scene
            .set_local_position(wall, Vec3::new(0.0, 1.0, -1.0))
            .unwrap();
        scene
            .insert(
                wall,
                scene::Collider {
                    shape: scene::ColliderShape::Box {
                        half_extent: Vec3::new(2.0, 2.0, 0.1),
                    },
                    layer: CollisionLayer::World,
                    ..scene::Collider::default()
                },
            )
            .unwrap();
        scene
            .insert(
                wall,
                scene::RigidBody {
                    motion: scene::MotionType::Static,
                    ..scene::RigidBody::default()
                },
            )
            .unwrap();
        physics.sync(&scene);
        let mut history = LagHistory::new(LagConfig::default());
        history.begin_tick(1);
        history.push_target(NetId(2), body_hitbox(Vec3::new(0.0, 1.0, -4.0)));
        history.commit_tick(1);
        history.begin_tick(2);
        history.push_target(NetId(2), body_hitbox(Vec3::new(0.0, 1.0, -4.0)));
        let outcome = shoot(&mut history, &physics, 1);
        assert_eq!(outcome, ShotOutcome::Blocked(BlockReason::StaticWorld));
    }

    #[test]
    fn despawned_target_and_non_rewound_action_use_the_current_frame() {
        let physics = physics();
        let mut history = LagHistory::new(LagConfig::default());
        history.begin_tick(1);
        history.push_target(NetId(2), body_hitbox(Vec3::new(0.0, 1.0, -4.0)));
        history.commit_tick(1);
        // Target moved to x = 4 at tick 2 and still exists.
        history.begin_tick(2);
        history.push_target(NetId(2), body_hitbox(Vec3::new(4.0, 1.0, -4.0)));
        history.commit_tick(2);
        let non_rewound = HitscanRequest {
            shooter: None,
            origin: Vec3::new(0.0, 1.0, 0.0),
            direction: Vec3::new(0.0, 0.0, -1.0),
            max_distance: 50.0,
            view_time: ViewTime::new(1, 0),
            lag_comp: LagCompMode::None,
        };
        history.begin_tick(3);
        history.push_target(NetId(2), body_hitbox(Vec3::new(4.0, 1.0, -4.0)));
        let outcome = history.resolve_hitscan(&non_rewound, &physics);
        assert_eq!(
            outcome,
            ShotOutcome::Miss,
            "non-predicted action does not rewind"
        );

        // Despawn: current frame has no target, old history must not hit it.
        let despawned = LagHistory::new(LagConfig::default());
        let mut despawned = despawned;
        despawned.begin_tick(1);
        despawned.push_target(NetId(2), body_hitbox(Vec3::new(0.0, 1.0, -4.0)));
        despawned.commit_tick(1);
        despawned.begin_tick(2);
        despawned.commit_tick(2);
        despawned.begin_tick(3);
        let request = HitscanRequest {
            shooter: None,
            origin: Vec3::new(0.0, 1.0, 0.0),
            direction: Vec3::new(0.0, 0.0, -1.0),
            max_distance: 50.0,
            view_time: ViewTime::new(1, 0),
            lag_comp: LagCompMode::TargetRewind { max_ticks: 13 },
        };
        let outcome = despawned.resolve_hitscan(&request, &physics);
        assert_eq!(outcome, ShotOutcome::Miss, "despawned target is removed");
    }

    #[test]
    fn cover_guard_rejects_target_covered_by_current_door() {
        let physics = physics();
        let mut history = LagHistory::new(LagConfig::default());
        history.begin_tick(1);
        history.push_target(NetId(2), body_hitbox(Vec3::new(0.0, 1.0, -4.0)));
        history.push_occluder(
            NetId(9),
            HitShape::Box {
                half_extents: Vec3::new(0.2, 2.0, 0.1),
            },
            Vec3::new(3.0, 1.0, -2.0),
            Quat::IDENTITY,
        );
        history.commit_tick(1);
        history.begin_tick(2);
        history.push_target(NetId(2), body_hitbox(Vec3::new(0.0, 1.0, -4.0)));
        history.push_occluder(
            NetId(9),
            HitShape::Box {
                half_extents: Vec3::new(0.2, 2.0, 0.1),
            },
            Vec3::new(0.0, 1.0, -2.0),
            Quat::IDENTITY,
        );
        let outcome = shoot(&mut history, &physics, 1);
        assert_eq!(outcome, ShotOutcome::Blocked(BlockReason::CoverGuard));

        let mut no_guard = LagHistory::new(LagConfig {
            cover_guard: false,
            ..LagConfig::default()
        });
        no_guard.begin_tick(1);
        no_guard.push_target(NetId(2), body_hitbox(Vec3::new(0.0, 1.0, -4.0)));
        no_guard.push_occluder(
            NetId(9),
            HitShape::Box {
                half_extents: Vec3::new(0.2, 2.0, 0.1),
            },
            Vec3::new(3.0, 1.0, -2.0),
            Quat::IDENTITY,
        );
        no_guard.commit_tick(1);
        no_guard.begin_tick(2);
        no_guard.push_target(NetId(2), body_hitbox(Vec3::new(0.0, 1.0, -4.0)));
        no_guard.push_occluder(
            NetId(9),
            HitShape::Box {
                half_extents: Vec3::new(0.2, 2.0, 0.1),
            },
            Vec3::new(0.0, 1.0, -2.0),
            Quat::IDENTITY,
        );
        let outcome = shoot(&mut no_guard, &physics, 1);
        assert!(matches!(outcome, ShotOutcome::Hit(_)));
    }
}

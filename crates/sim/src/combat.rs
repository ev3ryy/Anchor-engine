//! Shared combat geometry and action validation primitives.
//!
//! Hitboxes are plain shapes in world space, built by the project from the authoritative tick
//! animation/scene state. The engine owns ray tests, action cooldowns and lag-compensation
//! policies; it never picks a target or damage value from client input. Not scriptable: lag
//! compensation and hit resolution are server-authoritative network internals, never a Lua call.

use std::collections::BTreeMap;

use scene::{ColliderShape, Quat, Vec3};

use crate::{NetId, UserCmd};

const EPSILON: f32 = 1.0e-5;

/// Shape of one target hitbox in its local frame (origin at the hitbox position, capsule/box
/// aligned with local Y / local axes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HitShape {
    Sphere {
        radius: f32,
    },
    Capsule {
        /// Half of the cylindrical section; total capsules extend from `-half_height` to
        /// `+half_height` along local Y, excluding the caps.
        half_height: f32,
        radius: f32,
    },
    Box {
        half_extents: Vec3,
    },
}

impl HitShape {
    pub fn is_valid(self) -> bool {
        match self {
            Self::Sphere { radius } => radius.is_finite() && radius > 0.0,
            Self::Capsule {
                half_height,
                radius,
            } => half_height.is_finite() && half_height > 0.0 && radius.is_finite() && radius > 0.0,
            Self::Box { half_extents } => {
                half_extents.is_finite()
                    && half_extents.x > 0.0
                    && half_extents.y > 0.0
                    && half_extents.z > 0.0
            }
        }
    }

    /// Converts a scene collider into an equivalent hit/occluder shape, scaled by the entity's
    /// world scale. Cylinders use the capsule approximation so ray tests stay exact and cheap.
    pub fn from_collider(shape: &ColliderShape, scale: Vec3) -> Option<Self> {
        if !scale.is_finite() {
            return None;
        }
        let scaled = shape.scaled_by(scale);
        let out = match scaled {
            ColliderShape::Box { half_extent } => Self::Box {
                half_extents: half_extent,
            },
            ColliderShape::Sphere { radius } => Self::Sphere { radius },
            ColliderShape::Capsule {
                half_height,
                radius,
            }
            | ColliderShape::Cylinder {
                half_height,
                radius,
            } => Self::Capsule {
                half_height,
                radius,
            },
            ColliderShape::Plane { .. } => return None,
        };
        out.is_valid().then_some(out)
    }

    /// Distance along `origin + unit_direction * t` to the shape placed at `position` and
    /// `rotation`, clipped to `max_distance`. `unit_direction` must already be normalized.
    pub fn ray_hit(
        self,
        origin: Vec3,
        unit_direction: Vec3,
        max_distance: f32,
        position: Vec3,
        rotation: Quat,
    ) -> Option<f32> {
        if !self.is_valid()
            || !origin.is_finite()
            || !unit_direction.is_finite()
            || !position.is_finite()
            || !rotation.is_finite()
            || !(max_distance.is_finite() && max_distance >= 0.0)
        {
            return None;
        }
        let inverse = normalize_quat(rotation).inverse();
        let local_origin = inverse * (origin - position);
        let local_direction = inverse * unit_direction;
        let distance = match self {
            Self::Sphere { radius } => {
                ray_sphere(local_origin, local_direction, Vec3::ZERO, radius)
            }
            Self::Capsule {
                half_height,
                radius,
            } => ray_capsule(local_origin, local_direction, half_height, radius),
            Self::Box { half_extents } => ray_box(local_origin, local_direction, half_extents),
        }?;
        (distance >= 0.0 && distance <= max_distance + EPSILON)
            .then_some(distance.clamp(0.0, max_distance))
    }
}

/// One hitbox of a lag-compensated target. `zone` is a project-defined region id (head, body,
/// limb, custom) and `multiplier` is the damage scale the project attaches to that zone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hitbox {
    pub zone: u16,
    pub multiplier: f32,
    pub shape: HitShape,
    pub position: Vec3,
    pub rotation: Quat,
}

impl Hitbox {
    pub fn is_valid(&self) -> bool {
        self.shape.is_valid()
            && self.position.is_finite()
            && self.rotation.is_finite()
            && self.rotation.length_squared() > 1.0e-10
            && self.multiplier.is_finite()
            && self.multiplier >= 0.0
    }

    pub fn sanitized(mut self) -> Option<Self> {
        if !self.is_valid() {
            return None;
        }
        self.rotation = normalize_quat(self.rotation);
        Some(self)
    }

    pub fn ray_hit(&self, origin: Vec3, unit_direction: Vec3, max_distance: f32) -> Option<f32> {
        self.shape.ray_hit(
            origin,
            unit_direction,
            max_distance,
            self.position,
            self.rotation,
        )
    }
}

/// How an action resolves targets relative to the command's validated view time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LagCompMode {
    /// Test targets at the current tick only.
    #[default]
    None,
    /// Rewind target hitboxes to the view time, limited to `max_ticks` into the past.
    TargetRewind { max_ticks: u32 },
}

/// Server-side hitscan/melee request. The origin and direction come from the shooter's
/// authoritative pose and the command angles; the client never supplies a target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitscanRequest {
    pub shooter: Option<NetId>,
    pub origin: Vec3,
    pub direction: Vec3,
    pub max_distance: f32,
    pub view_time: crate::ViewTime,
    pub lag_comp: LagCompMode,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitResult {
    pub target: NetId,
    pub zone: u16,
    pub multiplier: f32,
    pub distance: f32,
    pub point: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    /// Current static world geometry is in the way; static geometry is never rewound.
    StaticWorld,
    /// A dynamic occluder blocked the ray at the view time.
    Occluder,
    /// `cover_guard` rejected a hit that current geometry or a closed door fully covers.
    CoverGuard,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShotOutcome {
    Miss,
    Hit(HitResult),
    Blocked(BlockReason),
}

/// Per-actor/action cooldown bookkeeping in server ticks. Deterministic, never wall-clock.
#[derive(Clone, Debug, Default)]
pub struct ActionClock {
    next_ready: BTreeMap<(NetId, u16), u64>,
}

impl ActionClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.next_ready.clear();
    }

    pub fn remove_actor(&mut self, actor: NetId) {
        self.next_ready.retain(|(id, _), _| *id != actor);
    }

    pub fn ready_at(&self, actor: NetId, action: u16, tick: u64) -> bool {
        self.next_ready
            .get(&(actor, action))
            .is_none_or(|ready| tick >= *ready)
    }

    /// Starts `action` for `actor` at `tick` when its cooldown has elapsed and sets the next ready
    /// tick. Returns `false` while the action is still cooling down.
    pub fn try_start(&mut self, actor: NetId, action: u16, tick: u64, cooldown_ticks: u32) -> bool {
        if !self.ready_at(actor, action, tick) {
            return false;
        }
        self.next_ready.insert(
            (actor, action),
            tick.saturating_add(u64::from(cooldown_ticks)),
        );
        true
    }
}

impl UserCmd {
    /// Unit look direction from the sanitized command angles. Yaw 0 points toward -Z.
    pub fn look_direction(self) -> Vec3 {
        let yaw = self.yaw_radians();
        let pitch = self.pitch_radians();
        let horizontal = pitch.cos();
        Vec3::new(yaw.sin() * horizontal, pitch.sin(), -yaw.cos() * horizontal)
    }
}

pub(crate) fn normalize_quat(value: Quat) -> Quat {
    let length_squared = value.length_squared();
    if value.is_finite() && length_squared > 1.0e-10 {
        value / length_squared.sqrt()
    } else {
        Quat::IDENTITY
    }
}

fn ray_sphere(origin: Vec3, direction: Vec3, center: Vec3, radius: f32) -> Option<f32> {
    let offset = origin - center;
    let a = direction.length_squared();
    if a <= EPSILON {
        return None;
    }
    let b = 2.0 * offset.dot(direction);
    let c = offset.length_squared() - radius * radius;
    if c <= 0.0 {
        return Some(0.0);
    }
    let discriminant = b * b - 4.0 * a * c;
    if discriminant < 0.0 {
        return None;
    }
    let root = discriminant.sqrt();
    let t0 = (-b - root) / (2.0 * a);
    let t1 = (-b + root) / (2.0 * a);
    if t0 >= 0.0 {
        Some(t0)
    } else if t1 >= 0.0 {
        Some(0.0)
    } else {
        None
    }
}

fn ray_capsule(origin: Vec3, direction: Vec3, half_height: f32, radius: f32) -> Option<f32> {
    // Inside the swept sphere around the segment.
    let closest = closest_point_on_segment(
        origin,
        Vec3::new(0.0, -half_height, 0.0),
        Vec3::new(0.0, half_height, 0.0),
    );
    if (origin - closest).length_squared() <= radius * radius {
        return Some(0.0);
    }
    let mut best: Option<f32> = None;
    // Cylindrical body between the caps.
    let a = direction.x * direction.x + direction.z * direction.z;
    if a > EPSILON {
        let b = 2.0 * (origin.x * direction.x + origin.z * direction.z);
        let c = origin.x * origin.x + origin.z * origin.z - radius * radius;
        let discriminant = b * b - 4.0 * a * c;
        if discriminant >= 0.0 {
            let root = discriminant.sqrt();
            for t in [(-b - root) / (2.0 * a), (-b + root) / (2.0 * a)] {
                if t >= 0.0 {
                    let y = origin.y + direction.y * t;
                    if y >= -half_height && y <= half_height {
                        update_min(&mut best, t);
                    }
                }
            }
        }
    }
    for cap in [
        Vec3::new(0.0, -half_height, 0.0),
        Vec3::new(0.0, half_height, 0.0),
    ] {
        if let Some(t) = ray_sphere(origin, direction, cap, radius) {
            update_min(&mut best, t);
        }
    }
    best
}

fn ray_box(origin: Vec3, direction: Vec3, half_extents: Vec3) -> Option<f32> {
    let mut t_min = 0.0f32;
    let mut t_max = f32::INFINITY;
    for index in 0..3 {
        let o = component(origin, index);
        let d = component(direction, index);
        let extent = component(half_extents, index);
        if d.abs() <= EPSILON {
            if o < -extent || o > extent {
                return None;
            }
            continue;
        }
        let inv = 1.0 / d;
        let mut t1 = (-extent - o) * inv;
        let mut t2 = (extent - o) * inv;
        if t1 > t2 {
            std::mem::swap(&mut t1, &mut t2);
        }
        t_min = t_min.max(t1);
        t_max = t_max.min(t2);
        if t_min > t_max {
            return None;
        }
    }
    if t_max < 0.0 {
        None
    } else {
        Some(t_min.max(0.0))
    }
}

fn component(value: Vec3, index: usize) -> f32 {
    match index {
        0 => value.x,
        1 => value.y,
        _ => value.z,
    }
}

fn closest_point_on_segment(point: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let segment = b - a;
    let length_squared = segment.length_squared();
    if length_squared <= EPSILON {
        return a;
    }
    let t = ((point - a).dot(segment) / length_squared).clamp(0.0, 1.0);
    a + segment * t
}

fn update_min(best: &mut Option<f32>, candidate: f32) {
    if candidate.is_finite() && best.is_none_or(|current| candidate < current) {
        *best = Some(candidate);
    }
}

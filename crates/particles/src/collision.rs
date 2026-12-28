use bytemuck::Zeroable;
use glam::{Quat, Vec3};
use scene::{CollisionLayer, Entity, Scene};

use crate::Error;
use crate::document::CollisionMode;
use crate::gpu::{
    COLLIDER_BOX, COLLIDER_CAPSULE, COLLIDER_CYLINDER, COLLIDER_PLANE, COLLIDER_SPHERE,
    ColliderCellPod, ColliderGpuData, ColliderGridPod, ColliderPod,
};

pub const COLLISION_SUBSTEP: f32 = 1.0 / 64.0;
pub const MAX_COLLISION_SUBSTEPS: u32 = 4;
pub const MAX_CONTACTS: usize = 8;
pub const DEFAULT_COLLISION_CELL_SIZE: f32 = 2.0;

const EPSILON: f32 = 1.0e-6;
/// Colliders whose grid footprint is larger than this are tested linearly instead of inserted
/// into every overlapped cell; this bounds memory and scene build time for huge arena boxes.
const MAX_CELLS_PER_COLLIDER: u64 = 4_096;
const MAX_GRID_CELL_ENTRIES: usize = 65_536;

pub fn collision_layer_bit(layer: CollisionLayer) -> u32 {
    match layer {
        CollisionLayer::World => 1,
        CollisionLayer::Prop => 2,
        CollisionLayer::Character => 4,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnalyticShape {
    /// Solid half-space `normal · p + constant < 0` in the collider's local frame; the normal
    /// points into empty space.
    Plane {
        normal: Vec3,
        constant: f32,
    },
    Sphere {
        radius: f32,
    },
    Box {
        half_extent: Vec3,
    },
    Capsule {
        half_height: f32,
        radius: f32,
    },
    Cylinder {
        half_height: f32,
        radius: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticCollider {
    pub shape: AnalyticShape,
    pub position: Vec3,
    pub rotation: Quat,
    pub layer: u32,
    pub entity: Option<Entity>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaneCollider {
    pub normal: Vec3,
    pub constant: f32,
    pub layer: u32,
    pub entity: Option<Entity>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KillPlane {
    pub normal: Vec3,
    pub offset: f32,
}

impl KillPlane {
    /// A particle at `position` is dead when it crosses into `normal · p + offset > 0`.
    pub fn kills(&self, position: Vec3) -> bool {
        self.normal.dot(position) + self.offset > 0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ColliderCell {
    key: [i32; 3],
    start: u32,
    count: u32,
}

#[derive(Clone, Debug)]
pub struct ColliderSnapshot {
    pub cell_size: f32,
    pub planes: Vec<PlaneCollider>,
    pub colliders: Vec<AnalyticCollider>,
    /// Indices into `colliders` for colliders too large for the grid; tested directly.
    large: Vec<u32>,
    cells: Vec<ColliderCell>,
    cell_indices: Vec<u32>,
    pending: Vec<(Entity, scene::Collider)>,
    scratch_cells: Vec<([i32; 3], u32)>,
}

impl Default for ColliderSnapshot {
    fn default() -> Self {
        Self {
            cell_size: DEFAULT_COLLISION_CELL_SIZE,
            planes: Vec::new(),
            colliders: Vec::new(),
            large: Vec::new(),
            cells: Vec::new(),
            cell_indices: Vec::new(),
            pending: Vec::new(),
            scratch_cells: Vec::new(),
        }
    }
}

impl ColliderSnapshot {
    pub fn is_empty(&self) -> bool {
        self.planes.is_empty() && self.colliders.is_empty()
    }

    /// Drops every collider while keeping the allocated buffers for the next rebuild.
    pub fn clear(&mut self) {
        self.planes.clear();
        self.colliders.clear();
        self.large.clear();
        self.cells.clear();
        self.cell_indices.clear();
        self.pending.clear();
        self.scratch_cells.clear();
    }

    fn begin(&mut self, cell_size: f32) {
        self.cell_size = if cell_size.is_finite() && cell_size > 0.01 {
            cell_size
        } else {
            DEFAULT_COLLISION_CELL_SIZE
        };
        self.planes.clear();
        self.colliders.clear();
        self.large.clear();
        self.cells.clear();
        self.cell_indices.clear();
        self.scratch_cells.clear();
    }

    fn push_collider(&mut self, collider: AnalyticCollider) {
        if !valid_collider(&collider) {
            return;
        }
        if let AnalyticShape::Plane { normal, constant } = collider.shape {
            let sharp = collider.rotation * normal;
            let length = sharp.length();
            if length <= EPSILON {
                return;
            }
            let plane_normal = sharp / length;
            let plane_constant = (constant - sharp.dot(collider.position)) / length;
            self.planes.push(PlaneCollider {
                normal: plane_normal,
                constant: plane_constant,
                layer: collider.layer,
                entity: collider.entity,
            });
            return;
        }
        let index = self.colliders.len() as u32;
        let (min, max) = collider_aabb(&collider);
        let low = cell_of(min, self.cell_size);
        let high = cell_of(max, self.cell_size);
        let span_x = u64::from((i64::from(high[0]) - i64::from(low[0]) + 1).max(0) as u64);
        let span_y = u64::from((i64::from(high[1]) - i64::from(low[1]) + 1).max(0) as u64);
        let span_z = u64::from((i64::from(high[2]) - i64::from(low[2]) + 1).max(0) as u64);
        let footprint = span_x.saturating_mul(span_y).saturating_mul(span_z);
        let fits = footprint <= MAX_CELLS_PER_COLLIDER
            && self
                .scratch_cells
                .len()
                .saturating_add(usize::try_from(footprint).unwrap_or(usize::MAX))
                <= MAX_GRID_CELL_ENTRIES;
        self.colliders.push(collider);
        if !fits {
            self.large.push(index);
            return;
        }
        for x in low[0]..=high[0] {
            for y in low[1]..=high[1] {
                for z in low[2]..=high[2] {
                    self.scratch_cells.push(([x, y, z], index));
                }
            }
        }
    }

    fn finish(&mut self) {
        self.scratch_cells.sort_unstable();
        let mut cursor = 0;
        while let Some(&(key, _)) = self.scratch_cells.get(cursor) {
            let start = self.cell_indices.len() as u32;
            while let Some(&(entry_key, index)) = self.scratch_cells.get(cursor) {
                if entry_key != key {
                    break;
                }
                self.cell_indices.push(index);
                cursor += 1;
            }
            self.cells.push(ColliderCell {
                key,
                start,
                count: self.cell_indices.len() as u32 - start,
            });
        }
    }

    pub fn from_colliders(
        cell_size: f32,
        colliders: impl IntoIterator<Item = AnalyticCollider>,
    ) -> Self {
        let mut snapshot = Self::default();
        snapshot.begin(cell_size);
        for collider in colliders {
            snapshot.push_collider(collider);
        }
        snapshot.finish();
        snapshot
    }

    pub fn from_scene(scene: &Scene, collision_layers: u32) -> Result<Self, Error> {
        let mut snapshot = Self::default();
        snapshot.rebuild_from_scene(scene, collision_layers)?;
        Ok(snapshot)
    }

    pub fn rebuild_from_scene(
        &mut self,
        scene: &Scene,
        collision_layers: u32,
    ) -> Result<(), Error> {
        self.pending.clear();
        for (entity, collider) in scene.iter::<scene::Collider>() {
            self.pending.push((entity, *collider));
        }
        let mut world_error = None;
        self.begin(DEFAULT_COLLISION_CELL_SIZE);
        self.pending
            .sort_unstable_by_key(|(entity, _)| entity.index());
        for index in 0..self.pending.len() {
            let (entity, collider) = self.pending[index];
            if collider.sensor || collision_layers & collision_layer_bit(collider.layer) == 0 {
                continue;
            }
            let world = match scene.world(entity) {
                Ok(world) => world,
                Err(err) => {
                    world_error = Some(err);
                    continue;
                }
            };
            let (scale, rotation, translation) = world.to_scale_rotation_translation();
            if !translation.is_finite() || !rotation.is_finite() || !scale.is_finite() {
                continue;
            }
            let rotation = normalize_quat(rotation);
            let shape_rotation = normalize_quat(rotation * collider.rotation);
            let origin = translation + rotation * (collider.offset * scale);
            let shape = match collider.shape.scaled_by(scale) {
                scene::ColliderShape::Plane { normal, constant } => {
                    AnalyticShape::Plane { normal, constant }
                }
                scene::ColliderShape::Sphere { radius } => AnalyticShape::Sphere { radius },
                scene::ColliderShape::Box { half_extent } => AnalyticShape::Box { half_extent },
                scene::ColliderShape::Capsule {
                    half_height,
                    radius,
                } => AnalyticShape::Capsule {
                    half_height,
                    radius,
                },
                scene::ColliderShape::Cylinder {
                    half_height,
                    radius,
                } => AnalyticShape::Cylinder {
                    half_height,
                    radius,
                },
            };
            self.push_collider(AnalyticCollider {
                shape,
                position: origin,
                rotation: shape_rotation,
                layer: collision_layer_bit(collider.layer),
                entity: Some(entity),
            });
        }
        self.finish();
        match world_error {
            Some(err) => Err(err.into()),
            None => Ok(()),
        }
    }

    /// Rebuilds the snapshot from a fixed-tick scene view, reusing its allocations.
    pub fn rebuild_from_tick_access(
        &mut self,
        scene: &scene::TickAccess<'_>,
        collision_layers: u32,
    ) -> Result<(), Error> {
        self.pending.clear();
        for (entity, collider) in scene.iter::<scene::Collider>() {
            self.pending.push((entity, *collider));
        }
        self.pending
            .sort_unstable_by_key(|(entity, _)| entity.index());
        let world_error = std::cell::Cell::new(None);
        self.begin(DEFAULT_COLLISION_CELL_SIZE);
        for index in 0..self.pending.len() {
            let (entity, collider) = self.pending[index];
            if collider.sensor || collision_layers & collision_layer_bit(collider.layer) == 0 {
                continue;
            }
            let world = match scene.world(entity) {
                Ok(world) => world,
                Err(err) => {
                    world_error.set(Some(err));
                    continue;
                }
            };
            let (scale, rotation, translation) = world.to_scale_rotation_translation();
            if !translation.is_finite() || !rotation.is_finite() || !scale.is_finite() {
                continue;
            }
            let rotation = normalize_quat(rotation);
            let shape_rotation = normalize_quat(rotation * collider.rotation);
            let origin = translation + rotation * (collider.offset * scale);
            let shape = match collider.shape.scaled_by(scale) {
                scene::ColliderShape::Plane { normal, constant } => {
                    AnalyticShape::Plane { normal, constant }
                }
                scene::ColliderShape::Sphere { radius } => AnalyticShape::Sphere { radius },
                scene::ColliderShape::Box { half_extent } => AnalyticShape::Box { half_extent },
                scene::ColliderShape::Capsule {
                    half_height,
                    radius,
                } => AnalyticShape::Capsule {
                    half_height,
                    radius,
                },
                scene::ColliderShape::Cylinder {
                    half_height,
                    radius,
                } => AnalyticShape::Cylinder {
                    half_height,
                    radius,
                },
            };
            self.push_collider(AnalyticCollider {
                shape,
                position: origin,
                rotation: shape_rotation,
                layer: collision_layer_bit(collider.layer),
                entity: Some(entity),
            });
        }
        self.finish();
        match world_error.take() {
            Some(err) => Err(err.into()),
            None => Ok(()),
        }
    }

    pub fn to_gpu_data(&self) -> ColliderGpuData {
        let plane_count = self.planes.len() as u32;
        let mut colliders = Vec::with_capacity(self.planes.len() + self.colliders.len());
        for plane in &self.planes {
            let mut pod = ColliderPod::zeroed();
            pod.kind = COLLIDER_PLANE;
            pod.layer = plane.layer;
            pod.half_extents = plane.normal.to_array();
            pod.constant = plane.constant;
            pod.rotation = [0.0, 0.0, 0.0, 1.0];
            colliders.push(pod);
        }
        let mut is_large = vec![false; self.colliders.len()];
        for &index in &self.large {
            if let Some(flag) = is_large.get_mut(index as usize) {
                *flag = true;
            }
        }
        let mut mapping = vec![u32::MAX; self.colliders.len()];
        for (index, collider) in self.colliders.iter().enumerate() {
            if is_large[index] {
                continue;
            }
            if let Some(pod) = collider_pod(collider) {
                mapping[index] = colliders.len() as u32;
                colliders.push(pod);
            }
        }
        let large_start = colliders.len() as u32;
        let mut large_count = 0u32;
        for (index, collider) in self.colliders.iter().enumerate() {
            if !is_large[index] {
                continue;
            }
            if let Some(pod) = collider_pod(collider) {
                mapping[index] = colliders.len() as u32;
                colliders.push(pod);
                large_count += 1;
            }
        }
        let mut cells = Vec::with_capacity(self.cells.len());
        let mut cell_indices = Vec::with_capacity(self.cell_indices.len());
        for cell in &self.cells {
            let start = cell_indices.len() as u32;
            let from = cell.start as usize;
            let to = from.saturating_add(cell.count as usize);
            if let Some(indices) = self.cell_indices.get(from..to) {
                for index in indices {
                    if let Some(&mapped) = mapping.get(*index as usize)
                        && mapped != u32::MAX
                    {
                        cell_indices.push(mapped);
                    }
                }
            }
            let count = cell_indices.len() as u32 - start;
            if count > 0 {
                cells.push(ColliderCellPod {
                    key: cell.key,
                    start,
                    count,
                    reserved: [0; 3],
                });
            }
        }
        let grid = ColliderGridPod {
            origin: [0.0; 3],
            cell_size: self.cell_size,
            inv_cell_size: 1.0 / self.cell_size,
            plane_count,
            cell_count: cells.len() as u32,
            index_count: cell_indices.len() as u32,
            collider_count: colliders.len() as u32,
            // [0] large_start, [1] large_count, [2] reserved.
            reserved: [large_start, large_count, 0],
        };
        ColliderGpuData {
            grid,
            cells,
            cell_indices,
            colliders,
        }
    }
}

fn collider_pod(collider: &AnalyticCollider) -> Option<ColliderPod> {
    let mut pod = ColliderPod::zeroed();
    let (entity_index, entity_generation) = entity_parts(collider.entity);
    pod.layer = collider.layer;
    pod.entity_index = entity_index;
    pod.entity_generation = entity_generation;
    pod.center = collider.position.to_array();
    pod.rotation = [
        collider.rotation.x,
        collider.rotation.y,
        collider.rotation.z,
        collider.rotation.w,
    ];
    match collider.shape {
        AnalyticShape::Plane { .. } => return None,
        AnalyticShape::Sphere { radius } => {
            pod.kind = COLLIDER_SPHERE;
            pod.radius = radius;
        }
        AnalyticShape::Box { half_extent } => {
            pod.kind = COLLIDER_BOX;
            pod.half_extents = half_extent.to_array();
        }
        AnalyticShape::Capsule {
            half_height,
            radius,
        } => {
            pod.kind = COLLIDER_CAPSULE;
            pod.radius = radius;
            pod.half_extents = [0.0, half_height, 0.0];
        }
        AnalyticShape::Cylinder {
            half_height,
            radius,
        } => {
            pod.kind = COLLIDER_CYLINDER;
            pod.radius = radius;
            pod.half_extents = [0.0, half_height, 0.0];
        }
    }
    Some(pod)
}

fn entity_parts(entity: Option<Entity>) -> (u32, u32) {
    match entity {
        Some(entity) => {
            let packed = entity.packed();
            (packed as u32, (packed >> 32) as u32)
        }
        None => (u32::MAX, 0),
    }
}

fn valid_collider(collider: &AnalyticCollider) -> bool {
    if !collider.position.is_finite()
        || !collider.rotation.is_finite()
        || collider.rotation.length_squared() <= EPSILON
    {
        return false;
    }
    match collider.shape {
        AnalyticShape::Plane { normal, constant } => {
            normal.is_finite() && normal.length_squared() > EPSILON && constant.is_finite()
        }
        AnalyticShape::Sphere { radius } => radius.is_finite() && radius >= 0.0,
        AnalyticShape::Box { half_extent } => {
            half_extent.is_finite() && half_extent.min_element() >= 0.0
        }
        AnalyticShape::Capsule {
            half_height,
            radius,
        }
        | AnalyticShape::Cylinder {
            half_height,
            radius,
        } => half_height.is_finite() && radius.is_finite() && half_height >= 0.0 && radius >= 0.0,
    }
}

fn normalize_quat(rotation: Quat) -> Quat {
    if rotation.length_squared() > EPSILON {
        rotation.normalize()
    } else {
        Quat::IDENTITY
    }
}

fn collider_aabb(collider: &AnalyticCollider) -> (Vec3, Vec3) {
    let rotation = normalize_quat(collider.rotation);
    let extent = match collider.shape {
        AnalyticShape::Plane { .. } => Vec3::ZERO,
        AnalyticShape::Sphere { radius } => Vec3::splat(radius),
        AnalyticShape::Box { half_extent } => {
            (rotation * Vec3::X).abs() * half_extent.x
                + (rotation * Vec3::Y).abs() * half_extent.y
                + (rotation * Vec3::Z).abs() * half_extent.z
        }
        AnalyticShape::Capsule {
            half_height,
            radius,
        }
        | AnalyticShape::Cylinder {
            half_height,
            radius,
        } => (rotation * Vec3::Y).abs() * half_height + Vec3::splat(radius),
    };
    (collider.position - extent, collider.position + extent)
}

fn cell_of(value: Vec3, cell_size: f32) -> [i32; 3] {
    [
        (value.x / cell_size)
            .floor()
            .clamp(-1_000_000.0, 1_000_000.0) as i32,
        (value.y / cell_size)
            .floor()
            .clamp(-1_000_000.0, 1_000_000.0) as i32,
        (value.z / cell_size)
            .floor()
            .clamp(-1_000_000.0, 1_000_000.0) as i32,
    ]
}

#[derive(Clone, Debug, Default)]
pub struct CollisionScratch {
    candidates: Vec<u32>,
    outcome: CollisionOutcome,
}

impl CollisionScratch {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            candidates: Vec::with_capacity(capacity),
            outcome: CollisionOutcome::default(),
        }
    }

    pub(crate) fn memory_bytes(&self) -> usize {
        self.candidates.capacity() * std::mem::size_of::<u32>()
            + std::mem::size_of::<CollisionOutcome>()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollisionParams {
    pub mode: CollisionMode,
    pub restitution: f32,
    pub friction: f32,
    pub max_contacts: u8,
}

impl Default for CollisionParams {
    fn default() -> Self {
        Self {
            mode: CollisionMode::Bounce,
            restitution: 0.0,
            friction: 0.0,
            max_contacts: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContactReason {
    Bounce,
    Kill,
    KillPlane,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contact {
    pub entity: Option<Entity>,
    pub position: Vec3,
    pub normal: Vec3,
    pub velocity_before: Vec3,
    pub reason: ContactReason,
}

const EMPTY_CONTACT: Contact = Contact {
    entity: None,
    position: Vec3::ZERO,
    normal: Vec3::ZERO,
    velocity_before: Vec3::ZERO,
    reason: ContactReason::Bounce,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollisionOutcome {
    pub position: Vec3,
    pub velocity: Vec3,
    pub killed: bool,
    contact_count: u8,
    contacts: [Contact; MAX_CONTACTS],
}

impl Default for CollisionOutcome {
    fn default() -> Self {
        Self::empty(Vec3::ZERO, Vec3::ZERO)
    }
}

impl CollisionOutcome {
    fn empty(position: Vec3, velocity: Vec3) -> Self {
        Self {
            position,
            velocity,
            killed: false,
            contact_count: 0,
            contacts: [EMPTY_CONTACT; MAX_CONTACTS],
        }
    }

    fn reset(&mut self, position: Vec3, velocity: Vec3) {
        self.position = position;
        self.velocity = velocity;
        self.killed = false;
        self.contact_count = 0;
    }

    pub fn contacts(&self) -> &[Contact] {
        &self.contacts[..self.contact_count as usize]
    }

    fn push_contact(&mut self, contact: Contact) {
        if let Some(slot) = self.contacts.get_mut(self.contact_count as usize) {
            *slot = contact;
            self.contact_count += 1;
        }
    }
}

/// Splits a step into at most four substeps no longer than [`COLLISION_SUBSTEP`]; excess time is
/// dropped so a slow particle cannot tunnel through thin shapes.
pub fn substep_plan(dt: f32) -> (u32, f32) {
    if !dt.is_finite() || dt <= 0.0 {
        return (0, 0.0);
    }
    if dt <= COLLISION_SUBSTEP {
        return (1, dt);
    }
    let requested = (dt / COLLISION_SUBSTEP).ceil().min(f32::from(u16::MAX));
    let steps = (requested as u32).clamp(1, MAX_COLLISION_SUBSTEPS);
    let step = (dt / steps as f32).min(COLLISION_SUBSTEP);
    (steps, step)
}

#[allow(clippy::too_many_arguments)]
pub fn collide_particle(
    snapshot: &ColliderSnapshot,
    scratch: &mut CollisionScratch,
    kill_planes: &[KillPlane],
    collision_layers: u32,
    params: &CollisionParams,
    mut position: Vec3,
    mut velocity: Vec3,
    radius: f32,
    dt: f32,
) -> CollisionOutcome {
    let mut outcome = CollisionOutcome::empty(position, velocity);
    let radius = if radius.is_finite() {
        radius.max(0.0)
    } else {
        0.0
    };
    let (steps, step) = substep_plan(dt);
    if steps == 0 {
        return outcome;
    }
    let max_contacts = (params.max_contacts as usize).min(MAX_CONTACTS);
    let mut contacts = 0usize;
    'substeps: for _ in 0..steps {
        position += velocity * step;
        if contacts < max_contacts && collision_layers != 0 && !snapshot.is_empty() {
            let mut params_remaining = *params;
            params_remaining.max_contacts = (max_contacts - contacts).min(MAX_CONTACTS) as u8;
            let hit = resolve_contacts(
                snapshot,
                scratch,
                collision_layers,
                &params_remaining,
                position,
                velocity,
                radius,
            );
            position = hit.position;
            velocity = hit.velocity;
            for contact in hit.contacts() {
                outcome.push_contact(*contact);
                contacts += 1;
            }
            if hit.killed {
                outcome.killed = true;
                break 'substeps;
            }
        }
        for plane in kill_planes {
            if plane.kills(position) {
                outcome.killed = true;
                if outcome.contact_count < MAX_CONTACTS as u8 {
                    outcome.push_contact(Contact {
                        entity: None,
                        position,
                        normal: -plane.normal,
                        velocity_before: velocity,
                        reason: ContactReason::KillPlane,
                    });
                }
                break 'substeps;
            }
        }
    }
    outcome.position = position;
    outcome.velocity = velocity;
    outcome
}

/// Resolves contacts at one position without integrating time or checking kill planes.
pub fn resolve_contacts(
    snapshot: &ColliderSnapshot,
    scratch: &mut CollisionScratch,
    collision_layers: u32,
    params: &CollisionParams,
    position: Vec3,
    velocity: Vec3,
    radius: f32,
) -> CollisionOutcome {
    *resolve_contacts_into(
        snapshot,
        scratch,
        collision_layers,
        params,
        position,
        velocity,
        radius,
    )
}

/// Same as [`resolve_contacts`], reusing the outcome storage in `scratch`.
#[inline(always)]
pub fn resolve_contacts_into<'a>(
    snapshot: &ColliderSnapshot,
    scratch: &'a mut CollisionScratch,
    collision_layers: u32,
    params: &CollisionParams,
    mut position: Vec3,
    mut velocity: Vec3,
    radius: f32,
) -> &'a CollisionOutcome {
    let CollisionScratch {
        candidates,
        outcome,
    } = scratch;
    outcome.reset(position, velocity);
    let radius = if radius.is_finite() {
        radius.max(0.0)
    } else {
        0.0
    };
    let restitution = params.restitution.clamp(0.0, 1.0);
    let friction = params.friction.clamp(0.0, 1.0);
    let max_contacts = (params.max_contacts as usize).min(MAX_CONTACTS);
    if max_contacts == 0 || collision_layers == 0 || snapshot.is_empty() {
        return outcome;
    }
    let mut contacts = 0usize;
    for plane in &snapshot.planes {
        if contacts >= max_contacts {
            break;
        }
        if collision_layers & plane.layer == 0 {
            continue;
        }
        let Some(hit) = detect_plane(position, radius, plane) else {
            continue;
        };
        let before = velocity;
        if params.mode == CollisionMode::Kill {
            outcome.killed = true;
            outcome.push_contact(Contact {
                entity: plane.entity,
                position: hit.point,
                normal: hit.normal,
                velocity_before: before,
                reason: ContactReason::Kill,
            });
            outcome.position = position;
            outcome.velocity = velocity;
            return outcome;
        }
        position += hit.normal * hit.penetration;
        velocity = bounce(velocity, hit.normal, restitution, friction);
        outcome.push_contact(Contact {
            entity: plane.entity,
            position: hit.point,
            normal: hit.normal,
            velocity_before: before,
            reason: ContactReason::Bounce,
        });
        contacts += 1;
    }
    if contacts < max_contacts && !snapshot.colliders.is_empty() {
        query_candidates(snapshot, candidates, position, radius);
        for index in candidates.iter() {
            if contacts >= max_contacts {
                break;
            }
            let Some(collider) = snapshot.colliders.get(*index as usize) else {
                continue;
            };
            if collision_layers & collider.layer == 0 {
                continue;
            }
            let Some(hit) = detect_collider(position, radius, collider) else {
                continue;
            };
            let before = velocity;
            if params.mode == CollisionMode::Kill {
                outcome.killed = true;
                outcome.push_contact(Contact {
                    entity: collider.entity,
                    position: hit.point,
                    normal: hit.normal,
                    velocity_before: before,
                    reason: ContactReason::Kill,
                });
                outcome.position = position;
                outcome.velocity = velocity;
                return outcome;
            }
            position += hit.normal * hit.penetration;
            velocity = bounce(velocity, hit.normal, restitution, friction);
            outcome.push_contact(Contact {
                entity: collider.entity,
                position: hit.point,
                normal: hit.normal,
                velocity_before: before,
                reason: ContactReason::Bounce,
            });
            contacts += 1;
        }
    }
    for index in snapshot.large.iter() {
        if contacts >= max_contacts {
            break;
        }
        let Some(collider) = snapshot.colliders.get(*index as usize) else {
            continue;
        };
        if collision_layers & collider.layer == 0 {
            continue;
        }
        let Some(hit) = detect_collider(position, radius, collider) else {
            continue;
        };
        let before = velocity;
        if params.mode == CollisionMode::Kill {
            outcome.killed = true;
            outcome.push_contact(Contact {
                entity: collider.entity,
                position: hit.point,
                normal: hit.normal,
                velocity_before: before,
                reason: ContactReason::Kill,
            });
            outcome.position = position;
            outcome.velocity = velocity;
            return outcome;
        }
        position += hit.normal * hit.penetration;
        velocity = bounce(velocity, hit.normal, restitution, friction);
        outcome.push_contact(Contact {
            entity: collider.entity,
            position: hit.point,
            normal: hit.normal,
            velocity_before: before,
            reason: ContactReason::Bounce,
        });
        contacts += 1;
    }
    outcome.position = position;
    outcome.velocity = velocity;
    outcome
}

#[inline]
fn query_candidates(
    snapshot: &ColliderSnapshot,
    candidates: &mut Vec<u32>,
    position: Vec3,
    radius: f32,
) {
    candidates.clear();
    let low = cell_of(position - Vec3::splat(radius), snapshot.cell_size);
    let high = cell_of(position + Vec3::splat(radius), snapshot.cell_size);
    for x in low[0]..=high[0] {
        for y in low[1]..=high[1] {
            for z in low[2]..=high[2] {
                let key = [x, y, z];
                if let Ok(cell_index) = snapshot.cells.binary_search_by_key(&key, |cell| cell.key) {
                    let cell = snapshot.cells[cell_index];
                    let start = cell.start as usize;
                    let end = start + cell.count as usize;
                    if let Some(indices) = snapshot.cell_indices.get(start..end) {
                        candidates.extend_from_slice(indices);
                    }
                }
            }
        }
    }
    if candidates.len() > 1 {
        candidates.sort_unstable();
        candidates.dedup();
    }
}

#[inline(always)]
fn bounce(velocity: Vec3, normal: Vec3, restitution: f32, friction: f32) -> Vec3 {
    let normal_speed = velocity.dot(normal);
    if normal_speed >= 0.0 {
        return velocity;
    }
    let tangent = velocity - normal * normal_speed;
    normal * (-normal_speed * restitution) + tangent * (1.0 - friction)
}

struct Hit {
    normal: Vec3,
    penetration: f32,
    point: Vec3,
}

#[inline(always)]
fn detect_plane(position: Vec3, radius: f32, plane: &PlaneCollider) -> Option<Hit> {
    let signed = plane.normal.dot(position) + plane.constant;
    if signed >= radius {
        return None;
    }
    Some(Hit {
        normal: plane.normal,
        penetration: radius - signed,
        point: position - plane.normal * signed,
    })
}

fn detect_collider(position: Vec3, radius: f32, collider: &AnalyticCollider) -> Option<Hit> {
    match collider.shape {
        AnalyticShape::Plane { .. } => None,
        AnalyticShape::Sphere {
            radius: shape_radius,
        } => {
            let delta = position - collider.position;
            let distance = delta.length();
            let sum = radius + shape_radius;
            if distance >= sum {
                return None;
            }
            let normal = if distance > EPSILON {
                delta / distance
            } else {
                Vec3::Y
            };
            Some(Hit {
                normal,
                penetration: sum - distance,
                point: collider.position + normal * shape_radius,
            })
        }
        AnalyticShape::Box { half_extent } => detect_box(position, radius, collider, half_extent),
        AnalyticShape::Capsule {
            half_height,
            radius: shape_radius,
        } => detect_capsule(position, radius, collider, half_height, shape_radius),
        AnalyticShape::Cylinder {
            half_height,
            radius: shape_radius,
        } => detect_cylinder(position, radius, collider, half_height, shape_radius),
    }
}

fn local_point(collider: &AnalyticCollider, position: Vec3) -> (Vec3, Quat) {
    let rotation = normalize_quat(collider.rotation);
    let local = rotation.conjugate() * (position - collider.position);
    (local, rotation)
}

fn detect_box(
    position: Vec3,
    radius: f32,
    collider: &AnalyticCollider,
    half_extent: Vec3,
) -> Option<Hit> {
    let (local, rotation) = local_point(collider, position);
    let clamped = Vec3::new(
        local.x.clamp(-half_extent.x, half_extent.x),
        local.y.clamp(-half_extent.y, half_extent.y),
        local.z.clamp(-half_extent.z, half_extent.z),
    );
    let delta = local - clamped;
    if delta.length_squared() > EPSILON * EPSILON {
        let distance = delta.length();
        if distance >= radius {
            return None;
        }
        let normal_local = delta / distance;
        let normal = (rotation * normal_local).normalize_or_zero();
        return Some(Hit {
            normal,
            penetration: radius - distance,
            point: collider.position + rotation * clamped,
        });
    }
    let distances = [
        half_extent.x - local.x.abs(),
        half_extent.y - local.y.abs(),
        half_extent.z - local.z.abs(),
    ];
    let (axis, distance) = distances
        .iter()
        .enumerate()
        .min_by(|left, right| left.1.total_cmp(right.1))
        .map(|(axis, distance)| (axis, *distance))?;
    let mut normal_local = Vec3::ZERO;
    let mut face = local;
    let sign = if local[axis] >= 0.0 { 1.0 } else { -1.0 };
    normal_local[axis] = sign;
    face[axis] = half_extent[axis] * sign;
    Some(Hit {
        normal: (rotation * normal_local).normalize_or_zero(),
        penetration: radius + distance.max(0.0),
        point: collider.position + rotation * face,
    })
}

fn detect_capsule(
    position: Vec3,
    radius: f32,
    collider: &AnalyticCollider,
    half_height: f32,
    shape_radius: f32,
) -> Option<Hit> {
    let (local, rotation) = local_point(collider, position);
    let segment = Vec3::new(0.0, local.y.clamp(-half_height, half_height), 0.0);
    let delta = local - segment;
    let distance = delta.length();
    let sum = radius + shape_radius;
    if distance >= sum {
        return None;
    }
    let normal_local = if distance > EPSILON {
        delta / distance
    } else {
        Vec3::X
    };
    Some(Hit {
        normal: (rotation * normal_local).normalize_or_zero(),
        penetration: sum - distance,
        point: collider.position + rotation * (segment + normal_local * shape_radius),
    })
}

fn detect_cylinder(
    position: Vec3,
    radius: f32,
    collider: &AnalyticCollider,
    half_height: f32,
    shape_radius: f32,
) -> Option<Hit> {
    let (local, rotation) = local_point(collider, position);
    let radial = Vec3::new(local.x, 0.0, local.z);
    let radial_length = radial.length();
    let inside_axial = local.y.abs() <= half_height;
    let inside_radial = radial_length <= shape_radius;
    if inside_axial && inside_radial {
        let side_distance = shape_radius - radial_length;
        let cap_distance = half_height - local.y.abs();
        if side_distance <= cap_distance {
            let direction = if radial_length > EPSILON {
                radial / radial_length
            } else {
                Vec3::X
            };
            let normal_local = Vec3::new(direction.x, 0.0, direction.z);
            let face = Vec3::new(
                normal_local.x * shape_radius,
                local.y,
                normal_local.z * shape_radius,
            );
            return Some(Hit {
                normal: (rotation * normal_local).normalize_or_zero(),
                penetration: radius + side_distance,
                point: collider.position + rotation * face,
            });
        }
        let sign = if local.y >= 0.0 { 1.0 } else { -1.0 };
        let normal_local = Vec3::Y * sign;
        let face = Vec3::new(local.x, sign * half_height, local.z);
        return Some(Hit {
            normal: (rotation * normal_local).normalize_or_zero(),
            penetration: radius + cap_distance,
            point: collider.position + rotation * face,
        });
    }
    let clamped_radial = if radial_length > shape_radius && radial_length > EPSILON {
        radial * (shape_radius / radial_length)
    } else {
        radial
    };
    let closest = Vec3::new(
        clamped_radial.x,
        local.y.clamp(-half_height, half_height),
        clamped_radial.z,
    );
    let delta = local - closest;
    let distance = delta.length();
    if distance >= radius {
        return None;
    }
    let normal_local = if distance > EPSILON {
        delta / distance
    } else if radial_length > EPSILON {
        Vec3::new(radial.x, 0.0, radial.z) / radial_length
    } else {
        Vec3::Y
    };
    Some(Hit {
        normal: (rotation * normal_local).normalize_or_zero(),
        penetration: radius - distance,
        point: collider.position + rotation * closest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;
    use std::f32::consts::FRAC_PI_2;

    fn collider(shape: AnalyticShape) -> AnalyticCollider {
        AnalyticCollider {
            shape,
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            layer: 1,
            entity: None,
        }
    }

    fn run(
        snapshot: &ColliderSnapshot,
        position: Vec3,
        velocity: Vec3,
        radius: f32,
        params: CollisionParams,
    ) -> CollisionOutcome {
        let mut scratch = CollisionScratch::default();
        collide_particle(
            snapshot,
            &mut scratch,
            &[],
            1,
            &params,
            position,
            velocity,
            radius,
            1.0 / 64.0,
        )
    }

    fn bounce_params(restitution: f32, friction: f32) -> CollisionParams {
        CollisionParams {
            mode: CollisionMode::Bounce,
            restitution,
            friction,
            max_contacts: 4,
        }
    }

    #[test]
    fn plane_and_kill_mode() {
        let snapshot = ColliderSnapshot::from_colliders(
            2.0,
            [collider(AnalyticShape::Plane {
                normal: Vec3::Y,
                constant: 0.0,
            })],
        );
        let out = run(
            &snapshot,
            Vec3::new(0.0, 0.05, 0.0),
            Vec3::new(0.0, -2.0, 0.5),
            0.1,
            bounce_params(0.5, 0.0),
        );
        assert!(!out.killed);
        assert!(out.position.y >= 0.1 - 1.0e-4);
        assert!(out.velocity.y > 0.0);
        assert_eq!(out.contacts().len(), 1);
        assert_eq!(out.contacts()[0].reason, ContactReason::Bounce);

        let mut kill = bounce_params(0.0, 0.0);
        kill.mode = CollisionMode::Kill;
        let killed = run(
            &snapshot,
            Vec3::new(0.0, 0.05, 0.0),
            Vec3::new(0.0, -1.0, 0.0),
            0.1,
            kill,
        );
        assert!(killed.killed);
        assert_eq!(killed.contacts()[0].reason, ContactReason::Kill);
    }

    #[test]
    fn sphere_and_cylinder_and_capsule_contacts() {
        let sphere = ColliderSnapshot::from_colliders(
            2.0,
            [collider(AnalyticShape::Sphere { radius: 1.0 })],
        );
        let out = run(
            &sphere,
            Vec3::new(1.1, 0.0, 0.0),
            Vec3::new(-2.0, 0.0, 0.0),
            0.2,
            bounce_params(0.0, 0.0),
        );
        assert!(out.position.x >= 1.2 - 1.0e-4);
        assert!(out.velocity.x >= 0.0);
        assert_eq!(out.contacts().len(), 1);

        let cylinder = ColliderSnapshot::from_colliders(
            2.0,
            [collider(AnalyticShape::Cylinder {
                half_height: 1.0,
                radius: 1.0,
            })],
        );
        let out = run(
            &cylinder,
            Vec3::new(1.05, 0.0, 0.0),
            Vec3::new(-2.0, 0.0, 0.0),
            0.1,
            bounce_params(0.0, 0.0),
        );
        assert!(out.position.x >= 1.1 - 1.0e-4);
        let top = run(
            &cylinder,
            Vec3::new(0.0, 1.05, 0.0),
            Vec3::new(0.0, -2.0, 0.0),
            0.1,
            bounce_params(0.0, 0.0),
        );
        assert!(top.position.y >= 1.1 - 1.0e-4);
        assert!(top.velocity.y >= 0.0);

        let capsule = ColliderSnapshot::from_colliders(
            2.0,
            [collider(AnalyticShape::Capsule {
                half_height: 1.0,
                radius: 0.5,
            })],
        );
        let out = run(
            &capsule,
            Vec3::new(0.55, 0.5, 0.0),
            Vec3::new(-2.0, 0.0, 0.0),
            0.1,
            bounce_params(0.0, 0.0),
        );
        assert!(out.position.x >= 0.6 - 1.0e-4);
        assert!(out.velocity.x >= 0.0);
    }

    #[test]
    fn box_handles_faces_edges_and_rotation() {
        let box_collider = AnalyticCollider {
            shape: AnalyticShape::Box {
                half_extent: Vec3::new(1.0, 0.5, 1.0),
            },
            position: Vec3::new(0.0, 0.0, 0.0),
            rotation: Quat::IDENTITY,
            layer: 1,
            entity: None,
        };
        let snapshot = ColliderSnapshot::from_colliders(2.0, [box_collider]);
        let top = run(
            &snapshot,
            Vec3::new(0.0, 0.55, 0.0),
            Vec3::new(0.0, -2.0, 0.0),
            0.1,
            bounce_params(0.0, 0.0),
        );
        assert!(top.position.y >= 0.6 - 1.0e-4);
        assert!(top.velocity.y >= 0.0);

        let inside = run(
            &snapshot,
            Vec3::new(0.9, 0.1, 0.1),
            Vec3::new(-5.0, 0.0, 0.0),
            0.1,
            bounce_params(0.0, 0.0),
        );
        assert!(inside.position.x >= 1.1 - 1.0e-4);
        assert!(inside.velocity.x >= 0.0);

        let rotated = ColliderSnapshot::from_colliders(
            2.0,
            [AnalyticCollider {
                shape: AnalyticShape::Box {
                    half_extent: Vec3::new(1.0, 0.25, 1.0),
                },
                position: Vec3::ZERO,
                rotation: Quat::from_rotation_z(FRAC_PI_2),
                layer: 1,
                entity: None,
            }],
        );
        let hit = run(
            &rotated,
            Vec3::new(0.3, 0.3, 0.0),
            Vec3::new(-2.0, 0.0, 0.0),
            0.1,
            bounce_params(0.0, 0.0),
        );
        assert!(
            hit.position.x >= 0.35 - 1.0e-4,
            "rotated box push {:?}",
            hit.position
        );
        assert!(hit.velocity.x >= 0.0);
    }

    #[test]
    fn max_contacts_caps_reported_contacts_and_kill_planes_work() {
        let colliders = [
            collider(AnalyticShape::Sphere { radius: 1.0 }),
            AnalyticCollider {
                shape: AnalyticShape::Sphere { radius: 1.0 },
                position: Vec3::new(0.5, 0.0, 0.0),
                ..collider(AnalyticShape::Sphere { radius: 1.0 })
            },
        ];
        let snapshot = ColliderSnapshot::from_colliders(2.0, colliders);
        let mut params = bounce_params(0.0, 0.0);
        params.max_contacts = 1;
        let out = run(
            &snapshot,
            Vec3::new(0.25, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 0.0),
            0.1,
            params,
        );
        assert_eq!(out.contacts().len(), 1);

        let mut scratch = CollisionScratch::default();
        let kill_planes = [KillPlane {
            normal: Vec3::NEG_Y,
            offset: -1.0,
        }];
        let killed = collide_particle(
            &ColliderSnapshot::default(),
            &mut scratch,
            &kill_planes,
            1,
            &params,
            Vec3::new(0.0, -1.5, 0.0),
            Vec3::new(0.0, -1.0, 0.0),
            0.1,
            1.0 / 64.0,
        );
        assert!(killed.killed);
        assert_eq!(killed.contacts()[0].reason, ContactReason::KillPlane);
    }

    #[test]
    fn degenerate_and_edge_cases_do_not_produce_nan() {
        let snapshot = ColliderSnapshot::from_colliders(
            2.0,
            [
                AnalyticCollider {
                    shape: AnalyticShape::Sphere { radius: 0.0 },
                    position: Vec3::ZERO,
                    rotation: Quat::IDENTITY,
                    layer: 1,
                    entity: None,
                },
                AnalyticCollider {
                    shape: AnalyticShape::Box {
                        half_extent: Vec3::ZERO,
                    },
                    position: Vec3::new(2.0, 0.0, 0.0),
                    rotation: Quat::IDENTITY,
                    layer: 1,
                    entity: None,
                },
                AnalyticCollider {
                    shape: AnalyticShape::Cylinder {
                        half_height: 0.0,
                        radius: 0.0,
                    },
                    position: Vec3::new(4.0, 0.0, 0.0),
                    rotation: Quat::IDENTITY,
                    layer: 1,
                    entity: None,
                },
            ],
        );
        let out = run(
            &snapshot,
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            0.1,
            bounce_params(0.0, 0.0),
        );
        assert!(out.position.is_finite() && out.velocity.is_finite());
        let (steps, step) = substep_plan(0.2);
        assert_eq!(steps, 4);
        assert!(step <= COLLISION_SUBSTEP + 1.0e-7);
        assert_eq!(substep_plan(0.0), (0, 0.0));
        assert_eq!(substep_plan(f32::NAN), (0, 0.0));
    }

    #[test]
    fn huge_colliders_use_the_linear_list_instead_of_exploding_the_grid() {
        let snapshot = ColliderSnapshot::from_colliders(
            2.0,
            [AnalyticCollider {
                shape: AnalyticShape::Box {
                    half_extent: Vec3::new(100_000.0, 1.0, 100_000.0),
                },
                position: Vec3::ZERO,
                rotation: Quat::IDENTITY,
                layer: 1,
                entity: None,
            }],
        );
        assert!(snapshot.cells.is_empty());
        assert_eq!(snapshot.large.len(), 1);
        let out = run(
            &snapshot,
            Vec3::new(0.0, -1.05, 0.0),
            Vec3::new(0.0, -2.0, 0.0),
            0.1,
            bounce_params(0.0, 0.0),
        );
        assert!(out.position.y <= -1.1 + 1.0e-4);
        assert!(out.velocity.is_finite());
        assert_eq!(out.contacts().len(), 1);
        let gpu = snapshot.to_gpu_data();
        assert_eq!(gpu.grid.reserved[1], 1);
        assert_eq!(gpu.grid.collider_count, 1);
    }

    #[test]
    fn scene_snapshot_skips_sensors_and_filters_layers() {
        let mut scene = Scene::new();
        let floor = scene.spawn();
        scene
            .insert(
                floor,
                scene::Collider {
                    shape: scene::ColliderShape::Box {
                        half_extent: Vec3::new(5.0, 0.5, 5.0),
                    },
                    layer: CollisionLayer::World,
                    ..scene::Collider::default()
                },
            )
            .unwrap();
        scene
            .set_local_position(floor, Vec3::new(0.0, -0.5, 0.0))
            .unwrap();
        let sensor = scene.spawn();
        scene
            .insert(
                sensor,
                scene::Collider {
                    shape: scene::ColliderShape::Sphere { radius: 1.0 },
                    sensor: true,
                    ..scene::Collider::default()
                },
            )
            .unwrap();
        scene.update();
        let snapshot = ColliderSnapshot::from_scene(&scene, 1).unwrap();
        assert_eq!(snapshot.planes.len(), 0);
        assert_eq!(snapshot.colliders.len(), 1);
        let snapshot = ColliderSnapshot::from_scene(&scene, 2).unwrap();
        assert!(snapshot.colliders.is_empty());
    }
}

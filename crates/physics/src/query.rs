use scene::{ColliderShape, CollisionLayer, Entity, Quat, RayHit, Vec3};

use crate::abi::*;
use crate::{encode_shape, entity_bits, layer_raw, status_error, Error, Physics};

impl Physics {
    fn run_query(&self, request: &AnchorPhysicsQuery, out: &mut [AnchorPhysicsHit]) -> Result<u32, Error> {
        let mut count = 0u32;
        let capacity = out.len().min(u32::MAX as usize) as u32;
        // SAFETY: backend state is live; request and out are valid for this synchronous call.
        let status = unsafe {
            (self.backend.ops.query_batch)(
                self.backend.state,
                request,
                1,
                out.as_mut_ptr(),
                capacity,
                &mut count,
            )
        };
        if status == OVERFLOW {
            return Err(Error::Overflow("physics query"));
        }
        if status != OK {
            return Err(status_error(status, "query"));
        }
        Ok(count)
    }

    fn single_query(&self, request: &AnchorPhysicsQuery) -> Result<Option<AnchorPhysicsHit>, Error> {
        let mut hit = AnchorPhysicsHit::default();
        let count = self.run_query(request, std::slice::from_mut(&mut hit))?;
        Ok((count > 0).then_some(hit))
    }

    /// The closest body `origin + direction * max_distance` meets, among bodies on `layer`.
    pub fn raycast(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
    ) -> Result<Option<RayHit>, Error> {
        self.raycast_with(origin, direction, max_distance, layer, false)
    }

    /// [`Self::raycast`] that also tests character capsules.
    pub fn raycast_including_characters(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
    ) -> Result<Option<RayHit>, Error> {
        self.raycast_with(origin, direction, max_distance, layer, true)
    }

    fn raycast_with(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
        include_characters: bool,
    ) -> Result<Option<RayHit>, Error> {
        if !(origin.is_finite() && direction.is_finite()) {
            return Err(Error::Invalid("ray is not finite"));
        }
        if !(max_distance.is_finite() && max_distance > 0.0) {
            return Err(Error::Invalid("ray length must be finite and positive"));
        }
        if direction.length() <= f32::EPSILON {
            return Err(Error::Invalid("ray direction is zero"));
        }
        let request = AnchorPhysicsQuery {
            struct_size: std::mem::size_of::<AnchorPhysicsQuery>() as u32,
            kind: QUERY_RAYCAST,
            layer: layer.map(layer_raw).unwrap_or(LAYER_ANY),
            include_characters: u32::from(include_characters),
            origin: origin.to_array(),
            direction: direction.to_array(),
            max_distance,
            ..AnchorPhysicsQuery::default()
        };
        self.hit_to_ray(self.single_query(&request)?)
    }

    fn hit_to_ray(&self, hit: Option<AnchorPhysicsHit>) -> Result<Option<RayHit>, Error> {
        let Some(hit) = hit else {
            return Ok(None);
        };
        if hit.flags & HIT_FOUND == 0 {
            return Ok(None);
        }
        let entity = Entity::unpacked(
            (u64::from(hit.entity_generation) << 32) | u64::from(hit.entity_index),
        );
        let Some(entity) = entity else {
            return Ok(None);
        };
        Ok(Some(RayHit {
            entity,
            point: Vec3::from_array(hit.point),
            normal: Vec3::from_array(hit.normal),
            distance: hit.distance,
        }))
    }

    /// Entities whose collider overlaps a sphere at `center`, appended to `out` in ascending
    /// [`Entity`] order and without duplicates.
    pub fn overlaps_sphere(
        &self,
        center: Vec3,
        radius: f32,
        layer: Option<CollisionLayer>,
        out: &mut Vec<Entity>,
    ) -> Result<(), Error> {
        self.overlaps_sphere_with(center, radius, layer, false, out)
    }

    /// [`Self::overlaps_sphere`] that also reports character capsules.
    pub fn overlaps_sphere_including_characters(
        &self,
        center: Vec3,
        radius: f32,
        layer: Option<CollisionLayer>,
        out: &mut Vec<Entity>,
    ) -> Result<(), Error> {
        self.overlaps_sphere_with(center, radius, layer, true, out)
    }

    fn overlaps_sphere_with(
        &self,
        center: Vec3,
        radius: f32,
        layer: Option<CollisionLayer>,
        include_characters: bool,
        out: &mut Vec<Entity>,
    ) -> Result<(), Error> {
        if !center.is_finite() {
            return Err(Error::Invalid("sphere center is not finite"));
        }
        if !(radius.is_finite() && radius > 0.0) {
            return Err(Error::Invalid("sphere radius must be finite and positive"));
        }
        let request = AnchorPhysicsQuery {
            struct_size: std::mem::size_of::<AnchorPhysicsQuery>() as u32,
            kind: QUERY_OVERLAP_SPHERE,
            layer: layer.map(layer_raw).unwrap_or(LAYER_ANY),
            include_characters: u32::from(include_characters),
            origin: center.to_array(),
            radius,
            ..AnchorPhysicsQuery::default()
        };
        let mut hits = self.query_hits.borrow_mut();
        loop {
            let capacity = hits.len().min(u32::MAX as usize) as u32;
            let mut count = 0u32;
            // SAFETY: backend state is live; request and hit buffer are valid for this call.
            let status = unsafe {
                (self.backend.ops.query_batch)(
                    self.backend.state,
                    &request,
                    1,
                    hits.as_mut_ptr(),
                    capacity,
                    &mut count,
                )
            };
            if status == OK {
                for hit in &hits[..(count.min(capacity) as usize)] {
                    if let Some(entity) = Entity::unpacked(
                        (u64::from(hit.entity_generation) << 32) | u64::from(hit.entity_index),
                    ) {
                        out.push(entity);
                    }
                }
                break;
            }
            if status == OVERFLOW {
                let needed = (count.max(capacity.saturating_mul(2)) as usize).max(1);
                hits.resize(needed, AnchorPhysicsHit::default());
                continue;
            }
            return Err(status_error(status, "overlap query"));
        }
        drop(hits);
        out.sort_unstable_by_key(|entity| (entity.index(), entity.packed()));
        out.dedup();
        Ok(())
    }

    /// The first body a `shape` hits while moving along `direction` for `max_distance` metres.
    pub fn shape_cast(
        &self,
        shape: &ColliderShape,
        origin: Vec3,
        rotation: Quat,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
    ) -> Result<Option<RayHit>, Error> {
        if !(origin.is_finite() && direction.is_finite()) || !rotation.is_finite() {
            return Err(Error::Invalid("shape cast is not finite"));
        }
        if !(max_distance.is_finite() && max_distance > 0.0) {
            return Err(Error::Invalid("shape cast distance must be finite and positive"));
        }
        if direction.length() <= f32::EPSILON {
            return Err(Error::Invalid("shape cast direction is zero"));
        }
        let (shape_kind, shape_params) = encode_shape(*shape);
        let request = AnchorPhysicsQuery {
            struct_size: std::mem::size_of::<AnchorPhysicsQuery>() as u32,
            kind: QUERY_SHAPE_CAST,
            layer: layer.map(layer_raw).unwrap_or(LAYER_ANY),
            shape_kind,
            origin: origin.to_array(),
            direction: direction.to_array(),
            rotation: rotation.to_array(),
            max_distance,
            shape_params,
            ..AnchorPhysicsQuery::default()
        };
        self.hit_to_ray(self.single_query(&request)?)
    }

    /// Linear velocity of `entity` in m/s from its dynamic body or character controller.
    pub fn linear_velocity(&self, entity: Entity) -> Option<Vec3> {
        let (entity_index, entity_generation) = entity_bits(entity);
        let request = AnchorPhysicsQuery {
            struct_size: std::mem::size_of::<AnchorPhysicsQuery>() as u32,
            kind: QUERY_LINEAR_VELOCITY,
            entity_index,
            entity_generation,
            ..AnchorPhysicsQuery::default()
        };
        let hit = self.single_query(&request).ok().flatten()?;
        if hit.flags & HIT_FOUND == 0 {
            return None;
        }
        Some(Vec3::from_array(hit.velocity))
    }
}

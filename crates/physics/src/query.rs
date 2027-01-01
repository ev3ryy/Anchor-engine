use scene::{ColliderShape, CollisionLayer, Entity, Vec3};

use crate::Error;
use crate::character::CharacterEntry;
use crate::shape;
use crate::{Physics, STATIC_PROP_LAYER, ShapeKey};

/// Steps a destroyed body stays resolvable: Jolt reports its contacts as `Removed` in the step
/// after the body was removed, and a sync can destroy a body between two steps.
const RETIRED_AGES: u8 = 2;

/// Object layers a [`CollisionLayer`] names. A static prop lives in `STATIC_PROP_LAYER`, not the
/// moving prop layer, so a filter for `Prop` must select both or it would miss every crate.
const WORLD_LAYERS: [oxijolt::ObjectLayer; 1] = [oxijolt::ObjectLayer::new(0)];
const PROP_LAYERS: [oxijolt::ObjectLayer; 2] = [oxijolt::ObjectLayer::new(1), STATIC_PROP_LAYER];
const CHARACTER_LAYERS: [oxijolt::ObjectLayer; 1] = [oxijolt::ObjectLayer::new(2)];

fn layers(layer: Option<CollisionLayer>) -> Option<&'static [oxijolt::ObjectLayer]> {
    match layer {
        None => None,
        Some(CollisionLayer::World) => Some(&WORLD_LAYERS),
        Some(CollisionLayer::Prop) => Some(&PROP_LAYERS),
        Some(CollisionLayer::Character) => Some(&CHARACTER_LAYERS),
    }
}

fn finite(value: Vec3) -> bool {
    value.is_finite()
}

impl Physics {
    /// Whether a character could grow to `height` and still stand at its current feet position.
    ///
    /// Only world and prop geometry blocks growth; other characters are ignored, as they are by
    /// Jolt's own character shape fitting. The character keeps its current radius.
    pub fn character_height_fits(&self, entity: Entity, height: f32) -> bool {
        let Some(slot) = self.character_lookup.get(&entity).copied() else {
            return false;
        };
        let Some(entry) = self.characters.get(slot as usize) else {
            return false;
        };
        let radius = entry.tuning.radius;
        if !height.is_finite() || height <= radius * 2.0 || height > 16.0 {
            return false;
        }
        let Ok(shape) = oxijolt::Shape::new_capsule(height * 0.5 - radius, radius) else {
            return false;
        };
        let center = entry.state.position + Vec3::Y * (height * 0.5);
        let query = oxijolt::CollideShape::new(
            &shape,
            shape::rvec3(center),
            shape::quat(scene::Quat::IDENTITY),
        );
        let layers = [
            oxijolt::ObjectLayer::new(0),
            oxijolt::ObjectLayer::new(1),
            oxijolt::ObjectLayer::new(2),
            STATIC_PROP_LAYER,
        ];
        let mut filter = oxijolt::QueryFilter::new().object_layers(&layers);
        if let Some(body) = self
            .world
            .character(entry.id)
            .ok()
            .and_then(|character| character.inner_body())
        {
            filter = filter.exclude_body(body);
        }
        self.world
            .collide_shape(&query, &filter)
            .is_ok_and(|hits| hits.iter().all(|hit| hit.penetration_depth <= 0.02))
    }

    /// The closest body `origin + direction * max_distance` meets, among bodies on `layer` (every
    /// layer when `None`).
    ///
    /// `direction` is normalised, so only its sign matters. Character controllers are not bodies
    /// and are never hit. A query the backend rejects (a position beyond its limit) finds
    /// nothing.
    pub fn raycast(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
    ) -> Result<Option<scene::RayHit>, Error> {
        if !(finite(origin) && finite(direction)) {
            return Err(Error::Invalid("ray is not finite"));
        }
        if !(max_distance.is_finite() && max_distance > 0.0) {
            return Err(Error::Invalid("ray length must be finite and positive"));
        }
        let length = direction.length();
        if length <= f32::EPSILON {
            return Err(Error::Invalid("ray direction is zero"));
        }
        let unit = direction / length;
        let ray = oxijolt::RayCast::new(shape::rvec3(origin), shape::vec3(unit * max_distance));
        let mut filter = oxijolt::QueryFilter::new();
        if let Some(layers) = layers(layer) {
            filter = filter.object_layers(layers);
        }
        // `cast_ray` picks an arbitrary hit among equal fractions; the sorted list makes ties
        // resolve by body id, so two identical queries agree.
        let Ok(hits) = self.world.cast_ray_all(&ray, &filter) else {
            return Ok(None);
        };
        Ok(hits.first().and_then(|hit| {
            Some(scene::RayHit {
                entity: self.entity_of_body(hit.body)?,
                point: shape::scene_rvec3(ray.point_at(hit.fraction)),
                normal: shape::scene_vec3(hit.normal),
                distance: hit.distance,
            })
        }))
    }

    /// [`Self::raycast`] that also tests character capsules, returning the nearest of the two.
    ///
    /// A character is a capsule built from its tuning, so a ray at `layer = Character` (or `None`)
    /// hits it. `entity` is the character's entity; `point` and `normal` are on the capsule.
    pub fn raycast_including_characters(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
    ) -> Result<Option<scene::RayHit>, Error> {
        let body = self.raycast(origin, direction, max_distance, layer)?;
        let length = direction.length();
        if length <= f32::EPSILON {
            return Err(Error::Invalid("ray direction is zero"));
        }
        let unit = direction / length;
        let mut nearest = body;
        if layer.is_none() || layer == Some(CollisionLayer::Character) {
            for entry in &self.characters {
                let Some(hit) = capsule_ray(entry, origin, unit, max_distance) else {
                    continue;
                };
                if nearest.is_none_or(|body| hit.distance < body.distance) {
                    nearest = Some(hit);
                }
            }
        }
        Ok(nearest)
    }

    /// Every body along `origin + direction * max_distance` on `layer` (every layer when `None`),
    /// appended to `out` nearest first, one hit per entity. Character controllers are not bodies
    /// and are never hit.
    pub fn raycast_all(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
        out: &mut Vec<scene::RayHit>,
    ) -> Result<(), Error> {
        if !(finite(origin) && finite(direction)) {
            return Err(Error::Invalid("ray is not finite"));
        }
        if !(max_distance.is_finite() && max_distance > 0.0) {
            return Err(Error::Invalid("ray length must be finite and positive"));
        }
        let length = direction.length();
        if length <= f32::EPSILON {
            return Err(Error::Invalid("ray direction is zero"));
        }
        let unit = direction / length;
        let ray = oxijolt::RayCast::new(shape::rvec3(origin), shape::vec3(unit * max_distance));
        let mut filter = oxijolt::QueryFilter::new();
        if let Some(layers) = layers(layer) {
            filter = filter.object_layers(layers);
        }
        let Ok(hits) = self.world.cast_ray_all(&ray, &filter) else {
            return Ok(());
        };
        let start = out.len();
        out.extend(hits.into_iter().filter_map(|hit| {
            Some(scene::RayHit {
                entity: self.entity_of_body(hit.body)?,
                point: shape::scene_rvec3(ray.point_at(hit.fraction)),
                normal: shape::scene_vec3(hit.normal),
                distance: hit.distance,
            })
        }));
        sort_and_dedup(out, start);
        Ok(())
    }

    /// [`Self::raycast_all`] that also reports character capsules, sorted nearest first with one
    /// hit per entity.
    pub fn raycast_all_including_characters(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
        out: &mut Vec<scene::RayHit>,
    ) -> Result<(), Error> {
        self.raycast_all(origin, direction, max_distance, layer, out)?;
        let length = direction.length();
        if length <= f32::EPSILON {
            return Err(Error::Invalid("ray direction is zero"));
        }
        let unit = direction / length;
        let start = out.len();
        if layer.is_none() || layer == Some(CollisionLayer::Character) {
            for entry in &self.characters {
                if let Some(hit) = capsule_ray(entry, origin, unit, max_distance) {
                    out.push(hit);
                }
            }
        }
        sort_and_dedup(out, start);
        Ok(())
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
        if !finite(center) {
            return Err(Error::Invalid("sphere center is not finite"));
        }
        if !(radius.is_finite() && radius > 0.0) {
            return Err(Error::Invalid("sphere radius must be finite and positive"));
        }
        let sphere = oxijolt::Shape::new_sphere(radius)?;
        let query = oxijolt::CollideShape::new(
            &sphere,
            shape::rvec3(center),
            shape::quat(scene::Quat::IDENTITY),
        );
        let mut filter = oxijolt::QueryFilter::new();
        if let Some(layers) = layers(layer) {
            filter = filter.object_layers(layers);
        }
        let Ok(hits) = self.world.collide_shape(&query, &filter) else {
            return Ok(());
        };
        out.extend(
            hits.into_iter()
                .filter_map(|hit| self.entity_of_body(hit.body)),
        );
        // Jolt returns overlaps in no particular order, and a compound body once per child.
        out.sort_unstable_by_key(|entity| (entity.index(), entity.packed()));
        out.dedup();
        Ok(())
    }

    /// [`Self::overlaps_sphere`] that also reports character capsules.
    pub fn overlaps_sphere_including_characters(
        &self,
        center: Vec3,
        radius: f32,
        layer: Option<CollisionLayer>,
        out: &mut Vec<Entity>,
    ) -> Result<(), Error> {
        self.overlaps_sphere(center, radius, layer, out)?;
        if layer.is_none() || layer == Some(CollisionLayer::Character) {
            for entry in &self.characters {
                let (a, b, capsule_radius) = capsule_segment(entry);
                if point_segment_distance(center, a, b) <= radius + capsule_radius {
                    out.push(entry.entity);
                }
            }
        }
        out.sort_unstable_by_key(|entity| (entity.index(), entity.packed()));
        out.dedup();
        Ok(())
    }

    /// The first body a `shape` (given in `origin` and `rotation`) hits while moving along
    /// `direction` for `max_distance` metres, or `None`.
    ///
    /// Character controllers are not bodies and are never hit; they are capsules, queryable with
    /// [`Self::raycast_including_characters`]. `shape` is not allowed to be a plane, which Jolt
    /// rejects as a query shape. The shape is built once per distinct geometry and cached in the
    /// cast cache, so a repeated cast in a tick allocates nothing. Takes `&self` so a tick system
    /// holding `&Physics` and the script query layer can call it.
    pub fn shape_cast(
        &self,
        shape: &ColliderShape,
        origin: Vec3,
        rotation: scene::Quat,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
    ) -> Result<Option<scene::RayHit>, Error> {
        if !(origin.is_finite() && direction.is_finite()) || !rotation.is_finite() {
            return Err(Error::Invalid("shape cast is not finite"));
        }
        if !(max_distance.is_finite() && max_distance > 0.0) {
            return Err(Error::Invalid(
                "shape cast distance must be finite and positive",
            ));
        }
        let length = direction.length();
        if length <= f32::EPSILON {
            return Err(Error::Invalid("shape cast direction is zero"));
        }
        let unit = direction / length;
        let key = ShapeKey::new(shape, Vec3::ZERO, scene::Quat::IDENTITY);
        let mut cache = self.cast_shapes.borrow_mut();
        if !cache.contains_key(&key) {
            let built = shape::build(&key)?;
            cache.insert(key, built);
        }
        let jolt_shape = cache
            .get(&key)
            .ok_or(Error::Invalid("shape cast shape is not resident"))?;
        let cast = oxijolt::ShapeCast::new(
            jolt_shape,
            shape::rvec3(origin),
            shape::quat(rotation),
            shape::vec3(unit * max_distance),
        );
        let mut filter = oxijolt::QueryFilter::new();
        if let Some(layers) = layers(layer) {
            filter = filter.object_layers(layers);
        }
        let Ok(hit) = self.world.cast_shape(&cast, &filter) else {
            return Ok(None);
        };
        Ok(hit.and_then(|hit| {
            Some(scene::RayHit {
                entity: self.entity_of_body(hit.body)?,
                point: shape::scene_rvec3(hit.point),
                normal: shape::scene_vec3(hit.normal),
                distance: hit.distance,
            })
        }))
    }

    /// Contacts of the step just simulated, one entry per entity pair.
    ///
    /// A pair is reported when it appears (`began`) or ends; a contact that merely persists is
    /// not repeated. A pair whose sides cannot both be mapped to an entity is dropped.
    pub fn contacts(&self) -> &[scene::Contact] {
        &self.contacts
    }

    /// Linear velocity of `entity` in m/s, from its dynamic body or its character controller.
    /// `None` for a static or kinematic body, and for an entity physics does not simulate.
    pub fn linear_velocity(&self, entity: Entity) -> Option<Vec3> {
        if let Some(slot) = self.lookup.get(&entity) {
            let body = self.bodies.get(*slot as usize)?;
            if body.rigid.motion != scene::MotionType::Dynamic {
                return None;
            }
            let velocity = self.world.body(body.body).ok()?.linear_velocity();
            return Some(shape::scene_vec3(velocity));
        }
        let slot = *self.character_lookup.get(&entity)? as usize;
        let id = self.characters.get(slot)?.id;
        Some(shape::scene_vec3(
            self.world.character(id).ok()?.linear_velocity(),
        ))
    }

    /// Angular velocity of `entity` in rad/s, from its dynamic body. `None` for a static,
    /// kinematic or character entity, or one physics does not simulate.
    pub fn angular_velocity(&self, entity: Entity) -> Option<Vec3> {
        let body = self.bodies.get(*self.lookup.get(&entity)? as usize)?;
        if body.rigid.motion != scene::MotionType::Dynamic {
            return None;
        }
        Some(shape::scene_vec3(
            self.world.body(body.body).ok()?.angular_velocity(),
        ))
    }

    /// Whether the character controller of `entity` stands on a surface. `None` when the entity
    /// has no character controller.
    pub fn character_on_ground(&self, entity: Entity) -> Option<bool> {
        self.character_pose(entity).map(|pose| pose.on_ground)
    }

    /// The entity a body was created for, verified against the body this physics currently
    /// tracks at the entity's slot. A body destroyed since the last drain still resolves through
    /// [`Physics::retired`], so a `Removed` contact can name it.
    fn entity_of_body(&self, body: oxijolt::BodyId) -> Option<Entity> {
        let entity = match self.world.body(body) {
            Ok(reference) => Entity::unpacked(reference.user_data())?,
            Err(_) => self
                .retired
                .iter()
                .find(|(candidate, _, _)| *candidate == body)
                .map(|(_, entity, _)| *entity)?,
        };
        // A retired body has no lookup entry left; a live one must be the body the entity maps to,
        // which rejects a stale id whose Jolt slot was reused by another body.
        match self.lookup.get(&entity) {
            Some(slot) => (self.bodies.get(*slot as usize)?.body == body).then_some(entity),
            None => Some(entity),
        }
    }

    /// Moves the step's contact events into `contacts`.
    ///
    /// A sleeping body's contacts end for physics purposes: Jolt stops reporting them, so a
    /// removal shows up as `Removed` only while the pair was still awake.
    pub(crate) fn drain_contacts(&mut self) {
        self.contacts.clear();
        let events = self.world.take_events();
        for event in events.contacts {
            let (pair, began, sensor) = match event {
                oxijolt::ContactEvent::Added {
                    manifold, settings, ..
                } => (manifold.pair, true, settings.is_sensor()),
                oxijolt::ContactEvent::Removed(pair) => {
                    let sensor = self
                        .world
                        .body(pair.body1)
                        .is_ok_and(|body| body.is_sensor())
                        || self
                            .world
                            .body(pair.body2)
                            .is_ok_and(|body| body.is_sensor());
                    (pair, false, sensor)
                }
                oxijolt::ContactEvent::Persisted { .. } => continue,
            };
            let (Some(a), Some(b)) = (
                self.entity_of_body(pair.body1),
                self.entity_of_body(pair.body2),
            ) else {
                continue;
            };
            self.contacts.push(scene::Contact {
                a,
                b,
                began,
                sensor,
            });
        }
        self.retired.retain_mut(|(_, _, age)| {
            *age += 1;
            *age < RETIRED_AGES
        });
        self.contacts.sort_unstable_by_key(|contact| {
            (
                contact.a.index(),
                contact.b.index(),
                !contact.began,
                contact.sensor,
            )
        });
        self.contacts.dedup();
    }
}

/// Sorts `out[start..]` nearest first with ties by entity index, then keeps the nearest hit per
/// entity. Entries before `start` are left untouched.
fn sort_and_dedup(out: &mut Vec<scene::RayHit>, start: usize) {
    out[start..].sort_unstable_by(|a, b| {
        a.distance
            .total_cmp(&b.distance)
            .then_with(|| a.entity.index().cmp(&b.entity.index()))
            .then_with(|| a.entity.packed().cmp(&b.entity.packed()))
    });
    let mut write = start;
    for read in start..out.len() {
        let hit = out[read];
        if !out[start..write]
            .iter()
            .any(|existing| existing.entity == hit.entity)
        {
            out[write] = hit;
            write += 1;
        }
    }
    out.truncate(write);
}

/// The capsule of `entry` as a segment `a..b` with a radius, against the controller's feet.
fn capsule_segment(entry: &CharacterEntry) -> (Vec3, Vec3, f32) {
    let radius = entry.tuning.radius;
    let feet = entry.state.position;
    let a = feet + Vec3::Y * radius;
    let b = feet + Vec3::Y * (entry.tuning.height - radius);
    (a, b, radius)
}

/// Squared distance from `point` to segment `a..b`.
fn point_segment_distance_squared(point: Vec3, a: Vec3, b: Vec3) -> f32 {
    let ab = b - a;
    let length_squared = ab.length_squared();
    if length_squared <= f32::EPSILON {
        return (point - a).length_squared();
    }
    let t = ((point - a).dot(ab) / length_squared).clamp(0.0, 1.0);
    (point - (a + ab * t)).length_squared()
}

fn point_segment_distance(point: Vec3, a: Vec3, b: Vec3) -> f32 {
    point_segment_distance_squared(point, a, b).sqrt()
}

/// Closest approach of the ray `origin + unit * t` (`t >= 0`) to segment `a..b`. Returns the ray
/// parameter `t` at the closest point and the squared distance between the two.
fn ray_segment_closest(origin: Vec3, unit: Vec3, a: Vec3, b: Vec3) -> (f32, f32) {
    // Ericson, Real-Time Collision Detection, 5.1.9, with `s` clamped to the segment and `t`
    // clamped to the ray.
    let segment = b - a;
    let e = segment.length_squared();
    if e <= f32::EPSILON {
        let t = (a - origin).dot(unit).max(0.0);
        return (t, (origin + unit * t - a).length_squared());
    }
    let r = origin - a;
    let c = unit.dot(r);
    let f = segment.dot(r);
    let b_dot = unit.dot(segment);
    let denominator = e - b_dot * b_dot;
    let mut u = if denominator.abs() > 1.0e-6 {
        ((f - b_dot * c) / denominator).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let t = (b_dot * u - c).max(0.0);
    if t > 0.0 {
        u = ((f + b_dot * t) / e).clamp(0.0, 1.0);
    }
    let closest = a + segment * u;
    let distance = (origin + unit * t - closest).length_squared();
    (t, distance)
}

/// A character capsule hit by the ray `origin + unit * t`, `t` in `0..=max_distance`.
fn capsule_ray(
    entry: &CharacterEntry,
    origin: Vec3,
    unit: Vec3,
    max_distance: f32,
) -> Option<scene::RayHit> {
    let (a, b, radius) = capsule_segment(entry);
    let (t, distance_squared) = ray_segment_closest(origin, unit, a, b);
    if distance_squared > radius * radius || t > max_distance {
        return None;
    }
    // The ray enters the capsule a little before the closest point; the offset is the half-chord
    // of the circle the ray cuts through.
    let half_chord = (radius * radius - distance_squared).sqrt();
    let entry_distance = (t - half_chord).clamp(0.0, max_distance);
    let segment = b - a;
    let length_squared = segment.length_squared();
    let u = if length_squared <= f32::EPSILON {
        0.0
    } else {
        ((origin + unit * entry_distance - a).dot(segment) / length_squared).clamp(0.0, 1.0)
    };
    let axis_point = a + segment * u;
    // Outward normal: from the capsule's axis to the point the ray enters at.
    let mut normal = origin + unit * entry_distance - axis_point;
    let normal_length = normal.length();
    normal = if normal_length <= f32::EPSILON {
        -unit
    } else {
        normal / normal_length
    };
    Some(scene::RayHit {
        entity: entry.entity,
        point: origin + unit * entry_distance,
        normal,
        distance: entry_distance,
    })
}

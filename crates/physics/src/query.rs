use scene::{CollisionLayer, Entity, Vec3};

use crate::Error;
use crate::shape;
use crate::{Physics, STATIC_PROP_LAYER};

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

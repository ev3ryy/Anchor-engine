use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use mlua::{AnyUserData, Lua, Scope, Table, UserData, UserDataFields, UserDataMethods, Value, Vector};
use scene::{
    Character, Collider, ColliderShape, CollisionLayer, Entity, Light, MotionType, Primitive, Quat,
    Scene, Vec3,
};

use crate::command::{
    CharacterDescriptor, ColliderDescriptor, ComponentName, LightDescriptor, LightKind,
    MeshDescriptor, RigidBodyDescriptor, SpawnDescriptor, Target,
};
use crate::host::{Error, Frame};

/// Smallest scale component a script may write, matching `physics`'s `MIN_WORLD_SCALE`.
const MIN_SCALE: f32 = 1.0e-6;

/// A stable handle to a scene entity: index plus generation.
///
/// Scripts may keep these across frames. Mutations are queued, reads go through `world`, because
/// only the world view borrows the scene. A stale handle (despawned, or its slot recycled) is
/// rejected rather than silently retargeted.
pub struct EntityRef {
    target: Target,
    queue: Rc<RefCell<Vec<crate::Command>>>,
    /// Shared spawn-token table: `game` fills a token in when the spawn applies, so a handle a
    /// script kept from `start` stays usable.
    tokens: Rc<RefCell<HashMap<u64, Entity>>>,
}

impl EntityRef {
    fn push(&self, command: crate::Command) {
        self.queue.borrow_mut().push(command);
    }

    /// The entity this handle names, or an error for a spawn token that has not been applied.
    pub(crate) fn entity(&self) -> mlua::Result<Entity> {
        match self.target {
            Target::Entity(entity) => Ok(entity),
            Target::Token(token) => self
                .tokens
                .borrow()
                .get(&token)
                .copied()
                .ok_or_else(|| mlua::Error::runtime("world: entity not created yet")),
        }
    }

    /// The handle's identity: the resolved entity once a token applied, else its target.
    fn resolve(&self) -> Target {
        match self.target {
            Target::Entity(_) => self.target,
            Target::Token(token) => self
                .tokens
                .borrow()
                .get(&token)
                .map_or(self.target, |entity| Target::Entity(*entity)),
        }
    }
}

impl UserData for EntityRef {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // Without this, every handle is a distinct userdata and `a == b` is false even for the
        // same entity, which makes the sides of a contact table impossible to compare.
        methods.add_meta_method(mlua::MetaMethod::Eq, |_, this, other: AnyUserData| {
            let Ok(other) = other.borrow::<EntityRef>() else {
                return Ok(false);
            };
            Ok(this.resolve() == other.resolve())
        });
        methods.add_method("set_position", |_, this, value: Vector| {
            let position = to_vec3(value);
            if !position.is_finite() {
                return Err(mlua::Error::runtime("entity: invalid position"));
            }
            this.push(crate::Command::SetPosition {
                target: this.target,
                value: position,
            });
            Ok(())
        });

        methods.add_method("set_rotation", |_, this, (x, y, z, w): (f32, f32, f32, f32)| {
            let rotation = Quat::from_xyzw(x, y, z, w);
            if !rotation.is_finite() || rotation.length_squared() <= MIN_SCALE {
                return Err(mlua::Error::runtime("entity: invalid rotation"));
            }
            this.push(crate::Command::SetRotation {
                target: this.target,
                value: rotation.normalize(),
            });
            Ok(())
        });

        methods.add_method("set_scale", |_, this, value: Vector| {
            let scale = to_vec3(value);
            if !scale.is_finite() || scale.min_element() <= MIN_SCALE {
                return Err(mlua::Error::runtime("entity: invalid scale"));
            }
            this.push(crate::Command::SetScale {
                target: this.target,
                value: scale,
            });
            Ok(())
        });

        methods.add_method("set_yaw", |_, this, yaw: f32| {
            if !yaw.is_finite() {
                return Err(mlua::Error::runtime("entity: invalid angle"));
            }
            this.push(crate::Command::SetRotation {
                target: this.target,
                value: Quat::from_rotation_y(yaw),
            });
            Ok(())
        });

        methods.add_method("set_name", |_, this, name: String| {
            this.push(crate::Command::SetName {
                target: this.target,
                value: name,
            });
            Ok(())
        });

        methods.add_method("set_parent", |_, this, parent: Option<AnyUserData>| {
            let parent = match parent {
                Some(handle) => Some(handle.borrow::<EntityRef>()?.target),
                None => None,
            };
            this.push(crate::Command::SetParent {
                target: this.target,
                parent,
            });
            Ok(())
        });

        methods.add_method("set_mesh", |_, this, table: Table| {
            this.push(crate::Command::SetMesh {
                target: this.target,
                value: read_mesh(&table)?,
            });
            Ok(())
        });

        methods.add_method("set_light", |_, this, table: Table| {
            this.push(crate::Command::SetLight {
                target: this.target,
                value: read_light(&table)?,
            });
            Ok(())
        });

        methods.add_method("set_collider", |_, this, table: Table| {
            this.push(crate::Command::SetCollider {
                target: this.target,
                value: read_collider(&table)?,
            });
            Ok(())
        });

        methods.add_method("set_rigid_body", |_, this, table: Table| {
            this.push(crate::Command::SetRigidBody {
                target: this.target,
                value: read_rigid_body(&table)?,
            });
            Ok(())
        });

        methods.add_method("set_character", |_, this, table: Table| {
            this.push(crate::Command::SetCharacter {
                target: this.target,
                value: read_character(&table)?,
            });
            Ok(())
        });

        methods.add_method("remove", |_, this, name: String| {
            let component = ComponentName::parse(&name)
                .ok_or_else(|| mlua::Error::runtime(format!("entity: unknown component: {name}")))?;
            this.push(crate::Command::Remove {
                target: this.target,
                component,
            });
            Ok(())
        });

        methods.add_method("despawn", |_, this, ()| {
            this.push(crate::Command::Despawn {
                target: this.target,
            });
            Ok(())
        });

        methods.add_method("apply_impulse", |_, this, impulse: Vector| {
            let impulse = to_vec3(impulse);
            if !impulse.is_finite() {
                return Err(mlua::Error::runtime("entity: invalid impulse"));
            }
            this.push(crate::Command::ApplyImpulse {
                target: this.target,
                impulse,
            });
            Ok(())
        });

        methods.add_method(
            "apply_impulse_at",
            |_, this, (point, impulse): (Vector, Vector)| {
                let (point, impulse) = (to_vec3(point), to_vec3(impulse));
                if !(point.is_finite() && impulse.is_finite()) {
                    return Err(mlua::Error::runtime("entity: invalid impulse"));
                }
                this.push(crate::Command::ApplyImpulseAt {
                    target: this.target,
                    impulse,
                    point,
                });
                Ok(())
            },
        );

        methods.add_method("set_linear_velocity", |_, this, velocity: Vector| {
            let velocity = to_vec3(velocity);
            if !velocity.is_finite() {
                return Err(mlua::Error::runtime("entity: invalid velocity"));
            }
            this.push(crate::Command::SetLinearVelocity {
                target: this.target,
                velocity,
            });
            Ok(())
        });
    }
}

/// Handle to one frame's scene and command queue, exposed to scripts as `world`.
struct WorldView<'a> {
    scene: &'a Scene,
    queries: &'a dyn crate::Query,
    queue: Rc<RefCell<Vec<crate::Command>>>,
    tokens: Rc<Cell<u64>>,
    resolved: Rc<RefCell<HashMap<u64, Entity>>>,
    frame: Frame,
}

impl WorldView<'_> {
    fn handle(&self, entity: Entity) -> EntityRef {
        EntityRef {
            target: Target::Entity(entity),
            queue: Rc::clone(&self.queue),
            tokens: Rc::clone(&self.resolved),
        }
    }

    fn entity(&self, handle: AnyUserData) -> mlua::Result<Entity> {
        let handle = handle.borrow::<EntityRef>()?;
        let entity = handle.entity()?;
        if self.scene.components(entity).is_err() {
            return Err(mlua::Error::runtime("world: stale entity handle"));
        }
        Ok(entity)
    }

    fn spawn_handle(&self) -> EntityRef {
        let token = self.tokens.get();
        self.tokens.set(token.wrapping_add(1));
        EntityRef {
            target: Target::Token(token),
            queue: Rc::clone(&self.queue),
            tokens: Rc::clone(&self.resolved),
        }
    }

    fn pose(&self, entity: Entity) -> mlua::Result<(Vec3, Quat)> {
        let dense = self
            .scene
            .dense_of(entity)
            .ok_or_else(|| mlua::Error::runtime("world: entity has no pose"))?;
        let (_, rotation, translation) = self.scene.world_dense(dense).to_scale_rotation_translation();
        Ok((translation, rotation))
    }
}

impl UserData for WorldView<'_> {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("time", |_, world| Ok(world.frame.time));
        fields.add_field_method_get("tick", |_, world| Ok(world.frame.tick as f64));
        fields.add_field_method_get("dt", |_, world| Ok(world.frame.dt));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("entity", |_, world, handle: AnyUserData| {
            world.entity(handle).map(|_| ())
        });

        methods.add_method("alive", |_, world, handle: AnyUserData| {
            world.entity(handle).map(|_| true)
        });

        methods.add_method("position", |_, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            let (translation, _) = world.pose(entity)?;
            Ok(vector(translation))
        });

        methods.add_method("rotation", |_, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            let (_, rotation) = world.pose(entity)?;
            Ok((rotation.x, rotation.y, rotation.z, rotation.w))
        });

        methods.add_method("scale", |_, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            let local = world
                .scene
                .local(entity)
                .map_err(|_| mlua::Error::runtime("world: stale entity handle"))?;
            Ok(vector(local.scale))
        });

        methods.add_method("yaw", |_, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            let (_, rotation) = world.pose(entity)?;
            let forward = rotation * Vec3::NEG_Z;
            Ok(forward.x.atan2(-forward.z))
        });

        methods.add_method("name", |_, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            Ok(world
                .scene
                .get::<scene::Name>(entity)
                .ok()
                .flatten()
                .map(|name| name.as_str().to_string()))
        });

        methods.add_method("find", |_, world, name: String| {
            // Column order is dense and reshuffles on removal; pick the lowest index so a name
            // resolves to the same entity across frames.
            Ok(world
                .scene
                .iter::<scene::Name>()
                .filter(|(_, candidate)| candidate.as_str() == name)
                .min_by_key(|(entity, _)| entity.index())
                .map(|(entity, _)| world.handle(entity)))
        });

        methods.add_method("parent", |_, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            Ok(world
                .scene
                .parent(entity)
                .ok()
                .flatten()
                .map(|parent| world.handle(parent)))
        });

        methods.add_method("children", |_, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            let Ok(children) = world.scene.children(entity) else {
                return Err(mlua::Error::runtime("world: stale entity handle"));
            };
            let children: Vec<EntityRef> = children.map(|child| world.handle(child)).collect();
            Ok(children)
        });

        methods.add_method("entities", |_, world, ()| {
            let entities: Vec<EntityRef> = world
                .scene
                .live_entities()
                .map(|entity| world.handle(entity))
                .collect();
            Ok(entities)
        });

        methods.add_method("has", |_, world, (handle, name): (AnyUserData, String)| {
            let entity = world.entity(handle)?;
            let component = ComponentName::parse(&name)
                .ok_or_else(|| mlua::Error::runtime(format!("world: unknown component: {name}")))?;
            Ok(has_component(world.scene, entity, component))
        });

        methods.add_method("mesh", |lua, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            let mesh = world.scene.get::<scene::MeshRenderer>(entity).ok().flatten();
            let Some(mesh) = mesh else {
                return Ok(Value::Nil);
            };
            let table = lua.create_table()?;
            if let scene::Model::Primitive(primitive) = mesh.model {
                table.set("primitive", primitive_name(primitive))?;
            }
            if mesh.material != scene::DEFAULT_MATERIAL {
                table.set("material", mesh.material.canonical())?;
            }
            Ok(Value::Table(table))
        });

        methods.add_method("light", |lua, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            let light = world.scene.get::<Light>(entity).ok().flatten();
            let Some(light) = light else {
                return Ok(Value::Nil);
            };
            let table = lua.create_table()?;
            match *light {
                Light::Directional { color, intensity } => {
                    table.set("kind", LightKind::Directional.as_str())?;
                    table.set("color", vector(color))?;
                    table.set("intensity", intensity)?;
                }
                Light::Point {
                    color,
                    intensity,
                    range,
                } => {
                    table.set("kind", LightKind::Point.as_str())?;
                    table.set("color", vector(color))?;
                    table.set("intensity", intensity)?;
                    table.set("range", range)?;
                }
                Light::Spot {
                    color,
                    intensity,
                    range,
                    inner_cone_cos,
                    outer_cone_cos,
                } => {
                    table.set("kind", LightKind::Spot.as_str())?;
                    table.set("color", vector(color))?;
                    table.set("intensity", intensity)?;
                    table.set("range", range)?;
                    table.set("inner_cone_cos", inner_cone_cos)?;
                    table.set("outer_cone_cos", outer_cone_cos)?;
                }
            }
            Ok(Value::Table(table))
        });

        methods.add_method("collider", |lua, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            let collider = world.scene.get::<Collider>(entity).ok().flatten().copied();
            let Some(collider) = collider else {
                return Ok(Value::Nil);
            };
            let table = lua.create_table()?;
            write_shape(&table, collider.shape)?;
            table.set("sensor", collider.sensor)?;
            table.set("layer", layer_name(collider.layer))?;
            Ok(Value::Table(table))
        });

        methods.add_method("rigid_body", |lua, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            let rigid = world
                .scene
                .get::<scene::RigidBody>(entity)
                .ok()
                .flatten()
                .copied();
            let Some(rigid) = rigid else {
                return Ok(Value::Nil);
            };
            let table = lua.create_table()?;
            table.set("motion", motion_name(rigid.motion))?;
            if let Some(mass) = rigid.mass {
                table.set("mass", mass)?;
            }
            table.set("friction", rigid.friction)?;
            table.set("restitution", rigid.restitution)?;
            Ok(Value::Table(table))
        });

        methods.add_method("character", |lua, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            let character = world
                .scene
                .get::<Character>(entity)
                .ok()
                .flatten()
                .copied();
            let Some(character) = character else {
                return Ok(Value::Nil);
            };
            let table = lua.create_table()?;
            table.set("height", character.height)?;
            table.set("radius", character.radius)?;
            table.set("eye_height", character.eye_height)?;
            table.set("walk_speed", character.walk_speed)?;
            table.set("sprint_speed", character.sprint_speed)?;
            table.set("jump_speed", character.jump_speed)?;
            table.set("gravity", character.gravity)?;
            Ok(Value::Table(table))
        });

        methods.add_method(
            "raycast",
            |lua,
             world,
             (origin, direction, max_distance, layer): (
                Vector,
                Vector,
                f32,
                Option<String>,
            )| {
                let origin = to_vec3(origin);
                let direction = to_vec3(direction);
                if !(origin.is_finite() && direction.is_finite()) {
                    return Err(mlua::Error::runtime("world: invalid ray"));
                }
                let layer = layer.map(|text| read_layer(&text)).transpose()?;
                let hit = world
                    .queries
                    .raycast(origin, direction, max_distance, layer)
                    .map_err(|err| mlua::Error::runtime(format!("world: {err}")))?;
                let Some(hit) = hit else {
                    return Ok(Value::Nil);
                };
                let table = lua.create_table()?;
                table.set("entity", world.handle(hit.entity))?;
                table.set("point", vector(hit.point))?;
                table.set("normal", vector(hit.normal))?;
                table.set("distance", hit.distance)?;
                Ok(Value::Table(table))
            },
        );

        methods.add_method(
            "overlaps_sphere",
            |_, world, (center, radius, layer): (Vector, f32, Option<String>)| {
                let layer = layer.map(|text| read_layer(&text)).transpose()?;
                let mut hits = Vec::new();
                world
                    .queries
                    .overlaps_sphere(to_vec3(center), radius, layer, &mut hits)
                    .map_err(|err| mlua::Error::runtime(format!("world: {err}")))?;
                let handles: Vec<EntityRef> = hits
                    .into_iter()
                    .map(|hit| world.handle(hit))
                    .collect();
                Ok(handles)
            },
        );

        methods.add_method("linear_velocity", |_, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            Ok(world.queries.linear_velocity(entity).map(vector))
        });

        methods.add_method("contacts", |lua, world, ()| {
            let contacts = world.queries.contacts();
            let mut tables = Vec::with_capacity(contacts.len());
            for contact in contacts {
                let table = lua.create_table()?;
                table.set("a", world.handle(contact.a))?;
                table.set("b", world.handle(contact.b))?;
                table.set("began", contact.began)?;
                table.set("sensor", contact.sensor)?;
                tables.push(table);
            }
            Ok(tables)
        });

        methods.add_method("spawn", |lua, world, table: Table| {
            let descriptor = read_spawn(&table)?;
            let handle = world.spawn_handle();
            let Target::Token(token) = handle.target else {
                return Err(mlua::Error::runtime("world: spawn handle was not a token"));
            };
            world.queue.borrow_mut().push(crate::Command::Spawn {
                token,
                descriptor,
            });
            lua.create_userdata(handle)
        });

        methods.add_method("key_down", |_, world, name: String| {
            world
                .frame
                .input
                .key_down(&name)
                .ok_or_else(|| mlua::Error::runtime(format!("world: unknown key: {name}")))
        });

        methods.add_method("key_pressed", |_, world, name: String| {
            world
                .frame
                .input
                .key_pressed(&name)
                .ok_or_else(|| mlua::Error::runtime(format!("world: unknown key: {name}")))
        });

        methods.add_method("key_released", |_, world, name: String| {
            world
                .frame
                .input
                .key_released(&name)
                .ok_or_else(|| mlua::Error::runtime(format!("world: unknown key: {name}")))
        });

        methods.add_method("mouse_down", |_, world, name: String| {
            world
                .frame
                .input
                .mouse_down(&name)
                .ok_or_else(|| mlua::Error::runtime(format!("world: unknown mouse button: {name}")))
        });

        methods.add_method("mouse_pressed", |_, world, name: String| {
            world
                .frame
                .input
                .mouse_pressed(&name)
                .ok_or_else(|| mlua::Error::runtime(format!("world: unknown mouse button: {name}")))
        });

        methods.add_method("mouse_released", |_, world, name: String| {
            world
                .frame
                .input
                .mouse_released(&name)
                .ok_or_else(|| mlua::Error::runtime(format!("world: unknown mouse button: {name}")))
        });

        methods.add_method("mouse_delta", |_, world, ()| {
            Ok((
                world.frame.input.mouse_delta[0],
                world.frame.input.mouse_delta[1],
            ))
        });

        methods.add_method("scroll", |_, world, ()| {
            Ok((world.frame.input.scroll[0], world.frame.input.scroll[1]))
        });

        methods.add_method(
            "debug_line",
            |_, world, (a, b, color): (Vector, Vector, Option<Vector>)| {
                let (a, b) = (to_vec3(a), to_vec3(b));
                if !(a.is_finite() && b.is_finite()) {
                    return Err(mlua::Error::runtime("world: invalid debug line"));
                }
                let color = color.map_or([1.0; 4], |color| {
                    let color = to_vec3(color);
                    [color.x, color.y, color.z, 1.0]
                });
                world.queue.borrow_mut().push(crate::Command::DebugLine { a, b, color });
                Ok(())
            },
        );
    }
}

/// Creates an owned `EntityRef` userdata that scripts may keep across frames.
pub(crate) fn entity_ref(
    lua: &Lua,
    entity: Entity,
    queue: &Rc<RefCell<Vec<crate::Command>>>,
    tokens: &Rc<RefCell<HashMap<u64, Entity>>>,
) -> mlua::Result<AnyUserData> {
    lua.create_userdata(EntityRef {
        target: Target::Entity(entity),
        queue: Rc::clone(queue),
        tokens: Rc::clone(tokens),
    })
}

/// Creates the scoped `world` userdata for one frame.
pub(crate) fn install<'s, 'e: 's>(
    scope: &'s Scope<'s, 'e>,
    scene: &'e Scene,
    queries: &'e dyn crate::Query,
    queue: &Rc<RefCell<Vec<crate::Command>>>,
    tokens: &Rc<Cell<u64>>,
    resolved: &Rc<RefCell<HashMap<u64, Entity>>>,
    frame: Frame,
) -> mlua::Result<AnyUserData> {
    scope.create_userdata(WorldView {
        scene,
        queries,
        queue: Rc::clone(queue),
        tokens: Rc::clone(tokens),
        resolved: Rc::clone(resolved),
        frame,
    })
}

fn vector(value: Vec3) -> Vector {
    Vector::new(value.x, value.y, value.z)
}

fn to_vec3(vector: Vector) -> Vec3 {
    Vec3::new(vector.x(), vector.y(), vector.z())
}

fn primitive_name(primitive: Primitive) -> &'static str {
    match primitive {
        Primitive::Cube => "cube",
        Primitive::Sphere => "sphere",
        Primitive::Cylinder => "cylinder",
        Primitive::Capsule => "capsule",
        Primitive::Plane => "plane",
        Primitive::Cone => "cone",
        Primitive::Wedge => "wedge",
    }
}

fn primitive_from(text: &str) -> Option<Primitive> {
    Primitive::ALL
        .into_iter()
        .find(|primitive| primitive_name(*primitive) == text)
}

fn motion_name(motion: MotionType) -> &'static str {
    match motion {
        MotionType::Static => "static",
        MotionType::Kinematic => "kinematic",
        MotionType::Dynamic => "dynamic",
    }
}

fn motion_from(text: &str) -> Option<MotionType> {
    MotionType::ALL
        .into_iter()
        .find(|motion| motion_name(*motion) == text)
}

fn layer_name(layer: CollisionLayer) -> &'static str {
    match layer {
        CollisionLayer::World => "world",
        CollisionLayer::Prop => "prop",
        CollisionLayer::Character => "character",
    }
}

fn layer_from(text: &str) -> Option<CollisionLayer> {
    CollisionLayer::ALL
        .into_iter()
        .find(|layer| layer_name(*layer) == text)
}

fn read_layer(text: &str) -> mlua::Result<CollisionLayer> {
    layer_from(text)
        .ok_or_else(|| mlua::Error::runtime(format!("world: unknown collision layer: {text}")))
}

fn has_component(scene: &Scene, entity: Entity, component: ComponentName) -> bool {
    match component {
        ComponentName::Name => scene.has::<scene::Name>(entity).unwrap_or(false),
        ComponentName::Mesh => scene.has::<scene::MeshRenderer>(entity).unwrap_or(false),
        ComponentName::Light => scene.has::<Light>(entity).unwrap_or(false),
        ComponentName::Collider => scene.has::<Collider>(entity).unwrap_or(false),
        ComponentName::RigidBody => scene.has::<scene::RigidBody>(entity).unwrap_or(false),
        ComponentName::Character => scene.has::<Character>(entity).unwrap_or(false),
    }
}

fn write_shape(table: &Table, shape: ColliderShape) -> mlua::Result<()> {
    match shape {
        ColliderShape::Box { half_extent } => {
            table.set("shape", "box")?;
            table.set("half_extent", vector(half_extent))?;
        }
        ColliderShape::Sphere { radius } => {
            table.set("shape", "sphere")?;
            table.set("radius", radius)?;
        }
        ColliderShape::Capsule {
            half_height,
            radius,
        } => {
            table.set("shape", "capsule")?;
            table.set("half_height", half_height)?;
            table.set("radius", radius)?;
        }
        ColliderShape::Cylinder {
            half_height,
            radius,
        } => {
            table.set("shape", "cylinder")?;
            table.set("half_height", half_height)?;
            table.set("radius", radius)?;
        }
        ColliderShape::Plane { normal, constant } => {
            table.set("shape", "plane")?;
            table.set("normal", vector(normal))?;
            table.set("constant", constant)?;
        }
    }
    Ok(())
}

fn read_spawn(table: &Table) -> mlua::Result<SpawnDescriptor> {
    let parent = match table.get::<Option<AnyUserData>>("parent")? {
        Some(handle) => Some(handle.borrow::<EntityRef>()?.target),
        None => None,
    };
    Ok(SpawnDescriptor {
        name: table.get::<Option<String>>("name")?,
        parent,
        position: table
            .get::<Option<Vector>>("position")?
            .map_or(Vec3::ZERO, to_vec3),
        rotation: read_rotation(table)?.unwrap_or(Quat::IDENTITY),
        scale: table
            .get::<Option<Vector>>("scale")?
            .map_or(Vec3::ONE, to_vec3),
        mesh: optional_table(table, "mesh")?.map(|t| read_mesh(&t)).transpose()?,
        light: optional_table(table, "light")?.map(|t| read_light(&t)).transpose()?,
        collider: optional_table(table, "collider")?
            .map(|t| read_collider(&t))
            .transpose()?,
        rigid_body: optional_table(table, "rigid_body")?
            .map(|t| read_rigid_body(&t))
            .transpose()?,
        character: optional_table(table, "character")?
            .map(|t| read_character(&t))
            .transpose()?,
    })
}

fn optional_table(table: &Table, field: &str) -> mlua::Result<Option<Table>> {
    table.get::<Option<Table>>(field)
}

fn read_mesh(table: &Table) -> mlua::Result<MeshDescriptor> {
    let primitive = match table.get::<Option<String>>("primitive")? {
        Some(text) => Some(
            primitive_from(&text)
                .ok_or_else(|| mlua::Error::runtime(format!("mesh: unknown primitive: {text}")))?,
        ),
        None => None,
    };
    let material = match table.get::<Option<String>>("material")? {
        Some(text) => Some(scene::AssetId::parse(&text).ok_or_else(|| {
            mlua::Error::runtime(format!("mesh: invalid material id: {text}"))
        })?),
        None => None,
    };
    Ok(MeshDescriptor {
        primitive,
        material,
    })
}

fn read_light(table: &Table) -> mlua::Result<LightDescriptor> {
    let kind = match table.get::<Option<String>>("kind")? {
        Some(text) => Some(
            LightKind::parse(&text)
                .ok_or_else(|| mlua::Error::runtime(format!("light: unknown kind: {text}")))?,
        ),
        None => None,
    };
    Ok(LightDescriptor {
        kind,
        color: table.get::<Option<Vector>>("color")?.map(to_vec3),
        intensity: table.get::<Option<f32>>("intensity")?,
        range: table.get::<Option<f32>>("range")?,
        inner_cone_cos: table.get::<Option<f32>>("inner_cone_cos")?,
        outer_cone_cos: table.get::<Option<f32>>("outer_cone_cos")?,
    })
}

fn read_collider(table: &Table) -> mlua::Result<ColliderDescriptor> {
    let shape = match table.get::<Option<String>>("shape")? {
        Some(kind) => Some(read_shape(table, &kind)?),
        None => None,
    };
    let layer = match table.get::<Option<String>>("layer")? {
        Some(text) => Some(
            layer_from(&text)
                .ok_or_else(|| mlua::Error::runtime(format!("collider: unknown layer: {text}")))?,
        ),
        None => None,
    };
    Ok(ColliderDescriptor {
        shape,
        rotation: read_rotation(table)?,
        sensor: table.get::<Option<bool>>("sensor")?,
        layer,
    })
}

fn read_shape(table: &Table, kind: &str) -> mlua::Result<ColliderShape> {
    match kind {
        "box" => Ok(ColliderShape::Box {
            half_extent: table
                .get::<Option<Vector>>("half_extent")?
                .map_or(Vec3::splat(0.5), to_vec3),
        }),
        "sphere" => Ok(ColliderShape::Sphere {
            radius: table.get::<Option<f32>>("radius")?.unwrap_or(0.5),
        }),
        "capsule" => Ok(ColliderShape::Capsule {
            half_height: table.get::<Option<f32>>("half_height")?.unwrap_or(0.5),
            radius: table.get::<Option<f32>>("radius")?.unwrap_or(0.5),
        }),
        "cylinder" => Ok(ColliderShape::Cylinder {
            half_height: table.get::<Option<f32>>("half_height")?.unwrap_or(0.5),
            radius: table.get::<Option<f32>>("radius")?.unwrap_or(0.5),
        }),
        "plane" => Ok(ColliderShape::Plane {
            normal: table.get::<Option<Vector>>("normal")?.map_or(Vec3::Y, to_vec3),
            constant: table.get::<Option<f32>>("constant")?.unwrap_or(0.0),
        }),
        other => Err(mlua::Error::runtime(format!(
            "collider: unknown shape: {other}"
        ))),
    }
}

fn read_rigid_body(table: &Table) -> mlua::Result<RigidBodyDescriptor> {
    let motion = match table.get::<Option<String>>("motion")? {
        Some(text) => Some(
            motion_from(&text).ok_or_else(|| {
                mlua::Error::runtime(format!("rigid_body: unknown motion: {text}"))
            })?,
        ),
        None => None,
    };
    Ok(RigidBodyDescriptor {
        motion,
        mass: table.get::<Option<f32>>("mass")?,
        friction: table.get::<Option<f32>>("friction")?,
        restitution: table.get::<Option<f32>>("restitution")?,
    })
}

fn read_character(table: &Table) -> mlua::Result<CharacterDescriptor> {
    Ok(CharacterDescriptor {
        height: table.get::<Option<f32>>("height")?,
        radius: table.get::<Option<f32>>("radius")?,
        eye_height: table.get::<Option<f32>>("eye_height")?,
        walk_speed: table.get::<Option<f32>>("walk_speed")?,
        sprint_speed: table.get::<Option<f32>>("sprint_speed")?,
        jump_speed: table.get::<Option<f32>>("jump_speed")?,
        gravity: table.get::<Option<f32>>("gravity")?,
    })
}

fn read_rotation(table: &Table) -> mlua::Result<Option<Quat>> {
    let table = match table.get::<Option<Table>>("rotation")? {
        Some(table) => table,
        None => return Ok(None),
    };
    let (x, y, z, w) = (
        table.get::<Option<f32>>(1)?.unwrap_or(0.0),
        table.get::<Option<f32>>(2)?.unwrap_or(0.0),
        table.get::<Option<f32>>(3)?.unwrap_or(0.0),
        table.get::<Option<f32>>(4)?.unwrap_or(1.0),
    );
    let rotation = Quat::from_xyzw(x, y, z, w);
    if !rotation.is_finite() || rotation.length_squared() <= MIN_SCALE {
        return Err(mlua::Error::runtime("invalid rotation"));
    }
    Ok(Some(rotation.normalize()))
}

/// Resolves a module path under `root`, refusing anything that escapes it.
pub(crate) fn resolve(root: &Path, module: &str) -> Result<PathBuf, Error> {
    let path = Path::new(module);
    if path.is_absolute() {
        return Err(Error::Io(format!("module path is absolute: {module}")));
    }
    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => relative.push(part),
            _ => {
                return Err(Error::Io(format!(
                    "module path leaves the script folder: {module}"
                )));
            }
        }
    }
    if relative.extension().is_none_or(|ext| ext != "luau") {
        return Err(Error::Io(format!("module is not a .luau file: {module}")));
    }
    // A path already written relative to the scene ("scripts/door.luau") must not be resolved
    // twice into "scripts/scripts/door.luau"; strip one leading folder named like the root.
    if let Some(folder) = root.file_name()
        && let Some(rest) = relative.strip_prefix(folder).ok().filter(|rest| !rest.as_os_str().is_empty())
    {
        return Ok(root.join(rest));
    }
    Ok(root.join(relative))
}

/// Compiles a module once. Type info only guides native code generation of `--!native` chunks.
pub(crate) fn compile(lua: &Lua, text: &str, name: &str) -> Result<mlua::Function, Error> {
    lua.load(text)
        .set_name(name)
        .into_function()
        .map_err(Error::from)
}

/// An owned handle for an entity a consumer outside `world` (a bridge snapshot, an `Instance`)
/// needs. Shares the host's command queue and token table.
pub(crate) fn entity_ref_full(
    lua: &Lua,
    entity: Entity,
    queue: &Rc<RefCell<Vec<crate::Command>>>,
    tokens: &Rc<RefCell<std::collections::HashMap<u64, Entity>>>,
) -> mlua::Result<AnyUserData> {
    lua.create_userdata(EntityRef {
        target: Target::Entity(entity),
        queue: Rc::clone(queue),
        tokens: Rc::clone(tokens),
    })
}

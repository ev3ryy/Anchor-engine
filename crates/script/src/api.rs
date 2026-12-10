use std::cell::RefCell;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use mlua::{AnyUserData, Lua, Scope, UserData, UserDataMethods};
use scene::{Entity, Quat, Scene, Vec3};

use crate::Command;
use crate::host::Error;

/// A stable handle to a scene entity: index plus generation.
///
/// Scripts may keep these across frames. Mutations are queued, reads go through `world`, because
/// only the world view borrows the scene. A stale handle (despawned, or its slot recycled) is
/// rejected rather than silently retargeted.
pub struct EntityRef {
    entity: Entity,
    queue: Rc<RefCell<Vec<Command>>>,
}

impl EntityRef {
    fn push(&self, command: Command) {
        self.queue.borrow_mut().push(command);
    }
}

impl UserData for EntityRef {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(
            "set_position",
            |_, this, (x, y, z): (f32, f32, f32)| {
                let value = Vec3::new(x, y, z);
                if !value.is_finite() {
                    return Err(mlua::Error::runtime("entity: invalid position"));
                }
                this.push(Command::SetPosition {
                    entity: this.entity,
                    value,
                });
                Ok(())
            },
        );

        methods.add_method("set_yaw", |_, this, yaw: f32| {
            if !yaw.is_finite() {
                return Err(mlua::Error::runtime("entity: invalid angle"));
            }
            this.push(Command::SetRotation {
                entity: this.entity,
                value: Quat::from_rotation_y(yaw),
            });
            Ok(())
        });

        methods.add_method("set_name", |_, this, name: String| {
            this.push(Command::SetName {
                entity: this.entity,
                value: name,
            });
            Ok(())
        });

        methods.add_method("despawn", |_, this, ()| {
            this.push(Command::Despawn {
                entity: this.entity,
            });
            Ok(())
        });
    }
}

/// Handle to one frame's scene and command queue, exposed to scripts as `world`.
struct WorldView<'a> {
    scene: &'a Scene,
    queue: Rc<RefCell<Vec<Command>>>,
}

impl WorldView<'_> {
    fn handle(&self, entity: Entity) -> EntityRef {
        EntityRef {
            entity,
            queue: Rc::clone(&self.queue),
        }
    }

    fn entity(&self, handle: AnyUserData) -> mlua::Result<Entity> {
        let handle = handle.borrow::<EntityRef>()?;
        if self.scene.components(handle.entity).is_err() {
            return Err(mlua::Error::runtime("world: stale entity handle"));
        }
        Ok(handle.entity)
    }
}

impl UserData for WorldView<'_> {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("entity", |_, world, handle: AnyUserData| {
            world.entity(handle).map(|_| ())
        });

        methods.add_method("alive", |_, world, handle: AnyUserData| {
            world.entity(handle).map(|_| true)
        });

        methods.add_method("position", |_, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            let Some((translation, _)) = pose(world.scene, entity) else {
                return Err(mlua::Error::runtime("world: entity has no pose"));
            };
            Ok((translation.x, translation.y, translation.z))
        });

        methods.add_method("yaw", |_, world, handle: AnyUserData| {
            let entity = world.entity(handle)?;
            pose(world.scene, entity)
                .map(|(_, yaw)| yaw)
                .ok_or_else(|| mlua::Error::runtime("world: entity has no pose"))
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
            Ok(world
                .scene
                .iter::<scene::Name>()
                .find(|(_, candidate)| candidate.as_str() == name)
                .map(|(entity, _)| world.handle(entity)))
        });

        methods.add_method(
            "spawn",
            |_, world, (parent, x, y, z): (Option<AnyUserData>, f32, f32, f32)| {
                let position = Vec3::new(x, y, z);
                if !position.is_finite() {
                    return Err(mlua::Error::runtime("world: invalid spawn position"));
                }
                let parent = match parent {
                    Some(handle) => Some(world.entity(handle)?),
                    None => None,
                };
                world.queue.borrow_mut().push(Command::Spawn {
                    parent,
                    position,
                    rotation: Quat::IDENTITY,
                });
                Ok(())
            },
        );

        methods.add_method(
            "debug_line",
            |_, world, (ax, ay, az, bx, by, bz): (f32, f32, f32, f32, f32, f32)| {
                let (a, b) = (Vec3::new(ax, ay, az), Vec3::new(bx, by, bz));
                if !(a.is_finite() && b.is_finite()) {
                    return Err(mlua::Error::runtime("world: invalid debug line"));
                }
                world
                    .queue
                    .borrow_mut()
                    .push(Command::DebugLine { a, b, color: [1.0; 4] });
                Ok(())
            },
        );
    }
}

/// Creates an owned `EntityRef` userdata that scripts may keep across frames.
pub(crate) fn entity_ref(
    lua: &Lua,
    entity: Entity,
    queue: &Rc<RefCell<Vec<Command>>>,
) -> mlua::Result<AnyUserData> {
    lua.create_userdata(EntityRef {
        entity,
        queue: Rc::clone(queue),
    })
}

/// Creates the scoped `world` userdata for one frame.
pub(crate) fn install<'s, 'e: 's>(
    scope: &'s Scope<'s, 'e>,
    scene: &'e Scene,
    queue: &Rc<RefCell<Vec<Command>>>,
) -> mlua::Result<AnyUserData> {
    scope.create_userdata(WorldView {
        scene,
        queue: Rc::clone(queue),
    })
}

fn pose(scene: &Scene, entity: Entity) -> Option<(Vec3, f32)> {
    let dense = scene.dense_of(entity)?;
    let world = scene.world_dense(dense);
    let (_, rotation, translation) = world.to_scale_rotation_translation();
    let forward = rotation * Vec3::NEG_Z;
    Some((translation, forward.x.atan2(-forward.z)))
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

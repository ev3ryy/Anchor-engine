use scene::{Entity, Quat, Vec3};

/// A scene mutation requested by a script.
///
/// Scripts never touch `&mut Scene`; `game` drains these once per frame and applies them in order,
/// which is also the seam a deterministic job system will use to merge shard results.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    SetPosition { entity: Entity, value: Vec3 },
    SetRotation { entity: Entity, value: Quat },
    SetName { entity: Entity, value: String },
    Spawn {
        parent: Option<Entity>,
        position: Vec3,
        rotation: Quat,
    },
    Despawn { entity: Entity },
    DebugLine {
        a: Vec3,
        b: Vec3,
        color: [f32; 4],
    },
}

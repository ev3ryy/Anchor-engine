use scene::{
    AssetId, ColliderShape, CollisionLayer, ComponentId, Entity, FieldSchema, FieldValue,
    MotionType, Primitive, Quat, Vec3,
};

/// What a command acts on.
///
/// `Token` addresses an entity spawned earlier in the same drain: the scene does not know it until
/// the spawn applies, so the handle carries a token and `game` resolves it. Tokens are per-frame and
/// never survive into the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Entity(Entity),
    Token(u64),
}

/// Full description of an entity spawned by a script. Every component is optional so a spawn can
/// be an empty transform or a complete prop in one call.
#[derive(Clone, Debug, PartialEq)]
pub struct SpawnDescriptor {
    pub name: Option<String>,
    pub parent: Option<Target>,
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    pub mesh: Option<MeshDescriptor>,
    pub light: Option<LightDescriptor>,
    pub collider: Option<ColliderDescriptor>,
    pub rigid_body: Option<RigidBodyDescriptor>,
    pub character: Option<CharacterDescriptor>,
}

/// Where and under what parent a script spawns a prefab template.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrefabSpawnDescriptor {
    pub parent: Option<Target>,
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

/// Every field is a partial override: `None` keeps the component's current value (or its default
/// when the component is being added). That is what makes `h:set_character({ walk_speed = 8 })`
/// mean "change the speed, keep everything else".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshDescriptor {
    pub primitive: Option<Primitive>,
    /// Imported mesh asset id; mutually exclusive with `primitive`.
    pub mesh: Option<AssetId>,
    /// `None` resolves to [`scene::DEFAULT_MATERIAL`] on apply.
    pub material: Option<AssetId>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LightDescriptor {
    pub kind: Option<LightKind>,
    pub color: Option<Vec3>,
    pub intensity: Option<f32>,
    pub range: Option<f32>,
    pub inner_cone_cos: Option<f32>,
    pub outer_cone_cos: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
    Directional,
    Point,
    Spot,
}

impl LightKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Directional => "directional",
            Self::Point => "point",
            Self::Spot => "spot",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "directional" => Some(Self::Directional),
            "point" => Some(Self::Point),
            "spot" => Some(Self::Spot),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColliderDescriptor {
    pub shape: Option<ColliderShape>,
    pub rotation: Option<Quat>,
    pub sensor: Option<bool>,
    pub layer: Option<CollisionLayer>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RigidBodyDescriptor {
    pub motion: Option<MotionType>,
    pub mass: Option<f32>,
    pub friction: Option<f32>,
    pub restitution: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CharacterDescriptor {
    pub height: Option<f32>,
    pub radius: Option<f32>,
}

/// A scene mutation requested by a script.
///
/// Scripts never touch `&mut Scene`; `game` drains these once per frame and applies them in order,
/// which is also the seam a deterministic job system will use to merge shard results.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Spawn {
        token: u64,
        descriptor: SpawnDescriptor,
    },
    SpawnPrefab {
        token: u64,
        source: String,
        descriptor: PrefabSpawnDescriptor,
    },
    SetPosition {
        target: Target,
        value: Vec3,
    },
    SetRotation {
        target: Target,
        value: Quat,
    },
    SetScale {
        target: Target,
        value: Vec3,
    },
    SetName {
        target: Target,
        value: String,
    },
    SetParent {
        target: Target,
        parent: Option<Target>,
    },
    SetMesh {
        target: Target,
        value: MeshDescriptor,
    },
    SetLight {
        target: Target,
        value: LightDescriptor,
    },
    SetCollider {
        target: Target,
        value: ColliderDescriptor,
    },
    SetRigidBody {
        target: Target,
        value: RigidBodyDescriptor,
    },
    SetCharacter {
        target: Target,
        value: CharacterDescriptor,
    },
    /// Removes a registered component by id. The editor's own components (`camera`,
    /// `environment`) and `script` are refused in `api.rs`, never recorded here.
    Remove {
        target: Target,
        id: ComponentId,
    },
    /// Writes named fields of an existing component, addressed by registered id. The dynamic path
    /// for components this crate has no descriptor for; an entity that lost the component by
    /// apply time is skipped.
    SetComponent {
        target: Target,
        id: ComponentId,
        fields: Vec<(&'static FieldSchema, FieldValue)>,
    },
    Despawn {
        target: Target,
    },
    DebugLine {
        a: Vec3,
        b: Vec3,
        color: [f32; 4],
    },
    /// Impulse in N·s at the centre of mass. Applied by `game` to `physics` at the next tick.
    ApplyImpulse {
        target: Target,
        impulse: Vec3,
    },
    /// Impulse in N·s at a world-space point, which also spins the body.
    ApplyImpulseAt {
        target: Target,
        impulse: Vec3,
        point: Vec3,
    },
    /// Replaces the body's linear velocity, in m/s.
    SetLinearVelocity {
        target: Target,
        velocity: Vec3,
    },
}

/// The registered component `name` addresses, or the error a script sees. Names come from the
/// process registry, so a project component is addressable exactly like an engine one.
pub fn component_id(name: &str) -> Result<ComponentId, crate::Error> {
    scene::with_registry(|registry| registry.id_named(name))
        .ok_or_else(|| crate::Error::Runtime(format!("unknown component: {name}")))
}

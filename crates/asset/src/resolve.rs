use std::collections::HashMap;

use scene::{
    Animator, AnimatorLoop, AnimatorRootMotion, AssetId, AudioBus, AudioListener, AudioSource,
    Camera, Character, Collider, ColliderShape, CollisionLayer, Environment, Light, Model,
    MotionType, ParticleEmitter, Quat, RigidBody, Transform, Vec3, Vec4,
};

use crate::document::{
    AnimatorLoopValue, AnimatorRootMotionValue, AnimatorValue, AudioBusValue, AudioListenerValue,
    AudioSourceValue, CharacterValue, ColliderShapeValue, ColliderValue, CollisionLayerValue,
    Document, JointAttachmentValue, MotionTypeValue, Node, Override, ParticleEmitterValue,
    RigidBodyValue, TransformValue,
};
use crate::{Assets, Error};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedMesh {
    pub model: Model,
    pub material: AssetId,
}

#[derive(Clone, Debug)]
pub struct ResolvedNode {
    /// Node id from the document, kept so references like [`crate::Document::game_camera`] resolve.
    pub id: u32,
    pub parent: Option<u32>,
    pub name: Option<String>,
    pub transform: Transform,
    pub mesh: Option<ResolvedMesh>,
    pub camera: Option<Camera>,
    pub light: Option<Light>,
    pub environment: Option<Environment>,
    pub collider: Option<Collider>,
    pub rigid_body: Option<RigidBody>,
    pub character: Option<Character>,
    /// Validated module path, or `None` when the script is absent or disabled.
    pub script: Option<String>,
    pub audio_source: Option<AudioSource>,
    pub audio_listener: Option<AudioListener>,
    pub particle_emitter: Option<ParticleEmitter>,
    pub animator: Option<Animator>,
    pub joint_attachment: Option<JointAttachmentValue>,
    /// The node's project components, by name and field. Untrusted until a registry validates it.
    pub extensions: scene::values::Extensions,
}

pub fn resolve(
    document: &Document,
    assets: &Assets,
    path: Option<&str>,
) -> Result<Vec<ResolvedNode>, Error> {
    let mut stack = Vec::new();
    if let Some(path) = path {
        stack.push(path.to_string());
    }
    let mut expanded = Vec::new();
    expand(document, assets, None, &mut stack, &mut expanded)?;
    let mut resolved = Vec::with_capacity(expanded.len());
    for node in expanded {
        resolved.push(ResolvedNode {
            id: node.id,
            parent: node.parent,
            name: node.name,
            transform: to_transform(node.id, &node.transform)?,
            mesh: match &node.mesh {
                None => None,
                Some(mesh) => Some(ResolvedMesh {
                    model: mesh_model(assets, mesh)?,
                    material: assets.material(&mesh.material)?,
                }),
            },
            camera: node.camera.map(|camera| Camera {
                fov_y: camera.fov_y,
                near: camera.near,
                far: camera.far,
            }),
            light: node.light.map(|light| match light.kind {
                crate::document::LightKind::Point => Light::Point {
                    color: Vec3::from_array(light.color),
                    intensity: light.intensity,
                    range: light.range,
                },
                crate::document::LightKind::Spot => Light::Spot {
                    color: Vec3::from_array(light.color),
                    intensity: light.intensity,
                    range: light.range,
                    inner_cone_cos: light.inner_cone_cos,
                    outer_cone_cos: light.outer_cone_cos,
                },
                crate::document::LightKind::Directional => Light::Directional {
                    color: Vec3::from_array(light.color),
                    intensity: light.intensity,
                },
            }),
            collider: match &node.collider {
                None => None,
                Some(collider) => Some(to_collider(node.id, collider)?),
            },
            rigid_body: node.rigid_body.as_ref().map(to_rigid_body),
            character: node.character.as_ref().map(to_character),
            environment: match node.environment {
                None => None,
                Some(environment) => Some(Environment {
                    sky: Vec3::from_array(environment.sky),
                    ground: Vec3::from_array(environment.ground),
                    ambient_intensity: environment.ambient_intensity,
                    skybox: match environment.skybox.as_deref() {
                        None => None,
                        Some(reference) => Some(assets.material(reference)?),
                    },
                    skybox_intensity: environment.skybox_intensity,
                    skybox_rotation: environment.skybox_rotation,
                }),
            },
            script: match &node.script {
                None => None,
                Some(script) if script.module.trim().is_empty() => None,
                Some(script) => Some(script_path(node.id, &script.module)?),
            },
            audio_source: match &node.audio_source {
                None => None,
                Some(source) => Some(AudioSource {
                    clip: match source.clip.as_deref() {
                        None => None,
                        Some(reference) => Some(assets.material(reference)?),
                    },
                    bus: from_audio_bus(source.bus),
                    volume: source.volume,
                    pitch: source.pitch,
                    looping: source.looping,
                    autoplay: source.autoplay,
                    spatial: source.spatial,
                    min_distance: source.min_distance,
                    max_distance: source.max_distance,
                    rolloff: source.rolloff,
                    priority: source.priority,
                }),
            },
            audio_listener: node.audio_listener.map(|listener| AudioListener {
                enabled: listener.enabled,
            }),
            particle_emitter: match &node.particle_emitter {
                None => None,
                Some(emitter) => Some(ParticleEmitter {
                    effect: match emitter.effect.as_deref() {
                        None => None,
                        Some(reference) if reference.trim().is_empty() => None,
                        Some(reference) => Some(assets.material(reference)?),
                    },
                    playing: emitter.playing,
                    seed: emitter.seed,
                    tint: Vec4::from_array(emitter.tint),
                    rate_scale: emitter.rate_scale,
                    time_scale: emitter.time_scale,
                    size_scale: emitter.size_scale,
                }),
            },
            animator: match &node.animator {
                None => None,
                Some(animator) => Some(resolve_animator(assets, animator)?),
            },
            joint_attachment: node.joint_attachment,
            extensions: node.extensions,
        });
    }
    Ok(resolved)
}

struct Expanded {
    id: u32,
    parent: Option<u32>,
    name: Option<String>,
    transform: TransformValue,
    mesh: Option<crate::document::MeshValue>,
    camera: Option<crate::document::CameraValue>,
    light: Option<crate::document::LightValue>,
    environment: Option<crate::document::EnvironmentValue>,
    collider: Option<crate::document::ColliderValue>,
    rigid_body: Option<crate::document::RigidBodyValue>,
    character: Option<crate::document::CharacterValue>,
    script: Option<crate::document::ScriptValue>,
    audio_source: Option<AudioSourceValue>,
    audio_listener: Option<AudioListenerValue>,
    particle_emitter: Option<ParticleEmitterValue>,
    animator: Option<AnimatorValue>,
    joint_attachment: Option<JointAttachmentValue>,
    extensions: scene::values::Extensions,
}

fn resolve_animator(assets: &Assets, value: &AnimatorValue) -> Result<Animator, Error> {
    let rig = match AssetId::parse(&value.rig) {
        Some(id) => id,
        None => assets.material(&value.rig).unwrap_or_default(),
    };
    let clip = match value.clip.as_deref() {
        None => None,
        Some(reference) if reference.trim().is_empty() => None,
        Some(reference) => match AssetId::parse(reference) {
            Some(id) => Some(id),
            None => assets.material(reference).ok(),
        },
    };
    if !value.speed.is_finite() {
        return Err(Error::Parse("animator speed is not finite".to_string()));
    }
    Ok(Animator {
        rig,
        clip,
        playing: value.playing,
        looping: value.looping.map(|looping| match looping {
            AnimatorLoopValue::Once => AnimatorLoop::Once,
            AnimatorLoopValue::Loop => AnimatorLoop::Loop,
            AnimatorLoopValue::PingPong => AnimatorLoop::PingPong,
        }),
        speed: value.speed.clamp(-16.0, 16.0),
        root_motion: match value.root_motion {
            AnimatorRootMotionValue::None => AnimatorRootMotion::None,
            AnimatorRootMotionValue::Extract => AnimatorRootMotion::Extract,
        },
    })
}

/// Validates a script module path from an untrusted document.
///
/// The path must be relative, contain no parent or current-directory components, and name a
/// `.luau` file, so a scene can never point the host outside the workspace.
fn script_path(id: u32, module: &str) -> Result<String, Error> {
    let path = std::path::Path::new(module);
    if path.is_absolute() {
        return Err(Error::Script(format!("node {id}: module path is absolute")));
    }
    let mut named = false;
    for component in path.components() {
        match component {
            std::path::Component::Normal(part) => {
                named |= !part.is_empty();
            }
            _ => {
                return Err(Error::Script(format!(
                    "node {id}: module path leaves the scene folder"
                )));
            }
        }
    }
    if !named || !path.extension().is_some_and(|ext| ext == "luau") {
        return Err(Error::Script(format!(
            "node {id}: module must be a .luau file"
        )));
    }
    Ok(module.to_string())
}

fn mesh_model(assets: &Assets, mesh: &crate::document::MeshValue) -> Result<Model, Error> {
    if let Some(source) = &mesh.source {
        return Ok(Model::Mesh(assets.material(source)?));
    }
    Ok(Model::Primitive(mesh.primitive.to_primitive()))
}

fn expand(
    document: &Document,
    assets: &Assets,
    attach: Option<u32>,
    stack: &mut Vec<String>,
    output: &mut Vec<Expanded>,
) -> Result<(), Error> {
    check_links(&document.nodes)?;
    for index in root_indexes(&document.nodes) {
        place(&document.nodes, index, attach, assets, stack, output)?;
    }
    Ok(())
}

fn place(
    nodes: &[Node],
    index: usize,
    parent: Option<u32>,
    assets: &Assets,
    stack: &mut Vec<String>,
    output: &mut Vec<Expanded>,
) -> Result<(), Error> {
    let node = &nodes[index];
    if let Some(prefab) = &node.prefab {
        if nodes.iter().any(|other| other.parent == Some(node.id)) {
            return Err(Error::PrefabChildren(node.id));
        }
        if stack.iter().any(|path| path == &prefab.source) {
            return Err(Error::Cycle(prefab.source.clone()));
        }
        let source = assets
            .scene(&prefab.source)
            .ok_or_else(|| Error::UnknownAsset(prefab.source.clone()))?;
        let mut inner = source.nodes.clone();
        check_links(&inner)?;
        let roots = root_indexes(&inner);
        if roots.len() != 1 {
            return Err(Error::PrefabRoot(prefab.source.clone()));
        }
        let root = &mut inner[roots[0]];
        root.transform = node.transform.clone();
        if node.name.is_some() {
            root.name.clone_from(&node.name);
        }
        if node.mesh.is_some() {
            root.mesh.clone_from(&node.mesh);
        }
        if node.camera.is_some() {
            root.camera.clone_from(&node.camera);
        }
        if node.light.is_some() {
            root.light.clone_from(&node.light);
        }
        if node.environment.is_some() {
            root.environment.clone_from(&node.environment);
        }
        if node.collider.is_some() {
            root.collider.clone_from(&node.collider);
        }
        if node.rigid_body.is_some() {
            root.rigid_body.clone_from(&node.rigid_body);
        }
        if node.character.is_some() {
            root.character.clone_from(&node.character);
        }
        if node.audio_source.is_some() {
            root.audio_source.clone_from(&node.audio_source);
        }
        if node.audio_listener.is_some() {
            root.audio_listener.clone_from(&node.audio_listener);
        }
        if node.particle_emitter.is_some() {
            root.particle_emitter.clone_from(&node.particle_emitter);
        }
        if node.animator.is_some() {
            root.animator.clone_from(&node.animator);
        }
        if node.joint_attachment.is_some() {
            root.joint_attachment.clone_from(&node.joint_attachment);
        }
        for (name, fields) in &node.extensions {
            root.extensions.insert(name.clone(), fields.clone());
        }
        for replacement in &prefab.overrides {
            apply_override(&mut inner, replacement)?;
        }
        stack.push(prefab.source.clone());
        let nested = Document {
            guid: source.guid.clone(),
            nodes: inner,
            materials: std::collections::BTreeMap::new(),
            meshes: std::collections::BTreeMap::new(),
            sounds: std::collections::BTreeMap::new(),
            particles: std::collections::BTreeMap::new(),
            rigs: std::collections::BTreeMap::new(),
            animations: std::collections::BTreeMap::new(),
            game_camera: None,
        };
        expand(&nested, assets, parent, stack, output)?;
        stack.pop();
        return Ok(());
    }
    let index_in_output = output.len() as u32;
    output.push(Expanded {
        id: node.id,
        parent,
        name: node.name.clone(),
        transform: node.transform.clone(),
        mesh: node.mesh.clone(),
        camera: node.camera.clone(),
        light: node.light.clone(),
        environment: node.environment.clone(),
        collider: node.collider,
        rigid_body: node.rigid_body,
        character: node.character,
        script: node.script.clone(),
        audio_source: node.audio_source.clone(),
        audio_listener: node.audio_listener.clone(),
        particle_emitter: node.particle_emitter.clone(),
        animator: node.animator.clone(),
        joint_attachment: node.joint_attachment.clone(),
        extensions: node.extensions.clone(),
    });
    for child in nodes
        .iter()
        .enumerate()
        .filter(|(_, child)| child.parent == Some(node.id))
        .map(|(index, _)| index)
    {
        place(nodes, child, Some(index_in_output), assets, stack, output)?;
    }
    Ok(())
}

fn apply_override(nodes: &mut [Node], replacement: &Override) -> Result<(), Error> {
    let node = nodes
        .iter_mut()
        .find(|node| node.id == replacement.id)
        .ok_or(Error::MissingId(replacement.id))?;
    if let Some(transform) = &replacement.transform {
        node.transform = transform.clone();
    }
    if let Some(name) = &replacement.name {
        node.name = Some(name.clone());
    }
    if let Some(mesh) = &replacement.mesh {
        node.mesh = Some(mesh.clone());
    }
    if let Some(camera) = &replacement.camera {
        node.camera = Some(camera.clone());
    }
    if let Some(light) = &replacement.light {
        node.light = Some(light.clone());
    }
    if let Some(environment) = &replacement.environment {
        node.environment = Some(environment.clone());
    }
    if let Some(collider) = &replacement.collider {
        node.collider = Some(*collider);
    }
    if let Some(rigid_body) = &replacement.rigid_body {
        node.rigid_body = Some(*rigid_body);
    }
    if let Some(character) = &replacement.character {
        node.character = Some(*character);
    }
    if let Some(script) = &replacement.script {
        node.script = Some(script.clone());
    }
    if let Some(audio_source) = &replacement.audio_source {
        node.audio_source = Some(audio_source.clone());
    }
    if let Some(audio_listener) = &replacement.audio_listener {
        node.audio_listener = Some(audio_listener.clone());
    }
    if let Some(particle_emitter) = &replacement.particle_emitter {
        node.particle_emitter = Some(particle_emitter.clone());
    }
    if let Some(animator) = &replacement.animator {
        node.animator = Some(animator.clone());
    }
    Ok(())
}

fn from_audio_bus(bus: AudioBusValue) -> AudioBus {
    match bus {
        AudioBusValue::Master => AudioBus::Master,
        AudioBusValue::Music => AudioBus::Music,
        AudioBusValue::Sfx => AudioBus::Sfx,
        AudioBusValue::Ui => AudioBus::Ui,
    }
}

fn to_collider(id: u32, value: &ColliderValue) -> Result<Collider, Error> {
    let rotation = Quat::from_xyzw(
        value.rotation[0],
        value.rotation[1],
        value.rotation[2],
        value.rotation[3],
    );
    if !rotation.is_normalized() {
        return Err(Error::Rotation(id));
    }
    let shape = match value.shape {
        ColliderShapeValue::Box { half_extent } => ColliderShape::Box {
            half_extent: Vec3::from_array(half_extent),
        },
        ColliderShapeValue::Sphere { radius } => ColliderShape::Sphere { radius },
        ColliderShapeValue::Capsule {
            half_height,
            radius,
        } => ColliderShape::Capsule {
            half_height,
            radius,
        },
        ColliderShapeValue::Cylinder {
            half_height,
            radius,
        } => ColliderShape::Cylinder {
            half_height,
            radius,
        },
        ColliderShapeValue::Plane { normal, constant } => ColliderShape::Plane {
            normal: Vec3::from_array(normal),
            constant,
        },
    };
    Ok(Collider {
        shape,
        offset: Vec3::from_array(value.offset),
        rotation,
        sensor: value.sensor,
        layer: match value.layer {
            CollisionLayerValue::World => CollisionLayer::World,
            CollisionLayerValue::Prop => CollisionLayer::Prop,
            CollisionLayerValue::Character => CollisionLayer::Character,
        },
    })
}

fn to_rigid_body(value: &RigidBodyValue) -> RigidBody {
    RigidBody {
        motion: match value.motion {
            MotionTypeValue::Static => MotionType::Static,
            MotionTypeValue::Kinematic => MotionType::Kinematic,
            MotionTypeValue::Dynamic => MotionType::Dynamic,
        },
        mass: value.mass,
        friction: value.friction,
        restitution: value.restitution,
        linear_damping: value.linear_damping,
        angular_damping: value.angular_damping,
        gravity_factor: value.gravity_factor,
        allow_sleeping: value.allow_sleeping,
        continuous: value.continuous,
    }
}

fn to_character(value: &CharacterValue) -> Character {
    Character {
        height: value.height,
        radius: value.radius,
    }
}

fn check_links(nodes: &[Node]) -> Result<(), Error> {
    let mut ids = HashMap::new();
    for (index, node) in nodes.iter().enumerate() {
        if ids.insert(node.id, index).is_some() {
            return Err(Error::DuplicateId(node.id));
        }
    }
    for node in nodes {
        if let Some(parent) = node.parent
            && !ids.contains_key(&parent)
        {
            return Err(Error::MissingParent(parent));
        }
    }
    let mut state = vec![0u8; nodes.len()];
    for start in 0..nodes.len() {
        if state[start] != 0 {
            continue;
        }
        let mut path = Vec::new();
        let mut cursor = start;
        loop {
            if state[cursor] == 2 {
                break;
            }
            if state[cursor] == 1 {
                return Err(Error::NodeCycle(nodes[cursor].id));
            }
            state[cursor] = 1;
            path.push(cursor);
            match nodes[cursor].parent {
                None => break,
                Some(parent) => cursor = ids[&parent],
            }
        }
        for index in path {
            state[index] = 2;
        }
    }
    Ok(())
}

fn root_indexes(nodes: &[Node]) -> Vec<usize> {
    nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.parent.is_none())
        .map(|(index, _)| index)
        .collect()
}

pub fn to_transform(id: u32, value: &TransformValue) -> Result<Transform, Error> {
    let rotation = Quat::from_xyzw(
        value.rotation[0],
        value.rotation[1],
        value.rotation[2],
        value.rotation[3],
    );
    if !rotation.is_normalized() {
        return Err(Error::Rotation(id));
    }
    Ok(Transform {
        translation: Vec3::from_array(value.translation),
        rotation,
        scale: Vec3::from_array(value.scale),
    })
}

pub fn from_transform(value: Transform) -> TransformValue {
    TransformValue {
        translation: value.translation.to_array(),
        rotation: value.rotation.to_array(),
        scale: value.scale.to_array(),
    }
}

use scene::{
    Animator, AnimatorLoop, AnimatorRootMotion, AssetId, AudioBus, AudioListener, AudioSource,
    Camera, Character, Collider, ColliderShape, CollisionLayer, Environment, JointAttachment,
    Light, MeshRenderer, Model, MotionType, Name, ParticleEmitter, RigidBody, Scene, Script,
};

use crate::document::{
    AnimatorLoopValue, AnimatorRootMotionValue, AnimatorValue, AudioBusValue, AudioListenerValue,
    AudioSourceValue, CameraValue, CharacterValue, ColliderShapeValue, ColliderValue,
    CollisionLayerValue, Document, EnvironmentValue, JointAttachmentValue, LightKind, LightValue,
    MeshValue, MotionTypeValue, Node, ParticleEmitterValue, PrimitiveValue, RigidBodyValue,
    ScriptValue,
};
use crate::resolve::{self, from_transform};
use crate::{Assets, Error};

pub fn document_to_scene(document: &Document, assets: &Assets) -> Result<Scene, Error> {
    document_to_scene_with_camera(document, assets).map(|(scene, _)| scene)
}

/// Loads a scene and resolves [`Document::game_camera`] to the entity it names.
///
/// A camera on a prefab instance root cannot be selected: expansion keeps the prefab's node id,
/// not the instance's.
pub fn document_to_scene_with_camera(
    document: &Document,
    assets: &Assets,
) -> Result<(Scene, Option<scene::Entity>), Error> {
    let loaded = document_to_scene_with_report(document, assets)?;
    Ok((loaded.scene, loaded.game_camera))
}

/// A loaded scene plus the project-component problems the registry could not place.
///
/// A component name no registry entry has keeps its value in the `.ron`; the loader reports it
/// rather than failing, so a scene written by another build still opens.
pub struct Loaded {
    pub scene: Scene,
    pub game_camera: Option<scene::Entity>,
    pub warnings: Vec<scene::values::ExtensionWarning>,
}

pub fn document_to_scene_with_report(
    document: &Document,
    assets: &Assets,
) -> Result<Loaded, Error> {
    let resolved = resolve::resolve(document, assets, None)?;
    let mut scene = Scene::new();
    let mut spawned = Vec::with_capacity(resolved.len());
    for node in &resolved {
        let entity = match node.parent {
            Some(parent) => scene
                .spawn_child(spawned[parent as usize])
                .expect("parent is live"),
            None => scene.spawn(),
        };
        scene
            .set_local_position(entity, node.transform.translation)
            .expect("fresh entity");
        scene
            .set_local_rotation(entity, node.transform.rotation)
            .expect("fresh entity");
        scene
            .set_local_scale(entity, node.transform.scale)
            .expect("fresh entity");
        if let Some(name) = &node.name {
            scene
                .insert(entity, Name::new(name.clone()))
                .expect("fresh entity");
        }
        if let Some(mesh) = node.mesh {
            scene
                .insert(
                    entity,
                    MeshRenderer {
                        model: mesh.model,
                        material: mesh.material,
                    },
                )
                .expect("fresh entity");
        }
        if let Some(camera) = node.camera {
            scene.insert(entity, camera).expect("fresh entity");
        }
        if let Some(light) = node.light {
            scene.insert(entity, light).expect("fresh entity");
        }
        if let Some(environment) = node.environment {
            scene.insert(entity, environment).expect("fresh entity");
        }
        if let Some(collider) = node.collider {
            scene.insert(entity, collider).expect("fresh entity");
        }
        if let Some(body) = node.rigid_body {
            scene.insert(entity, body).expect("fresh entity");
        }
        if let Some(character) = node.character {
            scene.insert(entity, character).expect("fresh entity");
        }
        if let Some(module) = &node.script {
            scene
                .insert(
                    entity,
                    Script {
                        module: module.clone(),
                    },
                )
                .expect("fresh entity");
        }
        if let Some(audio_source) = node.audio_source {
            scene.insert(entity, audio_source).expect("fresh entity");
        }
        if let Some(audio_listener) = node.audio_listener {
            scene.insert(entity, audio_listener).expect("fresh entity");
        }
        if let Some(particle_emitter) = node.particle_emitter {
            scene
                .insert(entity, particle_emitter)
                .expect("fresh entity");
        }
        if let Some(animator) = node.animator {
            scene.insert(entity, animator).expect("fresh entity");
        }
        spawned.push(entity);
    }
    // Project components after every node exists: an entity-valued field names another node.
    let mut warnings = Vec::new();
    let mut node_entities = std::collections::HashMap::with_capacity(resolved.len());
    for (index, node) in resolved.iter().enumerate() {
        node_entities.insert(node.id, spawned[index]);
    }
    for (index, node) in resolved.iter().enumerate() {
        let Some(attachment) = &node.joint_attachment else {
            continue;
        };
        let animator = match attachment.animator {
            Some(saved) => match node_entities.get(&saved).copied() {
                Some(entity) => Some(entity),
                None => {
                    warnings.push(scene::values::ExtensionWarning {
                        component: "joint_attachment".to_string(),
                        field: Some("animator".to_string()),
                        reason: "entity not found",
                    });
                    None
                }
            },
            None => None,
        };
        let rotation = scene::Quat::from_xyzw(
            attachment.rotation[0],
            attachment.rotation[1],
            attachment.rotation[2],
            attachment.rotation[3],
        );
        if !rotation.is_normalized()
            || attachment.translation.iter().any(|value| !value.is_finite())
            || attachment.scale.iter().any(|value| !value.is_finite())
            || attachment.joint.is_empty()
        {
            warnings.push(scene::values::ExtensionWarning {
                component: "joint_attachment".to_string(),
                field: Some("transform".to_string()),
                reason: "invalid value",
            });
            continue;
        }
        scene
            .insert(
                spawned[index],
                JointAttachment {
                    animator,
                    joint: attachment.joint.clone(),
                    translation: scene::Vec3::from_array(attachment.translation),
                    rotation,
                    scale: scene::Vec3::from_array(attachment.scale),
                },
            )
            .expect("fresh entity");
    }
    scene::with_registry(|registry| {
        for (index, node) in resolved.iter().enumerate() {
            if node.extensions.is_empty() {
                continue;
            }
            warnings.extend(scene::values::apply_extensions(
                &mut scene,
                spawned[index],
                &node.extensions,
                registry,
                |saved| node_entities.get(&saved).copied(),
            ));
        }
    });
    scene.update();
    let game_camera = document
        .game_camera
        .and_then(|id| resolved.iter().position(|node| node.id == id))
        .and_then(|index| spawned.get(index).copied());
    Ok(Loaded {
        scene,
        game_camera,
        warnings,
    })
}

pub fn scene_to_document(scene: &Scene, guid: &str, assets: &Assets) -> Result<Document, Error> {
    scene_to_document_with_camera(scene, guid, assets, None)
}

/// Writes a scene, resolving an external asset id to the path a file should store.
///
/// `asset_path` covers material and imported-mesh ids, engine components and project components
/// alike; `None` stores the id's canonical form, which reloads only when the asset is built in.
pub fn scene_to_document_with_lookup(
    scene: &Scene,
    guid: &str,
    asset_path: impl Fn(scene::AssetId) -> Option<String>,
    game_camera: Option<scene::Entity>,
) -> Result<Document, Error> {
    scene_to_document_inner(scene, guid, asset_path, game_camera)
}

pub fn scene_to_document_with_camera(
    scene: &Scene,
    guid: &str,
    assets: &Assets,
    game_camera: Option<scene::Entity>,
) -> Result<Document, Error> {
    scene_to_document_inner(scene, guid, |id| assets.path(id), game_camera)
}

fn scene_to_document_inner(
    scene: &Scene,
    guid: &str,
    asset_path: impl Fn(scene::AssetId) -> Option<String>,
    game_camera: Option<scene::Entity>,
) -> Result<Document, Error> {
    let guid = AssetId::parse(guid).ok_or_else(|| Error::Guid(guid.to_string()))?;
    let mut order = Vec::new();
    fn walk(scene: &Scene, entity: scene::Entity, order: &mut Vec<scene::Entity>) {
        order.push(entity);
        for child in scene.children(entity).expect("live entity") {
            walk(scene, child, order);
        }
    }
    for root in scene.roots() {
        walk(scene, root, &mut order);
    }
    let mut ids = std::collections::HashMap::new();
    for (index, entity) in order.iter().enumerate() {
        ids.insert(*entity, (index as u32) + 1);
    }
    let mut nodes = Vec::with_capacity(order.len());
    let mut rig_refs = std::collections::BTreeSet::new();
    let mut animation_refs = std::collections::BTreeSet::new();
    for entity in order {
        let parent = scene
            .parent(entity)
            .expect("live entity")
            .map(|parent| ids[&parent]);
        let mesh = scene
            .get::<MeshRenderer>(entity)
            .expect("live entity")
            .map(|mesh| {
                let (primitive, source) = match mesh.model {
                    Model::Primitive(primitive) => {
                        (PrimitiveValue::from_primitive(primitive), None)
                    }
                    Model::Mesh(id) => (PrimitiveValue::Cube, Some(id.canonical())),
                };
                MeshValue {
                    primitive,
                    material: asset_path(mesh.material)
                        .unwrap_or_else(|| mesh.material.canonical()),
                    source,
                }
            });
        let camera = scene
            .get::<Camera>(entity)
            .expect("live entity")
            .copied()
            .map(|camera| CameraValue {
                fov_y: camera.fov_y,
                near: camera.near,
                far: camera.far,
            });
        let light = scene
            .get::<Light>(entity)
            .expect("live entity")
            .copied()
            .map(|light| {
                let (kind, color, intensity, range, inner_cone_cos, outer_cone_cos) = match light {
                    Light::Directional { color, intensity } => (
                        LightKind::Directional,
                        color,
                        intensity,
                        default_range(),
                        default_inner(),
                        default_outer(),
                    ),
                    Light::Point {
                        color,
                        intensity,
                        range,
                    } => (
                        LightKind::Point,
                        color,
                        intensity,
                        range,
                        default_inner(),
                        default_outer(),
                    ),
                    Light::Spot {
                        color,
                        intensity,
                        range,
                        inner_cone_cos,
                        outer_cone_cos,
                    } => (
                        LightKind::Spot,
                        color,
                        intensity,
                        range,
                        inner_cone_cos,
                        outer_cone_cos,
                    ),
                };
                LightValue {
                    color: color.to_array(),
                    intensity,
                    kind,
                    range,
                    inner_cone_cos,
                    outer_cone_cos,
                }
            });
        let environment = scene
            .get::<Environment>(entity)
            .expect("live entity")
            .copied()
            .map(|environment| EnvironmentValue {
                sky: environment.sky.to_array(),
                ground: environment.ground.to_array(),
                ambient_intensity: environment.ambient_intensity,
                skybox: environment
                    .skybox
                    .map(|id| asset_path(id).unwrap_or_else(|| id.canonical())),
                skybox_intensity: environment.skybox_intensity,
                skybox_rotation: environment.skybox_rotation,
            });
        let collider = scene
            .get::<Collider>(entity)
            .expect("live entity")
            .copied()
            .map(from_collider);
        let rigid_body = scene
            .get::<RigidBody>(entity)
            .expect("live entity")
            .copied()
            .map(from_rigid_body);
        let character = scene
            .get::<Character>(entity)
            .expect("live entity")
            .copied()
            .map(from_character);
        let script = scene
            .get::<Script>(entity)
            .expect("live entity")
            .map(|script| ScriptValue {
                module: script.module.clone(),
            });
        let audio_source = scene
            .get::<AudioSource>(entity)
            .expect("live entity")
            .map(|source| AudioSourceValue {
                clip: source
                    .clip
                    .map(|id| asset_path(id).unwrap_or_else(|| id.canonical())),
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
            });
        let audio_listener = scene
            .get::<AudioListener>(entity)
            .expect("live entity")
            .map(|listener| AudioListenerValue {
                enabled: listener.enabled,
            });
        let particle_emitter = scene
            .get::<ParticleEmitter>(entity)
            .expect("live entity")
            .map(|emitter| ParticleEmitterValue {
                effect: emitter
                    .effect
                    .map(|id| asset_path(id).unwrap_or_else(|| id.canonical())),
                playing: emitter.playing,
                seed: emitter.seed,
                tint: emitter.tint.to_array(),
                rate_scale: emitter.rate_scale,
                time_scale: emitter.time_scale,
                size_scale: emitter.size_scale,
            });
        let animator = scene
            .get::<Animator>(entity)
            .expect("live entity")
            .map(|animator| {
                rig_refs.insert(animator.rig);
                if let Some(clip) = animator.clip {
                    animation_refs.insert(clip);
                }
                AnimatorValue {
                    rig: animator.rig.canonical(),
                    clip: animator.clip.map(|clip| clip.canonical()),
                    playing: animator.playing,
                    looping: animator.looping.map(|looping| match looping {
                        AnimatorLoop::Once => AnimatorLoopValue::Once,
                        AnimatorLoop::Loop => AnimatorLoopValue::Loop,
                        AnimatorLoop::PingPong => AnimatorLoopValue::PingPong,
                    }),
                    speed: animator.speed,
                    root_motion: match animator.root_motion {
                        AnimatorRootMotion::None => AnimatorRootMotionValue::None,
                        AnimatorRootMotion::Extract => AnimatorRootMotionValue::Extract,
                    },
                }
            });
        let joint_attachment = scene
            .get::<JointAttachment>(entity)
            .expect("live entity")
            .map(|attachment| JointAttachmentValue {
                animator: attachment.animator.and_then(|target| ids.get(&target).copied()),
                joint: attachment.joint.clone(),
                translation: attachment.translation.to_array(),
                rotation: attachment.rotation.to_array(),
                scale: attachment.scale.to_array(),
            });
        let extensions = scene::values::read_extensions(
            scene,
            entity,
            |target| ids.get(&target).copied(),
            &asset_path,
        );
        nodes.push(Node {
            id: ids[&entity],
            parent,
            name: scene
                .get::<Name>(entity)
                .expect("live entity")
                .map(|name| name.as_str().to_string()),
            transform: from_transform(scene.local(entity).expect("live entity")),
            mesh,
            camera,
            light,
            environment,
            collider,
            rigid_body,
            character,
            script,
            audio_source,
            audio_listener,
            particle_emitter,
            animator,
            joint_attachment,
            extensions,
            prefab: None,
        });
    }
    let mut rigs = std::collections::BTreeMap::new();
    for id in rig_refs {
        if let Some(path) = asset_path(id) {
            rigs.insert(id.canonical(), path);
        }
    }
    let mut animations = std::collections::BTreeMap::new();
    for id in animation_refs {
        if let Some(path) = asset_path(id) {
            animations.insert(id.canonical(), path);
        }
    }
    Ok(Document {
        guid: guid.canonical(),
        nodes,
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        sounds: std::collections::BTreeMap::new(),
        particles: std::collections::BTreeMap::new(),
        rigs,
        animations,
        game_camera: game_camera.and_then(|entity| ids.get(&entity).copied()),
    })
}

fn from_audio_bus(bus: AudioBus) -> AudioBusValue {
    match bus {
        AudioBus::Master => AudioBusValue::Master,
        AudioBus::Music => AudioBusValue::Music,
        AudioBus::Sfx => AudioBusValue::Sfx,
        AudioBus::Ui => AudioBusValue::Ui,
    }
}

fn from_collider(collider: Collider) -> ColliderValue {
    ColliderValue {
        shape: match collider.shape {
            ColliderShape::Box { half_extent } => ColliderShapeValue::Box {
                half_extent: half_extent.to_array(),
            },
            ColliderShape::Sphere { radius } => ColliderShapeValue::Sphere { radius },
            ColliderShape::Capsule {
                half_height,
                radius,
            } => ColliderShapeValue::Capsule {
                half_height,
                radius,
            },
            ColliderShape::Cylinder {
                half_height,
                radius,
            } => ColliderShapeValue::Cylinder {
                half_height,
                radius,
            },
            ColliderShape::Plane { normal, constant } => ColliderShapeValue::Plane {
                normal: normal.to_array(),
                constant,
            },
        },
        offset: collider.offset.to_array(),
        rotation: collider.rotation.to_array(),
        sensor: collider.sensor,
        layer: match collider.layer {
            CollisionLayer::World => CollisionLayerValue::World,
            CollisionLayer::Prop => CollisionLayerValue::Prop,
            CollisionLayer::Character => CollisionLayerValue::Character,
        },
    }
}

fn from_rigid_body(body: RigidBody) -> RigidBodyValue {
    RigidBodyValue {
        motion: match body.motion {
            MotionType::Static => MotionTypeValue::Static,
            MotionType::Kinematic => MotionTypeValue::Kinematic,
            MotionType::Dynamic => MotionTypeValue::Dynamic,
        },
        mass: body.mass,
        friction: body.friction,
        restitution: body.restitution,
        linear_damping: body.linear_damping,
        angular_damping: body.angular_damping,
        gravity_factor: body.gravity_factor,
        allow_sleeping: body.allow_sleeping,
        continuous: body.continuous,
    }
}

fn from_character(character: Character) -> CharacterValue {
    CharacterValue {
        height: character.height,
        radius: character.radius,
    }
}

fn default_range() -> f32 {
    8.0
}

fn default_inner() -> f32 {
    0.93969262
}

fn default_outer() -> f32 {
    0.81915206
}

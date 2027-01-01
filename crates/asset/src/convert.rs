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
use std::collections::HashMap;
use std::path::{Path, PathBuf};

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
/// One prefab instance expanded into the loaded scene.
#[derive(Clone, Debug)]
pub struct PrefabBinding {
    pub source: String,
    pub source_path: PathBuf,
    pub root: scene::Entity,
    /// `(source prefab document node id, expanded entity)` for nodes declared directly by it.
    pub nodes: Vec<(u32, scene::Entity)>,
}

pub struct Loaded {
    pub scene: Scene,
    pub game_camera: Option<scene::Entity>,
    pub warnings: Vec<scene::values::ExtensionWarning>,
    pub prefab_bindings: Vec<PrefabBinding>,
    pub dependencies: Vec<PathBuf>,
    /// `(document node id, entity)` for nodes declared directly by the loaded document.
    pub node_entities: Vec<(u32, scene::Entity)>,
}

pub fn document_to_scene_with_report(
    document: &Document,
    assets: &Assets,
) -> Result<Loaded, Error> {
    document_to_scene_in(document, assets, None, None)
}

/// Loads a document against prefab sources indexed under absolute paths relative to `base_dir`.
pub fn document_to_scene_in(
    document: &Document,
    assets: &Assets,
    path: Option<&str>,
    base_dir: Option<&Path>,
) -> Result<Loaded, Error> {
    let resolution = resolve::resolve_in(document, assets, path, base_dir)?;
    let resolved = resolution.nodes;
    let mut scene = Scene::new();
    let (spawned, warnings, _) =
        spawn_resolved(&resolved, &mut scene, None, scene::Transform::default());
    let game_camera = document
        .game_camera
        .and_then(|id| resolved.iter().position(|node| node.id == id))
        .and_then(|index| spawned.get(index).copied());
    let prefab_bindings = resolution
        .instances
        .into_iter()
        .filter_map(|instance| {
            let root = *spawned.get(instance.root_index)?;
            let nodes = instance
                .nodes
                .into_iter()
                .filter_map(|(id, index)| spawned.get(index).map(|entity| (id, *entity)))
                .collect();
            Some(PrefabBinding {
                source: instance.source,
                source_path: instance.source_path,
                root,
                nodes,
            })
        })
        .collect();
    let node_entities = resolved
        .iter()
        .enumerate()
        .filter(|(_, node)| node.root_node)
        .filter_map(|(index, node)| spawned.get(index).map(|entity| (node.id, *entity)))
        .collect();
    Ok(Loaded {
        scene,
        game_camera,
        warnings,
        prefab_bindings,
        dependencies: resolution.dependencies,
        node_entities,
    })
}

/// Spawns a prefab document into an existing scene under `anchor` at `pose`.
pub struct InstantiatedPrefab {
    pub root: scene::Entity,
    pub nodes: Vec<(u32, scene::Entity)>,
    pub entities: Vec<scene::Entity>,
    pub warnings: Vec<scene::values::ExtensionWarning>,
}

pub fn instantiate_prefab_in(
    scene: &mut Scene,
    document: &Document,
    assets: &Assets,
    path: Option<&str>,
    base_dir: Option<&Path>,
    anchor: Option<scene::Entity>,
    pose: scene::Transform,
) -> Result<InstantiatedPrefab, Error> {
    let resolution = resolve::resolve_in(document, assets, path, base_dir)?;
    let resolved = resolution.nodes;
    let root = resolved
        .iter()
        .position(|node| node.parent.is_none())
        .ok_or_else(|| Error::PrefabRoot(document.guid.clone()))?;
    let (spawned, warnings, _) = spawn_resolved(&resolved, scene, anchor, pose);
    let nodes = resolved
        .iter()
        .enumerate()
        .filter(|(_, node)| node.root_node)
        .filter_map(|(index, node)| spawned.get(index).map(|entity| (node.id, *entity)))
        .collect();
    let root = *spawned
        .get(root)
        .ok_or_else(|| Error::PrefabRoot(document.guid.clone()))?;
    Ok(InstantiatedPrefab {
        root,
        nodes,
        entities: spawned,
        warnings,
    })
}

fn compose_pose(pose: scene::Transform, local: scene::Transform) -> scene::Transform {
    scene::Transform {
        translation: pose.translation
            + pose.rotation * (pose.scale * local.translation),
        rotation: pose.rotation * local.rotation,
        scale: pose.scale * local.scale,
    }
}

fn spawn_resolved(
    resolved: &[resolve::ResolvedNode],
    scene: &mut Scene,
    anchor: Option<scene::Entity>,
    pose: scene::Transform,
) -> (
    Vec<scene::Entity>,
    Vec<scene::values::ExtensionWarning>,
    HashMap<u32, scene::Entity>,
) {
    let mut spawned = Vec::with_capacity(resolved.len());
    for node in resolved {
        let entity = match node.parent {
            Some(parent) => scene
                .spawn_child(spawned[parent as usize])
                .expect("parent is live"),
            None => match anchor {
                Some(anchor) => scene.spawn_child(anchor).unwrap_or_else(|_| scene.spawn()),
                None => scene.spawn(),
            },
        };
        let local = if node.parent.is_none() {
            compose_pose(pose, node.transform)
        } else {
            node.transform
        };
        scene
            .set_local_position(entity, local.translation)
            .expect("fresh entity");
        scene
            .set_local_rotation(entity, local.rotation)
            .expect("fresh entity");
        scene
            .set_local_scale(entity, local.scale)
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
            scene.insert(entity, particle_emitter).expect("fresh entity");
        }
        if let Some(animator) = node.animator {
            scene.insert(entity, animator).expect("fresh entity");
        }
        spawned.push(entity);
    }
    let mut warnings = Vec::new();
    let mut node_entities = HashMap::with_capacity(resolved.len());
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
                scene,
                spawned[index],
                &node.extensions,
                registry,
                |saved| node_entities.get(&saved).copied(),
            ));
        }
    });
    scene.update();
    (spawned, warnings, node_entities)
}

/// Serializes the subtree rooted at `root` as a standalone document with fresh sequential ids.
pub fn scene_subtree_to_document_with_lookup(
    scene: &Scene,
    root: scene::Entity,
    guid: &str,
    asset_path: impl Fn(scene::AssetId) -> Option<String>,
) -> Result<(Document, Vec<(u32, scene::Entity)>), Error> {
    let (full, ids) = scene_to_document_inner(scene, guid, asset_path, None)?;
    let mut subtree = Vec::new();
    fn walk(scene: &Scene, entity: scene::Entity, out: &mut Vec<scene::Entity>) {
        out.push(entity);
        for child in scene.children(entity).expect("live entity") {
            walk(scene, child, out);
        }
    }
    walk(scene, root, &mut subtree);
    let by_id: HashMap<u32, scene::Entity> = ids.iter().map(|(entity, id)| (*id, *entity)).collect();
    let mut remap = HashMap::new();
    let mut mapping = Vec::new();
    for (index, entity) in subtree.iter().enumerate() {
        let old = ids[entity];
        let new = (index as u32) + 1;
        remap.insert(old, new);
        mapping.push((new, *entity));
    }
    let mut nodes = Vec::new();
    for node in full.nodes {
        if !remap.contains_key(&node.id) {
            continue;
        }
        let entity = by_id[&node.id];
        if !subtree.contains(&entity) {
            continue;
        }
        let mut node = node;
        node.id = remap[&node.id];
        node.parent = node.parent.and_then(|parent| remap.get(&parent).copied());
        node.prefab = None;
        nodes.push(node);
    }
    nodes.sort_by_key(|node| node.id);
    Ok((
        Document {
            guid: guid.to_string(),
            nodes,
            materials: Default::default(),
            meshes: Default::default(),
            sounds: Default::default(),
            particles: Default::default(),
            rigs: Default::default(),
            animations: Default::default(),
            game_camera: None,
        },
        mapping,
    ))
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
    scene_to_document_inner(scene, guid, asset_path, game_camera).map(|(document, _)| document)
}

/// Same as [`scene_to_document_with_lookup`], also returning the node id each live entity got.
pub fn scene_to_document_with_lookup_and_entities(
    scene: &Scene,
    guid: &str,
    asset_path: impl Fn(scene::AssetId) -> Option<String>,
    game_camera: Option<scene::Entity>,
) -> Result<(Document, HashMap<scene::Entity, u32>), Error> {
    scene_to_document_inner(scene, guid, asset_path, game_camera)
}

pub fn scene_to_document_with_camera(
    scene: &Scene,
    guid: &str,
    assets: &Assets,
    game_camera: Option<scene::Entity>,
) -> Result<Document, Error> {
    scene_to_document_inner(scene, guid, |id| assets.path(id), game_camera)
        .map(|(document, _)| document)
}

fn scene_to_document_inner(
    scene: &Scene,
    guid: &str,
    asset_path: impl Fn(scene::AssetId) -> Option<String>,
    game_camera: Option<scene::Entity>,
) -> Result<(Document, HashMap<scene::Entity, u32>), Error> {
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
    let document = Document {
        guid: guid.canonical(),
        nodes,
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        sounds: std::collections::BTreeMap::new(),
        particles: std::collections::BTreeMap::new(),
        rigs,
        animations,
        game_camera: game_camera.and_then(|entity| ids.get(&entity).copied()),
    };
    Ok((document, ids))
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



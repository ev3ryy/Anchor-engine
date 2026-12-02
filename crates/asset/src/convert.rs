use scene::{AssetId, Camera, Environment, Light, MeshRenderer, Model, Name, Scene};

use crate::document::{
    CameraValue, Document, EnvironmentValue, LightKind, LightValue, MeshValue, Node, PrimitiveValue,
};
use crate::resolve::{self, from_transform};
use crate::{Assets, Error};

pub fn document_to_scene(document: &Document, assets: &Assets) -> Result<Scene, Error> {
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
        spawned.push(entity);
    }
    scene.update();
    Ok(scene)
}

pub fn scene_to_document(scene: &Scene, guid: &str, assets: &Assets) -> Result<Document, Error> {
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
                    material: assets
                        .path(mesh.material)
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
                    .map(|id| assets.path(id).unwrap_or_else(|| id.canonical())),
                skybox_intensity: environment.skybox_intensity,
                skybox_rotation: environment.skybox_rotation,
            });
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
            prefab: None,
        });
    }
    Ok(Document {
        guid: guid.canonical(),
        nodes,
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
    })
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

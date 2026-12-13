use std::collections::HashMap;

use scene::cooked::{
    self, CookedCamera, CookedCharacter, CookedCollider, CookedEntity, CookedEnvironment,
    CookedLight, CookedMesh, CookedRigidBody, CookedScript, CookedStr, CookedTransform, Flat, NONE,
};
use scene::{ComponentId, Mat4};

use crate::document::Document;
use crate::resolve::{self, ResolvedNode};
use crate::{Assets, Error};

pub fn cook(
    document: &Document,
    assets: &Assets,
    path: Option<&str>,
) -> Result<cooked::AlignedBytes, Error> {
    let _frame = profile::frame!("cook");
    if let Some(path) = path {
        profile::message(path);
    }
    let resolved = resolve::resolve(document, assets, path)?;
    emit(&resolved)
}

fn emit(nodes: &[ResolvedNode]) -> Result<cooked::AlignedBytes, Error> {
    let mut child_lists = vec![Vec::new(); nodes.len()];
    let mut roots = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        match node.parent {
            Some(parent) => child_lists[parent as usize].push(index as u32),
            None => roots.push(index as u32),
        }
    }
    let mut strings = Strings::default();
    let mut entities = Vec::with_capacity(nodes.len());
    let mut locals = Vec::with_capacity(nodes.len());
    let mut worlds = vec![Mat4::IDENTITY; nodes.len()];
    let mut meshes = Vec::new();
    let mut cameras = Vec::new();
    let mut lights = Vec::new();
    let mut environments = Vec::new();
    let mut colliders = Vec::new();
    let mut rigid_bodies = Vec::new();
    let mut characters = Vec::new();
    let mut scripts = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        let local = Mat4::from_scale_rotation_translation(
            node.transform.scale,
            node.transform.rotation,
            node.transform.translation,
        );
        worlds[index] = match node.parent {
            Some(parent) => worlds[parent as usize] * local,
            None => local,
        };
        let mut mask = 0;
        let name = if let Some(name) = &node.name {
            mask |= 1 << ComponentId::Name.raw();
            strings.intern(name)
        } else {
            NONE
        };
        if node.mesh.is_some() {
            mask |= 1 << ComponentId::Mesh.raw();
        }
        if node.camera.is_some() {
            mask |= 1 << ComponentId::Camera.raw();
        }
        if node.light.is_some() {
            mask |= 1 << ComponentId::Light.raw();
        }
        if node.environment.is_some() {
            mask |= 1 << ComponentId::Environment.raw();
        }
        if node.collider.is_some() {
            mask |= 1 << ComponentId::Collider.raw();
        }
        if node.rigid_body.is_some() {
            mask |= 1 << ComponentId::RigidBody.raw();
        }
        if node.character.is_some() {
            mask |= 1 << ComponentId::Character.raw();
        }
        if node.script.is_some() {
            mask |= 1 << ComponentId::Script.raw();
        }
        entities.push(CookedEntity {
            parent: node.parent.unwrap_or(NONE),
            first_child: child_lists[index].first().copied().unwrap_or(NONE),
            next_sibling: NONE,
            name,
            mask,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        });
        locals.push(CookedTransform::from_transform(node.transform));
        if let Some(mesh) = node.mesh {
            let scene::Model::Primitive(primitive) = mesh.model else {
                return Err(Error::Mesh(
                    "imported meshes are not in cooked scenes".into(),
                ));
            };
            meshes.push(CookedMesh {
                entity: index as u32,
                kind: primitive.kind(),
                _pad: [0; 8],
                material: mesh.material.0,
            });
        }
        if let Some(camera) = node.camera {
            cameras.push(CookedCamera {
                entity: index as u32,
                _pad0: 0,
                fov_y: camera.fov_y,
                near: camera.near,
                far: camera.far,
                _pad1: [0.0; 3],
            });
        }
        if let Some(light) = node.light {
            let (kind, color, intensity, range, inner_cone_cos, outer_cone_cos) = match light {
                scene::Light::Directional { color, intensity } => {
                    (cooked::LIGHT_DIRECTIONAL, color, intensity, 0.0, 0.0, 0.0)
                }
                scene::Light::Point {
                    color,
                    intensity,
                    range,
                } => (cooked::LIGHT_POINT, color, intensity, range, 0.0, 0.0),
                scene::Light::Spot {
                    color,
                    intensity,
                    range,
                    inner_cone_cos,
                    outer_cone_cos,
                } => (
                    cooked::LIGHT_SPOT,
                    color,
                    intensity,
                    range,
                    inner_cone_cos,
                    outer_cone_cos,
                ),
            };
            lights.push(CookedLight {
                entity: index as u32,
                kind,
                color: color.to_array(),
                intensity,
                range,
                inner_cone_cos,
                outer_cone_cos,
                _pad: [0.0; 3],
            });
        }
        if let Some(environment) = node.environment {
            environments.push(CookedEnvironment {
                entity: index as u32,
                _pad0: 0,
                sky: environment.sky.to_array(),
                ambient_intensity: environment.ambient_intensity,
                ground: environment.ground.to_array(),
                skybox_intensity: environment.skybox_intensity,
                skybox: environment.skybox.map(|id| id.0).unwrap_or([0; 16]),
                skybox_rotation: environment.skybox_rotation,
                _pad1: 0.0,
            });
        }
        if let Some(collider) = &node.collider {
            colliders.push(CookedCollider::from_collider(index as u32, collider));
        }
        if let Some(body) = &node.rigid_body {
            rigid_bodies.push(CookedRigidBody::from_rigid_body(index as u32, body));
        }
        if let Some(character) = &node.character {
            characters.push(CookedCharacter::from_character(index as u32, character));
        }
        if let Some(module) = &node.script {
            scripts.push(CookedScript {
                entity: index as u32,
                module: strings.intern(module),
                _pad: [0; 8],
            });
        }
    }
    link(&mut entities, &roots);
    for children in &child_lists {
        link(&mut entities, children);
    }
    meshes.sort_by_key(|mesh| mesh.entity);
    cameras.sort_by_key(|camera| camera.entity);
    lights.sort_by_key(|light| light.entity);
    environments.sort_by_key(|environment| environment.entity);
    colliders.sort_by_key(|collider| collider.entity);
    rigid_bodies.sort_by_key(|body| body.entity);
    characters.sort_by_key(|character| character.entity);
    scripts.sort_by_key(|script| script.entity);
    let bytes = cooked::write(&Flat {
        first_root: roots.first().copied().unwrap_or(NONE),
        entities: &entities,
        locals: &locals,
        worlds: &worlds,
        meshes: &meshes,
        cameras: &cameras,
        lights: &lights,
        environments: &environments,
        colliders: &colliders,
        rigid_bodies: &rigid_bodies,
        characters: &characters,
        scripts: &scripts,
        strings: &strings.entries,
        string_bytes: &strings.bytes,
    })?;
    Ok(bytes)
}

fn link(entities: &mut [CookedEntity], chain: &[u32]) {
    for (index, entity) in chain.iter().enumerate() {
        entities[*entity as usize].next_sibling = chain.get(index + 1).copied().unwrap_or(NONE);
    }
}

#[derive(Default)]
struct Strings {
    entries: Vec<CookedStr>,
    bytes: Vec<u8>,
    index: HashMap<String, u32>,
}

impl Strings {
    fn intern(&mut self, value: &str) -> u32 {
        if let Some(index) = self.index.get(value) {
            return *index;
        }
        let offset = self.bytes.len() as u32;
        self.bytes.extend_from_slice(value.as_bytes());
        let index = self.entries.len() as u32;
        self.entries.push(CookedStr {
            offset,
            len: value.len() as u32,
        });
        self.index.insert(value.to_string(), index);
        index
    }
}

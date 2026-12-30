use super::{
    AssetId, Camera, Column, Component, ComponentId, ComponentKey, ComponentMask, Entity, Error,
    Extract, FieldKind, FieldSchema, FieldValue, InsertError, Light, Mat4, MaterialRef,
    MeshRenderer, Model, Name, Primitive, Quat, Scene, Script, Vec3, with_registry_mut,
};

fn any_material(_: AssetId) -> Option<MaterialRef> {
    Some(MaterialRef {
        index: 1,
        generation: 1,
    })
}

fn asset(byte: u8) -> AssetId {
    let mut bytes = [0; 16];
    bytes[0] = byte;
    AssetId(bytes)
}

fn translation(scene: &Scene, entity: Entity) -> Vec3 {
    scene.world(entity).unwrap().w_axis.truncate()
}

fn close(found: Vec3, expected: Vec3) {
    let delta = found - expected;
    assert!(delta.length() < 1.0e-4, "translation {found} != {expected}");
}

#[test]
fn generation_bumps_on_despawn_and_reuse() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let destroyed = scene.despawn(entity).unwrap();
    assert_eq!(destroyed, vec![entity]);
    scene.update();
    assert!(matches!(scene.local(entity), Err(Error::StaleEntity)));
    assert!(matches!(scene.world(entity), Err(Error::StaleEntity)));

    let reused = scene.spawn();
    assert_eq!(reused.index(), entity.index());
    assert_ne!(reused.generation(), entity.generation());
    scene.update();
    assert!(scene.local(reused).is_ok());
    assert!(matches!(scene.local(entity), Err(Error::StaleEntity)));
    assert!(matches!(
        scene.set_local_position(entity, Vec3::X),
        Err(Error::StaleEntity)
    ));
}

#[test]
fn world_transform_reaches_three_levels() {
    let mut scene = Scene::new();
    let root = scene.spawn();
    let other = scene.spawn();
    let mid = scene.spawn_child(root).unwrap();
    let leaf = scene.spawn_child(mid).unwrap();
    scene
        .set_local_position(root, Vec3::new(0.0, 2.0, 0.0))
        .unwrap();
    scene
        .set_local_rotation(mid, Quat::from_rotation_y(std::f32::consts::FRAC_PI_2))
        .unwrap();
    scene.set_local_position(leaf, Vec3::X).unwrap();
    scene
        .set_local_position(other, Vec3::new(5.0, 0.0, 0.0))
        .unwrap();
    scene.update();

    close(translation(&scene, root), Vec3::new(0.0, 2.0, 0.0));
    close(translation(&scene, mid), Vec3::new(0.0, 2.0, 0.0));
    close(translation(&scene, leaf), Vec3::new(0.0, 2.0, -1.0));
    close(translation(&scene, other), Vec3::new(5.0, 0.0, 0.0));
}

#[test]
fn reparent_updates_world() {
    let mut scene = Scene::new();
    let left = scene.spawn();
    let right = scene.spawn();
    let child = scene.spawn_child(left).unwrap();
    scene
        .set_local_position(right, Vec3::new(10.0, 0.0, 0.0))
        .unwrap();
    scene.set_local_position(child, Vec3::X).unwrap();
    scene.update();
    close(translation(&scene, child), Vec3::X);

    scene.set_parent(child, Some(right)).unwrap();
    scene.update();
    close(translation(&scene, child), Vec3::new(11.0, 0.0, 0.0));
    assert_eq!(scene.parent(child).unwrap(), Some(right));
    assert_eq!(scene.children(left).unwrap().count(), 0);
    assert_eq!(
        scene.children(right).unwrap().collect::<Vec<_>>(),
        vec![child]
    );
}

#[test]
fn set_parent_before_and_after_reorders_siblings() {
    let mut scene = Scene::new();
    let parent = scene.spawn();
    let a = scene.spawn_child(parent).unwrap();
    let b = scene.spawn_child(parent).unwrap();
    let c = scene.spawn_child(parent).unwrap();

    scene.set_parent_before(c, a).unwrap();
    assert_eq!(
        scene.children(parent).unwrap().collect::<Vec<_>>(),
        vec![c, a, b]
    );
    scene.set_parent_after(a, b).unwrap();
    assert_eq!(
        scene.children(parent).unwrap().collect::<Vec<_>>(),
        vec![c, b, a]
    );
    scene.set_parent_before(a, a).unwrap();
    assert_eq!(
        scene.children(parent).unwrap().collect::<Vec<_>>(),
        vec![c, b, a]
    );
}

#[test]
fn set_parent_before_moves_between_parents() {
    let mut scene = Scene::new();
    let left = scene.spawn();
    let right = scene.spawn();
    let first = scene.spawn_child(right).unwrap();
    let second = scene.spawn_child(right).unwrap();
    let child = scene.spawn_child(left).unwrap();
    scene
        .set_local_position(right, Vec3::new(10.0, 0.0, 0.0))
        .unwrap();
    scene.set_local_position(child, Vec3::X).unwrap();
    scene.update();
    close(translation(&scene, child), Vec3::X);

    scene.set_parent_before(child, second).unwrap();
    scene.update();
    assert_eq!(scene.parent(child).unwrap(), Some(right));
    assert_eq!(
        scene.children(right).unwrap().collect::<Vec<_>>(),
        vec![first, child, second]
    );
    close(translation(&scene, child), Vec3::new(11.0, 0.0, 0.0));
}

#[test]
fn set_parent_before_rejects_a_descendant_anchor() {
    let mut scene = Scene::new();
    let root = scene.spawn();
    let child = scene.spawn_child(root).unwrap();
    let grand = scene.spawn_child(child).unwrap();
    assert!(matches!(
        scene.set_parent_before(root, grand),
        Err(Error::Cycle)
    ));
    assert!(matches!(
        scene.set_parent_after(root, child),
        Err(Error::Cycle)
    ));
    assert_eq!(scene.parent(root).unwrap(), None);
    assert_eq!(scene.parent(grand).unwrap(), Some(child));
}

#[test]
fn set_parent_after_moves_to_the_root_order() {
    let mut scene = Scene::new();
    let a = scene.spawn();
    let b = scene.spawn();
    let child = scene.spawn_child(a).unwrap();
    scene.set_parent_after(child, a).unwrap();
    assert_eq!(scene.roots().collect::<Vec<_>>(), vec![a, child, b]);
    assert_eq!(scene.parent(child).unwrap(), None);
}

#[test]
fn parent_cycle_is_rejected() {
    let mut scene = Scene::new();
    let root = scene.spawn();
    let child = scene.spawn_child(root).unwrap();
    let grand = scene.spawn_child(child).unwrap();
    assert!(matches!(
        scene.set_parent(root, Some(root)),
        Err(Error::Cycle)
    ));
    assert!(matches!(
        scene.set_parent(root, Some(child)),
        Err(Error::Cycle)
    ));
    assert!(matches!(
        scene.set_parent(root, Some(grand)),
        Err(Error::Cycle)
    ));
    assert!(matches!(
        scene.set_parent(child, Some(grand)),
        Err(Error::Cycle)
    ));
    assert_eq!(scene.parent(root).unwrap(), None);
    assert_eq!(scene.parent(child).unwrap(), Some(root));
    assert_eq!(scene.parent(grand).unwrap(), Some(child));
}

#[test]
fn despawn_root_removes_subtree_and_keeps_sibling() {
    let mut scene = Scene::new();
    let keep = scene.spawn();
    let nephew = scene.spawn_child(keep).unwrap();
    let root = scene.spawn();
    let child = scene.spawn_child(root).unwrap();
    let grand = scene.spawn_child(child).unwrap();
    let destroyed = scene.despawn(root).unwrap();
    assert_eq!(destroyed.len(), 3);
    assert!(destroyed.contains(&root));
    assert!(destroyed.contains(&child));
    assert!(destroyed.contains(&grand));
    scene.update();
    assert_eq!(scene.len(), 2);
    assert_eq!(scene.roots().collect::<Vec<_>>(), vec![keep]);
    assert_eq!(
        scene.children(keep).unwrap().collect::<Vec<_>>(),
        vec![nephew]
    );
    assert!(scene.local(root).is_err());
    assert!(scene.local(child).is_err());
    assert!(scene.local(grand).is_err());
}

#[test]
fn sibling_order_follows_append() {
    let mut scene = Scene::new();
    let mut roots = Vec::new();
    for _ in 0..8 {
        roots.push(scene.spawn());
    }
    assert_eq!(scene.roots().collect::<Vec<_>>(), roots);

    let parent = scene.spawn();
    let mut children = Vec::new();
    for _ in 0..64 {
        children.push(scene.spawn_child(parent).unwrap());
    }
    assert_eq!(
        scene.children(parent).unwrap().collect::<Vec<_>>(),
        children
    );

    scene.despawn(children[0]).unwrap();
    scene.despawn(children[31]).unwrap();
    scene.despawn(children[63]).unwrap();
    let remaining: Vec<_> = children
        .into_iter()
        .enumerate()
        .filter(|(index, _)| *index != 0 && *index != 31 && *index != 63)
        .map(|(_, entity)| entity)
        .collect();
    assert_eq!(
        scene.children(parent).unwrap().collect::<Vec<_>>(),
        remaining
    );

    scene.despawn(roots[0]).unwrap();
    scene.despawn(roots[7]).unwrap();
    assert_eq!(scene.roots().next(), Some(roots[1]));
    assert_eq!(scene.roots().last(), Some(parent));
}

#[test]
fn column_refuses_a_slot_of_another_generation() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let mut column = Column::new();
    assert_eq!(column.insert(entity, 7u32, 0), Ok(None));
    assert_eq!(column.get(entity), Some(&7));
    assert_eq!(column.iter().collect::<Vec<_>>(), vec![(entity, &7)]);

    scene.despawn(entity).unwrap();
    let reused = scene.spawn();
    assert_eq!(reused.index(), entity.index());
    assert!(column.get(reused).is_none());
    assert_eq!(column.get(entity), Some(&7));

    // The old generation still holds the slot, so a write for the new one is refused rather than
    // overwriting a dead entity's value.
    assert_eq!(
        column.insert(reused, 9, 1),
        Err(InsertError::StaleGeneration(9))
    );
    assert_eq!(column.get(reused), None);
    assert_eq!(column.get(entity), Some(&7));

    assert_eq!(column.remove(entity), Some(7));
    assert_eq!(column.insert(reused, 9, 1), Ok(None));
    assert_eq!(column.get(reused), Some(&9));
    assert!(column.get(entity).is_none());
    assert_eq!(column.remove(reused), Some(9));
    assert!(column.get(reused).is_none());
}

#[test]
fn local_is_readable_while_dirty() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, Name::new("Root")).unwrap();
    scene.update();
    scene.set_local_position(entity, Vec3::X).unwrap();
    assert_eq!(scene.local(entity).unwrap().translation, Vec3::X);
    assert!(
        scene
            .get::<Name>(entity)
            .unwrap()
            .is_some_and(|name| name == "Root")
    );
    scene.update();
    close(translation(&scene, entity), Vec3::X);
}

#[test]
fn world_on_a_dirty_scene_reports_dirty() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.update();
    scene.set_local_position(entity, Vec3::X).unwrap();
    assert!(matches!(scene.world(entity), Err(Error::Dirty)));
    scene.update();
    close(translation(&scene, entity), Vec3::X);
}

fn sample_components() -> (MeshRenderer, Camera, Light) {
    (
        MeshRenderer {
            model: Model::Primitive(Primitive::Cube),
            material: asset(3),
        },
        Camera {
            fov_y: 1.0,
            near: 0.1,
            far: 50.0,
        },
        Light::Directional {
            color: Vec3::ONE,
            intensity: 2.0,
        },
    )
}

#[test]
fn mesh_camera_and_light_roundtrip() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let (mesh, camera, light) = sample_components();
    scene.insert(entity, mesh).unwrap();
    scene.insert(entity, camera).unwrap();
    scene.insert(entity, light).unwrap();
    assert_eq!(scene.get::<MeshRenderer>(entity).unwrap(), Some(&mesh));
    assert_eq!(scene.get::<Camera>(entity).unwrap(), Some(&camera));
    assert_eq!(scene.get::<Light>(entity).unwrap(), Some(&light));
    assert_eq!(
        scene.iter::<MeshRenderer>().collect::<Vec<_>>(),
        vec![(entity, &mesh)]
    );
    assert_eq!(scene.remove::<MeshRenderer>(entity).unwrap(), Some(mesh));
    assert_eq!(scene.remove::<Camera>(entity).unwrap(), Some(camera));
    assert_eq!(scene.remove::<Light>(entity).unwrap(), Some(light));
    assert_eq!(scene.get::<MeshRenderer>(entity).unwrap(), None);
    assert_eq!(scene.get::<Camera>(entity).unwrap(), None);
    assert_eq!(scene.get::<Light>(entity).unwrap(), None);
}

#[test]
fn despawn_clears_every_column() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let (mesh, camera, light) = sample_components();
    scene.insert(entity, Name::new("Root")).unwrap();
    scene.insert(entity, mesh).unwrap();
    scene.insert(entity, camera).unwrap();
    scene.insert(entity, light).unwrap();
    scene.despawn(entity).unwrap();
    let reused = scene.spawn();
    assert_eq!(reused.index(), entity.index());
    assert_eq!(scene.get::<Name>(reused).unwrap(), None);
    assert_eq!(scene.get::<MeshRenderer>(reused).unwrap(), None);
    assert_eq!(scene.get::<Camera>(reused).unwrap(), None);
    assert_eq!(scene.get::<Light>(reused).unwrap(), None);
    assert!(scene.iter::<Name>().next().is_none());
    assert!(scene.iter::<MeshRenderer>().next().is_none());
    assert!(scene.iter::<Camera>().next().is_none());
    assert!(scene.iter::<Light>().next().is_none());
}

#[test]
fn extract_reads_child_world_and_reuses_capacity() {
    let mut scene = Scene::new();
    let root = scene.spawn();
    let child = scene.spawn_child(root).unwrap();
    scene.set_local_position(child, Vec3::X).unwrap();
    let mesh = MeshRenderer {
        model: Model::Primitive(Primitive::Cube),
        material: asset(1),
    };
    scene.insert(child, mesh).unwrap();
    scene
        .insert(
            child,
            Camera {
                fov_y: 0.8,
                near: 0.2,
                far: 20.0,
            },
        )
        .unwrap();
    scene
        .insert(
            child,
            Light::Directional {
                color: Vec3::new(0.2, 0.4, 0.6),
                intensity: 3.0,
            },
        )
        .unwrap();
    scene.update();
    let mut extract = Extract::default();
    scene.extract_into(&mut extract, any_material);
    assert_eq!(extract.draws.len(), 1);
    assert_eq!(extract.draws[0].entity, child);
    assert_eq!(extract.draws[0].model, Model::Primitive(Primitive::Cube));
    assert_eq!(extract.draws[0].world, scene.world(child).unwrap());
    assert_eq!(extract.cameras.len(), 1);
    assert_eq!(extract.cameras[0].fov_y, 0.8);
    close(extract.cameras[0].position, Vec3::X);
    assert_eq!(extract.lights.len(), 1);
    assert_eq!(extract.lights[0].intensity, 3.0);
    let draw_capacity = extract.draws.capacity();
    let camera_capacity = extract.cameras.capacity();
    let light_capacity = extract.lights.capacity();
    scene.remove::<MeshRenderer>(child).unwrap();
    scene.remove::<Camera>(child).unwrap();
    scene.remove::<Light>(child).unwrap();
    scene.extract_into(&mut extract, any_material);
    assert!(extract.draws.is_empty());
    assert!(extract.cameras.is_empty());
    assert!(extract.lights.is_empty());
    assert!(extract.draws.capacity() >= draw_capacity);
    assert!(extract.cameras.capacity() >= camera_capacity);
    assert!(extract.lights.capacity() >= light_capacity);
}

#[test]
fn extract_drops_degenerate_basis_and_keeps_mirrored_one() {
    let mut scene = Scene::new();
    let collapsed = scene.spawn();
    let parallel = scene.spawn();
    let sheared = scene.spawn();
    let mirrored = scene.spawn();
    scene
        .set_local_scale(collapsed, Vec3::new(1.0, 1.0, 0.0))
        .unwrap();
    scene
        .insert(
            collapsed,
            Camera {
                fov_y: 1.0,
                near: 0.1,
                far: 10.0,
            },
        )
        .unwrap();
    scene
        .insert(
            collapsed,
            Light::Directional {
                color: Vec3::ONE,
                intensity: 1.0,
            },
        )
        .unwrap();
    scene
        .insert(
            parallel,
            Camera {
                fov_y: 1.0,
                near: 0.1,
                far: 10.0,
            },
        )
        .unwrap();
    scene
        .insert(
            parallel,
            Light::Directional {
                color: Vec3::ONE,
                intensity: 1.0,
            },
        )
        .unwrap();
    scene
        .insert(
            sheared,
            Camera {
                fov_y: 1.0,
                near: 0.1,
                far: 10.0,
            },
        )
        .unwrap();
    scene
        .insert(
            mirrored,
            Camera {
                fov_y: 1.2,
                near: 0.1,
                far: 10.0,
            },
        )
        .unwrap();
    scene
        .insert(
            mirrored,
            Light::Directional {
                color: Vec3::X,
                intensity: 4.0,
            },
        )
        .unwrap();
    scene.update();
    write_basis(
        &mut scene,
        parallel,
        Mat4::from_cols(glam::Vec4::X, glam::Vec4::Z, glam::Vec4::Z, glam::Vec4::W),
    );
    write_basis(
        &mut scene,
        sheared,
        Mat4::from_cols(
            glam::Vec4::X,
            glam::Vec4::new(0.5, 1.0, 0.0, 0.0),
            glam::Vec4::Z,
            glam::Vec4::W,
        ),
    );
    write_basis(
        &mut scene,
        mirrored,
        Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0)),
    );
    let mut extract = Extract::default();
    scene.extract_into(&mut extract, any_material);
    assert!(
        extract
            .cameras
            .iter()
            .all(|camera| camera.entity != collapsed)
    );
    assert!(extract.lights.iter().all(|light| light.entity != collapsed));
    assert!(
        extract
            .cameras
            .iter()
            .all(|camera| camera.entity != parallel)
    );
    assert!(extract.lights.iter().all(|light| light.entity != parallel));
    let sheared_camera = extract
        .cameras
        .iter()
        .find(|camera| camera.entity == sheared)
        .expect("sheared camera");
    let rebuilt = sheared_camera.y_axis.cross(sheared_camera.z_axis);
    close(sheared_camera.x_axis, rebuilt);
    assert!(sheared_camera.x_axis.dot(glam::Vec3::X).abs() < 0.99);
    let mirrored_camera = extract
        .cameras
        .iter()
        .find(|camera| camera.entity == mirrored)
        .expect("mirrored camera");
    close(
        mirrored_camera.x_axis,
        mirrored_camera.y_axis.cross(mirrored_camera.z_axis),
    );
    assert!(mirrored_camera.x_axis.dot(Vec3::X) > 0.0);
    assert!(extract.lights.iter().any(|light| light.entity == mirrored));
}

fn write_basis(scene: &mut Scene, entity: Entity, world: Mat4) {
    let dense = scene.dense(entity).unwrap();
    scene.world[dense] = world;
    scene.transforms_dirty = false;
}

#[test]
#[cfg(debug_assertions)]
#[should_panic]
fn extract_without_update_panics() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.update();
    scene.set_local_position(entity, Vec3::X).unwrap();
    scene.extract_into(&mut Extract::default(), any_material);
}

#[test]
fn script_component_survives_snapshot_and_despawn() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            Script {
                module: "scripts/door.luau".to_string(),
            },
        )
        .unwrap();
    assert!(
        scene
            .components(entity)
            .unwrap()
            .contains(ComponentId::Script)
    );

    let snapshot = scene.snapshot();
    scene.remove::<Script>(entity).unwrap();
    assert!(!scene.has::<Script>(entity).unwrap());
    scene.restore(snapshot);
    assert_eq!(
        scene
            .get::<Script>(entity)
            .unwrap()
            .map(|s| s.module.as_str()),
        Some("scripts/door.luau")
    );

    scene.despawn(entity).unwrap();
    assert!(scene.get::<Script>(entity).is_err());
}

#[test]
fn component_mask_tracks_insert_remove_and_replace() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    assert_eq!(scene.components(entity).unwrap(), ComponentMask::EMPTY);
    assert!(!scene.has::<Name>(entity).unwrap());

    let name = Name::new("Root");
    assert_eq!(scene.insert(entity, name.clone()).unwrap(), None);
    assert!(scene.has::<Name>(entity).unwrap());
    assert_eq!(
        scene.components(entity).unwrap().iter().collect::<Vec<_>>(),
        vec![ComponentId::Name]
    );

    *scene.get_mut::<Name>(entity).unwrap().unwrap() = Name::new("Edited");
    assert!(scene.has::<Name>(entity).unwrap());
    assert!(
        scene
            .get::<Name>(entity)
            .unwrap()
            .is_some_and(|found| found == "Edited")
    );

    let replaced = Name::new("Next");
    assert_eq!(
        scene.insert(entity, replaced.clone()).unwrap().as_ref(),
        Some(&Name::new("Edited"))
    );
    assert!(scene.has::<Name>(entity).unwrap());
    assert_eq!(scene.get::<Name>(entity).unwrap(), Some(&replaced));
    assert_eq!(scene.remove::<Name>(entity).unwrap(), Some(replaced));
    assert!(!scene.has::<Name>(entity).unwrap());
    assert_eq!(scene.components(entity).unwrap(), ComponentMask::EMPTY);
    assert_eq!(scene.remove::<Name>(entity).unwrap(), None);
    assert!(!scene.has::<Name>(entity).unwrap());
}

#[test]
fn has_rejects_stale_entity() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, Name::new("Root")).unwrap();
    scene.despawn(entity).unwrap();
    assert!(matches!(scene.has::<Name>(entity), Err(Error::StaleEntity)));
    assert!(matches!(scene.components(entity), Err(Error::StaleEntity)));
}

#[test]
fn components_iter_matches_present_columns() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let (mesh, camera, light) = sample_components();
    scene.insert(entity, Name::new("Root")).unwrap();
    scene.insert(entity, mesh).unwrap();
    scene.insert(entity, camera).unwrap();
    scene.insert(entity, light).unwrap();
    assert_eq!(
        scene.components(entity).unwrap().iter().collect::<Vec<_>>(),
        vec![
            ComponentId::Name,
            ComponentId::Mesh,
            ComponentId::Camera,
            ComponentId::Light,
        ]
    );
    assert!(scene.has::<Name>(entity).unwrap());
    assert!(scene.has::<MeshRenderer>(entity).unwrap());
    assert!(scene.has::<Camera>(entity).unwrap());
    assert!(scene.has::<Light>(entity).unwrap());
}

#[test]
fn despawn_leaves_absent_columns_and_respawn_is_empty() {
    let mut scene = Scene::new();
    let kept = scene.spawn();
    let dropped = scene.spawn();
    let mesh = MeshRenderer {
        model: Model::Primitive(Primitive::Cube),
        material: asset(1),
    };
    scene.insert(kept, mesh).unwrap();
    scene.insert(dropped, Name::new("Gone")).unwrap();
    scene.despawn(dropped).unwrap();
    assert!(scene.iter::<Name>().next().is_none());
    assert_eq!(
        scene.iter::<MeshRenderer>().collect::<Vec<_>>(),
        vec![(kept, &mesh)]
    );
    assert!(scene.iter::<Camera>().next().is_none());
    assert!(scene.iter::<Light>().next().is_none());
    let reused = scene.spawn();
    assert_eq!(reused.index(), dropped.index());
    assert_eq!(scene.components(reused).unwrap(), ComponentMask::EMPTY);
    assert!(!scene.has::<Name>(reused).unwrap());
    assert!(matches!(
        scene.has::<Name>(dropped),
        Err(Error::StaleEntity)
    ));
}

#[test]
fn iter_mut_updates_component_in_place() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, Name::new("Root")).unwrap();
    for (found, mut name) in scene.iter_mut::<Name>() {
        assert_eq!(found, entity);
        *name = Name::new("Renamed");
    }
    assert!(scene.has::<Name>(entity).unwrap());
    assert!(
        scene
            .get::<Name>(entity)
            .unwrap()
            .is_some_and(|name| name == "Renamed")
    );
}

#[test]
fn snapshot_drops_derived_state_and_restore_rebuilds_it() {
    let mut scene = Scene::new();
    let root = scene.spawn();
    let child = scene.spawn_child(root).unwrap();
    scene.set_local_position(root, Vec3::Y).unwrap();
    scene.set_local_position(child, Vec3::X).unwrap();
    scene.update();

    let snap = scene.snapshot();
    assert!(snap.world.is_empty());
    assert!(snap.parent_dense.is_empty());
    assert!(snap.structure_dirty);
    assert!(snap.transforms_dirty);

    scene.set_local_position(root, Vec3::ZERO).unwrap();
    scene.update();
    scene.restore(snap);

    assert!(!scene.structure_dirty);
    assert!(!scene.transforms_dirty);
    close(translation(&scene, child), Vec3::new(1.0, 1.0, 0.0));
}

#[test]
fn extract_uses_the_first_environment_or_none() {
    let mut scene = Scene::new();
    scene.update();
    let mut extract = Extract::default();
    scene.extract_into(&mut extract, any_material);
    assert!(extract.environment.is_none());

    let first = scene.spawn();
    let second = scene.spawn();
    scene
        .insert(
            first,
            super::Environment {
                sky: Vec3::X,
                ground: Vec3::Y,
                ambient_intensity: 0.5,
                skybox: Some(asset(7)),
                skybox_intensity: 1.5,
                skybox_rotation: 0.25,
            },
        )
        .unwrap();
    scene
        .insert(
            second,
            super::Environment {
                sky: Vec3::Z,
                ground: Vec3::ZERO,
                ambient_intensity: 2.0,
                skybox: None,
                skybox_intensity: 1.0,
                skybox_rotation: 0.0,
            },
        )
        .unwrap();
    scene.update();
    scene.extract_into(&mut extract, any_material);
    let environment = extract.environment.unwrap();
    assert_eq!(environment.entity, first);
    assert_eq!(environment.sky, Vec3::X);
    assert_eq!(environment.ground, Vec3::Y);
    assert_eq!(environment.ambient_intensity, 0.5);
    assert_eq!(environment.skybox, Some(asset(7)));
    assert_eq!(environment.skybox_intensity, 1.5);
    assert_eq!(environment.skybox_rotation, 0.25);
}

#[test]
fn set_world_pose_keeps_local_scale_under_a_transformed_parent() {
    let mut scene = Scene::new();
    let parent = scene.spawn();
    let child = scene.spawn_child(parent).unwrap();
    scene
        .set_local_position(parent, Vec3::new(3.0, 0.0, 0.0))
        .unwrap();
    scene
        .set_local_rotation(parent, Quat::from_rotation_y(std::f32::consts::FRAC_PI_2))
        .unwrap();
    scene.set_local_scale(parent, Vec3::splat(2.0)).unwrap();
    scene
        .set_local_scale(child, Vec3::new(1.0, 3.0, 0.5))
        .unwrap();
    scene.update();

    let rotation = Quat::from_rotation_z(0.75);
    scene
        .set_world_pose(child, Vec3::new(1.0, 2.0, 3.0), rotation)
        .unwrap();
    scene.update();

    let world = scene.world(child).unwrap();
    let (scale, found_rotation, found_translation) = world.to_scale_rotation_translation();
    close(found_translation, Vec3::new(1.0, 2.0, 3.0));
    assert!((found_rotation.dot(rotation).abs() - 1.0).abs() < 1.0e-4);
    let local = scene.local(child).unwrap();
    assert!((local.scale - Vec3::new(1.0, 3.0, 0.5)).length() < 1.0e-4);
    assert!((scale - Vec3::new(2.0, 6.0, 1.0)).length() < 1.0e-4);
}

#[test]
fn set_world_pose_rejects_stale_entities_and_non_finite_values() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.update();
    assert!(matches!(
        scene.set_world_pose(entity, Vec3::NAN, Quat::IDENTITY),
        Err(Error::NonFinite)
    ));
    assert!(matches!(
        scene.set_world_pose(entity, Vec3::ZERO, Quat::from_xyzw(0.0, 0.0, 0.0, 0.0)),
        Err(Error::NonFinite)
    ));
    scene.despawn(entity).unwrap();
    scene.update();
    assert!(matches!(
        scene.set_world_pose(entity, Vec3::ZERO, Quat::IDENTITY),
        Err(Error::StaleEntity)
    ));
}

#[test]
fn collider_and_body_survive_snapshot_and_clear_on_despawn() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let collider = super::Collider::from_primitive(Primitive::Sphere);
    let body = super::RigidBody::new(super::MotionType::Kinematic);
    let character = super::Character {
        radius: 0.4,
        ..super::Character::default()
    };
    scene.insert(entity, collider).unwrap();
    scene.insert(entity, body).unwrap();
    scene.insert(entity, character).unwrap();
    scene.update();

    let snapshot = scene.snapshot();
    let mut restored = Scene::new();
    restored.restore(snapshot);
    assert_eq!(
        restored.get::<super::Collider>(entity).unwrap(),
        Some(&collider)
    );
    assert_eq!(
        restored.get::<super::RigidBody>(entity).unwrap(),
        Some(&body)
    );
    assert_eq!(
        restored.get::<super::Character>(entity).unwrap(),
        Some(&character)
    );

    scene.despawn(entity).unwrap();
    assert!(scene.iter::<super::Collider>().next().is_none());
    assert!(scene.iter::<super::RigidBody>().next().is_none());
    assert!(scene.iter::<super::Character>().next().is_none());
    let reused = scene.spawn();
    assert_eq!(scene.components(reused).unwrap(), ComponentMask::EMPTY);
}

#[test]
fn collider_from_primitive_matches_unit_meshes() {
    let cube = super::Collider::from_primitive(Primitive::Cube);
    assert_eq!(
        cube.shape,
        super::ColliderShape::Box {
            half_extent: Vec3::splat(0.5)
        }
    );
    let capsule = super::Collider::from_primitive(Primitive::Capsule);
    assert_eq!(
        capsule.shape,
        super::ColliderShape::Capsule {
            half_height: 0.5,
            radius: 0.5
        }
    );
    let plane = super::Collider::from_primitive(Primitive::Plane);
    assert_eq!(
        plane.shape,
        super::ColliderShape::Plane {
            normal: Vec3::Y,
            constant: 0.0
        }
    );
}

#[test]
fn dense_pose_writes_see_a_parent_written_earlier_in_the_same_pass() {
    let mut scene = Scene::new();
    let parent = scene.spawn();
    let child = scene.spawn_child(parent).unwrap();
    scene.set_local_position(child, Vec3::X).unwrap();
    scene.update();

    let parent_dense = scene.dense_of(parent).unwrap();
    let child_dense = scene.dense_of(child).unwrap();
    assert!(parent_dense < child_dense);

    scene
        .set_world_pose_dense(parent_dense, Vec3::new(0.0, 5.0, 0.0), Quat::IDENTITY)
        .unwrap();
    scene
        .set_world_pose_dense(child_dense, Vec3::new(0.0, 6.0, 0.0), Quat::IDENTITY)
        .unwrap();
    scene.update();

    close(translation(&scene, parent), Vec3::new(0.0, 5.0, 0.0));
    close(translation(&scene, child), Vec3::new(0.0, 6.0, 0.0));
}

#[test]
fn dense_pose_writes_reject_out_of_range_slots() {
    let mut scene = Scene::new();
    scene.spawn();
    scene.update();
    assert!(matches!(
        scene.set_world_pose_dense(99, Vec3::ZERO, Quat::IDENTITY),
        Err(Error::StaleEntity)
    ));
}

#[test]
fn scaled_box_multiplies_every_half_extent() {
    let shape = super::ColliderShape::Box {
        half_extent: Vec3::new(1.0, 2.0, 3.0),
    };
    let scaled = shape.scaled_by(Vec3::new(2.0, 0.5, 10.0));
    assert_eq!(
        scaled,
        super::ColliderShape::Box {
            half_extent: Vec3::new(2.0, 1.0, 30.0)
        }
    );
}

#[test]
fn scaled_round_shapes_follow_the_wireframe_rules() {
    let uniform = Vec3::new(2.0, 4.0, 2.0);
    assert_eq!(
        super::ColliderShape::Sphere { radius: 0.5 }.scaled_by(uniform),
        super::ColliderShape::Sphere { radius: 2.0 }
    );
    assert_eq!(
        super::ColliderShape::Capsule {
            half_height: 1.0,
            radius: 0.5
        }
        .scaled_by(uniform),
        super::ColliderShape::Capsule {
            half_height: 4.0,
            radius: 1.0
        }
    );
    assert_eq!(
        super::ColliderShape::Cylinder {
            half_height: 1.0,
            radius: 0.5
        }
        .scaled_by(uniform),
        super::ColliderShape::Cylinder {
            half_height: 4.0,
            radius: 1.0
        }
    );
}

#[test]
fn scaling_a_shape_ignores_the_sign_and_plane_scale() {
    let mirrored = super::ColliderShape::Box {
        half_extent: Vec3::splat(0.5),
    }
    .scaled_by(Vec3::new(-2.0, 2.0, -2.0));
    assert_eq!(
        mirrored,
        super::ColliderShape::Box {
            half_extent: Vec3::splat(1.0)
        }
    );

    let plane = super::ColliderShape::Plane {
        normal: Vec3::Y,
        constant: -1.0,
    };
    assert_eq!(plane.scaled_by(Vec3::splat(8.0)), plane);
}

#[test]
fn world_scale_reads_column_lengths_and_survives_a_degenerate_matrix() {
    let scaled = Mat4::from_scale_rotation_translation(
        Vec3::new(2.0, 0.5, 3.0),
        Quat::from_rotation_y(0.7),
        Vec3::new(1.0, 2.0, 3.0),
    );
    close(super::world_scale(scaled), Vec3::new(2.0, 0.5, 3.0));
    close(super::world_scale(Mat4::ZERO), Vec3::ZERO);
}

#[test]
fn live_entities_lists_slots_in_ascending_index_skipping_freed_slots() {
    let mut scene = Scene::new();
    let first = scene.spawn();
    let second = scene.spawn();
    let third = scene.spawn();
    scene.update();

    let listed: Vec<Entity> = scene.live_entities().collect();
    assert_eq!(listed, vec![first, second, third]);

    scene.despawn(second).unwrap();
    scene.update();
    let listed: Vec<Entity> = scene.live_entities().collect();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].index(), first.index());
    assert_eq!(listed[1].index(), third.index());

    let reused = scene.spawn();
    scene.update();
    let listed: Vec<Entity> = scene.live_entities().collect();
    assert_eq!(listed.len(), 3);
    assert!(listed.contains(&reused));
    assert!(
        !listed.contains(&second),
        "a despawned generation must not be listed"
    );
}

#[test]
fn default_material_is_a_fixed_id() {
    assert_eq!(
        crate::DEFAULT_MATERIAL.canonical(),
        "c0ffee00-0000-4000-8000-000000000001"
    );
}

/// A world pose under a non-uniformly scaled parent cannot be represented by translation-rotation-
/// scale: the inverse parent carries shear. The documented contract is an approximation with the
/// rotation kept to within a few degrees; this test pins that bound so a future storage change that
/// silently changes it is caught.
#[test]
fn world_pose_under_non_uniform_parent_is_an_approximation() {
    let mut scene = Scene::new();
    let parent = scene.spawn();
    scene
        .set_local_scale(parent, Vec3::new(2.0, 1.0, 1.0))
        .unwrap();
    let child = scene.spawn_child(parent).unwrap();
    scene.update();

    let rotation = Quat::from_rotation_y(std::f32::consts::FRAC_PI_4);
    let translation = Vec3::new(1.0, 2.0, 3.0);
    scene.set_world_pose(child, translation, rotation).unwrap();
    scene.update();

    let world = scene.world(child).unwrap();
    let (_, got_rotation, got_translation) = world.to_scale_rotation_translation();
    assert!(
        (got_translation - translation).length() < 1.0e-4,
        "translation must be kept: {got_translation:?}"
    );
    assert!(
        got_rotation.dot(rotation).abs() > 0.98,
        "rotation must stay within a few degrees, got dot {}",
        got_rotation.dot(rotation).abs()
    );
}

/// A project-owned component using the derive, with a static-initialized registration count so
/// the test can assert the registry, not the column, owns identity.
#[derive(Clone, Debug, PartialEq, scene_macros::Component)]
#[component(name = "test_health", version = 1, crate = crate)]
struct Health {
    current: f32,
    max: f32,
}

#[derive(Clone, Debug, PartialEq, scene_macros::Component)]
#[component(name = "test_ammo", crate = crate)]
struct Ammo {
    rounds: u32,
}

#[derive(Clone, Debug, PartialEq, scene_macros::Component)]
#[component(name = "test_mana", crate = crate)]
struct Mana {
    points: f32,
}

fn register_test_components() {
    with_registry_mut(|registry| {
        registry.register::<Health>().unwrap();
        registry.register::<Ammo>().unwrap();
        registry.register::<Mana>().unwrap();
    });
}

#[test]
fn a_project_component_is_registered_before_use_and_reads_back() {
    register_test_components();
    let id = Health::id();
    assert!(id.raw() >= 32, "project ids start above the engine's own");
    assert_eq!(id, Health::id());

    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            Health {
                current: 87.5,
                max: 100.0,
            },
        )
        .unwrap();
    assert_eq!(
        scene.get::<Health>(entity).unwrap(),
        Some(&Health {
            current: 87.5,
            max: 100.0
        })
    );
    let mask = scene.components(entity).unwrap();
    assert!(mask.contains(id));
    assert!(!mask.contains(Ammo::id()));
}

#[test]
fn a_project_component_survives_snapshot_and_restore() {
    register_test_components();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            Health {
                current: 12.0,
                max: 30.0,
            },
        )
        .unwrap();
    let snapshot = scene.snapshot();
    scene.remove::<Health>(entity).unwrap();
    assert!(scene.get::<Health>(entity).unwrap().is_none());
    scene.restore(snapshot);
    assert_eq!(
        scene.get::<Health>(entity).unwrap().map(|h| h.current),
        Some(12.0)
    );
}

#[test]
fn a_project_component_is_cleared_by_despawn_and_reusable_on_a_recycled_slot() {
    register_test_components();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, Ammo { rounds: 5 }).unwrap();
    scene.despawn(entity).unwrap();
    let reused = scene.spawn();
    assert_eq!(reused.index(), entity.index());
    assert!(scene.get::<Ammo>(reused).unwrap().is_none());
    scene.insert(reused, Ammo { rounds: 9 }).unwrap();
    assert_eq!(
        scene.get::<Ammo>(reused).unwrap().map(|ammo| ammo.rounds),
        Some(9)
    );
}

#[test]
fn query_joins_two_and_three_components() {
    register_test_components();
    let mut scene = Scene::new();
    let both = scene.spawn();
    let health_only = scene.spawn();
    let ammo_only = scene.spawn();
    let all = scene.spawn();
    for entity in [both, all] {
        scene
            .insert(
                entity,
                Health {
                    current: 1.0,
                    max: 2.0,
                },
            )
            .unwrap();
    }
    for entity in [ammo_only, all] {
        scene.insert(entity, Ammo { rounds: 3 }).unwrap();
    }
    scene.insert(all, Mana { points: 7.0 }).unwrap();
    scene.insert(health_only, Name::new("hp")).unwrap();

    let pairs: Vec<Entity> = scene
        .query::<(&Health, &Ammo)>()
        .map(|(entity, (health, ammo))| {
            assert!(health.max > 0.0);
            assert!(ammo.rounds > 0);
            entity
        })
        .collect();
    assert_eq!(pairs, vec![all]);

    let triples: Vec<Entity> = scene
        .query::<(&Health, &Ammo, &Mana)>()
        .map(|(entity, (_, _, mana))| {
            assert_eq!(mana.points, 7.0);
            entity
        })
        .collect();
    assert_eq!(triples, vec![all]);
}

#[test]
fn for_each_mut_writes_through_and_stamps_the_epoch() {
    register_test_components();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            Health {
                current: 10.0,
                max: 10.0,
            },
        )
        .unwrap();
    scene.insert(entity, Ammo { rounds: 1 }).unwrap();
    let epoch_before = scene.change_tick();
    scene.begin_epoch();
    scene.for_each_mut::<(&mut Health, &mut Ammo)>(|_, (mut health, mut ammo)| {
        health.current -= 4.0;
        ammo.rounds += 1;
    });
    assert_eq!(scene.get::<Health>(entity).unwrap().unwrap().current, 6.0);
    assert_eq!(scene.get::<Ammo>(entity).unwrap().unwrap().rounds, 2);
    assert!(
        scene.changed_since::<Health>(entity, epoch_before).unwrap(),
        "a write through Mut must move the change stamp past the epoch"
    );
}

#[test]
fn queries_skip_entities_missing_one_side_and_do_not_require_a_column() {
    register_test_components();
    let mut scene = Scene::new();
    scene.spawn();
    assert_eq!(scene.query::<(&Health, &Ammo)>().count(), 0);
    assert_eq!(scene.query::<(&Name, &Camera)>().count(), 0);
}

#[test]
fn change_filter_compares_against_an_advancing_epoch() {
    register_test_components();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            Health {
                current: 5.0,
                max: 5.0,
            },
        )
        .unwrap();
    let epoch = scene.begin_epoch();
    assert!(!scene.changed_since::<Health>(entity, epoch).unwrap());
    scene.begin_epoch();
    *scene.get_mut::<Health>(entity).unwrap().unwrap() = Health {
        current: 4.0,
        max: 5.0,
    };
    assert!(scene.changed_since::<Health>(entity, epoch).unwrap());

    let after = scene.begin_epoch();
    assert!(!scene.changed_since::<Health>(entity, after).unwrap());
    let mut visited = Vec::new();
    scene.for_each_changed_mut::<Health>(epoch, |entity, _| visited.push(entity));
    assert_eq!(visited, vec![entity]);
}

#[test]
fn removed_since_lists_a_removed_component_once() {
    register_test_components();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, Ammo { rounds: 1 }).unwrap();
    let before = scene.change_tick();
    scene.begin_epoch();
    scene.remove::<Ammo>(entity).unwrap();
    let removed: Vec<Entity> = scene
        .removed_since(Ammo::id(), before)
        .map(|(entity, _)| entity)
        .collect();
    assert_eq!(removed, vec![entity]);
    assert_eq!(scene.removed_since(Name::id(), before).count(), 0);
}

#[test]
fn spawn_seq_is_monotonic_across_slot_reuse() {
    let mut scene = Scene::new();
    let first = scene.spawn();
    let first_seq = scene.spawn_seq(first).unwrap();
    scene.despawn(first).unwrap();
    let reused = scene.spawn();
    let reused_seq = scene.spawn_seq(reused).unwrap();
    assert!(reused_seq > first_seq);
    assert!(scene.spawn_seq(first).is_none());
}

#[test]
fn dynamic_fields_read_and_write_through_the_schema() {
    register_test_components();
    let id = Health::id();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            Health {
                current: 3.0,
                max: 9.0,
            },
        )
        .unwrap();
    let current = <Health as Component>::schema()
        .field("current")
        .expect("current is a field");
    assert_eq!(current.kind, FieldKind::F32);
    assert_eq!(
        scene.get_field(entity, id, current),
        Some(FieldValue::F32(3.0))
    );
    scene
        .set_field(entity, id, current, &FieldValue::F32(8.0))
        .unwrap();
    assert_eq!(scene.get::<Health>(entity).unwrap().unwrap().current, 8.0);
    let wrong = scene.set_field(entity, id, current, &FieldValue::Bool(true));
    assert!(wrong.is_err());
    assert_eq!(scene.get_field(entity, Health::id(), &UNKNOWN_FIELD), None);
}

static UNKNOWN_FIELD: FieldSchema = FieldSchema::new("missing", FieldKind::Bool);

#[test]
fn engine_component_schemas_cover_their_public_fields() {
    let character = <super::Character as Component>::schema();
    assert_eq!(character.name, "character");
    let names: Vec<&str> = character.fields.iter().map(|field| field.name).collect();
    assert!(names.contains(&"height") && names.contains(&"radius"));
    assert_eq!(
        <super::Character as Component>::KEY,
        ComponentKey::new("character")
    );
}

#[test]
fn audio_components_keep_their_engine_ids_and_schema() {
    assert_eq!(ComponentId::AudioSource, ComponentId::from_raw(9).unwrap());
    assert_eq!(
        ComponentId::AudioListener,
        ComponentId::from_raw(10).unwrap()
    );
    assert_eq!(
        ComponentId::for_engine_name("audio_source"),
        Some(ComponentId::AudioSource)
    );
    assert_eq!(
        ComponentId::for_engine_name("audio_listener"),
        Some(ComponentId::AudioListener)
    );
    assert_eq!(
        ComponentId::ParticleEmitter,
        ComponentId::from_raw(11).unwrap()
    );
    assert_eq!(
        ComponentId::for_engine_name("particle_emitter"),
        Some(ComponentId::ParticleEmitter)
    );
    assert_eq!(ComponentId::ENGINE.len(), 12);
    assert_eq!(ComponentId::ENGINE_NAMES.len(), ComponentId::ENGINE.len());

    let source = <super::AudioSource as Component>::schema();
    let fields: Vec<&str> = source.fields.iter().map(|field| field.name).collect();
    assert_eq!(
        fields,
        vec![
            "clip",
            "bus",
            "volume",
            "pitch",
            "looping",
            "autoplay",
            "spatial",
            "min_distance",
            "max_distance",
            "rolloff",
            "priority",
        ]
    );
    assert_eq!(source.field("clip").unwrap().kind, FieldKind::AssetId);
    assert!(source.field("clip").unwrap().optional);
    assert_eq!(source.field("bus").unwrap().kind, FieldKind::Enum);
    assert_eq!(
        source.field("bus").unwrap().variants,
        &["master", "music", "sfx", "ui"]
    );

    let listener = <super::AudioListener as Component>::schema();
    assert_eq!(listener.name, "audio_listener");
    let fields: Vec<&str> = listener.fields.iter().map(|field| field.name).collect();
    assert_eq!(fields, vec!["enabled"]);

    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, super::AudioSource::default()).unwrap();
    scene
        .insert(entity, super::AudioListener::default())
        .unwrap();
    let mask = scene.components(entity).unwrap();
    assert!(mask.contains(ComponentId::AudioSource));
    assert!(mask.contains(ComponentId::AudioListener));
    assert_eq!(
        scene
            .get::<super::AudioSource>(entity)
            .unwrap()
            .unwrap()
            .spatial,
        true
    );
    assert!(
        scene
            .get::<super::AudioListener>(entity)
            .unwrap()
            .unwrap()
            .enabled
    );
    assert!(
        scene
            .insert_default(entity, ComponentId::AudioSource)
            .is_ok()
    );

    let emitter = <super::ParticleEmitter as Component>::schema();
    assert_eq!(emitter.name, "particle_emitter");
    assert_eq!(emitter.version, 1);
    let fields: Vec<&str> = emitter.fields.iter().map(|field| field.name).collect();
    assert_eq!(
        fields,
        vec![
            "effect",
            "playing",
            "seed",
            "tint",
            "rate_scale",
            "time_scale",
            "size_scale",
        ]
    );
    let defaults = super::ParticleEmitter::default();
    assert_eq!(defaults.effect, None);
    assert!(defaults.playing);
    assert_eq!(defaults.seed, 0);
    assert_eq!(defaults.tint, super::Vec4::ONE);
    assert_eq!(defaults.rate_scale, 1.0);
    assert_eq!(defaults.time_scale, 1.0);
    assert_eq!(defaults.size_scale, 1.0);
}

#[test]
fn a_scene_does_not_clone_its_columns_by_accident() {
    // The `Clone` impl was removed: snapshot is the only copy path, and it uses `clone_box`.
    register_test_components();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, Ammo { rounds: 2 }).unwrap();
    let snapshot = scene.snapshot();
    assert_eq!(
        snapshot
            .get::<Ammo>(entity)
            .unwrap()
            .map(|ammo| ammo.rounds),
        Some(2)
    );
}

#[test]
fn dynamic_writes_reach_the_typed_value() {
    register_test_components();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, Ammo { rounds: 0 }).unwrap();
    let field = <Ammo as Component>::schema()
        .field("rounds")
        .expect("rounds is a field");
    for rounds in 0..32u32 {
        scene
            .set_field(entity, Ammo::id(), field, &FieldValue::U32(rounds))
            .unwrap();
    }
    assert_eq!(scene.get::<Ammo>(entity).unwrap().unwrap().rounds, 31);
}

#[test]
fn a_local_edit_recomputes_only_its_subtree() {
    let mut scene = Scene::new();
    let first = scene.spawn();
    let first_child = scene.spawn_child(first).unwrap();
    let last = scene.spawn();
    scene.update();
    let far_world = scene.world(last).unwrap();

    // Touch the first root: its own and its child's matrices must change, the later root's must
    // not have been recomputed.
    scene.set_local_position(first, Vec3::X).unwrap();
    assert!(matches!(scene.world(first), Err(Error::Dirty)));
    scene.update();
    close(translation(&scene, first), Vec3::X);
    close(translation(&scene, first_child), Vec3::X);
    assert_eq!(scene.world(last).unwrap(), far_world);

    // Correctness guard: a deep child edit still reaches its leaf through the tail pass.
    scene.set_local_position(first, Vec3::Y).unwrap();
    scene.update();
    close(translation(&scene, first_child), Vec3::Y);
}

#[test]
fn set_world_pose_marks_no_pending_dirty_tail() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.update();
    scene
        .set_world_pose(entity, Vec3::new(1.0, 2.0, 3.0), Quat::IDENTITY)
        .unwrap();
    // The write recomputed the tail itself, so `world` already sees the new pose.
    close(translation(&scene, entity), Vec3::new(1.0, 2.0, 3.0));
}

#[test]
fn replacing_a_component_is_a_change_not_a_removal() {
    register_test_components();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, Ammo { rounds: 1 }).unwrap();
    let before = scene.change_tick();
    scene.begin_epoch();
    scene.insert(entity, Ammo { rounds: 2 }).unwrap();
    assert_eq!(scene.removed_since(Ammo::id(), before).count(), 0);
    assert!(scene.changed_since::<Ammo>(entity, before).unwrap());
}

#[test]
fn a_command_buffer_applies_in_order_and_reports_structure() {
    register_test_components();
    let mut scene = Scene::new();
    let root = scene.spawn();
    scene.update();

    let mut buffer = crate::CommandBuffer::new();
    buffer.set_local_position(root, Vec3::new(2.0, 0.0, 0.0));
    assert!(!buffer.changes_structure());
    buffer.spawn(
        crate::Spawn::new()
            .parent(Some(root))
            .pose(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY)
            .with(Health {
                current: 7.0,
                max: 9.0,
            }),
    );
    assert!(buffer.changes_structure());
    let structure = buffer.apply(&mut scene);
    assert!(structure);
    assert!(buffer.is_empty());
    assert!(!buffer.changes_structure());
    scene.update();

    assert_eq!(
        scene.local(root).unwrap().translation,
        Vec3::new(2.0, 0.0, 0.0)
    );
    let child = scene
        .children(root)
        .unwrap()
        .next()
        .expect("the spawn is a child");
    assert_eq!(scene.parent(child).unwrap(), Some(root));
    assert_eq!(
        scene.get::<Health>(child).unwrap().map(|h| h.current),
        Some(7.0)
    );
}

#[test]
fn a_command_buffer_despawns_and_reparents() {
    let mut scene = Scene::new();
    let a = scene.spawn();
    let b = scene.spawn();
    scene.update();

    let mut buffer = crate::CommandBuffer::new();
    buffer.set_parent(b, Some(a));
    assert!(buffer.apply(&mut scene));
    scene.update();
    assert_eq!(scene.parent(b).unwrap(), Some(a));

    buffer.despawn(a);
    assert!(buffer.apply(&mut scene));
    scene.update();
    assert!(scene.parent(b).is_err(), "the child went with the parent");
}

#[test]
fn tick_access_reads_and_writes_components_but_not_structure() {
    register_test_components();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            Health {
                current: 10.0,
                max: 10.0,
            },
        )
        .unwrap();
    scene.insert(entity, Name::new("hero")).unwrap();
    scene.update();

    // A consumer records the epoch at its start; the boundary that follows advances it, and a
    // write inside the tick stamps the newer one.
    let epoch = scene.change_tick();
    scene.begin_epoch();
    {
        let mut access = scene.tick_access();
        assert_eq!(
            access.name(entity).unwrap().map(|n| n.as_str()),
            Some("hero")
        );
        assert_eq!(access.local(entity).unwrap().translation, Vec3::ZERO);
        assert!(access.world(entity).is_ok());
        let mut health = access.get_mut::<Health>(entity).unwrap().unwrap();
        health.current -= 3.0;
        let seen = access
            .query::<(&Health, &Name)>()
            .map(|(entity, _)| entity)
            .collect::<Vec<_>>();
        assert_eq!(seen, vec![entity]);
    }
    assert!(scene.changed_since::<Health>(entity, epoch).unwrap());
    assert_eq!(
        scene.get::<Health>(entity).unwrap().map(|h| h.current),
        Some(7.0)
    );
}

#[test]
fn tick_access_reports_a_dirty_world_instead_of_a_stale_pose() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.update();
    let parent = scene.spawn();
    scene.set_parent(entity, Some(parent)).unwrap();
    // The structural edit dirtied the branch and `update` has not run.
    let access = scene.tick_access();
    assert_eq!(access.world(entity).unwrap_err(), crate::Error::Dirty);
}

#[test]
fn a_data_insert_is_not_a_physics_change_but_a_collider_insert_is() {
    register_test_components();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.update();

    let mut buffer = crate::CommandBuffer::new();
    buffer.insert(
        entity,
        Health {
            current: 1.0,
            max: 1.0,
        },
    );
    assert!(!buffer.changes_structure());
    assert!(!buffer.changes_physics());
    assert!(!buffer.apply(&mut scene));

    buffer.set_local_position(entity, Vec3::new(1.0, 0.0, 0.0));
    assert!(!buffer.changes_physics());
    buffer.apply(&mut scene);

    buffer.insert(entity, crate::Collider::default());
    assert!(buffer.changes_physics());
    buffer.apply(&mut scene);

    buffer.remove(entity, crate::Collider::id());
    assert!(buffer.changes_physics());
    buffer.apply(&mut scene);

    // A spawn is both a structural and a physics change.
    buffer.spawn(crate::Spawn::new());
    assert!(buffer.changes_structure());
    assert!(buffer.changes_physics());
}

#[derive(Clone, Debug, PartialEq, scene_macros::Component)]
#[component(name = "test_stamina", default = true, crate = crate)]
struct Stamina {
    value: f32,
    regen: Option<f32>,
}

impl Default for Stamina {
    fn default() -> Self {
        Self {
            value: 50.0,
            regen: None,
        }
    }
}

#[test]
fn schema_names_enum_variants_and_marks_optional_fields() {
    let shape = <super::Collider as Component>::schema()
        .field("shape")
        .expect("shape");
    assert_eq!(shape.variant_name(0), Some("box"));
    assert_eq!(shape.variant_kind("capsule"), Some(2));
    assert_eq!(shape.variant_kind("trapezoid"), None);

    let mass = <super::RigidBody as Component>::schema()
        .field("mass")
        .expect("mass");
    assert!(mass.optional);
    assert_eq!(mass.kind, FieldKind::F32);

    let stamina = <Stamina as Component>::schema();
    let regen = stamina.field("regen").expect("regen");
    assert!(regen.optional, "Option<f32> derives an optional field");
    assert_eq!(regen.kind, FieldKind::F32);
}

#[test]
fn the_dynamic_path_creates_a_default_valued_component_before_its_first_typed_insert() {
    with_registry_mut(|registry| {
        registry.register::<Stamina>().unwrap();
    });
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let id = Stamina::id();
    // No typed insert ran: the column does not exist yet.
    assert!(
        scene.get::<Stamina>(entity).is_err() || scene.get::<Stamina>(entity).unwrap().is_none()
    );
    assert_eq!(scene.insert_default(entity, id), Ok(true));
    assert_eq!(
        scene.get::<Stamina>(entity).unwrap(),
        Some(&Stamina {
            value: 50.0,
            regen: None
        })
    );
    // A second call is a no-op: the value is already there.
    assert_eq!(scene.insert_default(entity, id), Ok(false));

    let regen = Stamina::schema().field("regen").expect("regen");
    scene
        .set_field(
            entity,
            id,
            regen,
            &FieldValue::Option(Some(Box::new(FieldValue::F32(2.0)))),
        )
        .unwrap();
    assert_eq!(
        scene.get::<Stamina>(entity).unwrap().unwrap().regen,
        Some(2.0)
    );
    scene
        .set_field(entity, id, regen, &FieldValue::Option(None))
        .unwrap();
    assert_eq!(scene.get::<Stamina>(entity).unwrap().unwrap().regen, None);
}

#[test]
fn a_project_component_copies_between_entities_by_id() {
    register_test_components();
    let mut scene = Scene::new();
    let from = scene.spawn();
    let to = scene.spawn();
    scene
        .insert(
            from,
            Health {
                current: 33.0,
                max: 44.0,
            },
        )
        .unwrap();
    assert!(scene.copy_component(from, to, Health::id()));
    assert_eq!(
        scene.get::<Health>(to).unwrap(),
        Some(&Health {
            current: 33.0,
            max: 44.0
        })
    );
    // A component the target already holds is left as it is.
    scene
        .insert(
            to,
            Health {
                current: 1.0,
                max: 2.0,
            },
        )
        .unwrap();
    scene.copy_component(from, to, Health::id());
    assert_eq!(
        scene
            .get::<Health>(to)
            .unwrap()
            .map(|health| health.current),
        Some(1.0)
    );
}

#[derive(Clone, Debug, Default, PartialEq, scene_macros::Component)]
#[component(name = "test_vitals", crate = crate, default = true)]
struct Vitals {
    current: f32,
    max: f32,
}

#[test]
fn insert_value_builds_a_component_from_named_fields() {
    with_registry_mut(|registry| {
        registry.register::<Vitals>().unwrap();
    });
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let schema = Vitals::schema();
    let created = scene
        .insert_value(
            entity,
            Vitals::id(),
            &[
                (schema.field("current").unwrap(), FieldValue::F32(7.0)),
                (schema.field("max").unwrap(), FieldValue::F32(9.0)),
            ],
        )
        .unwrap();
    assert!(created);
    assert_eq!(
        scene.get::<Vitals>(entity).unwrap(),
        Some(&Vitals {
            current: 7.0,
            max: 9.0
        })
    );
    // A value of the wrong kind refuses the whole construction rather than half-writing it.
    let other = scene.spawn();
    assert!(
        !scene
            .insert_value(
                other,
                Vitals::id(),
                &[(schema.field("current").unwrap(), FieldValue::Bool(true))],
            )
            .unwrap()
    );
    assert!(scene.get::<Vitals>(other).unwrap().is_none());
    // A type without a field constructor reports that nothing was written.
    let unknown = ComponentId::from_raw(200).unwrap();
    assert!(scene.insert_value(entity, unknown, &[]).is_err());
}

fn crate_prefab() -> super::Prefab {
    let mut prefab = super::Prefab::new();
    let root = prefab.add(
        super::PrefabNode::new()
            .pose(Vec3::new(1.0, 0.0, 0.0), Quat::IDENTITY)
            .with(Health {
                current: 40.0,
                max: 80.0,
            }),
    );
    prefab.add_child(
        root,
        super::PrefabNode::new().pose(Vec3::new(0.0, 2.0, 0.0), Quat::IDENTITY),
    );
    prefab
}

#[test]
fn a_prefab_spawns_its_nodes_as_a_subtree() {
    register_test_components();
    let mut scene = Scene::new();
    let prefab = crate_prefab();
    let entities = prefab.instantiate(&mut scene, None, super::Transform::default());
    assert_eq!(entities.len(), 2);
    scene.update();

    assert_eq!(scene.parent(entities[0]).unwrap(), None);
    assert_eq!(scene.parent(entities[1]).unwrap(), Some(entities[0]));
    close(translation(&scene, entities[0]), Vec3::new(1.0, 0.0, 0.0));
    close(translation(&scene, entities[1]), Vec3::new(1.0, 2.0, 0.0));
    assert_eq!(
        scene.get::<Health>(entities[0]).unwrap(),
        Some(&Health {
            current: 40.0,
            max: 80.0
        })
    );
    assert!(scene.get::<Health>(entities[1]).unwrap().is_none());
}

#[test]
fn one_prefab_instantiates_more_than_once() {
    register_test_components();
    let mut scene = Scene::new();
    let prefab = crate_prefab();
    let pose = super::Transform {
        translation: Vec3::new(0.0, 0.0, 5.0),
        ..super::Transform::default()
    };
    let first = prefab.instantiate(&mut scene, None, pose);
    let second = prefab.instantiate(&mut scene, None, pose);
    assert_ne!(first, second);
    scene.update();
    for entities in [&first, &second] {
        close(translation(&scene, entities[0]), Vec3::new(1.0, 0.0, 5.0));
        assert_eq!(
            scene.get::<Health>(entities[0]).unwrap(),
            Some(&Health {
                current: 40.0,
                max: 80.0
            })
        );
    }
}

#[test]
fn an_anchored_prefab_hangs_under_the_anchor() {
    register_test_components();
    let mut scene = Scene::new();
    let anchor = scene.spawn();
    scene
        .set_local_position(anchor, Vec3::new(10.0, 0.0, 0.0))
        .unwrap();
    let entities = crate_prefab().instantiate(
        &mut scene,
        Some(anchor),
        super::Transform {
            translation: Vec3::new(0.0, 1.0, 0.0),
            ..super::Transform::default()
        },
    );
    scene.update();
    assert_eq!(scene.parent(entities[0]).unwrap(), Some(anchor));
    assert_eq!(scene.parent(entities[1]).unwrap(), Some(entities[0]));
    close(translation(&scene, entities[0]), Vec3::new(11.0, 1.0, 0.0));
    close(translation(&scene, entities[1]), Vec3::new(11.0, 3.0, 0.0));
}

#[test]
fn a_node_with_a_cyclic_parent_stays_a_root() {
    let mut prefab = super::Prefab::new();
    prefab.add(super::PrefabNode::new().parent(1));
    prefab.add(super::PrefabNode::new().parent(0));
    let mut scene = Scene::new();
    let entities = prefab.instantiate(&mut scene, None, super::Transform::default());
    assert_eq!(scene.parent(entities[0]).unwrap(), Some(entities[1]));
    // The second link would close the cycle and is refused, leaving that node a root.
    assert_eq!(scene.parent(entities[1]).unwrap(), None);
}

#[test]
fn a_command_buffer_spawns_a_prefab_subtree() {
    register_test_components();
    let mut scene = Scene::new();
    let mut buffer = super::CommandBuffer::new();
    buffer.spawn_prefab(crate_prefab(), None, super::Transform::default());
    assert!(buffer.changes_structure());
    assert!(buffer.apply(&mut scene));
    scene.update();
    let roots: Vec<Entity> = scene.roots().collect();
    assert_eq!(roots.len(), 1);
    assert_eq!(scene.children(roots[0]).unwrap().count(), 1);
    close(translation(&scene, roots[0]), Vec3::new(1.0, 0.0, 0.0));
}

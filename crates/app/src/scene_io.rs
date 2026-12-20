pub use runtime::scene_io::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Clone, Debug, Default, PartialEq, scene::Component)]
    #[component(name = "scene_io_test_health", crate = scene, default = true)]
    struct Health {
        current: f32,
        max: f32,
    }

    #[test]
    fn a_scene_with_an_imported_mesh_saves_the_document_without_a_blob() {
        let root = std::env::temp_dir().join(format!("anchor-scene-mesh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("main.ron");
        let guid = "22222222-2222-4222-8222-222222222222";
        let mesh_id = scene::AssetId::parse("33333333-3333-4333-8333-333333333333").unwrap();
        let material = scene::AssetId::parse("44444444-4444-4444-8444-444444444444").unwrap();

        let mut scene = scene::Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                scene::MeshRenderer {
                    model: scene::Model::Mesh(mesh_id),
                    material,
                },
            )
            .unwrap();
        scene.update();

        let materials = [(material, root.join("materials/wood.mat.ron"))];
        let meshes = [(mesh_id, root.join("meshes/sample.mesh"))];
        let warning = write(
            &scene,
            guid,
            &path,
            &materials,
            &meshes,
            &HashMap::new(),
            None,
            None,
        )
        .expect("the save must succeed");
        assert!(
            warning.as_deref().is_some_and(|warning| warning.contains("cooked blob")),
            "{warning:?}"
        );
        assert!(!root.join("cooked").join(format!("{guid}.scene")).exists());
        assert!(path.is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_saved_scene_reloads_from_its_cooked_blob_with_a_project_component() {
        scene::with_registry_mut(|registry| {
            registry.register::<Health>().unwrap();
        });
        let root = std::env::temp_dir().join(format!("anchor-scene-io-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("main.ron");
        let guid = "11111111-1111-4111-8111-111111111111";

        let mut scene = scene::Scene::new();
        let entity = scene.spawn();
        let _ = scene.insert(entity, scene::Name::new("Player"));
        scene
            .insert(
                entity,
                Health {
                    current: 77.0,
                    max: 99.0,
                },
            )
            .unwrap();
        scene.update();
        write(&scene, guid, &path, &[], &[], &HashMap::new(), None, None).unwrap();

        // A fresh load uses the cooked blob the save wrote.
        let loaded = read(&path).expect("load");
        let player = loaded.scene.find_named("Player").expect("player");
        assert_eq!(
            loaded.scene.get::<Health>(player).unwrap(),
            Some(&Health {
                current: 77.0,
                max: 99.0
            })
        );
        assert!(root.join("cooked").is_dir());

        // Prove the blob was the source: strip the component from the document text. A load that
        // fell back to the document would see no `Health` at all.
        let text = std::fs::read_to_string(&path).unwrap();
        let mut document = asset::parse_document(&text).unwrap();
        for node in &mut document.nodes {
            node.extensions.clear();
        }
        std::fs::write(&path, asset::format_document(&document).unwrap()).unwrap();
        // The document write above could be newer than the blob; make the blob fresh so the
        // cooked path is the one under test.
        let directory = root.join("cooked");
        let blob = directory.join(format!("{guid}.scene"));
        let blob_bytes = std::fs::read(&blob).unwrap();
        std::fs::write(&blob, &blob_bytes).unwrap();

        let from_blob = read(&path).expect("load from cooked");
        let player = from_blob.scene.find_named("Player").expect("player");
        assert_eq!(
            from_blob.scene.get::<Health>(player).unwrap(),
            Some(&Health {
                current: 77.0,
                max: 99.0
            })
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}

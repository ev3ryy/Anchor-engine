use std::io::Write;

use scene::cooked::CookedScene;
use scene::{
    AssetId, Camera, Environment, Light, MeshRenderer, Model, Name, Primitive, Quat, Scene, Vec3,
};

use crate::cook;
use crate::document::{MeshValue, Node, Override, PrefabInstance, PrimitiveValue, TransformValue};
use crate::pak::Pak;
use crate::{
    Assets, Document, Entry, Error, Kind, document_to_scene, document_to_scene_with_camera,
    format_document, parse_document, scene_to_document, scene_to_document_with_camera, write_pak,
};

const SCENE_GUID: &str = "11111111-1111-4111-8111-111111111111";
const MATERIAL_GUID: &str = "22222222-2222-4222-8222-222222222222";
const PREFAB_GUID: &str = "33333333-3333-4333-8333-333333333333";

fn material() -> AssetId {
    AssetId::parse(MATERIAL_GUID).unwrap()
}

fn transform(translation: [f32; 3]) -> TransformValue {
    TransformValue {
        translation,
        ..TransformValue::default()
    }
}

fn plain(id: u32, parent: Option<u32>, name: &str, translation: [f32; 3]) -> Node {
    Node {
        id,
        parent,
        name: Some(name.to_string()),
        transform: transform(translation),
        mesh: None,
        camera: None,
        light: None,
        environment: None,
        collider: None,
        rigid_body: None,
        character: None,
        script: None,
        extensions: Default::default(),
        prefab: None,
        audio_source: None,
        audio_listener: None,
        particle_emitter: None,
        animator: None,
        joint_attachment: None,
    }
}

fn assets_with_material() -> Assets {
    let mut assets = Assets::default();
    assets
        .insert_material("materials/checker.mat", MATERIAL_GUID)
        .unwrap();
    assets
}

#[test]
fn joint_attachment_roundtrips_through_scene_document() {
    let mut assets = Assets::default();
    assets
        .insert_material("materials/checker.mat", MATERIAL_GUID)
        .unwrap();
    let mut root = plain(1, None, "Hero", [0.0, 0.0, 0.0]);
    root.joint_attachment = Some(crate::JointAttachmentValue {
        animator: None,
        joint: "hand".to_string(),
        translation: [0.0, 1.0, 0.5],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
    });
    let document = Document {
        guid: SCENE_GUID.to_string(),
        nodes: vec![root],
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        sounds: Default::default(),
        particles: Default::default(),
        rigs: Default::default(),
        animations: Default::default(),
        game_camera: None,
    };
    let scene = document_to_scene(&document, &assets).unwrap();
    let entity = scene.roots().next().unwrap();
    let attachment = scene.get::<scene::JointAttachment>(entity).unwrap().unwrap();
    assert_eq!(attachment.joint, "hand");
    assert_eq!(attachment.translation, scene::Vec3::new(0.0, 1.0, 0.5));
    let saved = scene_to_document(&scene, SCENE_GUID, &assets).unwrap();
    assert_eq!(saved.nodes[0].joint_attachment, document.nodes[0].joint_attachment);
}

#[test]
fn document_scene_roundtrip_keeps_material() {
    let mut scene = Scene::new();
    let root = scene.spawn();
    scene.insert(root, Name::new("Root")).unwrap();
    scene
        .insert(
            root,
            Light::Directional {
                color: Vec3::ONE,
                intensity: 3.0,
            },
        )
        .unwrap();
    let child = scene.spawn_child(root).unwrap();
    scene.insert(child, Name::new("Child")).unwrap();
    scene.set_local_position(child, Vec3::X).unwrap();
    scene
        .set_local_rotation(child, Quat::from_rotation_y(0.25))
        .unwrap();
    scene
        .insert(
            child,
            MeshRenderer {
                model: Model::Primitive(Primitive::Cube),
                material: material(),
            },
        )
        .unwrap();
    scene
        .insert(
            child,
            Camera {
                fov_y: 1.2,
                near: 0.1,
                far: 50.0,
            },
        )
        .unwrap();
    scene.update();

    let assets = assets_with_material();
    let document = scene_to_document(&scene, SCENE_GUID, &assets).unwrap();
    let child_node = document
        .nodes
        .iter()
        .find(|node| node.name.as_deref() == Some("Child"))
        .unwrap();
    assert_eq!(
        child_node.mesh.as_ref().unwrap().material,
        "materials/checker.mat"
    );
    let text = format_document(&document).unwrap();
    assert_eq!(parse_document(&text).unwrap(), document);

    let loaded = document_to_scene(&document, &assets).unwrap();
    assert_same(&scene, &loaded);
}

#[test]
fn omitted_primitive_is_a_cube_and_named_primitives_roundtrip() {
    let omitted: MeshValue = ron::from_str("(material: \"mat\")").unwrap();
    assert_eq!(omitted.primitive, PrimitiveValue::Cube);
    assert!(omitted.source.is_none());
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            MeshRenderer {
                model: Model::Primitive(Primitive::Cube),
                material: material(),
            },
        )
        .unwrap();
    scene.update();
    let text = format_document(&scene_to_document(&scene, SCENE_GUID, &Assets::default()).unwrap())
        .unwrap();
    assert!(!text.contains("meshes:"));
    assert!(!text.contains("source:"));
    let document = parse_document(&text).unwrap();
    assert!(document.meshes.is_empty());
    let loaded = document_to_scene(&document, &Assets::default()).unwrap();
    let mesh = loaded.iter::<MeshRenderer>().next().unwrap().1;
    assert_eq!(mesh.model, Model::Primitive(Primitive::Cube));
    let named: MeshValue = ron::from_str("(primitive: wedge, material: \"mat\")").unwrap();
    assert_eq!(named.primitive, PrimitiveValue::Wedge);

    let mut scene = Scene::new();
    let sphere = scene.spawn();
    scene.insert(sphere, Name::new("Sphere")).unwrap();
    scene
        .insert(
            sphere,
            MeshRenderer {
                model: Model::Primitive(Primitive::Sphere),
                material: material(),
            },
        )
        .unwrap();
    let wedge = scene.spawn_child(sphere).unwrap();
    scene.insert(wedge, Name::new("Wedge")).unwrap();
    scene
        .insert(
            wedge,
            MeshRenderer {
                model: Model::Primitive(Primitive::Wedge),
                material: material(),
            },
        )
        .unwrap();
    scene.update();
    let assets = assets_with_material();
    let document = scene_to_document(&scene, SCENE_GUID, &assets).unwrap();
    let text = format_document(&document).unwrap();
    assert!(text.contains("sphere"));
    assert!(text.contains("wedge"));
    let loaded = document_to_scene(&parse_document(&text).unwrap(), &assets).unwrap();
    assert_same(&scene, &loaded);
    let cooked = cook::cook(&document, &assets, Some("shapes.scene")).unwrap();
    let instantiated = CookedScene::validate(cooked.as_slice())
        .unwrap()
        .instantiate()
        .unwrap();
    assert_same(&scene, &instantiated);
}

#[test]
fn environment_skybox_roundtrips_and_old_documents_default() {
    let legacy = r#"(
        guid: "11111111-1111-4111-8111-111111111111",
        nodes: [
            (
                id: 1,
                transform: (
                    translation: (0.0, 0.0, 0.0),
                    rotation: (0.0, 0.0, 0.0, 1.0),
                    scale: (1.0, 1.0, 1.0),
                ),
                environment: Some((
                    sky: (0.1, 0.2, 0.3),
                    ground: (0.4, 0.5, 0.6),
                    ambient_intensity: 0.5,
                )),
            ),
        ],
    )"#;
    let legacy = parse_document(legacy).unwrap();
    let environment = legacy.nodes[0].environment.as_ref().unwrap();
    assert!(environment.skybox.is_none());
    assert_eq!(environment.skybox_intensity, 1.0);
    assert_eq!(environment.skybox_rotation, 0.0);

    let assets = assets_with_material();
    let mut scene = Scene::new();
    let root = scene.spawn();
    scene
        .insert(
            root,
            Environment {
                sky: Vec3::new(0.1, 0.2, 0.3),
                ground: Vec3::new(0.4, 0.5, 0.6),
                ambient_intensity: 0.5,
                skybox: Some(material()),
                skybox_intensity: 2.0,
                skybox_rotation: 0.5,
            },
        )
        .unwrap();
    scene.update();
    let document = scene_to_document(&scene, SCENE_GUID, &assets).unwrap();
    assert_eq!(
        document.nodes[0]
            .environment
            .as_ref()
            .unwrap()
            .skybox
            .as_deref(),
        Some("materials/checker.mat")
    );
    let text = format_document(&document).unwrap();
    let loaded = document_to_scene(&parse_document(&text).unwrap(), &assets).unwrap();
    assert_same(&scene, &loaded);
    let cooked = cook::cook(&document, &assets, Some("sky.scene")).unwrap();
    let instantiated = CookedScene::validate(cooked.as_slice())
        .unwrap()
        .instantiate()
        .unwrap();
    assert_same(&scene, &instantiated);

    let mut bare = Scene::new();
    let entity = bare.spawn();
    bare.insert(
        entity,
        Environment {
            sky: Vec3::X,
            ground: Vec3::Y,
            ambient_intensity: 1.0,
            skybox: None,
            skybox_intensity: 1.0,
            skybox_rotation: 0.0,
        },
    )
    .unwrap();
    bare.update();
    let document = scene_to_document(&bare, SCENE_GUID, &Assets::default()).unwrap();
    let text = format_document(&document).unwrap();
    assert!(!text.contains("skybox"));
    let loaded = document_to_scene(&parse_document(&text).unwrap(), &Assets::default()).unwrap();
    assert_same(&bare, &loaded);
}

#[test]
fn missing_path_roundtrips_as_guid() {
    let mut scene = Scene::new();
    let root = scene.spawn();
    scene
        .insert(
            root,
            MeshRenderer {
                model: Model::Primitive(Primitive::Cube),
                material: material(),
            },
        )
        .unwrap();
    scene.update();
    let assets = Assets::default();
    let document = scene_to_document(&scene, SCENE_GUID, &assets).unwrap();
    assert_eq!(
        document.nodes[0].mesh.as_ref().unwrap().material,
        material().canonical()
    );
    let loaded = document_to_scene(&document, &assets).unwrap();
    let entity = loaded.roots().next().unwrap();
    assert_eq!(
        loaded
            .get::<MeshRenderer>(entity)
            .unwrap()
            .unwrap()
            .material,
        material()
    );
}

#[test]
fn prefab_override_replaces_nested_translation() {
    let mut assets = assets_with_material();
    assets
        .insert_scene(
            "crate.prefab",
            Document {
                guid: PREFAB_GUID.to_string(),
                nodes: vec![
                    Node {
                        mesh: Some(MeshValue {
                            primitive: PrimitiveValue::Cube,
                            material: "materials/checker.mat".to_string(),
                            source: None,
                        }),
                        ..plain(1, None, "Crate", [0.0, 0.0, 0.0])
                    },
                    plain(2, Some(1), "Lid", [0.0, 1.0, 0.0]),
                ],
                materials: std::collections::BTreeMap::new(),
                meshes: std::collections::BTreeMap::new(),
                game_camera: None,
                sounds: Default::default(),
                particles: Default::default(),
                rigs: Default::default(),
                animations: Default::default(),
            },
        )
        .unwrap();
    let document = Document {
        guid: SCENE_GUID.to_string(),
        nodes: vec![
            plain(1, None, "Root", [0.0, 0.0, 0.0]),
            Node {
                id: 2,
                parent: Some(1),
                name: None,
                transform: TransformValue::default(),
                mesh: None,
                camera: None,
                light: None,
                environment: None,
                collider: None,
                rigid_body: None,
                character: None,
                script: None,
                extensions: Default::default(),
                prefab: Some(PrefabInstance {
                    source: "crate.prefab".to_string(),
                    overrides: vec![Override {
                        extensions: Default::default(),
                        id: 2,
                        transform: Some(transform([5.0, 0.0, 0.0])),
                        name: None,
                        mesh: None,
                        camera: None,
                        light: None,
                        environment: None,
                        collider: None,
                        rigid_body: None,
                        character: None,
                        script: None,
                        audio_source: None,
                        audio_listener: None,
                        particle_emitter: None,
                        animator: None,
                        joint_attachment: None,
                    }],
                }),
                audio_source: None,
                audio_listener: None,
                particle_emitter: None,
                animator: None,
                joint_attachment: None,
            },
        ],
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        game_camera: None,
        sounds: Default::default(),
        particles: Default::default(),
        rigs: Default::default(),
        animations: Default::default(),
    };
    let scene = document_to_scene(&document, &assets).unwrap();
    let root = scene.roots().next().unwrap();
    assert_eq!(scene.get::<Name>(root).unwrap().unwrap().as_str(), "Root");
    let crate_entity = scene.children(root).unwrap().next().unwrap();
    assert_eq!(
        scene.get::<Name>(crate_entity).unwrap().unwrap().as_str(),
        "Crate"
    );
    assert_eq!(
        scene
            .get::<MeshRenderer>(crate_entity)
            .unwrap()
            .unwrap()
            .material,
        material()
    );
    let lid = scene.children(crate_entity).unwrap().next().unwrap();
    assert_eq!(
        scene.local(lid).unwrap().translation,
        Vec3::new(5.0, 0.0, 0.0)
    );
}

#[test]
fn prefab_cycle_and_unknown_material_fail() {
    let mut assets = Assets::default();
    let looping = Document {
        guid: PREFAB_GUID.to_string(),
        nodes: vec![Node {
            prefab: Some(PrefabInstance {
                source: "loop.prefab".to_string(),
                overrides: Vec::new(),
            }),
            ..plain(1, None, "Loop", [0.0, 0.0, 0.0])
        }],
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        game_camera: None,
        sounds: Default::default(),
        particles: Default::default(),
        rigs: Default::default(),
        animations: Default::default(),
    };
    assets.insert_scene("loop.prefab", looping.clone()).unwrap();
    assert!(matches!(
        cook::cook(&looping, &assets, Some("loop.prefab")),
        Err(Error::Cycle(_))
    ));

    let assets = assets_with_material();
    let document = Document {
        guid: SCENE_GUID.to_string(),
        nodes: vec![Node {
            mesh: Some(MeshValue {
                primitive: PrimitiveValue::Cube,
                material: "missing.mat".to_string(),
                source: None,
            }),
            ..plain(1, None, "Root", [0.0, 0.0, 0.0])
        }],
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        game_camera: None,
        sounds: Default::default(),
        particles: Default::default(),
        rigs: Default::default(),
        animations: Default::default(),
    };
    assert!(matches!(
        document_to_scene(&document, &assets),
        Err(Error::UnknownAsset(_))
    ));
}

#[test]
fn cook_is_stable_and_matches_scene_worlds() {
    let assets = assets_with_material();
    let document = Document {
        guid: SCENE_GUID.to_string(),
        nodes: vec![
            plain(1, None, "Root", [0.0, 2.0, 0.0]),
            Node {
                mesh: Some(MeshValue {
                    primitive: PrimitiveValue::Cube,
                    material: "materials/checker.mat".to_string(),
                    source: None,
                }),
                ..plain(2, Some(1), "Child", [1.0, 0.0, 0.0])
            },
        ],
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        game_camera: None,
        sounds: Default::default(),
        particles: Default::default(),
        rigs: Default::default(),
        animations: Default::default(),
    };
    let first = cook::cook(&document, &assets, Some("demo.scene")).unwrap();
    let second = cook::cook(&document, &assets, Some("demo.scene")).unwrap();
    assert_eq!(first.as_slice(), second.as_slice());
    let cooked = CookedScene::validate(first.as_slice()).unwrap();
    let scene = document_to_scene(&document, &assets).unwrap();
    let root = scene.roots().next().unwrap();
    let child = scene.children(root).unwrap().next().unwrap();
    assert_eq!(cooked.worlds()[0], scene.world(root).unwrap());
    assert_eq!(cooked.worlds()[1], scene.world(child).unwrap());
    let loaded = cooked.instantiate().unwrap();
    let loaded_child = loaded
        .children(loaded.roots().next().unwrap())
        .unwrap()
        .next()
        .unwrap();
    assert_eq!(
        loaded
            .get::<MeshRenderer>(loaded_child)
            .unwrap()
            .unwrap()
            .material,
        material()
    );
}

#[test]
fn pak_roundtrip_rejects_a_bad_checksum_and_offset() {
    let assets = assets_with_material();
    let document = Document {
        guid: SCENE_GUID.to_string(),
        nodes: vec![plain(1, None, "Root", [0.0, 0.0, 0.0])],
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        game_camera: None,
        sounds: Default::default(),
        particles: Default::default(),
        rigs: Default::default(),
        animations: Default::default(),
    };
    let blob = cook::cook(&document, &assets, None).unwrap();
    let id = AssetId::parse(SCENE_GUID).unwrap();
    let packed = write_pak(&[Entry {
        id,
        kind: Kind::Scene,
        bytes: blob.as_slice(),
    }])
    .unwrap();
    let pak = Pak::parse(packed.as_slice()).unwrap();
    let (kind, payload) = pak.get(id).unwrap();
    assert_eq!(kind, Kind::Scene);
    assert_eq!(payload, blob.as_slice());

    let mut corrupt = scene::cooked::AlignedBytes::from_slice(packed.as_slice());
    corrupt.as_mut_slice()[64] ^= 0xff;
    let pak = Pak::parse(corrupt.as_slice()).unwrap();
    assert!(matches!(pak.get(id), Err(Error::Pak("checksum"))));

    let mut shifted = scene::cooked::AlignedBytes::from_slice(packed.as_slice());
    let toc = u64::from_le_bytes(shifted.as_slice()[8..16].try_into().unwrap()) as usize;
    shifted.as_mut_slice()[toc + 24..toc + 32].copy_from_slice(&1u64.to_le_bytes());
    let pak = Pak::parse(shifted.as_slice()).unwrap();
    assert!(matches!(
        pak.get(id),
        Err(Error::Pak("payload offset is not aligned"))
    ));

    let path = std::env::temp_dir().join(format!("engine-pak-{}", std::process::id()));
    {
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(packed.as_slice()).unwrap();
    }
    let file = crate::open_pak(&path).unwrap();
    let (kind, payload) = file.pak().unwrap().get(id).unwrap();
    assert_eq!(kind, Kind::Scene);
    assert_eq!(payload, blob.as_slice());
    drop(file);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn parent_cycles_are_rejected() {
    let mutual = Document {
        guid: SCENE_GUID.to_string(),
        nodes: vec![
            plain(1, Some(2), "A", [0.0, 0.0, 0.0]),
            plain(2, Some(1), "B", [0.0, 0.0, 0.0]),
        ],
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        game_camera: None,
        sounds: Default::default(),
        particles: Default::default(),
        rigs: Default::default(),
        animations: Default::default(),
    };
    assert!(matches!(
        document_to_scene(&mutual, &Assets::default()),
        Err(Error::NodeCycle(_))
    ));
    let itself = Document {
        guid: SCENE_GUID.to_string(),
        nodes: vec![plain(7, Some(7), "Self", [0.0, 0.0, 0.0])],
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        game_camera: None,
        sounds: Default::default(),
        particles: Default::default(),
        rigs: Default::default(),
        animations: Default::default(),
    };
    assert!(matches!(
        document_to_scene(&itself, &Assets::default()),
        Err(Error::NodeCycle(7))
    ));
}

#[test]
fn unnormalized_rotation_is_rejected_before_cooking() {
    for rotation in [[2.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.0]] {
        let document = Document {
            guid: SCENE_GUID.to_string(),
            nodes: vec![Node {
                transform: TransformValue {
                    rotation,
                    ..TransformValue::default()
                },
                ..plain(4, None, "Root", [0.0, 0.0, 0.0])
            }],
            materials: std::collections::BTreeMap::new(),
            meshes: std::collections::BTreeMap::new(),
            game_camera: None,
            sounds: Default::default(),
            particles: Default::default(),
            rigs: Default::default(),
            animations: Default::default(),
        };
        let assets = Assets::default();
        assert!(matches!(
            document_to_scene(&document, &assets),
            Err(Error::Rotation(4))
        ));
        assert!(matches!(
            cook::cook(&document, &assets, None),
            Err(Error::Rotation(4))
        ));
    }
    let identity = Document {
        guid: SCENE_GUID.to_string(),
        nodes: vec![plain(1, None, "Root", [0.0, 0.0, 0.0])],
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        game_camera: None,
        sounds: Default::default(),
        particles: Default::default(),
        rigs: Default::default(),
        animations: Default::default(),
    };
    assert!(cook::cook(&identity, &Assets::default(), None).is_ok());
}

#[test]
fn pak_rejects_a_duplicate_guid_and_finds_either_entry() {
    let assets = Assets::default();
    let blob = cook::cook(
        &Document {
            guid: SCENE_GUID.to_string(),
            nodes: vec![plain(1, None, "Root", [0.0, 0.0, 0.0])],
            materials: std::collections::BTreeMap::new(),
            meshes: std::collections::BTreeMap::new(),
            game_camera: None,
            sounds: Default::default(),
            particles: Default::default(),
            rigs: Default::default(),
            animations: Default::default(),
        },
        &assets,
        None,
    )
    .unwrap();
    let scene_id = AssetId::parse(SCENE_GUID).unwrap();
    let prefab_id = AssetId::parse(PREFAB_GUID).unwrap();
    assert!(matches!(
        write_pak(&[
            Entry {
                id: scene_id,
                kind: Kind::Scene,
                bytes: blob.as_slice(),
            },
            Entry {
                id: scene_id,
                kind: Kind::Prefab,
                bytes: blob.as_slice(),
            },
        ]),
        Err(Error::Pak("duplicate guid"))
    ));
    let packed = write_pak(&[
        Entry {
            id: prefab_id,
            kind: Kind::Prefab,
            bytes: blob.as_slice(),
        },
        Entry {
            id: scene_id,
            kind: Kind::Scene,
            bytes: blob.as_slice(),
        },
    ])
    .unwrap();
    let pak = Pak::parse(packed.as_slice()).unwrap();
    assert_eq!(pak.get(scene_id).unwrap().0, Kind::Scene);
    assert_eq!(pak.get(prefab_id).unwrap().0, Kind::Prefab);
}

#[test]
fn repeated_names_are_stored_once() {
    let assets = Assets::default();
    let shared = cook::cook(&named("AAAA", "AAAA"), &assets, None).unwrap();
    let distinct = cook::cook(&named("AAAA", "BBBB"), &assets, None).unwrap();
    assert!(shared.as_slice().len() < distinct.as_slice().len());
}

#[test]
fn scene_to_document_rejects_a_bad_guid() {
    let scene = Scene::new();
    assert!(matches!(
        scene_to_document(&scene, "not-a-guid", &Assets::default()),
        Err(Error::Guid(_))
    ));
    let document =
        scene_to_document(&scene, &SCENE_GUID.replace('-', ""), &Assets::default()).unwrap();
    assert_eq!(document.guid, SCENE_GUID);
}

fn named(left: &str, right: &str) -> Document {
    Document {
        guid: SCENE_GUID.to_string(),
        nodes: vec![
            plain(1, None, left, [0.0, 0.0, 0.0]),
            plain(2, Some(1), right, [0.0, 0.0, 0.0]),
        ],
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        game_camera: None,
        sounds: Default::default(),
        particles: Default::default(),
        rigs: Default::default(),
        animations: Default::default(),
    }
}

fn assert_same(left: &Scene, right: &Scene) {
    fn walk(left: &Scene, right: &Scene, a: scene::Entity, b: scene::Entity) {
        assert_eq!(left.local(a).unwrap(), right.local(b).unwrap());
        assert_eq!(
            left.get::<Name>(a).unwrap().map(Name::as_str),
            right.get::<Name>(b).unwrap().map(Name::as_str)
        );
        assert_eq!(
            left.get::<MeshRenderer>(a).unwrap().copied(),
            right.get::<MeshRenderer>(b).unwrap().copied()
        );
        assert_eq!(
            left.get::<Camera>(a).unwrap().copied(),
            right.get::<Camera>(b).unwrap().copied()
        );
        assert_eq!(
            left.get::<Light>(a).unwrap().copied(),
            right.get::<Light>(b).unwrap().copied()
        );
        assert_eq!(
            left.get::<Environment>(a).unwrap().copied(),
            right.get::<Environment>(b).unwrap().copied()
        );
        assert_eq!(
            left.get::<scene::Collider>(a).unwrap().copied(),
            right.get::<scene::Collider>(b).unwrap().copied()
        );
        assert_eq!(
            left.get::<scene::RigidBody>(a).unwrap().copied(),
            right.get::<scene::RigidBody>(b).unwrap().copied()
        );
        assert_eq!(
            left.get::<scene::Character>(a).unwrap().copied(),
            right.get::<scene::Character>(b).unwrap().copied()
        );
        let left_children: Vec<_> = left.children(a).unwrap().collect();
        let right_children: Vec<_> = right.children(b).unwrap().collect();
        assert_eq!(left_children.len(), right_children.len());
        for (left_child, right_child) in left_children.into_iter().zip(right_children) {
            walk(left, right, left_child, right_child);
        }
    }
    let left_roots: Vec<_> = left.roots().collect();
    let right_roots: Vec<_> = right.roots().collect();
    assert_eq!(left_roots.len(), right_roots.len());
    for (left_root, right_root) in left_roots.into_iter().zip(right_roots) {
        walk(left, right, left_root, right_root);
    }
}

#[test]
fn physics_components_roundtrip_through_document() {
    use scene::{Collider, ColliderShape, CollisionLayer, MotionType, RigidBody};

    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            Collider {
                shape: ColliderShape::Capsule {
                    half_height: 0.7,
                    radius: 0.4,
                },
                offset: scene::Vec3::new(0.0, 0.9, 0.0),
                rotation: scene::Quat::from_rotation_y(0.5),
                sensor: true,
                layer: CollisionLayer::Character,
            },
        )
        .unwrap();
    scene
        .insert(
            entity,
            RigidBody {
                motion: MotionType::Kinematic,
                mass: Some(12.5),
                friction: 0.6,
                restitution: 0.3,
                continuous: true,
                ..RigidBody::default()
            },
        )
        .unwrap();
    scene.insert(entity, scene::Character::default()).unwrap();
    scene.update();

    let assets = Assets::default();
    let document = scene_to_document(&scene, SCENE_GUID, &assets).unwrap();
    let text = format_document(&document).unwrap();
    let parsed = parse_document(&text).unwrap();
    let restored = document_to_scene(&parsed, &assets).unwrap();
    assert_same(&scene, &restored);

    let node = &parsed.nodes[0];
    assert!(node.collider.is_some());
    assert!(node.rigid_body.is_some());
    assert!(node.character.is_some());
}

#[test]
fn physics_components_survive_cooking() {
    use scene::{Collider, ColliderShape, CollisionLayer, MotionType, RigidBody};

    let mut scene = Scene::new();
    let floor = scene.spawn();
    scene
        .insert(
            floor,
            Collider {
                shape: ColliderShape::Plane {
                    normal: scene::Vec3::Y,
                    constant: 0.0,
                },
                layer: CollisionLayer::World,
                ..Collider::default()
            },
        )
        .unwrap();
    let crate_entity = scene.spawn_child(floor).unwrap();
    scene
        .insert(
            crate_entity,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: scene::Vec3::splat(0.5),
                },
                offset: scene::Vec3::new(0.0, 0.5, 0.0),
                rotation: scene::Quat::from_rotation_z(0.25),
                sensor: false,
                layer: CollisionLayer::Prop,
            },
        )
        .unwrap();
    scene
        .insert(
            crate_entity,
            RigidBody {
                motion: MotionType::Dynamic,
                mass: Some(4.0),
                restitution: 0.25,
                continuous: true,
                ..RigidBody::default()
            },
        )
        .unwrap();
    let player = scene.spawn_child(floor).unwrap();
    scene
        .insert(
            player,
            scene::Character {
                height: 1.7,
                radius: 0.35,
            },
        )
        .unwrap();
    scene.update();

    let assets = Assets::default();
    let document = scene_to_document(&scene, SCENE_GUID, &assets).unwrap();
    let first = cook::cook(&document, &assets, Some("physics.scene")).unwrap();
    let second = cook::cook(&document, &assets, Some("physics.scene")).unwrap();
    assert_eq!(first.as_slice(), second.as_slice());
    let cooked = CookedScene::validate(first.as_slice()).unwrap();
    assert_eq!(cooked.colliders().len(), 2);
    assert_eq!(cooked.rigid_bodies().len(), 1);
    assert_eq!(cooked.characters().len(), 1);
    assert_same(&scene, &cooked.instantiate().unwrap());
}

#[test]
fn document_without_physics_keys_still_loads() {
    let text = r#"(
        guid: "c0ffee00-0000-4000-8000-000000000002",
        nodes: [
            (
                id: 1,
                transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
            ),
        ],
    )"#;
    let document = parse_document(text).unwrap();
    assert!(document.nodes[0].collider.is_none());
    assert!(document.nodes[0].rigid_body.is_none());
    assert!(document.nodes[0].character.is_none());
    let scene = document_to_scene(&document, &Assets::default()).unwrap();
    let entity = scene.roots().next().unwrap();
    assert!(scene.get::<scene::Collider>(entity).unwrap().is_none());
}

#[test]
fn game_camera_roundtrips_and_defaults_to_none() {
    let mut scene = Scene::new();
    let root = scene.spawn();
    let camera = scene.spawn_child(root).unwrap();
    scene
        .insert(
            camera,
            scene::Camera {
                fov_y: 75.0_f32.to_radians(),
                near: 0.05,
                far: 500.0,
            },
        )
        .unwrap();
    scene.update();

    let assets = Assets::default();
    let document =
        scene_to_document_with_camera(&scene, SCENE_GUID, &assets, Some(camera)).unwrap();
    assert_eq!(document.game_camera, Some(2));
    let text = format_document(&document).unwrap();
    assert!(text.contains("game_camera"));
    let parsed = parse_document(&text).unwrap();
    let (loaded, selected) = document_to_scene_with_camera(&parsed, &assets).unwrap();
    let selected = selected.expect("game camera survives the round trip");
    assert!(loaded.get::<scene::Camera>(selected).unwrap().is_some());
    assert_eq!(
        loaded.local(selected).unwrap(),
        scene.local(camera).unwrap()
    );

    let plain = scene_to_document(&scene, SCENE_GUID, &assets).unwrap();
    assert_eq!(plain.game_camera, None);
    let text = format_document(&plain).unwrap();
    assert!(!text.contains("game_camera"));
    let (_, selected) =
        document_to_scene_with_camera(&parse_document(&text).unwrap(), &assets).unwrap();
    assert!(selected.is_none());
}

#[test]
fn script_roundtrips_through_document_and_cooked() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            scene::Script {
                module: "scripts/door.luau".to_string(),
            },
        )
        .unwrap();
    scene.update();

    let assets = Assets::default();
    let document = scene_to_document(&scene, SCENE_GUID, &assets).unwrap();
    let text = format_document(&document).unwrap();
    let (loaded, _) =
        document_to_scene_with_camera(&parse_document(&text).unwrap(), &assets).unwrap();
    let root = loaded.roots().next().unwrap();
    assert_eq!(
        loaded
            .get::<scene::Script>(root)
            .unwrap()
            .map(|s| s.module.as_str()),
        Some("scripts/door.luau")
    );

    let bytes = cook(&document, &assets, None).unwrap();
    let cooked = CookedScene::validate(bytes.as_slice()).unwrap();
    assert_eq!(cooked.scripts().len(), 1);
    let instantiated = cooked.instantiate().unwrap();
    let root = instantiated.roots().next().unwrap();
    assert!(instantiated.get::<scene::Script>(root).unwrap().is_some());
}

#[test]
fn audio_components_and_sounds_roundtrip_through_document_and_cooked() {
    let sound_guid = "44444444-4444-4444-8444-444444444444";
    let sound_id = AssetId::parse(sound_guid).unwrap();
    let mut assets = Assets::default();
    assets
        .insert_material("audio/blip.wav", sound_guid)
        .unwrap();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let source = scene::AudioSource {
        clip: Some(sound_id),
        bus: scene::AudioBus::Ui,
        volume: 0.25,
        pitch: 1.5,
        looping: true,
        autoplay: true,
        spatial: false,
        min_distance: 3.0,
        max_distance: 30.0,
        rolloff: 2.0,
        priority: 7,
    };
    scene.insert(entity, source).unwrap();
    scene
        .insert(entity, scene::AudioListener { enabled: false })
        .unwrap();
    scene.update();

    let document = scene_to_document(&scene, SCENE_GUID, &assets).unwrap();
    let node = &document.nodes[0];
    assert_eq!(
        node.audio_source.as_ref().unwrap().clip.as_deref(),
        Some("audio/blip.wav")
    );
    assert_eq!(
        node.audio_source.as_ref().unwrap().bus,
        crate::AudioBusValue::Ui
    );
    assert_eq!(
        node.audio_listener,
        Some(crate::AudioListenerValue { enabled: false })
    );

    let text = format_document(&document).unwrap();
    let parsed = parse_document(&text).unwrap();
    let mut with_sounds = parsed.clone();
    with_sounds
        .sounds
        .insert(sound_guid.to_string(), "audio/blip.wav".to_string());
    let text = format_document(&with_sounds).unwrap();
    assert_eq!(parse_document(&text).unwrap().sounds, with_sounds.sounds);

    let loaded = document_to_scene(&parsed, &assets).unwrap();
    let entity = loaded.roots().next().unwrap();
    assert_eq!(
        loaded.get::<scene::AudioSource>(entity).unwrap(),
        Some(&source)
    );
    assert_eq!(
        loaded.get::<scene::AudioListener>(entity).unwrap(),
        Some(&scene::AudioListener { enabled: false })
    );

    let blob = cook(&with_sounds, &assets, None).unwrap();
    let cooked = CookedScene::validate(blob.as_slice()).unwrap();
    assert_eq!(cooked.audio_sources().len(), 1);
    assert_eq!(cooked.audio_listeners().len(), 1);
    let instantiated = cooked.instantiate().unwrap();
    let entity = instantiated.roots().next().unwrap();
    assert_eq!(
        instantiated.get::<scene::AudioSource>(entity).unwrap(),
        Some(&source)
    );
}

#[test]
fn particle_emitter_roundtrips_through_document_and_cooked() {
    let effect_guid = "55555555-5555-4555-8555-555555555555";
    let effect_id = AssetId::parse(effect_guid).unwrap();
    let mut assets = Assets::default();
    assets
        .insert_material("particles/smoke.particle.ron", effect_guid)
        .unwrap();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let emitter = scene::ParticleEmitter {
        effect: Some(effect_id),
        playing: false,
        seed: 42,
        tint: scene::Vec4::new(0.5, 0.25, 1.0, 0.75),
        rate_scale: 2.0,
        time_scale: 0.5,
        size_scale: 3.0,
    };
    scene.insert(entity, emitter).unwrap();
    scene.update();

    let document = scene_to_document(&scene, SCENE_GUID, &assets).unwrap();
    let node = &document.nodes[0];
    assert_eq!(
        node.particle_emitter.as_ref().unwrap().effect.as_deref(),
        Some("particles/smoke.particle.ron")
    );
    let text = format_document(&document).unwrap();
    let parsed = parse_document(&text).unwrap();
    let loaded = document_to_scene(&parsed, &assets).unwrap();
    let root = loaded.roots().next().unwrap();
    assert_eq!(
        loaded.get::<scene::ParticleEmitter>(root).unwrap(),
        Some(&emitter)
    );

    let mut with_particles = parsed.clone();
    with_particles.particles.insert(
        effect_guid.to_string(),
        "particles/smoke.particle.ron".to_string(),
    );
    let blob = cook(&with_particles, &assets, None).unwrap();
    let cooked = CookedScene::validate(blob.as_slice()).unwrap();
    assert!(
        cooked
            .component_entries()
            .iter()
            .any(|entry| cooked.component_name(entry) == Some("particle_emitter"))
    );
    let instantiated = cooked.instantiate().unwrap();
    let root = instantiated.roots().next().unwrap();
    assert_eq!(
        instantiated.get::<scene::ParticleEmitter>(root).unwrap(),
        Some(&emitter)
    );

    // Old documents without the field still load with the component absent.
    let old = parse_document(
        r#"(
            guid: "11111111-1111-4111-8111-111111111111",
            nodes: [(id: 1, transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)))],
        )"#,
    )
    .unwrap();
    assert!(old.particles.is_empty());
    assert!(old.nodes[0].particle_emitter.is_none());
}

#[test]
fn old_documents_without_audio_default_to_no_audio() {
    let document = parse_document(
        r#"(
            guid: "11111111-1111-4111-8111-111111111111",
            nodes: [(
                id: 1,
                transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
            )],
        )"#,
    )
    .unwrap();
    assert!(document.sounds.is_empty());
    assert!(document.nodes[0].audio_source.is_none());
    assert!(document.nodes[0].audio_listener.is_none());
    let loaded = document_to_scene(&document, &Assets::default()).unwrap();
    let root = loaded.roots().next().unwrap();
    assert!(loaded.get::<scene::AudioSource>(root).unwrap().is_none());
    assert!(loaded.get::<scene::AudioListener>(root).unwrap().is_none());
}

#[test]
fn script_module_outside_the_scene_folder_is_rejected() {
    let assets = Assets::default();
    for module in ["../outside.luau", "/abs/path.luau", "scripts/plain.txt"] {
        let mut node = plain(1, None, "Root", [0.0, 0.0, 0.0]);
        node.script = Some(crate::document::ScriptValue {
            module: module.to_string(),
        });
        let document = Document {
            guid: SCENE_GUID.to_string(),
            nodes: vec![node],
            materials: std::collections::BTreeMap::new(),
            meshes: std::collections::BTreeMap::new(),
            game_camera: None,
            sounds: Default::default(),
            particles: Default::default(),
            rigs: Default::default(),
            animations: Default::default(),
        };
        assert!(
            document_to_scene(&document, &assets).is_err(),
            "module {module:?} must be rejected"
        );
    }
}

#[derive(Clone, Debug, Default, PartialEq, scene::Component)]
#[component(name = "test_phase4_health", version = 1, crate = scene, default = true)]
struct Phase4Health {
    current: f32,
    max: f32,
}

fn read_f32(value: &ron::Value) -> Option<f32> {
    let ron::Value::Number(number) = value else {
        return None;
    };
    match number {
        ron::Number::F32(inner) => Some(inner.get()),
        ron::Number::F64(inner) => Some(inner.get() as f32),
        ron::Number::U32(inner) => Some(*inner as f32),
        ron::Number::U8(inner) => Some(f32::from(*inner)),
        _ => None,
    }
}

fn register_phase4() {
    scene::with_registry_mut(|registry| {
        registry.register::<Phase4Health>().unwrap();
    });
}

fn phase4_registry() -> scene::Registry {
    let mut registry = scene::Registry::new();
    scene::register_engine_components(&mut registry);
    registry.register::<Phase4Health>().unwrap();
    registry
}

fn phase4_document(extensions: scene::values::Extensions) -> Document {
    Document {
        guid: SCENE_GUID.to_string(),
        nodes: vec![
            plain(1, None, "Root", [0.0, 0.0, 0.0]),
            Node {
                extensions,
                ..plain(2, Some(1), "Player", [1.0, 0.0, 0.0])
            },
        ],
        materials: std::collections::BTreeMap::new(),
        meshes: std::collections::BTreeMap::new(),
        game_camera: None,
        sounds: Default::default(),
        particles: Default::default(),
        rigs: Default::default(),
        animations: Default::default(),
    }
}

#[test]
fn a_project_component_survives_the_document_roundtrip() {
    register_phase4();
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("current".to_string(), ron::Value::Number(42.5f64.into()));
    fields.insert("max".to_string(), ron::Value::Number(100u32.into()));
    let mut extensions = scene::values::Extensions::new();
    extensions.insert("test_phase4_health".to_string(), fields);
    let document = phase4_document(extensions);

    let text = format_document(&document).unwrap();
    let parsed = parse_document(&text).unwrap();
    assert_eq!(
        parsed.nodes[1].extensions.keys().collect::<Vec<_>>(),
        document.nodes[1].extensions.keys().collect::<Vec<_>>()
    );

    let assets = Assets::default();
    let loaded = crate::document_to_scene_with_report(&parsed, &assets).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let player = loaded
        .scene
        .find_named("Player")
        .expect("the named node spawned");
    assert_eq!(
        loaded.scene.get::<Phase4Health>(player).unwrap(),
        Some(&Phase4Health {
            current: 42.5,
            max: 100.0
        })
    );

    let written = scene_to_document_with_camera(&loaded.scene, SCENE_GUID, &assets, None).unwrap();
    let player_node = written.nodes.iter().find(|node| node.id == 2).unwrap();
    let roundtrip = player_node.extensions.get("test_phase4_health").unwrap();
    assert_eq!(
        roundtrip.get("current").and_then(read_f32),
        Some(42.5),
        "{roundtrip:?}"
    );
    assert_eq!(roundtrip.get("max").and_then(read_f32), Some(100.0));
}

#[test]
fn a_cooked_scene_matches_the_document_scene() {
    register_phase4();
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("current".to_string(), ron::Value::Number(5f64.into()));
    fields.insert("max".to_string(), ron::Value::Number(6f64.into()));
    let mut extensions = scene::values::Extensions::new();
    extensions.insert("test_phase4_health".to_string(), fields);
    let document = phase4_document(extensions);
    let assets = Assets::default();

    let direct = document_to_scene(&document, &assets).unwrap();
    let blob = cook::cook(&document, &assets, Some("phase4.scene")).unwrap();
    let cooked = CookedScene::validate(blob.as_slice())
        .unwrap()
        .instantiate()
        .unwrap();
    assert_same(&direct, &cooked);
    let direct_player = direct.find_named("Player").unwrap();
    let cooked_player = cooked.find_named("Player").unwrap();
    assert_eq!(
        direct.get::<Phase4Health>(direct_player).unwrap(),
        cooked.get::<Phase4Health>(cooked_player).unwrap()
    );
}

#[test]
fn a_cooked_blob_missing_a_field_reads_the_default() {
    register_phase4();
    let mut fields = std::collections::BTreeMap::new();
    // Only `max`: a save written before `current` existed.
    fields.insert("max".to_string(), ron::Value::Number(30u32.into()));
    let mut extensions = scene::values::Extensions::new();
    extensions.insert("test_phase4_health".to_string(), fields);
    let document = phase4_document(extensions);
    let assets = Assets::default();

    let blob = cook::cook(&document, &assets, Some("phase4.scene")).unwrap();
    let scene = CookedScene::validate(blob.as_slice())
        .unwrap()
        .instantiate()
        .unwrap();
    let player = scene.find_named("Player").expect("the node spawned");
    assert_eq!(
        scene.get::<Phase4Health>(player).unwrap(),
        Some(&Phase4Health {
            current: 0.0,
            max: 30.0
        })
    );
}

#[test]
fn an_unknown_component_keeps_its_text_and_reports_a_warning() {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("value".to_string(), ron::Value::Number(7u32.into()));
    let mut extensions = scene::values::Extensions::new();
    extensions.insert("from_another_build".to_string(), fields);
    let document = phase4_document(extensions);
    let assets = Assets::default();
    let loaded = crate::document_to_scene_with_report(&document, &assets).unwrap();
    assert_eq!(loaded.warnings.len(), 1);
    assert_eq!(loaded.warnings[0].component, "from_another_build");
    assert!(
        loaded
            .scene
            .get::<Phase4Health>(loaded.scene.find_named("Player").unwrap())
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_cooked_project_component_recooks_when_its_schema_hash_moves() {
    register_phase4();
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("current".to_string(), ron::Value::Number(9f64.into()));
    fields.insert("max".to_string(), ron::Value::Number(10f64.into()));
    let mut extensions = scene::values::Extensions::new();
    extensions.insert("test_phase4_health".to_string(), fields);
    let document = phase4_document(extensions);
    let assets = Assets::default();

    let blob = cook::cook(&document, &assets, Some("phase4.scene")).unwrap();
    let cooked = CookedScene::validate(blob.as_slice()).unwrap();
    assert_eq!(cooked.component_entries().len(), 1);
    assert_eq!(
        cooked.component_name(&cooked.component_entries()[0]),
        Some("test_phase4_health")
    );

    // A blob written by a build whose schema hash differs: the reader must not trust it.
    let mut stale = blob.as_slice().to_vec();
    let components_offset = std::mem::offset_of!(scene::cooked::Header, components);
    let components = u32::from_le_bytes(
        stale[components_offset..components_offset + 4]
            .try_into()
            .unwrap(),
    ) as usize;
    // `ComponentEntry.schema_hash` sits at byte 8 of the row.
    stale[components + 8] ^= 0xff;
    let aligned = scene::cooked::AlignedBytes::from_slice(&stale);
    let registry = phase4_registry();
    let (scene, rebuilt) = crate::instantiate_or_recook(
        aligned.as_slice(),
        &document,
        &assets,
        Some("phase4.scene"),
        &registry,
    )
    .unwrap();
    // The stale blob is replaced by a fresh cook whose record round-trips the values.
    assert!(rebuilt.is_some());
    let player = scene.find_named("Player").expect("the node spawned");
    assert_eq!(
        scene.get::<Phase4Health>(player).unwrap(),
        Some(&Phase4Health {
            current: 9.0,
            max: 10.0
        })
    );
}

#[test]
fn an_old_cooked_container_version_rebuilds_from_the_document() {
    register_phase4();
    let document = phase4_document(Default::default());
    let assets = Assets::default();
    let blob = cook::cook(&document, &assets, Some("phase4.scene")).unwrap();
    let mut old = blob.as_slice().to_vec();
    let version_offset = std::mem::offset_of!(scene::cooked::Header, version);
    old[version_offset..version_offset + 4].copy_from_slice(&6u32.to_le_bytes());
    let aligned = scene::cooked::AlignedBytes::from_slice(&old);
    let registry = phase4_registry();
    let (scene, rebuilt) = crate::instantiate_or_recook(
        aligned.as_slice(),
        &document,
        &assets,
        Some("phase4.scene"),
        &registry,
    )
    .unwrap();
    assert!(rebuilt.is_some());
    assert!(scene.find_named("Player").is_some());
    assert_eq!(scene.find_named("Root").is_some(), true);
}

fn temp_root(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("engine-asset-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write_test_png(path: &std::path::Path, width: u32, height: u32) {
    let mut bytes = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            bytes.extend_from_slice(&[
                (x * 8) as u8,
                (y * 8) as u8,
                if x < width / 2 { 0 } else { 255 },
                255,
            ]);
        }
    }
    let image = image::RgbaImage::from_raw(width, height, bytes).expect("image");
    image.save(path).expect("png");
}

#[test]
fn preview_fits_the_extent_and_writes_nothing() {
    let root = temp_root("preview");
    let source = root.join("brick.png");
    write_test_png(&source, 64, 16);
    let preview = crate::texture_preview(&source, 32).expect("preview");
    assert_eq!((preview.width, preview.height), (32, 8));
    assert_eq!(
        (preview.source_width, preview.source_height),
        (64, 16),
        "the preview keeps the source dimensions"
    );
    assert_eq!(preview.rgba.len(), (32 * 8 * 4) as usize);
    assert!(!crate::texture_import_path(&source).exists());
    assert!(!root.join("cooked").exists());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn import_settings_roundtrip_and_absent_sidecar_reads_none() {
    use crate::texture::{ImportSettings, MipFilter, TextureUsage};

    let root = temp_root("import-settings");
    let source = root.join("rock.png");
    write_test_png(&source, 4, 4);
    assert!(crate::read_import_settings(&source).unwrap().is_none());

    let settings = ImportSettings {
        guid: "44444444-4444-4444-8444-444444444444".to_string(),
        usage: TextureUsage::Normal,
        max_extent: 512,
        mip_filter: MipFilter::Box,
        ao: None,
        roughness: None,
        metallic: None,
    };
    crate::write_import_settings(&source, &settings).unwrap();
    assert_eq!(
        crate::read_import_settings(&source).unwrap(),
        Some(settings)
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fresh_thumbnail_never_cooks_or_writes() {
    use crate::texture::{ImportSettings, MipFilter, TextureUsage};

    let root = temp_root("fresh-thumb");
    let source = root.join("rock.png");
    write_test_png(&source, 8, 8);
    let settings = ImportSettings {
        guid: "55555555-5555-4555-8555-555555555555".to_string(),
        usage: TextureUsage::Color,
        max_extent: 2048,
        mip_filter: MipFilter::Box,
        ao: None,
        roughness: None,
        metallic: None,
    };
    crate::write_import_settings(&source, &settings).unwrap();
    assert!(crate::fresh_thumbnail(&source).unwrap().is_none());
    assert!(!root.join("cooked").exists());

    crate::ensure_cooked(&source).unwrap();
    let bytes = crate::fresh_thumbnail(&source)
        .unwrap()
        .expect("fresh thumb");
    assert_eq!(bytes.len(), 128 * 128 * 4);
    let _ = std::fs::remove_dir_all(&root);
}


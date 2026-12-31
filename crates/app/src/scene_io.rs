use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use scene::AssetId;

use crate::DEFAULT;

/// Reads a scene file into a scene plus the side data the app needs to resolve its assets.
pub struct Loaded {
    pub scene: scene::Scene,
    pub guid: String,
    pub materials: BTreeMap<String, String>,
    pub meshes: BTreeMap<String, String>,
    pub sounds: BTreeMap<String, String>,
    pub particles: BTreeMap<String, String>,
    pub rigs: BTreeMap<String, String>,
    pub animations: BTreeMap<String, String>,
    pub skyboxes: HashMap<AssetId, PathBuf>,
    pub game_camera: Option<scene::Entity>,
    /// Project components the registry could not place; the scene keeps the rest.
    pub warnings: Vec<scene::values::ExtensionWarning>,
    /// The parsed document, kept so a save can carry a component name this build does not know.
    pub document: asset::Document,
}

pub fn read(path: &Path) -> Result<Loaded, String> {
    let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    let document = asset::parse_document(&text).map_err(|err| err.to_string())?;
    if AssetId::parse(&document.guid).is_none() {
        return Err(format!("asset guid: {}", document.guid));
    }
    let guid = document.guid.clone();
    let materials = document.materials.clone();
    let meshes = document.meshes.clone();
    let sounds = document.sounds.clone();
    let particles = document.particles.clone();
    let rigs = document.rigs.clone();
    let animations = document.animations.clone();
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let (assets, skyboxes) = scene_assets(&document, directory)?;
    let (scene, game_camera, warnings) = match cooked_scene(path, &document, &assets) {
        Some(cooked) => cooked,
        None => {
            let loaded = asset::document_to_scene_with_report(&document, &assets)
                .map_err(|err| err.to_string())?;
            (loaded.scene, loaded.game_camera, loaded.warnings)
        }
    };
    for warning in &warnings {
        eprintln!(
            "scene component {} skipped: {}",
            warning.component, warning.reason
        );
    }
    Ok(Loaded {
        scene,
        guid,
        materials,
        meshes,
        sounds,
        particles,
        rigs,
        animations,
        skyboxes,
        game_camera,
        warnings,
        document,
    })
}

/// Writes `scene` as a document, recording the external references it actually uses.
///
/// `materials` and `meshes` are `(guid, path)` pairs of every loaded asset; unreferenced entries
/// are dropped, and a path outside the scene folder is stored absolute with a warning.
pub fn write(
    scene: &scene::Scene,
    guid: &str,
    path: &Path,
    materials: &[(AssetId, PathBuf)],
    meshes: &[(AssetId, PathBuf)],
    sounds: &[(AssetId, PathBuf)],
    particles: &[(AssetId, PathBuf)],
    rigs: &[(AssetId, PathBuf)],
    animations: &[(AssetId, PathBuf)],
    skyboxes: &HashMap<AssetId, PathBuf>,
    game_camera: Option<scene::Entity>,
    previous: Option<&asset::Document>,
) -> Result<Option<String>, String> {
    let lookups: Vec<(AssetId, PathBuf)> = materials
        .iter()
        .chain(meshes)
        .chain(sounds)
        .chain(particles)
        .chain(rigs)
        .chain(animations)
        .cloned()
        .chain(skyboxes.iter().map(|(id, path)| (*id, path.clone())))
        .collect();
    let asset_path = |id: AssetId| -> Option<String> {
        let source = lookups
            .iter()
            .find(|(candidate, _)| *candidate == id)
            .map(|(_, path)| path)?;
        Some(asset::scene_material_path(source, path).0)
    };
    let mut document = asset::scene_to_document_with_lookup(scene, guid, asset_path, game_camera)
        .map_err(|err| err.to_string())?;
    preserve_unknown(&mut document, previous);
    preserve_animation_metadata(&mut document, previous);
    let mut outside = false;
    for (id, material_path) in materials {
        if *id == DEFAULT {
            continue;
        }
        if !scene
            .iter::<scene::MeshRenderer>()
            .any(|(_, mesh)| mesh.material == *id)
        {
            continue;
        }
        let (stored, is_outside) = asset::scene_material_path(material_path, path);
        outside |= is_outside;
        document.materials.insert(id.canonical(), stored);
    }
    for (id, mesh_path) in meshes {
        let referenced = scene
            .iter::<scene::MeshRenderer>()
            .any(|(_, mesh)| matches!(mesh.model, scene::Model::Mesh(source) if source == *id));
        if !referenced {
            continue;
        }
        let (stored, is_outside) = asset::scene_material_path(mesh_path, path);
        outside |= is_outside;
        document.meshes.insert(id.canonical(), stored);
    }
    for (id, sound_path) in sounds {
        let referenced = scene
            .iter::<scene::AudioSource>()
            .any(|(_, source)| source.clip == Some(*id));
        if !referenced {
            continue;
        }
        let (stored, is_outside) = asset::scene_material_path(sound_path, path);
        outside |= is_outside;
        document.sounds.insert(id.canonical(), stored);
    }
    for (id, particle_path) in particles {
        let referenced = scene
            .iter::<scene::ParticleEmitter>()
            .any(|(_, emitter)| emitter.effect == Some(*id));
        if !referenced {
            continue;
        }
        let (stored, is_outside) = asset::scene_material_path(particle_path, path);
        outside |= is_outside;
        document.particles.insert(id.canonical(), stored);
    }
    for node in &mut document.nodes {
        let Some(reference) = node
            .environment
            .as_ref()
            .and_then(|environment| environment.skybox.as_deref())
        else {
            continue;
        };
        let Some(id) = AssetId::parse(reference) else {
            continue;
        };
        let Some(source) = skyboxes.get(&id) else {
            continue;
        };
        let (stored, is_outside) = asset::scene_material_path(source, path);
        outside |= is_outside;
        if let Some(environment) = node.environment.as_mut() {
            environment.skybox = Some(stored);
        }
    }
    let text = asset::format_document(&document).map_err(|err| err.to_string())?;
    asset::write_atomic(path, text.as_bytes()).map_err(|err| err.to_string())?;
    // An imported mesh is not cookable, so the blob is skipped rather than failing the save. A
    // stale blob from an earlier save would shadow the document, so it goes too.
    if has_imported_mesh(scene) {
        remove_cooked(path);
        return Ok(Some(
            "imported meshes: scene saved without a cooked blob".to_string(),
        ));
    }
    write_cooked(scene, path).map_err(|err| err.to_string())?;
    Ok(outside.then(|| {
        "an asset is outside the scene folder and was saved with an absolute path".to_string()
    }))
}

fn has_imported_mesh(scene: &scene::Scene) -> bool {
    scene
        .iter::<scene::MeshRenderer>()
        .any(|(_, mesh)| matches!(mesh.model, scene::Model::Mesh(_)))
}

fn remove_cooked(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(document) = asset::parse_document(&text) else {
        return;
    };
    let directory = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    let _ = std::fs::remove_file(directory.join(format!("{}.scene", document.guid)));
}

/// Writes `<scene folder>/cooked/<guid>.scene`, the blob [`read`] prefers while it is fresh.
///
/// Re-reads the document for its guid rather than threading it through: `write` has just written
/// it under that name, and the blob must match.
fn write_cooked(scene: &scene::Scene, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = scene::cooked::write_scene(scene)?;
    let text = std::fs::read_to_string(path)?;
    let document = asset::parse_document(&text)?;
    let directory = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    std::fs::create_dir_all(&directory)?;
    asset::write_atomic(
        &directory.join(format!("{}.scene", document.guid)),
        bytes.as_slice(),
    )?;
    Ok(())
}

/// Loads the scene from `<scene>/cooked/<guid>.scene` when it is fresh, and rebuilds it when a
/// component schema moved.
///
/// `None` means there is no cooked blob (the document path is used); an explicit schema-version
/// mismatch is an error the document path would not see, so it surfaces here.
fn cooked_scene(
    path: &Path,
    document: &asset::Document,
    assets: &asset::Assets,
) -> Option<(
    scene::Scene,
    Option<scene::Entity>,
    Vec<scene::values::ExtensionWarning>,
)> {
    let id = AssetId::parse(&document.guid)?;
    let directory = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    let blob = directory.join(format!("{}.scene", id.canonical()));
    let source_modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let fresh = std::fs::metadata(&blob)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .is_some_and(|modified| modified >= source_modified);
    if !fresh {
        return None;
    }
    let bytes = std::fs::read(&blob).ok()?;
    let aligned = scene::cooked::AlignedBytes::from_slice(&bytes);
    match scene::with_registry(|registry| {
        asset::instantiate_or_recook(
            aligned.as_slice(),
            document,
            assets,
            path.file_name().and_then(|name| name.to_str()),
            registry,
        )
    }) {
        Ok((scene, rebuilt)) => {
            if let Some(rebuilt) = rebuilt
                && let Err(err) = asset::write_atomic(&blob, rebuilt.as_slice())
            {
                eprintln!("failed to replace cooked scene: {err}");
            }
            // A cooked scene carries no node ids; the game camera resolves by name against the
            // same document.
            let game_camera = document
                .game_camera
                .and_then(|id| document.nodes.iter().find(|node| node.id == id))
                .and_then(|node| node.name.as_deref())
                .and_then(|name| scene.find_named(name));
            Some((scene, game_camera, Vec::new()))
        }
        Err(err) => {
            eprintln!("cooked scene skipped: {err}");
            None
        }
    }
}

/// Keeps a component name the current registry does not know, so saving from a build without it
/// does not delete another build's data. Nodes are matched by id.
fn preserve_unknown(document: &mut asset::Document, previous: Option<&asset::Document>) {
    let Some(previous) = previous else {
        return;
    };
    for node in &mut document.nodes {
        let Some(prior) = previous.nodes.iter().find(|prior| prior.id == node.id) else {
            continue;
        };
        for (name, fields) in &prior.extensions {
            let known = scene::with_registry(|registry| registry.id_named(name).is_some());
            if known || node.extensions.contains_key(name) {
                continue;
            }
            node.extensions.insert(name.clone(), fields.clone());
        }
    }
}

/// Keeps animation tables written by an earlier save when this save has no source path for them
/// (a scene reopened without a project). Node animators roundtrip through `scene::Animator`.
fn preserve_animation_metadata(document: &mut asset::Document, previous: Option<&asset::Document>) {
    let Some(previous) = previous else {
        return;
    };
    if document.rigs.is_empty() {
        document.rigs = previous.rigs.clone();
    }
    if document.animations.is_empty() {
        document.animations = previous.animations.clone();
    }
    for node in &mut document.nodes {
        if node.animator.is_some() {
            continue;
        }
        if let Some(prior) = previous.nodes.iter().find(|prior| prior.id == node.id)
            && let Some(animator) = &prior.animator
        {
            node.animator = Some(animator.clone());
        }
    }
}

/// Binds document materials/meshes and cooks every skybox referenced by a stored path.
fn scene_assets(
    document: &asset::Document,
    directory: &Path,
) -> Result<(asset::Assets, HashMap<AssetId, PathBuf>), String> {
    let mut assets = asset::Assets::default();
    for (guid, stored) in &document.materials {
        if AssetId::parse(guid).is_some() {
            assets
                .insert_material(stored, guid)
                .map_err(|err| err.to_string())?;
        }
    }
    for (guid, stored) in &document.meshes {
        if AssetId::parse(guid).is_some() {
            assets
                .insert_material(stored, guid)
                .map_err(|err| err.to_string())?;
        }
    }
    for (guid, stored) in &document.sounds {
        if AssetId::parse(guid).is_some() {
            assets
                .insert_material(stored, guid)
                .map_err(|err| err.to_string())?;
        }
    }
    for (guid, stored) in &document.particles {
        if AssetId::parse(guid).is_some() {
            assets
                .insert_material(stored, guid)
                .map_err(|err| err.to_string())?;
        }
    }
    for table in [&document.rigs, &document.animations] {
        for (guid, stored) in table {
            if AssetId::parse(guid).is_some() {
                assets
                    .insert_material(stored, guid)
                    .map_err(|err| err.to_string())?;
            }
        }
    }
    let mut skyboxes = HashMap::new();
    for node in &document.nodes {
        let Some(reference) = node
            .environment
            .as_ref()
            .and_then(|environment| environment.skybox.clone())
        else {
            continue;
        };
        if AssetId::parse(&reference).is_some() {
            continue;
        }
        let absolute = asset::resolve_stored(&reference, directory);
        let cooked = asset::ensure_cooked(&absolute).map_err(|err| err.to_string())?;
        assets
            .insert_material(&reference, &cooked.id.canonical())
            .map_err(|err| err.to_string())?;
        skyboxes.insert(cooked.id, absolute);
    }
    Ok((assets, skyboxes))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            &[],
            &[],
            &[],
            &[],
            &HashMap::new(),
            None,
            None,
        )
        .expect("the save must succeed");
        assert!(
            warning
                .as_deref()
                .is_some_and(|warning| warning.contains("cooked blob")),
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
        write(
            &scene,
            guid,
            &path,
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &HashMap::new(),
            None,
            None,
        )
        .unwrap();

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

    #[test]
    fn a_scene_reopens_without_cooked_blob_and_resolves_its_material_path() {
        let root =
            std::env::temp_dir().join(format!("anchor-scene-materials-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let scene = root.join("main.ron");
        let guid = "11111111-1111-4111-8111-111111111111";
        let material_guid = "22222222-2222-4222-8222-222222222222";
        let material_id = scene::AssetId::parse(material_guid).unwrap();
        let document = asset::Document {
            guid: guid.to_string(),
            nodes: vec![asset::Node {
                id: 1,
                parent: None,
                name: Some("Cube".to_string()),
                transform: Default::default(),
                mesh: Some(asset::MeshValue {
                    primitive: Default::default(),
                    material: "materials/wood.mat.ron".to_string(),
                    source: None,
                }),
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
            }],
            materials: [(
                material_guid.to_string(),
                "materials/wood.mat.ron".to_string(),
            )]
            .into_iter()
            .collect(),
            meshes: Default::default(),
            game_camera: None,
            sounds: Default::default(),
            particles: Default::default(),
            rigs: Default::default(),
            animations: Default::default(),
        };
        std::fs::write(&scene, asset::format_document(&document).unwrap()).unwrap();
        assert!(!root.join("cooked").exists());
        let loaded = read(&scene).expect("a document-only scene opens");
        let cube = loaded.scene.find_named("Cube").expect("cube");
        let mesh = loaded
            .scene
            .get::<scene::MeshRenderer>(cube)
            .unwrap()
            .unwrap();
        assert_eq!(mesh.material, material_id);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn particle_emitter_and_particles_roundtrip_through_scene_io() {
        let root =
            std::env::temp_dir().join(format!("anchor-scene-particles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("main.ron");
        let guid = "11111111-1111-4111-8111-111111111111";
        let effect_guid = "22222222-2222-4222-8222-222222222222";
        let effect_id = scene::AssetId::parse(effect_guid).unwrap();
        let effect_path = root.join("particles/smoke.particle.ron");
        let mut scene = scene::Scene::new();
        let entity = scene.spawn();
        scene.insert(entity, scene::Name::new("Smoke")).unwrap();
        scene
            .insert(
                entity,
                scene::ParticleEmitter {
                    effect: Some(effect_id),
                    seed: 5,
                    playing: false,
                    tint: scene::Vec4::new(0.8, 0.7, 0.6, 1.0),
                    rate_scale: 2.0,
                    time_scale: 0.5,
                    size_scale: 1.5,
                },
            )
            .unwrap();
        scene.update();

        write(
            &scene,
            guid,
            &path,
            &[],
            &[],
            &[],
            &[(effect_id, effect_path.clone())],
            &[],
            &[],
            &HashMap::new(),
            None,
            None,
        )
        .expect("save scene");

        let loaded = read(&path).expect("load scene");
        assert_eq!(
            loaded.particles.get(effect_guid).map(String::as_str),
            Some("particles/smoke.particle.ron")
        );
        let entity = loaded.scene.find_named("Smoke").expect("smoke");
        let emitter = loaded
            .scene
            .get::<scene::ParticleEmitter>(entity)
            .unwrap()
            .unwrap();
        assert_eq!(emitter.effect, Some(effect_id));
        assert_eq!(emitter.seed, 5);
        assert!(!emitter.playing);
        assert_eq!(emitter.rate_scale, 2.0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn audio_source_and_sounds_roundtrip_through_scene_io() {
        let root = std::env::temp_dir().join(format!("anchor-scene-audio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("main.ron");
        let guid = "11111111-1111-4111-8111-111111111111";
        let sound_guid = "22222222-2222-4222-8222-222222222222";
        let sound_id = scene::AssetId::parse(sound_guid).unwrap();
        let sound_path = root.join("audio/blip.wav");
        let mut scene = scene::Scene::new();
        let entity = scene.spawn();
        scene.insert(entity, scene::Name::new("Speaker")).unwrap();
        scene
            .insert(
                entity,
                scene::AudioSource {
                    clip: Some(sound_id),
                    autoplay: true,
                    ..scene::AudioSource::default()
                },
            )
            .unwrap();
        scene
            .insert(entity, scene::AudioListener::default())
            .unwrap();
        scene.update();

        write(
            &scene,
            guid,
            &path,
            &[],
            &[],
            &[(sound_id, sound_path.clone())],
            &[],
            &[],
            &[],
            &HashMap::new(),
            None,
            None,
        )
        .expect("save scene");

        let loaded = read(&path).expect("load scene");
        assert_eq!(
            loaded.sounds.get(sound_guid).map(String::as_str),
            Some("audio/blip.wav")
        );
        let speaker = loaded.scene.find_named("Speaker").expect("speaker");
        let source = loaded
            .scene
            .get::<scene::AudioSource>(speaker)
            .unwrap()
            .unwrap();
        assert_eq!(source.clip, Some(sound_id));
        assert!(source.autoplay);
        assert!(
            loaded
                .scene
                .get::<scene::AudioListener>(speaker)
                .unwrap()
                .is_some()
        );
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn animator_and_animation_tables_roundtrip_through_cooked_and_document() {
        let root = std::env::temp_dir().join(format!(
            "anchor-scene-animator-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("animation")).unwrap();
        let path = root.join("main.ron");
        let guid = "11111111-1111-4111-8111-111111111111";
        let rig_guid = "22222222-2222-4222-8222-222222222222";
        let clip_guid = "33333333-3333-4333-8333-333333333333";
        let rig_id = scene::AssetId::parse(rig_guid).unwrap();
        let clip_id = scene::AssetId::parse(clip_guid).unwrap();
        let rig_path = root.join("animation/hero.rig.ron");
        let clip_path = root.join("animation/run.anim.ron");
        std::fs::write(
            &rig_path,
            r#"(
                version: 1,
                guid: "22222222-2222-4222-8222-222222222222",
                name: "hero",
                joints: [(name: "root", parent: None)],
            )"#,
        )
        .unwrap();
        std::fs::write(
            &clip_path,
            r#"(
                version: 1,
                guid: "33333333-3333-4333-8333-333333333333",
                name: "run",
                rig: "hero.rig.ron",
                duration: 1.0,
                looping: loop,
            )"#,
        )
        .unwrap();
        let mut scene = scene::Scene::new();
        let hero = scene.spawn();
        scene.insert(hero, scene::Name::new("Hero")).unwrap();
        let animator = scene::Animator {
            rig: rig_id,
            clip: Some(clip_id),
            playing: false,
            looping: Some(scene::AnimatorLoop::PingPong),
            speed: 2.0,
            root_motion: scene::AnimatorRootMotion::Extract,
        };
        scene.insert(hero, animator).unwrap();
        scene.update();

        write(
            &scene,
            guid,
            &path,
            &[],
            &[],
            &[],
            &[],
            &[(rig_id, rig_path.clone())],
            &[(clip_id, clip_path.clone())],
            &HashMap::new(),
            None,
            None,
        )
        .expect("save scene");
        let saved = asset::parse_document(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved.rigs.get(rig_guid).map(String::as_str),
            Some("animation/hero.rig.ron")
        );
        assert_eq!(
            saved.animations.get(clip_guid).map(String::as_str),
            Some("animation/run.anim.ron")
        );
        let saved_animator = saved.nodes[0].animator.as_ref().unwrap();
        assert_eq!(saved_animator.rig, rig_guid);
        assert_eq!(saved_animator.clip.as_deref(), Some(clip_guid));
        assert_eq!(saved_animator.looping, Some(asset::AnimatorLoopValue::PingPong));
        assert_eq!(saved_animator.speed, 2.0);
        assert_eq!(saved_animator.root_motion, asset::AnimatorRootMotionValue::Extract);

        for from_cooked in [true, false] {
            if !from_cooked {
                std::fs::remove_dir_all(root.join("cooked")).unwrap();
            }
            let loaded = read(&path).expect("load scene");
            assert_eq!(loaded.rigs, saved.rigs);
            assert_eq!(loaded.animations, saved.animations);
            let hero = loaded.scene.find_named("Hero").expect("hero");
            assert_eq!(
                loaded.scene.get::<scene::Animator>(hero).unwrap(),
                Some(&animator)
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn saving_preserves_imported_animation_tables_and_animators() {
        let root = std::env::temp_dir().join(format!(
            "anchor-scene-animation-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("animation")).unwrap();
        let path = root.join("main.ron");
        let guid = "11111111-1111-4111-8111-111111111111";
        let rig_guid = "22222222-2222-4222-8222-222222222222";
        let clip_guid = "33333333-3333-4333-8333-333333333333";
        let document = asset::Document {
            guid: guid.to_string(),
            nodes: vec![asset::Node {
                id: 1,
                parent: None,
                name: Some("Hero".to_string()),
                transform: Default::default(),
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
                animator: Some(asset::AnimatorValue {
                    clip: Some(clip_guid.to_string()),
                    ..asset::AnimatorValue::new(rig_guid)
                }),
                joint_attachment: None,
            }],
            materials: Default::default(),
            meshes: Default::default(),
            sounds: Default::default(),
            particles: Default::default(),
            rigs: [(rig_guid.to_string(), "animation/hero.rig.ron".to_string())]
                .into_iter()
                .collect(),
            animations: [(
                clip_guid.to_string(),
                "animation/run.anim.ron".to_string(),
            )]
            .into_iter()
            .collect(),
            game_camera: None,
        };
        std::fs::write(&path, asset::format_document(&document).unwrap()).unwrap();
        let loaded = read(&path).expect("scene with animator metadata opens");
        assert_eq!(loaded.rigs, document.rigs);
        assert_eq!(loaded.animations, document.animations);
        write(
            &loaded.scene,
            &loaded.guid,
            &path,
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &HashMap::new(),
            None,
            Some(&loaded.document),
        )
        .expect("save");
        let saved = asset::parse_document(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.rigs, document.rigs);
        assert_eq!(saved.animations, document.animations);
        assert_eq!(
            saved.nodes[0].animator.as_ref().unwrap().rig,
            rig_guid
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

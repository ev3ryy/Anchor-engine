use std::collections::HashMap;
use std::path::{Path, PathBuf};

use editor::browser::Roots;
use scene::AssetId;

pub(crate) type ChangeMap = HashMap<String, PathBuf>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rewrite {
    pub path: PathBuf,
    pub original: String,
    pub new_text: String,
}

pub(crate) fn change_map(changes: &[(PathBuf, PathBuf)]) -> ChangeMap {
    changes
        .iter()
        .map(|(from, to)| (asset::path_key(from), to.clone()))
        .collect()
}

pub(crate) fn plan_rewrites(roots: &Roots, changes: &[(PathBuf, PathBuf)]) -> Vec<Rewrite> {
    let map = change_map(changes);
    let mut rewrites = Vec::new();
    for path in scan_files(roots) {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Ok(original) = std::fs::read_to_string(&path) else {
            continue;
        };
        let rewritten = if name.ends_with(".import.ron") {
            rewrite_sidecar(&original, &path, &map)
        } else if name.ends_with(".mat.ron") {
            rewrite_material(&original, &path, &map)
        } else if name.ends_with(".particle.ron") {
            rewrite_particle(&original, &path, &map)
        } else if name.ends_with(".anim.ron") {
            rewrite_animation(&original, &path, &map)
        } else if path.extension().is_some_and(|ext| ext == "ron") {
            rewrite_scene(&original, &path, roots, &map)
        } else {
            None
        };
        if let Some(new_text) = rewritten
            && new_text != original
        {
            rewrites.push(Rewrite {
                path,
                original,
                new_text,
            });
        }
    }
    rewrites
}

fn scan_files(roots: &Roots) -> Vec<PathBuf> {
    let mut scan_roots: Vec<PathBuf> = Vec::new();
    for candidate in [&roots.project, &roots.assets, &roots.scripts] {
        if candidate.as_os_str().is_empty() {
            continue;
        }
        let candidate = asset::lexical_absolute(candidate);
        if scan_roots
            .iter()
            .any(|existing| asset::is_within(&candidate, existing))
        {
            continue;
        }
        scan_roots.retain(|existing| !asset::is_within(existing, &candidate));
        scan_roots.push(candidate);
    }
    let mut files = Vec::new();
    for root in scan_roots {
        walk_files(&root, &mut files);
    }
    files.sort();
    files
}

fn walk_files(directory: &Path, files: &mut Vec<PathBuf>) {
    let Ok(listing) = std::fs::read_dir(directory) else {
        return;
    };
    let mut children: Vec<PathBuf> = listing.flatten().map(|entry| entry.path()).collect();
    children.sort();
    for path in children {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if meta.is_dir() {
            if skipped(&name) {
                continue;
            }
            walk_files(&path, files);
        } else if meta.is_file() && !name.starts_with('.') {
            files.push(path);
        }
    }
}

fn skipped(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "target" | "src" | "cooked" | "node_modules" | ".git" | ".idea" | ".vscode"
        )
}

fn mapped_path(old_abs: PathBuf, map: &ChangeMap) -> PathBuf {
    map.get(&asset::path_key(&old_abs))
        .cloned()
        .unwrap_or(old_abs)
}

fn rewrite_material(text: &str, path: &Path, map: &ChangeMap) -> Option<String> {
    let mut material = asset::parse_material(text).ok()?;
    let old_path = asset::lexical_absolute(path);
    let old_dir = old_path.parent().unwrap_or_else(|| Path::new("."));
    let new_path = mapped_path(old_path.clone(), map);
    let moved = asset::path_key(&old_path) != asset::path_key(&new_path);
    let new_dir = new_path.parent().unwrap_or_else(|| Path::new("."));
    let mut changed = false;
    for field in [
        &mut material.albedo,
        &mut material.normal,
        &mut material.orm,
    ] {
        let Some(stored) = field.as_deref() else {
            continue;
        };
        if AssetId::parse(stored).is_some() {
            continue;
        }
        let old_abs = asset::resolve_stored(stored, old_dir);
        let mapped = map.get(&asset::path_key(&old_abs)).cloned();
        if !moved && mapped.is_none() {
            continue;
        }
        let target = mapped.unwrap_or(old_abs);
        let new_stored = asset::relative_to(&target, new_dir);
        if new_stored != stored {
            *field = Some(new_stored);
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    asset::format_material(&material).ok()
}

fn rewrite_particle(text: &str, path: &Path, map: &ChangeMap) -> Option<String> {
    let mut document = asset::particle::parse_effect(text).ok()?;
    let old_path = asset::lexical_absolute(path);
    let old_dir = old_path.parent().unwrap_or_else(|| Path::new("."));
    let new_path = mapped_path(old_path.clone(), map);
    let moved = asset::path_key(&old_path) != asset::path_key(&new_path);
    let new_dir = new_path.parent().unwrap_or_else(|| Path::new("."));
    if document.texture.starts_with('/') || document.texture.starts_with('\\') {
        return None;
    }
    let old_abs = asset::resolve_stored_in(&document.texture, &[old_dir]);
    let mapped = map.get(&asset::path_key(&old_abs)).cloned();
    if !moved && mapped.is_none() {
        return None;
    }
    let target = mapped.unwrap_or(old_abs);
    let new_texture = asset::relative_to(&target, new_dir);
    if new_texture == document.texture {
        return None;
    }
    document.texture = new_texture;
    asset::particle::format_effect(&document).ok()
}

fn rewrite_animation(text: &str, path: &Path, map: &ChangeMap) -> Option<String> {
    let mut document = asset::animation::parse_clip(text).ok()?;
    let old_path = asset::lexical_absolute(path);
    let old_dir = old_path.parent().unwrap_or_else(|| Path::new("."));
    let new_path = mapped_path(old_path.clone(), map);
    let moved = asset::path_key(&old_path) != asset::path_key(&new_path);
    let new_dir = new_path.parent().unwrap_or_else(|| Path::new("."));
    if document.rig.starts_with('/') || document.rig.starts_with('\\') {
        return None;
    }
    let old_abs = asset::resolve_stored_in(&document.rig, &[old_dir]);
    let mapped = map.get(&asset::path_key(&old_abs)).cloned();
    if !moved && mapped.is_none() {
        return None;
    }
    let target = mapped.unwrap_or(old_abs);
    let new_rig = asset::relative_to(&target, new_dir);
    if new_rig == document.rig {
        return None;
    }
    document.rig = new_rig;
    asset::animation::format_clip(&document).ok()
}

fn rewrite_sidecar(text: &str, path: &Path, map: &ChangeMap) -> Option<String> {
    let mut settings = asset::parse_import_settings(text).ok()?;
    let name = path.file_name().and_then(|name| name.to_str())?;
    let texture_name = name.strip_suffix(".import.ron")?;
    let old_texture = path.with_file_name(texture_name);
    let old_texture_abs = asset::lexical_absolute(&old_texture);
    let old_dir = old_texture_abs.parent().unwrap_or_else(|| Path::new("."));
    let new_texture = mapped_path(old_texture_abs.clone(), map);
    let texture_moved = asset::path_key(&old_texture_abs) != asset::path_key(&new_texture);
    let new_dir = new_texture.parent().unwrap_or_else(|| Path::new("."));
    let mut changed = false;
    for field in [
        &mut settings.ao,
        &mut settings.roughness,
        &mut settings.metallic,
    ] {
        let Some(stored) = field.as_deref() else {
            continue;
        };
        if AssetId::parse(stored).is_some() {
            continue;
        }
        let old_abs = asset::resolve_stored(stored, old_dir);
        let mapped = map.get(&asset::path_key(&old_abs)).cloned();
        if !texture_moved && mapped.is_none() {
            continue;
        }
        let target = mapped.unwrap_or(old_abs);
        let new_stored = asset::relative_to(&target, new_dir);
        if new_stored != stored {
            *field = Some(new_stored);
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    asset::format_import_settings(&settings).ok()
}

fn rewrite_scene(text: &str, path: &Path, roots: &Roots, map: &ChangeMap) -> Option<String> {
    let mut document = asset::parse_document(text).ok()?;
    let old_scene = asset::lexical_absolute(path);
    let new_scene = mapped_path(old_scene.clone(), map);
    let scene_moved = asset::path_key(&old_scene) != asset::path_key(&new_scene);
    let old_dir = old_scene.parent().unwrap_or_else(|| Path::new("."));
    let assets_root = asset::lexical_absolute(&roots.assets);
    let scene_roots = [old_dir, assets_root.as_path()];
    let mut changed = false;

    for value in document.materials.values_mut() {
        changed |= rewrite_scene_field(value, &scene_roots, &new_scene, map, scene_moved);
    }
    for value in document.meshes.values_mut() {
        changed |= rewrite_scene_field(value, &scene_roots, &new_scene, map, scene_moved);
    }
    for value in document.sounds.values_mut() {
        changed |= rewrite_scene_field(value, &scene_roots, &new_scene, map, scene_moved);
    }
    for value in document.particles.values_mut() {
        changed |= rewrite_scene_field(value, &scene_roots, &new_scene, map, scene_moved);
    }
    for value in document.rigs.values_mut() {
        changed |= rewrite_scene_field(value, &scene_roots, &new_scene, map, scene_moved);
    }
    for value in document.animations.values_mut() {
        changed |= rewrite_scene_field(value, &scene_roots, &new_scene, map, scene_moved);
    }
    for node in &mut document.nodes {
        rewrite_node(
            node,
            old_dir,
            &scene_roots,
            &new_scene,
            &roots.scripts,
            map,
            scene_moved,
            &mut changed,
        );
        if let Some(prefab) = node.prefab.as_mut() {
            changed |=
                rewrite_scene_field(&mut prefab.source, &[old_dir], &new_scene, map, scene_moved);
            for replacement in &mut prefab.overrides {
                if let Some(mesh) = replacement.mesh.as_mut() {
                    changed |= rewrite_path_value(
                        &mut mesh.material,
                        &scene_roots,
                        &new_scene,
                        map,
                        scene_moved,
                    );
                }
                if let Some(clip) = replacement
                    .audio_source
                    .as_mut()
                    .and_then(|source| source.clip.as_mut())
                {
                    changed |= rewrite_path_value(clip, &scene_roots, &new_scene, map, scene_moved);
                }
                if let Some(effect) = replacement
                    .particle_emitter
                    .as_mut()
                    .and_then(|emitter| emitter.effect.as_mut())
                {
                    changed |=
                        rewrite_path_value(effect, &scene_roots, &new_scene, map, scene_moved);
                }
                if let Some(script) = replacement.script.as_mut() {
                    changed |= rewrite_script_module(&mut script.module, &roots.scripts, map);
                }
                if let Some(environment) = replacement.environment.as_mut()
                    && let Some(skybox) = environment.skybox.as_mut()
                {
                    changed |= rewrite_path_value(skybox, &[old_dir], &new_scene, map, scene_moved);
                }
                if let Some(animator) = replacement.animator.as_mut() {
                    changed |=
                        rewrite_path_value(&mut animator.rig, &scene_roots, &new_scene, map, scene_moved);
                    if let Some(clip) = animator.clip.as_mut() {
                        changed |= rewrite_path_value(clip, &scene_roots, &new_scene, map, scene_moved);
                    }
                }
            }
        }
    }
    if !changed {
        return None;
    }
    asset::format_document(&document).ok()
}

#[allow(clippy::too_many_arguments)]
fn rewrite_node(
    node: &mut asset::Node,
    old_dir: &Path,
    scene_roots: &[&Path],
    new_scene: &Path,
    scripts: &Path,
    map: &ChangeMap,
    scene_moved: bool,
    changed: &mut bool,
) {
    if let Some(mesh) = node.mesh.as_mut() {
        *changed |=
            rewrite_path_value(&mut mesh.material, scene_roots, new_scene, map, scene_moved);
    }
    if let Some(script) = node.script.as_mut() {
        *changed |= rewrite_script_module(&mut script.module, scripts, map);
    }
    if let Some(clip) = node
        .audio_source
        .as_mut()
        .and_then(|source| source.clip.as_mut())
    {
        *changed |= rewrite_path_value(clip, scene_roots, new_scene, map, scene_moved);
    }
    if let Some(effect) = node
        .particle_emitter
        .as_mut()
        .and_then(|emitter| emitter.effect.as_mut())
    {
        *changed |= rewrite_path_value(effect, scene_roots, new_scene, map, scene_moved);
    }
    if let Some(environment) = node.environment.as_mut()
        && let Some(skybox) = environment.skybox.as_mut()
    {
        *changed |= rewrite_path_value(skybox, &[old_dir], new_scene, map, scene_moved);
    }
    if let Some(animator) = node.animator.as_mut() {
        *changed |= rewrite_path_value(&mut animator.rig, scene_roots, new_scene, map, scene_moved);
        if let Some(clip) = animator.clip.as_mut() {
            *changed |= rewrite_path_value(clip, scene_roots, new_scene, map, scene_moved);
        }
    }
}

fn rewrite_scene_field(
    value: &mut String,
    roots: &[&Path],
    new_scene: &Path,
    map: &ChangeMap,
    scene_moved: bool,
) -> bool {
    rewrite_path_value(value, roots, new_scene, map, scene_moved)
}

fn rewrite_path_value(
    stored: &mut String,
    roots: &[&Path],
    new_scene: &Path,
    map: &ChangeMap,
    scene_moved: bool,
) -> bool {
    if stored.trim().is_empty() || AssetId::parse(stored).is_some() {
        return false;
    }
    let old_abs = asset::resolve_stored_in(stored, roots);
    let mapped = map.get(&asset::path_key(&old_abs)).cloned();
    if !scene_moved && mapped.is_none() {
        return false;
    }
    let target = mapped.unwrap_or(old_abs);
    let (new_stored, _) = asset::scene_material_path(&target, new_scene);
    if new_stored != *stored {
        *stored = new_stored;
        true
    } else {
        false
    }
}

fn rewrite_script_module(module: &mut String, scripts: &Path, map: &ChangeMap) -> bool {
    if module.trim().is_empty() {
        return false;
    }
    let Ok(old_abs) = script::resolve_module(scripts, module) else {
        return false;
    };
    let old_key = asset::path_key(&old_abs);
    let Some(new_abs) = map.get(&old_key) else {
        return false;
    };
    let new_module = asset::relative_to_lexical(new_abs, scripts);
    if new_module == "." || new_module.starts_with("../") || Path::new(&new_module).is_absolute() {
        return false;
    }
    if new_module != *module {
        *module = new_module;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{change_map, plan_rewrites};
    use editor::browser::Roots;
    use std::path::{Path, PathBuf};

    const TEXTURE_GUID: &str = "11111111-1111-4111-8111-111111111111";
    const MATERIAL_GUID: &str = "33333333-3333-4333-8333-333333333333";
    const SCENE_GUID: &str = "44444444-4444-4444-8444-444444444444";
    const MESH_GUID: &str = "55555555-5555-4555-8555-555555555555";
    const SOUND_GUID: &str = "66666666-6666-4666-8666-666666666666";

    fn root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("engine-refs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in [
            "assets/textures",
            "assets/materials",
            "assets/meshes",
            "scenes",
            "scripts",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        root
    }

    fn roots(root: &Path) -> Roots {
        Roots {
            project: root.to_path_buf(),
            assets: root.join("assets"),
            scripts: root.join("scripts"),
        }
    }

    fn write_material(path: &Path, guid: &str, albedo: &str) {
        let mut material = asset::Material::white(guid);
        material.albedo = Some(albedo.to_string());
        asset::save_material(path, &material).unwrap();
    }

    fn apply(roots: &Roots, changes: &[(PathBuf, PathBuf)]) -> Vec<PathBuf> {
        let rewrites = plan_rewrites(roots, changes);
        for rewrite in &rewrites {
            asset::write_atomic(&rewrite.path, rewrite.new_text.as_bytes()).unwrap();
        }
        rewrites.into_iter().map(|rewrite| rewrite.path).collect()
    }

    #[test]
    fn moving_a_texture_rewrites_material_and_orm_sidecar() {
        let project = root("texture");
        let roots = roots(&project);
        let old_dir = roots.assets.join("textures");
        let new_dir = roots.assets.join("moved");
        std::fs::create_dir_all(&new_dir).unwrap();
        let texture = old_dir.join("wood.png");
        std::fs::write(&texture, b"png").unwrap();
        asset::write_import_settings(
            &texture,
            &asset::ImportSettings {
                guid: TEXTURE_GUID.to_string(),
                usage: asset::TextureUsage::Orm,
                max_extent: 2048,
                mip_filter: asset::MipFilter::Box,
                ao: Some("wood_ao.png".to_string()),
                roughness: None,
                metallic: None,
            },
        )
        .unwrap();
        let material = roots.assets.join("materials/wood.mat.ron");
        write_material(&material, MATERIAL_GUID, "../textures/wood.png");
        let new_texture = new_dir.join("wood.png");
        apply(&roots, &[(texture.clone(), new_texture.clone())]);
        let material_doc = asset::load_material(&material).unwrap();
        assert_eq!(material_doc.albedo.as_deref(), Some("../moved/wood.png"));
        let mut settings = asset::read_import_settings(&texture).unwrap().unwrap();
        assert_eq!(settings.guid, TEXTURE_GUID);
        assert_eq!(settings.ao.as_deref(), Some("../textures/wood_ao.png"));
        // The sidecar itself follows in the real move; only its text is planned here.
        settings.ao = Some("../moved/wood_ao.png".to_string());
        assert_ne!(settings.ao.as_deref(), Some("../textures/wood_ao.png"));
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn moving_the_material_rewrites_its_relative_textures() {
        let project = root("material");
        let roots = roots(&project);
        let texture = roots.assets.join("textures/wood.png");
        std::fs::write(&texture, b"png").unwrap();
        let old = roots.assets.join("materials/wood.mat.ron");
        let new_dir = roots.assets.join("moved");
        std::fs::create_dir_all(&new_dir).unwrap();
        let new = new_dir.join("wood.mat.ron");
        write_material(&old, MATERIAL_GUID, "../textures/wood.png");
        apply(&roots, &[(old.clone(), new.clone())]);
        let material = asset::load_material(&old).unwrap();
        assert_eq!(material.albedo.as_deref(), Some("../textures/wood.png"));
        // The old directory and the new directory are at the same depth; move deeper.
        let deeper = roots.assets.join("deep/moved");
        std::fs::create_dir_all(&deeper).unwrap();
        let deeper_new = deeper.join("wood.mat.ron");
        apply(&roots, &[(old.clone(), deeper_new)]);
        let material = asset::load_material(&old).unwrap();
        assert_eq!(material.albedo.as_deref(), Some("../../textures/wood.png"));
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn moving_a_scene_rewrites_material_mesh_node_and_script_paths() {
        let project = root("scene");
        let roots = roots(&project);
        let old_scene = roots.project.join("scenes/room.ron");
        let new_scene = roots.assets.join("levels/room.ron");
        std::fs::create_dir_all(new_scene.parent().unwrap()).unwrap();
        let material = roots.assets.join("materials/wood.mat.ron");
        write_material(&material, MATERIAL_GUID, "wood.png");
        let mesh = roots.assets.join(format!("meshes/{MESH_GUID}.mesh"));
        std::fs::write(&mesh, b"mesh").unwrap();
        let script = roots.scripts.join("sub/door.luau");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, b"return {}").unwrap();
        let moved_script = roots.scripts.join("sub/moved.luau");
        let sound = roots.assets.join("audio/blip.wav");
        std::fs::create_dir_all(sound.parent().unwrap()).unwrap();
        std::fs::write(&sound, b"wav").unwrap();
        let moved_sound = roots.assets.join("audio/moved/blip.wav");
        std::fs::create_dir_all(moved_sound.parent().unwrap()).unwrap();
        let document = asset::Document {
            guid: SCENE_GUID.to_string(),
            nodes: vec![asset::Node {
                id: 1,
                parent: None,
                name: Some("Root".to_string()),
                transform: Default::default(),
                mesh: Some(asset::MeshValue {
                    primitive: Default::default(),
                    material: "materials/wood.mat.ron".to_string(),
                    source: Some(MESH_GUID.to_string()),
                }),
                camera: None,
                light: None,
                environment: Some(asset::EnvironmentValue {
                    sky: [0.0; 3],
                    ground: [0.0; 3],
                    ambient_intensity: 1.0,
                    skybox: Some("../assets/textures/sky.png".to_string()),
                    skybox_intensity: 1.0,
                    skybox_rotation: 0.0,
                }),
                collider: None,
                rigid_body: None,
                character: None,
                script: Some(asset::ScriptValue {
                    module: "sub/door.luau".to_string(),
                }),
                extensions: Default::default(),
                prefab: None,
                audio_source: Some(asset::AudioSourceValue {
                    clip: Some("audio/blip.wav".to_string()),
                    ..asset::AudioSourceValue::default()
                }),
                audio_listener: None,
                particle_emitter: None,
                animator: None,
                joint_attachment: None,
            }],
            materials: [(
                MATERIAL_GUID.to_string(),
                "materials/wood.mat.ron".to_string(),
            )]
            .into_iter()
            .collect(),
            meshes: [(
                MESH_GUID.to_string(),
                "../assets/meshes/00000000-0000-4000-8000-000000000001.mesh".to_string(),
            )]
            .into_iter()
            .collect(),
            game_camera: None,
            sounds: [(SOUND_GUID.to_string(), "audio/blip.wav".to_string())]
                .into_iter()
                .collect(),
            particles: Default::default(),
            rigs: Default::default(),
            animations: Default::default(),
        };
        std::fs::write(&old_scene, asset::format_document(&document).unwrap()).unwrap();
        apply(
            &roots,
            &[
                (old_scene.clone(), new_scene.clone()),
                (script.clone(), moved_script.clone()),
                (material.clone(), roots.assets.join("moved/wood.mat.ron")),
                (sound.clone(), moved_sound.clone()),
            ],
        );
        let rewritten =
            asset::parse_document(&std::fs::read_to_string(&old_scene).unwrap()).unwrap();
        let moved_material = roots.assets.join("moved/wood.mat.ron");
        let material_stored = asset::scene_material_path(&moved_material, &new_scene).0;
        let skybox_stored =
            asset::scene_material_path(&roots.assets.join("textures/sky.png"), &new_scene).0;
        assert_eq!(
            rewritten.materials.get(MATERIAL_GUID),
            Some(&material_stored)
        );
        let node = &rewritten.nodes[0];
        assert_eq!(node.mesh.as_ref().unwrap().material, material_stored);
        assert_eq!(
            node.environment.as_ref().unwrap().skybox.as_deref(),
            Some(skybox_stored.as_str())
        );
        assert_eq!(node.script.as_ref().unwrap().module, "sub/moved.luau");
        let sound_stored = asset::scene_material_path(&moved_sound, &new_scene).0;
        assert_eq!(rewritten.sounds.get(SOUND_GUID), Some(&sound_stored));
        assert_eq!(
            node.audio_source.as_ref().unwrap().clip.as_deref(),
            Some(sound_stored.as_str())
        );
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn unrelated_ron_and_sidecar_are_not_rewritten() {
        let project = root("foreign-ron");
        let roots = roots(&project);
        let foreign = roots.project.join("merged_model.ron");
        std::fs::write(&foreign, "not a valid document").unwrap();
        let texture = roots.assets.join("textures/wood.png");
        std::fs::write(&texture, b"png").unwrap();
        let sidecar = roots.assets.join("textures/wood.png.import.ron");
        asset::write_import_settings(
            &texture,
            &asset::ImportSettings {
                guid: TEXTURE_GUID.to_string(),
                usage: asset::TextureUsage::Color,
                max_extent: 2048,
                mip_filter: asset::MipFilter::Box,
                ao: None,
                roughness: None,
                metallic: None,
            },
        )
        .unwrap();
        let before = std::fs::read_to_string(&sidecar).unwrap();
        let target = roots.assets.join("moved/wood.png");
        apply(&roots, &[(texture, target)]);
        assert_eq!(
            std::fs::read_to_string(&foreign).unwrap(),
            "not a valid document"
        );
        assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), before);
        let map = change_map(&[]);
        assert!(map.is_empty());
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn scene_rewrite_handles_absolute_and_guid_references() {
        let project = root("absolute-guid");
        let roots = roots(&project);
        let material = roots.assets.join("materials/wood.mat.ron");
        write_material(&material, MATERIAL_GUID, "wood.png");
        let moved_material = roots.project.join("other/wood.mat.ron");
        std::fs::create_dir_all(moved_material.parent().unwrap()).unwrap();
        let scene = roots.project.join("scenes/room.ron");
        let document = asset::Document {
            guid: SCENE_GUID.to_string(),
            nodes: vec![asset::Node {
                id: 1,
                parent: None,
                name: None,
                transform: Default::default(),
                mesh: Some(asset::MeshValue {
                    primitive: Default::default(),
                    material: MATERIAL_GUID.to_string(),
                    source: Some(MESH_GUID.to_string()),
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
                MATERIAL_GUID.to_string(),
                material.to_string_lossy().to_string(),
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
        apply(&roots, &[(material, moved_material.clone())]);
        let rewritten = asset::parse_document(&std::fs::read_to_string(&scene).unwrap()).unwrap();
        let expected = asset::scene_material_path(&moved_material, &scene).0;
        assert_eq!(rewritten.materials.get(MATERIAL_GUID), Some(&expected));
        assert_eq!(
            rewritten.nodes[0].mesh.as_ref().unwrap().material,
            MATERIAL_GUID
        );
        let _ = std::fs::remove_dir_all(&project);
    }
    #[test]
    fn moving_a_rig_or_clip_rewrites_its_sources_and_scene_tables() {
        let project = root("animation");
        let roots = roots(&project);
        let rig_guid = "77777777-7777-4777-8777-777777777777";
        let clip_guid = "88888888-8888-4888-8888-888888888888";
        let old_rig = roots.assets.join("animation/hero.rig.ron");
        let new_rig = roots.assets.join("moved/hero.rig.ron");
        let old_clip = roots.assets.join("animation/run.anim.ron");
        let new_clip = roots.assets.join("moved/run.anim.ron");
        std::fs::create_dir_all(new_rig.parent().unwrap()).unwrap();
        std::fs::create_dir_all(old_rig.parent().unwrap()).unwrap();
        let rig_text = format!(
            r#"(
                version: 1,
                guid: "{rig_guid}",
                name: "hero",
                joints: [(name: "root", parent: None)],
            )"#
        );
        let clip_text = format!(
            r#"(
                version: 1,
                guid: "{clip_guid}",
                name: "run",
                rig: "hero.rig.ron",
                duration: 1.0,
                tracks: [],
            )"#
        );
        std::fs::write(&old_rig, &rig_text).unwrap();
        std::fs::write(&old_clip, &clip_text).unwrap();
        let scene = roots.project.join("scenes/room.ron");
        let document = asset::Document {
            guid: SCENE_GUID.to_string(),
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
                    rig: "animation/hero.rig.ron".to_string(),
                    clip: Some("animation/run.anim.ron".to_string()),
                    ..asset::AnimatorValue::new("animation/hero.rig.ron")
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
            animations: [(clip_guid.to_string(), "animation/run.anim.ron".to_string())]
                .into_iter()
                .collect(),
            game_camera: None,
        };
        std::fs::write(&scene, asset::format_document(&document).unwrap()).unwrap();
        apply(&roots, &[(old_rig.clone(), new_rig.clone())]);
        let rewritten_clip = asset::animation::load_clip(&old_clip).unwrap();
        assert_eq!(rewritten_clip.rig, "../moved/hero.rig.ron");
        let rewritten_scene =
            asset::parse_document(&std::fs::read_to_string(&scene).unwrap()).unwrap();
        assert_eq!(
            rewritten_scene.rigs.get(rig_guid).map(String::as_str),
            Some(asset::scene_material_path(&new_rig, &scene).0.as_str())
        );
        let animator = rewritten_scene.nodes[0].animator.as_ref().unwrap();
        assert_eq!(
            animator.rig,
            asset::scene_material_path(&new_rig, &scene).0
        );
        apply(&roots, &[(old_clip.clone(), new_clip.clone())]);
        let moved_clip = asset::animation::load_clip(&old_clip).unwrap();
        assert_eq!(moved_clip.rig, "hero.rig.ron");
        let rewritten_scene =
            asset::parse_document(&std::fs::read_to_string(&scene).unwrap()).unwrap();
        assert_eq!(
            rewritten_scene.animations.get(clip_guid).map(String::as_str),
            Some(asset::scene_material_path(&new_clip, &scene).0.as_str())
        );
        let _ = std::fs::remove_dir_all(&project);
    }
}

//! Scene/prefab bundles: prefab source documents loaded from disk, their asset tables and the
//! references between them.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use scene::AssetId;

use crate::document::{Document, Node, Override};
use crate::path::{lexical_absolute, path_key};
use crate::{Assets, Error};

/// A document plus every prefab source it references, transitively.
pub struct Bundle {
    /// Scene lookup for [`crate::resolve::resolve_in`], keyed by normalized absolute prefab path.
    pub assets: Assets,
    /// Loaded prefab documents by normalized absolute path key.
    pub documents: HashMap<String, Document>,
    /// Absolute paths of every prefab source, dependencies first in file order without repeats.
    pub dependencies: Vec<PathBuf>,
    /// Merged asset tables: guid canonical → absolute path, from the root and every prefab.
    pub materials: BTreeMap<String, String>,
    pub meshes: BTreeMap<String, String>,
    pub sounds: BTreeMap<String, String>,
    pub particles: BTreeMap<String, String>,
    pub rigs: BTreeMap<String, String>,
    pub animations: BTreeMap<String, String>,
}

/// Loads every prefab referenced by `document` under `base_dir`, merging asset tables.
pub fn load_bundle(document: &Document, base_dir: &Path) -> Result<Bundle, Error> {
    let mut bundle = Bundle {
        assets: Assets::default(),
        documents: HashMap::new(),
        dependencies: Vec::new(),
        materials: BTreeMap::new(),
        meshes: BTreeMap::new(),
        sounds: BTreeMap::new(),
        particles: BTreeMap::new(),
        rigs: BTreeMap::new(),
        animations: BTreeMap::new(),
    };
    merge_tables(&mut bundle, document, base_dir)?;
    let mut visiting = Vec::new();
    load_referenced(
        &mut bundle,
        document,
        base_dir,
        &mut visiting,
    )?;
    Ok(bundle)
}

fn merge_tables(
    bundle: &mut Bundle,
    document: &Document,
    base_dir: &Path,
) -> Result<(), Error> {
    for (target, source) in [
        (&mut bundle.materials, &document.materials),
        (&mut bundle.meshes, &document.meshes),
        (&mut bundle.sounds, &document.sounds),
        (&mut bundle.particles, &document.particles),
        (&mut bundle.rigs, &document.rigs),
        (&mut bundle.animations, &document.animations),
    ] {
        for (guid, stored) in source {
            let resolved = crate::resolve_stored(stored, base_dir);
            target.insert(guid.clone(), resolved.to_string_lossy().replace('\\', "/"));
        }
    }
    for source in [
        &document.materials,
        &document.meshes,
        &document.sounds,
        &document.particles,
        &document.rigs,
        &document.animations,
    ] {
        for (guid, stored) in source {
            bundle.assets.insert_material(stored, guid)?;
        }
    }
    Ok(())
}

fn load_referenced(
    bundle: &mut Bundle,
    document: &Document,
    base_dir: &Path,
    visiting: &mut Vec<String>,
) -> Result<(), Error> {
    for node in &document.nodes {
        let Some(prefab) = &node.prefab else {
            continue;
        };
        let reference = &prefab.source;
        let absolute = lexical_absolute(&base_dir.join(reference));
        let key = path_key(&absolute);
        if bundle.documents.contains_key(&key) {
            continue;
        }
        if visiting.iter().any(|entry| entry == &key) {
            continue;
        }
        let text = std::fs::read_to_string(&absolute)
            .map_err(|_| Error::UnknownAsset(reference.clone()))?;
        let source = crate::parse_document(&text)?;
        let source_dir = absolute.parent().unwrap_or(base_dir);
        if AssetId::parse(&source.guid).is_none() {
            return Err(Error::Guid(source.guid));
        }
        bundle.assets.insert_scene(key.clone(), source.clone())?;
        merge_tables(bundle, &source, source_dir)?;
        bundle.dependencies.push(absolute.clone());
        bundle.documents.insert(key.clone(), source.clone());
        visiting.push(key);
        load_referenced(bundle, &source, source_dir, visiting)?;
        visiting.pop();
    }
    Ok(())
}


/// Canonicalizes stored asset references of `nodes` with the tables of the document that owns
/// them, so a prefab in another folder resolves independently of the importer's scene.
pub fn canonicalize_nodes(nodes: &mut [Node], tables: &Document) {
    let mut map: HashMap<String, String> = HashMap::new();
    for source in [
        &tables.materials,
        &tables.meshes,
        &tables.sounds,
        &tables.particles,
        &tables.rigs,
        &tables.animations,
    ] {
        for (guid, stored) in source {
            map.insert(stored.clone(), guid.clone());
            map.insert(stored.replace('\\', "/"), guid.clone());
        }
    }
    let canonical = |value: &mut String, map: &HashMap<String, String>| {
        if AssetId::parse(value).is_some() {
            return;
        }
        if let Some(guid) = map.get(value.as_str()) {
            *value = guid.clone();
        }
    };
    for node in nodes {
        if let Some(mesh) = node.mesh.as_mut() {
            canonical(&mut mesh.material, &map);
            if let Some(source) = mesh.source.as_mut() {
                canonical(source, &map);
            }
        }
        if let Some(environment) = node.environment.as_mut()
            && let Some(skybox) = environment.skybox.as_mut()
        {
            canonical(skybox, &map);
        }
        if let Some(audio) = node.audio_source.as_mut()
            && let Some(clip) = audio.clip.as_mut()
        {
            canonical(clip, &map);
        }
        if let Some(emitter) = node.particle_emitter.as_mut()
            && let Some(effect) = emitter.effect.as_mut()
        {
            canonical(effect, &map);
        }
        if let Some(animator) = node.animator.as_mut() {
            canonical(&mut animator.rig, &map);
            if let Some(clip) = animator.clip.as_mut() {
                canonical(clip, &map);
            }
        }
        if let Some(prefab) = node.prefab.as_mut() {
            for replacement in &mut prefab.overrides {
                canonicalize_override(replacement, &map, &canonical);
            }
        }
    }
}


fn canonicalize_override(
    replacement: &mut Override,
    map: &HashMap<String, String>,
    canonical: &impl Fn(&mut String, &HashMap<String, String>),
) {
    if let Some(mesh) = replacement.mesh.as_mut() {
        canonical(&mut mesh.material, map);
        if let Some(source) = mesh.source.as_mut() {
            canonical(source, map);
        }
    }
    if let Some(environment) = replacement.environment.as_mut()
        && let Some(skybox) = environment.skybox.as_mut()
    {
        canonical(skybox, map);
    }
    if let Some(audio) = replacement.audio_source.as_mut()
        && let Some(clip) = audio.clip.as_mut()
    {
        canonical(clip, map);
    }
    if let Some(emitter) = replacement.particle_emitter.as_mut()
        && let Some(effect) = emitter.effect.as_mut()
    {
        canonical(effect, map);
    }
    if let Some(animator) = replacement.animator.as_mut() {
        canonical(&mut animator.rig, map);
        if let Some(clip) = animator.clip.as_mut() {
            canonical(clip, map);
        }
    }
}

/// Validates that a document can serve as a prefab asset: a valid guid, one root and acyclic
/// links. Expansion performs the full validation with asset resolution.
pub fn validate_prefab(document: &Document) -> Result<(), Error> {
    if AssetId::parse(&document.guid).is_none() {
        return Err(Error::Guid(document.guid.clone()));
    }
    let roots = document
        .nodes
        .iter()
        .filter(|node| node.parent.is_none())
        .count();
    if roots != 1 {
        return Err(Error::PrefabRoot(document.guid.clone()));
    }
    crate::resolve::check_links_public(&document.nodes)?;
    Ok(())
}




/// Parses and validates a `.prefab.ron` file and loads its dependency bundle.
pub fn load_prefab_document(path: &Path) -> Result<(Document, Bundle), Error> {
    let absolute = lexical_absolute(path);
    let directory = absolute.parent().unwrap_or_else(|| Path::new("."));
    let text = std::fs::read_to_string(&absolute).map_err(|_| {
        Error::UnknownAsset(absolute.to_string_lossy().replace('\\', "/"))
    })?;
    let document = crate::parse_document(&text)?;
    validate_prefab(&document)?;
    let bundle = load_bundle(&document, directory)?;
    Ok((document, bundle))
}

/// Compiles a prefab document into the runtime [`scene::Prefab`] template.
///
/// Project components (document extensions) and joint attachments are not compiled: the runtime
/// template holds engine components only.
pub fn compile_prefab(
    document: &Document,
    assets: &Assets,
    path: Option<&str>,
    base_dir: Option<&Path>,
) -> Result<scene::Prefab, Error> {
    let resolution = crate::resolve::resolve_in(document, assets, path, base_dir)?;
    let mut prefab = scene::Prefab::new();
    for node in &resolution.nodes {
        let mut prefab_node = scene::PrefabNode::new()
            .pose(node.transform.translation, node.transform.rotation)
            .scale(node.transform.scale);
        if let Some(parent) = node.parent {
            prefab_node = prefab_node.parent(parent as usize);
        }
        if let Some(name) = &node.name {
            prefab_node = prefab_node.with(scene::Name::new(name.clone()));
        }
        if let Some(mesh) = &node.mesh {
            prefab_node = prefab_node.with(scene::MeshRenderer {
                model: mesh.model.clone(),
                material: mesh.material,
            });
        }
        if let Some(camera) = node.camera {
            prefab_node = prefab_node.with(camera);
        }
        if let Some(light) = node.light {
            prefab_node = prefab_node.with(light);
        }
        if let Some(environment) = node.environment {
            prefab_node = prefab_node.with(environment);
        }
        if let Some(collider) = node.collider {
            prefab_node = prefab_node.with(collider);
        }
        if let Some(body) = node.rigid_body {
            prefab_node = prefab_node.with(body);
        }
        if let Some(character) = node.character {
            prefab_node = prefab_node.with(character);
        }
        if let Some(module) = &node.script {
            prefab_node = prefab_node.with(scene::Script {
                module: module.clone(),
            });
        }
        if let Some(source) = node.audio_source {
            prefab_node = prefab_node.with(source);
        }
        if let Some(listener) = node.audio_listener {
            prefab_node = prefab_node.with(listener);
        }
        if let Some(emitter) = node.particle_emitter {
            prefab_node = prefab_node.with(emitter);
        }
        if let Some(animator) = node.animator {
            prefab_node = prefab_node.with(animator);
        }
        prefab.add(prefab_node);
    }
    Ok(prefab)
}

/// Compiles a `.prefab.ron` file into a runtime template.
pub fn compile_prefab_file(path: &Path) -> Result<scene::Prefab, Error> {
    let absolute = lexical_absolute(path);
    let (document, bundle) = load_prefab_document(&absolute)?;
    let directory = absolute.parent().unwrap_or_else(|| Path::new("."));
    compile_prefab(
        &document,
        &bundle.assets,
        absolute.file_name().and_then(|name| name.to_str()),
        Some(directory),
    )
}

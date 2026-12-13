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
    pub skyboxes: HashMap<AssetId, PathBuf>,
    pub game_camera: Option<scene::Entity>,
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
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let (assets, skyboxes) = skybox_assets(&document, directory)?;
    let (scene, game_camera) = asset::document_to_scene_with_camera(&document, &assets)
        .map_err(|err| err.to_string())?;
    Ok(Loaded {
        scene,
        guid,
        materials,
        meshes,
        skyboxes,
        game_camera,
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
    skyboxes: &HashMap<AssetId, PathBuf>,
    game_camera: Option<scene::Entity>,
) -> Result<Option<String>, String> {
    let mut document =
        asset::scene_to_document_with_camera(scene, guid, &asset::Assets::default(), game_camera)
            .map_err(|err| err.to_string())?;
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
    std::fs::write(path, text).map_err(|err| err.to_string())?;
    Ok(outside.then(|| {
        "an asset is outside the scene folder and was saved with an absolute path".to_string()
    }))
}

/// Cooks every skybox referenced by a stored path and maps its guid to the absolute texture.
fn skybox_assets(
    document: &asset::Document,
    directory: &Path,
) -> Result<(asset::Assets, HashMap<AssetId, PathBuf>), String> {
    let mut assets = asset::Assets::default();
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

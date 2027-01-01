use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use scene::AssetId;

use crate::browser::{
    AssetKind, Catalog, Entry, FileStamp, Roots, WakeSlot, catalog_of, hidden_file, relative,
    skipped, wake,
};

#[derive(Clone, Debug)]
enum Meta {
    None,
    Texture(Result<Option<asset::ImportSettings>, String>),
    Audio(Result<Option<asset::AudioImportSettings>, String>),
    Material(Result<asset::Material, String>),
    Scene(Result<asset::Document, String>),
    Particle(Result<AssetId, String>),
    Rig(Result<String, String>),
    Animation(Result<String, String>),
}

struct CachedFile {
    stamp: FileStamp,
    id: Option<AssetId>,
    meta: Meta,
}

#[derive(Default)]
pub(crate) struct IndexSnapshot {
    pub entries: Vec<Entry>,
    pub dirs: Vec<String>,
    pub catalog: Catalog,
}

pub(crate) struct IndexReady {
    pub roots: Option<Roots>,
    pub snapshot: IndexSnapshot,
}

enum Command {
    SetRoots {
        roots: Option<Roots>,
        generation: u64,
        force: bool,
    },
    Refresh {
        generation: u64,
        force: bool,
    },
    Dirty {
        generation: u64,
        paths: Vec<PathBuf>,
    },
}

#[derive(Clone)]
pub(crate) struct IndexHandle {
    tx: Sender<Command>,
    generation: Arc<AtomicU64>,
}

impl IndexHandle {
    fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn set_roots(&self, roots: Option<Roots>) {
        let generation = self.next_generation();
        let _ = self.tx.send(Command::SetRoots {
            roots,
            generation,
            force: true,
        });
    }

    pub(crate) fn refresh(&self, force: bool) {
        let generation = self.next_generation();
        let _ = self.tx.send(Command::Refresh { generation, force });
    }

    pub(crate) fn dirty(&self, paths: Vec<PathBuf>) {
        let generation = self.next_generation();
        let _ = self.tx.send(Command::Dirty { generation, paths });
    }
}

pub(crate) struct IndexService {
    pub(crate) handle: IndexHandle,
    ready: Receiver<IndexReady>,
}

impl IndexService {
    pub(crate) fn new(wake_slot: WakeSlot) -> Self {
        let (command_tx, command_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let generation = Arc::new(AtomicU64::new(0));
        let handle = IndexHandle {
            tx: command_tx,
            generation: Arc::clone(&generation),
        };
        let worker_generation = Arc::clone(&generation);
        let spawned = std::thread::Builder::new()
            .name("asset-index".to_string())
            .spawn(move || {
                index_loop(command_rx, ready_tx, worker_generation, wake_slot);
            });
        if let Err(err) = spawned {
            eprintln!("asset browser: failed to start the index worker: {err}");
        }
        Self {
            handle,
            ready: ready_rx,
        }
    }

    pub(crate) fn poll(&self) -> Option<IndexReady> {
        let mut latest = None;
        while let Ok(ready) = self.ready.try_recv() {
            latest = Some(ready);
        }
        latest
    }
}

fn index_loop(
    commands: Receiver<Command>,
    ready: Sender<IndexReady>,
    generation: Arc<AtomicU64>,
    wake_slot: WakeSlot,
) {
    let mut roots: Option<Roots> = None;
    let mut cache: HashMap<PathBuf, CachedFile> = HashMap::new();
    loop {
        let Ok(mut command) = commands.recv() else {
            break;
        };
        let mut scan = false;
        let mut force = false;
        let mut invalid: Vec<PathBuf> = Vec::new();
        loop {
            match command {
                Command::SetRoots {
                    roots: next,
                    generation: requested,
                    force: requested_force,
                } => {
                    if requested == generation.load(Ordering::SeqCst) {
                        roots = next;
                        scan = true;
                        force |= requested_force;
                    }
                }
                Command::Refresh {
                    generation: requested,
                    force: requested_force,
                } => {
                    if requested == generation.load(Ordering::SeqCst) {
                        scan = true;
                        force |= requested_force;
                    }
                }
                Command::Dirty {
                    generation: requested,
                    paths,
                } => {
                    if requested == generation.load(Ordering::SeqCst) {
                        scan = true;
                        if paths.is_empty() {
                            force = true;
                        } else {
                            invalid.extend(paths);
                        }
                    }
                }
            }
            match commands.try_recv() {
                Ok(next) => command = next,
                Err(_) => break,
            }
        }
        if !scan {
            continue;
        }
        for path in invalid {
            cache.remove(&path);
        }
        let current = generation.load(Ordering::SeqCst);
        let Some(target) = roots.clone() else {
            let _ = ready.send(IndexReady {
                roots: None,
                snapshot: IndexSnapshot::default(),
            });
            wake(&wake_slot);
            continue;
        };
        if let Some(snapshot) = scan_index(&target, &mut cache, force, &generation, current) {
            let _ = ready.send(IndexReady {
                roots: Some(target),
                snapshot,
            });
            wake(&wake_slot);
        }
    }
}

fn scan_index(
    roots: &Roots,
    cache: &mut HashMap<PathBuf, CachedFile>,
    force: bool,
    generation: &AtomicU64,
    current: u64,
) -> Option<IndexSnapshot> {
    let mut entries = Vec::new();
    let mut dirs = Vec::new();
    let old_cache = std::mem::take(cache);
    let mut next_cache = HashMap::new();
    for root in scan_roots(roots) {
        if !walk(
            &root,
            &roots.project,
            &mut entries,
            &mut dirs,
            &old_cache,
            &mut next_cache,
            force,
            generation,
            current,
        ) {
            *cache = old_cache;
            return None;
        }
    }
    entries.sort_by(|a, b| a.rel.cmp(&b.rel));
    entries.dedup_by(|a, b| a.path == b.path);
    for entry in &mut entries {
        if let Some(cached) = next_cache.get(&entry.path) {
            entry.problem = problem_for(roots, &entry.path, entry.kind, cached);
        }
    }
    dirs.sort();
    dirs.dedup();
    let catalog = catalog_of(&entries);
    *cache = next_cache;
    Some(IndexSnapshot {
        entries,
        dirs,
        catalog,
    })
}

fn scan_roots(roots: &Roots) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for candidate in [&roots.project, &roots.assets, &roots.scripts] {
        if candidate.as_os_str().is_empty() {
            continue;
        }
        if out
            .iter()
            .any(|existing| candidate == existing || candidate.starts_with(existing))
        {
            continue;
        }
        out.retain(|existing| !existing.starts_with(candidate));
        out.push(candidate.clone());
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn walk(
    directory: &Path,
    project: &Path,
    entries: &mut Vec<Entry>,
    dirs: &mut Vec<String>,
    old_cache: &HashMap<PathBuf, CachedFile>,
    next_cache: &mut HashMap<PathBuf, CachedFile>,
    force: bool,
    generation: &AtomicU64,
    current: u64,
) -> bool {
    if generation.load(Ordering::Relaxed) != current {
        return false;
    }
    let Ok(listing) = std::fs::read_dir(directory) else {
        return true;
    };
    let rel = relative(directory, project);
    if !rel.is_empty() {
        dirs.push(rel);
    }
    let mut children: Vec<PathBuf> = listing.flatten().map(|item| item.path()).collect();
    children.sort();
    for path in children {
        if generation.load(Ordering::Relaxed) != current {
            return false;
        }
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
            if !walk(
                &path, project, entries, dirs, old_cache, next_cache, force, generation, current,
            ) {
                return false;
            }
            continue;
        }
        if !meta.is_file() || hidden_file(&name) {
            continue;
        }
        let Some(kind) = AssetKind::from_path(&path) else {
            continue;
        };
        let stamp = FileStamp {
            modified: meta.modified().ok(),
            len: meta.len(),
        };
        let (id, meta) = match old_cache.get(&path) {
            Some(cached) if !force && cached.stamp == stamp => (cached.id, cached.meta.clone()),
            _ => parse_file(&path, kind),
        };
        let detail = match &meta {
            Meta::Rig(Ok(detail)) | Meta::Animation(Ok(detail)) => Some(detail.clone()),
            _ => None,
        };
        next_cache.insert(path.clone(), CachedFile { stamp, id, meta });
        entries.push(Entry {
            rel: relative(&path, project),
            path,
            kind,
            id,
            stamp,
            detail,
            problem: None,
        });
    }
    true
}

fn parse_file(path: &Path, kind: AssetKind) -> (Option<AssetId>, Meta) {
    match kind {
        AssetKind::Mesh | AssetKind::Model => (
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(AssetId::parse),
            Meta::None,
        ),
        AssetKind::Material => match asset::load_material(path) {
            Ok(document) => {
                let id = AssetId::parse(&document.guid);
                (id, Meta::Material(Ok(document)))
            }
            Err(err) => (None, Meta::Material(Err(err.to_string()))),
        },
        AssetKind::Scene | AssetKind::Prefab => {
            let parsed = std::fs::read_to_string(path)
                .map_err(|err| err.to_string())
                .and_then(|text| asset::parse_document(&text).map_err(|err| err.to_string()));
            match parsed {
                Ok(document) => {
                    let id = AssetId::parse(&document.guid);
                    (id, Meta::Scene(Ok(document)))
                }
                Err(err) => (None, Meta::Scene(Err(err))),
            }
        }
        AssetKind::Texture | AssetKind::Hdri => match asset::read_import_settings(path) {
            Ok(settings) => {
                let id = settings
                    .as_ref()
                    .and_then(|settings| AssetId::parse(&settings.guid));
                (id, Meta::Texture(Ok(settings)))
            }
            Err(err) => (None, Meta::Texture(Err(err.to_string()))),
        },
        AssetKind::Audio => {
            let ensured = {
                let _guard = asset::lock_file_ops();
                asset::ensure_audio_import_settings(path)
            };
            match ensured {
                Ok(settings) => {
                    let id = AssetId::parse(&settings.guid);
                    (id, Meta::Audio(Ok(Some(settings))))
                }
                Err(err) => (None, Meta::Audio(Err(err.to_string()))),
            }
        }
        AssetKind::Particle => {
            let parsed = std::fs::read_to_string(path)
                .map_err(|err| err.to_string())
                .and_then(|text| {
                    asset::particle::parse_effect(&text)
                        .map_err(|err| err.to_string())
                        .and_then(|document| {
                            document.validate().map_err(|err| err.to_string())?;
                            AssetId::parse(&document.guid)
                                .ok_or_else(|| format!("invalid particle guid: {}", document.guid))
                        })
                });
            match parsed {
                Ok(id) => (Some(id), Meta::Particle(Ok(id))),
                Err(err) => (None, Meta::Particle(Err(err))),
            }
        }
        AssetKind::Rig => {
            let parsed = std::fs::read_to_string(path)
                .map_err(|err| err.to_string())
                .and_then(|text| {
                    let document =
                        asset::rig::parse_rig(&text).map_err(|err| err.to_string())?;
                    document.validate().map_err(|err| err.to_string())?;
                    let id = AssetId::parse(&document.guid)
                        .ok_or_else(|| format!("invalid rig guid: {}", document.guid))?;
                    let detail = format!("{} · {} joints", document.name, document.joints.len());
                    Ok((id, detail))
                });
            match parsed {
                Ok((id, detail)) => (Some(id), Meta::Rig(Ok(detail))),
                Err(err) => (None, Meta::Rig(Err(err))),
            }
        }
        AssetKind::Animation => {
            let parsed = std::fs::read_to_string(path)
                .map_err(|err| err.to_string())
                .and_then(|text| {
                    let document =
                        asset::animation::parse_clip(&text).map_err(|err| err.to_string())?;
                    let id = AssetId::parse(&document.guid)
                        .ok_or_else(|| format!("invalid animation guid: {}", document.guid))?;
                    let rig_path = asset::animation::resolve_relative(path, &document.rig, "rig")
                        .map_err(|err| err.to_string())?;
                    if !rig_path.is_file() {
                        return Err(format!("rig missing: {}", document.rig));
                    }
                    let rig_text = std::fs::read_to_string(&rig_path)
                        .map_err(|err| format!("rig {}: {err}", document.rig))?;
                    let rig_document =
                        asset::rig::parse_rig(&rig_text).map_err(|err| err.to_string())?;
                    let rig = rig_document.to_rig().map_err(|err| err.to_string())?;
                    if document.additive_reference.is_none() {
                        document.cook(&rig).map_err(|err| err.to_string())?;
                    }
                    let detail = format!(
                        "{} · {} joints · {:.2} s · {} event(s)",
                        document.name,
                        rig.joint_count(),
                        document.duration,
                        document.events.len()
                    );
                    Ok((id, detail))
                });
            match parsed {
                Ok((id, detail)) => (Some(id), Meta::Animation(Ok(detail))),
                Err(err) => (None, Meta::Animation(Err(err))),
            }
        }
        AssetKind::Script => (None, Meta::None),
    }
}

fn problem_for(roots: &Roots, path: &Path, kind: AssetKind, cached: &CachedFile) -> Option<String> {
    match kind {
        AssetKind::Texture | AssetKind::Hdri => match &cached.meta {
            Meta::Texture(Err(err)) => Some(format!("import settings: {err}")),
            Meta::Texture(Ok(Some(settings))) => {
                if cached.id.is_none() {
                    return Some(format!("invalid texture guid: {}", settings.guid));
                }
                if settings.usage == asset::TextureUsage::Orm {
                    let directory = path.parent().unwrap_or_else(|| Path::new("."));
                    for stored in [
                        settings.ao.as_deref(),
                        settings.roughness.as_deref(),
                        settings.metallic.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if stored.trim().is_empty() {
                            continue;
                        }
                        if !directory.join(stored).is_file() {
                            return Some(format!("ORM map missing: {stored}"));
                        }
                    }
                }
                None
            }
            _ => None,
        },
        AssetKind::Audio => match &cached.meta {
            Meta::Audio(Err(err)) => Some(format!("import settings: {err}")),
            Meta::Audio(Ok(Some(settings))) => {
                if cached.id.is_none() {
                    Some(format!("invalid audio guid: {}", settings.guid))
                } else {
                    None
                }
            }
            _ => None,
        },
        AssetKind::Material => match &cached.meta {
            Meta::Material(Err(err)) => Some(format!("material: {err}")),
            Meta::Material(Ok(document)) => {
                if cached.id.is_none() {
                    return Some(format!("invalid material guid: {}", document.guid));
                }
                let directory = path.parent().unwrap_or_else(|| Path::new("."));
                for (label, field) in [
                    ("albedo", &document.albedo),
                    ("normal", &document.normal),
                    ("orm", &document.orm),
                ] {
                    let Some(stored) = field.as_deref() else {
                        continue;
                    };
                    if stored.trim().is_empty() {
                        return Some(format!("{label}: empty path"));
                    }
                    if !asset::resolve_stored(stored, directory).is_file() {
                        return Some(format!("{label} missing: {stored}"));
                    }
                }
                None
            }
            _ => None,
        },
        AssetKind::Scene | AssetKind::Prefab => match &cached.meta {
            Meta::Scene(Err(err)) => Some(err.clone()),
            Meta::Scene(Ok(document)) => {
                if cached.id.is_none() {
                    return Some(format!("invalid scene guid: {}", document.guid));
                }
                if kind == AssetKind::Prefab
                    && let Err(err) = asset::validate_prefab(document)
                {
                    return Some(err.to_string());
                }
                let scene = asset::lexical_absolute(path);
                let scene_dir = scene.parent().unwrap_or_else(|| Path::new("."));
                let assets_root = asset::lexical_absolute(&roots.assets);
                let scene_roots = [scene_dir, assets_root.as_path()];
                for (key, stored) in &document.materials {
                    if AssetId::parse(key).is_none() {
                        return Some(format!("invalid material guid: {key}"));
                    }
                    if let Some(problem) = check_scene_path(stored, &scene_roots, "material") {
                        return Some(problem);
                    }
                }
                for (key, stored) in &document.meshes {
                    if AssetId::parse(key).is_none() {
                        return Some(format!("invalid mesh guid: {key}"));
                    }
                    if let Some(problem) = check_scene_path(stored, &scene_roots, "mesh") {
                        return Some(problem);
                    }
                }
                for (label, table) in [("rig", &document.rigs), ("animation", &document.animations)] {
                    for (key, stored) in table {
                        if AssetId::parse(key).is_none() {
                            return Some(format!("invalid {label} guid: {key}"));
                        }
                        if let Some(problem) = check_scene_path(stored, &scene_roots, label) {
                            return Some(problem);
                        }
                    }
                }
                for node in &document.nodes {
                    if let Some(animator) = &node.animator {
                        if AssetId::parse(&animator.rig).is_none()
                            && let Some(problem) =
                                check_scene_path(&animator.rig, &scene_roots, "animator rig")
                        {
                            return Some(problem);
                        }
                        if let Some(clip) = &animator.clip
                            && AssetId::parse(clip).is_none()
                            && let Some(problem) =
                                check_scene_path(clip, &scene_roots, "animator clip")
                        {
                            return Some(problem);
                        }
                    }
                    if let Some(mesh) = &node.mesh
                        && AssetId::parse(&mesh.material).is_none()
                        && let Some(problem) =
                            check_scene_path(&mesh.material, &scene_roots, "mesh material")
                    {
                        return Some(problem);
                    }
                    if let Some(script) = &node.script {
                        let module = script.module.trim();
                        if !module.is_empty() {
                            match game::resolve_module(&roots.scripts, module) {
                                Ok(resolved) if resolved.is_file() => {}
                                Ok(_) => return Some(format!("script missing: {module}")),
                                Err(err) => return Some(format!("script: {err}")),
                            }
                        }
                    }
                    if let Some(skybox) = node
                        .environment
                        .as_ref()
                        .and_then(|environment| environment.skybox.as_deref())
                        && AssetId::parse(skybox).is_none()
                        && let Some(problem) = check_scene_path(skybox, &[scene_dir], "skybox")
                    {
                        return Some(problem);
                    }
                }
                None
            }
            _ => None,
        },
        AssetKind::Particle => match &cached.meta {
            Meta::Particle(Err(err)) => Some(format!("particle: {err}")),
            Meta::Particle(Ok(_)) => None,
            _ => None,
        },
        AssetKind::Rig => match &cached.meta {
            Meta::Rig(Err(err)) => Some(format!("rig: {err}")),
            Meta::Rig(Ok(_)) => None,
            _ => None,
        },
        AssetKind::Animation => match &cached.meta {
            Meta::Animation(Err(err)) => Some(format!("animation: {err}")),
            Meta::Animation(Ok(_)) => None,
            _ => None,
        },
        AssetKind::Mesh => cached
            .id
            .is_none()
            .then(|| "invalid mesh guid in file name".to_string()),
        AssetKind::Model | AssetKind::Script => None,
    }
}

fn check_scene_path(stored: &str, roots: &[&Path], label: &str) -> Option<String> {
    if stored.trim().is_empty() {
        return Some(format!("{label}: empty path"));
    }
    if AssetId::parse(stored).is_some() {
        return None;
    }
    if !asset::resolve_stored_in(stored, roots).is_file() {
        return Some(format!("{label} missing: {stored}"));
    }
    None
}

#[cfg(test)]
pub(crate) fn scan_for_test(roots: &Roots) -> IndexSnapshot {
    let mut cache = HashMap::new();
    scan_cached_for_test(roots, &mut cache)
}

#[cfg(test)]
fn scan_cached_for_test(roots: &Roots, cache: &mut HashMap<PathBuf, CachedFile>) -> IndexSnapshot {
    let generation = AtomicU64::new(1);
    scan_index(roots, cache, false, &generation, 1).expect("test scan completes")
}

#[cfg(test)]
mod tests {
    use super::{IndexService, scan_cached_for_test};
    use crate::browser::{AssetKind, Roots};
    use std::collections::HashMap;
    use std::sync::{Arc, OnceLock};
    use std::time::{Duration, Instant};

    const TEXTURE_GUID: &str = "11111111-1111-4111-8111-111111111111";
    const MATERIAL_GUID: &str = "22222222-2222-4222-8222-222222222222";
    const SCENE_GUID: &str = "33333333-3333-4333-8333-333333333333";

    fn diagnostic_root(tag: &str) -> (std::path::PathBuf, Roots) {
        let root = std::env::temp_dir().join(format!(
            "engine-index-diagnostics-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["assets", "scenes", "scripts"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let roots = Roots {
            project: root.clone(),
            assets: root.join("assets"),
            scripts: root.join("scripts"),
        };
        (root, roots)
    }

    fn problem<'a>(snapshot: &'a super::IndexSnapshot, rel: &str) -> Option<&'a str> {
        snapshot
            .entries
            .iter()
            .find(|entry| entry.rel == rel)
            .and_then(|entry| entry.problem.as_deref())
    }

    #[test]
    fn deleting_a_texture_adds_a_material_problem_without_changing_the_material_file() {
        let (root, roots) = diagnostic_root("stale-cache");
        let texture = roots.assets.join("wood.png");
        std::fs::write(&texture, b"png").unwrap();
        std::fs::write(
            roots.assets.join("wood.png.import.ron"),
            format!("(guid: \"{TEXTURE_GUID}\", usage: Color, max_extent: 2048)"),
        )
        .unwrap();
        let material = roots.assets.join("wood.mat.ron");
        let document = asset::Material {
            albedo: Some("wood.png".to_string()),
            ..asset::Material::white(MATERIAL_GUID)
        };
        asset::save_material(&material, &document).unwrap();
        let mut cache = HashMap::new();
        let first = scan_cached_for_test(&roots, &mut cache);
        assert_eq!(problem(&first, "assets/wood.mat.ron"), None);

        std::fs::remove_file(&texture).unwrap();
        let second = scan_cached_for_test(&roots, &mut cache);
        assert!(
            problem(&second, "assets/wood.mat.ron")
                .is_some_and(|text| text.contains("albedo missing")),
            "{:?}",
            problem(&second, "assets/wood.mat.ron")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn diagnostics_flag_broken_sidecars_scenes_and_meshes() {
        let (root, roots) = diagnostic_root("broken");
        std::fs::write(
            roots.assets.join("bad.png.import.ron"),
            "(guid: \"not-a-guid\", usage: Color, max_extent: 2048)",
        )
        .unwrap();
        std::fs::write(roots.assets.join("bad.png"), b"png").unwrap();
        std::fs::write(roots.assets.join("unreadable.png"), b"png").unwrap();
        std::fs::write(
            roots.assets.join("unreadable.png.import.ron"),
            "not ron at all",
        )
        .unwrap();
        std::fs::write(
            roots.assets.join("orm.png.import.ron"),
            format!(
                "(guid: \"{TEXTURE_GUID}\", usage: Orm, max_extent: 2048, ao: \"missing_ao.png\")"
            ),
        )
        .unwrap();
        std::fs::write(roots.assets.join("orm.png"), b"png").unwrap();
        std::fs::write(roots.assets.join("broken.mat.ron"), "not ron").unwrap();
        let missing_material = asset::Material {
            albedo: Some("absent.png".to_string()),
            ..asset::Material::white(MATERIAL_GUID)
        };
        asset::save_material(&roots.assets.join("missing.mat.ron"), &missing_material).unwrap();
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
                    material: "missing.mat.ron".to_string(),
                    source: None,
                }),
                camera: None,
                light: None,
                environment: None,
                collider: None,
                rigid_body: None,
                character: None,
                script: Some(asset::ScriptValue {
                    module: "door.luau".to_string(),
                }),
                extensions: Default::default(),
                prefab: None,
                audio_source: None,
                audio_listener: None,
                particle_emitter: None,
                animator: None,
                joint_attachment: None,
            }],
            materials: [(MATERIAL_GUID.to_string(), "missing.mat.ron".to_string())]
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
        std::fs::write(roots.assets.join("broken-guid.mesh"), b"mesh").unwrap();

        let snapshot = scan_cached_for_test(&roots, &mut HashMap::new());
        assert!(problem(&snapshot, "assets/bad.png").is_some());
        assert!(problem(&snapshot, "assets/unreadable.png").is_some());
        assert!(problem(&snapshot, "assets/orm.png").is_some());
        assert!(problem(&snapshot, "assets/broken.mat.ron").is_some());
        assert!(problem(&snapshot, "assets/missing.mat.ron").is_some());
        assert!(problem(&snapshot, "assets/broken-guid.mesh").is_some());
        let scene_problem = problem(&snapshot, "scenes/room.ron");
        assert!(scene_problem.is_some(), "{scene_problem:?}");
        assert!(
            scene_problem.unwrap().contains("script") || scene_problem.unwrap().contains("missing"),
            "{scene_problem:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn audio_sidecars_supply_the_guid_and_report_invalid_settings() {
        let (root, roots) = diagnostic_root("audio");
        let valid = roots.assets.join("hit.wav");
        std::fs::write(&valid, b"wav").unwrap();
        asset::write_audio_import_settings(
            &valid,
            &asset::AudioImportSettings {
                guid: "44444444-4444-4444-8444-444444444444".to_string(),
                normalize: false,
                loop_start: None,
                loop_end: None,
            },
        )
        .unwrap();
        std::fs::write(roots.assets.join("raw.ogg"), b"ogg").unwrap();
        assert!(!asset::audio_import_path(&roots.assets.join("raw.ogg")).exists());
        std::fs::write(roots.assets.join("broken.ogg"), b"ogg").unwrap();
        std::fs::write(
            roots.assets.join("broken.ogg.import.ron"),
            "(guid: \"not-a-guid\", normalize: false)",
        )
        .unwrap();

        let snapshot = scan_cached_for_test(&roots, &mut HashMap::new());
        let audio = snapshot
            .entries
            .iter()
            .find(|entry| entry.rel == "assets/hit.wav")
            .expect("wav is indexed");
        assert_eq!(audio.kind, AssetKind::Audio);
        assert_eq!(
            audio.id,
            Some(scene::AssetId::parse("44444444-4444-4444-8444-444444444444").unwrap())
        );
        assert_eq!(problem(&snapshot, "assets/hit.wav"), None);
        let raw = snapshot
            .entries
            .iter()
            .find(|entry| entry.rel == "assets/raw.ogg")
            .expect("raw audio is indexed");
        assert!(
            raw.id.is_some(),
            "a missing sidecar is created with a fresh guid"
        );
        assert_eq!(problem(&snapshot, "assets/raw.ogg"), None);
        assert!(asset::audio_import_path(&roots.assets.join("raw.ogg")).is_file());
        assert!(problem(&snapshot, "assets/broken.ogg").is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rig_and_animation_metadata_are_indexed_and_broken_clips_are_flagged() {
        let (root, roots) = diagnostic_root("animation-meta");
        let animation_dir = roots.assets.join("animation");
        std::fs::create_dir_all(&animation_dir).unwrap();
        std::fs::write(
            animation_dir.join("hero.rig.ron"),
            r#"(
                version: 1,
                guid: "11111111-1111-4111-8111-111111111111",
                name: "hero",
                joints: [
                    (name: "root", parent: None),
                    (name: "hips", parent: Some("root"), translation: [0.0, 1.0, 0.0]),
                ],
            )"#,
        )
        .unwrap();
        std::fs::write(
            animation_dir.join("run.anim.ron"),
            r#"(
                version: 1,
                guid: "22222222-2222-4222-8222-222222222222",
                name: "run",
                rig: "hero.rig.ron",
                duration: 1.5,
                events: [(time: 0.5, name: "step")],
                tracks: [],
            )"#,
        )
        .unwrap();
        std::fs::write(
            animation_dir.join("bad.anim.ron"),
            r#"(
                version: 1,
                guid: "33333333-3333-4333-8333-333333333333",
                name: "bad",
                rig: "missing.rig.ron",
                duration: 1.0,
                tracks: [],
            )"#,
        )
        .unwrap();

        let snapshot = scan_cached_for_test(&roots, &mut HashMap::new());
        let rig = snapshot
            .entries
            .iter()
            .find(|entry| entry.rel == "assets/animation/hero.rig.ron")
            .expect("rig is indexed");
        assert_eq!(rig.kind, AssetKind::Rig);
        assert_eq!(
            rig.id,
            Some(scene::AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap())
        );
        assert!(rig.detail.as_deref().unwrap().contains("2 joints"));
        assert_eq!(rig.problem, None);
        let clip = snapshot
            .entries
            .iter()
            .find(|entry| entry.rel == "assets/animation/run.anim.ron")
            .expect("animation is indexed");
        assert_eq!(clip.kind, AssetKind::Animation);
        let detail = clip.detail.as_deref().unwrap();
        assert!(detail.contains("2 joints"), "{detail}");
        assert!(detail.contains("1.50 s"), "{detail}");
        assert!(detail.contains("1 event"), "{detail}");
        assert_eq!(clip.problem, None);
        assert!(
            snapshot
                .entries
                .iter()
                .find(|entry| entry.rel == "assets/animation/bad.anim.ron")
                .and_then(|entry| entry.problem.as_deref())
                .is_some_and(|problem| problem.contains("rig missing"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_service_scans_roots_on_its_worker() {
        let root = std::env::temp_dir().join(format!("engine-index-async-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::create_dir_all(root.join("scripts")).unwrap();
        std::fs::write(
            root.join("assets/tile.png.import.ron"),
            format!(
                "(guid: \"{}\", usage: Color, max_extent: 2048)",
                "66666666-6666-4666-8666-666666666666"
            ),
        )
        .unwrap();
        std::fs::write(root.join("assets/tile.png"), b"png").unwrap();
        let roots = Roots {
            project: root.clone(),
            assets: root.join("assets"),
            scripts: root.join("scripts"),
        };
        let service = IndexService::new(Arc::new(OnceLock::new()));
        service.handle.set_roots(Some(roots));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut ready = None;
        while Instant::now() < deadline {
            if let Some(snapshot) = service.poll() {
                ready = Some(snapshot);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let ready = ready.expect("the background scan delivers a snapshot");
        let entry = ready
            .snapshot
            .entries
            .iter()
            .find(|entry| entry.rel == "assets/tile.png")
            .expect("the png is indexed");
        assert_eq!(entry.kind, AssetKind::Texture);
        assert!(entry.id.is_some());
        let _ = std::fs::remove_dir_all(&root);
    }
}



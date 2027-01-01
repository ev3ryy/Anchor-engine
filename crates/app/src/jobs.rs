use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use editor::browser::{MovePlan, Roots};
use scene::{AssetId, MeshData};

use crate::{App, refs};

pub(crate) type Wake = Arc<dyn Fn() + Send + Sync + 'static>;

pub(crate) enum Job {
    Recook {
        generation: u64,
        path: PathBuf,
    },
    ImportGltf {
        generation: u64,
        source: PathBuf,
        folder: PathBuf,
    },
    ImportFiles {
        generation: u64,
        roots: Roots,
        paths: Vec<PathBuf>,
        folder: PathBuf,
    },
    ReadMesh {
        generation: u64,
        entity: scene::Entity,
        id: AssetId,
        path: PathBuf,
    },
    LoadAudio {
        generation: u64,
        id: AssetId,
        source: PathBuf,
    },
    LoadAudioPreview {
        generation: u64,
        token: u64,
        source: PathBuf,
    },
    Duplicate {
        generation: u64,
        roots: Roots,
        sources: Vec<PathBuf>,
    },
    ApplyMoves {
        generation: u64,
        roots: Roots,
        plans: Vec<MovePlan>,
    },
    Delete {
        generation: u64,
        roots: Roots,
        paths: Vec<PathBuf>,
    },
}

impl Job {
    fn generation(&self) -> u64 {
        match self {
            Self::Recook { generation, .. }
            | Self::ImportGltf { generation, .. }
            | Self::ImportFiles { generation, .. }
            | Self::ReadMesh { generation, .. }
            | Self::LoadAudio { generation, .. }
            | Self::LoadAudioPreview { generation, .. }
            | Self::Duplicate { generation, .. }
            | Self::ApplyMoves { generation, .. }
            | Self::Delete { generation, .. } => *generation,
        }
    }
}

pub(crate) enum Done {
    Recook {
        generation: u64,
        path: PathBuf,
        result: Result<String, String>,
    },
    ImportedGltf {
        generation: u64,
        scene: PathBuf,
        result: Result<Vec<String>, String>,
    },
    ImportedFiles {
        generation: u64,
        folder: PathBuf,
        copied: usize,
        renamed: usize,
        scenes: Vec<PathBuf>,
        warnings: Vec<String>,
        failed: Vec<String>,
    },
    MeshLoaded {
        generation: u64,
        entity: scene::Entity,
        id: AssetId,
        path: PathBuf,
        result: Result<MeshData, String>,
    },
    AudioLoaded {
        generation: u64,
        id: AssetId,
        source: PathBuf,
        result: Result<crate::sounds::LoadedAudio, String>,
    },
    AudioPreviewLoaded {
        generation: u64,
        token: u64,
        source: PathBuf,
        result: Result<crate::sounds::LoadedAudio, String>,
    },
    Duplicated {
        generation: u64,
        result: Result<Vec<PathBuf>, String>,
    },
    Moved {
        generation: u64,
        change_map: HashMap<String, PathBuf>,
        rewritten: Vec<PathBuf>,
        moved: Vec<(PathBuf, PathBuf)>,
        warnings: Vec<String>,
    },
    Deleted {
        generation: u64,
        result: Result<Vec<PathBuf>, String>,
    },
    Failed {
        generation: u64,
        message: String,
    },
}

#[derive(Debug)]
pub(crate) struct MoveOutcome {
    pub change_map: HashMap<String, PathBuf>,
    pub rewritten: Vec<PathBuf>,
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct JobProgress {
    pub current: usize,
    pub total: usize,
    pub file: String,
}

type ProgressSlot = Arc<Mutex<Option<JobProgress>>>;

pub(crate) struct Jobs {
    tx: Sender<Job>,
    import_tx: Sender<Job>,
    done: Receiver<Done>,
    progress: ProgressSlot,
}

impl Jobs {
    pub(crate) fn new(wake: Wake) -> Self {
        let (job_tx, job_rx) = mpsc::channel();
        let (import_tx, import_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let progress: ProgressSlot = Arc::new(Mutex::new(None));
        for (name, jobs) in [("asset-jobs", job_rx), ("asset-import", import_rx)] {
            let done_tx = done_tx.clone();
            let wake = Arc::clone(&wake);
            let progress = Arc::clone(&progress);
            let spawned = std::thread::Builder::new()
                .name(name.to_string())
                .spawn(move || worker(jobs, done_tx, wake, progress));
            if let Err(err) = spawned {
                eprintln!("failed to start the {name} worker: {err}");
            }
        }
        Self {
            tx: job_tx,
            import_tx,
            done: done_rx,
            progress,
        }
    }

    pub(crate) fn submit(&self, job: Job) -> Result<(), String> {
        let sender = if matches!(job, Job::ImportFiles { .. }) {
            &self.import_tx
        } else {
            &self.tx
        };
        sender
            .send(job)
            .map_err(|_| "the asset job worker is not running".to_string())
    }

    pub(crate) fn poll(&self) -> Vec<Done> {
        let mut done = Vec::new();
        while let Ok(item) = self.done.try_recv() {
            done.push(item);
        }
        done
    }

    pub(crate) fn progress(&self) -> Option<JobProgress> {
        self.progress.lock().ok().and_then(|slot| slot.clone())
    }
}

fn set_progress(progress: &ProgressSlot, value: Option<JobProgress>) {
    if let Ok(mut slot) = progress.lock() {
        *slot = value;
    }
}

fn worker(jobs: Receiver<Job>, done: Sender<Done>, wake: Wake, progress: ProgressSlot) {
    for job in jobs {
        let generation = job.generation();
        let finished =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(job, &progress, &wake)))
                .unwrap_or_else(|_| Done::Failed {
                    generation,
                    message: "asset job panicked".to_string(),
                });
        set_progress(&progress, None);
        let sent = done.send(finished).is_ok();
        wake();
        if !sent {
            return;
        }
    }
}

fn run(job: Job, progress: &ProgressSlot, wake: &Wake) -> Done {
    match job {
        Job::Recook { generation, path } => {
            let _guard = asset::lock_file_ops();
            let result = recook_asset(&path).map_err(|err| err.to_string());
            Done::Recook {
                generation,
                path,
                result,
            }
        }
        Job::ImportGltf {
            generation,
            source,
            folder,
        } => {
            let _guard = asset::lock_file_ops();
            match asset::import_model(&source, &folder) {
                Ok(report) => {
                    let mut warnings = report.warnings;
                    cook_imported_animation(&folder, &mut warnings);
                    Done::ImportedGltf {
                        generation,
                        scene: report.scene,
                        result: Ok(warnings),
                    }
                }
                Err(err) => Done::ImportedGltf {
                    generation,
                    scene: PathBuf::new(),
                    result: Err(err.to_string()),
                },
            }
        }
        Job::ImportFiles {
            generation,
            roots,
            paths,
            folder,
        } => {
            let slot = Arc::clone(progress);
            let report = |current: usize, total: usize, file: &str| {
                set_progress(
                    &slot,
                    Some(JobProgress {
                        current,
                        total,
                        file: file.to_string(),
                    }),
                );
                wake();
            };
            match import_files(&roots, &paths, &folder, &report) {
                Ok(outcome) => Done::ImportedFiles {
                    generation,
                    folder,
                    copied: outcome.copied,
                    renamed: outcome.renamed,
                    scenes: outcome.scenes,
                    warnings: outcome.warnings,
                    failed: outcome.failed,
                },
                Err(err) => Done::Failed {
                    generation,
                    message: format!("Import failed: {err}"),
                },
            }
        }
        Job::ReadMesh {
            generation,
            entity,
            id,
            path,
        } => {
            let result = asset::read_mesh(&path).map_err(|err| err.to_string());
            Done::MeshLoaded {
                generation,
                entity,
                id,
                path,
                result,
            }
        }
        Job::LoadAudio {
            generation,
            id,
            source,
        } => {
            let _guard = asset::lock_file_ops();
            let result = crate::sounds::load_audio(&source);
            Done::AudioLoaded {
                generation,
                id,
                source,
                result,
            }
        }
        Job::LoadAudioPreview {
            generation,
            token,
            source,
        } => {
            let _guard = asset::lock_file_ops();
            let result = crate::sounds::load_audio_preview(&source);
            Done::AudioPreviewLoaded {
                generation,
                token,
                source,
                result,
            }
        }
        Job::Duplicate {
            generation,
            roots,
            sources,
        } => Done::Duplicated {
            generation,
            result: duplicate_assets(&roots, &sources),
        },
        Job::ApplyMoves {
            generation,
            roots,
            plans,
        } => match apply_moves(&roots, &plans) {
            Ok(outcome) => Done::Moved {
                generation,
                change_map: outcome.change_map,
                rewritten: outcome.rewritten,
                moved: outcome.moved,
                warnings: outcome.warnings,
            },
            Err(err) => Done::Failed {
                generation,
                message: format!("Move failed: {err}"),
            },
        },
        Job::Delete {
            generation,
            roots,
            paths,
        } => Done::Deleted {
            generation,
            result: delete_paths(&roots, &paths),
        },
    }
}

fn recook_asset(path: &Path) -> Result<String, asset::Error> {
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("");
    if name.ends_with(".rig.ron") {
        asset::rig::ensure_cooked(path).map(|cooked| cooked.id.canonical())
    } else if name.ends_with(".anim.ron") {
        asset::animation::ensure_cooked(path).map(|cooked| cooked.id.canonical())
    } else if name.ends_with(".particle.ron") {
        asset::particle::ensure_cooked(path).map(|cooked| cooked.id.canonical())
    } else {
        asset::ensure_cooked(path).map(|cooked| cooked.id.canonical())
    }
}

fn cook_imported_animation(folder: &Path, warnings: &mut Vec<String>) {
    let directory = folder.join("animation");
    let Ok(entries) = fs::read_dir(&directory) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("");
        let result = if name.ends_with(".rig.ron") {
            asset::rig::ensure_cooked(&path).map(|_| ())
        } else if name.ends_with(".anim.ron") {
            asset::animation::ensure_cooked(&path).map(|_| ())
        } else {
            continue;
        };
        if let Err(err) = result {
            warnings.push(format!("{}: {err}", path.display()));
        }
    }
}

fn allowed_roots(roots: &editor::browser::Roots) -> Vec<PathBuf> {
    [&roots.project, &roots.assets, &roots.scripts]
        .into_iter()
        .filter(|root| !root.as_os_str().is_empty())
        .map(|root| asset::lexical_absolute(root))
        .collect()
}

fn forbidden_component(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "target" | "src" | "cooked" | "node_modules" | ".git" | ".idea" | ".vscode"
        )
}

fn has_forbidden_segment(path: &Path, root: &Path) -> bool {
    let path_key = asset::path_key(path);
    let root_key = asset::path_key(root);
    let rest = if path_key == root_key {
        ""
    } else if let Some(rest) = path_key.strip_prefix(&root_key) {
        rest.trim_start_matches('/')
    } else {
        return false;
    };
    rest.split('/').any(forbidden_component)
}

fn ensure_within(roots: &editor::browser::Roots, path: &Path) -> Result<PathBuf, String> {
    let abs = asset::lexical_absolute(path);
    let allowed = allowed_roots(roots);
    let matched = allowed.iter().any(|root| asset::is_within(&abs, root));
    if !matched {
        return Err(format!("{} is outside the project folders", abs.display()));
    }
    if abs.exists()
        && let Ok(canonical) = fs::canonicalize(&abs)
    {
        let canonical_ok = allowed.iter().any(|root| {
            fs::canonicalize(root)
                .is_ok_and(|canonical_root| asset::is_within(&canonical, &canonical_root))
        });
        if !canonical_ok {
            return Err(format!(
                "{} resolves outside the project folders",
                abs.display()
            ));
        }
    }
    Ok(abs)
}

fn ensure_allowed(roots: &editor::browser::Roots, path: &Path) -> Result<PathBuf, String> {
    let abs = ensure_within(roots, path)?;
    let allowed = allowed_roots(roots);
    let matched_root = allowed.iter().find(|root| asset::is_within(&abs, root));
    if let Some(root) = matched_root
        && has_forbidden_segment(&abs, root)
    {
        return Err(format!("{} is inside a skipped folder", abs.display()));
    }
    if abs.exists()
        && let Ok(canonical) = fs::canonicalize(&abs)
    {
        let forbidden = allowed.iter().any(|root| {
            fs::canonicalize(root).is_ok_and(|canonical_root| {
                asset::is_within(&canonical, &canonical_root)
                    && has_forbidden_segment(&canonical, &canonical_root)
            })
        });
        if forbidden {
            return Err(format!("{} is inside a skipped folder", abs.display()));
        }
    }
    Ok(abs)
}

#[derive(Debug, Default)]
pub(crate) struct ImportOutcome {
    pub copied: usize,
    pub renamed: usize,
    pub failed: Vec<String>,
    pub warnings: Vec<String>,
    pub scenes: Vec<PathBuf>,
}

enum ImportAction {
    Copy {
        source: PathBuf,
        destination: PathBuf,
        kind: Option<editor::browser::AssetKind>,
        renamed: bool,
    },
    Model {
        source: PathBuf,
        folder: PathBuf,
    },
}

#[derive(Default)]
struct ImportPlan {
    dirs: Vec<(PathBuf, bool)>,
    actions: Vec<ImportAction>,
}

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn split_import_name(name: &str, is_dir: bool) -> (String, String) {
    if is_dir {
        return (name.to_string(), String::new());
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    if stem.is_empty() {
        return (name.to_string(), String::new());
    }
    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) => (stem.to_string(), format!(".{ext}")),
        None => (name.to_string(), String::new()),
    }
}

fn unique_import_destination(
    directory: &Path,
    name: &str,
    is_dir: bool,
    reserved: &mut HashSet<String>,
) -> (PathBuf, bool) {
    let (stem, suffix) = split_import_name(name, is_dir);
    let mut index = 1u64;
    loop {
        let candidate_name = if index == 1 {
            name.to_string()
        } else if is_dir {
            format!("{stem}-{index}")
        } else {
            format!("{stem}-{index}{suffix}")
        };
        let candidate = directory.join(&candidate_name);
        let key = asset::path_key(&candidate);
        if !reserved.contains(&key) && !path_exists(&candidate) {
            reserved.insert(key);
            return (candidate, candidate_name != name);
        }
        index += 1;
    }
}

fn plan_import_directory(
    source_dir: &Path,
    destination_dir: &Path,
    plan: &mut ImportPlan,
    reserved: &mut HashSet<String>,
    outcome: &mut ImportOutcome,
) {
    let listing = match fs::read_dir(source_dir) {
        Ok(listing) => listing,
        Err(err) => {
            outcome
                .failed
                .push(format!("{}: {err}", source_dir.display()));
            return;
        }
    };
    let mut children: Vec<PathBuf> = listing.flatten().map(|entry| entry.path()).collect();
    children.sort();
    for path in children {
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) => {
                outcome.failed.push(format!("{}: {err}", path.display()));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if meta.is_dir() {
            if forbidden_component(&name) {
                continue;
            }
            let (destination, renamed) =
                unique_import_destination(destination_dir, &name, true, reserved);
            plan.dirs.push((destination.clone(), renamed));
            plan_import_directory(&path, &destination, plan, reserved, outcome);
        } else if meta.is_file() {
            if name.starts_with('.') || name.ends_with(".import.ron") || forbidden_component(&name)
            {
                continue;
            }
            let kind = editor::browser::AssetKind::from_path(Path::new(&name));
            if kind == Some(editor::browser::AssetKind::Model) {
                plan.actions.push(ImportAction::Model {
                    source: path,
                    folder: destination_dir.to_path_buf(),
                });
            } else {
                let (destination, renamed) =
                    unique_import_destination(destination_dir, &name, false, reserved);
                plan.actions.push(ImportAction::Copy {
                    source: path,
                    destination,
                    kind,
                    renamed,
                });
            }
        }
    }
}

pub(crate) fn import_files(
    roots: &editor::browser::Roots,
    paths: &[PathBuf],
    folder: &Path,
    progress: &dyn Fn(usize, usize, &str),
) -> Result<ImportOutcome, String> {
    use editor::browser::AssetKind;
    let _guard = asset::lock_file_ops();
    let folder = ensure_allowed(roots, folder)?;
    if folder.exists() {
        let meta =
            fs::symlink_metadata(&folder).map_err(|err| format!("{}: {err}", folder.display()))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!("{} is not a folder", folder.display()));
        }
    }
    let mut outcome = ImportOutcome::default();
    let mut reserved = HashSet::new();
    let mut plan = ImportPlan::default();
    for source in paths {
        let source = asset::lexical_absolute(source);
        let Some(name) = source
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
        else {
            outcome
                .failed
                .push(format!("{}: invalid file name", source.display()));
            continue;
        };
        let meta = match fs::symlink_metadata(&source) {
            Ok(meta) => meta,
            Err(err) => {
                outcome.failed.push(format!("{}: {err}", source.display()));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            outcome.failed.push(format!(
                "{}: symbolic links are not imported",
                source.display()
            ));
            continue;
        }
        if meta.is_dir() {
            if forbidden_component(&name) {
                outcome
                    .warnings
                    .push(format!("{}: skipped folder", source.display()));
                continue;
            }
            if asset::is_within(&folder, &source) {
                return Err(format!(
                    "cannot import a folder into itself: {}",
                    source.display()
                ));
            }
            let direct = folder.join(&name);
            if asset::path_key(&direct) == asset::path_key(&source) {
                continue;
            }
            let (destination, renamed) =
                unique_import_destination(&folder, &name, true, &mut reserved);
            plan.dirs.push((destination.clone(), renamed));
            plan_import_directory(
                &source,
                &destination,
                &mut plan,
                &mut reserved,
                &mut outcome,
            );
        } else if meta.is_file() {
            if name.starts_with('.') || name.ends_with(".import.ron") {
                continue;
            }
            let direct = folder.join(&name);
            if asset::path_key(&direct) == asset::path_key(&source) {
                continue;
            }
            let kind = AssetKind::from_path(Path::new(&name));
            if kind == Some(AssetKind::Model) {
                plan.actions.push(ImportAction::Model {
                    source,
                    folder: folder.clone(),
                });
            } else {
                let (destination, renamed) =
                    unique_import_destination(&folder, &name, false, &mut reserved);
                plan.actions.push(ImportAction::Copy {
                    source,
                    destination,
                    kind,
                    renamed,
                });
            }
        } else {
            outcome.failed.push(format!(
                "{}: not a regular file or folder",
                source.display()
            ));
        }
    }
    if !plan.actions.is_empty() || !plan.dirs.is_empty() {
        if !folder.exists() {
            fs::create_dir_all(&folder).map_err(|err| format!("{}: {err}", folder.display()))?;
        }
    }
    for (directory, renamed) in &plan.dirs {
        fs::create_dir_all(directory).map_err(|err| format!("{}: {err}", directory.display()))?;
        if *renamed {
            outcome.renamed += 1;
        }
    }
    let total = plan.actions.len();
    for (index, action) in plan.actions.into_iter().enumerate() {
        let source = match &action {
            ImportAction::Copy { source, .. } | ImportAction::Model { source, .. } => source,
        };
        progress(index + 1, total, &source.display().to_string());
        match action {
            ImportAction::Copy {
                source,
                destination,
                kind,
                renamed,
            } => match copy_new(&source, &destination) {
                Ok(()) => {
                    outcome.copied += 1;
                    if renamed {
                        outcome.renamed += 1;
                    }
                    let prepared = match kind {
                        Some(AssetKind::Texture) => {
                            asset::prepare_texture(&destination, asset::TextureUsage::Color)
                                .map(|_| ())
                        }
                        Some(AssetKind::Hdri) => asset::prepare_hdri(&destination).map(|_| ()),
                        Some(AssetKind::Audio) => asset::prepare_audio(&destination).map(|_| ()),
                        _ => Ok(()),
                    };
                    if let Err(err) = prepared {
                        outcome
                            .failed
                            .push(format!("{}: {err}", destination.display()));
                    }
                }
                Err(err) => outcome.failed.push(err),
            },
            ImportAction::Model { source, folder } => match asset::import_model(&source, &folder) {
                Ok(report) => {
                    outcome.copied += 1;
                    outcome.scenes.push(report.scene);
                    outcome.warnings.extend(report.warnings);
                    cook_imported_animation(&folder, &mut outcome.warnings);
                }
                Err(err) => outcome.failed.push(format!("{}: {err}", source.display())),
            },
        }
    }
    Ok(outcome)
}

pub(crate) fn create_folder(
    roots: &editor::browser::Roots,
    parent: &Path,
) -> Result<PathBuf, String> {
    let _guard = asset::lock_file_ops();
    let parent = ensure_allowed(roots, parent)?;
    let assets = asset::lexical_absolute(&roots.assets);
    let scripts = asset::lexical_absolute(&roots.scripts);
    if !parent.exists() {
        if parent == assets || parent == scripts {
            fs::create_dir_all(&parent).map_err(|err| format!("{}: {err}", parent.display()))?;
        } else {
            return Err(format!("folder does not exist: {}", parent.display()));
        }
    }
    if !parent.is_dir() {
        return Err(format!("not a folder: {}", parent.display()));
    }
    let mut reserved = HashSet::new();
    let target = asset::unique_name(&parent, "new_folder", "", &mut reserved);
    fs::create_dir(&target).map_err(|err| format!("{}: {err}", target.display()))?;
    Ok(target)
}

pub(crate) fn create_asset(
    roots: &editor::browser::Roots,
    folder: &Path,
    kind: editor::browser::AssetKind,
) -> Result<PathBuf, String> {
    use editor::browser::AssetKind;
    let _guard = asset::lock_file_ops();
    let folder = ensure_allowed(roots, folder)?;
    match kind {
        AssetKind::Material
        | AssetKind::Scene
        | AssetKind::Prefab
        | AssetKind::Particle
        | AssetKind::Rig
        | AssetKind::Animation => {}
        AssetKind::Script => {
            let scripts = asset::lexical_absolute(&roots.scripts);
            if !asset::is_within(&folder, &scripts) {
                return Err(format!(
                    "{} is outside the scripts folder",
                    folder.display()
                ));
            }
        }
        _ => return Err("this asset kind cannot be created from the browser".to_string()),
    }
    if !folder.exists() {
        let assets = asset::lexical_absolute(&roots.assets);
        let scripts = asset::lexical_absolute(&roots.scripts);
        let scenes = asset::lexical_absolute(&roots.project.join("scenes"));
        let default_root = match kind {
            AssetKind::Material
            | AssetKind::Prefab
            | AssetKind::Particle
            | AssetKind::Rig
            | AssetKind::Animation => folder == assets,
            AssetKind::Script => folder == scripts,
            AssetKind::Scene => folder == scenes,
            _ => false,
        };
        if default_root {
            fs::create_dir_all(&folder).map_err(|err| format!("{}: {err}", folder.display()))?;
        } else {
            return Err(format!("folder does not exist: {}", folder.display()));
        }
    }
    if !folder.is_dir() {
        return Err(format!("not a folder: {}", folder.display()));
    }
    let (stem, suffix) = match kind {
        AssetKind::Material => ("new_material", ".mat.ron"),
        AssetKind::Particle => ("new_particle", ".particle.ron"),
        AssetKind::Rig => ("new_rig", ".rig.ron"),
        AssetKind::Animation => ("new_animation", ".anim.ron"),
        AssetKind::Script => ("new_script", ".luau"),
        AssetKind::Scene => ("new_scene", ".ron"),
        AssetKind::Prefab => ("new_prefab", ".prefab.ron"),
        _ => return Err("this asset kind cannot be created from the browser".to_string()),
    };
    let mut reserved = HashSet::new();
    let path = asset::unique_name(&folder, stem, suffix, &mut reserved);
    match kind {
        AssetKind::Material => {
            let document = asset::Material::white(asset::new_guid());
            asset::save_material(&path, &document).map_err(|err| err.to_string())?;
        }
        AssetKind::Particle => {
            let template = format!(
                r#"(
    version: 1,
    guid: "{}",
    simulation: gpu,
    deterministic: false,
    budget: (priority: 0),
    blend: alpha,
    render: billboard,
    lighting: unlit,
    texture: "textures/smoke.png",
    atlas: (columns: 1, rows: 1, count: 1),
    soft_distance: 0.0,
    collision_layers: [world, prop],
    emitters: [(
        name: "smoke",
        max_particles: 256,
        spawn: (rate: 60.0, bursts: [], duration: 1.0, loop: true, delay: 0.0),
        shape: (kind: sphere, radius: 0.1, surface: false),
        velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 20.0, speed: [0.5, 1.0]),
        lifetime: (0.8, 1.2),
        size: [(0.0, 0.15), (0.3, 0.35), (1.0, 0.1)],
        color: [(0.0, [0.8, 0.8, 0.8, 1.0]), (1.0, [0.25, 0.25, 0.25, 0.0])],
        rotation: (0.0, 0.0),
        frame: random,
        modules: [gravity(scale: 0.02), drag(linear: 0.4)],
        events: []
    )]
)"#,
                asset::new_guid()
            );
            asset::write_atomic(&path, template.as_bytes())
                .map_err(|err| format!("{}: {err}", path.display()))?;
        }
        AssetKind::Rig => {
            let document = new_rig_document("new_rig");
            asset::save_rig(&path, &document).map_err(|err| err.to_string())?;
        }
        AssetKind::Animation => {
            let rig_path = match find_existing_rig(&roots.project) {
                Some(rig) => rig,
                None => {
                    let rig_path = asset::unique_name(&folder, "new_rig", ".rig.ron", &mut reserved);
                    let document = new_rig_document("new_rig");
                    asset::save_rig(&rig_path, &document).map_err(|err| err.to_string())?;
                    rig_path
                }
            };
            let rig_relative = asset::relative_to(&rig_path, &folder);
            let document = animation::ClipDocument {
                version: animation::CLIP_DOCUMENT_VERSION,
                guid: asset::new_guid(),
                name: "new_animation".to_string(),
                rig: rig_relative,
                duration: 1.0,
                looping: animation::Looping::Loop,
                root_motion: animation::RootMotionMode::None,
                additive: false,
                additive_reference: None,
                bake: animation::BakeDocument::default(),
                events: Vec::new(),
                tracks: Vec::new(),
            };
            let text =
                asset::animation::format_clip(&document).map_err(|err| err.to_string())?;
            asset::write_atomic(&path, text.as_bytes())
                .map_err(|err| format!("{}: {err}", path.display()))?;
        }
        AssetKind::Script => {
            let template = "--!strict\nlocal Script = {}\nreturn Script\n";
            asset::write_atomic(&path, template.as_bytes())
                .map_err(|err| format!("{}: {err}", path.display()))?;
        }
        AssetKind::Scene => {
            let document = asset::Document {
                guid: asset::new_guid(),
                nodes: Vec::new(),
                materials: Default::default(),
                meshes: Default::default(),
                game_camera: None,
                sounds: Default::default(),
                particles: Default::default(),
                rigs: Default::default(),
                animations: Default::default(),
            };
            let text = asset::format_document(&document).map_err(|err| err.to_string())?;
            asset::write_atomic(&path, text.as_bytes())
                .map_err(|err| format!("{}: {err}", path.display()))?;
        }
        AssetKind::Prefab => {
            let document = asset::Document {
                guid: asset::new_guid(),
                nodes: vec![asset::Node {
                    id: 1,
                    parent: None,
                    name: Some("Root".to_string()),
                    transform: Default::default(),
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
                    extensions: Default::default(),
                    prefab: None,
                }],
                materials: Default::default(),
                meshes: Default::default(),
                game_camera: None,
                sounds: Default::default(),
                particles: Default::default(),
                rigs: Default::default(),
                animations: Default::default(),
            };
            let text = asset::format_document(&document).map_err(|err| err.to_string())?;
            asset::write_atomic(&path, text.as_bytes())
                .map_err(|err| format!("{}: {err}", path.display()))?;
        }
        _ => return Err("this asset kind cannot be created from the browser".to_string()),
    }
    Ok(path)
}

fn new_rig_document(name: &str) -> animation::RigDocument {
    animation::RigDocument {
        version: animation::RIG_DOCUMENT_VERSION,
        guid: asset::new_guid(),
        name: name.to_string(),
        joints: vec![animation::JointDocument {
            name: "root".to_string(),
            parent: None,
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }],
    }
}

fn find_existing_rig(root: &Path) -> Option<PathBuf> {
    fn walk(directory: &Path) -> Option<PathBuf> {
        let mut children: Vec<PathBuf> = std::fs::read_dir(directory)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .collect();
        children.sort();
        for path in children {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if allowed_rig_scan_dir(&name)
                    && let Some(found) = walk(&path)
                {
                    return Some(found);
                }
            } else if meta.is_file() && name.ends_with(".rig.ron") {
                return Some(path);
            }
        }
        None
    }
    fn allowed_rig_scan_dir(name: &str) -> bool {
        !name.starts_with('.')
            && !matches!(
                name,
                "target" | "src" | "cooked" | "node_modules" | ".git" | ".idea" | ".vscode"
            )
    }
    walk(root)
}

enum DuplicateOp {
    Material {
        to: PathBuf,
        material: asset::Material,
    },
    Texture {
        from: PathBuf,
        to: PathBuf,
        settings: Option<asset::ImportSettings>,
    },
    Audio {
        from: PathBuf,
        to: PathBuf,
        settings: Option<asset::AudioImportSettings>,
    },
    Scene {
        to: PathBuf,
        text: String,
    },
    Particle {
        to: PathBuf,
        text: String,
    },
    Mesh {
        from: PathBuf,
        to: PathBuf,
    },
    Script {
        from: PathBuf,
        to: PathBuf,
    },
    Model {
        from: PathBuf,
        to: PathBuf,
    },
}

impl DuplicateOp {
    fn to(&self) -> &Path {
        match self {
            Self::Material { to, .. }
            | Self::Texture { to, .. }
            | Self::Audio { to, .. }
            | Self::Scene { to, .. }
            | Self::Particle { to, .. }
            | Self::Mesh { to, .. }
            | Self::Script { to, .. }
            | Self::Model { to, .. } => to,
        }
    }
}

fn pick_unique(
    directory: &Path,
    stem: &str,
    suffix: &str,
    reserved: &mut HashSet<String>,
    check_sidecar: bool,
) -> PathBuf {
    let mut index = 1u64;
    loop {
        let name = if index == 1 {
            format!("{stem}{suffix}")
        } else {
            format!("{stem}_{index}{suffix}")
        };
        let candidate = directory.join(name);
        let key = asset::path_key(&candidate);
        let sidecar = asset::texture_import_path(&candidate);
        let sidecar_key = asset::path_key(&sidecar);
        let sidecar_free =
            !check_sidecar || (!sidecar.exists() && !reserved.contains(&sidecar_key));
        if !candidate.exists() && !reserved.contains(&key) && sidecar_free {
            reserved.insert(key);
            if check_sidecar {
                reserved.insert(sidecar_key);
            }
            return candidate;
        }
        index += 1;
    }
}

fn pick_unique_audio(
    directory: &Path,
    stem: &str,
    suffix: &str,
    reserved: &mut HashSet<String>,
) -> PathBuf {
    let mut index = 1u64;
    loop {
        let name = if index == 1 {
            format!("{stem}{suffix}")
        } else {
            format!("{stem}_{index}{suffix}")
        };
        let candidate = directory.join(name);
        let key = asset::path_key(&candidate);
        let sidecar = asset::audio_import_path(&candidate);
        let sidecar_key = asset::path_key(&sidecar);
        if !candidate.exists()
            && !reserved.contains(&key)
            && !sidecar.exists()
            && !reserved.contains(&sidecar_key)
        {
            reserved.insert(key);
            reserved.insert(sidecar_key);
            return candidate;
        }
        index += 1;
    }
}

fn copy_new(from: &Path, to: &Path) -> Result<(), String> {
    let mut source = fs::File::open(from).map_err(|err| format!("{}: {err}", from.display()))?;
    let mut target = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(|err| format!("{}: {err}", to.display()))?;
    if let Err(err) = io::copy(&mut source, &mut target) {
        drop(target);
        let _ = fs::remove_file(to);
        return Err(format!("{}: {err}", to.display()));
    }
    Ok(())
}

pub(crate) fn duplicate_assets(
    roots: &editor::browser::Roots,
    sources: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    use editor::browser::AssetKind;
    let _guard = asset::lock_file_ops();
    if sources.is_empty() {
        return Err("no assets selected to duplicate".to_string());
    }
    let scripts = asset::lexical_absolute(&roots.scripts);
    let mut reserved = HashSet::new();
    let mut ops = Vec::new();
    for source in sources {
        let from = asset::lexical_absolute(source);
        let meta =
            fs::symlink_metadata(&from).map_err(|err| format!("{}: {err}", from.display()))?;
        if !meta.is_file() {
            return Err(format!("{}: not a file", from.display()));
        }
        let name = from
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("{}: invalid file name", from.display()))?;
        if forbidden_component(name) {
            return Err(format!("{}: hidden or skipped file", from.display()));
        }
        let kind = AssetKind::from_path(&from)
            .ok_or_else(|| format!("{}: not an asset", from.display()))?;
        let directory = from
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        ensure_allowed(roots, &directory)?;
        if kind == AssetKind::Script && !asset::is_within(&directory, &scripts) {
            return Err(format!("{} is outside the scripts folder", from.display()));
        }
        let to = match kind {
            AssetKind::Material => {
                let stem = name.strip_suffix(".mat.ron").unwrap_or(name);
                let to = pick_unique(
                    &directory,
                    &format!("{stem}-copy"),
                    ".mat.ron",
                    &mut reserved,
                    false,
                );
                let mut document = asset::load_material(&from).map_err(|err| err.to_string())?;
                document.guid = asset::new_guid();
                ops.push(DuplicateOp::Material {
                    to: to.clone(),
                    material: document,
                });
                to
            }
            AssetKind::Texture | AssetKind::Hdri => {
                let stem = from
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or(name);
                let suffix = from
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| format!(".{ext}"))
                    .unwrap_or_default();
                let to = pick_unique(
                    &directory,
                    &format!("{stem}-copy"),
                    &suffix,
                    &mut reserved,
                    true,
                );
                let settings = asset::read_import_settings(&from)
                    .map_err(|err| format!("{}: {err}", from.display()))?
                    .map(|mut settings| {
                        settings.guid = asset::new_guid();
                        settings
                    });
                ops.push(DuplicateOp::Texture {
                    from: from.clone(),
                    to: to.clone(),
                    settings,
                });
                to
            }
            AssetKind::Audio => {
                let stem = from
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or(name);
                let suffix = from
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| format!(".{ext}"))
                    .unwrap_or_default();
                let to =
                    pick_unique_audio(&directory, &format!("{stem}-copy"), &suffix, &mut reserved);
                let settings = asset::read_audio_import_settings(&from)
                    .map_err(|err| format!("{}: {err}", from.display()))?
                    .map(|mut settings| {
                        settings.guid = asset::new_guid();
                        settings
                    });
                ops.push(DuplicateOp::Audio {
                    from: from.clone(),
                    to: to.clone(),
                    settings,
                });
                to
            }
            AssetKind::Particle => {
                let stem = name.strip_suffix(".particle.ron").unwrap_or(name);
                let to = pick_unique(
                    &directory,
                    &format!("{stem}-copy"),
                    ".particle.ron",
                    &mut reserved,
                    false,
                );
                let text = fs::read_to_string(&from)
                    .map_err(|err| format!("{}: {err}", from.display()))?;
                let mut document =
                    asset::particle::parse_effect(&text).map_err(|err| err.to_string())?;
                document.guid = asset::new_guid();
                let text =
                    asset::particle::format_effect(&document).map_err(|err| err.to_string())?;
                ops.push(DuplicateOp::Particle {
                    to: to.clone(),
                    text,
                });
                to
            }
            AssetKind::Rig => {
                let stem = name.strip_suffix(".rig.ron").unwrap_or(name);
                let to = pick_unique(
                    &directory,
                    &format!("{stem}-copy"),
                    ".rig.ron",
                    &mut reserved,
                    false,
                );
                let mut document = asset::rig::load_rig(&from).map_err(|err| err.to_string())?;
                document.guid = asset::new_guid();
                let text = asset::rig::format_rig(&document).map_err(|err| err.to_string())?;
                ops.push(DuplicateOp::Particle {
                    to: to.clone(),
                    text,
                });
                to
            }
            AssetKind::Animation => {
                let stem = name.strip_suffix(".anim.ron").unwrap_or(name);
                let to = pick_unique(
                    &directory,
                    &format!("{stem}-copy"),
                    ".anim.ron",
                    &mut reserved,
                    false,
                );
                let mut document =
                    asset::animation::load_clip(&from).map_err(|err| err.to_string())?;
                document.guid = asset::new_guid();
                let text =
                    asset::animation::format_clip(&document).map_err(|err| err.to_string())?;
                ops.push(DuplicateOp::Particle {
                    to: to.clone(),
                    text,
                });
                to
            }
            AssetKind::Scene | AssetKind::Prefab => {
                let suffix = if kind == AssetKind::Prefab {
                    ".prefab.ron"
                } else {
                    ".ron"
                };
                let stem = name.strip_suffix(suffix).unwrap_or(name);
                let to = pick_unique(
                    &directory,
                    &format!("{stem}-copy"),
                    suffix,
                    &mut reserved,
                    false,
                );
                let text = fs::read_to_string(&from)
                    .map_err(|err| format!("{}: {err}", from.display()))?;
                let mut document = asset::parse_document(&text).map_err(|err| err.to_string())?;
                document.guid = asset::new_guid();
                let text = asset::format_document(&document).map_err(|err| err.to_string())?;
                ops.push(DuplicateOp::Scene {
                    to: to.clone(),
                    text,
                });
                to
            }
            AssetKind::Mesh => {
                let stem = from
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .ok_or_else(|| format!("mesh guid: {}", from.display()))?;
                if AssetId::parse(stem).is_none() {
                    return Err(format!("mesh guid: {}", from.display()));
                }
                let mut to = directory.join(format!("{}.mesh", asset::new_guid()));
                while to.exists() || reserved.contains(&asset::path_key(&to)) {
                    to = directory.join(format!("{}.mesh", asset::new_guid()));
                }
                reserved.insert(asset::path_key(&to));
                ops.push(DuplicateOp::Mesh {
                    from: from.clone(),
                    to: to.clone(),
                });
                to
            }
            AssetKind::Script => {
                let stem = from
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or(name);
                let suffix = from
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| format!(".{ext}"))
                    .unwrap_or_default();
                let to = pick_unique(
                    &directory,
                    &format!("{stem}-copy"),
                    &suffix,
                    &mut reserved,
                    false,
                );
                ops.push(DuplicateOp::Script {
                    from: from.clone(),
                    to: to.clone(),
                });
                to
            }
            AssetKind::Model => {
                if from
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("gltf"))
                    && asset::model_has_external_resources(&from).map_err(|err| err.to_string())?
                {
                    return Err(
                        "duplicate model with external resources is not supported".to_string()
                    );
                }
                let stem = from
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or(name);
                let suffix = from
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| format!(".{ext}"))
                    .unwrap_or_default();
                let to = pick_unique(
                    &directory,
                    &format!("{stem}-copy"),
                    &suffix,
                    &mut reserved,
                    false,
                );
                ops.push(DuplicateOp::Model {
                    from: from.clone(),
                    to: to.clone(),
                });
                to
            }
        };
        let _ = to;
    }
    let targets: Vec<PathBuf> = ops.iter().map(|op| op.to().to_path_buf()).collect();
    let mut created: Vec<PathBuf> = Vec::new();
    let result = (|| -> Result<(), String> {
        for op in ops {
            match op {
                DuplicateOp::Material { to, material } => {
                    asset::save_material(&to, &material).map_err(|err| err.to_string())?;
                    created.push(to);
                }
                DuplicateOp::Texture { from, to, settings } => {
                    copy_new(&from, &to)?;
                    created.push(to.clone());
                    if let Some(settings) = settings {
                        asset::write_import_settings(&to, &settings)
                            .map_err(|err| err.to_string())?;
                        created.push(asset::texture_import_path(&to));
                    }
                }
                DuplicateOp::Audio { from, to, settings } => {
                    copy_new(&from, &to)?;
                    created.push(to.clone());
                    if let Some(settings) = settings {
                        asset::write_audio_import_settings(&to, &settings)
                            .map_err(|err| err.to_string())?;
                        created.push(asset::audio_import_path(&to));
                    }
                }
                DuplicateOp::Scene { to, text } | DuplicateOp::Particle { to, text } => {
                    asset::write_atomic(&to, text.as_bytes())
                        .map_err(|err| format!("{}: {err}", to.display()))?;
                    created.push(to);
                }
                DuplicateOp::Mesh { from, to }
                | DuplicateOp::Script { from, to }
                | DuplicateOp::Model { from, to } => {
                    copy_new(&from, &to)?;
                    created.push(to);
                }
            }
        }
        Ok(())
    })();
    if let Err(err) = result {
        for path in created.into_iter().rev() {
            let _ = fs::remove_file(path);
        }
        return Err(err);
    }
    Ok(targets)
}

struct MoveEntry {
    from: PathBuf,
    to: PathBuf,
    main: bool,
}

fn same_volume(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        fn prefix(path: &Path) -> Option<String> {
            path.components()
                .next()
                .and_then(|component| match component {
                    std::path::Component::Prefix(prefix) => {
                        Some(prefix.as_os_str().to_string_lossy().to_lowercase())
                    }
                    _ => None,
                })
        }
        prefix(a) == prefix(b)
    }
    #[cfg(not(windows))]
    {
        let _ = (a, b);
        true
    }
}

fn restore_rewrites(rewrites: &[refs::Rewrite], count: usize) {
    for rewrite in rewrites[..count].iter().rev() {
        let _ = asset::write_atomic(&rewrite.path, rewrite.original.as_bytes());
    }
}

pub(crate) fn apply_moves(roots: &Roots, plans: &[MovePlan]) -> Result<MoveOutcome, String> {
    let _guard = asset::lock_file_ops();
    let scripts = asset::lexical_absolute(&roots.scripts);
    let mut entries: Vec<MoveEntry> = Vec::new();
    let mut changes: Vec<(PathBuf, PathBuf)> = Vec::new();
    for plan in plans {
        let from = asset::lexical_absolute(&plan.from);
        let to = asset::lexical_absolute(&plan.to);
        if asset::path_key(&from) == asset::path_key(&to) {
            continue;
        }
        let from_meta =
            fs::symlink_metadata(&from).map_err(|err| format!("{}: {err}", from.display()))?;
        if !from_meta.is_file() {
            return Err(format!("{} is not a file", from.display()));
        }
        ensure_allowed(roots, &from)?;
        ensure_allowed(roots, &to)?;
        if plan.kind == editor::browser::AssetKind::Script {
            let target_dir = to.parent().unwrap_or_else(|| Path::new("."));
            if !asset::is_within(target_dir, &scripts) {
                return Err(format!(
                    "{} is outside the scripts folder",
                    target_dir.display()
                ));
            }
        }
        if plan.kind == editor::browser::AssetKind::Model
            && from
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("gltf"))
            && asset::path_key(from.parent().unwrap_or_else(|| Path::new(".")))
                != asset::path_key(to.parent().unwrap_or_else(|| Path::new(".")))
            && asset::model_has_external_resources(&from).map_err(|err| err.to_string())?
        {
            return Err("model with external resources cannot be moved".to_string());
        }
        if to.exists() {
            return Err(format!("{} already exists", to.display()));
        }
        if !same_volume(&from, &to) {
            return Err(format!(
                "cross-volume move is not supported: {} -> {}",
                from.display(),
                to.display()
            ));
        }
        let mut follow = Vec::new();
        for (old, new) in &plan.follow {
            let old = asset::lexical_absolute(old);
            let new = asset::lexical_absolute(new);
            if !old.exists() {
                continue;
            }
            ensure_within(roots, &old)?;
            ensure_within(roots, &new)?;
            if new.exists() {
                return Err(format!("{} already exists", new.display()));
            }
            if !same_volume(&old, &new) {
                return Err(format!(
                    "cross-volume move is not supported: {} -> {}",
                    old.display(),
                    new.display()
                ));
            }
            follow.push((old, new));
        }
        entries.push(MoveEntry {
            from: from.clone(),
            to: to.clone(),
            main: true,
        });
        for (old, new) in follow {
            entries.push(MoveEntry {
                from: old,
                to: new,
                main: false,
            });
        }
        changes.push((from, to));
    }
    if entries.is_empty() {
        return Ok(MoveOutcome {
            change_map: HashMap::new(),
            rewritten: Vec::new(),
            moved: Vec::new(),
            warnings: Vec::new(),
        });
    }
    let mut sources = HashSet::new();
    let mut destinations = HashSet::new();
    for entry in &entries {
        if !sources.insert(asset::path_key(&entry.from)) {
            return Err(format!("{} is moved twice", entry.from.display()));
        }
        if !destinations.insert(asset::path_key(&entry.to)) {
            return Err(format!(
                "two moves target the same path {}",
                entry.to.display()
            ));
        }
        if asset::path_key(&entry.from) == asset::path_key(&entry.to) {
            return Err(format!("{} is moved onto itself", entry.from.display()));
        }
    }
    for entry in &entries {
        if let Some(parent) = entry.to.parent()
            && !parent.exists()
        {
            fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
        }
    }
    let change_map = refs::change_map(&changes);
    let rewrites = refs::plan_rewrites(roots, &changes);
    for (index, rewrite) in rewrites.iter().enumerate() {
        if let Err(err) = asset::write_atomic(&rewrite.path, rewrite.new_text.as_bytes()) {
            restore_rewrites(&rewrites, index);
            return Err(format!("rewrite {}: {err}", rewrite.path.display()));
        }
    }
    let mut renamed: Vec<(PathBuf, PathBuf)> = Vec::new();
    for entry in &entries {
        if let Err(err) = fs::rename(&entry.from, &entry.to) {
            for (from, to) in renamed.iter().rev() {
                let _ = fs::rename(to, from);
            }
            restore_rewrites(&rewrites, rewrites.len());
            return Err(format!(
                "{} -> {}: {err}",
                entry.from.display(),
                entry.to.display()
            ));
        }
        renamed.push((entry.from.clone(), entry.to.clone()));
    }
    let moved = entries
        .iter()
        .filter(|entry| entry.main)
        .map(|entry| (entry.from.clone(), entry.to.clone()))
        .collect();
    let rewritten = rewrites
        .iter()
        .map(|rewrite| rewrite.path.clone())
        .collect();
    Ok(MoveOutcome {
        change_map,
        rewritten,
        moved,
        warnings: Vec::new(),
    })
}

pub(crate) fn delete_paths(roots: &Roots, paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let _guard = asset::lock_file_ops();
    let mut seen = HashSet::new();
    let mut targets = Vec::new();
    for path in paths {
        let abs = asset::lexical_absolute(path);
        if !seen.insert(asset::path_key(&abs)) {
            continue;
        }
        let main = editor::browser::AssetKind::from_path(&abs).is_some();
        if main {
            ensure_allowed(roots, &abs)?;
        } else {
            ensure_within(roots, &abs)?;
        }
        if !abs.exists() {
            continue;
        }
        let meta = fs::symlink_metadata(&abs).map_err(|err| format!("{}: {err}", abs.display()))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!("{} is not a regular file", abs.display()));
        }
        targets.push(abs);
    }
    let mut removed = Vec::new();
    for path in targets {
        fs::remove_file(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        removed.push(path);
    }
    Ok(removed)
}

impl<P: game::Project> App<P> {
    pub(crate) fn poll_jobs(&mut self) {
        let done = self.jobs.poll();
        let progress = self.jobs.progress();
        for item in done {
            match item {
                Done::Recook {
                    generation,
                    path,
                    result,
                } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    match result {
                        Ok(id) => {
                            if let Some(editor) = self.editor.as_mut() {
                                editor.reload_asset(&path);
                                editor.refresh_assets();
                            }
                            let name = path
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("");
                            if name.ends_with(".rig.ron") || name.ends_with(".anim.ron") {
                                let defer =
                                    self.playback.state != editor::PlaybackState::Stopped;
                                match self.animations.hot_reload_with_defer(
                                    &path,
                                    &mut self.animation_runtime,
                                    &mut self.animation_sync,
                                    defer,
                                ) {
                                    Ok(asset) => {
                                        let in_use = self.scene.iter::<scene::Animator>().any(
                                            |(_, animator)| {
                                                animator.rig == asset
                                                    || animator.clip == Some(asset)
                                            },
                                        );
                                        let restart = defer && in_use;
                                        self.animation_restart_required |= restart;
                                        if restart {
                                            self.file_status.set(format!(
                                                "Reloaded {} ({}) (restart_play_required)",
                                                path.display(),
                                                asset.canonical()
                                            ));
                                        } else {
                                            self.file_status.set(format!(
                                                "Reloaded {} ({})",
                                                path.display(),
                                                asset.canonical()
                                            ));
                                        }
                                    }
                                    Err(err) => self
                                        .file_status
                                        .set(format!("Animation reload failed: {err}")),
                                }
                            } else {
                                self.file_status
                                    .set(format!("Cooked {} ({id})", path.display()));
                            }
                        }
                        Err(err) => self.file_status.set(err),
                    }
                }
                Done::ImportedGltf {
                    generation,
                    scene,
                    result,
                } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    match result {
                        Ok(warnings) => {
                            self.open_scene_at(scene);
                            if let Some(editor) = self.editor.as_mut() {
                                editor.refresh_assets();
                            }
                            if !warnings.is_empty() {
                                self.file_status.set(format!(
                                    "{} ({})",
                                    self.file_status.text(),
                                    warnings.join("; ")
                                ));
                            }
                        }
                        Err(err) => self.file_status.set(format!("Import failed: {err}")),
                    }
                }
                Done::ImportedFiles {
                    generation,
                    folder,
                    copied,
                    renamed,
                    scenes,
                    warnings,
                    failed,
                } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    if let Some(scene) = scenes.last().cloned() {
                        self.open_scene_at(scene);
                    }
                    if let Some(editor) = self.editor.as_mut() {
                        editor.refresh_assets();
                    }
                    let mut line = format!("Imported {copied} file(s) into {}", folder.display());
                    if renamed > 0 {
                        line.push_str(&format!("; {renamed} renamed"));
                    }
                    if !warnings.is_empty() {
                        line.push_str(&format!("; {}", warnings.join("; ")));
                    }
                    if !failed.is_empty() {
                        line.push_str(&format!("; {} failed: {}", failed.len(), failed.join("; ")));
                    }
                    self.file_status.set(line);
                }
                Done::MeshLoaded {
                    generation,
                    entity,
                    id,
                    path,
                    result,
                } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    if self.scene.local(entity).is_err() {
                        continue;
                    }
                    match result {
                        Ok(data) => {
                            self.meshes.insert_loaded(id, &path, data);
                            let material = self
                                .scene
                                .get::<scene::MeshRenderer>(entity)
                                .ok()
                                .flatten()
                                .map(|mesh| mesh.material)
                                .unwrap_or(scene::DEFAULT_MATERIAL);
                            let _ = self.scene.insert(
                                entity,
                                scene::MeshRenderer {
                                    model: scene::Model::Mesh(id),
                                    material,
                                },
                            );
                            self.file_status.set(format!("Assigned {}", path.display()));
                            self.scene.update();
                        }
                        Err(err) => {
                            self.file_status
                                .set(format!("mesh {}: {err}", id.canonical()));
                        }
                    }
                }
                Done::AudioLoaded {
                    generation,
                    id,
                    source,
                    result,
                } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    self.sounds.complete_load(id, &source, result);
                    if let Some(status) = self.sounds.take_status() {
                        self.file_status.set(status);
                    }
                }
                Done::AudioPreviewLoaded {
                    generation,
                    token,
                    source,
                    result,
                } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    self.sounds.complete_preview_load(token, &source, result);
                    if let Some(status) = self.sounds.take_status() {
                        self.file_status.set(status);
                    }
                }
                Done::Duplicated { generation, result } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    match result {
                        Ok(paths) => {
                            if let Some(editor) = self.editor.as_mut() {
                                editor.refresh_assets();
                            }
                            self.file_status
                                .set(format!("Duplicated {} file(s)", paths.len()));
                        }
                        Err(err) => self.file_status.set(format!("Duplicate failed: {err}")),
                    }
                }
                Done::Moved {
                    generation,
                    change_map,
                    rewritten,
                    moved,
                    warnings,
                } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    self.apply_moved_state(change_map, rewritten, moved, warnings);
                }
                Done::Deleted { generation, result } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    match result {
                        Ok(removed) => {
                            let count = self.apply_deleted_state(&removed);
                            self.file_status.set(format!("Deleted {count} file(s)"));
                        }
                        Err(err) => self.file_status.set(format!("Delete failed: {err}")),
                    }
                }
                Done::Failed {
                    generation,
                    message,
                } => {
                    if generation == self.session_generation {
                        self.file_status.set(message);
                    }
                }
            }
        }
        if let Some(progress) = progress {
            let line = if progress.total > 0 {
                format!(
                    "Importing {}/{}: {}",
                    progress.current, progress.total, progress.file
                )
            } else {
                format!("Importing: {}", progress.file)
            };
            self.file_status.set(line);
        }
    }

    fn apply_moved_state(
        &mut self,
        change_map: HashMap<String, PathBuf>,
        rewritten: Vec<PathBuf>,
        moved: Vec<(PathBuf, PathBuf)>,
        warnings: Vec<String>,
    ) {
        self.materials.apply_moves(&moved, &rewritten);
        self.meshes.apply_moves(&moved);
        self.sounds.apply_moves(&moved, &rewritten);
        self.particles.apply_moves(&moved);
        self.animations.apply_moves(&moved);
        let rewritten_keys: HashSet<String> =
            rewritten.iter().map(|path| asset::path_key(path)).collect();
        let mut skybox_changed = false;
        for path in self.skyboxes.values_mut() {
            if let Some(new_path) = change_map.get(&asset::path_key(path)) {
                *path = new_path.clone();
                skybox_changed = true;
            }
        }
        if skybox_changed {
            self.release_skybox();
        }
        self.refresh_scene_scripts_after_moves(&change_map);
        if let Some(old_scene) = self.scene_path.clone() {
            let old_key = asset::path_key(&old_scene);
            let moved_scene = change_map.get(&old_key).cloned();
            let new_key = moved_scene
                .as_ref()
                .map(|path| asset::path_key(path))
                .unwrap_or_else(|| old_key.clone());
            let scene_rewritten = rewritten_keys.contains(&old_key)
                || rewritten.iter().any(|path| {
                    change_map
                        .get(&asset::path_key(path))
                        .is_some_and(|new| asset::path_key(new) == new_key)
                });
            if let Some(new_path) = moved_scene {
                self.scene_path = Some(new_path);
            }
            if scene_rewritten
                && let Some(path) = self.scene_path.clone()
                && let Ok(text) = fs::read_to_string(&path)
                && let Ok(document) = asset::parse_document(&text)
            {
                self.loaded_document = Some(document);
            }
        }
        if let Some(editor) = self.editor.as_mut() {
            editor.clear_history();
            editor.apply_asset_moves(&moved);
            editor.refresh_assets();
        }
        let mut line = if moved.len() == 1 {
            format!("Moved {} -> {}", moved[0].0.display(), moved[0].1.display())
        } else {
            format!("Moved {} asset(s)", moved.len())
        };
        if !warnings.is_empty() {
            line.push_str(&format!(" ({})", warnings.join("; ")));
        }
        self.file_status.set(line);
    }

    fn refresh_scene_scripts_after_moves(&mut self, change_map: &HashMap<String, PathBuf>) {
        let Some(roots) = self.project_roots() else {
            return;
        };
        let updates: Vec<(scene::Entity, String)> = self
            .scene
            .iter::<scene::Script>()
            .filter_map(|(entity, script)| {
                if script.module.trim().is_empty() {
                    return None;
                }
                let old_abs = script::resolve_module(&roots.scripts, &script.module).ok()?;
                let new_abs = change_map.get(&asset::path_key(&old_abs))?;
                let new_module = asset::relative_to_lexical(new_abs, &roots.scripts);
                if new_module == script.module
                    || new_module == "."
                    || new_module.starts_with("../")
                    || Path::new(&new_module).is_absolute()
                {
                    return None;
                }
                Some((entity, new_module))
            })
            .collect();
        for (entity, module) in updates {
            let _ = self.scene.insert(entity, scene::Script { module });
        }
    }

    fn apply_deleted_state(&mut self, removed: &[PathBuf]) -> usize {
        let removed_keys: HashSet<String> =
            removed.iter().map(|path| asset::path_key(path)).collect();
        if self
            .scene_path
            .as_ref()
            .is_some_and(|path| removed_keys.contains(&asset::path_key(path)))
        {
            self.scene_path = None;
            self.loaded_document = None;
        }
        for id in self.materials.remove_paths(removed) {
            crate::materials::release_slot_for(self.render.as_mut(), self.gpu.remove(&id));
        }
        for id in self.meshes.remove_paths(removed) {
            if let Some(render) = self.render.as_mut() {
                render.free_mesh(id);
            }
        }
        self.sounds.remove_paths(removed);
        self.particles.remove_paths(removed);
        self.animations
            .remove_paths(removed, &mut self.animation_sync);
        let mut skybox_removed = false;
        self.skyboxes.retain(|_, path| {
            let remove = removed_keys.contains(&asset::path_key(path));
            skybox_removed |= remove;
            !remove
        });
        if skybox_removed {
            self.release_skybox();
        }
        if let Some(editor) = self.editor.as_mut() {
            editor.clear_history();
            for path in removed {
                editor.forget_asset(path);
            }
            editor.refresh_assets();
        }
        removed.len()
    }

    pub(crate) fn submit_asset_job(&mut self, job: Job) {
        if let Err(err) = self.jobs.submit(job) {
            self.file_status.set(err);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        apply_moves, create_asset, create_folder, delete_paths, duplicate_assets, import_files,
    };
    use crate::jobs::Job;
    use editor::browser::{AssetKind, MovePlan, Roots};
    use std::path::{Path, PathBuf};

    const GUID_A: &str = "11111111-1111-4111-8111-111111111111";
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    fn root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("engine-jobs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::create_dir_all(root.join("scripts")).unwrap();
        std::fs::create_dir_all(root.join("scenes")).unwrap();
        root
    }

    fn roots(project: &Path) -> Roots {
        Roots {
            project: project.to_path_buf(),
            assets: project.join("assets"),
            scripts: project.join("scripts"),
        }
    }

    fn names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn importing_files_job_finishes_and_copies_audio() {
        use super::{JobProgress, Wake, run};
        use std::sync::{Arc, Mutex};

        let project = root("job-import-audio");
        let roots = roots(&project);
        let outside =
            std::env::temp_dir().join(format!("engine-jobs-import-job-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        let source = outside.join("hit.ogg");
        std::fs::write(&source, OGG_BEEP).unwrap();
        let job = Job::ImportFiles {
            generation: 1,
            roots: roots.clone(),
            paths: vec![source],
            folder: roots.assets.clone(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let progress: Arc<Mutex<Option<JobProgress>>> = Arc::new(Mutex::new(None));
            let wake: Wake = Arc::new(|| {});
            let _ = tx.send(run(job, &progress, &wake));
        });
        let done = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("an import job must finish");
        match done {
            super::Done::ImportedFiles { copied, failed, .. } => {
                assert_eq!(copied, 1);
                assert!(failed.is_empty(), "{failed:?}");
            }
            _ => panic!("expected ImportedFiles"),
        }
        let imported = roots.assets.join("hit.ogg");
        assert!(imported.is_file());
        assert!(asset::audio_import_path(&imported).is_file());
        assert!(roots.assets.join("cooked").is_dir());
        let _ = std::fs::remove_dir_all(&project);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn create_folder_picks_a_unique_name_and_stays_inside_roots() {
        let project = root("create-folder");
        let roots = roots(&project);
        let first = create_folder(&roots, &roots.assets).unwrap();
        let second = create_folder(&roots, &roots.assets).unwrap();
        assert_eq!(first, roots.assets.join("new_folder"));
        assert_eq!(second, roots.assets.join("new_folder_2"));
        assert!(first.is_dir() && second.is_dir());
        assert!(create_folder(&roots, Path::new("D:/outside")).is_err());
        std::fs::create_dir_all(roots.assets.join("cooked")).unwrap();
        assert!(create_folder(&roots, &roots.assets.join("cooked")).is_err());
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn create_asset_writes_material_script_and_scene_with_unique_names() {
        let project = root("create-asset");
        let roots = roots(&project);
        let material = create_asset(&roots, &roots.assets, AssetKind::Material).unwrap();
        let material2 = create_asset(&roots, &roots.assets, AssetKind::Material).unwrap();
        assert_eq!(material, roots.assets.join("new_material.mat.ron"));
        assert_eq!(material2, roots.assets.join("new_material_2.mat.ron"));
        assert!(scene::AssetId::parse(&asset::load_material(&material).unwrap().guid).is_some());
        assert_ne!(
            asset::load_material(&material).unwrap().guid,
            asset::load_material(&material2).unwrap().guid
        );

        let script = create_asset(&roots, &roots.scripts, AssetKind::Script).unwrap();
        assert_eq!(script, roots.scripts.join("new_script.luau"));
        assert_eq!(
            std::fs::read_to_string(&script).unwrap(),
            "--!strict\nlocal Script = {}\nreturn Script\n"
        );
        let nested = roots.scripts.join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        assert!(create_asset(&roots, &nested, AssetKind::Script).is_ok());
        assert!(create_asset(&roots, &roots.assets, AssetKind::Script).is_err());

        std::fs::remove_dir_all(roots.project.join("scenes")).unwrap();
        let scene = create_asset(&roots, &roots.project.join("scenes"), AssetKind::Scene).unwrap();
        assert_eq!(scene, roots.project.join("scenes/new_scene.ron"));
        let document = asset::parse_document(&std::fs::read_to_string(&scene).unwrap()).unwrap();
        assert!(scene::AssetId::parse(&document.guid).is_some());
        assert!(document.nodes.is_empty());
        assert!(create_asset(&roots, &roots.assets.join("missing"), AssetKind::Material).is_err());
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn create_rig_and_animation_templates_are_valid_and_cookable() {
        let project = root("create-anim");
        let roots = roots(&project);
        let rig = create_asset(&roots, &roots.assets, AssetKind::Rig).unwrap();
        assert_eq!(rig, roots.assets.join("new_rig.rig.ron"));
        let rig_doc = asset::load_rig(&rig).unwrap();
        assert!(scene::AssetId::parse(&rig_doc.guid).is_some());
        assert_eq!(rig_doc.joints.len(), 1);

        let animation = create_asset(&roots, &roots.assets, AssetKind::Animation).unwrap();
        assert_eq!(animation, roots.assets.join("new_animation.anim.ron"));
        let clip_doc = asset::animation::load_clip(&animation).unwrap();
        assert!(scene::AssetId::parse(&clip_doc.guid).is_some());
        assert_eq!(clip_doc.rig, "new_rig.rig.ron");
        asset::animation::ensure_cooked(&animation).expect("template cooks");

        let animation2 = create_asset(&roots, &roots.assets, AssetKind::Animation).unwrap();
        assert_eq!(animation2, roots.assets.join("new_animation_2.anim.ron"));
        assert_eq!(asset::animation::load_clip(&animation2).unwrap().rig, "new_rig.rig.ron");
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn duplicating_rig_and_animation_gets_fresh_guids_and_keeps_the_rig_link() {
        let project = root("duplicate-anim");
        let roots = roots(&project);
        let rig_path = create_asset(&roots, &roots.assets, AssetKind::Rig).unwrap();
        let clip_path = create_asset(&roots, &roots.assets, AssetKind::Animation).unwrap();
        let rig_guid = asset::load_rig(&rig_path).unwrap().guid;
        let clip_guid = asset::animation::load_clip(&clip_path).unwrap().guid;
        let copied = duplicate_assets(&roots, &[rig_path.clone(), clip_path.clone()]).unwrap();
        let rig_copy = &copied[0];
        let clip_copy = &copied[1];
        assert_eq!(rig_copy, &roots.assets.join("new_rig-copy.rig.ron"));
        assert_eq!(clip_copy, &roots.assets.join("new_animation-copy.anim.ron"));
        let copied_rig = asset::load_rig(rig_copy).unwrap();
        let copied_clip = asset::animation::load_clip(clip_copy).unwrap();
        assert_ne!(copied_rig.guid, rig_guid);
        assert_ne!(copied_clip.guid, clip_guid);
        assert_eq!(copied_clip.rig, "new_rig.rig.ron");
        asset::animation::ensure_cooked(clip_copy).expect("duplicate clip resolves its rig");
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn duplicate_material_and_scene_get_fresh_guids_and_unique_names() {
        let project = root("duplicate-guid");
        let roots = roots(&project);
        let material = roots.assets.join("wood.mat.ron");
        let source_material = asset::Material::white(asset::new_guid());
        let source_guid = source_material.guid.clone();
        asset::save_material(&material, &source_material).unwrap();
        let copied = duplicate_assets(&roots, &[material.clone()]).unwrap();
        assert_eq!(copied, vec![roots.assets.join("wood-copy.mat.ron")]);
        let copy = asset::load_material(&copied[0]).unwrap();
        assert_ne!(copy.guid, source_guid);
        assert_eq!(asset::load_material(&material).unwrap().guid, source_guid);
        let copied_again = duplicate_assets(&roots, &[material.clone()]).unwrap();
        assert_eq!(copied_again, vec![roots.assets.join("wood-copy_2.mat.ron")]);

        let scene = roots.project.join("scenes/room.ron");
        let source_doc = asset::Document {
            guid: GUID_A.to_string(),
            nodes: Vec::new(),
            materials: Default::default(),
            meshes: Default::default(),
            game_camera: None,
            sounds: Default::default(),
            particles: Default::default(),
            rigs: Default::default(),
            animations: Default::default(),
        };
        std::fs::write(&scene, asset::format_document(&source_doc).unwrap()).unwrap();
        let scene_copy = duplicate_assets(&roots, &[scene.clone()]).unwrap();
        assert_eq!(scene_copy, vec![roots.project.join("scenes/room-copy.ron")]);
        let copy_doc =
            asset::parse_document(&std::fs::read_to_string(&scene_copy[0]).unwrap()).unwrap();
        assert_ne!(copy_doc.guid, GUID_A);
        assert!(
            !roots
                .project
                .join("scenes/cooked")
                .join(format!("{}.scene", copy_doc.guid))
                .exists()
        );
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn duplicate_texture_copies_sidecar_with_fresh_guid_and_skips_cooked() {
        let project = root("duplicate-texture");
        let roots = roots(&project);
        let texture = roots.assets.join("wood.png");
        std::fs::write(&texture, b"png-bytes").unwrap();
        let settings = asset::ImportSettings {
            guid: GUID_A.to_string(),
            usage: asset::TextureUsage::Orm,
            max_extent: 1024,
            mip_filter: asset::MipFilter::Box,
            ao: Some("wood_ao.png".to_string()),
            roughness: Some("wood_r.png".to_string()),
            metallic: Some("wood_m.png".to_string()),
        };
        asset::write_import_settings(&texture, &settings).unwrap();
        std::fs::create_dir_all(roots.assets.join("cooked")).unwrap();
        std::fs::write(
            roots.assets.join("cooked").join(format!("{GUID_A}.ktx2")),
            b"cooked",
        )
        .unwrap();
        let copied = duplicate_assets(&roots, &[texture.clone()]).unwrap();
        let copy = &copied[0];
        assert_eq!(copy, &roots.assets.join("wood-copy.png"));
        assert_eq!(std::fs::read(copy).unwrap(), b"png-bytes");
        let copy_settings = asset::read_import_settings(copy).unwrap().unwrap();
        assert_ne!(copy_settings.guid, GUID_A);
        assert_eq!(copy_settings.usage, asset::TextureUsage::Orm);
        assert_eq!(copy_settings.max_extent, 1024);
        assert_eq!(copy_settings.ao, settings.ao);
        let copied_guid = scene::AssetId::parse(&copy_settings.guid).unwrap();
        assert!(
            !roots
                .assets
                .join("cooked")
                .join(format!("{}.ktx2", copied_guid.canonical()))
                .exists()
        );
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn duplicate_mesh_requires_a_guid_name_and_script_stays_in_scripts() {
        let project = root("duplicate-mesh-script");
        let roots = roots(&project);
        let mesh = roots.assets.join(format!("{GUID_A}.mesh"));
        std::fs::write(&mesh, b"msh").unwrap();
        let copied = duplicate_assets(&roots, &[mesh.clone()]).unwrap();
        let new_stem = copied[0]
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap();
        assert!(scene::AssetId::parse(new_stem).is_some());
        assert_ne!(new_stem, GUID_A);
        assert_eq!(std::fs::read(&copied[0]).unwrap(), b"msh");

        let bad_mesh = roots.assets.join("not-a-guid.mesh");
        std::fs::write(&bad_mesh, b"msh").unwrap();
        assert!(duplicate_assets(&roots, &[bad_mesh]).is_err());

        let script = roots.scripts.join("door.luau");
        std::fs::write(&script, b"return {}").unwrap();
        let script_copy = duplicate_assets(&roots, &[script]).unwrap();
        assert_eq!(script_copy, vec![roots.scripts.join("door-copy.luau")]);
        let stray = roots.assets.join("stray.luau");
        std::fs::write(&stray, b"return {}").unwrap();
        assert!(duplicate_assets(&roots, &[stray]).is_err());
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn duplicate_batch_validates_everything_before_writing() {
        let project = root("duplicate-batch");
        let roots = roots(&project);
        let material = roots.assets.join("ok.mat.ron");
        asset::save_material(&material, &asset::Material::white(asset::new_guid())).unwrap();
        let broken = roots.project.join("scenes/broken.ron");
        std::fs::write(&broken, "not ron").unwrap();
        assert!(duplicate_assets(&roots, &[material.clone(), broken]).is_err());
        let assets_before: Vec<String> = names(&roots.assets);
        assert_eq!(assets_before, vec!["ok.mat.ron".to_string()]);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn duplicate_model_with_external_resources_is_rejected() {
        let project = root("duplicate-model");
        let roots = roots(&project);
        let model = roots.assets.join("scene.gltf");
        std::fs::write(
            &model,
            r#"{"asset":{"version":"2.0"},"buffers":[{"uri":"scene.bin","byteLength":4}]}"#,
        )
        .unwrap();
        let err = duplicate_assets(&roots, &[model]).unwrap_err();
        assert!(err.contains("external resources"), "{err}");
        assert_eq!(names(&roots.assets), vec!["scene.gltf".to_string()]);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn importing_folders_is_recursive_unique_and_skips_build_output() {
        let project = root("import-folder");
        let roots = roots(&project);
        let outside =
            std::env::temp_dir().join(format!("engine-jobs-import-src-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        let drop = outside.join("drop");
        for dir in ["sub", "cooked", "target", "src", ".hidden"] {
            std::fs::create_dir_all(drop.join(dir)).unwrap();
        }
        std::fs::write(drop.join("a.txt"), b"a").unwrap();
        std::fs::write(drop.join("sub/b.txt"), b"b").unwrap();
        std::fs::write(drop.join("sub/wood.png"), PNG_1X1).unwrap();
        std::fs::write(
            drop.join("sub/wood.png.import.ron"),
            format!("(guid: \"{GUID_A}\", usage: Color, max_extent: 2048)"),
        )
        .unwrap();
        for skipped in [
            "cooked/skip.txt",
            "target/skip.txt",
            "src/skip.txt",
            ".hidden/skip.txt",
        ] {
            std::fs::write(drop.join(skipped), b"skip").unwrap();
        }
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_dir(&drop, drop.join("link"));
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&drop, drop.join("link"));

        let outcome = import_files(&roots, &[drop.clone()], &roots.assets, &|_, _, _| {}).unwrap();
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(outcome.copied, 3, "{:?}", outcome.failed);
        let copied = roots.assets.join("drop");
        assert!(copied.join("a.txt").is_file());
        assert!(copied.join("sub/b.txt").is_file());
        assert!(copied.join("sub/wood.png").is_file());
        let settings = asset::read_import_settings(&copied.join("sub/wood.png"))
            .unwrap()
            .expect("import settings are generated");
        assert_ne!(settings.guid, GUID_A, "imported images get a fresh guid");
        assert!(scene::AssetId::parse(&settings.guid).is_some());
        assert!(!copied.join("cooked").exists());
        assert!(!copied.join("target").exists());
        assert!(!copied.join("src").exists());
        assert!(!copied.join(".hidden").exists());
        assert!(std::fs::symlink_metadata(copied.join("link")).is_err());

        let second = import_files(&roots, &[drop.clone()], &roots.assets, &|_, _, _| {}).unwrap();
        assert!(second.failed.is_empty(), "{:?}", second.failed);
        assert!(roots.assets.join("drop-2/sub/b.txt").is_file());
        assert!(second.renamed >= 1);

        let first_dir = outside.join("first");
        let second_dir = outside.join("second");
        std::fs::create_dir_all(&first_dir).unwrap();
        std::fs::create_dir_all(&second_dir).unwrap();
        std::fs::write(first_dir.join("note.txt"), b"one").unwrap();
        std::fs::write(second_dir.join("note.txt"), b"two").unwrap();
        let files = import_files(
            &roots,
            &[first_dir.join("note.txt"), second_dir.join("note.txt")],
            &roots.assets,
            &|_, _, _| {},
        )
        .unwrap();
        assert!(files.failed.is_empty(), "{:?}", files.failed);
        assert_eq!(files.copied, 2);
        assert_eq!(files.renamed, 1);
        assert_eq!(
            std::fs::read(roots.assets.join("note.txt")).unwrap(),
            b"one"
        );
        assert_eq!(
            std::fs::read(roots.assets.join("note-2.txt")).unwrap(),
            b"two"
        );

        let skipped = import_files(
            &roots,
            &[roots.assets.join("note.txt")],
            &roots.assets,
            &|_, _, _| {},
        )
        .unwrap();
        assert_eq!(skipped.copied, 0);
        assert_eq!(skipped.renamed, 0);

        let nested = roots.assets.join("drop/sub");
        let err =
            import_files(&roots, &[roots.assets.join("drop")], &nested, &|_, _, _| {}).unwrap_err();
        assert!(err.contains("into itself"), "{err}");
        let err = import_files(
            &roots,
            &[roots.assets.join("note.txt")],
            &outside,
            &|_, _, _| {},
        )
        .unwrap_err();
        assert!(err.contains("outside the project"), "{err}");
        std::fs::create_dir_all(roots.assets.join("cooked")).unwrap();
        let err = import_files(
            &roots,
            &[roots.assets.join("note.txt")],
            &roots.assets.join("cooked"),
            &|_, _, _| {},
        )
        .unwrap_err();
        assert!(err.contains("skipped folder"), "{err}");

        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn importing_a_broken_model_reports_an_error_without_copying_it() {
        let project = root("import-model");
        let roots = roots(&project);
        let outside =
            std::env::temp_dir().join(format!("engine-jobs-import-model-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        let model = outside.join("broken.gltf");
        std::fs::write(&model, b"not a gltf").unwrap();
        let outcome = import_files(&roots, &[model.clone()], &roots.assets, &|_, _, _| {}).unwrap();
        assert_eq!(outcome.copied, 0);
        assert_eq!(outcome.scenes.len(), 0);
        assert_eq!(outcome.failed.len(), 1);
        assert!(!roots.assets.join("broken.gltf").exists());
        assert!(!roots.assets.join("broken.ron").exists());
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn importing_a_model_generates_a_scene_without_copying_the_gltf() {
        let project = root("import-valid-model");
        let roots = roots(&project);
        let outside = std::env::temp_dir().join(format!(
            "engine-jobs-import-valid-model-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        let model = outside.join("triangle.gltf");
        std::fs::write(
            &model,
            r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],"buffers":[{"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAAAAABAAIAAAA=","byteLength":44}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36,"target":34962},{"buffer":0,"byteOffset":36,"byteLength":6,"target":34963}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}]}"#,
        )
        .unwrap();
        let outcome = import_files(&roots, &[model], &roots.assets, &|_, _, _| {}).unwrap();
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(outcome.copied, 1);
        assert_eq!(outcome.scenes, vec![roots.assets.join("triangle.ron")]);
        assert!(outcome.scenes[0].is_file());
        assert!(!roots.assets.join("triangle.gltf").exists());
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_rename_rolls_back_rewritten_documents() {
        use std::os::windows::fs::OpenOptionsExt;
        let project = root("rollback");
        let roots = roots(&project);
        let material = roots.assets.join("materials/wood.mat.ron");
        std::fs::create_dir_all(material.parent().unwrap()).unwrap();
        asset::save_material(&material, &asset::Material::white(GUID_A)).unwrap();
        let scene = roots.project.join("scenes/room.ron");
        let document = asset::Document {
            guid: "22222222-2222-4222-8222-222222222222".to_string(),
            nodes: Vec::new(),
            materials: [(GUID_A.to_string(), "materials/wood.mat.ron".to_string())]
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
        let before = std::fs::read_to_string(&scene).unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&material)
            .unwrap();
        let new_material = roots.assets.join("moved/wood.mat.ron");
        let err = apply_moves(
            &roots,
            &[MovePlan {
                from: material.clone(),
                to: new_material.clone(),
                follow: Vec::new(),
                kind: AssetKind::Material,
            }],
        )
        .unwrap_err();
        drop(locked);
        assert!(!err.is_empty());
        assert!(material.is_file());
        assert!(!new_material.exists());
        assert_eq!(std::fs::read_to_string(&scene).unwrap(), before);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn different_windows_drives_are_different_volumes() {
        #[cfg(windows)]
        assert!(!super::same_volume(Path::new("C:/a"), Path::new("D:/b")));
        assert!(super::same_volume(Path::new("C:/a"), Path::new("C:/b")));
    }

    #[test]
    fn job_generation_is_carried_to_done() {
        let generation = 7;
        let job = Job::Duplicate {
            generation,
            roots: Roots {
                project: PathBuf::from("p"),
                assets: PathBuf::from("a"),
                scripts: PathBuf::from("s"),
            },
            sources: Vec::new(),
        };
        assert_eq!(job.generation(), generation);
    }

    #[test]
    fn apply_moves_moves_texture_sidecar_cooked_and_rewrites_material() {
        let project = root("move-texture");
        let roots = roots(&project);
        let textures = roots.assets.join("textures");
        std::fs::create_dir_all(&textures).unwrap();
        std::fs::create_dir_all(roots.assets.join("materials")).unwrap();
        let texture = textures.join("wood.png");
        std::fs::write(&texture, b"png").unwrap();
        asset::write_import_settings(
            &texture,
            &asset::ImportSettings {
                guid: GUID_A.to_string(),
                usage: asset::TextureUsage::Orm,
                max_extent: 2048,
                mip_filter: asset::MipFilter::Box,
                ao: Some("wood_ao.png".to_string()),
                roughness: None,
                metallic: None,
            },
        )
        .unwrap();
        let cooked = textures.join("cooked");
        std::fs::create_dir_all(&cooked).unwrap();
        for extension in ["ktx2", "thumb", "rev"] {
            std::fs::write(cooked.join(format!("{GUID_A}.{extension}")), b"cooked").unwrap();
        }
        let material = roots.assets.join("materials/wood.mat.ron");
        let mut material_doc = asset::Material::white(asset::new_guid());
        material_doc.albedo = Some("../textures/wood.png".to_string());
        asset::save_material(&material, &material_doc).unwrap();
        let new_dir = roots.assets.join("moved");
        let new_texture = new_dir.join("wood.png");
        let plan = MovePlan {
            from: texture.clone(),
            to: new_texture.clone(),
            follow: vec![
                (
                    asset::texture_import_path(&texture),
                    asset::texture_import_path(&new_texture),
                ),
                (
                    cooked.join(format!("{GUID_A}.ktx2")),
                    new_dir.join("cooked").join(format!("{GUID_A}.ktx2")),
                ),
                (
                    cooked.join(format!("{GUID_A}.thumb")),
                    new_dir.join("cooked").join(format!("{GUID_A}.thumb")),
                ),
            ],
            kind: AssetKind::Texture,
        };
        let outcome = apply_moves(&roots, &[plan]).unwrap();
        assert!(!texture.exists());
        assert!(!asset::texture_import_path(&texture).exists());
        assert!(!cooked.join(format!("{GUID_A}.ktx2")).exists());
        assert!(new_texture.is_file());
        assert!(
            new_dir
                .join("cooked")
                .join(format!("{GUID_A}.ktx2"))
                .is_file()
        );
        assert!(
            outcome
                .moved
                .contains(&(texture.clone(), new_texture.clone()))
        );
        assert!(
            outcome
                .rewritten
                .contains(&asset::lexical_absolute(&material))
        );
        assert!(outcome.change_map.contains_key(&asset::path_key(&texture)));
        let settings = asset::read_import_settings(&new_texture).unwrap().unwrap();
        assert_eq!(settings.guid, GUID_A);
        assert_eq!(settings.ao.as_deref(), Some("../textures/wood_ao.png"));
        assert_eq!(
            asset::load_material(&material).unwrap().albedo.as_deref(),
            Some("../moved/wood.png")
        );
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn rename_texture_moves_sidecar_but_leaves_cooked_in_place() {
        let project = root("rename-texture");
        let roots = roots(&project);
        let texture = roots.assets.join("wood.png");
        std::fs::write(&texture, b"png").unwrap();
        asset::write_import_settings(
            &texture,
            &asset::ImportSettings {
                guid: GUID_A.to_string(),
                usage: asset::TextureUsage::Color,
                max_extent: 2048,
                mip_filter: asset::MipFilter::Box,
                ao: None,
                roughness: None,
                metallic: None,
            },
        )
        .unwrap();
        let cooked = roots.assets.join("cooked");
        std::fs::create_dir_all(&cooked).unwrap();
        std::fs::write(cooked.join(format!("{GUID_A}.ktx2")), b"cooked").unwrap();
        let renamed = roots.assets.join("oak.png");
        let plan = MovePlan {
            from: texture.clone(),
            to: renamed.clone(),
            follow: vec![(
                asset::texture_import_path(&texture),
                asset::texture_import_path(&renamed),
            )],
            kind: AssetKind::Texture,
        };
        apply_moves(&roots, &[plan]).unwrap();
        assert!(!texture.exists());
        assert!(renamed.is_file());
        assert!(asset::texture_import_path(&renamed).is_file());
        assert!(cooked.join(format!("{GUID_A}.ktx2")).is_file());
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn move_batch_rejects_colliding_destinations_and_paths_outside_roots() {
        let project = root("move-collision");
        let roots = roots(&project);
        std::fs::create_dir_all(roots.assets.join("a")).unwrap();
        std::fs::create_dir_all(roots.assets.join("b")).unwrap();
        let first = roots.assets.join("a/wood.png");
        let second = roots.assets.join("b/wood.png");
        std::fs::write(&first, b"a").unwrap();
        std::fs::write(&second, b"b").unwrap();
        let target = roots.assets.join("moved/wood.png");
        let plans = vec![
            MovePlan {
                from: first.clone(),
                to: target.clone(),
                follow: Vec::new(),
                kind: AssetKind::Texture,
            },
            MovePlan {
                from: second.clone(),
                to: target.clone(),
                follow: Vec::new(),
                kind: AssetKind::Texture,
            },
        ];
        let err = apply_moves(&roots, &plans).unwrap_err();
        assert!(err.contains("same path"), "{err}");
        assert!(first.is_file() && second.is_file());
        assert!(!target.exists());

        let outside = project
            .parent()
            .unwrap()
            .join(format!("engine-jobs-outside-{}.png", std::process::id()));
        let err = apply_moves(
            &roots,
            &[MovePlan {
                from: first.clone(),
                to: outside.clone(),
                follow: Vec::new(),
                kind: AssetKind::Texture,
            }],
        )
        .unwrap_err();
        assert!(err.contains("outside the project"), "{err}");
        assert!(first.is_file());
        assert!(!outside.exists());
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn a_rewritten_scene_reopens_after_its_material_moves_without_a_cooked_blob() {
        let project = root("move-reopen");
        let roots = roots(&project);
        std::fs::create_dir_all(roots.assets.join("materials")).unwrap();
        let material = roots.assets.join("materials/wood.mat.ron");
        let material_doc = asset::Material::white(GUID_A);
        asset::save_material(&material, &material_doc).unwrap();
        let scene = roots.project.join("scenes/room.ron");
        let scene_doc = asset::Document {
            guid: "22222222-2222-4222-8222-222222222222".to_string(),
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
            materials: [(GUID_A.to_string(), "materials/wood.mat.ron".to_string())]
                .into_iter()
                .collect(),
            meshes: Default::default(),
            game_camera: None,
            sounds: Default::default(),
            particles: Default::default(),
            rigs: Default::default(),
            animations: Default::default(),
        };
        let scene_text = asset::format_document(&scene_doc).unwrap();
        // Material in the scene is resolved from the asset root (second root), not the scene folder.
        std::fs::write(&scene, &scene_text).unwrap();
        let new_dir = roots.assets.join("moved");
        std::fs::create_dir_all(&new_dir).unwrap();
        let moved = new_dir.join("wood.mat.ron");
        apply_moves(
            &roots,
            &[MovePlan {
                from: material.clone(),
                to: moved.clone(),
                follow: Vec::new(),
                kind: AssetKind::Material,
            }],
        )
        .unwrap();
        let rewritten = asset::parse_document(&std::fs::read_to_string(&scene).unwrap()).unwrap();
        let stored = rewritten.materials.get(GUID_A).unwrap();
        assert_ne!(stored, "materials/wood.mat.ron");
        let loaded = crate::scene_io::read(&scene).expect("the rewritten scene loads");
        let cube = loaded.scene.find_named("Cube").expect("cube");
        let mesh = loaded
            .scene
            .get::<scene::MeshRenderer>(cube)
            .unwrap()
            .unwrap();
        assert_eq!(mesh.material, scene::AssetId::parse(GUID_A).unwrap());
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn delete_paths_validates_everything_before_removing() {
        let project = root("delete");
        let roots = roots(&project);
        let inside = roots.assets.join("wood.png");
        std::fs::write(&inside, b"png").unwrap();
        let outside = project.parent().unwrap().join(format!(
            "engine-jobs-delete-outside-{}.png",
            std::process::id()
        ));
        std::fs::write(&outside, b"outside").unwrap();
        let err = delete_paths(&roots, &[inside.clone(), outside.clone()]).unwrap_err();
        assert!(err.contains("outside the project"), "{err}");
        assert!(inside.is_file());
        let removed = delete_paths(&roots, &[inside.clone()]).unwrap();
        assert_eq!(removed, vec![asset::lexical_absolute(&inside)]);
        assert!(!inside.exists());
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&project);
    }

    const OGG_BEEP: &[u8] = include_bytes!("../../asset/src/audio/testdata/beep.ogg");

    #[test]
    fn importing_audio_creates_its_sidecar_and_cooked_output() {
        let project = root("import-audio");
        let roots = roots(&project);
        let outside =
            std::env::temp_dir().join(format!("engine-jobs-import-audio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        let source = outside.join("hit.ogg");
        std::fs::write(&source, OGG_BEEP).unwrap();
        let outcome = import_files(&roots, &[source], &roots.assets, &|_, _, _| {}).unwrap();
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(outcome.copied, 1);
        let imported = roots.assets.join("hit.ogg");
        assert!(imported.is_file());
        let settings = asset::read_audio_import_settings(&imported)
            .unwrap()
            .expect("audio import settings are generated");
        let id = scene::AssetId::parse(&settings.guid).expect("valid audio guid");
        let snd = roots
            .assets
            .join("cooked")
            .join(format!("{}.snd", id.canonical()));
        assert!(snd.is_file(), "import cooks the audio");
        let header = asset::read_snd_header(&snd).expect("cooked header");
        assert!(header.frames > 0);
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn duplicating_audio_copies_the_sidecar_with_a_fresh_guid() {
        let project = root("duplicate-audio");
        let roots = roots(&project);
        let source = roots.assets.join("hit.ogg");
        std::fs::write(&source, OGG_BEEP).unwrap();
        let cooked = asset::prepare_audio(&source).unwrap();
        let copied = duplicate_assets(&roots, &[source.clone()]).unwrap();
        let copy = &copied[0];
        assert_eq!(copy, &roots.assets.join("hit-copy.ogg"));
        assert_eq!(std::fs::read(copy).unwrap(), OGG_BEEP);
        let original = asset::read_audio_import_settings(&source).unwrap().unwrap();
        let copied_settings = asset::read_audio_import_settings(copy)
            .unwrap()
            .expect("copied sidecar");
        assert_ne!(copied_settings.guid, original.guid);
        assert!(scene::AssetId::parse(&copied_settings.guid).is_some());
        assert!(
            !roots
                .assets
                .join("cooked")
                .join(format!("{}.snd", copied_settings.guid))
                .exists()
        );
        assert!(
            roots
                .assets
                .join("cooked")
                .join(format!("{}.snd", cooked.id.canonical()))
                .is_file()
        );
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn moving_audio_follows_its_sidecar_and_cooked_files() {
        let project = root("move-audio");
        let roots = roots(&project);
        let source = roots.assets.join("hit.ogg");
        std::fs::write(&source, OGG_BEEP).unwrap();
        let cooked = asset::prepare_audio(&source).unwrap();
        let id = cooked.id.canonical();
        let target = roots.assets.join("audio/hit.ogg");
        let target_dir = target.parent().unwrap().to_path_buf();
        let old_cooked = roots.assets.join("cooked");
        let new_cooked = target_dir.join("cooked");
        let plan = MovePlan {
            from: source.clone(),
            to: target.clone(),
            follow: vec![
                (
                    asset::audio_import_path(&source),
                    asset::audio_import_path(&target),
                ),
                (
                    old_cooked.join(format!("{id}.snd")),
                    new_cooked.join(format!("{id}.snd")),
                ),
                (
                    old_cooked.join(format!("{id}.rev")),
                    new_cooked.join(format!("{id}.rev")),
                ),
            ],
            kind: AssetKind::Audio,
        };
        apply_moves(&roots, &[plan]).unwrap();
        assert!(!source.exists());
        assert!(target.is_file());
        assert!(!asset::audio_import_path(&source).exists());
        assert!(asset::audio_import_path(&target).is_file());
        assert!(!old_cooked.join(format!("{id}.snd")).exists());
        assert!(new_cooked.join(format!("{id}.snd")).is_file());
        let _ = std::fs::remove_dir_all(&project);
    }
}

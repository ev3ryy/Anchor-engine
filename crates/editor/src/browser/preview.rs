use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use egui::{TextureHandle, Vec2};
use scene::MeshData;

use crate::browser::raster;
use crate::browser::thumbs::Cache;
use crate::browser::{
    AssetKind, Catalog, Entry, FileStamp, WAVEFORM_BUCKETS, WAVEFORM_MAX_FRAMES, WakeSlot, wake,
};
use crate::panels::{MaterialDraft, material_body};
use crate::{AudioPreviewView, EditorAction, MaterialBinding};

/// Extent of the enlarged preview.
const LARGE: u32 = 384;
/// Albedo sampled into the material sphere.
const SPHERE_MAP: u32 = 128;
const ALBEDO_CACHE: usize = 16;
const SCRIPT_LIMIT: usize = 256 * 1024;
const SCENE_NODE_PREVIEW: usize = 32;

struct Pixels {
    width: usize,
    height: usize,
    source_width: u32,
    source_height: u32,
    rgba: Vec<u8>,
}

impl Pixels {
    fn square(size: u32, rgba: Vec<u8>) -> Self {
        Self {
            width: size as usize,
            height: size as usize,
            source_width: size,
            source_height: size,
            rgba,
        }
    }
}

struct SceneSummary {
    guid: String,
    nodes: usize,
    materials: usize,
    meshes: usize,
    node_names: Vec<String>,
}

struct ScriptPreview {
    text: String,
    truncated: bool,
}

struct AudioPreviewData {
    channels: u16,
    sample_rate: u32,
    frames: u64,
    truncated: bool,
    peaks: Vec<f32>,
}

enum Job {
    Texture {
        id: u64,
        path: PathBuf,
    },
    Material {
        id: u64,
        path: PathBuf,
        document: asset::Material,
        yaw: f32,
        pitch: f32,
        extent: u32,
    },
    MeshLoad {
        id: u64,
        path: PathBuf,
    },
    MeshRender {
        id: u64,
        mesh: Arc<MeshData>,
        yaw: f32,
        pitch: f32,
        extent: u32,
    },
    Scene {
        id: u64,
        path: PathBuf,
    },
    Script {
        id: u64,
        path: PathBuf,
    },
    Audio {
        id: u64,
        path: PathBuf,
    },
    Rig {
        id: u64,
        path: PathBuf,
    },
    Animation {
        id: u64,
        path: PathBuf,
    },
}

impl Job {
    fn id(&self) -> u64 {
        match self {
            Self::Texture { id, .. }
            | Self::Material { id, .. }
            | Self::MeshLoad { id, .. }
            | Self::MeshRender { id, .. }
            | Self::Scene { id, .. }
            | Self::Script { id, .. }
            | Self::Audio { id, .. }
            | Self::Rig { id, .. }
            | Self::Animation { id, .. } => *id,
        }
    }
}

enum Response {
    Texture {
        id: u64,
        result: Result<Pixels, String>,
    },
    Material {
        id: u64,
        result: Result<Pixels, String>,
    },
    MeshLoaded {
        id: u64,
        result: Result<Arc<MeshData>, String>,
    },
    MeshRendered {
        id: u64,
        result: Result<Pixels, String>,
    },
    Scene {
        id: u64,
        result: Result<SceneSummary, String>,
    },
    Script {
        id: u64,
        result: Result<ScriptPreview, String>,
    },
    Audio {
        id: u64,
        result: Result<AudioPreviewData, String>,
    },
    Rig {
        id: u64,
        result: Result<animation::RigDocument, String>,
    },
    Animation {
        id: u64,
        result: Result<animation::ClipDocument, String>,
    },
    Failed {
        id: u64,
        message: String,
    },
}

struct WorkerShared {
    pending: Mutex<Option<Job>>,
    ready: Condvar,
    results: Sender<Response>,
    stop: AtomicBool,
    wake: Mutex<WakeSlot>,
}

struct Worker {
    shared: Arc<WorkerShared>,
    results: Receiver<Response>,
}

impl Worker {
    fn start(wake_slot: WakeSlot) -> Self {
        let (results, receiver) = mpsc::channel();
        let shared = Arc::new(WorkerShared {
            pending: Mutex::new(None),
            ready: Condvar::new(),
            results,
            stop: AtomicBool::new(false),
            wake: Mutex::new(wake_slot),
        });
        let worker_shared = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("asset-preview".to_string())
            .spawn(move || worker_loop(worker_shared));
        if let Err(err) = spawned {
            eprintln!("asset browser: failed to start the preview worker: {err}");
        }
        Self {
            shared,
            results: receiver,
        }
    }

    fn submit(&self, job: Job) {
        if let Ok(mut pending) = self.shared.pending.lock() {
            *pending = Some(job);
            self.shared.ready.notify_one();
        }
    }

    fn discard_pending(&self) {
        if let Ok(mut pending) = self.shared.pending.lock() {
            *pending = None;
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.ready.notify_all();
    }
}

#[derive(Default)]
struct WorkerState {
    sphere: Option<MeshData>,
    albedo: HashMap<(PathBuf, FileStamp), asset::Preview>,
}

fn worker_loop(shared: Arc<WorkerShared>) {
    let mut state = WorkerState::default();
    loop {
        let job = {
            let Ok(mut pending) = shared.pending.lock() else {
                return;
            };
            loop {
                if shared.stop.load(Ordering::Relaxed) {
                    break None;
                }
                if let Some(job) = pending.take() {
                    break Some(job);
                }
                match shared.ready.wait(pending) {
                    Ok(next) => pending = next,
                    Err(_) => return,
                }
            }
        };
        let Some(job) = job else {
            return;
        };
        let id = job.id();
        let response =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| execute(job, &mut state)))
                .unwrap_or_else(|_| Response::Failed {
                    id,
                    message: "preview render panicked".to_string(),
                });
        let sent = shared.results.send(response).is_ok();
        let slot = shared.wake.lock().ok().map(|slot| Arc::clone(&slot));
        if let Some(slot) = slot {
            wake(&slot);
        }
        if !sent {
            return;
        }
    }
}

fn execute(job: Job, state: &mut WorkerState) -> Response {
    match job {
        Job::Texture { id, path } => {
            let result = asset::texture_preview(&path, LARGE)
                .map(|preview| Pixels {
                    width: preview.width as usize,
                    height: preview.height as usize,
                    source_width: preview.source_width,
                    source_height: preview.source_height,
                    rgba: preview.rgba,
                })
                .map_err(|err| err.to_string());
            Response::Texture { id, result }
        }
        Job::Material {
            id,
            path,
            document,
            yaw,
            pitch,
            extent,
        } => {
            let sphere = state
                .sphere
                .get_or_insert_with(|| raster::primitive(scene::Primitive::Sphere));
            let albedo = document.albedo.as_ref().and_then(|stored| {
                let directory = path.parent().unwrap_or_else(|| Path::new("."));
                let source = asset::resolve_stored(stored, directory);
                let stamp = FileStamp::read(&source);
                let key = (source.clone(), stamp);
                if let Some(preview) = state.albedo.get(&key) {
                    return Some(preview.clone());
                }
                let preview = asset::texture_preview(&source, SPHERE_MAP).ok()?;
                if state.albedo.len() >= ALBEDO_CACHE {
                    state.albedo.clear();
                }
                state.albedo.insert(key, preview.clone());
                Some(preview)
            });
            let shade = raster::Shade {
                color: document.color,
                metallic: document.metallic,
                roughness: document.roughness,
                albedo,
            };
            let pixels = raster::render(sphere, yaw, pitch, extent, &shade);
            Response::Material {
                id,
                result: Ok(Pixels::square(extent, pixels)),
            }
        }
        Job::MeshLoad { id, path } => {
            let result = asset::read_mesh(&path)
                .map(Arc::new)
                .map_err(|err| err.to_string());
            Response::MeshLoaded { id, result }
        }
        Job::MeshRender {
            id,
            mesh,
            yaw,
            pitch,
            extent,
        } => {
            let pixels = raster::render(&mesh, yaw, pitch, extent, &raster::Shade::default());
            Response::MeshRendered {
                id,
                result: Ok(Pixels::square(extent, pixels)),
            }
        }
        Job::Scene { id, path } => {
            let result = std::fs::read_to_string(&path)
                .map_err(|err| err.to_string())
                .and_then(|text| asset::parse_document(&text).map_err(|err| err.to_string()))
                .map(|document| {
                    let node_names = document
                        .nodes
                        .iter()
                        .take(SCENE_NODE_PREVIEW)
                        .map(|node| {
                            node.name
                                .clone()
                                .filter(|name| !name.trim().is_empty())
                                .unwrap_or_else(|| format!("Node {}", node.id))
                        })
                        .collect();
                    SceneSummary {
                        guid: document.guid,
                        nodes: document.nodes.len(),
                        materials: document.materials.len(),
                        meshes: document.meshes.len(),
                        node_names,
                    }
                });
            Response::Scene { id, result }
        }
        Job::Script { id, path } => {
            let result = std::fs::read_to_string(&path)
                .map_err(|err| err.to_string())
                .map(|text| truncate_script(text));
            Response::Script { id, result }
        }
        Job::Audio { id, path } => Response::Audio {
            id,
            result: audio_preview(&path),
        },
        Job::Rig { id, path } => Response::Rig {
            id,
            result: asset::load_rig(&path)
                .map_err(|err| err.to_string())
                .and_then(|document| {
                    document.validate().map_err(|err| err.to_string())?;
                    Ok(document)
                }),
        },
        Job::Animation { id, path } => Response::Animation {
            id,
            result: asset::animation::load_clip(&path).map_err(|err| err.to_string()),
        },
    }
}

fn audio_preview(path: &Path) -> Result<AudioPreviewData, String> {
    let waveform = asset::audio_waveform(path, WAVEFORM_BUCKETS, WAVEFORM_MAX_FRAMES)
        .map_err(|err| err.to_string())?;
    let metadata = asset::audio_metadata(path).ok();
    Ok(AudioPreviewData {
        channels: metadata.map_or(waveform.channels, |meta| meta.channels),
        sample_rate: metadata.map_or(waveform.sample_rate, |meta| meta.sample_rate),
        frames: metadata.map_or(waveform.decoded_frames, |meta| meta.frames),
        truncated: waveform.truncated,
        peaks: waveform.peaks,
    })
}

struct AnimationDraft {
    document: animation::ClipDocument,
    dirty: bool,
}

/// The right-hand pane: the selected asset, enlarged and editable.
pub(crate) struct Pane {
    path: Option<PathBuf>,
    stamp: Option<FileStamp>,
    kind: Option<AssetKind>,
    image: Option<TextureHandle>,
    image_pending: Option<u64>,
    texture_size: Option<(u32, u32)>,
    yaw: f32,
    pitch: f32,
    error: Option<String>,
    /// A material loaded for editing, so a colour drag does not re-read the file every frame.
    material: Option<MaterialDraft>,
    import: Option<ImportDraft>,
    import_error: Option<String>,
    /// The material/mesh image is stale and must be rebuilt in the background.
    stale: bool,
    mesh: Option<Result<Arc<MeshData>, String>>,
    mesh_load_pending: Option<u64>,
    scene: Option<Result<SceneSummary, String>>,
    scene_pending: Option<u64>,
    script: Option<Result<ScriptPreview, String>>,
    script_pending: Option<u64>,
    audio: Option<Result<AudioPreviewData, String>>,
    audio_pending: Option<u64>,
    audio_volume: f32,
    particle: Option<particles::EffectDocument>,
    particle_error: Option<String>,
    particle_preview: ParticlePreview,
    particle_texture: Option<TextureHandle>,
    particle_playing: bool,
    particle_stretch: bool,
    particle_dirty: bool,
    rig_preview: Option<Result<animation::RigDocument, String>>,
    rig_pending: Option<u64>,
    animation_draft: Option<Result<AnimationDraft, String>>,
    animation_pending: Option<u64>,
    preview_stop: bool,
    worker: Option<Worker>,
    wake: WakeSlot,
    next_id: u64,
}

impl Default for Pane {
    fn default() -> Self {
        Self {
            path: None,
            stamp: None,
            kind: None,
            image: None,
            image_pending: None,
            texture_size: None,
            yaw: 0.7,
            pitch: 0.3,
            error: None,
            material: None,
            import: None,
            import_error: None,
            stale: true,
            mesh: None,
            mesh_load_pending: None,
            scene: None,
            scene_pending: None,
            script: None,
            script_pending: None,
            audio: None,
            audio_pending: None,
            audio_volume: 1.0,
            particle: None,
            particle_error: None,
            particle_preview: ParticlePreview::default(),
            particle_texture: None,
            particle_playing: true,
            particle_stretch: false,
            particle_dirty: false,
            rig_preview: None,
            rig_pending: None,
            animation_draft: None,
            animation_pending: None,
            preview_stop: false,
            worker: None,
            wake: Arc::new(OnceLock::new()),
            next_id: 1,
        }
    }
}

struct ImportDraft {
    settings: asset::ImportSettings,
    exists: bool,
    dirty: bool,
}

impl Pane {
    pub(crate) fn set_wake_slot(&mut self, wake_slot: WakeSlot) {
        self.wake = Arc::clone(&wake_slot);
        if let Some(worker) = &self.worker
            && let Ok(mut slot) = worker.shared.wake.lock()
        {
            *slot = wake_slot;
        }
    }

    pub(crate) fn forget_all(&mut self) {
        self.preview_stop = true;
        self.clear_state();
        if let Some(worker) = &self.worker {
            worker.discard_pending();
        }
    }

    pub(crate) fn forget(&mut self, path: &Path) {
        if self.path.as_deref() == Some(path) {
            self.forget_all();
        }
    }

    pub(crate) fn take_stop(&mut self) -> bool {
        std::mem::take(&mut self.preview_stop)
    }

    fn clear_state(&mut self) {
        self.path = None;
        self.stamp = None;
        self.kind = None;
        self.image = None;
        self.image_pending = None;
        self.texture_size = None;
        self.material = None;
        self.import = None;
        self.import_error = None;
        self.mesh = None;
        self.mesh_load_pending = None;
        self.scene = None;
        self.scene_pending = None;
        self.script = None;
        self.script_pending = None;
        self.audio = None;
        self.audio_pending = None;
        self.particle = None;
        self.particle_error = None;
        self.particle_preview = ParticlePreview::default();
        self.particle_texture = None;
        self.particle_playing = true;
        self.particle_stretch = false;
        self.particle_dirty = false;
        self.rig_preview = None;
        self.rig_pending = None;
        self.animation_draft = None;
        self.animation_pending = None;
        self.error = None;
        self.stale = true;
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    fn submit(&mut self, job: Job) {
        if self.worker.is_none() {
            self.worker = Some(Worker::start(Arc::clone(&self.wake)));
        }
        if let Some(worker) = &self.worker {
            worker.submit(job);
        }
    }

    pub(crate) fn pump(&mut self, ctx: &egui::Context) {
        let mut responses = Vec::new();
        if let Some(worker) = &self.worker {
            while let Ok(response) = worker.results.try_recv() {
                responses.push(response);
            }
        }
        for response in responses {
            self.apply_response(ctx, response);
        }
    }

    fn apply_response(&mut self, ctx: &egui::Context, response: Response) {
        match response {
            Response::Texture { id, result } => {
                if self.image_pending != Some(id) {
                    return;
                }
                if let Ok(pixels) = &result {
                    self.texture_size = Some((pixels.source_width, pixels.source_height));
                }
                self.finish_image(ctx, result);
            }
            Response::Material { id, result } | Response::MeshRendered { id, result } => {
                if self.image_pending != Some(id) {
                    return;
                }
                self.finish_image(ctx, result);
            }
            Response::MeshLoaded { id, result } => {
                if self.mesh_load_pending != Some(id) {
                    return;
                }
                self.mesh_load_pending = None;
                match result {
                    Ok(mesh) => {
                        self.mesh = Some(Ok(mesh));
                        self.error = None;
                    }
                    Err(err) => self.mesh = Some(Err(err)),
                }
            }
            Response::Scene { id, result } => {
                if self.scene_pending != Some(id) {
                    return;
                }
                self.scene_pending = None;
                self.scene = Some(result);
            }
            Response::Script { id, result } => {
                if self.script_pending != Some(id) {
                    return;
                }
                self.script_pending = None;
                self.script = Some(result);
            }
            Response::Audio { id, result } => {
                if self.audio_pending != Some(id) {
                    return;
                }
                self.audio_pending = None;
                self.audio = Some(result);
            }
            Response::Rig { id, result } => {
                if self.rig_pending != Some(id) {
                    return;
                }
                self.rig_pending = None;
                self.rig_preview = Some(result);
            }
            Response::Animation { id, result } => {
                if self.animation_pending != Some(id) {
                    return;
                }
                self.animation_pending = None;
                self.animation_draft = Some(result.map(|document| AnimationDraft {
                    document,
                    dirty: false,
                }));
            }
            Response::Failed { id, message } => {
                if self.image_pending == Some(id) {
                    self.image_pending = None;
                    self.error = Some(message.clone());
                }
                if self.mesh_load_pending == Some(id) {
                    self.mesh_load_pending = None;
                    self.mesh = Some(Err(message.clone()));
                }
                if self.scene_pending == Some(id) {
                    self.scene_pending = None;
                    self.scene = Some(Err(message.clone()));
                }
                if self.script_pending == Some(id) {
                    self.script_pending = None;
                    self.script = Some(Err(message.clone()));
                }
                if self.audio_pending == Some(id) {
                    self.audio_pending = None;
                    self.audio = Some(Err(message.clone()));
                }
                if self.rig_pending == Some(id) {
                    self.rig_pending = None;
                    self.rig_preview = Some(Err(message.clone()));
                }
                if self.animation_pending == Some(id) {
                    self.animation_pending = None;
                    self.animation_draft = Some(Err(message));
                }
            }
        }
    }

    fn finish_image(&mut self, ctx: &egui::Context, result: Result<Pixels, String>) {
        self.image_pending = None;
        match result {
            Ok(pixels) => {
                let Some(path) = self.path.clone() else {
                    return;
                };
                match upload_pixels(ctx, &path, pixels) {
                    Ok(texture) => {
                        self.image = Some(texture);
                        self.error = None;
                    }
                    Err(err) => self.error = Some(err),
                }
            }
            Err(err) => self.error = Some(err),
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        entry: &Entry,
        bindings: &[MaterialBinding],
        material_usage: &HashMap<scene::AssetId, usize>,
        catalog: &Catalog,
        thumbs: &mut Cache,
        actions: &mut Vec<EditorAction>,
        window: &window::winit::window::Window,
        audio_preview: AudioPreviewView<'_>,
    ) {
        let path = entry.path.as_path();
        let kind = entry.kind;
        let stamp = entry.stamp;
        if self.path.as_deref() != Some(path)
            || self.stamp != Some(stamp)
            || self.kind != Some(kind)
        {
            if self.kind == Some(AssetKind::Audio) || audio_preview.active_path.is_some() {
                actions.push(EditorAction::AudioPreviewStop);
            }
            self.clear_state();
            self.path = Some(path.to_path_buf());
            self.stamp = Some(stamp);
            self.kind = Some(kind);
            self.yaw = 0.7;
            self.pitch = 0.3;
            if let Some(worker) = &self.worker {
                worker.discard_pending();
            }
        }
        let material_uses = entry
            .id
            .and_then(|id| material_usage.get(&id).copied())
            .unwrap_or(0);
        ui.horizontal(|ui| {
            ui.heading(file_label(path));
            if ui.button(kind_action_label(kind)).clicked() {
                crate::browser::push_asset_action(actions, path, kind);
            }
        });
        ui.label(egui::RichText::new(&entry.rel).monospace().small());
        if let Some(id) = entry.id {
            ui.label(
                egui::RichText::new(format!("GUID {}", id.canonical()))
                    .monospace()
                    .small(),
            );
        }
        ui.label(format!("Size {}", format_size(entry.stamp.len)));
        if let Some(detail) = &entry.detail {
            ui.label(detail);
        }
        if kind == AssetKind::Material {
            ui.label(format!(
                "Used by {} entity(ies) in the current scene",
                material_uses
            ));
        }
        if matches!(kind, AssetKind::Texture | AssetKind::Hdri) {
            ui.label(format!("Path {}", path.display()));
        }
        if let Some(problem) = &entry.problem {
            egui::Frame::group(ui.style())
                .fill(egui::Color32::from_rgb(60, 24, 20))
                .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(190, 60, 40)))
                .show(ui, |ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(240, 130, 100),
                        format!("Problem: {problem}"),
                    );
                });
        }
        ui.separator();
        match kind {
            AssetKind::Texture | AssetKind::Hdri => self.texture_pane(ui, path, kind, actions),
            AssetKind::Material => self.material_pane(
                ui,
                path,
                material_uses,
                bindings,
                catalog,
                thumbs,
                actions,
                window,
            ),
            AssetKind::Mesh => self.mesh_pane(ui, path),
            AssetKind::Model => self.model_pane(ui, path, entry.stamp.len),
            AssetKind::Scene | AssetKind::Prefab => self.scene_pane(ui, path),
            AssetKind::Script => self.script_pane(ui, path),
            AssetKind::Audio => self.audio_pane(ui, path, actions, audio_preview),
            AssetKind::Particle => self.particle_pane(ui, path, actions),
            AssetKind::Rig => self.rig_pane(ui, path),
            AssetKind::Animation => self.animation_pane(ui, path, actions),
        }
    }

    fn rig_pane(&mut self, ui: &mut egui::Ui, path: &Path) {
        if self.rig_preview.is_none() && self.rig_pending.is_none() {
            let id = self.next_id();
            self.rig_pending = Some(id);
            self.submit(Job::Rig {
                id,
                path: path.to_path_buf(),
            });
        }
        match &self.rig_preview {
            Some(Ok(document)) => {
                ui.label(format!("Rig {}", document.name));
                ui.label(format!("{} joints", document.joints.len()));
                if document.joints.len() > animation::SOFT_JOINT_LIMIT {
                    ui.colored_label(
                        egui::Color32::from_rgb(230, 170, 70),
                        format!(
                            "{} joints is above the soft limit of {}",
                            document.joints.len(),
                            animation::SOFT_JOINT_LIMIT
                        ),
                    );
                }
                egui::CollapsingHeader::new("Joints")
                    .default_open(false)
                    .show(ui, |ui| {
                        for joint in &document.joints {
                            let parent = joint.parent.as_deref().unwrap_or("-");
                            ui.label(format!("{} ← {}", joint.name, parent));
                        }
                    });
            }
            Some(Err(err)) => {
                let err = err.clone();
                ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
            }
            None => {
                ui.label("Loading…");
            }
        }
    }

    fn animation_pane(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        actions: &mut Vec<EditorAction>,
    ) {
        if self.animation_draft.is_none() && self.animation_pending.is_none() {
            let id = self.next_id();
            self.animation_pending = Some(id);
            self.submit(Job::Animation {
                id,
                path: path.to_path_buf(),
            });
        }
        match self.animation_draft.as_mut() {
            Some(Ok(draft)) => animation_editor(ui, path, draft, actions),
            Some(Err(err)) => {
                let err = err.clone();
                ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
            }
            None => {
                ui.label("Loading…");
            }
        }
    }

    fn texture_pane(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        kind: AssetKind,
        actions: &mut Vec<EditorAction>,
    ) {
        if self.image.is_none() && self.image_pending.is_none() && self.error.is_none() {
            let id = self.next_id();
            self.image_pending = Some(id);
            self.submit(Job::Texture {
                id,
                path: path.to_path_buf(),
            });
        }
        show_image(ui, self.image.as_ref(), &self.error);
        if let Some((width, height)) = self.texture_size {
            ui.label(format!("Source: {width} × {height} px"));
        }
        ui.separator();
        self.import_editor(ui, path, kind, actions);
    }

    fn import_editor(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        kind: AssetKind,
        actions: &mut Vec<EditorAction>,
    ) {
        if self.import.is_none() && self.import_error.is_none() {
            match asset::read_import_settings(path) {
                Ok(Some(settings)) => {
                    self.import = Some(ImportDraft {
                        settings,
                        exists: true,
                        dirty: false,
                    });
                }
                Ok(None) => {
                    self.import = Some(ImportDraft {
                        settings: default_settings(kind),
                        exists: false,
                        dirty: false,
                    });
                }
                Err(err) => self.import_error = Some(err.to_string()),
            }
        }
        if let Some(err) = &self.import_error {
            ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
            return;
        }
        let Some(draft) = self.import.as_mut() else {
            return;
        };
        ui.label("Import");
        ui.horizontal(|ui| {
            ui.label("Usage");
            let mut usage = draft.settings.usage;
            egui::ComboBox::from_id_salt(("import-usage", path))
                .selected_text(usage_name(usage))
                .show_ui(ui, |ui| {
                    for value in [
                        asset::TextureUsage::Color,
                        asset::TextureUsage::Normal,
                        asset::TextureUsage::Linear,
                        asset::TextureUsage::Orm,
                        asset::TextureUsage::Hdri,
                    ] {
                        ui.selectable_value(&mut usage, value, usage_name(value));
                    }
                });
            if usage != draft.settings.usage {
                draft.settings.usage = usage;
                draft.dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Max extent");
            let mut extent = draft.settings.max_extent;
            ui.add(
                egui::DragValue::new(&mut extent)
                    .range(128..=8192)
                    .speed(16.0),
            );
            if extent != draft.settings.max_extent {
                draft.settings.max_extent = extent;
                draft.dirty = true;
            }
        });
        ui.horizontal(|ui| {
            if draft.exists {
                if ui
                    .add_enabled(draft.dirty, egui::Button::new("Save and recook"))
                    .clicked()
                {
                    let written = {
                        let _guard = asset::lock_file_ops();
                        asset::write_import_settings(path, &draft.settings)
                    };
                    match written {
                        Ok(()) => {
                            draft.exists = true;
                            draft.dirty = false;
                            actions.push(EditorAction::RecookTexture {
                                path: path.to_path_buf(),
                            });
                        }
                        Err(err) => actions.push(EditorAction::Status(err.to_string())),
                    }
                }
                if ui.button("Revert").clicked() {
                    draft.dirty = false;
                    draft.settings = asset::read_import_settings(path)
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| default_settings(kind));
                }
            } else if ui.button("Create import settings").clicked() {
                let written = {
                    let _guard = asset::lock_file_ops();
                    asset::write_import_settings(path, &draft.settings)
                };
                match written {
                    Ok(()) => {
                        draft.exists = true;
                        draft.dirty = false;
                        actions.push(EditorAction::RecookTexture {
                            path: path.to_path_buf(),
                        });
                    }
                    Err(err) => actions.push(EditorAction::Status(err.to_string())),
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn material_pane(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        usage: usize,
        bindings: &[MaterialBinding],
        catalog: &Catalog,
        thumbs: &mut Cache,
        actions: &mut Vec<EditorAction>,
        window: &window::winit::window::Window,
    ) {
        if self.material.is_none() && self.error.is_none() {
            match asset::load_material(path) {
                Ok(document) => self.material = Some(MaterialDraft::new(document)),
                Err(err) => self.error = Some(err.to_string()),
            }
        }
        if let Some(err) = &self.error {
            if self.material.is_none() {
                ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
                return;
            }
        }
        if (self.image.is_none() || self.stale)
            && self.image_pending.is_none()
            && self.error.is_none()
        {
            let document = self.material.as_ref().map(|draft| draft.document.clone());
            if let Some(document) = document {
                let id = self.next_id();
                self.image_pending = Some(id);
                self.stale = false;
                self.submit(Job::Material {
                    id,
                    path: path.to_path_buf(),
                    document,
                    yaw: self.yaw,
                    pitch: self.pitch,
                    extent: LARGE,
                });
            }
        }
        if let Some(response) = show_image(ui, self.image.as_ref(), &self.error)
            && response.dragged()
        {
            self.stale = true;
            let delta = response.drag_delta();
            self.yaw += delta.x * 0.01;
            self.pitch = (self.pitch + delta.y * 0.01).clamp(-1.5, 1.5);
        }
        if usage > 1 {
            ui.colored_label(
                egui::Color32::from_rgb(230, 170, 70),
                format!("Shared by {usage} entities"),
            );
        }
        ui.separator();
        let id = egui::Id::new(("browser-material", path));
        let released = ui.input(|input| input.pointer.any_released());
        let _ = bindings;
        let Some(draft) = self.material.as_mut() else {
            return;
        };
        material_body(ui, id, draft, path, catalog, thumbs, actions, window);
        if draft.changed {
            actions.push(EditorAction::MaterialEdited {
                path: path.to_path_buf(),
                document: draft.document.clone(),
                write_disk: false,
            });
            self.error = None;
            self.stale = true;
        }
        if released && draft.changed {
            actions.push(EditorAction::MaterialEdited {
                path: path.to_path_buf(),
                document: draft.document.clone(),
                write_disk: true,
            });
            draft.changed = false;
        }
    }

    fn mesh_pane(&mut self, ui: &mut egui::Ui, path: &Path) {
        if self.mesh.is_none() && self.mesh_load_pending.is_none() && self.error.is_none() {
            let id = self.next_id();
            self.mesh_load_pending = Some(id);
            self.submit(Job::MeshLoad {
                id,
                path: path.to_path_buf(),
            });
        }
        let mesh = match &self.mesh {
            Some(Ok(mesh)) => Some(Arc::clone(mesh)),
            Some(Err(err)) => {
                let err = err.clone();
                ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
                None
            }
            None => {
                if let Some(err) = &self.error {
                    ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
                } else {
                    ui.label("Loading…");
                }
                None
            }
        };
        let Some(mesh) = mesh else {
            return;
        };
        if (self.image.is_none() || self.stale)
            && self.image_pending.is_none()
            && self.error.is_none()
        {
            let id = self.next_id();
            self.image_pending = Some(id);
            self.stale = false;
            self.submit(Job::MeshRender {
                id,
                mesh: Arc::clone(&mesh),
                yaw: self.yaw,
                pitch: self.pitch,
                extent: LARGE,
            });
        }
        if let Some(response) = show_image(ui, self.image.as_ref(), &self.error) {
            orbit(&response, self);
        }
        ui.separator();
        ui.label(format!("{} vertices", mesh.vertices.len()));
        ui.label(format!("{} triangles", mesh.indices.len() / 3));
    }

    fn model_pane(&mut self, ui: &mut egui::Ui, path: &Path, len: u64) {
        ui.label("glTF / GLB");
        ui.label(format!("Size {}", format_size(len)));
        ui.label("Importing writes a scene, its meshes, materials and textures into the folder.");
        ui.label(relative(path));
    }

    fn scene_pane(&mut self, ui: &mut egui::Ui, path: &Path) {
        if self.scene.is_none() && self.scene_pending.is_none() {
            let id = self.next_id();
            self.scene_pending = Some(id);
            self.submit(Job::Scene {
                id,
                path: path.to_path_buf(),
            });
        }
        match &self.scene {
            Some(Ok(info)) => {
                ui.label(format!("guid {}", info.guid));
                ui.label(format!("{} nodes", info.nodes));
                ui.label(format!("{} materials", info.materials));
                ui.label(format!("{} meshes", info.meshes));
                if !info.node_names.is_empty() {
                    egui::CollapsingHeader::new("Nodes")
                        .default_open(true)
                        .show(ui, |ui| {
                            for name in &info.node_names {
                                ui.label(name);
                            }
                            if info.nodes > info.node_names.len() {
                                ui.label(format!(
                                    "… and {} more",
                                    info.nodes - info.node_names.len()
                                ));
                            }
                        });
                }
            }
            Some(Err(err)) => {
                let err = err.clone();
                ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
            }
            None => {
                ui.label("Loading…");
            }
        }
    }

    fn script_pane(&mut self, ui: &mut egui::Ui, path: &Path) {
        if self.script.is_none() && self.script_pending.is_none() {
            let id = self.next_id();
            self.script_pending = Some(id);
            self.submit(Job::Script {
                id,
                path: path.to_path_buf(),
            });
        }
        match &self.script {
            Some(Ok(preview)) => {
                ui.add(
                    egui::Label::new(egui::RichText::new(preview.text.clone()).monospace())
                        .selectable(true),
                );
                if preview.truncated {
                    ui.label(format!("Preview truncated to {} KiB", SCRIPT_LIMIT / 1024));
                }
            }
            Some(Err(err)) => {
                let err = err.clone();
                ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
            }
            None => {
                ui.label("Loading…");
            }
        }
    }

    fn audio_pane(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        actions: &mut Vec<EditorAction>,
        preview: AudioPreviewView<'_>,
    ) {
        if self.audio.is_none() && self.audio_pending.is_none() {
            let id = self.next_id();
            self.audio_pending = Some(id);
            self.submit(Job::Audio {
                id,
                path: path.to_path_buf(),
            });
        }
        match &self.audio {
            Some(Ok(data)) => {
                ui.label(format!(
                    "{} · {} · {} Hz",
                    format_duration(data.frames, data.sample_rate),
                    channel_label(data.channels),
                    data.sample_rate,
                ));
                draw_waveform(ui, &data.peaks);
                if data.truncated {
                    ui.label("Waveform covers the first decoded seconds of a long file");
                }
            }
            Some(Err(err)) => {
                let err = err.clone();
                ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
            }
            None => {
                ui.label("Computing waveform…");
            }
        }
        ui.separator();
        let active = preview.active_path.is_some_and(|active| active == path);
        ui.horizontal(|ui| {
            let button = if active { "Stop" } else { "Play" };
            let play = ui.add_enabled(preview.available, egui::Button::new(button));
            if play.clicked() {
                if active {
                    actions.push(EditorAction::AudioPreviewStop);
                } else {
                    actions.push(EditorAction::AudioPreviewPlay {
                        path: path.to_path_buf(),
                        volume: self.audio_volume,
                    });
                }
            }
            ui.label("Volume");
            let changed = ui
                .add(egui::Slider::new(&mut self.audio_volume, 0.0..=1.0).show_value(true))
                .changed();
            if changed {
                actions.push(EditorAction::AudioPreviewVolume {
                    volume: self.audio_volume,
                });
            }
        });
        if !preview.available {
            let reason = if preview.reason.is_empty() {
                "no audio output device"
            } else {
                preview.reason
            };
            ui.label(format!("Preview unavailable: {reason}"));
        }
    }

    fn particle_pane(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        actions: &mut Vec<EditorAction>,
    ) {
        if self.particle.is_none() && self.particle_error.is_none() {
            match asset::particle::load_effect(path) {
                Ok(document) => {
                    self.particle = Some(document);
                    self.particle_dirty = true;
                }
                Err(err) => self.particle_error = Some(err.to_string()),
            }
        }
        if let Some(err) = &self.particle_error {
            ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
            return;
        }
        let Some(_) = self.particle.as_ref() else {
            return;
        };
        ui.label("GPU preview unavailable in the asset pane; using CPU-visual preview");
        ui.horizontal(|ui| {
            let label = if self.particle_playing { "Pause" } else { "Play" };
            if ui.button(label).clicked() {
                self.particle_playing = !self.particle_playing;
            }
            if ui.button("Restart").clicked() {
                self.particle_dirty = true;
            }
            let mut stretch = self.particle_stretch;
            egui::ComboBox::from_id_salt("particle-preview-mode")
                .selected_text(if stretch {
                    "stretch"
                } else {
                    "camera-facing"
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut stretch, false, "camera-facing");
                    ui.selectable_value(&mut stretch, true, "stretch");
                });
            if stretch != self.particle_stretch {
                self.particle_stretch = stretch;
                self.particle_dirty = true;
            }
        });
        let dt = ui.input(|input| input.stable_dt.min(0.1));
        if self.particle_dirty {
            if let Some(document) = self.particle.as_ref() {
                self.particle_preview
                    .rebuild(document, self.particle_stretch);
            }
            self.particle_dirty = false;
        }
        if let Some(document) = self.particle.as_ref() {
            if self.particle_playing {
                ui.ctx().request_repaint();
            }
            self.particle_preview
                .advance(dt, self.particle_playing, document);
        }
        if let Some(err) = &self.particle_preview.error {
            ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
        }
        if let Some(image) = self.particle_preview.image.take() {
            match self.particle_texture.as_mut() {
                Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                None => {
                    self.particle_texture = Some(ui.ctx().load_texture(
                        format!("particle-preview:{}", path.display()),
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            }
        }
        if let Some(texture) = self.particle_texture.as_ref() {
            let width = ui.available_width().max(1.0);
            let height = width * 2.0 / 3.0;
            ui.add(
                egui::Image::new(texture)
                    .fit_to_exact_size(egui::vec2(width, height))
                    .sense(egui::Sense::hover()),
            );
        }
        if let Some(document) = self.particle.as_ref() {
            ui.label(format!(
                "Atlas: {} columns x {} rows, {} frame(s)",
                document.atlas.columns, document.atlas.rows, document.atlas.count
            ));
            atlas_grid(ui, &document.atlas);
        }
        ui.separator();
        let id = egui::Id::new(("browser-particle", path));
        let mut changed = false;
        if let Some(document) = self.particle.as_mut() {
            changed = crate::panels::particle_body(ui, id, path, document);
        }
        if changed {
            self.particle_dirty = true;
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Save and recook").clicked()
                && let Some(document) = self.particle.as_ref()
            {
                actions.push(EditorAction::ParticleEdited {
                    path: path.to_path_buf(),
                    document: document.clone(),
                    write_disk: true,
                });
                self.particle_dirty = true;
            }
            if ui.button("Revert").clicked() {
                self.particle = None;
                self.particle_error = None;
                self.particle_dirty = true;
            }
        });
    }
}

const PREVIEW_WIDTH: usize = 240;
const PREVIEW_HEIGHT: usize = 160;

#[derive(Default)]
struct ParticlePreview {
    runtime: Option<particles::CpuRuntime>,
    commands: particles::ParticleCommandBuffer,
    instance: Option<u64>,
    tick: u64,
    accumulator: f32,
    error: Option<String>,
    pixels: Vec<u8>,
    image: Option<egui::ColorImage>,
    view_center: glam::Vec2,
    view_extent: f32,
}

impl ParticlePreview {
    fn rebuild(&mut self, document: &particles::EffectDocument, stretch: bool) {
        self.runtime = None;
        self.instance = None;
        self.commands.clear();
        self.tick = 0;
        self.accumulator = 0.0;
        self.error = None;
        self.image = None;
        self.view_center = glam::Vec2::ZERO;
        self.view_extent = 0.0;
        let mut preview = document.clone();
        preview.simulation = particles::SimulationMode::Cpu;
        preview.deterministic = false;
        for emitter in &mut preview.emitters {
            emitter.events.clear();
        }
        preview.render = if stretch {
            particles::RenderMode::Stretch
        } else {
            particles::RenderMode::Billboard
        };
        if let Err(err) = preview.validate() {
            self.error = Some(err.to_string());
            return;
        }
        let cooked = match particles::cook_document(&preview, 0) {
            Ok(cooked) => cooked,
            Err(err) => {
                self.error = Some(err.to_string());
                return;
            }
        };
        let mut runtime = particles::CpuRuntime::new();
        let mut desc = particles::CpuInstanceDesc::new(Arc::new(cooked));
        desc.seed = 1;
        desc.component_seed = 1;
        desc.stable_order = 1;
        match runtime.activate(desc) {
            Ok(id) => self.instance = Some(id),
            Err(particles::AdmissionRejection::BudgetExhausted) => {
                self.error = Some("preview budget_exhausted on CPU pool (16384 slots)".to_string());
                return;
            }
            Err(particles::AdmissionRejection::Unsupported) => {
                self.error = Some("preview effect is unsupported".to_string());
                return;
            }
        }
        self.runtime = Some(runtime);
        self.pixels = vec![0; PREVIEW_WIDTH * PREVIEW_HEIGHT * 4];
        for pixel in self.pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[16, 18, 22, 255]);
        }
        self.raster(&[], 0.0);
        self.image = Some(egui::ColorImage::from_rgba_unmultiplied(
            [PREVIEW_WIDTH, PREVIEW_HEIGHT],
            &self.pixels,
        ));
    }

    fn advance(&mut self, dt: f32, playing: bool, _document: &particles::EffectDocument) {
        let Some(runtime) = self.runtime.as_mut() else {
            return;
        };
        if self.instance.is_none() {
            return;
        }
        if playing {
            self.accumulator += dt.clamp(0.0, 0.1);
            let mut steps = 0;
            while self.accumulator >= particles::SIM_TICK && steps < 4 {
                let snapshot = particles::ColliderSnapshot::default();
                runtime.step(self.tick, &snapshot, &mut self.commands);
                self.tick += 1;
                self.accumulator -= particles::SIM_TICK;
                steps += 1;
            }
            if steps == 4 {
                self.accumulator = 0.0;
            }
        }
        let mut frame = Vec::new();
        runtime.pack_into(1.0, &[0], &mut frame);
        self.raster(&frame, if playing { dt } else { 0.0 });
        self.image = Some(egui::ColorImage::from_rgba_unmultiplied(
            [PREVIEW_WIDTH, PREVIEW_HEIGHT],
            &self.pixels,
        ));
    }

    fn raster(&mut self, particles: &[particles::RenderParticle], dt: f32) {
        if self.pixels.len() != PREVIEW_WIDTH * PREVIEW_HEIGHT * 4 {
            self.pixels = vec![0; PREVIEW_WIDTH * PREVIEW_HEIGHT * 4];
        }
        for pixel in self.pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[16, 18, 22, 255]);
        }
        if particles.is_empty() {
            return;
        }
        let mut min = glam::Vec2::splat(f32::MAX);
        let mut max = glam::Vec2::splat(f32::MIN);
        let mut any = false;
        for particle in particles {
            let p = glam::Vec2::new(particle.position[0], particle.position[1]);
            if p.is_finite() {
                min = min.min(p);
                max = max.max(p);
                any = true;
            }
        }
        if !any {
            return;
        }
        let target_extent = (max - min).max_element().max(0.5) * 1.25;
        let target_center = (min + max) * 0.5;
        if self.view_extent <= 0.0 {
            self.view_center = target_center;
            self.view_extent = target_extent;
        } else if dt > 0.0 {
            let dt = dt.clamp(0.0, 0.1);
            let expand = 1.0 - (-dt / 0.16).exp();
            let settle = 1.0 - (-dt / 0.55).exp();
            let blend = if target_extent > self.view_extent {
                expand
            } else {
                settle
            };
            self.view_center = self.view_center.lerp(target_center, settle);
            self.view_extent += (target_extent - self.view_extent) * blend;
        }
        let extent = self.view_extent;
        let center = self.view_center;
        let scale = (PREVIEW_WIDTH.min(PREVIEW_HEIGHT) as f32 * 0.8) / extent;
        let mut order: Vec<usize> = (0..particles.len()).collect();
        order.sort_by(|&a, &b| {
            particles[a].position[2]
                .total_cmp(&particles[b].position[2])
                .then(a.cmp(&b))
        });
        let mut accum = vec![0.0f32; PREVIEW_WIDTH * PREVIEW_HEIGHT * 4];
        for &index in &order {
            let particle = &particles[index];
            let px = (particle.position[0] - center.x) * scale + PREVIEW_WIDTH as f32 * 0.5;
            let py = PREVIEW_HEIGHT as f32 * 0.5 - (particle.position[1] - center.y) * scale;
            if !px.is_finite() || !py.is_finite() {
                continue;
            }
            let radius = (particle.size * scale * 0.5).clamp(0.6, 64.0);
            let stretch = particle.flags & particles::PARTICLE_FLAG_STRETCH != 0;
            let additive = particle.flags & particles::PARTICLE_FLAG_ADDITIVE != 0;
            let mut dir = glam::Vec2::new(particle.velocity[0], particle.velocity[1]);
            if stretch && dir.length_squared() > 1.0e-4 {
                dir = dir.normalize();
            }
            let major = if stretch && dir.length_squared() > 1.0e-4 {
                radius * 2.0
            } else {
                radius
            };
            let minor = if stretch { radius * 0.65 } else { radius };
            let bounds = (major.max(minor) + 1.0).ceil() as i32;
            let cx = px.round() as i32;
            let cy = py.round() as i32;
            let color = particle.color;
            let r = color[0].clamp(0.0, 8.0);
            let g = color[1].clamp(0.0, 8.0);
            let b = color[2].clamp(0.0, 8.0);
            let a = color[3].clamp(0.0, 1.0);
            for oy in -bounds..=bounds {
                let y = cy + oy;
                if y < 0 || y >= PREVIEW_HEIGHT as i32 {
                    continue;
                }
                for ox in -bounds..=bounds {
                    let x = cx + ox;
                    if x < 0 || x >= PREVIEW_WIDTH as i32 {
                        continue;
                    }
                    let dx = x as f32 + 0.5 - px;
                    let dy = y as f32 + 0.5 - py;
                    let (along, across) = if stretch && dir.length_squared() > 1.0e-4 {
                        (dx * dir.x + dy * dir.y, -dx * dir.y + dy * dir.x)
                    } else {
                        (dx, dy)
                    };
                    let dist = ((along / major).powi(2) + (across / minor).powi(2)).sqrt();
                    if dist >= 1.0 {
                        continue;
                    }
                    let coverage = (1.0 - dist).clamp(0.0, 1.0);
                    let offset = ((y as usize) * PREVIEW_WIDTH + x as usize) * 4;
                    if additive {
                        accum[offset] += r * coverage;
                        accum[offset + 1] += g * coverage;
                        accum[offset + 2] += b * coverage;
                    } else {
                        let alpha = a * coverage;
                        accum[offset] += r * alpha;
                        accum[offset + 1] += g * alpha;
                        accum[offset + 2] += b * alpha;
                        accum[offset + 3] = accum[offset + 3] * (1.0 - alpha) + alpha;
                    }
                }
            }
        }
        for (index, pixel) in self.pixels.chunks_exact_mut(4).enumerate() {
            let base = index * 4;
            pixel[0] = ((accum[base] * 255.0).min(255.0)) as u8;
            pixel[1] = ((accum[base + 1] * 255.0).min(255.0)) as u8;
            pixel[2] = ((accum[base + 2] * 255.0).min(255.0)) as u8;
            pixel[3] = 255;
        }
    }
}

fn animation_editor(
    ui: &mut egui::Ui,
    path: &Path,
    draft: &mut AnimationDraft,
    actions: &mut Vec<EditorAction>,
) {
    let doc = &mut draft.document;
    let mut changed = false;
    ui.label("Clip source");
    ui.horizontal(|ui| {
        ui.label("Name");
        changed |= ui.text_edit_singleline(&mut doc.name).changed();
    });
    ui.horizontal(|ui| {
        ui.label("Looping");
        let previous = doc.looping;
        egui::ComboBox::from_id_salt(("animation-looping", path))
            .selected_text(match doc.looping {
                animation::Looping::Once => "once",
                animation::Looping::Loop => "loop",
                animation::Looping::PingPong => "ping_pong",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut doc.looping, animation::Looping::Once, "once");
                ui.selectable_value(&mut doc.looping, animation::Looping::Loop, "loop");
                ui.selectable_value(
                    &mut doc.looping,
                    animation::Looping::PingPong,
                    "ping_pong",
                );
            });
        changed |= doc.looping != previous;
    });
    ui.horizontal(|ui| {
        ui.label("Root motion");
        let previous = doc.root_motion;
        egui::ComboBox::from_id_salt(("animation-root-motion", path))
            .selected_text(match doc.root_motion {
                animation::RootMotionMode::None => "none",
                animation::RootMotionMode::Extract => "extract",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut doc.root_motion,
                    animation::RootMotionMode::None,
                    "none",
                );
                ui.selectable_value(
                    &mut doc.root_motion,
                    animation::RootMotionMode::Extract,
                    "extract",
                );
            });
        changed |= doc.root_motion != previous;
    });
    ui.horizontal(|ui| {
        ui.label("Duration");
        changed |= ui
            .add(
                egui::DragValue::new(&mut doc.duration)
                    .speed(0.01)
                    .range(0.001..=3600.0),
            )
            .changed();
        ui.label("seconds");
    });
    ui.horizontal(|ui| {
        ui.label("Rig");
        changed |= ui.text_edit_singleline(&mut doc.rig).changed();
    });
    if ui.checkbox(&mut doc.additive, "Additive").changed() {
        changed = true;
    }
    if doc.additive {
        let mut reference = doc.additive_reference.clone().unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label("Additive reference");
            if ui
                .add(
                    egui::TextEdit::singleline(&mut reference).hint_text("base.anim.ron"),
                )
                .changed()
            {
                doc.additive_reference = if reference.trim().is_empty() {
                    None
                } else {
                    Some(reference)
                };
                changed = true;
            }
        });
    }
    egui::CollapsingHeader::new("Bake")
        .default_open(false)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Rotation epsilon (deg)");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut doc.bake.rotation_epsilon_deg)
                            .speed(0.01)
                            .range(0.0..=180.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Translation epsilon");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut doc.bake.translation_epsilon)
                            .speed(0.0001)
                            .range(0.0..=1000.0)
                            .max_decimals(6),
                    )
                    .changed();
            });
        });
    ui.label(format!(
        "Events ({}), tracks ({})",
        doc.events.len(),
        doc.tracks.len()
    ));
    let mut remove_event: Option<usize> = None;
    for (index, event) in doc.events.iter_mut().enumerate() {
        ui.push_id(("animation-event", index), |ui| {
            ui.horizontal(|ui| {
                ui.label(format!("#{index}"));
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut event.time)
                            .speed(0.01)
                            .range(0.0..=3600.0)
                            .prefix("t="),
                    )
                    .changed();
                changed |= ui.text_edit_singleline(&mut event.name).changed();
                if ui.button("Remove").clicked() {
                    remove_event = Some(index);
                }
            });
        });
    }
    if let Some(index) = remove_event {
        doc.events.remove(index);
        changed = true;
    }
    if doc.events.len() < animation::MAX_EVENTS && ui.button("Add event").clicked() {
        doc.events.push(animation::EventDocument {
            time: 0.0,
            name: "event".to_string(),
        });
        changed = true;
    }
    if changed {
        draft.dirty = true;
    }
    ui.separator();
    ui.horizontal(|ui| {
        if ui.button("Save and recook").clicked() {
            actions.push(EditorAction::AnimationEdited {
                path: path.to_path_buf(),
                document: draft.document.clone(),
                write_disk: true,
            });
        }
        if ui.button("Revert").clicked() {
            match asset::animation::load_clip(path) {
                Ok(document) => {
                    draft.document = document;
                    draft.dirty = false;
                }
                Err(err) => actions.push(EditorAction::Status(err.to_string())),
            }
        }
        if draft.dirty {
            ui.label("unsaved");
        }
    });
    ui.label("Key curves are read-only in v1.");
}

fn atlas_grid(ui: &mut egui::Ui, atlas: &particles::AtlasSpec) {
    let columns = atlas.columns.max(1) as usize;
    let rows = atlas.rows.max(1) as usize;
    let count = atlas.count as usize;
    let cell = (ui.available_width() / columns as f32).min(32.0).max(8.0);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(cell * columns as f32, cell * rows as f32),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    for row in 0..rows {
        for column in 0..columns {
            let index = row * columns + column;
            if index >= count {
                continue;
            }
            let min = rect.min + egui::vec2(column as f32 * cell, row as f32 * cell);
            let cell_rect = egui::Rect::from_min_size(min, egui::vec2(cell - 2.0, cell - 2.0));
            painter.rect_filled(cell_rect, 1.0, egui::Color32::from_gray(48));
            painter.rect_stroke(
                cell_rect,
                1.0,
                egui::Stroke::new(1.0, egui::Color32::from_gray(110)),
                egui::StrokeKind::Inside,
            );
            painter.text(
                cell_rect.center(),
                egui::Align2::CENTER_CENTER,
                format!("{index}"),
                egui::FontId::monospace(10.0),
                egui::Color32::from_gray(210),
            );
        }
    }
}

fn channel_label(channels: u16) -> &'static str {
    if channels >= 2 { "stereo" } else { "mono" }
}

fn format_duration(frames: u64, sample_rate: u32) -> String {
    let seconds = frames as f64 / f64::from(sample_rate.max(1));
    if seconds >= 60.0 {
        let minutes = (seconds / 60.0).floor();
        let rest = seconds - minutes * 60.0;
        format!("{minutes:.0}:{rest:04.1}")
    } else {
        format!("{seconds:.2} s")
    }
}

fn draw_waveform(ui: &mut egui::Ui, peaks: &[f32]) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 72.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, egui::Color32::from_gray(24));
    let count = peaks.len().max(1);
    let bar_width = rect.width() / count as f32;
    let middle = rect.center().y;
    let half = rect.height() * 0.42;
    if peaks.is_empty() {
        painter.line_segment(
            [
                egui::pos2(rect.left(), middle),
                egui::pos2(rect.right(), middle),
            ],
            egui::Stroke::new(1.0, egui::Color32::from_gray(80)),
        );
        return;
    }
    for (index, &peak) in peaks.iter().enumerate() {
        let height = (peak.clamp(0.0, 1.0) * half).max(0.5);
        let x = rect.left() + (index as f32 + 0.5) * bar_width;
        painter.line_segment(
            [
                egui::pos2(x, middle - height),
                egui::pos2(x, middle + height),
            ],
            egui::Stroke::new(1.0, egui::Color32::from_rgb(120, 190, 255)),
        );
    }
}

/// Turns a drag over the preview into a new view direction.
fn orbit(response: &egui::Response, pane: &mut Pane) {
    if !response.dragged() {
        return;
    }
    let delta = response.drag_delta();
    if delta == Vec2::ZERO {
        return;
    }
    pane.yaw += delta.x * 0.01;
    pane.pitch = (pane.pitch + delta.y * 0.01).clamp(-1.5, 1.5);
    pane.stale = true;
    pane.error = None;
}

/// Draws the preview image; returns the response when there is one.
fn show_image(
    ui: &mut egui::Ui,
    texture: Option<&TextureHandle>,
    error: &Option<String>,
) -> Option<egui::Response> {
    if let Some(texture) = texture {
        let size = texture.size_vec2();
        let available = ui.available_width().max(1.0);
        let scale = (available / size.x).min(1.0);
        let side = (size.x * scale).max(1.0);
        let response = ui.add(
            egui::Image::new(texture)
                .fit_to_exact_size(Vec2::splat(side))
                .sense(egui::Sense::drag()),
        );
        Some(response)
    } else if let Some(error) = error {
        ui.colored_label(egui::Color32::from_rgb(220, 90, 90), error);
        None
    } else {
        ui.label("Loading…");
        None
    }
}

fn upload_pixels(
    ctx: &egui::Context,
    path: &Path,
    pixels: Pixels,
) -> Result<TextureHandle, String> {
    if pixels.width == 0
        || pixels.height == 0
        || pixels.rgba.len() != pixels.width * pixels.height * 4
    {
        return Err("preview image has an invalid size".to_string());
    }
    Ok(ctx.load_texture(
        format!("pane:{}", path.to_string_lossy()),
        egui::ColorImage::from_rgba_unmultiplied([pixels.width, pixels.height], &pixels.rgba),
        egui::TextureOptions::LINEAR,
    ))
}

fn default_settings(kind: AssetKind) -> asset::ImportSettings {
    asset::ImportSettings {
        guid: asset::new_guid(),
        usage: if kind == AssetKind::Hdri {
            asset::TextureUsage::Hdri
        } else {
            asset::TextureUsage::Color
        },
        max_extent: 2048,
        mip_filter: asset::MipFilter::Box,
        ao: None,
        roughness: None,
        metallic: None,
    }
}

pub(crate) fn usage_name(usage: asset::TextureUsage) -> &'static str {
    match usage {
        asset::TextureUsage::Color => "Color",
        asset::TextureUsage::Normal => "Normal",
        asset::TextureUsage::Linear => "Linear",
        asset::TextureUsage::Orm => "ORM",
        asset::TextureUsage::Hdri => "HDRI",
    }
}

fn kind_action_label(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Scene => "Open scene",
        AssetKind::Prefab => "Open prefab",
        AssetKind::Script => "Open in editor",
        AssetKind::Model => "Import model…",
        AssetKind::Material
        | AssetKind::Texture
        | AssetKind::Hdri
        | AssetKind::Audio
        | AssetKind::Particle
        | AssetKind::Mesh
        | AssetKind::Rig
        | AssetKind::Animation => "Reveal",
    }
}

fn truncate_script(mut text: String) -> ScriptPreview {
    if text.len() <= SCRIPT_LIMIT {
        return ScriptPreview {
            text,
            truncated: false,
        };
    }
    let mut end = SCRIPT_LIMIT;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    ScriptPreview {
        text,
        truncated: true,
    }
}

pub(crate) fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub(crate) fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| relative(path))
}

fn relative(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::{
        ParticlePreview, SCRIPT_LIMIT, audio_preview, format_duration, format_size, truncate_script,
    };
    const OGG_BEEP: &[u8] = include_bytes!("../../../asset/src/audio/testdata/beep.ogg");

    #[test]
    fn particle_preview_simulates_and_draws_a_cpu_visual_frame() {
        let ron = r#"(
            version: 1,
            guid: "11111111-1111-4111-8111-111111111111",
            simulation: gpu,
            deterministic: false,
            budget: (priority: 0),
            blend: alpha,
            render: billboard,
            lighting: unlit,
            texture: "textures/smoke.png",
            atlas: (columns: 1, rows: 1, count: 1),
            soft_distance: 0.0,
            collision_layers: [],
            emitters: [(
                name: "smoke",
                max_particles: 16,
                spawn: (rate: 0.0, bursts: [(time: 0.0, count: 4)], duration: 1.0, loop: false, delay: 0.0),
                shape: (kind: point),
                velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 0.0, speed: [1.0, 1.0]),
                lifetime: (1.0, 1.0),
                size: [(0.0, 0.5)],
                color: [(0.0, [1.0, 0.5, 0.25, 1.0])],
                rotation: (0.0, 0.0),
                frame: random,
                modules: [],
                events: []
            )]
        )"#;
        let document = particles::parse_effect(ron).unwrap();
        let mut preview = ParticlePreview::default();
        preview.rebuild(&document, false);
        assert!(preview.error.is_none(), "{:?}", preview.error);
        preview.advance(1.0 / 64.0, true, &document);
        let image = preview.image.as_ref().expect("preview image");
        assert_eq!(image.size, [super::PREVIEW_WIDTH, super::PREVIEW_HEIGHT]);
        assert!(
            preview
                .pixels
                .chunks_exact(4)
                .any(|pixel| pixel[0] > 30 || pixel[1] > 30),
            "preview must draw at least one particle"
        );
    }

    #[test]
    fn particle_preview_accepts_deterministic_effects_with_events() {
        let ron = r#"(
            version: 1,
            guid: "11111111-1111-4111-8111-111111111111",
            simulation: cpu,
            deterministic: true,
            budget: (priority: 0),
            blend: alpha,
            render: billboard,
            lighting: unlit,
            texture: "textures/smoke.png",
            atlas: (columns: 1, rows: 1, count: 1),
            soft_distance: 0.0,
            collision_layers: [],
            emitters: [(
                name: "smoke",
                max_particles: 16,
                spawn: (rate: 0.0, bursts: [(time: 0.0, count: 1)], duration: 1.0, loop: false, delay: 0.0),
                shape: (kind: point),
                velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 0.0, speed: [1.0, 1.0]),
                lifetime: (1.0, 1.0),
                size: [(0.0, 0.5)],
                color: [(0.0, [1.0, 0.5, 0.25, 1.0])],
                rotation: (0.0, 0.0),
                frame: random,
                modules: [],
                events: [death]
            )]
        )"#;
        let document = particles::parse_effect(ron).unwrap();
        let mut preview = ParticlePreview::default();
        preview.rebuild(&document, false);
        assert!(preview.error.is_none(), "{:?}", preview.error);
    }

    #[test]
    fn script_preview_truncates_on_a_utf8_boundary_and_marks_it() {
        let short = "return 1\n".to_string();
        let preview = truncate_script(short.clone());
        assert!(!preview.truncated);
        assert_eq!(preview.text, short);

        let mut long = "a".repeat(SCRIPT_LIMIT - 1);
        long.push('ж');
        long.push('b');
        let preview = truncate_script(long);
        assert!(preview.truncated);
        assert_eq!(preview.text.len(), SCRIPT_LIMIT - 1);
        assert!(preview.text.is_char_boundary(preview.text.len()));
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.0 KiB");
        assert_eq!(format_size(1536), "1.5 KiB");
        assert_eq!(format_size(1024 * 1024), "1.0 MiB");
    }

    #[test]
    fn audio_preview_returns_format_and_a_nonempty_waveform() {
        let root =
            std::env::temp_dir().join(format!("engine-audio-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("beep.ogg");
        std::fs::write(&path, OGG_BEEP).unwrap();
        let preview = audio_preview(&path).expect("beep decodes");
        assert!(preview.channels >= 1 && preview.channels <= 2);
        assert!(preview.sample_rate >= 1_000);
        assert!(preview.frames > 0);
        assert_eq!(preview.peaks.len(), crate::browser::WAVEFORM_BUCKETS);
        assert!(preview.peaks.iter().any(|peak| *peak > 0.0));
        assert!(preview.peaks.iter().all(|peak| (0.0..=1.0).contains(peak)));
        assert_eq!(format_duration(1_500, 1_000), "1.50 s");
        assert_eq!(format_duration(60_000, 1_000), "1:00.0");
        let _ = std::fs::remove_dir_all(&root);
    }
}


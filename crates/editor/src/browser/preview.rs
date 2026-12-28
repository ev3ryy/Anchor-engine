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
            | Self::Audio { id, .. } => *id,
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
        let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            execute(job, &mut state)
        }))
        .unwrap_or_else(|_| Response::Failed {
            id,
            message: "preview render panicked".to_string(),
        });
        let sent = shared.results.send(response).is_ok();
        let slot = shared
            .wake
            .lock()
            .ok()
            .map(|slot| Arc::clone(&slot));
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
                .and_then(|text| {
                    asset::parse_document(&text).map_err(|err| err.to_string())
                })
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
                    self.audio = Some(Err(message));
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
            AssetKind::Scene => self.scene_pane(ui, path),
            AssetKind::Script => self.script_pane(ui, path),
            AssetKind::Audio => self.audio_pane(ui, path, actions, audio_preview),
        }
    }

    fn texture_pane(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        kind: AssetKind,
        actions: &mut Vec<EditorAction>,
    ) {
        if self.image.is_none()
            && self.image_pending.is_none()
            && self.error.is_none()
        {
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
            ui.add(egui::DragValue::new(&mut extent).range(128..=8192).speed(16.0));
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
            let document = self
                .material
                .as_ref()
                .map(|draft| draft.document.clone());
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
                    ui.label(format!(
                        "Preview truncated to {} KiB",
                        SCRIPT_LIMIT / 1024
                    ));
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
                .add(
                    egui::Slider::new(&mut self.audio_volume, 0.0..=1.0)
                        .show_value(true),
                )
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
        egui::ColorImage::from_rgba_unmultiplied(
            [pixels.width, pixels.height],
            &pixels.rgba,
        ),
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
        AssetKind::Script => "Open in editor",
        AssetKind::Model => "Import model…",
        AssetKind::Material
        | AssetKind::Texture
        | AssetKind::Hdri
        | AssetKind::Audio
        | AssetKind::Mesh => "Reveal",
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
        SCRIPT_LIMIT, audio_preview, format_duration, format_size, truncate_script,
    };
    const OGG_BEEP: &[u8] = include_bytes!("../../../asset/src/audio/testdata/beep.ogg");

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
        let root = std::env::temp_dir().join(format!(
            "engine-audio-preview-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("beep.ogg");
        std::fs::write(&path, OGG_BEEP).unwrap();
        let preview = audio_preview(&path).expect("beep decodes");
        assert!(preview.channels >= 1 && preview.channels <= 2);
        assert!(preview.sample_rate >= 1_000);
        assert!(preview.frames > 0);
        assert_eq!(
            preview.peaks.len(),
            crate::browser::WAVEFORM_BUCKETS
        );
        assert!(preview.peaks.iter().any(|peak| *peak > 0.0));
        assert!(preview.peaks.iter().all(|peak| (0.0..=1.0).contains(peak)));
        assert_eq!(format_duration(1_500, 1_000), "1.50 s");
        assert_eq!(format_duration(60_000, 1_000), "1:00.0");
        let _ = std::fs::remove_dir_all(&root);
    }
}

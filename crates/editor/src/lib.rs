mod animation_preview;
pub mod browser;
mod collider_wire;
mod engine_settings;
mod gizmo;
mod history;
mod panels;
mod pick;
pub mod prefab;
mod scene_texture;
mod selection;
mod settings;
pub mod shell;

pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync + 'static>;

pub use engine_settings::{
    EngineSettings, EngineSettingsError, load_engine_settings, save_engine_settings,
};
pub use animation_preview::AnimationPreviewData;
pub use pick::MeshLookup;
pub use prefab::{PrefabInstanceRecord, PrefabInstances};
pub use settings::{EditorSettings, SettingsError, load_settings, save_settings};

use selection::Selection;

use egui_dock::DockState;
use panels::{Panels, Tab};
use render::ash::vk;
use window::winit::window::Window;

type GpuRenderer = egui_ash_renderer::Renderer<egui_ash_renderer::allocator::DefaultAllocator>;

pub struct MaterialBinding {
    pub id: scene::AssetId,
    pub path: std::path::PathBuf,
    pub document: asset::Material,
    pub error: Option<String>,
}

pub struct FrameView<'a> {
    pub camera: &'a render::Camera,
    pub scene: &'a mut scene::Scene,
    pub default_material: scene::AssetId,
    pub materials: &'a [MaterialBinding],
    pub dt: f32,
    pub extent: [u32; 2],
    pub status: &'a str,
    pub meshes: &'a dyn pick::MeshLookup,
    pub playback: PlaybackState,
    pub game_camera: Option<scene::Entity>,
    /// Script debug lines in world space: `(a, b, rgba)`.
    pub debug_lines: &'a [(glam::Vec3, glam::Vec3, [f32; 4])],
    /// Scripts skipped for the rest of the session, as `(entity name, error)`.
    pub failed_scripts: &'a [(String, String)],
    /// Console history, oldest first; `app` appends and the Console tab shows it.
    pub console: &'a mut Vec<String>,
    /// Project roots the asset browser indexes; `None` without a project.
    pub roots: Option<browser::Roots>,
    pub audio_preview: AudioPreviewView<'a>,
    /// Per-entity particle instance status reported by the runtime.
    pub particle_statuses: &'a [(scene::Entity, particles::InstanceStatus)],
    /// Per-entity resolved backend and reserved slice slots for the inspector.
    pub particle_instances: &'a [(scene::Entity, Option<particles::Backend>, u32)],
    pub particle_budget: ParticleBudgetView,
    pub texture_stats: render::TextureStats,
    /// Runtime status and diagnostics per entity with an `Animator`.
    pub animator_statuses: &'a [AnimatorStatusView],
    /// Prefab instance bindings of the edited scene.
    pub prefabs: &'a mut PrefabInstances,
    /// A recooked rig/animation is waiting for the next Play/Stop cycle.
    pub animation_restart_required: bool,
}

/// Inspector-facing runtime state for one `Animator` entity.
#[derive(Clone, Debug)]
pub struct AnimatorStatusView {
    pub entity: scene::Entity,
    pub status: scene::AnimatorStatus,
    pub message: Option<String>,
}

/// Read-only copy of the shared particle budget and diagnostics for the inspector and Stats.
#[derive(Clone, Copy, Debug, Default)]
pub struct ParticleBudgetView {
    pub cpu_capacity: u32,
    pub cpu_used: u32,
    pub gpu_capacity: u32,
    pub gpu_used: u32,
    pub gpu_available: bool,
    pub gpu_status: &'static str,
    pub gpu_pool_bytes: u64,
    pub active_instances: u32,
    pub deterministic_instances: u32,
    pub cpu_visual_instances: u32,
    pub gpu_instances: u32,
    pub budget_rejections: u64,
    pub spawn_drops: u64,
    pub cooked_version: u32,
}

/// Editor-facing state of the single browser audio preview voice, owned by `app`.
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioPreviewView<'a> {
    pub available: bool,
    pub reason: &'a str,
    /// Path being loaded or played, whether or not the preview pane still selects it.
    pub active_path: Option<&'a std::path::Path>,
}

/// Whether the simulation is running. `Paused` keeps the scene as it is and stops stepping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackState {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Debug)]
pub enum EditorAction {
    Open,
    ImportModel,
    Save,
    SaveAs,
    Play,
    Pause,
    Stop,
    RestartPlay,
    SetGameCamera(Option<scene::Entity>),
    AssignMaterial {
        entity: scene::Entity,
        path: std::path::PathBuf,
    },
    AssignSkybox {
        id: scene::AssetId,
        path: std::path::PathBuf,
    },
    MaterialEdited {
        path: std::path::PathBuf,
        document: asset::Material,
        write_disk: bool,
    },
    RestoreMaterials {
        entries: Vec<(std::path::PathBuf, asset::Material)>,
    },
    NewProject,
    OpenProject,
    ScaffoldProject,
    Status(String),
    OpenAsset {
        path: std::path::PathBuf,
        kind: browser::AssetKind,
    },
    RecookTexture {
        path: std::path::PathBuf,
    },
    AssignMesh {
        entity: scene::Entity,
        asset: scene::AssetId,
        path: std::path::PathBuf,
    },
    AssignAudio {
        id: scene::AssetId,
        path: std::path::PathBuf,
    },
    AssignParticle {
        id: scene::AssetId,
        path: std::path::PathBuf,
    },
    ParticleEdited {
        path: std::path::PathBuf,
        document: particles::EffectDocument,
        write_disk: bool,
    },
    AnimationEdited {
        path: std::path::PathBuf,
        document: animation::ClipDocument,
        write_disk: bool,
    },
    AudioPreviewPlay {
        path: std::path::PathBuf,
        volume: f32,
    },
    AudioPreviewStop,
    AudioPreviewVolume {
        volume: f32,
    },
    ImportFiles {
        paths: Vec<std::path::PathBuf>,
        folder: std::path::PathBuf,
    },
    Reveal {
        path: std::path::PathBuf,
    },
    CreatePrefab {
        entity: scene::Entity,
    },
}

#[derive(Debug)]
pub enum Error {
    Vulkan(vk::Result),
    Renderer(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Vulkan(err) => write!(f, "Vulkan error: {err}"),
            Self::Renderer(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for Error {}

fn apply_history(
    history: &mut history::History,
    scene: &mut scene::Scene,
    selection: &mut Selection,
    materials: &[MaterialBinding],
    actions: &mut Vec<EditorAction>,
    undo: bool,
) {
    let changed = if undo {
        history.undo(scene, selection, materials)
    } else {
        history.redo(scene, selection, materials)
    };
    if !changed {
        return;
    }
    if let Some(entries) = history.take_materials()
        && !entries.is_empty()
    {
        actions.push(EditorAction::RestoreMaterials { entries });
    }
}

pub struct Editor {
    // Drop fields after `Drop::drop`: the renderer while `device` is alive, then the pool handle.
    renderer: GpuRenderer,
    context: egui::Context,
    winit: egui_winit::State,
    dock: Option<DockState<Tab>>,
    primitives: Vec<egui::ClippedPrimitive>,
    pending_set: Vec<(egui::TextureId, egui::epaint::ImageDelta)>,
    pending_free: Vec<egui::TextureId>,
    free_ready: Vec<egui::TextureId>,
    viewport_rect: Option<egui::Rect>,
    selection: Selection,
    hierarchy: panels::HierarchyState,
    history: history::History,
    gizmo: gizmo::ObjectGizmo,
    scene: Option<scene_texture::SceneTexture>,
    pixels_per_point: f32,
    color_format: vk::Format,
    repaint: bool,
    engine: EngineSettings,
    engine_open: bool,
    msaa_supported: vk::SampleCountFlags,
    device: render::ash::Device,
    pool: vk::CommandPool,
    browser: browser::Browser,
    roots: Option<browser::Roots>,
    /// Filesystem work the browser asked for last frame; the app drains it.
    browser_requests: Vec<browser::Request>,
    animation_preview: animation_preview::AnimationPreview,
}

impl Editor {
    pub fn new(render: &mut render::Context, window: &Window) -> Result<Self, Error> {
        let device = render.device().clone();
        let pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
                    .queue_family_index(render.graphics_queue_family()),
                None,
            )
        }
        .map_err(Error::Vulkan)?;

        let color_format = render.color_format();
        let renderer = match GpuRenderer::with_default_allocator(
            render.instance(),
            render.physical_device(),
            device.clone(),
            dynamic_rendering(color_format),
            egui_ash_renderer::Options {
                in_flight_frames: 1,
                srgb_framebuffer: is_srgb(color_format),
                ..Default::default()
            },
        ) {
            Ok(renderer) => renderer,
            Err(err) => {
                unsafe { device.destroy_command_pool(pool, None) };
                return Err(Error::Renderer(err.to_string()));
            }
        };

        let context = egui::Context::default();
        let winit = egui_winit::State::new(
            context.clone(),
            egui::ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        let window_size = window.inner_size();
        let scene_view =
            match render.scene_target(window_size.width.max(1), window_size.height.max(1)) {
                Ok(view) => view,
                Err(err) => {
                    drop(renderer);
                    unsafe { device.destroy_command_pool(pool, None) };
                    return Err(from_render(err));
                }
            };

        let mut editor = Self {
            renderer,
            context,
            winit,
            dock: Some(panels::dock_state()),
            primitives: Vec::new(),
            pending_set: Vec::new(),
            pending_free: Vec::new(),
            free_ready: Vec::new(),
            viewport_rect: None,
            selection: Selection::default(),
            hierarchy: panels::HierarchyState::default(),
            history: history::History::default(),
            gizmo: gizmo::ObjectGizmo::default(),
            scene: None,
            pixels_per_point: window.scale_factor() as f32,
            color_format,
            repaint: false,
            engine: EngineSettings::fallback(),
            engine_open: false,
            msaa_supported: render.supported_msaa(),
            device,
            pool,
            browser: browser::Browser::default(),
            roots: None,
            browser_requests: Vec::new(),
            animation_preview: animation_preview::AnimationPreview::default(),
        };
        if let Err(err) = editor.bind_scene(scene_view) {
            return Err(from_render(err));
        }
        Ok(editor)
    }

    pub fn apply_settings(&mut self, settings: EditorSettings) {
        let mut layout = settings.layout();
        panels::ensure_console(&mut layout);
        panels::ensure_assets(&mut layout);
        panels::ensure_timeline(&mut layout);
        self.dock = Some(layout);
    }

    pub fn export_settings(&self) -> EditorSettings {
        match self.dock.clone() {
            Some(layout) => EditorSettings::from_layout(layout),
            None => EditorSettings::fallback(),
        }
    }

    pub fn apply_engine_settings(&mut self, settings: EngineSettings) {
        self.engine = settings;
    }

    pub fn export_engine_settings(&self) -> EngineSettings {
        self.engine.clone()
    }

    pub fn render_settings(&self) -> &render::RenderSettings {
        &self.engine.render
    }

    pub fn physics_settings(&self) -> &physics::PhysicsSettings {
        &self.engine.physics
    }

    pub fn game_settings(&self) -> &game::GameSettings {
        &self.engine.game
    }

    pub fn audio_settings(&self) -> &audio::AudioSettings {
        &self.engine.audio
    }

    /// Replaces the gameplay settings the Game panel edits, for a project that owns them.
    pub fn apply_game_settings(&mut self, settings: game::GameSettings) {
        self.engine.game = settings;
    }

    pub fn set_msaa_supported(&mut self, supported: vk::SampleCountFlags) {
        self.msaa_supported = supported;
    }

    pub fn on_window_event(
        &mut self,
        window: &Window,
        event: &window::winit::event::WindowEvent,
    ) -> bool {
        self.winit.on_window_event(window, event).repaint
    }

    /// Wakes the event loop from background asset work.
    pub fn set_wake(&mut self, wake: Wake) {
        self.browser.set_wake(wake);
    }

    pub fn begin_frame(&mut self, window: &Window, view: FrameView<'_>) -> Vec<EditorAction> {
        let _span = profile::span!("begin_frame", profile::COLOR_EDITOR);
        self.browser.apply_roots(view.roots.as_ref());
        let context = self.context.clone();
        self.browser.poll(&context);
        // Prime the preview from the selection before the UI draws the timeline.
        self.animation_preview.sync_from_scene(
            view.scene,
            &self.selection,
            self.browser.catalog(),
        );
        let mut dock = self.dock.take().unwrap_or_else(panels::dock_state);
        let mut selection = std::mem::take(&mut self.selection);
        let mut hierarchy = std::mem::take(&mut self.hierarchy);
        let mut history = std::mem::take(&mut self.history);
        let mut gizmo = std::mem::take(&mut self.gizmo);
        let mut animation_preview = std::mem::take(&mut self.animation_preview);
        let mut engine = std::mem::replace(&mut self.engine, EngineSettings::fallback());
        let mut engine_open = self.engine_open;
        let msaa_supported = self.msaa_supported;
        let mut viewport_rect = None;
        let mut viewport_px = self.viewport_pixels().unwrap_or([0, 0]);
        let mut actions = Vec::new();
        let mut material_usage: std::collections::HashMap<scene::AssetId, usize> =
            std::collections::HashMap::new();
        for (_, mesh) in view.scene.iter::<scene::MeshRenderer>() {
            *material_usage.entry(mesh.material).or_insert(0) += 1;
        }
        let mut browser = std::mem::take(&mut self.browser);
        let mut prefabs = std::mem::take(view.prefabs);
        if let Some(roots) = view.roots {
            self.roots = Some(roots.clone());
        }
        let scene = self.scene.as_ref().map(|scene| scene.id);
        let raw_input = self.winit.take_egui_input(window);
        let mut output = self.context.run_ui(raw_input, |ui| {
            let _span = profile::span!("ui", profile::COLOR_EDITOR);
            egui::Panel::top("menu").show(ui, |ui| {
                if !ui.ctx().text_edit_focused() {
                    match ui.input_mut(history::take_edit_command) {
                        Some(history::Command::Undo) => {
                            apply_history(
                                &mut history,
                                view.scene,
                                &mut selection,
                                view.materials,
                                &mut actions,
                                true,
                            );
                        }
                        Some(history::Command::Redo) => {
                            apply_history(
                                &mut history,
                                view.scene,
                                &mut selection,
                                view.materials,
                                &mut actions,
                                false,
                            );
                        }
                        None => {}
                    }
                }
                ui.horizontal(|ui| {
                    ui.menu_button("File", |ui| {
                        if ui.button("New Project...").clicked() {
                            actions.push(EditorAction::NewProject);
                        }
                        if ui.button("New Project from Template...").clicked() {
                            actions.push(EditorAction::ScaffoldProject);
                        }
                        if ui.button("Open Project...").clicked() {
                            actions.push(EditorAction::OpenProject);
                        }
                        ui.separator();
                        if ui.button("Open...").clicked() {
                            actions.push(EditorAction::Open);
                        }
                        if ui.button("Import Model...").clicked() {
                            actions.push(EditorAction::ImportModel);
                        }
                        if ui.button("Save").clicked() {
                            actions.push(EditorAction::Save);
                        }
                        if ui.button("Save As...").clicked() {
                            actions.push(EditorAction::SaveAs);
                        }
                    });
                    ui.menu_button("Edit", |ui| {
                        let undo = egui::KeyboardShortcut::new(egui::Modifiers::CTRL, egui::Key::Z);
                        let redo = egui::KeyboardShortcut::new(egui::Modifiers::CTRL, egui::Key::Y);
                        if ui
                            .add_enabled(
                                history.can_undo(),
                                egui::Button::new("Undo")
                                    .shortcut_text(ui.ctx().format_shortcut(&undo)),
                            )
                            .clicked()
                        {
                            apply_history(
                                &mut history,
                                view.scene,
                                &mut selection,
                                view.materials,
                                &mut actions,
                                true,
                            );
                        }
                        if ui
                            .add_enabled(
                                history.can_redo(),
                                egui::Button::new("Redo")
                                    .shortcut_text(ui.ctx().format_shortcut(&redo)),
                            )
                            .clicked()
                        {
                            apply_history(
                                &mut history,
                                view.scene,
                                &mut selection,
                                view.materials,
                                &mut actions,
                                false,
                            );
                        }
                        ui.separator();
                        if ui.button("Engine Settings...").clicked() {
                            engine_open = true;
                            ui.close();
                        }
                    });
                    if !view.status.is_empty() {
                        ui.label(view.status);
                    }
                    ui.separator();
                    let playing = view.playback == PlaybackState::Playing;
                    let stopped = view.playback == PlaybackState::Stopped;
                    if ui
                        .add_enabled(!playing, egui::Button::new("Play").shortcut_text("P"))
                        .clicked()
                    {
                        actions.push(EditorAction::Play);
                    }
                    if ui
                        .add_enabled(playing, egui::Button::new("Pause").shortcut_text("P"))
                        .clicked()
                    {
                        actions.push(EditorAction::Pause);
                    }
                    if ui
                        .add_enabled(!stopped, egui::Button::new("Stop").shortcut_text("Esc"))
                        .clicked()
                    {
                        actions.push(EditorAction::Stop);
                    }
                });
            });
            if engine_open {
                engine_settings::show_window(
                    ui.ctx(),
                    &mut engine_open,
                    &mut engine,
                    msaa_supported,
                );
            }
            let mut panels = Panels {
                debug_lines: view.debug_lines,
                viewport: &mut viewport_rect,
                viewport_px: &mut viewport_px,
                scene,
                world: view.scene,
                selection: &mut selection,
                hierarchy: &mut hierarchy,
                history: &mut history,
                gizmo: &mut gizmo,
                default_material: view.default_material,
                materials: view.materials,
                meshes: view.meshes,
                actions: &mut actions,
                window,
                camera: view.camera,
                dt: view.dt,
                extent: view.extent,
                playback: view.playback,
                game_camera: view.game_camera,
                failed_scripts: view.failed_scripts,
                console: view.console,
                browser: &mut browser,
                roots: self.roots.clone(),
                material_usage: &material_usage,
                audio_preview: view.audio_preview,
                particle_statuses: view.particle_statuses,
                particle_instances: view.particle_instances,
                particle_budget: view.particle_budget,
                texture_stats: view.texture_stats,
                animator_statuses: view.animator_statuses,
                animation_restart_required: view.animation_restart_required,
                animation_preview: &mut animation_preview,
            prefabs: &mut prefabs,
            };
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    egui_dock::DockArea::new(&mut dock).show_inside(ui, &mut panels);
                });
        });
        self.dock = Some(dock);
        history.finish_frame();
        selection.retain_valid(view.scene);
        self.selection = selection;
        self.hierarchy = hierarchy;
        self.history = history;
        self.gizmo = gizmo;
        self.browser = browser;
        self.animation_preview = animation_preview;
        *view.prefabs = prefabs;
        // Apply timeline clip/scrub changes made during this frame, then advance the preview.
        self.animation_preview.sync_from_scene(
            view.scene,
            &self.selection,
            self.browser.catalog(),
        );
        self.animation_preview.advance(view.dt, view.playback);
        actions.extend(self.browser.take_actions());
        self.browser_requests.extend(self.browser.take_requests());
        self.engine = engine;
        self.engine_open = engine_open;
        self.viewport_rect = viewport_rect;
        self.pixels_per_point = output.pixels_per_point;
        self.repaint = output
            .viewport_output
            .values()
            .any(|viewport| viewport.repaint_delay.is_zero());
        let set = std::mem::take(&mut output.textures_delta.set);
        let free = std::mem::take(&mut output.textures_delta.free);
        self.pending_set.extend(
            set.into_iter()
                .flat_map(|(id, deltas)| deltas.into_iter().map(move |delta| (id, delta))),
        );
        self.pending_free.extend(free);
        self.primitives = self
            .context
            .tessellate(output.shapes, output.pixels_per_point);
        self.winit
            .handle_platform_output(window, output.platform_output);
        actions
    }

    /// Renames, deletes and imports the asset browser queued while drawing this frame.
    pub fn take_browser_requests(&mut self) -> Vec<browser::Request> {
        std::mem::take(&mut self.browser_requests)
    }

    /// Drops cached thumbnails and a preview for a path the app renamed or deleted.
    pub fn forget_asset(&mut self, path: &std::path::Path) {
        self.browser.forget(path);
    }

    /// Invalidates caches for a recooked asset while keeping it selected.
    pub fn reload_asset(&mut self, path: &std::path::Path) {
        self.browser.reload(path);
    }

    /// Updates the browser's selection and caches after the app moved assets.
    pub fn apply_asset_moves(&mut self, moved: &[(std::path::PathBuf, std::path::PathBuf)]) {
        self.browser.apply_moves(moved);
    }

    /// Schedules an index rebuild, for a folder an import just filled.
    pub fn refresh_assets(&mut self) {
        self.browser.refresh();
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    /// Entities the last frame's viewport showed as selected, for the render outline.
    pub fn selected_entities(&self) -> Vec<scene::Entity> {
        self.selection.entities().to_vec()
    }

    /// Owned preview palette for the selected entity while playback is stopped.
    pub fn preview_animation_data(&self) -> Option<AnimationPreviewData> {
        self.animation_preview.preview_data()
    }

    pub fn clear_history(&mut self) {
        self.history = history::History::default();
    }

    /// Uploads `set` now and frees the previous frame's ids. This frame's frees wait until the
    /// next call, which runs only after that frame's fence has been waited.
    pub fn prepare(&mut self, queue: vk::Queue) -> Result<(), render::Error> {
        let _span = profile::span!("prepare", profile::COLOR_EDITOR);
        while let Some(id) = self.free_ready.first().copied() {
            self.renderer.free_texture(id).map_err(overlay_error)?;
            self.free_ready.remove(0);
        }

        let pending = std::mem::take(&mut self.pending_set);
        let mut rest = pending.into_iter();
        while let Some((id, delta)) = rest.next() {
            if let Err(err) = self.renderer.set_texture(queue, self.pool, id, &delta) {
                self.pending_set.push((id, delta));
                self.pending_set.extend(rest);
                return Err(overlay_error(err));
            }
        }

        self.free_ready.append(&mut self.pending_free);
        Ok(())
    }

    pub fn paint(&mut self, overlay: render::Overlay<'_>) -> Result<(), render::Error> {
        let _span = profile::span!("paint", profile::COLOR_EDITOR);
        if let Some(view) = overlay.scene_view {
            self.bind_scene(view)?;
        }
        let color = vk::RenderingAttachmentInfo::default()
            .image_view(overlay.color_view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(overlay.load_op)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: [0.10, 0.10, 0.10, 1.0],
                },
            });
        let rendering = vk::RenderingInfo::default()
            .render_area(vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: overlay.extent,
            })
            .layer_count(1)
            .color_attachments(std::slice::from_ref(&color));
        unsafe {
            overlay
                .device
                .cmd_begin_rendering(overlay.command_buffer, &rendering);
        }
        let drawn = self.renderer.cmd_draw(
            overlay.command_buffer,
            overlay.extent,
            self.pixels_per_point,
            &self.primitives,
        );
        unsafe {
            overlay.device.cmd_end_rendering(overlay.command_buffer);
        }
        drawn.map_err(overlay_error)
    }

    pub fn sync_format(&mut self, format: vk::Format) -> Result<(), render::Error> {
        if format == self.color_format {
            return Ok(());
        }
        self.color_format = format;
        self.renderer
            .set_render_mode(dynamic_rendering(format))
            .map_err(overlay_error)
    }

    pub fn wants_keyboard(&self) -> bool {
        self.context.egui_wants_keyboard_input()
    }

    pub fn egui_is_using_pointer(&self) -> bool {
        self.context.egui_is_using_pointer()
    }

    pub fn viewport_pixels(&self) -> Option<[u32; 2]> {
        let rect = self.viewport_rect?;
        let size = physical_pixels(rect, self.pixels_per_point);
        (size[0] > 0 && size[1] > 0).then_some(size)
    }

    /// Viewport rectangle in physical window pixels as `[x, y, width, height]`. The HUD maps
    /// window pointer coordinates into this rectangle when play mode renders into the viewport.
    pub fn viewport_rect_pixels(&self) -> Option<[f32; 4]> {
        let rect = self.viewport_rect?;
        let scale = self.pixels_per_point.max(f32::MIN_POSITIVE);
        let size = physical_pixels(rect, self.pixels_per_point);
        (size[0] > 0 && size[1] > 0).then_some([
            (rect.min.x * scale).round(),
            (rect.min.y * scale).round(),
            size[0] as f32,
            size[1] as f32,
        ])
    }

    pub fn pointer_in_viewport(&self, cursor_px: [f32; 2]) -> bool {
        let Some(rect) = self.viewport_rect else {
            return false;
        };
        let scale = self.pixels_per_point.max(f32::MIN_POSITIVE);
        rect.contains(egui::pos2(cursor_px[0] / scale, cursor_px[1] / scale))
    }

    pub fn wants_repaint(&self) -> bool {
        self.repaint
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        // The last frame can still reference the UI pipeline and font image.
        unsafe {
            let _ = self.device.device_wait_idle();
            if let Some(scene) = self.scene.take() {
                self.renderer.remove_user_texture(scene.id);
                scene.destroy(&self.device);
            }
            if self.pool != vk::CommandPool::null() {
                self.device.destroy_command_pool(self.pool, None);
                self.pool = vk::CommandPool::null();
            }
        }
    }
}

fn dynamic_rendering(format: vk::Format) -> egui_ash_renderer::RenderMode {
    egui_ash_renderer::RenderMode::DynamicRendering(egui_ash_renderer::DynamicRendering {
        color_attachment_format: format,
        depth_attachment_format: None,
        stencil_attachment_format: None,
    })
}

fn is_srgb(format: vk::Format) -> bool {
    matches!(
        format,
        vk::Format::R8G8B8A8_SRGB
            | vk::Format::B8G8R8A8_SRGB
            | vk::Format::A8B8G8R8_SRGB_PACK32
            | vk::Format::R8G8B8_SRGB
            | vk::Format::B8G8R8_SRGB
    )
}

impl Editor {
    fn bind_scene(&mut self, view: vk::ImageView) -> Result<(), render::Error> {
        if let Some(scene) = self.scene.as_mut() {
            scene.sync(&self.device, view);
            return Ok(());
        }
        self.scene = Some(scene_texture::SceneTexture::create(
            &self.device,
            &mut self.renderer,
            view,
        )?);
        Ok(())
    }
}

pub(crate) fn physical_pixels(rect: egui::Rect, pixels_per_point: f32) -> [u32; 2] {
    let scale = pixels_per_point.max(f32::MIN_POSITIVE);
    [
        (rect.width() * scale).round() as u32,
        (rect.height() * scale).round() as u32,
    ]
}

/// True when the topmost egui layer at `pos` is this UI's layer.
///
/// Popups (color pickers, menus) sit on a higher layer; viewport picking and
/// gizmo hits must ignore presses that belong to those overlays.
pub(crate) fn pointer_on_layer(ui: &egui::Ui, pos: egui::Pos2) -> bool {
    ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
}

fn from_render(err: render::Error) -> Error {
    match err {
        render::Error::Vulkan(result) => Error::Vulkan(result),
        other => Error::Renderer(other.to_string()),
    }
}

fn overlay_error(err: impl std::fmt::Display) -> render::Error {
    render::Error::Overlay(err.to_string())
}

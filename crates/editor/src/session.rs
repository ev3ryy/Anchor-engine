//! Model-based editor session used by the `anchor.editor/v1` plugin.
//!
//! The session never borrows the live ECS: it reads an immutable [`SceneModel`] and emits
//! [`EditCommand`] transactions and host [`EditorAction`]s for the runtime to apply.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use egui::{Modifiers, PointerButton, Pos2, Rect, Vec2};
use egui_dock::DockState;
use runtime::edit::{ComponentModel, EditCommand, EntityModel, FieldModel, SceneModel};
use scene::{AssetId, Entity, FieldValue, Quat, Vec3};

use crate::browser::{self, Browser, Roots};
use crate::panels::{self, Tab};
use crate::{EditorAction, EngineSettings, MaterialBinding, PlaybackState};

pub const KIND_KEY_DOWN: u32 = 1;
pub const KIND_KEY_UP: u32 = 2;
pub const KIND_MOUSE_MOVE: u32 = 3;
pub const KIND_MOUSE_BUTTON_DOWN: u32 = 4;
pub const KIND_MOUSE_BUTTON_UP: u32 = 5;
pub const KIND_MOUSE_WHEEL: u32 = 6;
pub const KIND_TEXT: u32 = 10;
pub const KIND_IME_PREEDIT: u32 = 11;
pub const KIND_DROP_PATH: u32 = 12;
pub const KIND_POINTER_MOVE: u32 = 13;

#[derive(Clone, Debug, Default)]
pub struct EditorConfig {
    pub project_root: Option<PathBuf>,
    pub assets_root: Option<PathBuf>,
    pub scripts_root: Option<PathBuf>,
    pub scene_path: Option<PathBuf>,
    pub editor_settings_path: Option<PathBuf>,
    pub engine_settings_path: Option<PathBuf>,
    pub project_file: Option<PathBuf>,
    pub has_project: bool,
}

#[derive(Clone, Debug)]
pub struct AssetEntry {
    pub id: AssetId,
    pub kind: u32,
    pub generation: u64,
    pub path: PathBuf,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AssetModel {
    pub materials: Vec<AssetEntry>,
    pub meshes: Vec<AssetEntry>,
}

#[derive(Clone, Debug, Default)]
pub struct Diagnostics {
    pub playback: PlaybackState,
    pub game_camera: Option<Entity>,
    pub debug_lines: Vec<(Vec3, Vec3, [f32; 4])>,
    pub failed_scripts: Vec<(String, String)>,
    pub console: Vec<String>,
    pub status: String,
}

#[derive(Clone, Copy, Debug)]
pub struct InputEvent {
    pub kind: u32,
    pub device: u32,
    pub code: u32,
    pub a: i32,
    pub b: i32,
}

pub struct FrameInput<'a> {
    pub dt: f32,
    pub now_ns: u64,
    pub frame_index: u64,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: u32,
    pub events: &'a [InputEvent],
    pub text: &'a str,
    pub focused: bool,
}

#[derive(Clone, Debug)]
pub struct PickRequest {
    pub id: u64,
    pub origin: Vec3,
    pub direction: Vec3,
    pub max_distance: f32,
}

#[derive(Clone, Debug)]
pub struct EditReport {
    pub status: i32,
    pub changed: bool,
    pub revision: u64,
    pub world: u64,
    pub undo_token: u64,
    pub created: Vec<Entity>,
}

#[derive(Clone, Debug, Default)]
pub struct ReportData {
    pub revision: u64,
    pub world: u64,
    pub edit: Option<EditReport>,
    pub actions: Vec<(u64, u32, i32)>,
    pub pick_id: u64,
    pub pick_hit: bool,
    pub pick_entity: Option<Entity>,
}

pub struct EditorFrame {
    pub flags: u32,
    pub revision: u64,
    pub world: u64,
    pub camera: render::Camera,
    pub viewport_px: Option<[u32; 2]>,
    pub selection: Vec<Entity>,
    pub ui_packet: render::AnchorRenderUiPacket,
    pub edits: Vec<EditCommand>,
    pub actions: Vec<EditorAction>,
    pub pick: Option<PickRequest>,
    pub wants_keyboard: bool,
    pub wants_pointer: bool,
    pub wants_repaint: bool,
}

#[derive(Clone)]
struct HistoryStep {
    token: u64,
    selection: Vec<Entity>,
    gesture: Option<u64>,
}

enum Pending {
    Edit {
        gesture: Option<u64>,
        selection_before: Vec<Entity>,
        select_new: bool,
    },
    Undo {
        step: HistoryStep,
        selection_before: Vec<Entity>,
        restore_selection: Vec<Entity>,
    },
    Redo {
        step: HistoryStep,
        selection_before: Vec<Entity>,
        restore_selection: Vec<Entity>,
    },
}

struct InputState {
    keys: HashSet<egui::Key>,
    modifiers: Modifiers,
    pointer_px: Option<[f32; 2]>,
    mouse_delta: [f32; 2],
    scroll: [f32; 2],
    looking: bool,
    focused: Option<bool>,
}

impl Default for InputState {
    fn default() -> Self {
        Self {
            keys: HashSet::new(),
            modifiers: Modifiers::NONE,
            pointer_px: None,
            mouse_delta: [0.0; 2],
            scroll: [0.0; 2],
            looking: false,
            focused: None,
        }
    }
}

#[derive(Debug)]
struct DroppedPath(PathBuf);

impl egui::DroppedFile for DroppedPath {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|err| err.to_string())
    }
}

pub struct EditorSession {
    context: egui::Context,
    dock: DockState<Tab>,
    selection: Vec<Entity>,
    browser: Browser,
    roots: Option<Roots>,
    config: EditorConfig,
    materials: Vec<MaterialBinding>,
    material_stamp: Vec<(AssetId, PathBuf, Option<String>)>,
    camera: render::Camera,
    engine: EngineSettings,
    engine_open: bool,
    revision: u64,
    world: u64,
    undo: Vec<HistoryStep>,
    redo: Vec<HistoryStep>,
    pending: Option<Pending>,
    ui: crate::ui_packet::UiPacketData,
    next_pick_id: u64,
    pending_pick_id: u64,
    input: InputState,
    status: String,
    last_frame: Option<SystemTime>,
    gathered_selection_before: Vec<Entity>,
}

impl EditorSession {
    pub fn new(config: EditorConfig) -> Self {
        let context = egui::Context::default();
        let mut dock = panels::dock_state();
        let mut engine = EngineSettings::fallback();
        if let Some(path) = config.editor_settings_path.as_deref()
            && let Ok(settings) = crate::load_settings(path)
        {
            let mut layout = settings.layout();
            panels::ensure_console(&mut layout);
            panels::ensure_assets(&mut layout);
            dock = layout;
        }
        if let Some(path) = config.engine_settings_path.as_deref()
            && let Ok(settings) = crate::load_engine_settings(path)
        {
            engine = settings;
        }
        let roots = if config.has_project {
            Some(Roots {
                project: config
                    .project_root
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(".")),
                assets: config
                    .assets_root
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("assets")),
                scripts: config
                    .scripts_root
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("scripts")),
                scene: config.scene_path.clone(),
            })
        } else {
            None
        };
        Self {
            context,
            dock,
            selection: Vec::new(),
            browser: Browser::default(),
            roots,
            config,
            materials: Vec::new(),
            material_stamp: Vec::new(),
            camera: render::Camera::new(),
            engine,
            engine_open: false,
            revision: 0,
            world: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            pending: None,
            ui: crate::ui_packet::UiPacketData::new(),
            next_pick_id: 1,
            pending_pick_id: 0,
            input: InputState::default(),
            status: String::new(),
            last_frame: None,
            gathered_selection_before: Vec::new(),
        }
    }

    pub fn config(&self) -> &EditorConfig {
        &self.config
    }

    pub fn engine_settings(&self) -> &EngineSettings {
        &self.engine
    }

    pub fn export_settings(&self) -> crate::EditorSettings {
        crate::EditorSettings::from_layout(self.dock.clone())
    }

    pub fn save_settings(&self) -> Result<(), String> {
        if let Some(path) = self.config.editor_settings_path.as_deref() {
            crate::save_settings(path, &self.export_settings())?;
        }
        if let Some(path) = self.config.engine_settings_path.as_deref() {
            crate::save_engine_settings(path, &self.engine)?;
        }
        Ok(())
    }

    pub fn invalidate_assets(&mut self, paths: &[PathBuf]) {
        for path in paths {
            self.browser.forget(path);
        }
        self.browser.refresh();
    }

    fn refresh_materials(&mut self, assets: &AssetModel) {
        let next: Vec<(AssetId, PathBuf, Option<String>)> = assets
            .materials
            .iter()
            .map(|entry| (entry.id, entry.path.clone(), entry.error.clone()))
            .collect();
        if next == self.material_stamp {
            return;
        }
        self.material_stamp = next;
        self.materials.clear();
        for entry in &assets.materials {
            let (document, error) = match &entry.error {
                Some(error) => (
                    asset::Material::white(entry.id.canonical()),
                    Some(error.clone()),
                ),
                None => match asset::load_material(&entry.path) {
                    Ok(document) => (document, None),
                    Err(err) => (
                        asset::Material::white(entry.id.canonical()),
                        Some(err.to_string()),
                    ),
                },
            };
            self.materials.push(MaterialBinding {
                id: entry.id,
                path: entry.path.clone(),
                document,
                error,
            });
        }
    }

    fn validate_selection(&mut self, scene: &SceneModel) {
        if scene.world != self.world {
            self.selection.clear();
            self.world = scene.world;
        }
        self.selection.retain(|entity| scene.entity(*entity).is_some());
    }

    fn translate_key(code: u32, extended: bool) -> Option<egui::Key> {
        use egui::Key;
        Some(match code {
            0x41..=0x5a => match code {
                0x41 => Key::A,
                0x42 => Key::B,
                0x43 => Key::C,
                0x44 => Key::D,
                0x45 => Key::E,
                0x46 => Key::F,
                0x47 => Key::G,
                0x48 => Key::H,
                0x49 => Key::I,
                0x4a => Key::J,
                0x4b => Key::K,
                0x4c => Key::L,
                0x4d => Key::M,
                0x4e => Key::N,
                0x4f => Key::O,
                0x50 => Key::P,
                0x51 => Key::Q,
                0x52 => Key::R,
                0x53 => Key::S,
                0x54 => Key::T,
                0x55 => Key::U,
                0x56 => Key::V,
                0x57 => Key::W,
                0x58 => Key::X,
                0x59 => Key::Y,
                0x5a => Key::Z,
                _ => return None,
            },
            0x30..=0x39 => match code {
                0x30 => Key::Num0,
                0x31 => Key::Num1,
                0x32 => Key::Num2,
                0x33 => Key::Num3,
                0x34 => Key::Num4,
                0x35 => Key::Num5,
                0x36 => Key::Num6,
                0x37 => Key::Num7,
                0x38 => Key::Num8,
                0x39 => Key::Num9,
                _ => return None,
            },
            0x25 => Key::ArrowLeft,
            0x26 => Key::ArrowUp,
            0x27 => Key::ArrowRight,
            0x28 => Key::ArrowDown,
            0x10 => {
                if extended {
                    Key::ShiftLeft
                } else {
                    Key::ShiftLeft
                }
            }
            0x11 => Key::ControlLeft,
            0x12 => Key::AltLeft,
            0x1b => Key::Escape,
            0x20 => Key::Space,
            0x08 => Key::Backspace,
            0x09 => Key::Tab,
            0x0d => Key::Enter,
            0x2e => Key::Delete,
            0x24 => Key::Home,
            0x23 => Key::End,
            0x21 => Key::PageUp,
            0x22 => Key::PageDown,
            0x70..=0x7b => match code {
                0x70 => Key::F1,
                0x71 => Key::F2,
                0x72 => Key::F3,
                0x73 => Key::F4,
                0x74 => Key::F5,
                0x75 => Key::F6,
                0x76 => Key::F7,
                0x77 => Key::F8,
                0x78 => Key::F9,
                0x79 => Key::F10,
                0x7a => Key::F11,
                0x7b => Key::F12,
                _ => return None,
            },
            _ => return None,
        })
    }

    fn update_modifiers(&mut self, key: egui::Key, pressed: bool) {
        let shift = matches!(key, egui::Key::ShiftLeft | egui::Key::ShiftRight);
        let ctrl = matches!(key, egui::Key::ControlLeft | egui::Key::ControlRight);
        let alt = matches!(key, egui::Key::AltLeft | egui::Key::AltRight);
        if shift {
            self.input.modifiers.shift = pressed;
        }
        if ctrl {
            self.input.modifiers.ctrl = pressed;
            self.input.modifiers.command = pressed;
        }
        if alt {
            self.input.modifiers.alt = pressed;
        }
    }

    fn build_raw_input(
        &mut self,
        frame: &FrameInput<'_>,
        ppp: f32,
    ) -> egui::RawInput {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(
                    frame.width_px as f32 / ppp.max(f32::MIN_POSITIVE),
                    frame.height_px as f32 / ppp.max(f32::MIN_POSITIVE),
                ),
            )),
            time: Some(frame.now_ns as f64 / 1_000_000_000.0),
            predicted_dt: frame.dt.max(1.0e-4),
            focused: frame.focused,
            ..Default::default()
        };
        if let Some(viewport) = raw.viewports.get_mut(&egui::ViewportId::ROOT) {
            viewport.native_pixels_per_point = Some(ppp);
            viewport.focused = Some(frame.focused);
        }
        self.input.mouse_delta = [0.0, 0.0];
        self.input.scroll = [0.0, 0.0];
        let mut handled_text = false;
        for event in frame.events {
            match event.kind {
                KIND_KEY_DOWN | KIND_KEY_UP => {
                    let Some(key) = Self::translate_key(event.code, event.b != 0) else {
                        continue;
                    };
                    let pressed = event.kind == KIND_KEY_DOWN;
                    let repeat = pressed && self.input.keys.contains(&key);
                    if pressed {
                        self.input.keys.insert(key);
                    } else {
                        self.input.keys.remove(&key);
                    }
                    self.update_modifiers(key, pressed);
                    raw.events.push(egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat,
                        modifiers: self.input.modifiers,
                    });
                    if key == egui::Key::Escape && !pressed {
                        // Escape is also handled by the menu as Stop.
                    }
                }
                KIND_MOUSE_MOVE => {
                    self.input.mouse_delta[0] += event.a as f32;
                    self.input.mouse_delta[1] += event.b as f32;
                    raw.events.push(egui::Event::MouseMoved(Vec2::new(
                        event.a as f32,
                        event.b as f32,
                    )));
                }
                KIND_POINTER_MOVE => {
                    let px = [event.a as f32, event.b as f32];
                    self.input.pointer_px = Some(px);
                    raw.events
                        .push(egui::Event::PointerMoved(Pos2::new(
                            px[0] / ppp.max(f32::MIN_POSITIVE),
                            px[1] / ppp.max(f32::MIN_POSITIVE),
                        )));
                }
                KIND_MOUSE_BUTTON_DOWN | KIND_MOUSE_BUTTON_UP => {
                    let pressed = event.kind == KIND_MOUSE_BUTTON_DOWN;
                    let button = match event.code {
                        0 => PointerButton::Primary,
                        1 => PointerButton::Secondary,
                        2 => PointerButton::Middle,
                        _ => continue,
                    };
                    if button == PointerButton::Secondary {
                        self.input.looking = pressed;
                    }
                    let pos = self
                        .input
                        .pointer_px
                        .map(|px| {
                            Pos2::new(
                                px[0] / ppp.max(f32::MIN_POSITIVE),
                                px[1] / ppp.max(f32::MIN_POSITIVE),
                            )
                        })
                        .unwrap_or(Pos2::ZERO);
                    raw.events.push(egui::Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers: self.input.modifiers,
                    });
                }
                KIND_MOUSE_WHEEL => {
                    let delta = event.a as f32 / 120.0;
                    if event.code == 1 {
                        self.input.scroll[0] += delta;
                    } else {
                        self.input.scroll[1] += delta;
                    }
                    raw.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: if event.code == 1 {
                            Vec2::new(delta, 0.0)
                        } else {
                            Vec2::new(0.0, delta)
                        },
                        phase: egui::TouchPhase::Move,
                        modifiers: self.input.modifiers,
                    });
                }
                KIND_TEXT => {
                    handled_text = true;
                    if let Some(text) = text_slice(frame.text, event.a, event.b) {
                        raw.events.push(egui::Event::Text(text.to_string()));
                    }
                }
                KIND_IME_PREEDIT => {
                    handled_text = true;
                    if let Some(text) = text_slice(frame.text, event.a, event.b) {
                        raw.events
                            .push(egui::Event::Ime(egui::ImeEvent::Preedit {
                                text: text.to_string(),
                                active_range_chars: None,
                            }));
                    }
                }
                KIND_DROP_PATH => {
                    handled_text = true;
                    if let Some(text) = text_slice(frame.text, event.a, event.b)
                        && !text.is_empty()
                    {
                        raw.dropped_files
                            .push(std::sync::Arc::new(DroppedPath(PathBuf::from(text))));
                    }
                }
                _ => {}
            }
        }
        if !handled_text && !frame.text.is_empty() {
            raw.events.push(egui::Event::Text(frame.text.to_string()));
        }
        if self.input.focused != Some(frame.focused) {
            self.input.focused = Some(frame.focused);
            raw.events.push(egui::Event::WindowFocused(frame.focused));
        }
        raw
    }

    fn drive_camera(&mut self, dt: f32, keyboard_captured: bool) {
        if keyboard_captured {
            self.camera.fly([0.0; 3], [0.0; 2], dt, 1.0);
            return;
        }
        let mut wish = [0.0; 3];
        if self.input.keys.contains(&egui::Key::D) {
            wish[0] += 1.0;
        }
        if self.input.keys.contains(&egui::Key::A) {
            wish[0] -= 1.0;
        }
        if self.input.keys.contains(&egui::Key::E) {
            wish[1] += 1.0;
        }
        if self.input.keys.contains(&egui::Key::Q) {
            wish[1] -= 1.0;
        }
        if self.input.keys.contains(&egui::Key::W) {
            wish[2] += 1.0;
        }
        if self.input.keys.contains(&egui::Key::S) {
            wish[2] -= 1.0;
        }
        let boost = if self.input.keys.contains(&egui::Key::ShiftLeft) {
            4.0
        } else {
            1.0
        };
        self.camera.scroll_speed(self.input.scroll[1]);
        let look = if self.input.looking {
            self.input.mouse_delta
        } else {
            [0.0; 2]
        };
        self.camera.fly(wish, look, dt, boost);
    }

    pub fn begin_frame(
        &mut self,
        frame: FrameInput<'_>,
        scene: &SceneModel,
        assets: &AssetModel,
        diagnostics: &Diagnostics,
    ) -> EditorFrame {
        self.refresh_materials(assets);
        self.validate_selection(scene);
        self.revision = scene.revision;
        self.world = scene.world;
        if !diagnostics.status.is_empty() {
            self.status = diagnostics.status.clone();
        }
        let ppp = (frame.dpi.max(48) as f32 / 96.0).clamp(0.5, 4.0);
        let raw_input = self.build_raw_input(&frame, ppp);
        let keyboard_captured = self.context.egui_wants_keyboard_input();
        if diagnostics.playback == PlaybackState::Stopped {
            self.drive_camera(frame.dt, keyboard_captured);
        }
        self.gathered_selection_before = self.selection.clone();

        let mut dock = std::mem::replace(&mut self.dock, panels::dock_state());
        let mut selection = std::mem::take(&mut self.selection);
        let mut browser = std::mem::take(&mut self.browser);
        let materials = std::mem::take(&mut self.materials);
        let mut engine = std::mem::replace(&mut self.engine, EngineSettings::fallback());
        let mut engine_open = self.engine_open;
        let mut actions: Vec<EditorAction> = Vec::new();
        let mut edits: Vec<EditCommand> = Vec::new();
        let mut gesture: Option<u64> = None;
        let mut select_new = false;
        let mut undo_requested = false;
        let mut redo_requested = false;
        let mut viewport_rect = None;

        let assets_for_panel = assets;
        let mut pick_request: Option<PickRequest> = None;
        let camera = self.camera;
        let context = self.context.clone();

        let mut output = context.run_ui(raw_input, |ui| {
            egui::Panel::top("menu").show(ui, |ui| {
                if !ui.ctx().text_edit_focused() {
                    match ui.input_mut(|input| crate::history::take_edit_command(input)) {
                        Some(crate::history::Command::Undo) => undo_requested = true,
                        Some(crate::history::Command::Redo) => redo_requested = true,
                        None => {}
                    }
                }
                ui.horizontal(|ui| {
                    ui.menu_button("File", |ui| {
                        if ui.button("New Project...").clicked() {
                            if let Some(path) = dialog_save_project() {
                                match create_new_project(&path) {
                                    Ok(()) => actions.push(EditorAction::OpenProjectFile(path)),
                                    Err(err) => actions.push(EditorAction::Status(err)),
                                }
                            }
                            ui.close();
                        }
                        if ui.button("New Project from Template...").clicked() {
                            if let Some(root) = rfd::FileDialog::new()
                                .set_title("New project folder")
                                .pick_folder()
                            {
                                let name = root
                                    .file_name()
                                    .and_then(|name| name.to_str())
                                    .unwrap_or("game")
                                    .replace(' ', "_");
                                let engine_root = Path::new(env!("CARGO_MANIFEST_DIR"))
                                    .parent()
                                    .and_then(Path::parent)
                                    .unwrap_or_else(|| Path::new("."))
                                    .display()
                                    .to_string();
                                match crate::scaffold::create(&root, &name, &engine_root) {
                                    Ok(()) => actions
                                        .push(EditorAction::OpenProjectFile(root.join("project.ron"))),
                                    Err(err) => actions.push(EditorAction::Status(err)),
                                }
                            }
                            ui.close();
                        }
                        if ui.button("Open Project...").clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("Project", &["ron"])
                                .add_filter("Anchor workspace", &["anchor"])
                                .pick_file()
                            {
                                actions.push(EditorAction::OpenProjectFile(path));
                            }
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Open...").clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("Scene", &["ron"])
                                .pick_file()
                            {
                                actions.push(EditorAction::OpenSceneFile(path));
                            }
                            ui.close();
                        }
                        if ui.button("Import Model...").clicked() {
                            if let Some(source) = rfd::FileDialog::new()
                                .add_filter("glTF", &["gltf", "glb"])
                                .pick_file()
                                && let Some(output) = rfd::FileDialog::new()
                                    .set_title("Import into folder")
                                    .pick_folder()
                            {
                                actions.push(EditorAction::ImportModelAt { source, output });
                            }
                            ui.close();
                        }
                        if ui.button("Save").clicked() {
                            actions.push(EditorAction::Save);
                            ui.close();
                        }
                        if ui.button("Save As...").clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("Scene", &["ron"])
                                .save_file()
                            {
                                let path = if path
                                    .extension()
                                    .is_some_and(|ext| ext.eq_ignore_ascii_case("ron"))
                                {
                                    path
                                } else {
                                    path.with_extension("ron")
                                };
                                actions.push(EditorAction::SaveSceneAsFile(path));
                            }
                            ui.close();
                        }
                    });
                    ui.menu_button("Edit", |ui| {
                        let undo = egui::KeyboardShortcut::new(Modifiers::CTRL, egui::Key::Z);
                        let redo = egui::KeyboardShortcut::new(Modifiers::CTRL, egui::Key::Y);
                        if ui
                            .add_enabled(
                                !self.undo.is_empty(),
                                egui::Button::new("Undo")
                                    .shortcut_text(ui.ctx().format_shortcut(&undo)),
                            )
                            .clicked()
                        {
                            undo_requested = true;
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                !self.redo.is_empty(),
                                egui::Button::new("Redo")
                                    .shortcut_text(ui.ctx().format_shortcut(&redo)),
                            )
                            .clicked()
                        {
                            redo_requested = true;
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Engine Settings...").clicked() {
                            engine_open = true;
                            ui.close();
                        }
                    });
                    let line = if self.status.is_empty() {
                        diagnostics.status.as_str()
                    } else {
                        self.status.as_str()
                    };
                    if !line.is_empty() {
                        ui.label(line);
                    }
                    ui.separator();
                    let playing = diagnostics.playback == PlaybackState::Playing;
                    let stopped = diagnostics.playback == PlaybackState::Stopped;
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
                let before = engine.clone();
                crate::engine_settings::show_window(
                    ui.ctx(),
                    &mut engine_open,
                    &mut engine,
                    crate::engine_settings::all_samples(),
                );
                if engine != before {
                    actions.push(EditorAction::EngineSettings(engine.clone()));
                }
            }
            let roots = self.roots.clone();
            let mut panels = ModelPanels {
                scene,
                assets: assets_for_panel,
                materials: &materials,
                selection: &mut selection,
                diagnostics,
                camera: &camera,
                playback: diagnostics.playback,
                viewport_rect: &mut viewport_rect,
                edits: &mut edits,
                gesture: &mut gesture,
                select_new: &mut select_new,
                pick: &mut pick_request,
                pick_id: self.next_pick_id,
                browser: &mut browser,
                roots,
            };
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    egui_dock::DockArea::new(&mut dock).show_inside(ui, &mut panels);
                });
        });

        self.dock = dock;
        self.selection = selection;
        self.browser = browser;
        self.materials = materials;
        self.engine = engine;
        self.engine_open = engine_open;
        let primitives = context.tessellate(output.shapes, output.pixels_per_point);
        self.ui.build(&primitives, &output.textures_delta);
        output.textures_delta.clear();
        let wants_keyboard = self.context.egui_wants_keyboard_input();
        let wants_pointer = self.context.egui_is_using_pointer();
        let wants_repaint = output
            .viewport_output
            .values()
            .any(|viewport| viewport.repaint_delay.is_zero());
        let viewport = viewport_rect.and_then(|rect| {
            let size = crate::physical_pixels(rect, output.pixels_per_point);
            (size[0] > 0 && size[1] > 0).then_some(size)
        });
        if let Some(request) = pick_request.as_ref() {
            self.pending_pick_id = request.id;
            self.next_pick_id = request.id.saturating_add(1);
        }
        browser_requests_to_actions(
            &mut self.browser,
            &mut edits,
            &mut actions,
            &mut self.status,
        );
        if redo_requested {
            if let Some(step) = self.redo.pop() {
                let selection_before = self.gathered_selection_before.clone();
                let restore_selection = step.selection.clone();
                let token = step.token;
                self.pending = Some(Pending::Redo {
                    step,
                    selection_before,
                    restore_selection,
                });
                edits.clear();
                edits.push(EditCommand::RestoreSnapshot { token });
            }
        } else if undo_requested {
            if let Some(step) = self.undo.pop() {
                let selection_before = self.gathered_selection_before.clone();
                let restore_selection = step.selection.clone();
                let token = step.token;
                self.pending = Some(Pending::Undo {
                    step: step.clone(),
                    selection_before,
                    restore_selection,
                });
                edits.clear();
                edits.push(EditCommand::RestoreSnapshot { token });
            }
        } else if !edits.is_empty() {
            self.pending = Some(Pending::Edit {
                gesture,
                selection_before: self.gathered_selection_before.clone(),
                select_new,
            });
        }
        for action in &actions {
            match action {
                EditorAction::Play => {
                    self.undo.clear();
                    self.redo.clear();
                }
                EditorAction::Stop => {
                    self.selection.clear();
                }
                _ => {}
            }
        }
        let mut flags = 0u32;
        if wants_keyboard {
            flags |= crate::abi::FLAG_WANTS_KEYBOARD;
        }
        if wants_pointer {
            flags |= crate::abi::FLAG_WANTS_POINTER;
        }
        if wants_repaint {
            flags |= crate::abi::FLAG_WANTS_REPAINT;
        }
        if viewport.is_some() {
            flags |= crate::abi::FLAG_VIEWPORT_VALID;
        }
        if keyboard_captured {
            flags |= crate::abi::FLAG_CAPTURE_KEYBOARD;
        }
        if wants_pointer {
            flags |= crate::abi::FLAG_CAPTURE_POINTER;
        }
        self.last_frame = Some(SystemTime::now());
        EditorFrame {
            flags,
            revision: scene.revision,
            world: scene.world,
            camera: self.camera,
            viewport_px: viewport,
            selection: self.selection.clone(),
            ui_packet: self.ui.packet,
            edits,
            actions,
            pick: pick_request,
            wants_keyboard,
            wants_pointer,
            wants_repaint,
        }
    }

    pub fn report_results(&mut self, report: ReportData) {
        if report.world != self.world {
            self.selection.clear();
            self.world = report.world;
        }
        self.revision = report.revision;
        for (_index, _kind, status) in &report.actions {
            if *status != 0 {
                self.status = format!("editor: action failed (status {status})");
            }
        }
        let Some(pending) = self.pending.take() else {
            if report.pick_id != 0 && report.pick_id == self.pending_pick_id {
                self.pending_pick_id = 0;
                if report.pick_hit {
                    if let Some(entity) = report.pick_entity {
                        self.selection = vec![entity];
                    }
                } else {
                    self.selection.clear();
                }
            }
            return;
        };
        let Some(edit) = report.edit else {
            if let Pending::Undo { step, .. } = pending {
                self.undo.push(step);
            } else if let Pending::Redo { step, .. } = pending {
                self.redo.push(step);
            }
            return;
        };
        if edit.status != 0 {
            if let Pending::Undo { step, .. } = pending {
                self.undo.push(step);
            } else if let Pending::Redo { step, .. } = pending {
                self.redo.push(step);
            }
            self.status = format!("edit failed (status {})", edit.status);
            return;
        }
        match pending {
            Pending::Edit {
                gesture,
                selection_before,
                select_new,
            } => {
                if edit.changed && edit.undo_token != 0 {
                    let same_gesture = gesture.is_some()
                        && self
                            .undo
                            .last()
                            .is_some_and(|step| step.gesture == gesture);
                    if !same_gesture {
                        self.undo.push(HistoryStep {
                            token: edit.undo_token,
                            selection: selection_before,
                            gesture,
                        });
                        if self.undo.len() > 128 {
                            self.undo.remove(0);
                        }
                        self.redo.clear();
                    }
                    if select_new
                        && let Some(entity) = edit.created.last()
                    {
                        self.selection = vec![*entity];
                    }
                }
            }
            Pending::Undo {
                step: _,
                selection_before,
                restore_selection,
            } => {
                if edit.changed {
                    self.redo.push(HistoryStep {
                        token: edit.undo_token,
                        selection: selection_before,
                        gesture: None,
                    });
                    self.selection = restore_selection;
                }
            }
            Pending::Redo {
                step: _,
                selection_before,
                restore_selection,
            } => {
                if edit.changed {
                    self.undo.push(HistoryStep {
                        token: edit.undo_token,
                        selection: selection_before,
                        gesture: None,
                    });
                    self.selection = restore_selection;
                }
            }
        }
        if report.pick_id != 0 && report.pick_id == self.pending_pick_id {
            self.pending_pick_id = 0;
            if report.pick_hit {
                if let Some(entity) = report.pick_entity {
                    self.selection = vec![entity];
                }
            } else {
                self.selection.clear();
            }
        }
    }
}

fn text_slice(buffer: &str, offset: i32, len: i32) -> Option<&str> {
    let start = usize::try_from(offset).ok()?;
    let len = usize::try_from(len).ok()?;
    buffer.get(start..start.checked_add(len)?)
}

fn dialog_save_project() -> Option<PathBuf> {
    let path = rfd::FileDialog::new()
        .add_filter("Project", &["ron"])
        .add_filter("Anchor workspace", &["anchor"])
        .save_file()?;
    Some(match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("ron") || ext.eq_ignore_ascii_case("anchor") => path,
        _ => path.with_extension("ron"),
    })
}

fn create_new_project(path: &Path) -> Result<(), String> {
    let name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("project")
        .to_string();
    let project = runtime::workspace::Project {
        name,
        version: runtime::workspace::VERSION,
        editor: runtime::workspace::DEFAULT_EDITOR.to_string(),
        engine: runtime::workspace::DEFAULT_ENGINE.to_string(),
        start_scene: String::new(),
        scripts: runtime::workspace::DEFAULT_SCRIPTS.to_string(),
        assets: runtime::workspace::DEFAULT_ASSETS.to_string(),
        rust: runtime::workspace::Rust::default(),
        game: None,
    };
    runtime::workspace::save(path, &project)
}

fn browser_requests_to_actions(
    browser: &mut Browser,
    _edits: &mut Vec<EditCommand>,
    actions: &mut Vec<EditorAction>,
    status: &mut String,
) {
    for request in browser.take_requests() {
        match request {
            browser::Request::Rename { from, to, follow } => {
                if let Err(err) = std::fs::rename(&from, &to) {
                    *status = format!("Rename failed: {err}");
                    continue;
                }
                for (old, new) in follow {
                    if let Err(err) = std::fs::rename(&old, &new) {
                        *status = format!("Sidecar rename failed: {err}");
                    }
                }
                browser.forget(&from);
                browser.refresh();
                actions.push(EditorAction::RefreshAssets);
                *status = format!("Renamed to {}", to.display());
            }
            browser::Request::Delete { paths } => {
                let mut removed = 0usize;
                for path in &paths {
                    if path.exists() && std::fs::remove_file(path).is_ok() {
                        removed += 1;
                    }
                }
                for path in &paths {
                    browser.forget(path);
                }
                browser.refresh();
                actions.push(EditorAction::RefreshAssets);
                *status = format!("Deleted {removed} file(s)");
            }
            browser::Request::Import { paths, folder } => {
                actions.push(EditorAction::ImportFiles { paths, folder });
            }
        }
    }
    for action in browser.take_actions() {
        actions.push(action);
    }
}

struct ModelPanels<'a> {
    scene: &'a SceneModel,
    assets: &'a AssetModel,
    materials: &'a [MaterialBinding],
    selection: &'a mut Vec<Entity>,
    diagnostics: &'a Diagnostics,
    camera: &'a render::Camera,
    playback: PlaybackState,
    viewport_rect: &'a mut Option<Rect>,
    edits: &'a mut Vec<EditCommand>,
    gesture: &'a mut Option<u64>,
    select_new: &'a mut bool,
    pick: &'a mut Option<PickRequest>,
    pick_id: u64,
    browser: &'a mut Browser,
    roots: Option<Roots>,
}

impl egui_dock::TabViewer for ModelPanels<'_> {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        egui::Id::new(*tab as u8)
    }

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        match tab {
            Tab::Hierarchy => "Hierarchy",
            Tab::Assets => "Assets",
            Tab::Viewport => "Viewport",
            Tab::Inspector => "Inspector",
            Tab::Stats => "Stats",
            Tab::Console => "Console",
        }
        .into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        match tab {
            Tab::Hierarchy => self.hierarchy(ui),
            Tab::Assets => self.browser.show_embedded(ui, self.roots.as_ref(), self.materials),
            Tab::Viewport => self.viewport(ui),
            Tab::Inspector => self.inspector(ui),
            Tab::Stats => self.stats(ui),
            Tab::Console => self.console(ui),
        }
    }

    fn is_closeable(&self, _tab: &Self::Tab) -> bool {
        false
    }

    fn clear_background(&self, tab: &Self::Tab) -> bool {
        !matches!(tab, Tab::Viewport)
    }

    fn scroll_bars(&self, tab: &Self::Tab) -> [bool; 2] {
        if matches!(tab, Tab::Viewport | Tab::Hierarchy | Tab::Assets) {
            [false, false]
        } else {
            [true, true]
        }
    }
}

impl ModelPanels<'_> {
    fn hierarchy(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("Create").clicked() {
                self.edits.push(EditCommand::Spawn {
                    parent: None,
                    name: Some("Entity".to_string()),
                    translation: Vec3::ZERO,
                    rotation: Quat::IDENTITY,
                    scale: Vec3::ONE,
                });
                *self.select_new = true;
                *self.gesture = None;
            }
            let child = ui.add_enabled(
                self.selection.len() == 1,
                egui::Button::new("Child"),
            );
            if child.clicked()
                && let Some(parent) = self.selection.first().copied()
            {
                self.edits.push(EditCommand::Spawn {
                    parent: Some(parent),
                    name: Some("Entity".to_string()),
                    translation: Vec3::ZERO,
                    rotation: Quat::IDENTITY,
                    scale: Vec3::ONE,
                });
                *self.select_new = true;
                *self.gesture = None;
            }
            let delete = ui.add_enabled(
                !self.selection.is_empty(),
                egui::Button::new("Delete"),
            );
            if delete.clicked() {
                for entity in self.selection.clone() {
                    self.edits.push(EditCommand::Despawn { entity });
                }
                self.selection.clear();
                *self.gesture = None;
            }
            let duplicate = ui.add_enabled(
                !self.selection.is_empty(),
                egui::Button::new("Duplicate"),
            );
            if duplicate.clicked() {
                for entity in self.selection.clone() {
                    self.edits.push(EditCommand::Duplicate { entity });
                }
                *self.gesture = None;
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for root in self
                    .scene
                    .entities
                    .iter()
                    .filter(|entity| entity.parent.is_none())
                {
                    self.hierarchy_row(ui, root, 0);
                }
            });
    }

    fn hierarchy_row(&mut self, ui: &mut egui::Ui, entity: &EntityModel, depth: usize) {
        let label = entity.name().unwrap_or("Entity").to_string();
        let selected = self.selection.contains(&entity.entity);
        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * 12.0);
            let response = ui.selectable_label(selected, label);
            if response.clicked() {
                if ui.input(|input| input.modifiers.command) {
                    if let Some(index) = self.selection.iter().position(|e| *e == entity.entity) {
                        self.selection.remove(index);
                    } else {
                        self.selection.push(entity.entity);
                    }
                } else {
                    self.selection.clear();
                    self.selection.push(entity.entity);
                }
            }
            if response.secondary_clicked() && !selected {
                self.selection.clear();
                self.selection.push(entity.entity);
            }
        });
        let children: Vec<&EntityModel> = self
            .scene
            .entities
            .iter()
            .filter(|child| child.parent == Some(entity.entity))
            .collect();
        for child in children {
            self.hierarchy_row(ui, child, depth + 1);
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        let Some(&primary) = self.selection.last() else {
            ui.label("No selection");
            return;
        };
        let Some(entity) = self.scene.entity(primary) else {
            ui.label("No selection");
            return;
        };
        if self.selection.len() > 1 {
            ui.label(format!("{} selected", self.selection.len()));
        }
        ui.label("Transform");
        let stored = (entity.translation, entity.rotation, entity.scale);
        let mut translation = stored.0;
        let mut rotation = stored.1;
        let mut scale = stored.2;
        let mut changed = false;
        changed |= drag_vec3(ui, "Position", &mut translation);
        changed |= drag_quat(ui, "Rotation", &mut rotation);
        changed |= drag_vec3(ui, "Scale", &mut scale);
        if changed && (translation, rotation, scale) != stored {
            self.edits.push(EditCommand::SetTransform {
                entity: primary,
                translation,
                rotation,
                scale,
            });
            *self.gesture = Some(egui::Id::new(("transform", primary)).value());
        }
        for component in &entity.components {
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(component_title(&component.key));
                if ui.button("Remove").clicked() {
                    self.edits.push(EditCommand::RemoveComponent {
                        entity: primary,
                        component: component.key.clone(),
                    });
                    *self.gesture = None;
                }
            });
            if component.key == "mesh" {
                self.edit_mesh_model(ui, entity, component);
            }
            for field in &component.fields {
                if component.key == "mesh" && matches!(field.name.as_str(), "model" | "mesh") {
                    continue;
                }
                if let Some(edited) = self.edit_field(ui, entity, component, field) {
                    self.edits.push(EditCommand::SetField {
                        entity: primary,
                        component: component.key.clone(),
                        field: field.name.clone(),
                        value: edited,
                    });
                    *self.gesture = Some(
                        egui::Id::new(("field", primary, &component.key, &field.name)).value(),
                    );
                }
            }
        }
        ui.separator();
        let present: HashSet<&str> = entity
            .components
            .iter()
            .map(|component| component.key.as_str())
            .collect();
        let addable: Vec<&'static str> = [
            "name",
            "mesh",
            "camera",
            "light",
            "environment",
            "collider",
            "rigid_body",
            "character",
            "script",
        ]
        .into_iter()
        .filter(|key| !present.contains(key))
        .collect();
        if !addable.is_empty() {
            ui.menu_button("Add Component", |ui| {
                for key in addable {
                    if ui.button(component_title(key)).clicked() {
                        self.edits.push(EditCommand::AddComponent {
                            entity: primary,
                            component: key.to_string(),
                        });
                        *self.gesture = None;
                        ui.close();
                    }
                }
            });
        }
    }

    fn edit_mesh_model(
        &mut self,
        ui: &mut egui::Ui,
        entity: &EntityModel,
        component: &ComponentModel,
    ) {
        #[derive(Clone, Copy, PartialEq)]
        enum Choice {
            Primitive(u32),
            Mesh(AssetId),
        }
        let current_mesh = component.fields.iter().find_map(|field| {
            if field.name != "mesh" {
                return None;
            }
            let inner = match &field.value {
                FieldValue::Option(Some(inner)) => inner.as_ref(),
                other => other,
            };
            match inner {
                FieldValue::AssetId(id) => Some(*id),
                _ => None,
            }
        });
        let current = match (current_mesh, entity.field("mesh", "model")) {
            (Some(id), _) => Choice::Mesh(id),
            (None, Some(FieldValue::Enum(kind))) => Choice::Primitive(*kind),
            _ => Choice::Primitive(scene::Primitive::Cube.kind()),
        };
        let mut chosen = current;
        let label = |assets: &AssetModel, choice: Choice| -> String {
            match choice {
                Choice::Primitive(kind) => [
                    "Cube", "Sphere", "Cylinder", "Capsule", "Plane", "Cone", "Wedge",
                ]
                .get(kind as usize)
                .copied()
                .unwrap_or("Cube")
                .to_string(),
                Choice::Mesh(id) => assets
                    .meshes
                    .iter()
                    .find(|asset| asset.id == id)
                    .and_then(|asset| asset.path.file_name())
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| id.canonical()),
            }
        };
        ui.horizontal(|ui| {
            ui.label("Model");
            egui::ComboBox::from_id_salt(("mesh-model", entity.entity))
                .selected_text(label(self.assets, chosen))
                .show_ui(ui, |ui| {
                    for primitive in scene::Primitive::ALL {
                        let choice = Choice::Primitive(primitive.kind());
                        if ui
                            .selectable_label(chosen == choice, label(self.assets, choice))
                            .clicked()
                        {
                            chosen = choice;
                        }
                    }
                    for asset in &self.assets.meshes {
                        let choice = Choice::Mesh(asset.id);
                        if ui
                            .selectable_label(chosen == choice, label(self.assets, choice))
                            .clicked()
                        {
                            chosen = choice;
                        }
                    }
                });
        });
        if chosen == current {
            return;
        }
        match chosen {
            Choice::Primitive(kind) => self.edits.push(EditCommand::SetField {
                entity: entity.entity,
                component: "mesh".to_string(),
                field: "model".to_string(),
                value: FieldValue::Enum(kind),
            }),
            Choice::Mesh(id) => self.edits.push(EditCommand::SetField {
                entity: entity.entity,
                component: "mesh".to_string(),
                field: "mesh".to_string(),
                value: FieldValue::Option(Some(Box::new(FieldValue::AssetId(id)))),
            }),
        }
        *self.gesture = None;
    }

    fn edit_field(
        &mut self,
        ui: &mut egui::Ui,
        entity: &EntityModel,
        component: &ComponentModel,
        field: &FieldModel,
    ) -> Option<FieldValue> {
        let inner = match &field.value {
            FieldValue::Option(Some(inner)) => inner.as_ref(),
            FieldValue::Option(None) => {
                ui.label(format!("{}: none", field.name.replace('_', " ")));
                return None;
            }
            other => other,
        };

        if component.key == "mesh" && field.name == "material" {
            if let FieldValue::AssetId(current) = inner {
                let mut chosen = *current;
                ui.horizontal(|ui| {
                    ui.label("Material");
                    egui::ComboBox::from_id_salt(("mesh-material", entity.entity))
                        .selected_text(if chosen == scene::DEFAULT_MATERIAL {
                            "Checker".to_string()
                        } else {
                            self.materials
                                .iter()
                                .find(|binding| binding.id == chosen)
                                .and_then(|binding| binding.path.file_name())
                                .map(|name| name.to_string_lossy().to_string())
                                .unwrap_or_else(|| chosen.canonical())
                        })
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(chosen == scene::DEFAULT_MATERIAL, "Checker")
                                .clicked()
                            {
                                chosen = scene::DEFAULT_MATERIAL;
                            }
                            for binding in self.materials {
                                if ui
                                    .selectable_label(
                                        chosen == binding.id,
                                        binding
                                            .path
                                            .file_name()
                                            .map(|name| name.to_string_lossy().to_string())
                                            .unwrap_or_else(|| binding.id.canonical()),
                                    )
                                    .clicked()
                                {
                                    chosen = binding.id;
                                }
                            }
                        });
                });
                if chosen != *current {
                    return Some(FieldValue::AssetId(chosen));
                }
            }
            return None;
        }
        if let Some(edited) = edit_value(ui, component, field, inner) {
            if field.value != edited {
                return Some(if matches!(field.value, FieldValue::Option(_)) {
                    FieldValue::Option(Some(Box::new(edited)))
                } else {
                    edited
                });
            }
        }
        None
    }

    fn viewport(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        *self.viewport_rect = Some(rect);
        ui.painter().image(
            egui::TextureId::User(0),
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        let painter = ui.painter().with_clip_rect(rect);
        crate::collider_wire::paint_lines(&painter, rect, self.camera, &self.diagnostics.debug_lines);
        if self.playback != PlaybackState::Stopped {
            return;
        }
        let (pressed, pos) = ui.input(|input| {
            (
                input.pointer.button_pressed(PointerButton::Primary),
                input.pointer.latest_pos(),
            )
        });
        if pressed
            && let Some(pos) = pos.filter(|pos| rect.contains(*pos))
            && crate::pointer_on_layer(ui, pos)
            && let Some((origin, direction)) = ray_from_viewport(self.camera, rect, pos)
        {
            *self.pick = Some(PickRequest {
                id: self.pick_id,
                origin,
                direction,
                max_distance: 1000.0,
            });
        }
    }

    fn stats(&mut self, ui: &mut egui::Ui) {
        let position = self.camera.position();
        ui.label(format!(
            "position  {:>7.2} {:>7.2} {:>7.2}",
            position.x, position.y, position.z
        ));
        ui.label(format!("yaw       {:>7.1}°", self.camera.yaw().to_degrees()));
        ui.label(format!(
            "pitch     {:>7.1}°",
            self.camera.pitch().to_degrees()
        ));
        let viewport = self
            .viewport_rect
            .map(|rect| crate::physical_pixels(rect, ui.pixels_per_point()))
            .unwrap_or([0, 0]);
        ui.label(format!(
            "viewport  {:>7} × {}",
            viewport[0], viewport[1]
        ));
        ui.label(format!("revision  {} world {}", self.scene.revision, self.scene.world));
        if !self.diagnostics.failed_scripts.is_empty() {
            ui.separator();
            ui.label(format!(
                "scripts failed: {}",
                self.diagnostics.failed_scripts.len()
            ));
            for (name, error) in &self.diagnostics.failed_scripts {
                ui.colored_label(egui::Color32::RED, format!("{name}: {error}"));
            }
        }
    }

    fn console(&mut self, ui: &mut egui::Ui) {
        let lines = &self.diagnostics.console;
        ui.label(format!("{} lines", lines.len()));
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in lines {
                    ui.add(
                        egui::Label::new(egui::RichText::new(line).monospace()).selectable(true),
                    );
                }
            });
    }
}

fn ray_from_viewport(camera: &render::Camera, viewport: Rect, pos: Pos2) -> Option<(Vec3, Vec3)> {
    let width = viewport.width();
    let height = viewport.height();
    if width < 1.0 || height < 1.0 {
        return None;
    }
    let ndc_x = (pos.x - viewport.min.x) / width * 2.0 - 1.0;
    let ndc_y = 1.0 - (pos.y - viewport.min.y) / height * 2.0;
    let view_proj = camera.projection(viewport.aspect_ratio()) * camera.view();
    if view_proj.determinant().abs() < 1.0e-8 {
        return None;
    }
    let hit = view_proj.inverse() * glam::Vec4::new(ndc_x, ndc_y, 0.0, 1.0);
    if !hit.is_finite() || hit.w.abs() < 1.0e-8 {
        return None;
    }
    let near = hit.truncate() / hit.w;
    let origin = camera.position();
    let direction = near - origin;
    if !near.is_finite() || direction.length_squared() < 1.0e-8 {
        return None;
    }
    Some((origin, direction.normalize()))
}

fn component_title(key: &str) -> &'static str {
    match key {
        "name" => "Name",
        "mesh" => "Mesh",
        "camera" => "Camera",
        "light" => "Light",
        "environment" => "Environment",
        "collider" => "Collider",
        "rigid_body" => "Rigid Body",
        "character" => "Character",
        "script" => "Script",
        _ => "Component",
    }
}

fn enum_variants(component: &str, field: &str) -> Option<&'static [&'static str]> {
    match (component, field) {
        ("mesh", "model") => Some(&[
            "cube", "sphere", "cylinder", "capsule", "plane", "cone", "wedge",
        ]),
        ("collider", "shape") => Some(&["box", "sphere", "capsule", "cylinder", "plane"]),
        ("collider", "layer") => Some(&["world", "prop", "character"]),
        ("light", "kind") => Some(&["directional", "point", "spot"]),
        ("rigid_body", "motion") => Some(&["static", "kinematic", "dynamic"]),
        _ => None,
    }
}

fn drag_vec3(ui: &mut egui::Ui, label: &str, value: &mut Vec3) -> bool {
    let before = *value;
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::DragValue::new(&mut value.x).speed(0.05).fixed_decimals(2));
        ui.add(egui::DragValue::new(&mut value.y).speed(0.05).fixed_decimals(2));
        ui.add(egui::DragValue::new(&mut value.z).speed(0.05).fixed_decimals(2));
    });
    *value != before
}

fn drag_quat(ui: &mut egui::Ui, label: &str, value: &mut Quat) -> bool {
    let before = *value;
    let (yaw, pitch, roll) = value.to_euler(glam::EulerRot::YXZ);
    let mut degrees = [yaw.to_degrees(), pitch.to_degrees(), roll.to_degrees()];
    let stored = degrees;
    ui.horizontal(|ui| {
        ui.label(label);
        for angle in &mut degrees {
            ui.add(
                egui::DragValue::new(angle)
                    .speed(1.0)
                    .fixed_decimals(1)
                    .suffix("°"),
            );
        }
    });
    if degrees != stored {
        *value = Quat::from_euler(
            glam::EulerRot::YXZ,
            degrees[0].to_radians(),
            degrees[1].to_radians(),
            degrees[2].to_radians(),
        );
    }
    *value != before
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene_model(entity: Entity, revision: u64, world: u64) -> SceneModel {
        SceneModel {
            revision,
            world,
            game_camera: None,
            entities: vec![EntityModel {
                entity,
                parent: None,
                translation: Vec3::ZERO,
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
                components: vec![ComponentModel {
                    key: "name".to_string(),
                    version: 1,
                    fields: vec![FieldModel {
                        name: "value".to_string(),
                        value: FieldValue::String("Cube".to_string()),
                    }],
                }],
            }],
        }
    }

    fn key_events(code: u32) -> Vec<InputEvent> {
        vec![
            InputEvent {
                kind: KIND_KEY_DOWN,
                device: 0,
                code: 0x11,
                a: 1,
                b: 0,
            },
            InputEvent {
                kind: KIND_KEY_DOWN,
                device: 0,
                code,
                a: 1,
                b: 0,
            },
            InputEvent {
                kind: KIND_KEY_UP,
                device: 0,
                code,
                a: 0,
                b: 0,
            },
            InputEvent {
                kind: KIND_KEY_UP,
                device: 0,
                code: 0x11,
                a: 0,
                b: 0,
            },
        ]
    }

    fn frame<'a>(events: &'a [InputEvent], text: &'a str) -> FrameInput<'a> {
        FrameInput {
            dt: 1.0 / 60.0,
            now_ns: 1_000_000_000,
            frame_index: 0,
            width_px: 1280,
            height_px: 720,
            dpi: 96,
            events,
            text,
            focused: true,
        }
    }

    #[test]
    fn undo_and_redo_roundtrip_history_steps() {
        let mut session = EditorSession::new(EditorConfig::default());
        let scene = scene_model(Entity::from_saved(0), 1, 1);
        let entity = scene.entities[0].entity;
        let assets = AssetModel::default();
        let diagnostics = Diagnostics::default();
        // Prime egui fonts and sync the session world/revision.
        let out = session.begin_frame(frame(&[], ""), &scene, &assets, &diagnostics);
        assert_eq!(out.revision, 1);
        session.undo.push(HistoryStep {
            token: 7,
            selection: vec![entity],
            gesture: None,
        });
        let events = key_events(0x5a);
        let out = session.begin_frame(frame(&events, ""), &scene, &assets, &diagnostics);
        assert_eq!(out.edits.len(), 1);
        assert!(matches!(out.edits[0], EditCommand::RestoreSnapshot { token: 7 }));
        let report = ReportData {
            revision: 2,
            world: 1,
            edit: Some(EditReport {
                status: 0,
                changed: true,
                revision: 2,
                world: 1,
                undo_token: 99,
                created: Vec::new(),
            }),
            ..Default::default()
        };
        session.report_results(report);
        assert_eq!(session.redo.len(), 1);
        assert_eq!(session.redo[0].token, 99);
        assert!(session.selection.contains(&entity));
        let scene2 = scene_model(entity, 2, 1);
        let events = key_events(0x59);
        let out = session.begin_frame(frame(&events, ""), &scene2, &assets, &diagnostics);
        assert!(matches!(out.edits[0], EditCommand::RestoreSnapshot { token: 99 }));
    }

    #[test]
    fn selection_is_carried_in_the_frame_and_clears_when_the_world_changes() {
        let mut session = EditorSession::new(EditorConfig::default());
        let entity = Entity::from_saved(0);
        let assets = AssetModel::default();
        let diagnostics = Diagnostics::default();
        let scene = scene_model(entity, 1, 1);
        let _ = session.begin_frame(frame(&[], ""), &scene, &assets, &diagnostics);
        session.selection = vec![entity];
        let out = session.begin_frame(frame(&[], ""), &scene, &assets, &diagnostics);
        assert_eq!(out.selection, vec![entity]);

        // A pick report matches by id and replaces the selection.
        session.selection.clear();
        session.pending_pick_id = 42;
        session.report_results(ReportData {
            revision: 1,
            world: 1,
            pick_id: 42,
            pick_hit: true,
            pick_entity: Some(entity),
            ..Default::default()
        });
        assert_eq!(session.selection, vec![entity]);

        // Stop restores the scene in a new world; the old selection is not kept.
        let stopped = scene_model(entity, 2, 2);
        let out = session.begin_frame(frame(&[], ""), &stopped, &assets, &diagnostics);
        assert!(session.selection.is_empty());
        assert!(out.selection.is_empty());
    }

    #[test]
    fn platform_text_ime_and_drop_events_map_to_egui_input() {
        let mut session = EditorSession::new(EditorConfig::default());
        let events = [
            InputEvent {
                kind: KIND_TEXT,
                device: 0,
                code: 0,
                a: 0,
                b: 5,
            },
            InputEvent {
                kind: KIND_IME_PREEDIT,
                device: 0,
                code: 0,
                a: 5,
                b: 3,
            },
            InputEvent {
                kind: KIND_DROP_PATH,
                device: 0,
                code: 0,
                a: 8,
                b: 4,
            },
        ];
        let raw = session.build_raw_input(&frame(&events, "hellopreC:/x"), 1.0);
        assert!(raw
            .events
            .iter()
            .any(|event| matches!(event, egui::Event::Text(text) if text == "hello")));
        assert!(raw.events.iter().any(|event| matches!(
            event,
            egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) if text == "pre"
        )));
        assert_eq!(raw.dropped_files.len(), 1);
        assert_eq!(raw.dropped_files[0].path(), Path::new("C:/x"));
        assert!(raw
            .events
            .iter()
            .any(|event| matches!(event, egui::Event::WindowFocused(true))));
        // Focus changes after the first frame are forwarded as events.
        let mut unfocused = frame(&[], "");
        unfocused.focused = false;
        let raw = session.build_raw_input(&unfocused, 1.0);
        assert!(raw
            .events
            .iter()
            .any(|event| matches!(event, egui::Event::WindowFocused(false))));
    }
}

fn edit_value(
    ui: &mut egui::Ui,
    component: &ComponentModel,
    field: &FieldModel,
    value: &FieldValue,
) -> Option<FieldValue> {
    let label = field.name.replace('_', " ");
    match value {
        FieldValue::Bool(stored) => {
            let mut next = *stored;
            ui.checkbox(&mut next, &label);
            (next != *stored).then_some(FieldValue::Bool(next))
        }
        FieldValue::I32(stored) => {
            let mut next = *stored;
            ui.horizontal(|ui| {
                ui.label(&label);
                ui.add(egui::DragValue::new(&mut next));
            });
            (next != *stored).then_some(FieldValue::I32(next))
        }
        FieldValue::U32(stored) => {
            let mut next = *stored;
            ui.horizontal(|ui| {
                ui.label(&label);
                ui.add(egui::DragValue::new(&mut next));
            });
            (next != *stored).then_some(FieldValue::U32(next))
        }
        FieldValue::F32(stored) => {
            let mut next = *stored;
            ui.horizontal(|ui| {
                ui.label(&label);
                ui.add(egui::DragValue::new(&mut next).speed(0.01).fixed_decimals(2));
            });
            (next != *stored).then_some(FieldValue::F32(next))
        }
        FieldValue::Vec2(stored) => {
            let mut next = *stored;
            ui.horizontal(|ui| {
                ui.label(&label);
                ui.add(egui::DragValue::new(&mut next.x).speed(0.01).fixed_decimals(2));
                ui.add(egui::DragValue::new(&mut next.y).speed(0.01).fixed_decimals(2));
            });
            (next != *stored).then_some(FieldValue::Vec2(next))
        }
        FieldValue::Vec3(stored) => {
            let mut next = *stored;
            ui.horizontal(|ui| {
                ui.label(&label);
                ui.add(egui::DragValue::new(&mut next.x).speed(0.05).fixed_decimals(2));
                ui.add(egui::DragValue::new(&mut next.y).speed(0.05).fixed_decimals(2));
                ui.add(egui::DragValue::new(&mut next.z).speed(0.05).fixed_decimals(2));
            });
            (next != *stored).then_some(FieldValue::Vec3(next))
        }
        FieldValue::Vec4(stored) => {
            let mut next = *stored;
            ui.horizontal(|ui| {
                ui.label(&label);
                ui.add(egui::DragValue::new(&mut next.x).speed(0.05).fixed_decimals(2));
                ui.add(egui::DragValue::new(&mut next.y).speed(0.05).fixed_decimals(2));
                ui.add(egui::DragValue::new(&mut next.z).speed(0.05).fixed_decimals(2));
                ui.add(egui::DragValue::new(&mut next.w).speed(0.05).fixed_decimals(2));
            });
            (next != *stored).then_some(FieldValue::Vec4(next))
        }
        FieldValue::Quat(stored) => {
            let mut next = *stored;
            drag_quat(ui, &label, &mut next);
            (next != *stored).then_some(FieldValue::Quat(next))
        }
        FieldValue::String(stored) => {
            let mut next = stored.clone();
            ui.horizontal(|ui| {
                ui.label(&label);
                ui.add(egui::TextEdit::singleline(&mut next));
            });
            (next != *stored).then_some(FieldValue::String(next))
        }
        FieldValue::AssetId(stored) => {
            ui.label(format!("{label} {}", stored.canonical()));
            None
        }
        FieldValue::Entity(stored) => {
            ui.label(format!("{label} entity {}", stored.index()));
            None
        }
        FieldValue::Enum(stored) => {
            let mut next = *stored;
            if let Some(variants) = enum_variants(&component.key, &field.name) {
                ui.horizontal(|ui| {
                    ui.label(&label);
                    egui::ComboBox::from_id_salt(("enum-field", component.key.as_str(), field.name.as_str()))
                        .selected_text(
                            variants
                                .get(next as usize)
                                .copied()
                                .unwrap_or("?"),
                        )
                        .show_ui(ui, |ui| {
                            for (index, name) in variants.iter().enumerate() {
                                ui.selectable_value(&mut next, index as u32, *name);
                            }
                        });
                });
            } else {
                ui.horizontal(|ui| {
                    ui.label(&label);
                    ui.add(egui::DragValue::new(&mut next));
                });
            }
            (next != *stored).then_some(FieldValue::Enum(next))
        }
        FieldValue::Option(_) => None,
    }
}

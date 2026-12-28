use egui_dock::{DockState, NodeIndex, TabViewer};
use render::Camera;
use serde::{Deserialize, Serialize};
use window::winit::window::Window;

use crate::history::{Gesture, History};
use crate::physical_pixels;
use crate::selection::Selection;
use crate::{EditorAction, MaterialBinding};

use std::path::{Path, PathBuf};

use glam::Vec3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Tab {
    Hierarchy,
    Assets,
    Viewport,
    Inspector,
    Stats,
    Console,
}

pub(crate) struct Panels<'a> {
    pub debug_lines: &'a [(Vec3, Vec3, [f32; 4])],
    pub viewport: &'a mut Option<egui::Rect>,
    pub viewport_px: &'a mut [u32; 2],
    pub scene: Option<egui::TextureId>,
    pub world: &'a mut scene::Scene,
    pub selection: &'a mut Selection,
    pub history: &'a mut History,
    pub gizmo: &'a mut crate::gizmo::ObjectGizmo,
    pub default_material: scene::AssetId,
    pub materials: &'a [MaterialBinding],
    pub meshes: &'a dyn crate::MeshLookup,
    pub actions: &'a mut Vec<EditorAction>,
    pub window: &'a Window,
    pub camera: &'a Camera,
    pub dt: f32,
    pub extent: [u32; 2],
    pub playback: crate::PlaybackState,
    pub game_camera: Option<scene::Entity>,
    pub failed_scripts: &'a [(String, String)],
    /// Console history, oldest first; the app appends `print` lines.
    pub console: &'a mut Vec<String>,
    pub browser: &'a mut crate::browser::Browser,
    /// Project roots the browser indexes; `None` without a project.
    pub roots: Option<crate::browser::Roots>,
    /// How many mesh renderers in the current scene use each material.
    pub material_usage: &'a std::collections::HashMap<scene::AssetId, usize>,
    pub audio_preview: crate::AudioPreviewView<'a>,
}

#[derive(Clone)]
enum HierarchyAction {
    CreateRoot,
    CreateChild(scene::Entity),
    Delete,
    Duplicate,
    /// A mesh or material dragged from the browser onto a row.
    DropAsset {
        entity: scene::Entity,
        asset: crate::browser::AssetDrag,
    },
}

pub(crate) fn dock_state() -> DockState<Tab> {
    let mut dock = DockState::new(vec![Tab::Viewport]);
    let surface = dock.main_surface_mut();
    surface.split_left(NodeIndex::root(), 0.21796943, vec![Tab::Hierarchy]);
    surface.split_right(NodeIndex::root(), 0.8270833, vec![Tab::Inspector]);
    surface.split_below(NodeIndex::root(), 0.7944734, vec![Tab::Stats, Tab::Console]);
    if let Some((node, _)) = surface.find_tab(&Tab::Hierarchy) {
        surface.split_below(node, 0.5, vec![Tab::Assets]);
    }
    surface.set_focused_node(NodeIndex(8));
    dock
}

/// Adds the Assets tab to a saved layout that predates it, beside Hierarchy, without stealing the
/// active tab.
pub(crate) fn ensure_assets(dock: &mut DockState<Tab>) {
    if dock.find_tab(&Tab::Assets).is_some() {
        return;
    }
    let surface = dock.main_surface_mut();
    match surface.find_tab(&Tab::Hierarchy) {
        Some((node, _)) => {
            surface.split_below(node, 0.5, vec![Tab::Assets]);
        }
        None => surface.push_to_first_leaf(Tab::Assets),
    }
}

/// Adds the Console tab to a saved layout that predates it, after Stats and without stealing the
/// active tab.
pub(crate) fn ensure_console(dock: &mut DockState<Tab>) {
    if dock.find_tab(&Tab::Console).is_some() {
        return;
    }
    let surface = dock.main_surface_mut();
    match surface.find_tab(&Tab::Stats) {
        Some((node, tab)) => {
            let Ok(leaf) = surface.leaf_mut(node) else {
                return;
            };
            let active = leaf.active;
            let insert = tab.0 + 1;
            leaf.insert_tab(insert, Tab::Console);
            let restored = if active.0 >= insert {
                egui_dock::TabIndex(active.0 + 1)
            } else {
                active
            };
            let _ = leaf.set_active_tab(restored);
        }
        None => surface.push_to_first_leaf(Tab::Console),
    }
}

/// Scrolling history of `print` lines. Rows are laid out by index so a long session costs the
/// visible lines only.
fn console_panel(ui: &mut egui::Ui, lines: &mut Vec<String>) {
    ui.horizontal(|ui| {
        if ui.button("Clear").clicked() {
            lines.clear();
        }
        ui.label(format!("{} lines", lines.len()));
    });
    ui.separator();
    let row = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show_rows(ui, row, lines.len(), |ui, range| {
            for line in &lines[range] {
                ui.add(egui::Label::new(egui::RichText::new(line).monospace()).selectable(true));
            }
        });
}

impl TabViewer for Panels<'_> {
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
            Tab::Hierarchy => {
                let action = hierarchy_panel(ui, self.world, self.selection);
                apply_hierarchy(
                    self.world,
                    self.selection,
                    self.history,
                    self.materials,
                    self.roots.as_ref(),
                    action,
                    self.actions,
                );
            }
            Tab::Assets => {
                self.browser.show(
                    ui,
                    self.roots.as_ref(),
                    self.materials,
                    self.material_usage,
                    self.window,
                    self.audio_preview,
                );
            }
            Tab::Viewport => {
                let rect = ui.max_rect();
                *self.viewport = Some(rect);
                *self.viewport_px = physical_pixels(rect, ui.pixels_per_point());
                if let Some(texture) = self.scene {
                    ui.painter().image(
                        texture,
                        rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
                let painter = ui.painter().with_clip_rect(rect);
                crate::collider_wire::paint(
                    &painter,
                    rect,
                    self.camera,
                    self.world,
                    self.selection,
                );
                crate::collider_wire::paint_lines(&painter, rect, self.camera, self.debug_lines);
                let (pressed, pos) = ui.input(|input| {
                    (
                        input.pointer.button_pressed(egui::PointerButton::Primary),
                        input.pointer.latest_pos(),
                    )
                });
                if self.playback != crate::PlaybackState::Stopped {
                    return;
                }
                let primary = self.selection.primary();
                let claims = self
                    .gizmo
                    .claims_pointer(ui, rect, self.camera, self.world, &primary);
                if pressed
                    && let Some(pos) = pos.filter(|pos| rect.contains(*pos))
                    && !claims
                    && crate::pointer_on_layer(ui, pos)
                {
                    match crate::pick::pick(self.camera, rect, pos, self.world, self.meshes) {
                        Some(entity) => self.selection.select_only(entity),
                        None => self.selection.clear(),
                    }
                }
                self.gizmo.show(
                    ui,
                    rect,
                    self.camera,
                    self.world,
                    self.selection,
                    self.history,
                    self.materials,
                );
                // A mesh dragged from the browser lands in front of the eye where it was dropped.
                let drop = ui
                    .interact(
                        rect,
                        egui::Id::new("viewport-asset-drop"),
                        egui::Sense::hover(),
                    )
                    .dnd_release_payload::<crate::browser::AssetDrag>()
                    .map(|payload| (*payload).clone());
                if let Some(asset) = drop {
                    match asset.kind {
                        crate::browser::AssetKind::Mesh => spawn_mesh_at(
                            self.world,
                            self.selection,
                            self.history,
                            self.materials,
                            self.camera,
                            &asset,
                            self.default_material,
                            self.actions,
                        ),
                        crate::browser::AssetKind::Script => spawn_script_at(
                            self.world,
                            self.selection,
                            self.history,
                            self.materials,
                            self.camera,
                            &asset,
                            self.roots.as_ref(),
                            self.actions,
                        ),
                        crate::browser::AssetKind::Model => {
                            self.actions.push(EditorAction::OpenAsset {
                                path: asset.path.clone(),
                                kind: asset.kind,
                            });
                        }
                        crate::browser::AssetKind::Material
                        | crate::browser::AssetKind::Texture
                        | crate::browser::AssetKind::Hdri
                        | crate::browser::AssetKind::Audio
                        | crate::browser::AssetKind::Particle
                        | crate::browser::AssetKind::Scene => {
                            self.actions.push(EditorAction::Status(
                                "this asset cannot be dropped into the viewport".to_string(),
                            ));
                        }
                    }
                }
            }
            Tab::Inspector => {
                let (catalog, thumbs) = self.browser.catalog_and_thumbs();
                inspector(
                    ui,
                    self.world,
                    self.selection,
                    self.history,
                    self.default_material,
                    self.materials,
                    self.actions,
                    self.window,
                    self.game_camera,
                    self.roots.as_ref(),
                    catalog,
                    thumbs,
                );
            }
            Tab::Stats => {
                let position = self.camera.position();
                let fps = if self.dt > 0.0 { 1.0 / self.dt } else { 0.0 };
                ui.label(format!(
                    "frame     {:>7.2} ms  {:>6.1} fps",
                    self.dt * 1000.0,
                    fps
                ));
                ui.label(format!(
                    "position  {:>7.2} {:>7.2} {:>7.2}",
                    position.x, position.y, position.z
                ));
                ui.label(format!(
                    "yaw       {:>7.1}°",
                    self.camera.yaw().to_degrees()
                ));
                ui.label(format!(
                    "pitch     {:>7.1}°",
                    self.camera.pitch().to_degrees()
                ));
                ui.label(format!("speed     {:>7.2}", self.camera.speed()));
                ui.label(format!(
                    "viewport  {:>7} × {}",
                    self.viewport_px[0], self.viewport_px[1]
                ));
                ui.label(format!(
                    "window    {:>7} × {}",
                    self.extent[0], self.extent[1]
                ));
                if !self.failed_scripts.is_empty() {
                    ui.separator();
                    ui.label(format!("scripts failed: {}", self.failed_scripts.len()));
                    for (name, error) in self.failed_scripts {
                        ui.colored_label(egui::Color32::RED, format!("{name}: {error}"));
                    }
                }
            }
            Tab::Console => {
                console_panel(ui, self.console);
            }
        }
    }

    fn is_closeable(&self, _tab: &Self::Tab) -> bool {
        false
    }

    fn clear_background(&self, tab: &Self::Tab) -> bool {
        !matches!(tab, Tab::Viewport)
    }

    fn scroll_bars(&self, tab: &Self::Tab) -> [bool; 2] {
        // Hierarchy and the browser scroll themselves so only the visible rows become widgets.
        if matches!(tab, Tab::Viewport | Tab::Hierarchy | Tab::Assets) {
            [false, false]
        } else {
            [true, true]
        }
    }
}

struct HierarchyRow {
    entity: scene::Entity,
    depth: usize,
    has_children: bool,
}

fn hierarchy_panel(
    ui: &mut egui::Ui,
    world: &scene::Scene,
    selection: &mut Selection,
) -> Option<HierarchyAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        if ui.button("Create").clicked() {
            action = Some(HierarchyAction::CreateRoot);
        }
        let child = ui.add_enabled(selection.len() == 1, egui::Button::new("Child"));
        if child.clicked()
            && let Some(parent) = selection.primary()
        {
            expand_hierarchy(ui.ctx(), parent);
            action = Some(HierarchyAction::CreateChild(parent));
        }
        let delete = ui.add_enabled(!selection.is_empty(), egui::Button::new("Delete"));
        if delete.clicked() && !selection.is_empty() {
            action = Some(HierarchyAction::Delete);
        }
    });
    if world.is_empty() {
        ui.label("No scene");
        return action;
    }
    let rows = hierarchy_rows(ui.ctx(), world);
    let order: Vec<_> = rows.iter().map(|row| row.entity).collect();
    let row_height = ui.spacing().interact_size.y;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, row_height, rows.len(), |ui, range| {
            for row in &rows[range] {
                if let Some(row_action) = hierarchy_row(ui, world, selection, &order, row) {
                    action = Some(row_action);
                }
            }
        });
    if action.is_none() {
        action = hierarchy_shortcut(ui, selection);
    }
    action
}

fn hierarchy_shortcut(ui: &mut egui::Ui, selection: &Selection) -> Option<HierarchyAction> {
    if selection.is_empty() || ui.ctx().text_edit_focused() || !ui.ui_contains_pointer() {
        return None;
    }
    ui.input_mut(|input| {
        if input.consume_shortcut(&egui::KeyboardShortcut::new(
            egui::Modifiers::NONE,
            egui::Key::Delete,
        )) {
            return Some(HierarchyAction::Delete);
        }
        if input.consume_shortcut(&egui::KeyboardShortcut::new(
            egui::Modifiers::CTRL,
            egui::Key::D,
        )) {
            return Some(HierarchyAction::Duplicate);
        }
        None
    })
}

fn hierarchy_rows(ctx: &egui::Context, world: &scene::Scene) -> Vec<HierarchyRow> {
    let mut rows = Vec::new();
    for root in world.roots() {
        push_hierarchy_row(ctx, world, root, 0, &mut rows);
    }
    rows
}

fn push_hierarchy_row(
    ctx: &egui::Context,
    world: &scene::Scene,
    entity: scene::Entity,
    depth: usize,
    rows: &mut Vec<HierarchyRow>,
) {
    let children: Vec<_> = world
        .children(entity)
        .map(|kids| kids.collect())
        .unwrap_or_default();
    let has_children = !children.is_empty();
    rows.push(HierarchyRow {
        entity,
        depth,
        has_children,
    });
    if !has_children || !hierarchy_is_open(ctx, entity) {
        return;
    }
    for child in children {
        push_hierarchy_row(ctx, world, child, depth + 1, rows);
    }
}

fn hierarchy_row(
    ui: &mut egui::Ui,
    world: &scene::Scene,
    selection: &mut Selection,
    order: &[scene::Entity],
    row: &HierarchyRow,
) -> Option<HierarchyAction> {
    let mut action = None;
    let entity = row.entity;
    ui.push_id(entity, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(row.depth as f32 * 12.0);
            if row.has_children {
                let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                    ui.ctx(),
                    hierarchy_collapse_id(entity),
                    false,
                );
                state.show_toggle_button(ui, egui::collapsing_header::paint_default_icon);
                state.store(ui.ctx());
            } else {
                let size = egui::vec2(ui.spacing().indent, ui.spacing().icon_width);
                ui.allocate_exact_size(size, egui::Sense::hover());
            }
            let label = world
                .get::<scene::Name>(entity)
                .ok()
                .flatten()
                .map(scene::Name::as_str)
                .unwrap_or("Entity");
            let response = ui.selectable_label(selection.contains(entity), label);
            if response.clicked() {
                hierarchy_click(ui, selection, order, entity);
            }
            if response.secondary_clicked() && !selection.contains(entity) {
                selection.select_only(entity);
            }
            if let Some(asset) = response.dnd_release_payload::<crate::browser::AssetDrag>() {
                action = Some(HierarchyAction::DropAsset {
                    entity,
                    asset: (*asset).clone(),
                });
            }
            response.context_menu(|ui| {
                if ui.button("Child").clicked() {
                    expand_hierarchy(ui.ctx(), entity);
                    action = Some(HierarchyAction::CreateChild(entity));
                    ui.close();
                }
                if ui.button("Delete").clicked() {
                    action = Some(HierarchyAction::Delete);
                    ui.close();
                }
            });
        });
    });
    action
}

/// Spawns an entity carrying `asset` two metres in front of the eye, selecting it.
#[allow(clippy::too_many_arguments)]
fn spawn_script_at(
    world: &mut scene::Scene,
    selection: &mut Selection,
    history: &mut History,
    materials: &[MaterialBinding],
    camera: &render::Camera,
    asset: &crate::browser::AssetDrag,
    roots: Option<&crate::browser::Roots>,
    actions: &mut Vec<EditorAction>,
) {
    let module = match script_module_path(&asset.path, roots) {
        Ok(module) => module,
        Err(err) => {
            actions.push(EditorAction::Status(err));
            return;
        }
    };
    let position = camera.position() + camera.forward() * 2.0;
    history.record(world, selection, materials, None);
    let entity = world.spawn();
    let _ = world.set_local_position(entity, position);
    let _ = world.insert(entity, scene::Script { module });
    selection.select_only(entity);
}

#[allow(clippy::too_many_arguments)]
fn spawn_mesh_at(
    world: &mut scene::Scene,
    selection: &mut Selection,
    history: &mut History,
    materials: &[MaterialBinding],
    camera: &render::Camera,
    asset: &crate::browser::AssetDrag,
    default_material: scene::AssetId,
    actions: &mut Vec<EditorAction>,
) {
    let Some(id) = asset
        .path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(scene::AssetId::parse)
    else {
        return;
    };
    let position = camera.position() + camera.forward() * 2.0;
    history.record(world, selection, materials, None);
    let entity = world.spawn();
    let _ = world.set_local_position(entity, position);
    let _ = world.insert(
        entity,
        scene::MeshRenderer {
            model: scene::Model::Mesh(id),
            material: default_material,
        },
    );
    selection.select_only(entity);
    actions.push(EditorAction::AssignMesh {
        entity,
        asset: id,
        path: asset.path.clone(),
    });
}

fn hierarchy_collapse_id(entity: scene::Entity) -> egui::Id {
    egui::Id::new(("hierarchy-open", entity))
}

fn expand_hierarchy(ctx: &egui::Context, entity: scene::Entity) {
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
        ctx,
        hierarchy_collapse_id(entity),
        false,
    );
    state.set_open(true);
    state.store(ctx);
}

fn hierarchy_is_open(ctx: &egui::Context, entity: scene::Entity) -> bool {
    egui::collapsing_header::CollapsingState::load_with_default_open(
        ctx,
        hierarchy_collapse_id(entity),
        false,
    )
    .is_open()
}

fn hierarchy_click(
    ui: &egui::Ui,
    selection: &mut Selection,
    order: &[scene::Entity],
    entity: scene::Entity,
) {
    let modifiers = ui.input(|input| input.modifiers);
    if modifiers.shift {
        selection.select_range(order, entity, modifiers.command);
    } else if modifiers.command {
        selection.toggle(entity);
    } else {
        selection.select_only(entity);
    }
}

fn apply_hierarchy(
    world: &mut scene::Scene,
    selection: &mut Selection,
    history: &mut History,
    materials: &[MaterialBinding],
    roots: Option<&crate::browser::Roots>,
    action: Option<HierarchyAction>,
    actions: &mut Vec<EditorAction>,
) {
    let Some(action) = action else {
        return;
    };
    if !matches!(action, HierarchyAction::DropAsset { .. }) {
        history.record(world, selection, materials, None);
    }
    match action {
        HierarchyAction::CreateRoot => {
            let entity = world.spawn();
            let _ = world.insert(entity, scene::Name::new("Entity"));
            selection.select_only(entity);
        }
        HierarchyAction::CreateChild(parent) => {
            if let Ok(entity) = world.spawn_child(parent) {
                let _ = world.insert(entity, scene::Name::new("Entity"));
                selection.select_only(entity);
            }
        }
        HierarchyAction::Delete => {
            let targets: Vec<_> = selection.entities().to_vec();
            for entity in targets {
                let _ = world.despawn(entity);
            }
            selection.clear();
        }
        HierarchyAction::Duplicate => {
            let targets = topmost(world, selection.entities());
            let mut copies = Vec::new();
            for entity in targets {
                if let Some(copy) = duplicate(world, entity) {
                    copies.push(copy);
                }
            }
            if !copies.is_empty() {
                selection.set(copies);
            }
        }
        HierarchyAction::DropAsset { entity, asset } => {
            drop_asset(
                world, history, selection, materials, roots, entity, &asset, actions,
            );
        }
    }
}

/// Applies a browser drop: a mesh sets the model, a material is assigned, a script is attached,
/// a texture is ignored on a hierarchy row.
#[allow(clippy::too_many_arguments)]
fn drop_asset(
    world: &mut scene::Scene,
    history: &mut History,
    selection: &Selection,
    materials: &[MaterialBinding],
    roots: Option<&crate::browser::Roots>,
    entity: scene::Entity,
    asset: &crate::browser::AssetDrag,
    actions: &mut Vec<EditorAction>,
) {
    match asset.kind {
        crate::browser::AssetKind::Material => {
            let Some(current) = world
                .get::<scene::MeshRenderer>(entity)
                .ok()
                .flatten()
                .copied()
            else {
                return;
            };
            let Ok(document) = asset::load_material(&asset.path) else {
                actions.push(EditorAction::Status(format!(
                    "material: {}",
                    asset.path.display()
                )));
                return;
            };
            let Some(id) = scene::AssetId::parse(&document.guid) else {
                actions.push(EditorAction::Status(format!(
                    "asset guid: {}",
                    document.guid
                )));
                return;
            };
            history.record(world, selection, materials, None);
            let _ = world.insert(
                entity,
                scene::MeshRenderer {
                    model: current.model,
                    material: id,
                },
            );
            actions.push(EditorAction::AssignMaterial {
                entity,
                path: asset::absolute_path(&asset.path),
            });
        }
        crate::browser::AssetKind::Mesh => {
            let Some(current) = world
                .get::<scene::MeshRenderer>(entity)
                .ok()
                .flatten()
                .copied()
            else {
                return;
            };
            let Some(id) = asset
                .path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(scene::AssetId::parse)
            else {
                actions.push(EditorAction::Status(format!(
                    "mesh guid: {}",
                    asset.path.display()
                )));
                return;
            };
            history.record(world, selection, materials, None);
            let _ = world.insert(
                entity,
                scene::MeshRenderer {
                    model: scene::Model::Mesh(id),
                    material: current.material,
                },
            );
            actions.push(EditorAction::AssignMesh {
                entity,
                asset: id,
                path: asset.path.clone(),
            });
        }
        crate::browser::AssetKind::Script => match script_module_path(&asset.path, roots) {
            Ok(module) => {
                history.record(world, selection, materials, None);
                let _ = world.insert(entity, scene::Script { module });
            }
            Err(err) => actions.push(EditorAction::Status(err)),
        },
        crate::browser::AssetKind::Audio => {
            let id = match audio_asset_id(&asset.path) {
                Ok(id) => id,
                Err(err) => {
                    actions.push(EditorAction::Status(err));
                    return;
                }
            };
            history.record(world, selection, materials, None);
            let mut source = world
                .get::<scene::AudioSource>(entity)
                .ok()
                .flatten()
                .copied()
                .unwrap_or_default();
            source.clip = Some(id);
            let _ = world.insert(entity, source);
            actions.push(EditorAction::AssignAudio {
                id,
                path: asset.path.clone(),
            });
        }
        crate::browser::AssetKind::Texture | crate::browser::AssetKind::Hdri => {
            actions.push(EditorAction::Status(
                "texture: assign it to a material map row in the Inspector".to_string(),
            ));
        }
        crate::browser::AssetKind::Scene => {
            actions.push(EditorAction::Status(
                "scene: open it from Assets instead of dropping it on an entity".to_string(),
            ));
        }
        crate::browser::AssetKind::Model => {
            actions.push(EditorAction::Status(
                "model: import it from the Assets preview or double-click it".to_string(),
            ));
        }
        crate::browser::AssetKind::Particle => {
            actions.push(EditorAction::Status(
                "particle: assign it to a ParticleEmitter in the Inspector".to_string(),
            ));
        }
    }
}

fn audio_asset_id(path: &Path) -> Result<scene::AssetId, String> {
    let settings = {
        let _guard = asset::lock_file_ops();
        asset::ensure_audio_import_settings(path).map_err(|err| err.to_string())?
    };
    scene::AssetId::parse(&settings.guid)
        .ok_or_else(|| format!("audio: {}: invalid guid {}", path.display(), settings.guid))
}

/// Resolves a dragged `.luau` file to the module path the script host accepts.
fn script_module_path(
    path: &Path,
    roots: Option<&crate::browser::Roots>,
) -> Result<String, String> {
    let Some(roots) = roots else {
        return Err("script: no project is open".to_string());
    };
    if path.extension().and_then(|extension| extension.to_str()) != Some("luau") {
        return Err(format!("script: {} is not a .luau file", path.display()));
    }
    let relative = asset::relative_to(path, &roots.scripts);
    if relative == "."
        || relative.starts_with("../")
        || Path::new(&relative).is_absolute()
        || (relative.len() >= 2 && relative.as_bytes()[1] == b':')
    {
        return Err(format!(
            "script: {} is outside the scripts folder",
            path.display()
        ));
    }
    let resolved =
        game::resolve_module(&roots.scripts, &relative).map_err(|err| err.to_string())?;
    if asset::path_key(&resolved) != asset::path_key(path) {
        return Err(format!(
            "script: {} is outside the scripts folder",
            path.display()
        ));
    }
    Ok(relative)
}

fn topmost(world: &scene::Scene, entities: &[scene::Entity]) -> Vec<scene::Entity> {
    entities
        .iter()
        .copied()
        .filter(|entity| !ancestor_selected(world, *entity, entities))
        .collect()
}

fn ancestor_selected(
    world: &scene::Scene,
    entity: scene::Entity,
    selected: &[scene::Entity],
) -> bool {
    let mut parent = world.parent(entity).ok().flatten();
    while let Some(current) = parent {
        if selected.contains(&current) {
            return true;
        }
        parent = world.parent(current).ok().flatten();
    }
    false
}

fn duplicate(world: &mut scene::Scene, entity: scene::Entity) -> Option<scene::Entity> {
    let parent = world.parent(entity).ok()?;
    duplicate_tree(world, entity, parent)
}

fn duplicate_tree(
    world: &mut scene::Scene,
    entity: scene::Entity,
    parent: Option<scene::Entity>,
) -> Option<scene::Entity> {
    let local = world.local(entity).ok()?;
    let copy = match parent {
        Some(parent) => world.spawn_child(parent).ok()?,
        None => world.spawn(),
    };
    let _ = world.set_local_position(copy, local.translation);
    let _ = world.set_local_rotation(copy, local.rotation);
    let _ = world.set_local_scale(copy, local.scale);
    copy_components(world, entity, copy);
    let children: Vec<_> = world
        .children(entity)
        .map(|children| children.collect())
        .unwrap_or_default();
    for child in children {
        duplicate_tree(world, child, Some(copy));
    }
    Some(copy)
}

fn copy_components(world: &mut scene::Scene, from: scene::Entity, to: scene::Entity) {
    let Ok(mask) = world.components(from) else {
        return;
    };
    let ids: Vec<_> = mask.iter().collect();
    for id in ids {
        match id {
            scene::ComponentId::Name => {
                let Some(name) = world
                    .get::<scene::Name>(from)
                    .ok()
                    .flatten()
                    .map(|name| name.as_str().to_string())
                else {
                    continue;
                };
                let _ = world.insert(to, scene::Name::new(name));
            }
            scene::ComponentId::Mesh => {
                let Some(mesh) = world
                    .get::<scene::MeshRenderer>(from)
                    .ok()
                    .flatten()
                    .copied()
                else {
                    continue;
                };
                let _ = world.insert(to, mesh);
            }
            scene::ComponentId::Camera => {
                let Some(camera) = world.get::<scene::Camera>(from).ok().flatten().copied() else {
                    continue;
                };
                let _ = world.insert(to, camera);
            }
            scene::ComponentId::Light => {
                let Some(light) = world.get::<scene::Light>(from).ok().flatten().copied() else {
                    continue;
                };
                let _ = world.insert(to, light);
            }
            scene::ComponentId::Environment => {
                let Some(environment) = world
                    .get::<scene::Environment>(from)
                    .ok()
                    .flatten()
                    .copied()
                else {
                    continue;
                };
                let _ = world.insert(to, environment);
            }
            scene::ComponentId::Collider => {
                let Some(collider) = world.get::<scene::Collider>(from).ok().flatten().copied()
                else {
                    continue;
                };
                let _ = world.insert(to, collider);
            }
            scene::ComponentId::RigidBody => {
                let Some(body) = world.get::<scene::RigidBody>(from).ok().flatten().copied() else {
                    continue;
                };
                let _ = world.insert(to, body);
            }
            scene::ComponentId::Character => {
                let Some(character) = world.get::<scene::Character>(from).ok().flatten().copied()
                else {
                    continue;
                };
                let _ = world.insert(to, character);
            }
            scene::ComponentId::Script => {
                let Some(script) = world.get::<scene::Script>(from).ok().flatten() else {
                    continue;
                };
                let _ = world.insert(to, script.clone());
            }
            other => {
                world.copy_component(from, to, other);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn inspector(
    ui: &mut egui::Ui,
    world: &mut scene::Scene,
    selection: &Selection,
    history: &mut History,
    default_material: scene::AssetId,
    materials: &[MaterialBinding],
    actions: &mut Vec<EditorAction>,
    window: &Window,
    game_camera: Option<scene::Entity>,
    roots: Option<&crate::browser::Roots>,
    catalog: &crate::browser::Catalog,
    thumbs: &mut crate::browser::thumbs::Cache,
) {
    let Some(entity) = selection.primary() else {
        ui.label("No selection");
        return;
    };
    if world.local(entity).is_err() {
        ui.label("No selection");
        return;
    }
    if selection.len() > 1 {
        ui.label(format!("{} selected", selection.len()));
    }
    ui.label("Transform");
    edit_transform(ui, history, world, selection, materials, entity);
    let ids: Vec<_> = world
        .components(entity)
        .map(|mask| mask.iter().collect())
        .unwrap_or_default();
    for id in ids {
        ui.separator();
        let mut removed = false;
        ui.horizontal(|ui| {
            ui.label(component_label(id));
            removed = ui.button("Remove").clicked();
        });
        if removed {
            history.record(world, selection, materials, None);
            remove_component(world, entity, id);
            continue;
        }
        edit_component(
            ui,
            history,
            world,
            selection,
            entity,
            id,
            default_material,
            materials,
            actions,
            window,
            game_camera,
            roots,
            catalog,
            thumbs,
        );
    }
    ui.separator();
    let mask = world
        .components(entity)
        .unwrap_or(scene::ComponentMask::EMPTY);
    let missing: Vec<scene::ComponentId> = scene::Scene::registered_ids()
        .filter(|id| !mask.contains(*id))
        .filter(|id| {
            scene::with_registry(|registry| {
                registry
                    .schema(*id)
                    .is_some_and(|schema| !schema.fields.is_empty())
            })
        })
        .collect();
    if missing.is_empty() {
        ui.add_enabled(false, egui::Button::new("Add Component"));
        return;
    }
    ui.menu_button("Add Component", |ui| {
        for id in missing {
            if ui.button(component_label(id)).clicked() {
                history.record(world, selection, materials, None);
                add_component(world, entity, id, default_material);
                ui.close();
            }
        }
    });
}

fn edit_transform(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
) {
    let Ok(local) = world.local(entity) else {
        return;
    };
    let stored_translation = local.translation;
    let mut translation = stored_translation;
    let position = drag_vec3(ui, "Position", &mut translation);
    if translation != stored_translation {
        commit_drag(history, world, selection, materials, &position);
        let _ = world.set_local_position(entity, translation);
    }
    settle_drags(history, &position);

    // Display as X/Y/Z (pitch/yaw/roll) with YXZ intrinsic order — same field layout
    // as Position/Scale. Cache degrees so quat↔euler round-trips do not rewrite the
    // typed values (middle axis is otherwise clamped to ±90°).
    let cache_id = egui::Id::new(("euler", entity));
    let mut degrees = ui
        .data(|data| {
            data.get_temp::<(scene::Quat, [f32; 3])>(cache_id)
                .and_then(|(quat, degrees)| quat_matches(quat, local.rotation).then_some(degrees))
        })
        .unwrap_or_else(|| euler_degrees(local.rotation));
    let stored_degrees = degrees;
    let rotation = drag_euler(ui, &mut degrees);
    if degrees != stored_degrees {
        commit_drag(history, world, selection, materials, &rotation);
        let rotation = quat_from_euler_degrees(degrees);
        let _ = world.set_local_rotation(entity, rotation);
        ui.data_mut(|data| data.insert_temp(cache_id, (rotation, degrees)));
    } else {
        ui.data_mut(|data| data.insert_temp(cache_id, (local.rotation, degrees)));
    }
    settle_drags(history, &rotation);

    let stored_scale = local.scale;
    let mut scale = stored_scale;
    let scale_drag = drag_vec3(ui, "Scale", &mut scale);
    if scale != stored_scale {
        commit_drag(history, world, selection, materials, &scale_drag);
        let _ = world.set_local_scale(entity, scale);
    }
    settle_drags(history, &scale_drag);
}

#[allow(clippy::too_many_arguments)]
fn edit_component(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    entity: scene::Entity,
    id: scene::ComponentId,
    default_material: scene::AssetId,
    materials: &[MaterialBinding],
    actions: &mut Vec<EditorAction>,
    window: &Window,
    game_camera: Option<scene::Entity>,
    roots: Option<&crate::browser::Roots>,
    catalog: &crate::browser::Catalog,
    thumbs: &mut crate::browser::thumbs::Cache,
) {
    match id {
        scene::ComponentId::Name => {
            let Some(name) = world
                .get::<scene::Name>(entity)
                .ok()
                .flatten()
                .map(scene::Name::as_str)
                .map(str::to_string)
            else {
                return;
            };
            let mut text = name.clone();
            let response = ui.text_edit_singleline(&mut text);
            if text != name {
                history.record(
                    world,
                    selection,
                    materials,
                    Some(Gesture::Text(response.id)),
                );
                let _ = world.insert(entity, scene::Name::new(text));
            }
            if response.lost_focus() {
                history.end_text(response.id);
            }
        }
        scene::ComponentId::Mesh => {
            let Some(mesh) = world
                .get::<scene::MeshRenderer>(entity)
                .ok()
                .flatten()
                .copied()
            else {
                return;
            };
            let mesh = edit_model(
                ui, history, world, selection, materials, entity, mesh, catalog, thumbs, actions,
            );
            edit_material(
                ui,
                history,
                world,
                selection,
                entity,
                mesh,
                default_material,
                materials,
                actions,
                window,
                catalog,
                thumbs,
            );
        }
        scene::ComponentId::Camera => edit_camera(
            ui,
            history,
            world,
            selection,
            materials,
            entity,
            actions,
            game_camera,
        ),
        scene::ComponentId::Light => edit_light(ui, history, world, selection, materials, entity),
        scene::ComponentId::Environment => edit_environment(
            ui, history, world, selection, materials, entity, actions, window,
        ),
        scene::ComponentId::Collider => {
            edit_collider(ui, history, world, selection, materials, entity)
        }
        scene::ComponentId::RigidBody => {
            edit_rigid_body(ui, history, world, selection, materials, entity)
        }
        scene::ComponentId::Character => {
            edit_character(ui, history, world, selection, materials, entity)
        }
        scene::ComponentId::Script => edit_script(
            ui, history, world, selection, materials, roots, entity, actions,
        ),
        other => edit_schema_component(
            ui, history, world, selection, materials, entity, other, catalog, actions,
        ),
    }
}

/// A component without a hand-written editor: every field from its schema, written through the
/// dynamic path. The same widgets serve a project component and any engine type that has no
/// custom `edit_*` yet.
#[allow(clippy::too_many_arguments)]
fn edit_schema_component(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
    id: scene::ComponentId,
    catalog: &crate::browser::Catalog,
    actions: &mut Vec<EditorAction>,
) {
    let Some(schema) = scene::Scene::schema(id) else {
        ui.label("unknown component");
        return;
    };
    for field in schema.fields {
        let Some(value) = world.get_field(entity, id, field) else {
            continue;
        };
        let edited = if id == scene::ComponentId::AudioSource && field.name == "clip" {
            edit_audio_clip(ui, entity, field, &value, catalog, actions)
        } else {
            edit_field_value(ui, field, &value)
        };
        let Some(edited) = edited else {
            continue;
        };
        if edited == value {
            continue;
        }
        history.record(
            world,
            selection,
            materials,
            Some(Gesture::Drag(egui::Id::new((id.raw(), field.name)))),
        );
        let _ = world.set_field(entity, id, field, &edited);
    }
    // A widget's gesture id lives only for the frame it drew on; a drag that nobody confirmed is
    // closed by `History::finish_frame`.
}

fn edit_audio_clip(
    ui: &mut egui::Ui,
    entity: scene::Entity,
    field: &'static scene::FieldSchema,
    value: &scene::FieldValue,
    catalog: &crate::browser::Catalog,
    actions: &mut Vec<EditorAction>,
) -> Option<scene::FieldValue> {
    let current = match value {
        scene::FieldValue::Option(Some(inner)) => match inner.as_ref() {
            scene::FieldValue::AssetId(id) => Some(*id),
            _ => None,
        },
        _ => None,
    };
    let mut chosen: Option<scene::AssetId> = None;
    let mut chosen_path: Option<PathBuf> = None;
    let mut clear = false;
    ui.horizontal(|ui| {
        ui.label(field.label());
        let text = current
            .and_then(|id| {
                catalog
                    .audio(id)
                    .map(|entry| crate::browser::preview::file_label(&entry.path))
            })
            .unwrap_or_else(|| {
                current
                    .map(|id| id.canonical())
                    .unwrap_or_else(|| "none".to_string())
            });
        egui::ComboBox::from_id_salt(("audio-clip", entity))
            .selected_text(text)
            .show_ui(ui, |ui| {
                if ui.selectable_label(current.is_none(), "none").clicked() {
                    clear = true;
                }
                for entry in &catalog.audios {
                    let Some(id) = entry.id else { continue };
                    if ui
                        .selectable_label(
                            current == Some(id),
                            crate::browser::preview::file_label(&entry.path),
                        )
                        .clicked()
                    {
                        chosen = Some(id);
                        chosen_path = Some(entry.path.clone());
                    }
                }
            });
        if let Some(payload) = ui
            .interact(
                ui.max_rect(),
                egui::Id::new(("audio-clip-drop", entity)),
                egui::Sense::hover(),
            )
            .dnd_release_payload::<crate::browser::AssetDrag>()
        {
            if payload.kind != crate::browser::AssetKind::Audio {
                actions.push(EditorAction::Status(
                    "audio clip: drop an audio asset".to_string(),
                ));
            } else {
                match audio_asset_id(&payload.path) {
                    Ok(id) => {
                        chosen = Some(id);
                        chosen_path = Some(payload.path.clone());
                    }
                    Err(err) => actions.push(EditorAction::Status(err)),
                }
            }
        }
    });
    if clear {
        return Some(scene::FieldValue::Option(None));
    }
    let id = chosen?;
    if let Some(path) = chosen_path {
        actions.push(EditorAction::AssignAudio { id, path });
    }
    Some(scene::FieldValue::Option(Some(Box::new(
        scene::FieldValue::AssetId(id),
    ))))
}

/// One field widget. `None` when the value did not change or this widget set cannot edit it.
fn edit_field_value(
    ui: &mut egui::Ui,
    field: &'static scene::FieldSchema,
    value: &scene::FieldValue,
) -> Option<scene::FieldValue> {
    if field.optional {
        return match value {
            scene::FieldValue::Option(None) => {
                ui.label(format!("{}: none", field.label()));
                None
            }
            scene::FieldValue::Option(Some(inner)) => edit_plain_field_value(ui, field, inner)
                .map(|edited| scene::FieldValue::Option(Some(Box::new(edited)))),
            _ => None,
        };
    }
    edit_plain_field_value(ui, field, value)
}

fn edit_plain_field_value(
    ui: &mut egui::Ui,
    field: &'static scene::FieldSchema,
    value: &scene::FieldValue,
) -> Option<scene::FieldValue> {
    use scene::FieldKind;
    let label = field.label();
    match (field.kind, value) {
        (FieldKind::Bool, scene::FieldValue::Bool(stored)) => {
            let mut next = *stored;
            ui.checkbox(&mut next, &label);
            (next != *stored).then_some(scene::FieldValue::Bool(next))
        }
        (FieldKind::I32, scene::FieldValue::I32(stored)) => {
            let mut next = *stored;
            flag_row(ui, &label, &mut next);
            (next != *stored).then_some(scene::FieldValue::I32(next))
        }
        (FieldKind::U32, scene::FieldValue::U32(stored)) => {
            let mut next = *stored;
            flag_row(ui, &label, &mut next);
            (next != *stored).then_some(scene::FieldValue::U32(next))
        }
        (FieldKind::F32, scene::FieldValue::F32(stored)) => {
            let mut next = *stored;
            scalar_row(ui, &label, &mut next, 0.01, f32::MIN..=f32::MAX);
            (next != *stored).then_some(scene::FieldValue::F32(next))
        }
        (FieldKind::Vec2, scene::FieldValue::Vec2(stored)) => {
            let mut next = *stored;
            ui.horizontal(|ui| {
                ui.label(&label);
                component_row(ui, &mut next.x);
                component_row(ui, &mut next.y);
            });
            (next != *stored).then_some(scene::FieldValue::Vec2(next))
        }
        (FieldKind::Vec3, scene::FieldValue::Vec3(stored)) => {
            let mut next = *stored;
            ui.horizontal(|ui| {
                ui.label(&label);
                component_row(ui, &mut next.x);
                component_row(ui, &mut next.y);
                component_row(ui, &mut next.z);
            });
            (next != *stored).then_some(scene::FieldValue::Vec3(next))
        }
        (FieldKind::Vec4, scene::FieldValue::Vec4(stored)) => {
            let mut next = *stored;
            ui.horizontal(|ui| {
                ui.label(&label);
                component_row(ui, &mut next.x);
                component_row(ui, &mut next.y);
                component_row(ui, &mut next.z);
                component_row(ui, &mut next.w);
            });
            (next != *stored).then_some(scene::FieldValue::Vec4(next))
        }
        (FieldKind::Quat, scene::FieldValue::Quat(stored)) => {
            let (yaw, pitch, roll) = stored.to_euler(glam::EulerRot::YXZ);
            let stored_degrees = [yaw.to_degrees(), pitch.to_degrees(), roll.to_degrees()];
            let mut degrees = stored_degrees;
            drag_euler(ui, &mut degrees);
            // Rebuilding the quaternion only on a change keeps `from_euler(-q)` from recording a
            // step every frame.
            if degrees == stored_degrees {
                return None;
            }
            Some(scene::FieldValue::Quat(scene::Quat::from_euler(
                glam::EulerRot::YXZ,
                degrees[0].to_radians(),
                degrees[1].to_radians(),
                degrees[2].to_radians(),
            )))
        }
        (FieldKind::String, scene::FieldValue::String(stored)) => {
            ui.label(&label);
            let mut next = stored.clone();
            ui.text_edit_singleline(&mut next);
            (next != *stored).then_some(scene::FieldValue::String(next))
        }
        (FieldKind::AssetId, scene::FieldValue::AssetId(stored)) => {
            ui.label(format!("{label} {}", stored.canonical()));
            None
        }
        (FieldKind::Entity, scene::FieldValue::Entity(entity)) => {
            ui.label(format!("{label} entity {}", entity.index()));
            None
        }
        (FieldKind::Enum, scene::FieldValue::Enum(stored)) => {
            let mut next = *stored;
            ui.horizontal(|ui| {
                ui.label(&label);
                egui::ComboBox::from_id_salt(("schema-enum", field.name))
                    .selected_text(field.variant_name(next).unwrap_or("?"))
                    .show_ui(ui, |ui| {
                        for (index, name) in field.variants.iter().enumerate() {
                            ui.selectable_value(&mut next, index as u32, *name);
                        }
                    });
            });
            (next != *stored).then_some(scene::FieldValue::Enum(next))
        }
        _ => None,
    }
}

fn component_row(ui: &mut egui::Ui, value: &mut f32) {
    ui.add(egui::DragValue::new(value).speed(0.01).fixed_decimals(2));
}

fn flag_row<T: egui::emath::Numeric>(ui: &mut egui::Ui, label: &str, value: &mut T) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::DragValue::new(value).speed(0.1));
    });
}

fn edit_script(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    roots: Option<&crate::browser::Roots>,
    entity: scene::Entity,
    actions: &mut Vec<EditorAction>,
) {
    let Some(script) = world.get::<scene::Script>(entity).ok().flatten() else {
        return;
    };
    let stored = script.module.clone();
    let mut text = stored.clone();
    ui.label("Module (.luau; drop a script from Assets or edit the path)");
    let response = ui.text_edit_singleline(&mut text);
    let drop_zone = ui.interact(
        response.rect,
        egui::Id::new(("script-drop", entity)),
        egui::Sense::hover(),
    );
    let dropped = drop_zone
        .dnd_release_payload::<crate::browser::AssetDrag>()
        .map(|asset| (*asset).clone());
    if let Some(asset) = dropped {
        if asset.kind != crate::browser::AssetKind::Script {
            actions.push(EditorAction::Status(
                "script module: drop a script asset".to_string(),
            ));
            return;
        }
        match script_module_path(&asset.path, roots) {
            Ok(module) => {
                history.record(world, selection, materials, None);
                let _ = world.insert(entity, scene::Script { module });
            }
            Err(err) => actions.push(EditorAction::Status(err)),
        }
        return;
    }
    if text != stored {
        history.record(
            world,
            selection,
            materials,
            Some(Gesture::Text(response.id)),
        );
        let _ = world.insert(entity, scene::Script { module: text });
    }
    if response.lost_focus() {
        history.end_text(response.id);
    }
}

fn edit_character(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
) {
    let Some(character) = world
        .get::<scene::Character>(entity)
        .ok()
        .flatten()
        .copied()
    else {
        return;
    };
    let mut next = character;
    let height = scalar_row(ui, "Height", &mut next.height, 0.01, 0.1..=10.0);
    let radius = scalar_row(ui, "Radius", &mut next.radius, 0.01, 0.05..=5.0);
    let responses = [height, radius];
    if next != character {
        commit_drag(history, world, selection, materials, &responses);
        let _ = world.insert(entity, next);
    }
    settle_drags(history, &responses);
}

fn edit_collider(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
) {
    let Some(collider) = world.get::<scene::Collider>(entity).ok().flatten().copied() else {
        return;
    };
    let mut next = collider;
    let mut responses = Vec::new();

    let mut kind = shape_kind(&next.shape);
    ui.horizontal(|ui| {
        ui.label("Shape");
        egui::ComboBox::from_id_salt(("collider-shape", entity))
            .selected_text(shape_name(kind))
            .show_ui(ui, |ui| {
                for value in 0..5 {
                    ui.selectable_value(&mut kind, value, shape_name(value));
                }
            });
    });
    if shape_kind(&next.shape) != kind {
        history.record(world, selection, materials, None);
        switch_shape(&mut next.shape, kind);
        let _ = world.insert(entity, next);
        return;
    }

    match &mut next.shape {
        scene::ColliderShape::Box { half_extent } => {
            responses.extend(drag_vec3(ui, "Half extent", half_extent));
        }
        scene::ColliderShape::Sphere { radius } => {
            responses.push(scalar_row(ui, "Radius", radius, 0.01, 0.01..=100.0));
        }
        scene::ColliderShape::Capsule {
            half_height,
            radius,
        }
        | scene::ColliderShape::Cylinder {
            half_height,
            radius,
        } => {
            responses.push(scalar_row(
                ui,
                "Half height",
                half_height,
                0.01,
                0.01..=100.0,
            ));
            responses.push(scalar_row(ui, "Radius", radius, 0.01, 0.01..=100.0));
        }
        scene::ColliderShape::Plane { normal, constant } => {
            responses.extend(drag_vec3(ui, "Normal", normal));
            responses.push(scalar_row(ui, "Constant", constant, 0.01, -1.0e4..=1.0e4));
        }
    }

    responses.extend(drag_vec3(ui, "Offset", &mut next.offset));

    let (yaw, pitch, roll) = next.rotation.to_euler(glam::EulerRot::YXZ);
    let stored_degrees = [yaw.to_degrees(), pitch.to_degrees(), roll.to_degrees()];
    let mut degrees = stored_degrees;
    responses.extend(drag_euler(ui, &mut degrees));
    // Only rebuild the quaternion when the angles changed: `from_euler` may return `-q`, which
    // compares unequal to the stored rotation and would record an undo step every frame.
    if degrees != stored_degrees {
        next.rotation = scene::Quat::from_euler(
            glam::EulerRot::YXZ,
            degrees[0].to_radians(),
            degrees[1].to_radians(),
            degrees[2].to_radians(),
        );
    }

    let sensor = ui.checkbox(&mut next.sensor, "Sensor");
    responses.push(sensor);

    let mut layer = next.layer;
    ui.horizontal(|ui| {
        ui.label("Layer");
        egui::ComboBox::from_id_salt(("collider-layer", entity))
            .selected_text(layer_name(layer))
            .show_ui(ui, |ui| {
                for value in scene::CollisionLayer::ALL {
                    ui.selectable_value(&mut layer, value, layer_name(value));
                }
            });
    });
    next.layer = layer;

    if next != collider {
        commit_drag(history, world, selection, materials, &responses);
        let _ = world.insert(entity, next);
    }
    settle_drags(history, &responses);
}

fn edit_rigid_body(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
) {
    let Some(body) = world
        .get::<scene::RigidBody>(entity)
        .ok()
        .flatten()
        .copied()
    else {
        return;
    };
    let mut next = body;
    let mut responses = Vec::new();

    let motion_combo = ui
        .horizontal(|ui| {
            ui.label("Motion");
            egui::ComboBox::from_id_salt(("rigid-motion", entity))
                .selected_text(motion_name(next.motion))
                .show_ui(ui, |ui| {
                    for value in scene::MotionType::ALL {
                        ui.selectable_value(&mut next.motion, value, motion_name(value));
                    }
                })
                .response
        })
        .inner;
    responses.push(motion_combo);

    let mut auto_mass = next.mass.is_none();
    let auto = ui.checkbox(&mut auto_mass, "Auto mass");
    responses.push(auto);
    if auto_mass {
        next.mass = None;
    } else {
        let mut mass = next.mass.unwrap_or(1.0);
        responses.push(scalar_row(ui, "Mass", &mut mass, 0.1, 0.001..=1.0e6));
        next.mass = Some(mass);
    }

    responses.push(scalar_row(
        ui,
        "Friction",
        &mut next.friction,
        0.01,
        0.0..=1.0,
    ));
    responses.push(scalar_row(
        ui,
        "Restitution",
        &mut next.restitution,
        0.01,
        0.0..=1.0,
    ));
    responses.push(scalar_row(
        ui,
        "Linear damping",
        &mut next.linear_damping,
        0.01,
        0.0..=10.0,
    ));
    responses.push(scalar_row(
        ui,
        "Angular damping",
        &mut next.angular_damping,
        0.01,
        0.0..=10.0,
    ));
    responses.push(scalar_row(
        ui,
        "Gravity factor",
        &mut next.gravity_factor,
        0.01,
        0.0..=10.0,
    ));
    responses.push(ui.checkbox(&mut next.allow_sleeping, "Allow sleeping"));
    responses.push(ui.checkbox(&mut next.continuous, "Continuous collision"));

    if next != body {
        commit_drag(history, world, selection, materials, &responses);
        let _ = world.insert(entity, next);
    }
    settle_drags(history, &responses);
}

fn scalar_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    speed: f64,
    range: std::ops::RangeInclusive<f32>,
) -> egui::Response {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(
            egui::DragValue::new(value)
                .speed(speed)
                .range(range)
                .fixed_decimals(2),
        )
    })
    .inner
}

fn shape_kind(shape: &scene::ColliderShape) -> usize {
    match shape {
        scene::ColliderShape::Box { .. } => 0,
        scene::ColliderShape::Sphere { .. } => 1,
        scene::ColliderShape::Capsule { .. } => 2,
        scene::ColliderShape::Cylinder { .. } => 3,
        scene::ColliderShape::Plane { .. } => 4,
    }
}

fn shape_name(kind: usize) -> &'static str {
    match kind {
        0 => "Box",
        1 => "Sphere",
        2 => "Capsule",
        3 => "Cylinder",
        _ => "Plane",
    }
}

/// Switches the shape variant, keeping dimensions the two shapes share.
fn switch_shape(shape: &mut scene::ColliderShape, kind: usize) {
    let (half_height, radius) = match *shape {
        scene::ColliderShape::Capsule {
            half_height,
            radius,
        }
        | scene::ColliderShape::Cylinder {
            half_height,
            radius,
        } => (half_height, radius),
        scene::ColliderShape::Sphere { radius } => (0.5, radius),
        _ => (0.5, 0.5),
    };
    *shape = match kind {
        0 => scene::ColliderShape::Box {
            half_extent: scene::Vec3::splat(0.5),
        },
        1 => scene::ColliderShape::Sphere { radius },
        2 => scene::ColliderShape::Capsule {
            half_height,
            radius,
        },
        3 => scene::ColliderShape::Cylinder {
            half_height,
            radius,
        },
        _ => scene::ColliderShape::Plane {
            normal: scene::Vec3::Y,
            constant: 0.0,
        },
    };
}

fn layer_name(layer: scene::CollisionLayer) -> &'static str {
    match layer {
        scene::CollisionLayer::World => "World",
        scene::CollisionLayer::Prop => "Prop",
        scene::CollisionLayer::Character => "Character",
    }
}

fn motion_name(motion: scene::MotionType) -> &'static str {
    match motion {
        scene::MotionType::Static => "Static",
        scene::MotionType::Kinematic => "Kinematic",
        scene::MotionType::Dynamic => "Dynamic",
    }
}

fn edit_model(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
    mut mesh: scene::MeshRenderer,
    catalog: &crate::browser::Catalog,
    thumbs: &mut crate::browser::thumbs::Cache,
    actions: &mut Vec<EditorAction>,
) -> scene::MeshRenderer {
    ui.horizontal(|ui| {
        ui.label("Model");
        let mut chosen: Option<scene::Model> = None;
        let text = match mesh.model {
            scene::Model::Primitive(primitive) => primitive_name(primitive).to_string(),
            scene::Model::Mesh(id) => catalog
                .mesh(id)
                .map(|entry| crate::browser::preview::file_label(&entry.path))
                .unwrap_or_else(|| id.canonical()),
        };
        egui::ComboBox::from_id_salt(("model-kind", entity))
            .selected_text(text)
            .show_ui(ui, |ui| {
                for primitive in scene::Primitive::ALL {
                    let selected = mesh.model == scene::Model::Primitive(primitive);
                    if ui
                        .selectable_label(selected, primitive_name(primitive))
                        .clicked()
                    {
                        chosen = Some(scene::Model::Primitive(primitive));
                    }
                }
                ui.separator();
                if catalog.meshes.is_empty() {
                    ui.label("No imported meshes in the project");
                }
                for entry in &catalog.meshes {
                    let Some(id) = entry.id else { continue };
                    let selected = mesh.model == scene::Model::Mesh(id);
                    if ui
                        .selectable_label(
                            selected,
                            crate::browser::preview::file_label(&entry.path),
                        )
                        .clicked()
                    {
                        chosen = Some(scene::Model::Mesh(id));
                        actions.push(EditorAction::AssignMesh {
                            entity,
                            asset: id,
                            path: entry.path.clone(),
                        });
                    }
                }
            });
        if let Some(chosen) = chosen {
            history.record(world, selection, materials, None);
            mesh.model = chosen;
            let _ = world.insert(entity, mesh);
        }
        if let scene::Model::Mesh(id) = mesh.model {
            if let Some(entry) = catalog.mesh(id) {
                if let Some(thumb) = thumbs.thumb(
                    ui.ctx(),
                    &entry.path,
                    crate::browser::AssetKind::Mesh,
                    Some(entry.stamp),
                ) {
                    if let crate::browser::thumbs::Thumb::Ready(texture) = thumb {
                        ui.add(
                            egui::Image::new(texture).fit_to_exact_size(egui::Vec2::splat(48.0)),
                        );
                    }
                }
            }
        }
    });
    mesh
}

fn primitive_name(primitive: scene::Primitive) -> &'static str {
    match primitive {
        scene::Primitive::Cube => "Cube",
        scene::Primitive::Sphere => "Sphere",
        scene::Primitive::Cylinder => "Cylinder",
        scene::Primitive::Capsule => "Capsule",
        scene::Primitive::Plane => "Plane",
        scene::Primitive::Cone => "Cone",
        scene::Primitive::Wedge => "Wedge",
    }
}

/// An in-progress material edit: the document plus whether this frame changed it.
pub(crate) struct MaterialDraft {
    pub document: asset::Material,
    pub changed: bool,
}

impl MaterialDraft {
    pub(crate) fn new(document: asset::Material) -> Self {
        Self {
            document,
            changed: false,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn edit_material(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    entity: scene::Entity,
    mesh: scene::MeshRenderer,
    default_material: scene::AssetId,
    materials: &[MaterialBinding],
    actions: &mut Vec<EditorAction>,
    window: &Window,
    catalog: &crate::browser::Catalog,
    thumbs: &mut crate::browser::thumbs::Cache,
) {
    let binding = materials
        .iter()
        .find(|material| material.id == mesh.material)
        .filter(|binding| binding.error.is_none());
    let id = egui::Id::new(("material", entity));
    let mut chosen: Option<(PathBuf, asset::Material)> = None;
    let mut dropped: Option<(PathBuf, asset::Material)> = None;
    let mut make_unique = false;
    ui.horizontal(|ui| {
        ui.label("Material");
        let label = match binding {
            Some(binding) => crate::browser::preview::file_label(&binding.path),
            None if mesh.material == default_material => "Checker".to_string(),
            None => mesh.material.canonical(),
        };
        egui::ComboBox::from_id_salt(("material-choice", entity))
            .selected_text(label)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(mesh.material == default_material, "Checker")
                    .clicked()
                {
                    history.record(world, selection, materials, None);
                    let _ = world.insert(
                        entity,
                        scene::MeshRenderer {
                            model: mesh.model,
                            material: default_material,
                        },
                    );
                }
                for entry in &catalog.materials {
                    let Some(guid) = entry.id else { continue };
                    let selected = guid == mesh.material;
                    if ui
                        .selectable_label(
                            selected,
                            crate::browser::preview::file_label(&entry.path),
                        )
                        .clicked()
                        && let Ok(document) = asset::load_material(&entry.path)
                    {
                        chosen = Some((entry.path.clone(), document));
                    }
                }
            });
        if ui.button("Open...").clicked()
            && let Some(path) = material_dialog(window).pick_file()
        {
            match asset::load_material(&path) {
                Ok(document) => chosen = Some((path, document)),
                Err(err) => actions.push(EditorAction::Status(err.to_string())),
            }
        }
        if ui.button("New...").clicked()
            && let Some(path) = material_dialog(window).save_file().map(ensure_mat_ron)
        {
            let document = asset::Material::white(asset::new_guid());
            let saved = {
                let _guard = asset::lock_file_ops();
                asset::save_material(&path, &document)
            };
            match saved {
                Ok(()) => chosen = Some((path, document)),
                Err(err) => actions.push(EditorAction::Status(err.to_string())),
            }
        }
        let unique = ui.add_enabled(
            binding.is_some() && mesh.material != default_material,
            egui::Button::new("Make Unique"),
        );
        make_unique = unique.clicked();
        if let Some(payload) = ui
            .interact(
                ui.max_rect(),
                egui::Id::new(("material-drop", entity)),
                egui::Sense::hover(),
            )
            .dnd_release_payload::<crate::browser::AssetDrag>()
        {
            if payload.kind != crate::browser::AssetKind::Material {
                actions.push(EditorAction::Status(
                    "material field: drop a material asset".to_string(),
                ));
            } else if let Ok(document) = asset::load_material(&payload.path) {
                dropped = Some((payload.path.clone(), document));
            } else {
                actions.push(EditorAction::Status(format!(
                    "material: {}",
                    payload.path.display()
                )));
            }
        }
    });
    if let Some((path, document)) = chosen {
        assign_material(
            history, world, selection, materials, entity, mesh, path, document, actions,
        );
        return;
    }
    if let Some((path, document)) = dropped {
        assign_material(
            history, world, selection, materials, entity, mesh, path, document, actions,
        );
        return;
    }
    if make_unique && let Some(binding) = binding {
        let directory = binding.path.parent().unwrap_or_else(|| Path::new("."));
        let stem = binding
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".mat.ron"))
            .unwrap_or("material");
        let path = crate::browser::ops::unique_material_path(directory, stem);
        let mut document = binding.document.clone();
        document.guid = asset::new_guid();
        let saved = {
            let _guard = asset::lock_file_ops();
            asset::save_material(&path, &document)
        };
        match saved {
            Ok(()) => {
                actions.push(EditorAction::Status(format!(
                    "Made {}",
                    crate::browser::preview::file_label(&path)
                )));
                assign_material(
                    history, world, selection, materials, entity, mesh, path, document, actions,
                );
                return;
            }
            Err(err) => actions.push(EditorAction::Status(err.to_string())),
        }
    }
    if let Some(error) = binding.and_then(|binding| binding.error.as_ref()) {
        ui.colored_label(egui::Color32::from_rgb(220, 60, 140), error);
    }
    let Some(binding) = binding else {
        return;
    };
    let mut draft = MaterialDraft::new(binding.document.clone());
    material_body(
        ui,
        id,
        &mut draft,
        &binding.path,
        catalog,
        thumbs,
        actions,
        window,
    );
    if draft.changed {
        history.record(world, selection, materials, Some(Gesture::Drag(id)));
        actions.push(EditorAction::MaterialEdited {
            path: binding.path.clone(),
            document: draft.document.clone(),
            write_disk: false,
        });
    }
    let released = ui.input(|input| input.pointer.any_released());
    if released && draft.changed {
        history.end_drag(id);
        actions.push(EditorAction::MaterialEdited {
            path: binding.path.clone(),
            document: draft.document.clone(),
            write_disk: true,
        });
    }
}

/// The material fields, shared by the Inspector and the browser's preview pane.
///
/// `draft.changed` is set when any field was touched. The caller owns the history step and the
/// disk write, so one drag stays one undo step on both surfaces.
#[allow(clippy::too_many_arguments)]
pub(crate) fn material_body(
    ui: &mut egui::Ui,
    id: egui::Id,
    draft: &mut MaterialDraft,
    path: &Path,
    catalog: &crate::browser::Catalog,
    thumbs: &mut crate::browser::thumbs::Cache,
    actions: &mut Vec<EditorAction>,
    window: &Window,
) {
    let before = draft.document.clone();
    ui.horizontal(|ui| {
        ui.label("Color");
        ui.color_edit_button_rgba_unmultiplied(&mut draft.document.color);
    });
    ui.horizontal(|ui| {
        ui.label("Metallic");
        ui.add(
            egui::DragValue::new(&mut draft.document.metallic)
                .speed(0.01)
                .range(0.0..=1.0),
        );
        ui.label("Roughness");
        ui.add(
            egui::DragValue::new(&mut draft.document.roughness)
                .speed(0.01)
                .range(0.0..=1.0),
        );
    });
    ui.horizontal(|ui| {
        ui.label("Alpha Cutoff");
        ui.add(
            egui::DragValue::new(&mut draft.document.alpha_cutoff)
                .speed(0.01)
                .range(0.0..=1.0),
        );
        let mut sampler = draft.document.sampler;
        egui::ComboBox::from_id_salt(egui::Id::new((id, "sampler")))
            .selected_text(sampler.label())
            .show_ui(ui, |ui| {
                for value in asset::MaterialSampler::ALL {
                    ui.selectable_value(&mut sampler, value, value.label());
                }
            });
        draft.document.sampler = sampler;
    });
    for (label, usage, field) in [
        ("Albedo", asset::TextureUsage::Color, MapField::Albedo),
        ("Normal", asset::TextureUsage::Normal, MapField::Normal),
        ("ORM", asset::TextureUsage::Orm, MapField::Orm),
    ] {
        map_row(
            ui,
            egui::Id::new((id, label)),
            label,
            path,
            draft,
            thumbs,
            catalog,
            actions,
            window,
            usage,
            field,
        );
    }
    if draft.document != before {
        draft.changed = true;
    }
}

#[derive(Clone, Copy)]
enum MapField {
    Albedo,
    Normal,
    Orm,
}

impl MapField {
    fn get(self, document: &asset::Material) -> Option<String> {
        match self {
            Self::Albedo => document.albedo.clone(),
            Self::Normal => document.normal.clone(),
            Self::Orm => document.orm.clone(),
        }
    }

    fn set(self, document: &mut asset::Material, value: Option<String>) {
        match self {
            Self::Albedo => document.albedo = value,
            Self::Normal => document.normal = value,
            Self::Orm => document.orm = value,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn map_row(
    ui: &mut egui::Ui,
    id: egui::Id,
    label: &str,
    material_path: &Path,
    draft: &mut MaterialDraft,
    thumbs: &mut crate::browser::thumbs::Cache,
    catalog: &crate::browser::Catalog,
    actions: &mut Vec<EditorAction>,
    window: &Window,
    usage: asset::TextureUsage,
    field: MapField,
) {
    let directory = material_path.parent().unwrap_or_else(|| Path::new("."));
    let stored = field.get(&draft.document);
    let source = stored
        .as_deref()
        .map(|stored| asset::resolve_stored(stored, directory));
    let stamp = source.as_deref().and_then(|source| catalog.stamp(source));
    ui.push_id(id, |ui| {
        ui.horizontal(|ui| {
            let response = map_thumbnail(ui, thumbs, source.as_deref(), stamp);
            ui.vertical(|ui| {
                ui.label(label);
                ui.label(stored.clone().unwrap_or_else(|| "none".to_string()));
            });
            if ui.button("Open...").clicked()
                && let Some(file) = image_dialog(window, usage).pick_file()
            {
                let prepared = {
                    let _guard = asset::lock_file_ops();
                    asset::prepare_texture(&file, usage)
                };
                match prepared {
                    Ok(_) => {
                        field.set(
                            &mut draft.document,
                            Some(asset::relative_to(&file, directory)),
                        );
                        draft.changed = true;
                    }
                    Err(err) => actions.push(EditorAction::Status(err.to_string())),
                }
            }
            if stored.is_some() && ui.button("Clear").clicked() {
                field.set(&mut draft.document, None);
                draft.changed = true;
            }
            if let Some(payload) = response.dnd_release_payload::<crate::browser::AssetDrag>() {
                if payload.kind.texture_usage().is_none() {
                    actions.push(EditorAction::Status(
                        "map row: drop a texture or HDRI asset".to_string(),
                    ));
                } else {
                    let prepared = {
                        let _guard = asset::lock_file_ops();
                        asset::prepare_texture(&payload.path, usage)
                    };
                    match prepared {
                        Ok(_) => {
                            field.set(
                                &mut draft.document,
                                Some(asset::relative_to(&payload.path, directory)),
                            );
                            draft.changed = true;
                        }
                        Err(err) => actions.push(EditorAction::Status(err.to_string())),
                    }
                }
            }
        });
    });
}

/// A 48-point map thumbnail, or an empty slot when the map is clear.
fn map_thumbnail(
    ui: &mut egui::Ui,
    thumbs: &mut crate::browser::thumbs::Cache,
    source: Option<&Path>,
    stamp: Option<crate::browser::FileStamp>,
) -> egui::Response {
    let size = egui::Vec2::splat(48.0);
    let Some(source) = source else {
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, 2.0, egui::Color32::from_gray(28));
        return response;
    };
    match thumbs.thumb(ui.ctx(), source, crate::browser::AssetKind::Texture, stamp) {
        Some(crate::browser::thumbs::Thumb::Ready(texture)) => ui
            .add(egui::Image::new(texture).fit_to_exact_size(size))
            .on_hover_text(source.to_string_lossy().to_string()),
        _ => {
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, 2.0, egui::Color32::from_gray(34));
            response
        }
    }
}

fn image_dialog(window: &Window, usage: asset::TextureUsage) -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new().set_parent(window);
    if usage == asset::TextureUsage::Hdri {
        dialog.add_filter("HDRI", &["hdr", "exr"])
    } else {
        dialog.add_filter("Image", &["png", "jpg", "jpeg", "tga"])
    }
}

fn hdri_dialog(window: &Window) -> rfd::FileDialog {
    rfd::FileDialog::new()
        .set_parent(window)
        .add_filter("HDRI", &["hdr", "exr"])
}

fn assign_material(
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
    mesh: scene::MeshRenderer,
    path: PathBuf,
    document: asset::Material,
    actions: &mut Vec<EditorAction>,
) {
    let Some(id) = scene::AssetId::parse(&document.guid) else {
        actions.push(EditorAction::Status(format!(
            "asset guid: {}",
            document.guid
        )));
        return;
    };
    history.record(world, selection, materials, None);
    let _ = world.insert(
        entity,
        scene::MeshRenderer {
            model: mesh.model,
            material: id,
        },
    );
    actions.push(EditorAction::AssignMaterial {
        entity,
        path: asset::absolute_path(&path),
    });
}

fn material_dialog(window: &Window) -> rfd::FileDialog {
    rfd::FileDialog::new()
        .set_parent(window)
        .add_filter("Material", &["ron"])
}

fn ensure_mat_ron(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if text.ends_with(".mat.ron") {
        path
    } else if let Some(stem) = text.strip_suffix(".ron") {
        PathBuf::from(format!("{stem}.mat.ron"))
    } else {
        PathBuf::from(format!("{text}.mat.ron"))
    }
}

fn edit_camera(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
    actions: &mut Vec<EditorAction>,
    game_camera: Option<scene::Entity>,
) {
    let Some(camera) = world.get::<scene::Camera>(entity).ok().flatten().copied() else {
        return;
    };
    let mut fov = camera.fov_y.to_degrees();
    let mut near = camera.near;
    let mut far = camera.far;
    let fov_drag = ui
        .horizontal(|ui| {
            ui.label("Fov");
            ui.add(
                egui::DragValue::new(&mut fov)
                    .range(1.0..=179.0)
                    .suffix("°"),
            )
        })
        .inner;
    let near_drag = ui
        .horizontal(|ui| {
            ui.label("Near");
            ui.add(
                egui::DragValue::new(&mut near)
                    .range(0.01..=1.0e6 - 1.0e-3)
                    .speed(0.01),
            )
        })
        .inner;
    let far_drag = ui
        .horizontal(|ui| {
            ui.label("Far");
            ui.add(
                egui::DragValue::new(&mut far)
                    .speed(0.1)
                    .range(near + 1.0e-3..=1.0e6),
            )
        })
        .inner;
    let next = scene::Camera {
        fov_y: fov.to_radians(),
        near,
        far,
    };
    if next != camera {
        commit_drag(
            history,
            world,
            selection,
            materials,
            &[fov_drag.clone(), near_drag.clone(), far_drag.clone()],
        );
        let _ = world.insert(entity, next);
    }
    settle_drags(history, &[fov_drag, near_drag, far_drag]);

    let is_game_camera = game_camera == Some(entity);
    if ui.selectable_label(is_game_camera, "Game Camera").clicked() {
        actions.push(EditorAction::SetGameCamera(
            (!is_game_camera).then_some(entity),
        ));
    }
}

fn edit_light(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
) {
    let Some(light) = world.get::<scene::Light>(entity).ok().flatten().copied() else {
        return;
    };
    let (mut kind, color, mut intensity, mut range, mut inner_deg, mut outer_deg) = match light {
        scene::Light::Directional { color, intensity } => (0, color, intensity, 8.0, 20.0, 35.0),
        scene::Light::Point {
            color,
            intensity,
            range,
        } => (1, color, intensity, range, 20.0, 35.0),
        scene::Light::Spot {
            color,
            intensity,
            range,
            inner_cone_cos,
            outer_cone_cos,
        } => (
            2,
            color,
            intensity,
            range,
            inner_cone_cos.clamp(-1.0, 1.0).acos().to_degrees(),
            outer_cone_cos.clamp(-1.0, 1.0).acos().to_degrees(),
        ),
    };
    let kind_response = ui.horizontal(|ui| {
        ui.label("Type");
        egui::ComboBox::from_id_salt("light-kind")
            .selected_text(match kind {
                1 => "Point",
                2 => "Spot",
                _ => "Directional",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut kind, 0, "Directional");
                ui.selectable_value(&mut kind, 1, "Point");
                ui.selectable_value(&mut kind, 2, "Spot");
            })
            .response
    });
    if kind == 0 || kind == 2 {
        ui.label("Direction is local -Z");
    }
    let mut rgb = [color.x, color.y, color.z];
    let color_drag = ui.color_edit_button_rgb(&mut rgb);
    let intensity_drag = ui
        .horizontal(|ui| {
            ui.label("Intensity");
            ui.add(
                egui::DragValue::new(&mut intensity)
                    .range(0.0..=1.0e6)
                    .speed(0.05),
            )
        })
        .inner;
    let range_drag = if kind == 0 {
        None
    } else {
        Some(
            ui.horizontal(|ui| {
                ui.label("Range");
                ui.add(
                    egui::DragValue::new(&mut range)
                        .range(0.05..=1.0e5)
                        .speed(0.1),
                )
            })
            .inner,
        )
    };
    let cone_drags = if kind == 2 {
        let inner = ui
            .horizontal(|ui| {
                ui.label("Inner");
                ui.add(
                    egui::DragValue::new(&mut inner_deg)
                        .range(0.0..=89.0)
                        .suffix("°")
                        .speed(0.2),
                )
            })
            .inner;
        let outer = ui
            .horizontal(|ui| {
                ui.label("Outer");
                ui.add(
                    egui::DragValue::new(&mut outer_deg)
                        .range(0.0..=89.0)
                        .suffix("°")
                        .speed(0.2),
                )
            })
            .inner;
        Some((inner, outer))
    } else {
        None
    };
    let next_color = scene::Vec3::new(rgb[0], rgb[1], rgb[2]);
    let next = match kind {
        1 => scene::Light::Point {
            color: next_color,
            intensity,
            range,
        },
        2 => {
            let outer = outer_deg.max(inner_deg);
            scene::Light::Spot {
                color: next_color,
                intensity,
                range,
                inner_cone_cos: inner_deg.to_radians().cos(),
                outer_cone_cos: outer.to_radians().cos(),
            }
        }
        _ => scene::Light::Directional {
            color: next_color,
            intensity,
        },
    };
    if next != light {
        let mut drags = vec![color_drag.clone(), intensity_drag.clone()];
        if let Some(range_drag) = range_drag.clone() {
            drags.push(range_drag);
        }
        if let Some((inner, outer)) = cone_drags.clone() {
            drags.push(inner);
            drags.push(outer);
        }
        drags.push(kind_response.inner.clone());
        commit_drag(history, world, selection, materials, &drags);
        let _ = world.insert(entity, next);
    }
    let mut settled = vec![color_drag, intensity_drag, kind_response.inner];
    if let Some(range_drag) = range_drag {
        settled.push(range_drag);
    }
    if let Some((inner, outer)) = cone_drags {
        settled.push(inner);
        settled.push(outer);
    }
    settle_drags(history, &settled);
}

fn edit_environment(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
    actions: &mut Vec<EditorAction>,
    window: &Window,
) {
    let Some(environment) = world
        .get::<scene::Environment>(entity)
        .ok()
        .flatten()
        .copied()
    else {
        return;
    };
    let mut sky = environment.sky.to_array();
    let mut ground = environment.ground.to_array();
    let mut intensity = environment.ambient_intensity;
    let mut skybox = environment.skybox;
    let mut skybox_intensity = environment.skybox_intensity;
    let mut rotation = environment.skybox_rotation.to_degrees();
    ui.label("Sky");
    let sky_drag = ui.color_edit_button_rgb(&mut sky);
    ui.label("Ground");
    let ground_drag = ui.color_edit_button_rgb(&mut ground);
    let intensity_drag = ui
        .horizontal(|ui| {
            ui.label("Intensity");
            ui.add(
                egui::DragValue::new(&mut intensity)
                    .range(0.0..=1.0e6)
                    .speed(0.01),
            )
        })
        .inner;
    let mut skybox_picked = false;
    ui.horizontal(|ui| {
        ui.label("Skybox");
        ui.label(
            skybox
                .map(|id| id.canonical())
                .unwrap_or_else(|| "none".to_string()),
        );
        if ui.button("Open...").clicked()
            && let Some(file) = hdri_dialog(window).pick_file()
        {
            let prepared = {
                let _guard = asset::lock_file_ops();
                asset::prepare_hdri(&file)
            };
            match prepared {
                Ok(cooked) => {
                    history.record(world, selection, materials, None);
                    skybox = Some(cooked.id);
                    skybox_picked = true;
                    actions.push(EditorAction::AssignSkybox {
                        id: cooked.id,
                        path: file,
                    });
                }
                Err(err) => actions.push(EditorAction::Status(err.to_string())),
            }
        }
        if skybox.is_some() && ui.button("Clear").clicked() {
            history.record(world, selection, materials, None);
            skybox = None;
            skybox_picked = true;
        }
    });
    let skybox_intensity_drag = ui
        .horizontal(|ui| {
            ui.label("Skybox intensity");
            ui.add(
                egui::DragValue::new(&mut skybox_intensity)
                    .range(0.0..=1.0e6)
                    .speed(0.01),
            )
        })
        .inner;
    let rotation_drag = ui
        .horizontal(|ui| {
            ui.label("Skybox rotation");
            ui.add(egui::DragValue::new(&mut rotation).speed(1.0).suffix("°"))
        })
        .inner;
    let next = scene::Environment {
        sky: scene::Vec3::from_array(sky),
        ground: scene::Vec3::from_array(ground),
        ambient_intensity: intensity,
        skybox,
        skybox_intensity,
        skybox_rotation: rotation.to_radians(),
    };
    if next != environment {
        let scalars = scene::Environment {
            skybox: environment.skybox,
            ..next
        };
        if scalars != environment && !skybox_picked {
            commit_drag(
                history,
                world,
                selection,
                materials,
                &[
                    sky_drag.clone(),
                    ground_drag.clone(),
                    intensity_drag.clone(),
                    skybox_intensity_drag.clone(),
                    rotation_drag.clone(),
                ],
            );
        }
        let _ = world.insert(entity, next);
    }
    settle_drags(
        history,
        &[
            sky_drag,
            ground_drag,
            intensity_drag,
            skybox_intensity_drag,
            rotation_drag,
        ],
    );
}

fn add_component(
    world: &mut scene::Scene,
    entity: scene::Entity,
    id: scene::ComponentId,
    default_material: scene::AssetId,
) {
    match id {
        scene::ComponentId::Name => {
            let _ = world.insert(entity, scene::Name::new("Entity"));
        }
        scene::ComponentId::Mesh => {
            let _ = world.insert(
                entity,
                scene::MeshRenderer {
                    model: scene::Model::Primitive(scene::Primitive::Cube),
                    material: default_material,
                },
            );
        }
        scene::ComponentId::Camera => {
            let _ = world.insert(
                entity,
                scene::Camera {
                    fov_y: 60.0_f32.to_radians(),
                    near: 0.1,
                    far: 100.0,
                },
            );
        }
        scene::ComponentId::Light => {
            let _ = world.insert(
                entity,
                scene::Light::Directional {
                    color: scene::Vec3::ONE,
                    intensity: std::f32::consts::PI,
                },
            );
        }
        scene::ComponentId::Environment => {
            let _ = world.insert(
                entity,
                scene::Environment {
                    sky: scene::Vec3::new(0.12, 0.15, 0.22),
                    ground: scene::Vec3::new(0.08, 0.06, 0.04),
                    ambient_intensity: 1.0,
                    skybox: None,
                    skybox_intensity: 1.0,
                    skybox_rotation: 0.0,
                },
            );
        }
        scene::ComponentId::Collider => {
            let _ = world.insert(entity, scene::Collider::default());
        }
        scene::ComponentId::RigidBody => {
            let _ = world.insert(entity, scene::RigidBody::default());
        }
        scene::ComponentId::Character => {
            let _ = world.insert(entity, scene::Character::default());
        }
        scene::ComponentId::Script => {
            let _ = world.insert(
                entity,
                scene::Script {
                    module: String::new(),
                },
            );
        }
        // A project component the registry can create gains its default; one it cannot is
        // silently skipped, the same rule the Lua `set_component` follows.
        _ => {
            let _ = world.insert_default(entity, id);
        }
    }
}

fn remove_component(world: &mut scene::Scene, entity: scene::Entity, id: scene::ComponentId) {
    match id {
        scene::ComponentId::Name => {
            let _ = world.remove::<scene::Name>(entity);
        }
        scene::ComponentId::Mesh => {
            let _ = world.remove::<scene::MeshRenderer>(entity);
        }
        scene::ComponentId::Camera => {
            let _ = world.remove::<scene::Camera>(entity);
        }
        scene::ComponentId::Light => {
            let _ = world.remove::<scene::Light>(entity);
        }
        scene::ComponentId::Environment => {
            let _ = world.remove::<scene::Environment>(entity);
        }
        scene::ComponentId::Collider => {
            let _ = world.remove::<scene::Collider>(entity);
        }
        scene::ComponentId::RigidBody => {
            let _ = world.remove::<scene::RigidBody>(entity);
        }
        scene::ComponentId::Character => {
            let _ = world.remove::<scene::Character>(entity);
        }
        scene::ComponentId::Script => {
            let _ = world.remove::<scene::Script>(entity);
        }
        _ => {
            let _ = world.remove_id(entity, id);
        }
    }
}

fn component_label(id: scene::ComponentId) -> &'static str {
    match id {
        scene::ComponentId::Name => "Name",
        scene::ComponentId::Mesh => "Mesh",
        scene::ComponentId::Camera => "Camera",
        scene::ComponentId::Light => "Light",
        scene::ComponentId::Environment => "Environment",
        scene::ComponentId::Collider => "Collider",
        scene::ComponentId::RigidBody => "Rigid Body",
        scene::ComponentId::Character => "Character",
        scene::ComponentId::Script => "Script",
        scene::ComponentId::AudioSource => "Audio Source",
        scene::ComponentId::AudioListener => "Audio Listener",
        other => scene::with_registry(|registry| {
            registry
                .key_of(other)
                .map(|key| key.as_str())
                .unwrap_or("unknown")
        }),
    }
}

fn drag_vec3(ui: &mut egui::Ui, label: &str, value: &mut scene::Vec3) -> [egui::Response; 3] {
    ui.horizontal(|ui| {
        ui.label(label);
        let x = ui.add(
            egui::DragValue::new(&mut value.x)
                .speed(0.05)
                .fixed_decimals(2),
        );
        let y = ui.add(
            egui::DragValue::new(&mut value.y)
                .speed(0.05)
                .fixed_decimals(2),
        );
        let z = ui.add(
            egui::DragValue::new(&mut value.z)
                .speed(0.05)
                .fixed_decimals(2),
        );
        [x, y, z]
    })
    .inner
}

fn drag_euler(ui: &mut egui::Ui, degrees: &mut [f32; 3]) -> [egui::Response; 3] {
    ui.horizontal(|ui| {
        ui.label("Rotation");
        let x = ui.add(
            egui::DragValue::new(&mut degrees[0])
                .speed(1.0)
                .suffix("°")
                .fixed_decimals(1),
        );
        let y = ui.add(
            egui::DragValue::new(&mut degrees[1])
                .speed(1.0)
                .suffix("°")
                .fixed_decimals(1),
        );
        let z = ui.add(
            egui::DragValue::new(&mut degrees[2])
                .speed(1.0)
                .suffix("°")
                .fixed_decimals(1),
        );
        [x, y, z]
    })
    .inner
}

/// Euler degrees as `[x, y, z]` for intrinsic YXZ (pitch, yaw, roll).
fn euler_degrees(rotation: scene::Quat) -> [f32; 3] {
    let (yaw, pitch, roll) = rotation.to_euler(glam::EulerRot::YXZ);
    [pitch.to_degrees(), yaw.to_degrees(), roll.to_degrees()]
}

fn quat_from_euler_degrees(degrees: [f32; 3]) -> scene::Quat {
    scene::Quat::from_euler(
        glam::EulerRot::YXZ,
        degrees[1].to_radians(),
        degrees[0].to_radians(),
        degrees[2].to_radians(),
    )
}

fn quat_matches(a: scene::Quat, b: scene::Quat) -> bool {
    a.abs_diff_eq(b, 1e-4) || a.abs_diff_eq(-b, 1e-4)
}

fn commit_drag(
    history: &mut History,
    world: &scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    responses: &[egui::Response],
) {
    let id = responses
        .iter()
        .find(|response| response.changed())
        .map(|response| response.id)
        .unwrap_or_else(|| responses[0].id);
    history.record(world, selection, materials, Some(Gesture::Drag(id)));
}

fn settle_drags(history: &mut History, responses: &[egui::Response]) {
    for response in responses {
        if response.drag_stopped() {
            history.end_drag(response.id);
        } else if response.dragged() {
            history.keep(response.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn studio_layout_without_console() -> DockState<Tab> {
        let mut dock = DockState::new(vec![Tab::Viewport]);
        let surface = dock.main_surface_mut();
        surface.split_left(NodeIndex::root(), 0.2, vec![Tab::Hierarchy]);
        surface.split_right(NodeIndex::root(), 0.8, vec![Tab::Inspector]);
        surface.split_below(NodeIndex::root(), 0.8, vec![Tab::Stats]);
        dock
    }

    #[test]
    fn ensure_assets_adds_the_tab_once_below_hierarchy() {
        let mut dock = studio_layout_without_console();
        ensure_assets(&mut dock);
        ensure_assets(&mut dock);

        let surface = dock.main_surface();
        let (hierarchy, _) = surface
            .find_tab(&Tab::Hierarchy)
            .expect("hierarchy survives");
        let (assets, _) = surface.find_tab(&Tab::Assets).expect("assets is added");
        assert_ne!(hierarchy, assets, "Assets gets its own leaf");
        let leaf = surface.leaf(assets).unwrap();
        assert_eq!(leaf.tabs(), [Tab::Assets]);
        // A node count is what proves the third call did nothing.
        let before = dock.iter_all_nodes().count();
        ensure_assets(&mut dock);
        assert_eq!(dock.iter_all_nodes().count(), before);
    }

    #[test]
    fn a_default_layout_already_has_assets() {
        let dock = dock_state();
        assert!(dock.find_tab(&Tab::Assets).is_some());
    }

    #[test]
    fn ensure_console_adds_the_tab_once_next_to_stats() {
        let mut dock = studio_layout_without_console();
        ensure_console(&mut dock);
        ensure_console(&mut dock);

        let surface = dock.main_surface();
        let (stats, _) = surface.find_tab(&Tab::Stats).expect("stats survives");
        let (console, _) = surface.find_tab(&Tab::Console).expect("console is added");
        assert_eq!(stats, console);
        let leaf = surface.leaf(stats).unwrap();
        assert_eq!(leaf.tabs(), [Tab::Stats, Tab::Console]);
        assert_eq!(
            leaf.active,
            egui_dock::TabIndex(0),
            "Stats stays the visible tab"
        );
    }

    #[derive(Clone, Debug, Default, PartialEq, scene::Component)]
    #[component(name = "editor_test_health", crate = scene, default = true)]
    struct InspectorHealth {
        current: f32,
        max: f32,
    }

    #[test]
    fn a_project_component_gains_a_removal_and_add_button() {
        scene::with_registry_mut(|registry| {
            registry.register::<InspectorHealth>().unwrap();
        });
        let mut world = scene::Scene::new();
        let entity = world.spawn();
        let id = <InspectorHealth as scene::Component>::id();
        // `add_component`'s generic arm gives the component its default.
        add_component(&mut world, entity, id, scene::DEFAULT_MATERIAL);
        assert_eq!(
            world.get::<InspectorHealth>(entity).unwrap(),
            Some(&InspectorHealth::default())
        );
        // `remove_component` falls through to the masked removal for a project component.
        remove_component(&mut world, entity, id);
        assert!(world.get::<InspectorHealth>(entity).unwrap().is_none());
        remove_component(&mut world, entity, scene::ComponentId::Collider);
    }

    #[test]
    fn a_project_component_duplicates_with_its_values() {
        scene::with_registry_mut(|registry| {
            registry.register::<InspectorHealth>().unwrap();
        });
        let mut world = scene::Scene::new();
        let source = world.spawn();
        world
            .insert(
                source,
                InspectorHealth {
                    current: 4.0,
                    max: 9.0,
                },
            )
            .unwrap();
        let copy = duplicate(&mut world, source).expect("duplicate");
        assert_eq!(
            world.get::<InspectorHealth>(copy).unwrap(),
            Some(&InspectorHealth {
                current: 4.0,
                max: 9.0
            })
        );
    }

    #[test]
    fn console_panel_renders_the_history() {
        let mut lines: Vec<String> = vec!["first".to_string(), "second".to_string()];
        egui::__run_test_ui(|ui| console_panel(ui, &mut lines));
        assert_eq!(lines.len(), 2, "rendering does not drain the history");
    }

    #[test]
    fn dropping_a_script_sets_the_module_relative_to_the_scripts_root() {
        let root = std::env::temp_dir().join(format!("engine-script-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let scripts = root.join("scripts");
        std::fs::create_dir_all(scripts.join("sub")).unwrap();
        let path = scripts.join("sub").join("door.luau");
        std::fs::write(&path, b"return {}").unwrap();
        let roots = crate::browser::Roots {
            project: root.clone(),
            assets: root.join("assets"),
            scripts,
        };
        let mut world = scene::Scene::new();
        let entity = world.spawn();
        let mut history = History::default();
        let selection = Selection::default();
        let materials = Vec::new();
        let mut actions = Vec::new();
        let asset = crate::browser::AssetDrag {
            path: path.clone(),
            kind: crate::browser::AssetKind::Script,
            paths: vec![path.clone(), roots.assets.join("other.luau")],
        };
        drop_asset(
            &mut world,
            &mut history,
            &selection,
            &materials,
            Some(&roots),
            entity,
            &asset,
            &mut actions,
        );
        assert!(actions.is_empty());
        let script = world
            .get::<scene::Script>(entity)
            .unwrap()
            .expect("the drop adds a Script component");
        assert_eq!(script.module, "sub/door.luau");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dropping_audio_adds_or_replaces_audio_source_clip() {
        let root = std::env::temp_dir().join(format!("engine-audio-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets")).unwrap();
        let path = root.join("assets/hit.wav");
        std::fs::write(&path, b"wav").unwrap();
        let guid = "55555555-5555-4555-8555-555555555555";
        asset::write_audio_import_settings(
            &path,
            &asset::AudioImportSettings {
                guid: guid.to_string(),
                normalize: false,
                loop_start: None,
                loop_end: None,
            },
        )
        .unwrap();
        let roots = crate::browser::Roots {
            project: root.clone(),
            assets: root.join("assets"),
            scripts: root.join("scripts"),
        };
        let mut world = scene::Scene::new();
        let entity = world.spawn();
        let mut history = History::default();
        let selection = Selection::default();
        let materials = Vec::new();
        let mut actions = Vec::new();
        let asset = crate::browser::AssetDrag {
            path: path.clone(),
            kind: crate::browser::AssetKind::Audio,
            paths: vec![path.clone()],
        };
        drop_asset(
            &mut world,
            &mut history,
            &selection,
            &materials,
            Some(&roots),
            entity,
            &asset,
            &mut actions,
        );
        let expected = scene::AssetId::parse(guid).unwrap();
        let source = world
            .get::<scene::AudioSource>(entity)
            .unwrap()
            .expect("the drop adds AudioSource");
        assert_eq!(source.clip, Some(expected));
        assert!(actions.iter().any(|action| matches!(
            action,
            EditorAction::AssignAudio { id, .. } if *id == expected
        )));

        let _ = world.insert(
            entity,
            scene::AudioSource {
                clip: None,
                looping: true,
                volume: 0.25,
                ..scene::AudioSource::default()
            },
        );
        drop_asset(
            &mut world,
            &mut history,
            &selection,
            &materials,
            Some(&roots),
            entity,
            &asset,
            &mut actions,
        );
        let source = world.get::<scene::AudioSource>(entity).unwrap().unwrap();
        assert_eq!(source.clip, Some(expected));
        assert!(source.looping);
        assert_eq!(source.volume, 0.25);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dropping_audio_without_sidecar_creates_import_settings() {
        let root = std::env::temp_dir().join(format!("engine-audio-raw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets")).unwrap();
        let path = root.join("assets/music.ogg");
        std::fs::write(&path, b"ogg").unwrap();
        assert!(!asset::audio_import_path(&path).exists());
        let roots = crate::browser::Roots {
            project: root.clone(),
            assets: root.join("assets"),
            scripts: root.join("scripts"),
        };
        let mut world = scene::Scene::new();
        let entity = world.spawn();
        let mut history = History::default();
        let selection = Selection::default();
        let materials = Vec::new();
        let mut actions = Vec::new();
        let asset = crate::browser::AssetDrag {
            path: path.clone(),
            kind: crate::browser::AssetKind::Audio,
            paths: vec![path.clone()],
        };
        drop_asset(
            &mut world,
            &mut history,
            &selection,
            &materials,
            Some(&roots),
            entity,
            &asset,
            &mut actions,
        );
        let settings = asset::read_audio_import_settings(&path)
            .unwrap()
            .expect("the drop writes the import sidecar");
        let expected = scene::AssetId::parse(&settings.guid).expect("fresh valid guid");
        let source = world
            .get::<scene::AudioSource>(entity)
            .unwrap()
            .expect("the drop adds AudioSource");
        assert_eq!(source.clip, Some(expected));
        assert!(actions.iter().any(|action| matches!(
            action,
            EditorAction::AssignAudio { id, .. } if *id == expected
        )));

        let mut overwritten_actions = Vec::new();
        drop_asset(
            &mut world,
            &mut history,
            &selection,
            &materials,
            Some(&roots),
            entity,
            &asset,
            &mut overwritten_actions,
        );
        let settings_again = asset::read_audio_import_settings(&path).unwrap().unwrap();
        assert_eq!(settings_again.guid, settings.guid);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_script_outside_the_scripts_root_is_rejected() {
        let root =
            std::env::temp_dir().join(format!("engine-script-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets")).unwrap();
        let path = root.join("assets").join("stray.luau");
        std::fs::write(&path, b"return {}").unwrap();
        let roots = crate::browser::Roots {
            project: root.clone(),
            assets: root.join("assets"),
            scripts: root.join("scripts"),
        };
        let mut world = scene::Scene::new();
        let entity = world.spawn();
        let mut history = History::default();
        let selection = Selection::default();
        let materials = Vec::new();
        let mut actions = Vec::new();
        let asset = crate::browser::AssetDrag {
            path: path.clone(),
            kind: crate::browser::AssetKind::Script,
            paths: vec![path],
        };
        drop_asset(
            &mut world,
            &mut history,
            &selection,
            &materials,
            Some(&roots),
            entity,
            &asset,
            &mut actions,
        );
        assert!(world.get::<scene::Script>(entity).unwrap().is_none());
        assert!(actions.iter().any(|action| matches!(
            action,
            EditorAction::Status(message) if message.contains("outside the scripts folder")
        )));
        let _ = std::fs::remove_dir_all(&root);
    }
}

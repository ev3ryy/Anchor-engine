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
}

#[derive(Clone, Copy)]
enum HierarchyAction {
    CreateRoot,
    CreateChild(scene::Entity),
    Delete,
    Duplicate,
}

pub(crate) fn dock_state() -> DockState<Tab> {
    let mut dock = DockState::new(vec![Tab::Viewport]);
    let surface = dock.main_surface_mut();
    surface.split_left(NodeIndex::root(), 0.21796943, vec![Tab::Hierarchy]);
    surface.split_right(NodeIndex::root(), 0.8270833, vec![Tab::Inspector]);
    surface.split_below(NodeIndex::root(), 0.7944734, vec![Tab::Stats, Tab::Console]);
    surface.set_focused_node(NodeIndex(8));
    dock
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
                    action,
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
                crate::collider_wire::paint_lines(
                    &painter,
                    rect,
                    self.camera,
                    self.debug_lines,
                );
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
            }
            Tab::Inspector => {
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
        // Hierarchy scrolls itself so only the visible rows become widgets.
        if matches!(tab, Tab::Viewport | Tab::Hierarchy) {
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
    if selection.is_empty() || ui.ctx().text_edit_focused() {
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
    action: Option<HierarchyAction>,
) {
    let Some(action) = action else {
        return;
    };
    history.record(world, selection, materials, None);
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
    }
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
                let Some(body) = world.get::<scene::RigidBody>(from).ok().flatten().copied()
                else {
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

fn inspector(
    ui: &mut egui::Ui,
    world: &mut scene::Scene,
    selection: &Selection,
    history: &mut History,
    default_material: scene::AssetId,
    materials: &[MaterialBinding],
    actions: &mut Vec<EditorAction>,
    window: &Window,
    game_camera: Option<scene::Entity>,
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
        );
    }
    ui.separator();
    let mask = world
        .components(entity)
        .unwrap_or(scene::ComponentMask::EMPTY);
    let missing: Vec<scene::ComponentId> =
        scene::Scene::registered_ids()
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
            let mesh = edit_model(ui, history, world, selection, materials, entity, mesh);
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
        scene::ComponentId::Script => {
            edit_script(ui, history, world, selection, materials, entity)
        }
        other => edit_schema_component(ui, history, world, selection, materials, entity, other),
    }
}

/// A component without a hand-written editor: every field from its schema, written through the
/// dynamic path. The same widgets serve a project component and any engine type that has no
/// custom `edit_*` yet.
fn edit_schema_component(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
    id: scene::ComponentId,
) {
    let Some(schema) = scene::Scene::schema(id) else {
        ui.label("unknown component");
        return;
    };
    for field in schema.fields {
        let Some(value) = world.get_field(entity, id, field) else {
            continue;
        };
        let Some(edited) = edit_field_value(ui, field, &value) else {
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

/// One field widget. `None` when the value did not change or this widget set cannot edit it.
fn edit_field_value(
    ui: &mut egui::Ui,
    field: &'static scene::FieldSchema,
    value: &scene::FieldValue,
) -> Option<scene::FieldValue> {
    use scene::FieldKind;
    // An optional field is an `Option` shape the plain widgets below cannot express; the typed
    // `edit_*` functions own their option handling.
    if field.optional {
        ui.label(field.label());
        return None;
    }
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
    ui.add(
        egui::DragValue::new(value)
            .speed(0.01)
            .fixed_decimals(2),
    );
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
    entity: scene::Entity,
) {
    let Some(script) = world.get::<scene::Script>(entity).ok().flatten() else {
        return;
    };
    let stored = script.module.clone();
    let mut text = stored.clone();
    ui.label("Module (.luau, relative to the scene)");
    let response = ui.text_edit_singleline(&mut text);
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
    let Some(character) = world.get::<scene::Character>(entity).ok().flatten().copied() else {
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
            responses.push(scalar_row(ui, "Half height", half_height, 0.01, 0.01..=100.0));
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
    let Some(body) = world.get::<scene::RigidBody>(entity).ok().flatten().copied() else {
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

    responses.push(scalar_row(ui, "Friction", &mut next.friction, 0.01, 0.0..=1.0));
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
) -> scene::MeshRenderer {
    match mesh.model {
        scene::Model::Mesh(id) => {
            ui.label(id.canonical());
        }
        scene::Model::Primitive(current) => {
            let mut selected = current;
            egui::ComboBox::from_id_salt(("mesh-model", entity))
                .selected_text(primitive_name(selected))
                .show_ui(ui, |ui| {
                    for primitive in scene::Primitive::ALL {
                        ui.selectable_value(&mut selected, primitive, primitive_name(primitive));
                    }
                });
            if selected != current {
                history.record(world, selection, materials, None);
                mesh.model = scene::Model::Primitive(selected);
                let _ = world.insert(entity, mesh);
            }
        }
    }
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
) {
    let binding = materials
        .iter()
        .find(|material| material.id == mesh.material);
    ui.horizontal(|ui| {
        if mesh.material == default_material {
            ui.label("Checker");
        } else if let Some(binding) = binding {
            ui.label(binding.path.display().to_string());
        } else {
            ui.label(mesh.material.canonical());
        }
        if ui.button("Open...").clicked()
            && let Some(path) = material_dialog(window).pick_file()
        {
            match asset::load_material(&path) {
                Ok(document) => assign_material(
                    history, world, selection, materials, entity, mesh, path, document, actions,
                ),
                Err(err) => actions.push(EditorAction::Status(err.to_string())),
            }
        }
        if ui.button("New...").clicked()
            && let Some(path) = material_dialog(window).save_file().map(ensure_mat_ron)
        {
            let document = asset::Material::white(asset::new_guid());
            match asset::save_material(&path, &document) {
                Ok(()) => assign_material(
                    history, world, selection, materials, entity, mesh, path, document, actions,
                ),
                Err(err) => actions.push(EditorAction::Status(err.to_string())),
            }
        }
    });
    if let Some(error) = binding.and_then(|binding| binding.error.as_ref()) {
        ui.colored_label(egui::Color32::from_rgb(220, 60, 140), error);
    }
    let Some(binding) = binding.filter(|binding| binding.error.is_none()) else {
        return;
    };

    let mut color = binding.document.color;
    let response = ui.color_edit_button_rgba_unmultiplied(&mut color);
    let changed = color != binding.document.color;
    let drag = egui::Id::new(("mat-color", entity));
    let was_dirty = ui.data(|data| data.get_temp::<bool>(drag).unwrap_or(false));
    if changed {
        history.record(world, selection, materials, Some(Gesture::Drag(drag)));
        ui.data_mut(|data| data.insert_temp(drag, true));
        let mut document = binding.document.clone();
        document.color = color;
        actions.push(EditorAction::MaterialEdited {
            path: binding.path.clone(),
            document,
            write_disk: false,
        });
    }
    let dirty = was_dirty || changed;
    let pointer_down = ui.input(|input| input.pointer.any_down());
    let released = ui.input(|input| input.pointer.any_released());
    if dirty && (response.dragged() || changed || pointer_down) {
        history.keep(drag);
    }
    if dirty && (released || (response.lost_focus() && !pointer_down)) {
        history.end_drag(drag);
        ui.data_mut(|data| data.remove::<bool>(drag));
        let mut document = binding.document.clone();
        document.color = color;
        actions.push(EditorAction::MaterialEdited {
            path: binding.path.clone(),
            document,
            write_disk: true,
        });
    }

    ui.horizontal(|ui| {
        ui.label("Albedo");
        ui.label(binding.document.albedo.as_deref().unwrap_or("white"));
        if ui.button("Open...").clicked()
            && let Some(file) = rfd::FileDialog::new()
                .set_parent(window)
                .add_filter("Image", &["png", "jpg", "jpeg", "tga"])
                .pick_file()
        {
            match asset::prepare_color_texture(&file) {
                Ok(_) => {
                    let directory = binding.path.parent().unwrap_or_else(|| Path::new("."));
                    let mut document = binding.document.clone();
                    document.albedo = Some(asset::relative_to(&file, directory));
                    history.record(world, selection, materials, None);
                    actions.push(EditorAction::MaterialEdited {
                        path: binding.path.clone(),
                        document,
                        write_disk: true,
                    });
                }
                Err(err) => actions.push(EditorAction::Status(err.to_string())),
            }
        }
        if binding.document.albedo.is_some() && ui.button("Clear").clicked() {
            let mut document = binding.document.clone();
            document.albedo = None;
            history.record(world, selection, materials, None);
            actions.push(EditorAction::MaterialEdited {
                path: binding.path.clone(),
                document,
                write_disk: true,
            });
        }
    });

    let mut sampler = binding.document.sampler;
    egui::ComboBox::from_id_salt(("mat-sampler", entity))
        .selected_text(sampler.label())
        .show_ui(ui, |ui| {
            for value in asset::MaterialSampler::ALL {
                ui.selectable_value(&mut sampler, value, value.label());
            }
        });
    if sampler != binding.document.sampler {
        let mut document = binding.document.clone();
        document.sampler = sampler;
        history.record(world, selection, materials, None);
        actions.push(EditorAction::MaterialEdited {
            path: binding.path.clone(),
            document,
            write_disk: true,
        });
    }

    edit_pbr_factors(
        ui, history, world, selection, materials, entity, binding, actions,
    );
    edit_texture_map(
        ui,
        history,
        world,
        selection,
        materials,
        binding,
        window,
        actions,
        "Normal",
        "flat",
        asset::TextureUsage::Normal,
        |document| document.normal.as_deref(),
        |document, path| document.normal = path,
    );
    edit_texture_map(
        ui,
        history,
        world,
        selection,
        materials,
        binding,
        window,
        actions,
        "ORM",
        "default",
        asset::TextureUsage::Orm,
        |document| document.orm.as_deref(),
        |document, path| document.orm = path,
    );
}

fn edit_pbr_factors(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    entity: scene::Entity,
    binding: &MaterialBinding,
    actions: &mut Vec<EditorAction>,
) {
    let mut metallic = binding.document.metallic;
    let mut roughness = binding.document.roughness;
    let mut cutoff = binding.document.alpha_cutoff;
    let metallic_drag = factor_row(ui, "Metallic", &mut metallic);
    let roughness_drag = factor_row(ui, "Roughness", &mut roughness);
    let cutoff_drag = factor_row(ui, "Alpha Cutoff", &mut cutoff);
    let changed = metallic != binding.document.metallic
        || roughness != binding.document.roughness
        || cutoff != binding.document.alpha_cutoff;
    let drag = egui::Id::new(("mat-factors", entity));
    let was_dirty = ui.data(|data| data.get_temp::<bool>(drag).unwrap_or(false));
    if changed {
        history.record(world, selection, materials, Some(Gesture::Drag(drag)));
        ui.data_mut(|data| data.insert_temp(drag, true));
        let mut document = binding.document.clone();
        document.metallic = metallic;
        document.roughness = roughness;
        document.alpha_cutoff = cutoff;
        actions.push(EditorAction::MaterialEdited {
            path: binding.path.clone(),
            document,
            write_disk: false,
        });
    }
    let dirty = was_dirty || changed;
    let pointer_down = ui.input(|input| input.pointer.any_down());
    let released = ui.input(|input| input.pointer.any_released());
    let active = metallic_drag.dragged()
        || roughness_drag.dragged()
        || cutoff_drag.dragged()
        || changed
        || pointer_down;
    if dirty && active {
        history.keep(drag);
    }
    let lost_focus =
        (metallic_drag.lost_focus() || roughness_drag.lost_focus() || cutoff_drag.lost_focus())
            && !pointer_down;
    if dirty && (released || lost_focus) {
        history.end_drag(drag);
        ui.data_mut(|data| data.remove::<bool>(drag));
        let mut document = binding.document.clone();
        document.metallic = metallic;
        document.roughness = roughness;
        document.alpha_cutoff = cutoff;
        actions.push(EditorAction::MaterialEdited {
            path: binding.path.clone(),
            document,
            write_disk: true,
        });
    }
}

fn factor_row(ui: &mut egui::Ui, label: &str, value: &mut f32) -> egui::Response {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::DragValue::new(value).speed(0.01).range(0.0..=1.0))
    })
    .inner
}

fn edit_texture_map(
    ui: &mut egui::Ui,
    history: &mut History,
    world: &mut scene::Scene,
    selection: &Selection,
    materials: &[MaterialBinding],
    binding: &MaterialBinding,
    window: &Window,
    actions: &mut Vec<EditorAction>,
    label: &str,
    empty: &str,
    usage: asset::TextureUsage,
    current: impl Fn(&asset::Material) -> Option<&str>,
    assign: impl Fn(&mut asset::Material, Option<String>),
) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.label(current(&binding.document).unwrap_or(empty));
        if ui.button("Open...").clicked()
            && let Some(file) = image_dialog(window).pick_file()
        {
            match asset::prepare_texture(&file, usage) {
                Ok(_) => {
                    let directory = binding.path.parent().unwrap_or_else(|| Path::new("."));
                    let mut document = binding.document.clone();
                    assign(&mut document, Some(asset::relative_to(&file, directory)));
                    history.record(world, selection, materials, None);
                    actions.push(EditorAction::MaterialEdited {
                        path: binding.path.clone(),
                        document,
                        write_disk: true,
                    });
                }
                Err(err) => actions.push(EditorAction::Status(err.to_string())),
            }
        }
        if current(&binding.document).is_some() && ui.button("Clear").clicked() {
            let mut document = binding.document.clone();
            assign(&mut document, None);
            history.record(world, selection, materials, None);
            actions.push(EditorAction::MaterialEdited {
                path: binding.path.clone(),
                document,
                write_disk: true,
            });
        }
    });
}

fn image_dialog(window: &Window) -> rfd::FileDialog {
    rfd::FileDialog::new()
        .set_parent(window)
        .add_filter("Image", &["png", "jpg", "jpeg", "tga"])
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
    if ui
        .selectable_label(is_game_camera, "Game Camera")
        .clicked()
    {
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
            match asset::prepare_hdri(&file) {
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
        other => scene::with_registry(|registry| registry
            .key_of(other)
            .map(|key| key.as_str())
            .unwrap_or("unknown")),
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
}

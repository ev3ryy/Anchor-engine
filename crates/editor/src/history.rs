use std::collections::VecDeque;
use std::path::PathBuf;

use crate::selection::Selection;

/// Most steps kept, regardless of size.
const LIMIT: usize = 128;
/// Most heap bytes the two stacks may hold; the oldest step is dropped first.
const BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gesture {
    Drag(egui::Id),
    Text(egui::Id),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Undo,
    Redo,
}

struct Step {
    scene: scene::Scene,
    selection: Selection,
    materials: Vec<(PathBuf, asset::Material)>,
    bytes: usize,
}

impl Step {
    fn new(
        scene: &scene::Scene,
        selection: &Selection,
        materials: Vec<(PathBuf, asset::Material)>,
    ) -> Self {
        let bytes = scene.heap_bytes()
            + materials
                .iter()
                .map(|(path, material)| {
                    path.as_os_str().len()
                        + material.guid.len()
                        + material.albedo.as_deref().map_or(0, str::len)
                        + material.normal.as_deref().map_or(0, str::len)
                        + material.orm.as_deref().map_or(0, str::len)
                })
                .sum::<usize>();
        Self {
            scene: scene.snapshot(),
            selection: selection.clone(),
            materials,
            bytes,
        }
    }
}

#[derive(Default)]
pub(crate) struct History {
    undo: VecDeque<Step>,
    redo: VecDeque<Step>,
    gesture: Option<Gesture>,
    kept: bool,
    restored: Option<Vec<(PathBuf, asset::Material)>>,
}

impl History {
    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(crate) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(crate) fn take_materials(&mut self) -> Option<Vec<(PathBuf, asset::Material)>> {
        self.restored.take()
    }

    /// Snapshots `materials` only when a new step is pushed, not on a repeated gesture.
    pub(crate) fn record(
        &mut self,
        scene: &scene::Scene,
        selection: &Selection,
        materials: &[crate::MaterialBinding],
        gesture: Option<Gesture>,
    ) {
        if gesture.is_some() && self.gesture == gesture {
            return;
        }
        self.gesture = gesture;
        if matches!(gesture, Some(Gesture::Drag(_))) {
            self.kept = true;
        }
        self.redo.clear();
        self.undo.push_back(Step::new(
            scene,
            selection,
            snapshot_materials(materials),
        ));
        self.trim();
    }

    /// Drops the oldest step until both stacks fit `LIMIT` and `BYTES`.
    fn trim(&mut self) {
        while self.undo.len() > LIMIT {
            self.undo.pop_front();
        }
        while self.redo.len() > LIMIT {
            self.redo.pop_front();
        }
        while self.undo.len() > 1 && self.total_bytes() > BYTES {
            self.undo.pop_front();
        }
        while self.redo.len() > 1 && self.total_bytes() > BYTES {
            self.redo.pop_front();
        }
    }

    fn total_bytes(&self) -> usize {
        self.undo.iter().map(|step| step.bytes).sum::<usize>()
            + self.redo.iter().map(|step| step.bytes).sum::<usize>()
    }

    pub(crate) fn keep(&mut self, id: egui::Id) {
        if self.gesture == Some(Gesture::Drag(id)) {
            self.kept = true;
        }
    }

    pub(crate) fn end_drag(&mut self, id: egui::Id) {
        if self.gesture == Some(Gesture::Drag(id)) {
            self.gesture = None;
            self.kept = false;
        }
    }

    pub(crate) fn end_text(&mut self, id: egui::Id) {
        if self.gesture == Some(Gesture::Text(id)) {
            self.gesture = None;
        }
    }

    /// Drop a drag that was not confirmed this frame. Text gestures stay open.
    pub(crate) fn finish_frame(&mut self) {
        if matches!(self.gesture, Some(Gesture::Drag(_))) && !self.kept {
            self.gesture = None;
        }
        self.kept = false;
    }

    pub(crate) fn undo(
        &mut self,
        scene: &mut scene::Scene,
        selection: &mut Selection,
        materials: &[crate::MaterialBinding],
    ) -> bool {
        self.gesture = None;
        self.kept = false;
        let Some(step) = self.undo.pop_back() else {
            return false;
        };
        let current = snapshot_materials(materials);
        push(&mut self.redo, &current, scene, selection);
        scene.restore(step.scene);
        *selection = step.selection;
        self.restored = Some(step.materials);
        self.trim();
        true
    }

    pub(crate) fn redo(
        &mut self,
        scene: &mut scene::Scene,
        selection: &mut Selection,
        materials: &[crate::MaterialBinding],
    ) -> bool {
        self.gesture = None;
        self.kept = false;
        let Some(step) = self.redo.pop_back() else {
            return false;
        };
        let current = snapshot_materials(materials);
        push(&mut self.undo, &current, scene, selection);
        scene.restore(step.scene);
        *selection = step.selection;
        self.restored = Some(step.materials);
        self.trim();
        true
    }
}

fn snapshot_materials(materials: &[crate::MaterialBinding]) -> Vec<(PathBuf, asset::Material)> {
    materials
        .iter()
        .filter(|material| material.error.is_none())
        .map(|material| (material.path.clone(), material.document.clone()))
        .collect()
}

fn push(
    stack: &mut VecDeque<Step>,
    library: &[(PathBuf, asset::Material)],
    scene: &scene::Scene,
    selection: &Selection,
) {
    stack.push_back(Step::new(scene, selection, library.to_vec()));
    while stack.len() > LIMIT {
        stack.pop_front();
    }
}

/// Ctrl+Shift+Z and Ctrl+Y before Ctrl+Z. `consume_shortcut` ignores an extra Shift.
pub(crate) fn take_edit_command(input: &mut egui::InputState) -> Option<Command> {
    let redo_shift =
        egui::KeyboardShortcut::new(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, egui::Key::Z);
    let redo_y = egui::KeyboardShortcut::new(egui::Modifiers::CTRL, egui::Key::Y);
    let undo = egui::KeyboardShortcut::new(egui::Modifiers::CTRL, egui::Key::Z);
    if input.consume_shortcut(&redo_shift) || input.consume_shortcut(&redo_y) {
        Some(Command::Redo)
    } else if input.consume_shortcut(&undo) {
        Some(Command::Undo)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn positioned(x: f32) -> scene::Scene {
        let mut scene = scene::Scene::new();
        let entity = scene.spawn();
        scene
            .set_local_position(entity, scene::Vec3::new(x, 0.0, 0.0))
            .unwrap();
        scene.update();
        scene
    }

    fn x_of(scene: &scene::Scene) -> f32 {
        let entity = scene.roots().next().unwrap();
        scene.local(entity).unwrap().translation.x
    }

    #[test]
    fn undo_and_redo_roundtrip_selection() {
        let mut history = History::default();
        let mut scene = positioned(0.0);
        let mut selection = Selection::default();
        let entity = scene.roots().next().unwrap();
        history.record(&scene, &selection, &[], None);
        scene.set_local_position(entity, scene::Vec3::X).unwrap();
        selection.select_only(entity);

        assert!(history.undo(&mut scene, &mut selection, &[]));
        assert_eq!(x_of(&scene), 0.0);
        assert!(selection.is_empty());
        assert!(history.redo(&mut scene, &mut selection, &[]));
        assert_eq!(x_of(&scene), 1.0);
        assert_eq!(selection.primary(), Some(entity));
    }

    #[test]
    fn new_step_clears_redo() {
        let mut history = History::default();
        let mut scene = positioned(0.0);
        let mut selection = Selection::default();
        let entity = scene.roots().next().unwrap();
        history.record(&scene, &selection, &[], None);
        scene.set_local_position(entity, scene::Vec3::X).unwrap();
        history.undo(&mut scene, &mut selection, &[]);
        history.record(&scene, &selection, &[], None);
        assert!(!history.can_redo());
        assert!(!history.redo(&mut scene, &mut selection, &[]));
    }

    #[test]
    fn same_gesture_does_not_push_another_step() {
        let mut history = History::default();
        let mut scene = positioned(0.0);
        let selection = Selection::default();
        let id = egui::Id::new("drag");
        history.record(&scene, &selection, &[], Some(Gesture::Drag(id)));
        let entity = scene.roots().next().unwrap();
        scene.set_local_position(entity, scene::Vec3::X).unwrap();
        history.record(&scene, &selection, &[], Some(Gesture::Drag(id)));
        let mut selection = Selection::default();
        assert!(history.undo(&mut scene, &mut selection, &[]));
        assert_eq!(x_of(&scene), 0.0);
        assert!(!history.undo(&mut scene, &mut selection, &[]));
    }

    #[test]
    fn undo_clears_gesture_so_the_same_id_records_again() {
        let mut history = History::default();
        let mut scene = positioned(0.0);
        let mut selection = Selection::default();
        let entity = scene.roots().next().unwrap();
        let id = egui::Id::new("drag");
        history.record(&scene, &selection, &[], Some(Gesture::Drag(id)));
        scene.set_local_position(entity, scene::Vec3::X).unwrap();
        assert!(history.undo(&mut scene, &mut selection, &[]));
        assert_eq!(x_of(&scene), 0.0);
        history.record(&scene, &selection, &[], Some(Gesture::Drag(id)));
        scene
            .set_local_position(entity, scene::Vec3::new(2.0, 0.0, 0.0))
            .unwrap();
        assert!(history.undo(&mut scene, &mut selection, &[]));
        assert_eq!(x_of(&scene), 0.0);
        assert!(!history.can_undo());
    }

    #[test]
    fn unkept_drag_closes_at_end_of_frame() {
        let mut history = History::default();
        let mut scene = positioned(0.0);
        let selection = Selection::default();
        let id = egui::Id::new("drag");
        history.record(&scene, &selection, &[], Some(Gesture::Drag(id)));
        history.finish_frame();
        history.finish_frame();
        let entity = scene.roots().next().unwrap();
        scene.set_local_position(entity, scene::Vec3::X).unwrap();
        history.record(&scene, &selection, &[], Some(Gesture::Drag(id)));
        let mut scene = scene;
        let mut selection = Selection::default();
        assert!(history.undo(&mut scene, &mut selection, &[]));
        assert_eq!(x_of(&scene), 1.0);
        assert!(history.undo(&mut scene, &mut selection, &[]));
        assert_eq!(x_of(&scene), 0.0);
    }

    #[test]
    fn kept_drag_stays_open_across_a_frame() {
        let mut history = History::default();
        let scene = positioned(0.0);
        let selection = Selection::default();
        let id = egui::Id::new("drag");
        history.record(&scene, &selection, &[], Some(Gesture::Drag(id)));
        history.finish_frame();
        history.keep(id);
        history.finish_frame();
        history.record(&scene, &selection, &[], Some(Gesture::Drag(id)));
        let mut scene = scene;
        let mut selection = Selection::default();
        assert!(history.undo(&mut scene, &mut selection, &[]));
        assert!(!history.can_undo());
    }

    #[test]
    fn text_gesture_survives_a_frame_without_keep() {
        let mut history = History::default();
        let mut scene = positioned(0.0);
        let selection = Selection::default();
        let id = egui::Id::new("name");
        history.record(&scene, &selection, &[], Some(Gesture::Text(id)));
        history.finish_frame();
        history.finish_frame();
        let entity = scene.roots().next().unwrap();
        scene.set_local_position(entity, scene::Vec3::X).unwrap();
        history.record(&scene, &selection, &[], Some(Gesture::Text(id)));
        let mut selection = Selection::default();
        assert!(history.undo(&mut scene, &mut selection, &[]));
        assert_eq!(x_of(&scene), 0.0);
        assert!(!history.can_undo());
    }

    #[test]
    fn a_scene_with_ten_thousand_entities_keeps_at_least_one_step() {
        let mut history = History::default();
        let mut scene = scene::Scene::new();
        for _ in 0..10_000 {
            scene.spawn();
        }
        scene.update();
        let selection = Selection::default();
        // Enough steps to exceed the byte budget: the newest stays, the oldest go.
        for _ in 0..8 {
            history.record(&scene, &selection, &[], None);
        }
        let mut selection = Selection::default();
        assert!(history.undo(&mut scene, &mut selection, &[]));
    }

    #[test]
    fn limit_drops_the_oldest_step() {
        let mut history = History::default();
        let mut scene = positioned(0.0);
        let selection = Selection::default();
        let entity = scene.roots().next().unwrap();
        for i in 0..LIMIT + 1 {
            history.record(&scene, &selection, &[], None);
            scene
                .set_local_position(entity, scene::Vec3::new((i + 1) as f32, 0.0, 0.0))
                .unwrap();
        }
        let mut selection = Selection::default();
        for _ in 0..LIMIT {
            assert!(history.undo(&mut scene, &mut selection, &[]));
        }
        assert!(!history.undo(&mut scene, &mut selection, &[]));
        assert_eq!(x_of(&scene), 1.0);
    }

    #[test]
    fn undo_rebuilds_world_before_return() {
        let mut history = History::default();
        let mut scene = scene::Scene::new();
        let root = scene.spawn();
        let child = scene.spawn_child(root).unwrap();
        scene.set_local_position(root, scene::Vec3::Y).unwrap();
        scene.set_local_position(child, scene::Vec3::X).unwrap();
        scene.update();
        let selection = Selection::default();
        history.record(&scene, &selection, &[], None);
        scene.set_local_position(root, scene::Vec3::ZERO).unwrap();
        scene.update();
        let mut selection = Selection::default();
        assert!(history.undo(&mut scene, &mut selection, &[]));
        let world = scene.world(child).unwrap().w_axis.truncate();
        let delta = world - scene::Vec3::new(1.0, 1.0, 0.0);
        assert!(delta.length() < 1.0e-4, "world {world}");
    }

    #[test]
    fn ctrl_shift_z_is_redo_not_undo() {
        let found = std::cell::Cell::new(None);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Z,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
                }],
                ..Default::default()
            },
            |ui| {
                found.set(ui.input_mut(take_edit_command));
            },
        );
        output.textures_delta.clear();
        assert_eq!(found.get(), Some(Command::Redo));
    }

    #[test]
    fn color_drag_is_one_undo_step() {
        let mut history = History::default();
        let scene = positioned(0.0);
        let mut selection = Selection::default();
        let path = PathBuf::from("wood.mat.ron");
        let before = asset::Material::white(asset::new_guid());
        let mut after = before.clone();
        after.color = [0.2, 0.3, 0.4, 1.0];
        let before_bindings = [binding(&path, before.clone())];
        let after_bindings = [binding(&path, after)];
        let id = egui::Id::new("albedo-color");
        history.record(
            &scene,
            &selection,
            &before_bindings,
            Some(Gesture::Drag(id)),
        );
        history.record(&scene, &selection, &after_bindings, Some(Gesture::Drag(id)));
        let mut scratch = positioned(0.0);
        assert!(history.undo(&mut scratch, &mut selection, &after_bindings));
        let restored = history.take_materials().unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].1.color, before.color);
        assert!(!history.can_undo());
    }

    fn binding(path: &PathBuf, document: asset::Material) -> crate::MaterialBinding {
        crate::MaterialBinding {
            id: scene::AssetId::parse(&document.guid).expect("material guid"),
            path: path.clone(),
            document,
            error: None,
        }
    }
}

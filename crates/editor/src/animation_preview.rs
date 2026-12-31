//! Editor-side animation preview runtime: independent of the play runtime, driven by
//! variable `dt` and scrubbing, and never written into the scene or replay hash.

use std::sync::Arc;

use animation::{
    Clip, ClipEvent, ClipHandle, Looping, Rig, RigHandle, Runtime, SceneDescriptor, SkinMatrix,
    TIME_HZ,
};
use scene::{Animator, AnimatorLoop, AssetId, Entity};

use crate::browser::{Catalog, FileStamp};
use crate::selection::Selection;
use crate::PlaybackState;

/// Snapshot handed to the app for skinning the previewed entity while play is stopped.
#[derive(Clone, Debug)]
pub struct AnimationPreviewData {
    pub entity_key: u64,
    pub rig_hash: u64,
    pub joint_count: usize,
    pub palette: Vec<SkinMatrix>,
}

pub struct AnimationPreview {
    runtime: Runtime,
    selected_entity: Option<Entity>,
    selected_key: Option<u64>,
    animator: Option<Animator>,
    rig_id: Option<AssetId>,
    rig_stamp: Option<Option<FileStamp>>,
    rig_handle: Option<RigHandle>,
    rig: Option<Arc<Rig>>,
    clip_id: Option<AssetId>,
    clip_stamp: Option<Option<FileStamp>>,
    clip_handle: Option<ClipHandle>,
    clip: Option<Arc<Clip>>,
    /// Timeline clip selection; does not change the scene's `Animator`.
    manual_clip: Option<AssetId>,
    last_scene_clip: Option<AssetId>,
    playing: bool,
    pending_seek: Option<i64>,
    tick: u64,
    accumulator: f32,
    error: Option<String>,
    duration_units: u32,
    events: Vec<ClipEvent>,
    speed: f32,
    looping: Looping,
}

impl Default for AnimationPreview {
    fn default() -> Self {
        Self {
            runtime: Runtime::with_capacity(8),
            selected_entity: None,
            selected_key: None,
            animator: None,
            rig_id: None,
            rig_stamp: None,
            rig_handle: None,
            rig: None,
            clip_id: None,
            clip_stamp: None,
            clip_handle: None,
            clip: None,
            manual_clip: None,
            last_scene_clip: None,
            playing: true,
            pending_seek: None,
            tick: 0,
            accumulator: 0.0,
            error: None,
            duration_units: 0,
            events: Vec::new(),
            speed: 1.0,
            looping: Looping::Once,
        }
    }
}

impl AnimationPreview {
    pub(crate) fn clear(&mut self) {
        self.runtime.reset();
        self.selected_entity = None;
        self.selected_key = None;
        self.animator = None;
        self.rig_id = None;
        self.rig_stamp = None;
        self.rig_handle = None;
        self.rig = None;
        self.clip_id = None;
        self.clip_stamp = None;
        self.clip_handle = None;
        self.clip = None;
        self.manual_clip = None;
        self.last_scene_clip = None;
        self.pending_seek = None;
        self.tick = 0;
        self.accumulator = 0.0;
        self.error = None;
        self.duration_units = 0;
        self.events.clear();
    }

    /// Rebuilds the preview runtime from the selected entity and the project catalog.
    pub(crate) fn sync_from_scene(
        &mut self,
        world: &scene::Scene,
        selection: &Selection,
        catalog: &Catalog,
    ) {
        let entity = selection.primary();
        let animator = entity
            .and_then(|entity| world.get::<Animator>(entity).ok().flatten().copied());
        let (Some(entity), Some(animator)) = (entity, animator) else {
            if self.selected_entity.is_some() {
                self.clear();
            }
            return;
        };
        let changed_entity = self.selected_entity != Some(entity);
        if changed_entity {
            self.runtime.reset();
            self.selected_entity = Some(entity);
            self.selected_key = Some(entity.packed());
            self.manual_clip = None;
            self.last_scene_clip = animator.clip;
            self.rig_id = None;
            self.rig_stamp = None;
            self.rig_handle = None;
            self.rig = None;
            self.clip_id = None;
            self.clip_stamp = None;
            self.clip_handle = None;
            self.clip = None;
            self.pending_seek = Some(0);
            self.tick = 0;
            self.accumulator = 0.0;
            self.error = None;
            self.playing = true;
        } else if self.last_scene_clip != animator.clip {
            self.last_scene_clip = animator.clip;
            self.manual_clip = None;
            self.pending_seek = Some(0);
        }
        self.animator = Some(animator);
        self.speed = if animator.speed.is_finite() {
            animator.speed.clamp(-16.0, 16.0)
        } else {
            1.0
        };
        let desired_clip = self.manual_clip.or(animator.clip);

        let rig_entry = catalog.rig(animator.rig);
        let rig_stamp = rig_entry.map(|entry| entry.stamp);
        let rig_needs_load =
            self.rig_id != Some(animator.rig) || self.rig_stamp != Some(rig_stamp);
        if rig_needs_load {
            let keep_position = if self.rig_id.is_some() && self.rig_id == Some(animator.rig) {
                self.current_units() as i64
            } else {
                0
            };
            self.runtime.reset();
            self.load_rig(animator.rig, catalog);
            if self.pending_seek.is_none() || keep_position > 0 {
                self.pending_seek = Some(keep_position);
            }
        }

        let clip_entry = desired_clip.and_then(|id| catalog.animation(id));
        let clip_stamp = clip_entry.map(|entry| entry.stamp);
        let clip_needs_load =
            self.clip_id != desired_clip || self.clip_stamp != Some(clip_stamp);
        if clip_needs_load {
            let same_id = self.clip_id == desired_clip && desired_clip.is_some();
            let keep_position = if same_id {
                self.current_units() as i64
            } else {
                0
            };
            if !self.pending_seek.is_some() || same_id {
                self.pending_seek = Some(keep_position);
            }
            self.runtime.reset();
            self.load_clip(desired_clip, catalog);
        }

        let desired_looping = animator
            .looping
            .map(map_looping)
            .unwrap_or_else(|| self.clip_looping(desired_clip));
        let rig = self.rig.clone();
        let rig_handle = self.rig_handle;
        let mut clip_handle = self.clip_handle;
        if let (Some(clip), Some(rig)) = (&self.clip, &rig) {
            match clip.check_rig(rig) {
                Ok(()) => {
                    self.error = None;
                }
                Err(err) => {
                    clip_handle = None;
                    self.error = Some(err.to_string());
                }
            }
        } else {
            clip_handle = None;
        }
        let key = entity.packed();
        if let (Some(_rig), Some(rig_handle)) = (rig, rig_handle) {
            let descriptor = SceneDescriptor::new(key, Some(rig_handle), clip_handle)
                .with_playing(true)
                .with_looping(Some(desired_looping))
                .with_speed(self.speed);
            let report = self.runtime.sync_scene(&[descriptor]);
            if report.created > 0 && self.pending_seek.is_none() {
                self.pending_seek = Some(0);
            }
        } else {
            self.runtime.sync_scene(&[]);
        }
        self.looping = desired_looping;
        if let Some(clip) = &self.clip {
            self.duration_units = clip.duration_units();
            if self.events != clip.events() {
                self.events = clip.events().to_vec();
            }
        } else {
            self.duration_units = 0;
            self.events.clear();
        }
        if let Some(position) = self.pending_seek
            && self.runtime.instance_for_entity(key).is_some()
        {
            self.pending_seek = None;
            if let Err(err) = self.runtime.seek_entity(key, position) {
                self.error = Some(err.to_string());
            }
        }
    }

    fn load_rig(&mut self, id: AssetId, catalog: &Catalog) {
        self.rig_id = Some(id);
        let Some(entry) = catalog.rig(id) else {
            self.rig = None;
            self.rig_handle = None;
            self.rig_stamp = Some(None);
            self.error = Some(format!("rig {} is missing from the project", id.canonical()));
            return;
        };
        self.rig_stamp = Some(Some(entry.stamp));
        let _guard = asset::lock_file_ops();
        let loaded = asset::rig::ensure_cooked(&entry.path)
            .and_then(|cooked| asset::rig::load_cooked(&cooked.rig))
            .map(Arc::new)
            .map_err(|err| err.to_string());
        match loaded {
            Ok(rig) => {
                self.rig_handle = Some(self.runtime.register_rig(Arc::clone(&rig)));
                self.rig = Some(rig);
                self.error = None;
            }
            Err(err) => {
                self.rig = None;
                self.rig_handle = None;
                self.error = Some(err);
            }
        }
    }

    fn load_clip(&mut self, id: Option<AssetId>, catalog: &Catalog) {
        self.clip_id = id;
        let Some(id) = id else {
            self.clip = None;
            self.clip_handle = None;
            self.clip_stamp = Some(None);
            return;
        };
        let Some(entry) = catalog.animation(id) else {
            self.clip = None;
            self.clip_handle = None;
            self.clip_stamp = Some(None);
            self.error = Some(format!(
                "animation {} is missing from the project",
                id.canonical()
            ));
            return;
        };
        self.clip_stamp = Some(Some(entry.stamp));
        let _guard = asset::lock_file_ops();
        let loaded = asset::animation::ensure_cooked(&entry.path)
            .and_then(|cooked| asset::animation::load_cooked(&cooked.anim))
            .map(Arc::new)
            .map_err(|err| err.to_string());
        match loaded {
            Ok(clip) => {
                self.clip_handle = Some(self.runtime.register_clip(Arc::clone(&clip)));
                self.clip = Some(clip);
                if self.rig.is_some() {
                    self.error = None;
                }
            }
            Err(err) => {
                self.clip = None;
                self.clip_handle = None;
                self.error = Some(err);
            }
        }
    }

    /// Advances the preview by variable frame time at the fixed 64 Hz sample rate.
    pub(crate) fn advance(&mut self, dt: f32, playback: PlaybackState) {
        let Some(key) = self.selected_key else {
            return;
        };
        if playback != PlaybackState::Stopped {
            return;
        }
        if self.playing && self.runtime.instance_for_entity(key).is_some() {
            if dt.is_finite() && dt > 0.0 {
                self.accumulator += dt.min(0.25);
            }
            let mut steps = 0;
            while self.accumulator >= physics::TICK_INTERVAL && steps < 4 {
                if let Err(err) = self.runtime.step_tick(self.tick) {
                    self.error = Some(err.to_string());
                    break;
                }
                self.tick = self.tick.wrapping_add(1);
                self.accumulator -= physics::TICK_INTERVAL;
                steps += 1;
            }
            if steps == 4 {
                self.accumulator = 0.0;
            }
        }
        let alpha = if self.playing {
            (self.accumulator / physics::TICK_INTERVAL).clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.runtime.prepare_render(alpha);
    }

    pub(crate) fn preview_data(&self) -> Option<AnimationPreviewData> {
        let key = self.selected_key?;
        let instance = self.runtime.instance_for_entity(key)?;
        let rig = self.rig.as_ref()?;
        Some(AnimationPreviewData {
            entity_key: key,
            rig_hash: rig.rig_hash(),
            joint_count: rig.joint_count(),
            palette: instance.render_palette().entries().to_vec(),
        })
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        world: &scene::Scene,
        playback: PlaybackState,
        catalog: &Catalog,
    ) {
        let Some(entity) = self.selected_entity else {
            ui.label("Select an entity with an Animator to preview its clips");
            return;
        };
        if world.local(entity).is_err() {
            ui.label("Select an entity with an Animator to preview its clips");
            return;
        }
        let entity_name = world
            .get::<scene::Name>(entity)
            .ok()
            .flatten()
            .map(|name| name.as_str().to_string())
            .unwrap_or_else(|| format!("Entity {}", entity.index()));
        ui.label(format!("Preview: {entity_name}"));
        if playback != PlaybackState::Stopped {
            ui.label("Animation preview runs while playback is stopped");
        }
        if let Some(err) = &self.error {
            ui.colored_label(egui::Color32::from_rgb(230, 110, 90), err);
        }
        ui.separator();
        ui.label("Clips");
        let current = self.effective_clip_id();
        egui::ScrollArea::vertical()
            .max_height(140.0)
            .show(ui, |ui| {
                for entry in &catalog.animations {
                    let Some(id) = entry.id else { continue };
                    let label = entry
                        .detail
                        .clone()
                        .unwrap_or_else(|| crate::browser::preview::file_label(&entry.path));
                    if ui.selectable_label(current == Some(id), label).clicked() {
                        self.manual_clip = Some(id);
                        self.pending_seek = Some(0);
                        self.accumulator = 0.0;
                        if playback == PlaybackState::Stopped {
                            self.playing = true;
                        }
                    }
                }
            });
        if self.clip.is_none() {
            ui.label("No compatible clip loaded");
            return;
        }
        ui.separator();
        let duration = self.duration_units.max(1);
        let clip_name = self
            .clip
            .as_ref()
            .map(|clip| clip.name().to_string())
            .unwrap_or_default();
        let looping = match self.looping {
            Looping::Once => "once",
            Looping::Loop => "loop",
            Looping::PingPong => "ping_pong",
        };
        ui.label(format!("{clip_name} · {looping}"));
        let current_units = self.current_units();
        let current_seconds = current_units as f32 / TIME_HZ as f32;
        let duration_seconds = duration as f32 / TIME_HZ as f32;
        ui.label(format!("{current_seconds:.2} s / {duration_seconds:.2} s"));
        let interactive = playback == PlaybackState::Stopped;
        ui.horizontal(|ui| {
            let label = if self.playing { "Pause" } else { "Play" };
            if ui
                .add_enabled(interactive, egui::Button::new(label))
                .clicked()
            {
                self.playing = !self.playing;
            }
            if ui
                .add_enabled(interactive, egui::Button::new("Restart"))
                .clicked()
            {
                self.set_time_units(0);
                self.playing = true;
            }
            if self.playing && interactive {
                ui.ctx().request_repaint();
            }
        });
        if let Some(scrubbed) =
            timeline_bar(ui, duration, current_units, &self.events, interactive)
        {
            self.set_time_units(i64::from(scrubbed));
        }
    }

    fn effective_clip_id(&self) -> Option<AssetId> {
        self.manual_clip.or(self.last_scene_clip)
    }

    fn clip_looping(&self, desired_clip: Option<AssetId>) -> Looping {
        if desired_clip.is_some() && self.clip_id == desired_clip {
            self.clip.as_ref().map(|clip| clip.looping()).unwrap_or_default()
        } else {
            Looping::Once
        }
    }

    fn current_units(&self) -> u32 {
        match self.selected_key {
            Some(key) => self
                .runtime
                .instance_for_entity(key)
                .and_then(|instance| {
                    instance
                        .normal_layer(0)
                        .map(|layer| layer.playback.phase_units())
                })
                .unwrap_or(0),
            None => 0,
        }
    }

    fn set_time_units(&mut self, units: i64) {
        self.pending_seek = Some(units);
        let Some(key) = self.selected_key else {
            return;
        };
        if self.runtime.instance_for_entity(key).is_some() {
            match self.runtime.seek_entity(key, units) {
                Ok(()) => {
                    self.pending_seek = None;
                    self.runtime.prepare_render(1.0);
                }
                Err(err) => self.error = Some(err.to_string()),
            }
        }
    }
}

fn map_looping(looping: AnimatorLoop) -> Looping {
    match looping {
        AnimatorLoop::Once => Looping::Once,
        AnimatorLoop::Loop => Looping::Loop,
        AnimatorLoop::PingPong => Looping::PingPong,
    }
}

fn timeline_bar(
    ui: &mut egui::Ui,
    duration_units: u32,
    current_units: u32,
    events: &[ClipEvent],
    interactive: bool,
) -> Option<u32> {
    let width = ui.available_width().max(120.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, 44.0), egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, egui::Color32::from_gray(28));
    painter.rect_stroke(
        rect,
        3.0,
        egui::Stroke::new(1.0, egui::Color32::from_gray(80)),
        egui::StrokeKind::Inside,
    );
    let duration = duration_units.max(1) as f32;
    if duration_units as f32 / TIME_HZ as f32 >= 0.25 {
        let mut t = 0u32;
        while t < duration_units {
            let x = rect.left() + (t as f32 / duration) * rect.width();
            painter.line_segment(
                [
                    egui::pos2(x, rect.bottom() - 8.0),
                    egui::pos2(x, rect.bottom()),
                ],
                egui::Stroke::new(1.0, egui::Color32::from_gray(70)),
            );
            t = t.saturating_add(TIME_HZ);
        }
    }
    for event in events {
        let t = (event.time_units as f32 / duration).clamp(0.0, 1.0);
        let x = rect.left() + t * rect.width();
        painter.line_segment(
            [egui::pos2(x, rect.top() + 4.0), egui::pos2(x, rect.bottom() - 4.0)],
            egui::Stroke::new(2.0, egui::Color32::from_rgb(230, 170, 70)),
        );
    }
    let playhead = (current_units as f32 / duration).clamp(0.0, 1.0);
    let x = rect.left() + playhead * rect.width();
    painter.line_segment(
        [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
        egui::Stroke::new(2.0, egui::Color32::from_rgb(120, 190, 255)),
    );
    if !events.is_empty() {
        let list: Vec<String> = events
            .iter()
            .map(|event| {
                format!(
                    "{:.2}s {}",
                    event.time_units as f32 / TIME_HZ as f32,
                    event.name
                )
            })
            .collect();
        response.clone().on_hover_text(list.join("\n"));
    }
    if interactive
        && (response.dragged() || response.clicked())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let fraction = ((pointer.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
        return Some((fraction * duration).round() as u32);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_loads_cooks_and_scrubs_without_touching_the_scene() {
        use std::path::Path;
        let root =
            std::env::temp_dir().join(format!("engine-editor-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let rig_path = root.join("hero.rig.ron");
        let clip_path = root.join("run.anim.ron");
        std::fs::write(
            &rig_path,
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
            &clip_path,
            r#"(
                version: 1,
                guid: "22222222-2222-4222-8222-222222222222",
                name: "run",
                rig: "hero.rig.ron",
                duration: 1.0,
                looping: loop,
                tracks: [(
                    joint: "hips",
                    translation: [(time: 0.0, value: [0.0, 1.0, 0.0]), (time: 1.0, value: [0.0, 2.0, 0.0])],
                )],
            )"#,
        )
        .unwrap();
        let rig_id = AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
        let clip_id = AssetId::parse("22222222-2222-4222-8222-222222222222").unwrap();
        let entries = vec![
            crate::browser::Entry {
                path: rig_path.clone(),
                rel: "assets/hero.rig.ron".into(),
                kind: crate::browser::AssetKind::Rig,
                id: Some(rig_id),
                detail: Some("hero · 2 joints".into()),
                stamp: FileStamp::read(&rig_path),
                problem: None,
            },
            crate::browser::Entry {
                path: clip_path.clone(),
                rel: "assets/run.anim.ron".into(),
                kind: crate::browser::AssetKind::Animation,
                id: Some(clip_id),
                detail: Some("run · 2 joints · 1.00 s · 0 event(s)".into()),
                stamp: FileStamp::read(&clip_path),
                problem: None,
            },
        ];
        let catalog = crate::browser::catalog_for_test(&entries);
        let mut scene = scene::Scene::new();
        let entity = scene.spawn();
        let animator = Animator {
            rig: rig_id,
            clip: Some(clip_id),
            ..Animator::default()
        };
        scene.insert(entity, animator).unwrap();
        scene.update();
        let mut selection = Selection::default();
        selection.select_only(entity);
        let mut preview = AnimationPreview::default();
        preview.sync_from_scene(&scene, &selection, &catalog);
        assert!(preview.error.is_none(), "{:?}", preview.error);
        let before = preview.preview_data().expect("palette");
        assert_eq!(before.joint_count, 2);
        assert_eq!(before.entity_key, entity.packed());
        preview.advance(1.0 / 64.0, PlaybackState::Stopped);
        preview.set_time_units(i64::from(TIME_HZ) / 2);
        let after = preview.preview_data().expect("palette after scrub");
        assert_ne!(before.palette, after.palette);
        assert!((preview.current_units() as i64 - i64::from(TIME_HZ) / 2).abs() <= 2);
        assert_eq!(scene.get::<Animator>(entity).unwrap(), Some(&animator));
        let _ = std::fs::remove_dir_all(Path::new(&root));
    }

    #[test]
    fn seeking_samples_the_clip_at_the_scrubbed_time() {
        use animation::{
            BakeDocument, ChannelDocument, ClipDocument, EventDocument, InterpolationDocument,
            RigJoint, RootMotionMode, RotationChannelDocument, TrackDocument, Transform,
            VectorChannelDocument, VectorKeyDocument,
        };
        let rig = Rig::from_joints(
            "hero",
            vec![
                RigJoint {
                    name: "root".into(),
                    parent: None,
                    rest: Transform::IDENTITY,
                },
                RigJoint {
                    name: "hips".into(),
                    parent: Some("root".into()),
                    rest: Transform::IDENTITY,
                },
            ],
        )
        .unwrap();
        let clip_doc = ClipDocument {
            version: animation::CLIP_DOCUMENT_VERSION,
            guid: "22222222-2222-4222-8222-222222222222".into(),
            name: "walk".into(),
            rig: "hero.rig.ron".into(),
            duration: 1.0,
            looping: Looping::Loop,
            root_motion: RootMotionMode::None,
            additive: false,
            additive_reference: None,
            bake: BakeDocument::default(),
            events: vec![EventDocument {
                time: 0.5,
                name: "step".into(),
            }],
            tracks: vec![TrackDocument {
                joint: "hips".into(),
                translation: ChannelDocument {
                    interpolation: InterpolationDocument::Linear,
                    keys: vec![
                        VectorKeyDocument {
                            time: 0.0,
                            value: [0.0, 0.0, 0.0],
                        },
                        VectorKeyDocument {
                            time: 1.0,
                            value: [0.0, 2.0, 0.0],
                        },
                    ],
                },
                rotation: RotationChannelDocument::default(),
                scale: VectorChannelDocument::default(),
            }],
        };
        let clip = Arc::new(clip_doc.cook(&rig).unwrap().clip);
        let rig = Arc::new(rig);
        let mut runtime = Runtime::with_capacity(2);
        let rig_handle = runtime.register_rig(rig);
        let clip_handle = runtime.register_clip(clip);
        let key = 1u64;
        runtime.sync_scene(&[SceneDescriptor::new(key, Some(rig_handle), Some(clip_handle))]);
        runtime.step_tick(0).unwrap();
        let stepped = runtime
            .instance_for_entity(key)
            .unwrap()
            .local_pose()
            .joint(1)
            .unwrap();
        runtime.seek_entity(key, i64::from(TIME_HZ) / 2).unwrap();
        let seeked = runtime
            .instance_for_entity(key)
            .unwrap()
            .local_pose()
            .joint(1)
            .unwrap();
        assert!((seeked.translation.y - 1.0).abs() < 1.0e-3);
        assert!(seeked.translation.y > stepped.translation.y);
    }
}

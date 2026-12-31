//! Animation rig/clip asset table owned by the app.
//!
//! Sources are loaded synchronously when a scene opens; failures are recorded as a status and
//! leave the corresponding `Animator` inert instead of aborting the scene open. Hot reload uses
//! the same loading path and swaps handles in `AnimationSync`, so new commands see the recooked
//! asset.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use animation::{Clip, Rig};
use scene::{AssetId, Draw, Entity, Model, Scene};

use game::AnimationSync;

use crate::meshes::MeshTable;

const MAX_FRAME_DT: f32 = 0.25;
const MAX_STEPS: u32 = 4;

/// Independent fixed-step accumulator used when physics does not drive the animation tick.
pub(crate) struct AnimationDriver {
    accumulator: f32,
    tick: u64,
}

impl Default for AnimationDriver {
    fn default() -> Self {
        Self {
            accumulator: 0.0,
            tick: 0,
        }
    }
}

impl AnimationDriver {
    pub fn reset(&mut self) {
        self.accumulator = 0.0;
        self.tick = 0;
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }

    pub fn advance_tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
    }

    pub fn accumulate(&mut self, dt: f32) {
        if dt.is_finite() && dt > 0.0 {
            self.accumulator += dt.min(MAX_FRAME_DT);
        }
    }

    pub fn consume(&mut self) -> bool {
        if self.accumulator >= physics::TICK_INTERVAL {
            self.accumulator -= physics::TICK_INTERVAL;
            true
        } else {
            false
        }
    }

    pub fn max_steps(&self) -> u32 {
        MAX_STEPS
    }

    pub fn fraction(&self) -> f32 {
        (self.accumulator / physics::TICK_INTERVAL).clamp(0.0, 1.0)
    }

    pub fn drop_backlog(&mut self) {
        self.accumulator = 0.0;
    }
}

#[derive(Default)]
pub(crate) struct AnimationTable {
    rig_sources: HashMap<AssetId, PathBuf>,
    clip_sources: HashMap<AssetId, PathBuf>,
    rigs: HashMap<AssetId, Arc<Rig>>,
    clips: HashMap<AssetId, Arc<Clip>>,
    catalog: script::AnimationCatalog,
    status: Option<String>,
}

impl AnimationTable {
    pub fn with_catalog(catalog: script::AnimationCatalog) -> Self {
        Self {
            catalog,
            ..Self::default()
        }
    }

    pub fn note(&mut self, message: String) {
        if self.status.is_none() {
            self.status = Some(message);
        }
    }

    pub fn take_status(&mut self) -> Option<String> {
        self.status.take()
    }

    pub fn rig_files(&self) -> Vec<(AssetId, PathBuf)> {
        self.rig_sources
            .iter()
            .map(|(id, path)| (*id, path.clone()))
            .collect()
    }

    pub fn animation_files(&self) -> Vec<(AssetId, PathBuf)> {
        self.clip_sources
            .iter()
            .map(|(id, path)| (*id, path.clone()))
            .collect()
    }

    pub fn scene_changed(
        &mut self,
        rig_sources: HashMap<AssetId, PathBuf>,
        clip_sources: HashMap<AssetId, PathBuf>,
        runtime: &mut animation::Runtime,
        sync: &mut AnimationSync,
    ) {
        self.rig_sources = rig_sources;
        self.clip_sources = clip_sources;
        self.rigs.clear();
        self.clips.clear();
        self.catalog.clear();
        self.status = None;
        sync.clear();
        let rigs: Vec<(AssetId, PathBuf)> = self
            .rig_sources
            .iter()
            .map(|(id, path)| (*id, path.clone()))
            .collect();
        let mut rigs = rigs;
        rigs.sort_by_key(|(id, _)| id.0);
        for (id, path) in rigs {
            if let Err(err) = self.load_rig(id, &path, runtime, sync, false) {
                self.note(err);
            }
        }
        let clips: Vec<(AssetId, PathBuf)> = self
            .clip_sources
            .iter()
            .map(|(id, path)| (*id, path.clone()))
            .collect();
        let mut clips = clips;
        clips.sort_by_key(|(id, _)| id.0);
        for (id, path) in clips {
            if let Err(err) = self.load_clip(id, &path, runtime, sync, false) {
                self.note(err);
            }
        }
    }

    fn load_rig(
        &mut self,
        id: AssetId,
        path: &Path,
        runtime: &mut animation::Runtime,
        sync: &mut AnimationSync,
        defer_sync: bool,
    ) -> Result<(), String> {
        let cooked = asset::rig::ensure_cooked(path).map_err(|err| err.to_string())?;
        if cooked.id != id {
            return Err(format!(
                "{}: rig guid {} does not match table entry {}",
                path.display(),
                cooked.id.canonical(),
                id.canonical()
            ));
        }
        let rig = asset::rig::load_cooked(&cooked.rig).map_err(|err| err.to_string())?;
        let rig_hash = rig.rig_hash();
        let joint_names = rig.names().to_vec();
        let rig = Arc::new(rig);
        let handle = runtime.register_rig(Arc::clone(&rig));
        if defer_sync {
            sync.stage_rig(id, handle);
        } else {
            sync.register_rig(id, handle);
        }
        self.rigs.insert(id, rig);
        self.catalog.set_rig(id, rig_hash, joint_names);
        Ok(())
    }

    fn load_clip(
        &mut self,
        id: AssetId,
        path: &Path,
        runtime: &mut animation::Runtime,
        sync: &mut AnimationSync,
        defer_sync: bool,
    ) -> Result<(), String> {
        let cooked = asset::animation::ensure_cooked(path).map_err(|err| err.to_string())?;
        if cooked.id != id {
            return Err(format!(
                "{}: animation guid {} does not match table entry {}",
                path.display(),
                cooked.id.canonical(),
                id.canonical()
            ));
        }
        let clip = asset::animation::load_cooked(&cooked.anim).map_err(|err| err.to_string())?;
        let rig_hash = clip.rig_hash();
        let clip = Arc::new(clip);
        let handle = runtime.register_clip(Arc::clone(&clip));
        if defer_sync {
            sync.stage_clip(id, handle);
        } else {
            sync.register_clip(id, handle);
        }
        self.clips.insert(id, clip);
        self.catalog.set_clip(id, rig_hash);
        Ok(())
    }

    /// Reloads one `.rig.ron` or `.anim.ron` after a background recook. `defer_sync` keeps
    /// active Play instances on the old handles while new handle lookups resolve to the
    /// recooked asset until the next Play/Stop commits pending handles.
    pub fn hot_reload_with_defer(
        &mut self,
        path: &Path,
        runtime: &mut animation::Runtime,
        sync: &mut AnimationSync,
        defer_sync: bool,
    ) -> Result<AssetId, String> {
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("");
        if name.ends_with(".rig.ron") {
            let document = asset::load_rig(path).map_err(|err| err.to_string())?;
            let id = AssetId::parse(&document.guid)
                .ok_or_else(|| format!("rig guid: {}", document.guid))?;
            self.rig_sources.insert(id, path.to_path_buf());
            self.load_rig(id, path, runtime, sync, defer_sync)?;
            Ok(id)
        } else if name.ends_with(".anim.ron") {
            let document = asset::load_animation(path).map_err(|err| err.to_string())?;
            let id = AssetId::parse(&document.guid)
                .ok_or_else(|| format!("animation guid: {}", document.guid))?;
            self.clip_sources.insert(id, path.to_path_buf());
            self.load_clip(id, path, runtime, sync, defer_sync)?;
            Ok(id)
        } else {
            Err(format!("{} is not a rig or animation source", path.display()))
        }
    }

    pub fn apply_moves(&mut self, moved: &[(PathBuf, PathBuf)]) {
        let map: HashMap<String, PathBuf> = moved
            .iter()
            .map(|(old, new)| (asset::path_key(old), new.clone()))
            .collect();
        for path in self
            .rig_sources
            .values_mut()
            .chain(self.clip_sources.values_mut())
        {
            if let Some(new_path) = map.get(&asset::path_key(path)) {
                *path = new_path.clone();
            }
        }
    }

    /// Compatibility diagnostic for the Animator inspector; `Err` is shown, never blocks editing.
    pub fn compatibility(&self, rig_id: AssetId, clip: Option<AssetId>) -> Result<(), String> {
        let Some(rig) = self.rigs.get(&rig_id) else {
            return Err(format!(
                "rig {} is missing or failed to load",
                rig_id.canonical()
            ));
        };
        let Some(clip_id) = clip else {
            return Ok(());
        };
        let Some(clip) = self.clips.get(&clip_id) else {
            return Err(format!(
                "clip {} is missing or failed to load",
                clip_id.canonical()
            ));
        };
        clip.check_rig(rig).map_err(|err| err.to_string())
    }

    pub fn remove_paths(&mut self, removed: &[PathBuf], sync: &mut AnimationSync) {
        let removed: HashSet<String> = removed.iter().map(|path| asset::path_key(path)).collect();
        let rigs: Vec<AssetId> = self
            .rig_sources
            .iter()
            .filter(|(_, path)| removed.contains(&asset::path_key(path)))
            .map(|(id, _)| *id)
            .collect();
        for id in rigs {
            self.rig_sources.remove(&id);
            self.rigs.remove(&id);
            self.catalog.remove_rig(id);
            sync.remove_rig(id);
        }
        let clips: Vec<AssetId> = self
            .clip_sources
            .iter()
            .filter(|(_, path)| removed.contains(&asset::path_key(path)))
            .map(|(id, _)| *id)
            .collect();
        for id in clips {
            self.clip_sources.remove(&id);
            self.clips.remove(&id);
            self.catalog.remove_clip(id);
            sync.remove_clip(id);
        }
    }
}

fn owning_animator(scene: &Scene, entity: Entity) -> Option<Entity> {
    let mut current = Some(entity);
    while let Some(candidate) = current {
        if scene
            .get::<scene::Animator>(candidate)
            .ok()
            .flatten()
            .is_some()
        {
            return Some(candidate);
        }
        current = scene.parent(candidate).ok().flatten();
    }
    None
}

/// Builds the render skinning frame from the interpolated animation runtime and the
/// scene hierarchy. Meshes without a matching animator/rig fall back to the bind pose in render.
#[cfg(test)]
pub(crate) fn build_skin_frame<'a>(
    scene: &Scene,
    meshes: &MeshTable,
    runtime: &'a animation::Runtime,
    draws: &[Draw],
) -> Vec<render::SkinEntry<'a>> {
    build_skin_frame_with_preview(scene, meshes, runtime, draws, None)
}

/// Same as [`build_skin_frame`], with an optional editor preview palette overriding the
/// selected entity while playback is stopped.
pub(crate) fn build_skin_frame_with_preview<'a>(
    scene: &Scene,
    meshes: &MeshTable,
    runtime: &'a animation::Runtime,
    draws: &[Draw],
    preview: Option<&'a editor::AnimationPreviewData>,
) -> Vec<render::SkinEntry<'a>> {
    let mut entries = Vec::new();
    for draw in draws {
        let Model::Mesh(id) = draw.model else {
            continue;
        };
        let Some(mesh) = meshes.get(id) else {
            continue;
        };
        let Some(skin) = mesh.skin.as_ref() else {
            continue;
        };
        let Some(animator) = owning_animator(scene, draw.entity) else {
            continue;
        };
        if let Some(preview) = preview
            && preview.entity_key == animator.packed()
        {
            if preview.rig_hash != skin.rig_hash || preview.joint_count != skin.joint_count as usize
            {
                continue;
            }
            let bounds = render::skin_bounds(&preview.palette, mesh.aabb.min, mesh.aabb.max);
            entries.push(render::SkinEntry {
                entity: draw.entity,
                palette: &preview.palette,
                bounds: Some(bounds),
            });
            continue;
        }
        let Some(instance) = runtime.instance_for_entity(animator.packed()) else {
            continue;
        };
        if instance.rig().rig_hash() != skin.rig_hash
            || instance.joint_count() != skin.joint_count as usize
        {
            continue;
        }
        let palette = instance.render_palette().entries();
        let bounds = render::skin_bounds(palette, mesh.aabb.min, mesh.aabb.max);
        entries.push(render::SkinEntry {
            entity: draw.entity,
            palette,
            bounds: Some(bounds),
        });
    }
    entries
}

pub(crate) struct AttachmentUpdate {
    pub changed: bool,
    pub warning: Option<String>,
}

/// Places every `JointAttachment` node at its joint's interpolated render pose.
///
/// Runs after `Runtime::prepare_render` and before the frame is extracted, so attachments are a
/// presentation transform and never touch the simulation tick.
pub(crate) fn update_joint_attachments(
    scene: &mut Scene,
    runtime: &animation::Runtime,
) -> AttachmentUpdate {
    let mut pending = Vec::new();
    for (entity, attachment) in scene.iter::<scene::JointAttachment>() {
        pending.push((entity, attachment.clone()));
    }
    pending.sort_unstable_by_key(|(entity, _)| entity.index());
    let mut changed = false;
    let mut warning = None;
    for (entity, attachment) in pending {
        let animator_entity = match attachment.animator {
            Some(host) => Some(host),
            None => owning_animator(scene, entity),
        };
        let Some(animator_entity) = animator_entity else {
            warning.get_or_insert_with(|| {
                format!(
                    "joint attachment entity {} has no animator",
                    entity.index()
                )
            });
            continue;
        };
        let Some(instance) = runtime.instance_for_entity(animator_entity.packed()) else {
            warning.get_or_insert_with(|| {
                format!(
                    "joint attachment entity {} has no active animator",
                    entity.index()
                )
            });
            continue;
        };
        let Some(joint) = instance.rig().find_joint(&attachment.joint) else {
            warning.get_or_insert_with(|| {
                format!(
                    "joint attachment entity {} references missing joint {:?}",
                    entity.index(),
                    attachment.joint
                )
            });
            continue;
        };
        let Some(model) = instance.render_model_matrix(joint) else {
            continue;
        };
        let animator_world = match scene.world(animator_entity) {
            Ok(matrix) => matrix,
            Err(_) => continue,
        };
        let offset = animation::Transform {
            translation: animation::Vec3::from_glam(attachment.translation),
            rotation: animation::Quat::from_glam(attachment.rotation),
            scale: animation::Vec3::from_glam(attachment.scale),
        };
        let world_attachment = animation::Mat4::from_glam(animator_world)
            .mul(model)
            .mul(animation::local_matrix(&offset));
        let local_matrix = match scene.parent(entity) {
            Ok(Some(parent)) => {
                let Ok(parent_world) = scene.world(parent) else {
                    continue;
                };
                let animator_mat = animation::Mat4::from_glam(parent_world);
                let Some(inverse) = animation::affine_inverse(animator_mat) else {
                    warning.get_or_insert_with(|| {
                        format!(
                            "joint attachment entity {} has a singular parent",
                            entity.index()
                        )
                    });
                    continue;
                };
                inverse.mul(world_attachment)
            }
            _ => world_attachment,
        };
        let (scale, rotation, translation) = local_matrix.to_glam().to_scale_rotation_translation();
        if !translation.is_finite() || !rotation.is_finite() || !scale.is_finite() {
            continue;
        }
        let Ok(local) = scene.local(entity) else {
            continue;
        };
        if local.translation != translation {
            let _ = scene.set_local_position(entity, translation);
            changed = true;
        }
        if local.rotation != rotation {
            let _ = scene.set_local_rotation(entity, rotation);
            changed = true;
        }
        if local.scale != scale {
            let _ = scene.set_local_scale(entity, scale);
            changed = true;
        }
    }
    AttachmentUpdate { changed, warning }
}

/// Validates and atomically writes an edited `.anim.ron`; a failed cook leaves the file untouched.
pub(crate) fn save_animation_document(
    path: &Path,
    document: &animation::ClipDocument,
) -> Result<(), String> {
    let _guard = asset::lock_file_ops();
    let rig_path = asset::animation::resolve_relative(path, &document.rig, "rig")
        .map_err(|err| err.to_string())?;
    let cooked_rig = asset::rig::ensure_cooked(&rig_path).map_err(|err| err.to_string())?;
    let rig = asset::rig::load_cooked(&cooked_rig.rig).map_err(|err| err.to_string())?;
    let reference = match document.additive_reference.as_deref() {
        Some(stored) => {
            let reference_path = asset::animation::resolve_relative(
                path,
                stored,
                "additive_reference",
            )
            .map_err(|err| err.to_string())?;
            let cooked = asset::animation::ensure_cooked(&reference_path)
                .map_err(|err| err.to_string())?;
            let clip =
                asset::animation::load_cooked(&cooked.anim).map_err(|err| err.to_string())?;
            Some(clip)
        }
        None => None,
    };
    document
        .cook_with_reference(&rig, reference.as_ref())
        .map_err(|err| err.to_string())?;
    asset::animation::save_clip(path, document).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RIG: &str = r#"(
        version: 1,
        guid: "11111111-1111-4111-8111-111111111111",
        name: "hero",
        joints: [
            (name: "root", parent: None),
            (name: "hips", parent: Some("root"), translation: [0.0, 1.0, 0.0]),
        ],
    )"#;

    const CLIP: &str = r#"(
        version: 1,
        guid: "22222222-2222-4222-8222-222222222222",
        name: "run",
        rig: "hero.rig.ron",
        duration: 1.0,
        looping: loop,
        tracks: [
            (
                joint: "hips",
                translation: [(time: 0.0, value: [0.0, 1.0, 0.0]), (time: 1.0, value: [0.0, 2.0, 0.0])],
            ),
        ],
    )"#;

    #[test]
    fn scene_changed_loads_rig_and_clip_and_registers_handles() {
        let root = std::env::temp_dir().join(format!("anchor-app-anim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("animation")).unwrap();
        let rig = root.join("animation/hero.rig.ron");
        let clip = root.join("animation/run.anim.ron");
        std::fs::write(&rig, RIG).unwrap();
        std::fs::write(&clip, CLIP).unwrap();
        let rig_id = AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
        let clip_id = AssetId::parse("22222222-2222-4222-8222-222222222222").unwrap();
        let mut table = AnimationTable::default();
        let mut runtime = animation::Runtime::new();
        let mut sync = AnimationSync::new();
        table.scene_changed(
            [(rig_id, rig)].into_iter().collect(),
            [(clip_id, clip.clone())].into_iter().collect(),
            &mut runtime,
            &mut sync,
        );
        assert!(table.take_status().is_none());
        assert!(sync.rig_handle(rig_id).is_some());
        assert!(sync.clip_handle(clip_id).is_some());

        std::fs::write(&clip, CLIP.replace("2.0", "3.0")).unwrap();
        let reloaded = table
            .hot_reload_with_defer(&clip, &mut runtime, &mut sync, false)
            .unwrap();
        assert_eq!(reloaded, clip_id);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn skin_frame_finds_the_animator_ancestor_and_computes_bounds() {
        let rig_id = AssetId([1; 16]);
        let rig = Rig::from_joints(
            "hero",
            vec![
                animation::RigJoint {
                    name: "root".into(),
                    parent: None,
                    rest: animation::Transform::IDENTITY,
                },
                animation::RigJoint {
                    name: "child".into(),
                    parent: Some("root".into()),
                    rest: animation::Transform::IDENTITY,
                },
            ],
        )
        .unwrap();
        let mut scene = Scene::new();
        let root = scene.spawn();
        let mesh_entity = scene.spawn_child(root).unwrap();
        scene
            .insert(
                root,
                scene::Animator {
                    rig: rig_id,
                    ..scene::Animator::default()
                },
            )
            .unwrap();
        scene.update();
        let vertices = vec![
            scene::MeshVertex {
                position: [0.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
            },
            scene::MeshVertex {
                position: [1.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
            },
            scene::MeshVertex {
                position: [0.0, 1.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 1.0],
            },
        ];
        let skin = scene::MeshSkin {
            rig: rig_id,
            rig_hash: rig.rig_hash(),
            joint_count: 2,
            vertices: vec![
                scene::SkinVertex {
                    joints: [0, 0, 0, 0],
                    weights: [255, 0, 0, 0],
                };
                3
            ],
        };
        let mesh = scene::MeshData::from_parts_with_skin(vertices, vec![0, 1, 2], Some(skin))
            .unwrap();
        let mesh_id = AssetId([2; 16]);
        let mut meshes = MeshTable::default();
        meshes.insert_loaded(mesh_id, Path::new("hero.mesh"), mesh);
        let mut runtime = animation::Runtime::new();
        let handle = runtime.register_rig(Arc::new(rig));
        runtime.sync_scene(&[animation::SceneDescriptor::new(
            root.packed(),
            Some(handle),
            None,
        )]);
        runtime.prepare_render(0.0);
        let draws = [Draw {
            entity: mesh_entity,
            world: scene::Mat4::IDENTITY,
            model: Model::Mesh(mesh_id),
            material: scene::MaterialRef {
                index: 0,
                generation: 0,
            },
        }];
        let entries = build_skin_frame(&scene, &meshes, &runtime, &draws);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entity, mesh_entity);
        assert_eq!(entries[0].palette.len(), 2);
        let bounds = entries[0].bounds.expect("bounds");
        assert!(bounds.min[0] <= 0.0 && bounds.max[0] >= 1.0);
        assert!(bounds.min[1] <= 0.0 && bounds.max[1] >= 1.0);
    }

    #[test]
    fn animation_source_edits_validate_before_the_file_is_replaced() {
        let root =
            std::env::temp_dir().join(format!("anchor-app-anim-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("animation")).unwrap();
        let rig = root.join("animation/hero.rig.ron");
        let clip = root.join("animation/run.anim.ron");
        std::fs::write(&rig, RIG).unwrap();
        std::fs::write(&clip, CLIP).unwrap();
        let before = std::fs::read_to_string(&clip).unwrap();
        let mut document = asset::animation::load_clip(&clip).unwrap();
        document.duration = 0.0;
        assert!(super::save_animation_document(&clip, &document).is_err());
        assert_eq!(std::fs::read_to_string(&clip).unwrap(), before);

        let mut document = asset::animation::load_clip(&clip).unwrap();
        document.name = "sprint".to_string();
        super::save_animation_document(&clip, &document).unwrap();
        assert_eq!(
            asset::animation::load_clip(&clip).unwrap().name,
            "sprint"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compatibility_reports_missing_or_incompatible_clips() {
        let mut table = AnimationTable::default();
        let rig_id = AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
        let clip_id = AssetId::parse("22222222-2222-4222-8222-222222222222").unwrap();
        assert!(table.compatibility(rig_id, None).is_err());
        let mut runtime = animation::Runtime::new();
        let mut sync = AnimationSync::new();
        let rig = Rig::from_joints(
            "hero",
            vec![animation::RigJoint {
                name: "root".into(),
                parent: None,
                rest: animation::Transform::IDENTITY,
            }],
        )
        .unwrap();
        let rig = Arc::new(rig);
        let handle = runtime.register_rig(Arc::clone(&rig));
        sync.register_rig(rig_id, handle);
        table.rigs.insert(rig_id, rig);
        assert!(table.compatibility(rig_id, Some(clip_id)).is_err());
    }

    fn assert_mat_approx(actual: animation::Mat4, expected: animation::Mat4, eps: f32) {
        for col in 0..4 {
            for row in 0..4 {
                let a = actual.cols[col][row];
                let b = expected.cols[col][row];
                assert!(
                    (a - b).abs() <= eps,
                    "column {col} row {row}: {a} vs {b}\n{actual:?}\n{expected:?}"
                );
            }
        }
    }

    #[test]
    fn joint_attachment_follows_interpolated_joint_and_entity_motion() {
        let rig = Arc::new(
            Rig::from_joints(
                "hero",
                vec![
                    animation::RigJoint {
                        name: "root".into(),
                        parent: None,
                        rest: animation::Transform::IDENTITY,
                    },
                    animation::RigJoint {
                        name: "child".into(),
                        parent: Some("root".into()),
                        rest: animation::Transform {
                            translation: animation::Vec3::new(0.0, 1.0, 0.0),
                            ..animation::Transform::IDENTITY
                        },
                    },
                ],
            )
            .unwrap(),
        );
        let document = animation::ClipDocument {
            version: 1,
            guid: "22222222-2222-4222-8222-222222222222".to_string(),
            name: "move".to_string(),
            rig: "hero.rig.ron".to_string(),
            duration: 0.5,
            looping: animation::Looping::Loop,
            root_motion: animation::RootMotionMode::None,
            additive: false,
            additive_reference: None,
            bake: animation::BakeDocument::default(),
            events: Vec::new(),
            tracks: vec![animation::TrackDocument {
                joint: "child".to_string(),
                translation: animation::ChannelDocument {
                    interpolation: animation::InterpolationDocument::Linear,
                    keys: vec![
                        animation::VectorKeyDocument {
                            time: 0.0,
                            value: [0.0, 1.0, 0.0],
                        },
                        animation::VectorKeyDocument {
                            time: 0.5,
                            value: [0.0, 2.0, 0.0],
                        },
                    ],
                },
                rotation: animation::RotationChannelDocument::default(),
                scale: animation::VectorChannelDocument::default(),
            }],
        };
        let clip = Arc::new(document.cook(&rig).unwrap().clip);
        let mut scene = Scene::new();
        let animator_entity = scene.spawn();
        scene
            .set_local_position(animator_entity, scene::Vec3::new(10.0, 0.0, 0.0))
            .unwrap();
        scene
            .set_local_rotation(
                animator_entity,
                scene::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            )
            .unwrap();
        scene
            .insert(
                animator_entity,
                scene::Animator {
                    rig: AssetId([1; 16]),
                    ..scene::Animator::default()
                },
            )
            .unwrap();
        let attachment = scene.spawn_child(animator_entity).unwrap();
        scene
            .insert(
                attachment,
                scene::JointAttachment {
                    animator: None,
                    joint: "child".to_string(),
                    translation: scene::Vec3::new(0.0, 0.0, 1.0),
                    rotation: scene::Quat::IDENTITY,
                    scale: scene::Vec3::ONE,
                },
            )
            .unwrap();
        scene.update();
        assert_eq!(scene.world(attachment).unwrap().w_axis.x, 10.0);

        let mut runtime = animation::Runtime::new();
        let rig_handle = runtime.register_rig(Arc::clone(&rig));
        let clip_handle = runtime.register_clip(clip);
        runtime.sync_scene(&[animation::SceneDescriptor::new(
            animator_entity.packed(),
            Some(rig_handle),
            Some(clip_handle),
        )]);
        runtime.step_tick(0).unwrap();
        let offset = animation::local_matrix(&animation::Transform {
            translation: animation::Vec3::new(0.0, 0.0, 1.0),
            rotation: animation::Quat::IDENTITY,
            scale: animation::Vec3::ONE,
        });
        let world_start = prepare_and_read_attachment(
            &mut scene,
            &mut runtime,
            0.0,
            attachment,
            animator_entity,
            offset,
        )
        .to_glam();
        let world_mid = prepare_and_read_attachment(
            &mut scene,
            &mut runtime,
            0.5,
            attachment,
            animator_entity,
            offset,
        )
        .to_glam();
        assert!(
            (world_mid.w_axis.y - world_start.w_axis.y).abs() > 1e-4,
            "attachment must interpolate with the pose"
        );

        // Move and rotate the animator entity: the attachment follows through world space.
        scene
            .set_local_position(animator_entity, scene::Vec3::new(20.0, 5.0, 0.0))
            .unwrap();
        scene
            .set_local_rotation(animator_entity, scene::Quat::IDENTITY)
            .unwrap();
        scene.update();
        let moved = prepare_and_read_attachment(
            &mut scene,
            &mut runtime,
            0.5,
            attachment,
            animator_entity,
            offset,
        )
        .to_glam();
        assert!((moved.w_axis.x - 20.0).abs() < 1e-4);
        assert!((moved.w_axis.y - 5.0).abs() > 1.0);
    }

    fn prepare_and_read_attachment(
        scene: &mut Scene,
        runtime: &mut animation::Runtime,
        alpha: f32,
        attachment: scene::Entity,
        animator_entity: scene::Entity,
        offset: animation::Mat4,
    ) -> animation::Mat4 {
        runtime.prepare_render(alpha);
        let update = super::update_joint_attachments(scene, runtime);
        assert!(update.warning.is_none(), "{:?}", update.warning);
        scene.update();
        let instance = runtime
            .instance_for_entity(animator_entity.packed())
            .unwrap();
        let model = instance.render_model_matrix(1).unwrap();
        let expected = animation::Mat4::from_glam(scene.world(animator_entity).unwrap())
            .mul(model)
            .mul(offset);
        let actual = animation::Mat4::from_glam(scene.world(attachment).unwrap());
        assert_mat_approx(actual, expected, 1e-4);
        actual
    }

    #[test]
    fn missing_clip_is_a_status_not_a_scene_open_failure() {
        let root = std::env::temp_dir().join(format!("anchor-app-anim-miss-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("animation")).unwrap();
        let rig = root.join("animation/hero.rig.ron");
        std::fs::write(&rig, RIG).unwrap();
        let rig_id = AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
        let clip_id = AssetId::parse("33333333-3333-4333-8333-333333333333").unwrap();
        let mut table = AnimationTable::default();
        let mut runtime = animation::Runtime::new();
        let mut sync = AnimationSync::new();
        table.scene_changed(
            [(rig_id, rig)].into_iter().collect(),
            [(clip_id, root.join("animation/missing.anim.ron"))]
                .into_iter()
                .collect(),
            &mut runtime,
            &mut sync,
        );
        assert!(table.take_status().is_some());
        assert!(sync.rig_handle(rig_id).is_some());
        assert!(sync.clip_handle(clip_id).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_rig_leaves_the_animator_inert_with_a_status() {
        let root = std::env::temp_dir().join(format!("anchor-app-anim-rigmiss-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("animation")).unwrap();
        let rig_id = AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
        let mut table = AnimationTable::default();
        let mut runtime = animation::Runtime::new();
        let mut sync = AnimationSync::new();
        table.scene_changed(
            [(rig_id, root.join("animation/missing.rig.ron"))].into_iter().collect(),
            HashMap::new(),
            &mut runtime,
            &mut sync,
        );
        assert!(table.take_status().is_some());
        assert!(sync.rig_handle(rig_id).is_none());

        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                scene::Animator {
                    rig: rig_id,
                    ..scene::Animator::default()
                },
            )
            .unwrap();
        scene.update();
        sync.sync_scene_and_step(0, &scene.tick_access(), None, &mut runtime);
        assert_eq!(sync.missing_assets().0, 1);
        assert_eq!(runtime.active_count(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupted_cooked_files_are_reported_and_rebuilt_on_next_ensure() {
        let root = std::env::temp_dir().join(format!("anchor-app-anim-corrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("animation")).unwrap();
        let rig = root.join("animation/hero.rig.ron");
        let clip = root.join("animation/run.anim.ron");
        std::fs::write(&rig, RIG).unwrap();
        std::fs::write(&clip, CLIP).unwrap();

        let cooked_rig = asset::rig::ensure_cooked(&rig).unwrap();
        std::fs::write(&cooked_rig.rig, b"not a RIG1 file").unwrap();
        assert!(asset::rig::load_cooked(&cooked_rig.rig).is_err());
        let recooked_rig = asset::rig::ensure_cooked(&rig).unwrap();
        assert!(recooked_rig.rebuilt);
        assert!(asset::rig::load_cooked(&recooked_rig.rig).is_ok());

        let cooked_clip = asset::animation::ensure_cooked(&clip).unwrap();
        std::fs::write(&cooked_clip.anim, b"not an ANM1 file").unwrap();
        assert!(asset::animation::load_cooked(&cooked_clip.anim).is_err());
        let recooked_clip = asset::animation::ensure_cooked(&clip).unwrap();
        assert!(recooked_clip.rebuilt);
        assert!(asset::animation::load_cooked(&recooked_clip.anim).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }
}

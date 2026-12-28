use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use particles::{
    AdmissionRejection, BlendMode, CookedEffect, CpuInstanceDesc, EffectFrame, InstanceParams,
    InstanceReport, InstanceStatus, ParticleFrame, ParticleInstanceFrame, ParticleTextureId,
};
use scene::{AssetId, Entity, ParticleEmitter, Scene};

pub(crate) struct LoadedEffect {
    pub effect: Arc<CookedEffect>,
    pub texture_asset: Option<AssetId>,
    pub texture: ParticleTextureId,
}

enum EffectState {
    Loaded(LoadedEffect),
    Failed(String),
}

struct Binding {
    effect: Option<AssetId>,
    instance: Option<u64>,
    status: InstanceStatus,
}

#[derive(Default)]
pub(crate) struct ParticleTable {
    pub sources: HashMap<AssetId, PathBuf>,
    effects: HashMap<AssetId, EffectState>,
    bindings: HashMap<Entity, Binding>,
    reports: Vec<InstanceReport>,
    status: Option<String>,
    scratch_entities: Vec<(Entity, ParticleEmitter)>,
    scratch_effect_indices: Vec<u32>,
    scratch_stale: Vec<Entity>,
    gpu_colliders: particles::ColliderSnapshot,
}

impl ParticleTable {
    pub fn note(&mut self, message: String) {
        if self.status.is_none() {
            self.status = Some(message);
        }
    }

    pub fn take_status(&mut self) -> Option<String> {
        self.status.take()
    }

    pub fn files(&self) -> Vec<(AssetId, PathBuf)> {
        self.sources
            .iter()
            .map(|(id, path)| (*id, path.clone()))
            .collect()
    }

    pub fn clear_instances(&mut self) {
        self.bindings.clear();
        self.reports.clear();
    }

    pub fn scene_changed(
        &mut self,
        sources: HashMap<AssetId, PathBuf>,
        render: Option<&mut render::Context>,
    ) {
        if let Some(render) = render {
            for state in self.effects.values() {
                if let EffectState::Loaded(loaded) = state
                    && let Some(asset) = loaded.texture_asset
                {
                    let _ = render.release_texture(asset);
                }
            }
        }
        self.sources = sources;
        self.effects.clear();
        self.bindings.clear();
        self.reports.clear();
        self.status = None;
    }

    pub fn sync(
        &mut self,
        scene: &Scene,
        runtime: &mut game::ParticleRuntime,
        mut render: Option<&mut render::Context>,
        playing: bool,
        game_seed: u64,
    ) {
        if !playing {
            return;
        }
        let (gpu_available, gpu_capacity) = match render.as_deref() {
            Some(render) => (
                render.particle_gpu_available(),
                render.particle_gpu_capacity(),
            ),
            None => (false, 0),
        };
        runtime.configure_gpu_backend(gpu_available, gpu_capacity);
        self.scratch_entities.clear();
        for (entity, component) in scene.iter::<ParticleEmitter>() {
            self.scratch_entities.push((entity, *component));
        }
        self.scratch_entities.sort_unstable_by_key(|(entity, _)| {
            (scene.spawn_seq(*entity).unwrap_or(u64::MAX), entity.index())
        });

        // Load every referenced effect first, so deterministic classification and failures are
        // stable regardless of which pass activates the entity.
        for index in 0..self.scratch_entities.len() {
            if let Some(id) = self.scratch_entities[index].1.effect {
                self.ensure_effect(id, render.as_deref_mut());
            }
        }
        // Admission order: deterministic first, then priority descending, then scene order.
        let effects = &self.effects;
        self.scratch_entities
            .sort_unstable_by_key(|(entity, component)| {
                let (deterministic, priority) =
                    match component.effect.and_then(|id| effects.get(&id)) {
                        Some(EffectState::Loaded(loaded)) => (
                            u8::from(!loaded.effect.params.is_deterministic()),
                            std::cmp::Reverse(loaded.effect.params.priority),
                        ),
                        _ => (1, std::cmp::Reverse(0)),
                    };
                (
                    deterministic,
                    priority,
                    scene.spawn_seq(*entity).unwrap_or(u64::MAX),
                    entity.index(),
                )
            });
        for pass in 0..2 {
            for index in 0..self.scratch_entities.len() {
                let (entity, component) = self.scratch_entities[index];
                let deterministic = component
                    .effect
                    .and_then(|id| self.effects.get(&id))
                    .is_some_and(|state| match state {
                        EffectState::Loaded(loaded) => loaded.effect.params.is_deterministic(),
                        EffectState::Failed(_) => false,
                    });
                if deterministic != (pass == 0) {
                    continue;
                }
                self.sync_entity(scene, runtime, entity, component, game_seed);
            }
        }
        self.scratch_stale.clear();
        for entity in self.bindings.keys() {
            let live = scene
                .get::<ParticleEmitter>(*entity)
                .ok()
                .flatten()
                .is_some();
            if !live {
                self.scratch_stale.push(*entity);
            }
        }
        for entity in self.scratch_stale.drain(..) {
            if let Some(binding) = self.bindings.remove(&entity)
                && let Some(id) = binding.instance
            {
                runtime.remove(id);
            }
        }
        self.rebuild_reports();
    }

    fn ensure_effect(&mut self, id: AssetId, render: Option<&mut render::Context>) {
        match self.effects.get(&id) {
            Some(EffectState::Loaded(_) | EffectState::Failed(_)) => return,
            None => {}
        }
        let Some(source) = self.sources.get(&id).cloned() else {
            return;
        };
        let result = {
            let _guard = asset::lock_file_ops();
            asset::particle::ensure_cooked(&source)
                .and_then(|cooked| asset::particle::load_cooked(&cooked.ptcl))
        };
        let effect = match result {
            Ok(effect) => Arc::new(effect),
            Err(err) => {
                let message = err.to_string();
                self.note(message.clone());
                self.effects.insert(id, EffectState::Failed(message));
                return;
            }
        };
        let mut loaded = LoadedEffect {
            effect: effect.clone(),
            texture_asset: None,
            texture: ParticleTextureId::INVALID,
        };
        if let Some(render) = render {
            match load_particle_texture(render, &source, &effect) {
                Ok((asset, index)) => {
                    loaded.texture_asset = Some(asset);
                    loaded.texture = ParticleTextureId(index);
                }
                Err(_) => {
                    // A missing or unreadable texture renders through the error texture.
                }
            }
        }
        self.effects.insert(id, EffectState::Loaded(loaded));
    }

    fn sync_entity(
        &mut self,
        scene: &Scene,
        runtime: &mut game::ParticleRuntime,
        entity: Entity,
        component: ParticleEmitter,
        game_seed: u64,
    ) {
        let effect_id = component.effect;
        let loaded = effect_id.and_then(|id| match self.effects.get(&id) {
            Some(EffectState::Loaded(loaded)) => Some((id, loaded.effect.clone())),
            _ => None,
        });
        let failed = effect_id.and_then(|id| match self.effects.get(&id) {
            Some(EffectState::Failed(message)) => Some(message.clone()),
            _ => None,
        });
        let Some((id, effect)) = loaded else {
            if let Some(binding) = self.bindings.get_mut(&entity) {
                if binding.effect != effect_id
                    && let Some(instance) = binding.instance.take()
                {
                    runtime.remove(instance);
                }
                binding.effect = effect_id;
                binding.status = match effect_id {
                    None => InstanceStatus::MissingEffect,
                    Some(_) if failed.is_some() => {
                        InstanceStatus::Unsupported(failed.clone().unwrap_or_default())
                    }
                    Some(_) => InstanceStatus::MissingEffect,
                };
            } else {
                let status = match effect_id {
                    None => InstanceStatus::MissingEffect,
                    Some(_) if failed.is_some() => {
                        InstanceStatus::Unsupported(failed.clone().unwrap_or_default())
                    }
                    Some(_) => InstanceStatus::MissingEffect,
                };
                self.bindings.insert(
                    entity,
                    Binding {
                        effect: effect_id,
                        instance: None,
                        status,
                    },
                );
            }
            return;
        };
        let params = InstanceParams {
            playing: component.playing,
            tint: component.tint.to_array(),
            rate_scale: component.rate_scale,
            time_scale: component.time_scale,
            size_scale: component.size_scale,
        };
        let existing = self.bindings.get(&entity).and_then(|binding| {
            if binding.effect == Some(id) {
                binding.instance
            } else {
                None
            }
        });
        if let Some(instance_id) = existing
            && runtime.cpu.instance(instance_id).is_some()
        {
            runtime.cpu.set_instance_params(instance_id, params);
            if let Ok(world) = scene.world(entity) {
                runtime.cpu.set_instance_world(instance_id, world);
            }
            runtime
                .cpu
                .set_instance_component_seed(instance_id, component.seed);
            if let Some(binding) = self.bindings.get_mut(&entity) {
                binding.status = status_for(runtime, instance_id, component.playing);
            }
            return;
        }
        if let Some(binding) = self.bindings.get_mut(&entity)
            && let Some(old) = binding.instance.take()
        {
            runtime.remove(old);
        }
        let mut desc = CpuInstanceDesc::new(effect);
        desc.entity = Some(entity);
        desc.from_component = true;
        desc.seed = component.seed;
        desc.component_seed = component.seed;
        desc.game_seed = game_seed;
        desc.stable_order = scene
            .spawn_seq(entity)
            .unwrap_or_else(|| u64::from(entity.index()));
        desc.world = scene.world(entity).unwrap_or(scene::Mat4::IDENTITY);
        desc.playing = component.playing;
        desc.tint = component.tint.to_array();
        desc.rate_scale = component.rate_scale;
        desc.time_scale = component.time_scale;
        desc.size_scale = component.size_scale;
        let (instance, status) = match runtime.activate(desc) {
            Ok(instance_id) => (
                Some(instance_id),
                status_for(runtime, instance_id, component.playing),
            ),
            Err(AdmissionRejection::BudgetExhausted) => {
                self.note("particle: budget exhausted".to_string());
                (None, InstanceStatus::BudgetExhausted)
            }
            Err(AdmissionRejection::Unsupported) => (
                None,
                InstanceStatus::Unsupported("particle effect is not supported".to_string()),
            ),
        };
        self.bindings.insert(
            entity,
            Binding {
                effect: Some(id),
                instance,
                status,
            },
        );
    }

    fn rebuild_reports(&mut self) {
        self.reports.clear();
        for (entity, binding) in &self.bindings {
            let id = binding.instance.unwrap_or_else(|| entity.packed());
            self.reports.push(InstanceReport {
                id,
                status: binding.status.clone(),
            });
        }
        self.reports.sort_unstable_by_key(|report| report.id);
    }

    pub fn build_frame_into(
        &mut self,
        frame: &mut ParticleFrame,
        scene: &Scene,
        runtime: &game::ParticleRuntime,
        alpha: f32,
        paused: bool,
        gpu_dt: f32,
    ) {
        frame.gpu_dt = if paused {
            0.0
        } else if gpu_dt.is_finite() {
            gpu_dt.clamp(0.0, 1.0 / 30.0)
        } else {
            0.0
        };
        frame.paused = paused;
        frame.effects.clear();
        frame.instances.clear();
        frame.cpu_particles.clear();
        frame.colliders.clear();
        frame.reports.clear();
        frame.reports.extend_from_slice(&self.reports);
        self.scratch_effect_indices.clear();
        for instance in runtime.instances() {
            let guid = instance.effect.guid;
            let effect_index = match frame
                .effects
                .iter()
                .position(|entry| entry.effect.guid == guid)
            {
                Some(index) => index as u32,
                None => {
                    let texture = self
                        .effects
                        .get(&guid)
                        .and_then(|state| match state {
                            EffectState::Loaded(loaded) => Some(loaded.texture),
                            EffectState::Failed(_) => None,
                        })
                        .unwrap_or(ParticleTextureId::INVALID);
                    let index = frame.effects.len() as u32;
                    frame.effects.push(EffectFrame {
                        effect: instance.effect.clone(),
                        texture,
                    });
                    index
                }
            };
            self.scratch_effect_indices.push(effect_index);
            frame.instances.push(ParticleInstanceFrame {
                id: instance.id,
                effect_index,
                backend: instance.backend,
                playing: instance.playing,
                world: instance.world,
                seed: instance.seed,
                tint: instance.tint,
                rate_scale: instance.rate_scale,
                time_scale: instance.time_scale,
                size_scale: instance.size_scale,
                slot_start: instance.slot_start(),
                slot_capacity: instance.slot_capacity(),
            });
        }
        frame.sort_enabled = frame
            .effects
            .iter()
            .any(|entry| entry.effect.params.blend == BlendMode::Alpha.code());
        runtime.cpu.pack_into(
            alpha,
            &self.scratch_effect_indices,
            &mut frame.cpu_particles,
        );
        if frame.has_gpu_instances() {
            let mut layers = 0u32;
            for instance in runtime.instances() {
                if instance.backend.is_gpu() {
                    layers |= instance.effect.params.collision_layers;
                }
            }
            if layers != 0 && self.gpu_colliders.rebuild_from_scene(scene, layers).is_ok() {
                std::mem::swap(&mut frame.colliders, &mut self.gpu_colliders);
            }
        }
    }
}

fn status_for(runtime: &game::ParticleRuntime, instance_id: u64, playing: bool) -> InstanceStatus {
    let Some(instance) = runtime.cpu.instance(instance_id) else {
        return InstanceStatus::MissingEffect;
    };
    if let Some(reason) = instance.admission.fallback_reason {
        return InstanceStatus::FallbackCpu(reason);
    }
    if !playing {
        return InstanceStatus::Paused;
    }
    InstanceStatus::Active
}

fn load_particle_texture(
    render: &mut render::Context,
    effect_source: &Path,
    effect: &CookedEffect,
) -> Result<(AssetId, u32), String> {
    let source =
        asset::particle::texture_source(effect_source, effect).map_err(|err| err.to_string())?;
    let cooked = {
        let _guard = asset::lock_file_ops();
        asset::ensure_cooked(&source).map_err(|err| err.to_string())?
    };
    let texture = render
        .request_texture(cooked.id, render::TextureClass::Color, &cooked.ktx2)
        .map_err(|err| err.to_string())?;
    let index = render
        .texture_index(texture)
        .map_err(|err| err.to_string())?;
    Ok((cooked.id, index))
}

#[cfg(test)]
mod tests {
    use super::*;
    use game::ParticleRuntime;
    use particles::{ParticleFrame, ParticleTextureId};
    use scene::{ParticleEmitter, Scene};

    const EFFECT: &str = r#"(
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
            color: [(0.0, [1.0, 1.0, 1.0, 1.0])],
            rotation: (0.0, 0.0),
            frame: random,
            modules: [],
            events: []
        )]
    )"#;

    #[test]
    fn scene_emitter_is_activated_stepped_and_packed_for_the_common_renderer() {
        let root =
            std::env::temp_dir().join(format!("anchor-app-particles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let effect_path = root.join("smoke.particle.ron");
        std::fs::write(&effect_path, EFFECT).unwrap();
        let id = AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();

        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                ParticleEmitter {
                    effect: Some(id),
                    seed: 3,
                    ..ParticleEmitter::default()
                },
            )
            .unwrap();
        scene.update();

        let mut table = ParticleTable::default();
        table.sources.insert(id, effect_path);
        let mut runtime = ParticleRuntime::new();
        table.sync(&scene, &mut runtime, None, true, 7);
        assert_eq!(runtime.instances().len(), 1);
        let report = &table.reports[0];
        assert_eq!(
            report.status,
            InstanceStatus::FallbackCpu("gpu_unavailable")
        );

        {
            let access = scene.tick_access();
            runtime.step_tick(0, &access);
        }
        let mut frame = ParticleFrame::default();
        table.build_frame_into(&mut frame, &scene, &runtime, 1.0, false, 1.0 / 64.0);
        assert_eq!(frame.effects.len(), 1);
        assert_eq!(frame.effects[0].texture, ParticleTextureId::INVALID);
        assert_eq!(frame.instances.len(), 1);
        assert_eq!(frame.cpu_particles.len(), 4);
        assert!(frame.sort_enabled);

        // Pausing the component stops emission and movement but keeps the last state visible.
        let mut component = *scene.get::<ParticleEmitter>(entity).unwrap().unwrap();
        component.playing = false;
        scene.insert(entity, component).unwrap();
        scene.update();
        let before = frame.cpu_particles.clone();
        table.sync(&scene, &mut runtime, None, true, 7);
        {
            let access = scene.tick_access();
            runtime.step_tick(1, &access);
        }
        table.build_frame_into(&mut frame, &scene, &runtime, 1.0, false, 1.0 / 64.0);
        assert_eq!(frame.cpu_particles, before);

        // An effect that fails to parse leaves the emitter inert with a diagnostic status.
        std::fs::write(root.join("broken.particle.ron"), "not ron").unwrap();
        let broken_id = AssetId::parse("22222222-2222-4222-8222-222222222222").unwrap();
        table
            .sources
            .insert(broken_id, root.join("broken.particle.ron"));
        let broken = scene.spawn();
        scene
            .insert(
                broken,
                ParticleEmitter {
                    effect: Some(broken_id),
                    ..ParticleEmitter::default()
                },
            )
            .unwrap();
        scene.update();
        table.sync(&scene, &mut runtime, None, true, 7);
        assert!(table.reports.iter().any(|report| matches!(
            &report.status,
            InstanceStatus::Unsupported(message) if !message.is_empty()
        )));
        let _ = std::fs::remove_dir_all(&root);
    }
}

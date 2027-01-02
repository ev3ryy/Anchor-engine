use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use scene::{Mat4, Vec3};
use particles::{
    AdmissionRejection, BlendMode, CookedEffect, CpuInstanceDesc, EffectFrame, InstanceParams,
    InstanceReport, InstanceStatus, ParticleFrame, ParticleInstanceFrame, ParticleTextureId,
};
use scene::{AssetId, Entity, ParticleEmitter, Scene};
use script::ParticleCommand;

pub(crate) struct LoadedEffect {
    pub effect: Arc<CookedEffect>,
    pub texture_asset: Option<AssetId>,
    pub texture: ParticleTextureId,
    pub stamp: SourceStamp,
    pub texture_source: Option<PathBuf>,
    pub texture_stamp: Option<SourceStamp>,
    pub version: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SourceStamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl SourceStamp {
    fn read(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Ok(meta) => Self {
                modified: meta.modified().ok(),
                len: meta.len(),
            },
            Err(_) => Self::default(),
        }
    }
}

enum EffectState {
    Loaded(LoadedEffect),
    Failed(String, SourceStamp),
}

struct Binding {
    effect: Option<AssetId>,
    instance: Option<u64>,
    status: InstanceStatus,
    effect_version: u64,
}

struct ScriptInstance {
    instance: Option<u64>,
    parent: Option<Entity>,
    position: Vec3,
    tint: [f32; 4],
    rate_scale: f32,
    time_scale: f32,
    size_scale: f32,
}

impl ScriptInstance {
    fn params(&self) -> InstanceParams {
        InstanceParams {
            playing: true,
            tint: self.tint,
            rate_scale: self.rate_scale,
            time_scale: self.time_scale,
            size_scale: self.size_scale,
        }
    }
}

#[derive(Default)]
pub(crate) struct ParticleTable {
    pub sources: HashMap<AssetId, PathBuf>,
    effects: HashMap<AssetId, EffectState>,
    /// One texture request per loaded `Arc<CookedEffect>`, keyed by its allocation address, so
    /// instances kept alive across a hot reload keep their old effect's texture.
    effect_textures: HashMap<usize, (Option<AssetId>, ParticleTextureId)>,
    missing_sources: HashSet<AssetId>,
    bindings: HashMap<Entity, Binding>,
    script_instances: HashMap<script::ParticleEffectId, ScriptInstance>,
    reports: Vec<InstanceReport>,
    entity_statuses: Vec<(Entity, InstanceStatus)>,
    status: Option<String>,
    scratch_entities: Vec<(Entity, ParticleEmitter)>,
    scratch_effect_indices: Vec<u32>,
    scratch_stale: Vec<Entity>,
    gpu_colliders: particles::ColliderSnapshot,
    next_version: u64,
    search_roots: Vec<PathBuf>,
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

    pub fn register_source(&mut self, id: AssetId, path: PathBuf) {
        self.sources.insert(id, path);
        self.missing_sources.remove(&id);
    }

    pub fn set_search_roots(&mut self, roots: Vec<PathBuf>) {
        self.search_roots = roots;
        self.missing_sources.clear();
    }

    pub fn apply_moves(&mut self, moved: &[(PathBuf, PathBuf)]) {
        let map: HashMap<String, PathBuf> = moved
            .iter()
            .map(|(old, new)| (asset::path_key(old), new.clone()))
            .collect();
        for path in self.sources.values_mut() {
            if let Some(new_path) = map.get(&asset::path_key(path)) {
                *path = new_path.clone();
            }
        }
        for root in &mut self.search_roots {
            if let Some(new_path) = map.get(&asset::path_key(root)) {
                *root = new_path.clone();
            }
        }
        self.missing_sources.clear();
    }

    pub fn remove_paths(&mut self, removed: &[PathBuf]) {
        let removed: HashSet<String> = removed.iter().map(|path| asset::path_key(path)).collect();
        let dropped: Vec<AssetId> = self
            .sources
            .iter()
            .filter(|(_, path)| removed.contains(&asset::path_key(path)))
            .map(|(id, _)| *id)
            .collect();
        for id in dropped {
            self.sources.remove(&id);
            self.effects.remove(&id);
            self.missing_sources.remove(&id);
        }
        self.search_roots
            .retain(|path| !removed.contains(&asset::path_key(path)));
        self.missing_sources.clear();
    }

    pub fn clear_instances(&mut self, render: Option<&mut render::Context>) {
        self.bindings.clear();
        self.script_instances.clear();
        self.reports.clear();
        self.entity_statuses.clear();
        self.prune_effect_textures(None, render);
    }

    fn insert_effect_texture(&mut self, loaded: &LoadedEffect) {
        self.effect_textures.insert(
            Arc::as_ptr(&loaded.effect) as usize,
            (loaded.texture_asset, loaded.texture),
        );
    }

    /// Drops texture requests whose effect Arc is no longer loaded or referenced by any runtime
    /// instance. Current loaded effects stay resident even without a live instance so a later
    /// Play reuses them without new requests.
    fn prune_effect_textures(
        &mut self,
        runtime: Option<&game::ParticleRuntime>,
        render: Option<&mut render::Context>,
    ) {
        let mut keep = HashSet::new();
        for state in self.effects.values() {
            if let EffectState::Loaded(loaded) = state {
                keep.insert(Arc::as_ptr(&loaded.effect) as usize);
            }
        }
        if let Some(runtime) = runtime {
            for instance in runtime.instances() {
                keep.insert(Arc::as_ptr(&instance.effect) as usize);
            }
        }
        let stale: Vec<usize> = self
            .effect_textures
            .keys()
            .copied()
            .filter(|key| !keep.contains(key))
            .collect();
        if stale.is_empty() {
            return;
        }
        let mut assets = Vec::new();
        for key in stale {
            if let Some((asset, _)) = self.effect_textures.remove(&key)
                && let Some(asset) = asset
            {
                assets.push(asset);
            }
        }
        if let Some(render) = render {
            for asset in assets {
                let _ = render.release_texture(asset);
            }
        }
    }

    /// Loads every scene-referenced effect and records which effects in the search roots are
    /// deterministic before Play starts, so script `particles.play` can reject them immediately.
    pub fn preload_effects(
        &mut self,
        scene: &Scene,
        runtime: &mut game::ParticleRuntime,
        mut render: Option<&mut render::Context>,
    ) {
        self.missing_sources.clear();
        for (_, component) in scene.iter::<ParticleEmitter>() {
            if let Some(id) = component.effect {
                self.ensure_effect(id, runtime, render.as_deref_mut());
            }
        }
        let roots = self.search_roots.clone();
        for root in roots {
            self.scan_deterministic(&root, runtime, 0);
        }
    }

    fn scan_deterministic(
        &mut self,
        directory: &Path,
        runtime: &mut game::ParticleRuntime,
        depth: usize,
    ) {
        if depth > 8 {
            return;
        }
        let Ok(listing) = std::fs::read_dir(directory) else {
            return;
        };
        let mut children: Vec<PathBuf> = listing.flatten().map(|entry| entry.path()).collect();
        children.sort();
        for path in children {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if path.is_dir() {
                if matches!(name, "cooked" | "target" | "src" | "node_modules" | ".git") {
                    continue;
                }
                self.scan_deterministic(&path, runtime, depth + 1);
                continue;
            }
            if !name.ends_with(".particle.ron") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(document) = particles::parse_effect(&text) else {
                continue;
            };
            if let Some(id) = AssetId::parse(&document.guid) {
                self.sources.entry(id).or_insert(path);
                if document.deterministic {
                    runtime.mark_deterministic_effect(id);
                }
            }
        }
    }

    pub fn scene_changed(
        &mut self,
        sources: HashMap<AssetId, PathBuf>,
        render: Option<&mut render::Context>,
    ) {
        if let Some(render) = render {
            for (asset, _) in self.effect_textures.values() {
                if let Some(asset) = asset {
                    let _ = render.release_texture(*asset);
                }
            }
        }
        self.effect_textures.clear();
        self.missing_sources.clear();
        self.sources = sources;
        self.effects.clear();
        self.bindings.clear();
        self.script_instances.clear();
        self.reports.clear();
        self.entity_statuses.clear();
        self.gpu_colliders.clear();
        self.status = None;
        self.next_version = 0;
    }

    /// Reloads one `.particle.ron` after a save/re-cook. Active instances keep their old
    /// `Arc<CookedEffect>`; the next activation picks up the new one.
    pub fn hot_reload(
        &mut self,
        path: &Path,
        runtime: &mut game::ParticleRuntime,
        mut render: Option<&mut render::Context>,
    ) -> Result<AssetId, String> {
        let text = {
            let _guard = asset::lock_file_ops();
            std::fs::read_to_string(path)
                .map_err(|err| format!("{}: {err}", path.display()))?
        };
        let document = particles::parse_effect(&text).map_err(|err| err.to_string())?;
        document.validate().map_err(|err| err.to_string())?;
        let id = AssetId::parse(&document.guid)
            .ok_or_else(|| format!("particle guid: {}", document.guid))?;
        self.sources.insert(id, path.to_path_buf());
        self.load_effect_from_path(id, path, runtime, render.as_deref_mut(), true)?;
        Ok(id)
    }

    pub fn sync(
        &mut self,
        scene: &Scene,
        game: &mut game::Game,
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
        {
            let runtime = game.particles_mut();
            runtime.configure_gpu_backend(gpu_available, gpu_capacity);
        }
        self.scratch_entities.clear();
        for (entity, component) in scene.iter::<ParticleEmitter>() {
            self.scratch_entities.push((entity, *component));
        }
        self.scratch_entities.sort_unstable_by_key(|(entity, _)| {
            (scene.spawn_seq(*entity).unwrap_or(u64::MAX), entity.index())
        });

        for index in 0..self.scratch_entities.len() {
            if let Some(id) = self.scratch_entities[index].1.effect {
                let runtime = game.particles_mut();
                self.ensure_effect(id, runtime, render.as_deref_mut());
            }
        }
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
                        EffectState::Failed(_, _) => false,
                    });
                if deterministic != (pass == 0) {
                    continue;
                }
                let runtime = game.particles_mut();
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
        let stale: Vec<Entity> = self.scratch_stale.drain(..).collect();
        for entity in stale {
            if let Some(binding) = self.bindings.remove(&entity)
                && let Some(id) = binding.instance
            {
                game.particles_mut().remove(id);
            }
        }
        self.sync_script_instances(scene, game);
        self.rebuild_reports();
        self.prune_effect_textures(Some(game.particles()), render);
    }

    /// Applies presentation commands queued by scripts this frame.
    pub fn apply_script_commands(
        &mut self,
        commands: Vec<ParticleCommand>,
        game: &mut game::Game,
        scene: &Scene,
        mut render: Option<&mut render::Context>,
    ) {
        let mut source_searches = 1usize;
        for command in commands {
            match command {
                ParticleCommand::Play {
                    effect: handle,
                    asset,
                    tint,
                    opacity,
                    rate_scale,
                    time_scale,
                    size_scale,
                    seed,
                    position,
                    parent,
                } => {
                    if self.sources.get(&asset).is_none_or(|path| !path.is_file())
                        && !self.missing_sources.contains(&asset)
                    {
                        if source_searches > 0 {
                            source_searches -= 1;
                            if let Some(path) = self.find_source(asset) {
                                self.sources.insert(asset, path);
                                self.missing_sources.remove(&asset);
                            } else {
                                self.missing_sources.insert(asset);
                            }
                        }
                    }
                    {
                        let runtime = game.particles_mut();
                        self.ensure_effect(asset, runtime, render.as_deref_mut());
                    }
                    let playing_effect = match self.effects.get(&asset) {
                        Some(EffectState::Loaded(loaded))
                            if !loaded.effect.params.is_deterministic() =>
                        {
                            Some(loaded.effect.clone())
                        }
                        _ => None,
                    };
                    let Some(effect) = playing_effect else {
                        self.note(format!(
                            "particle: effect {} is missing or deterministic",
                            asset.canonical()
                        ));
                        self.script_instances.insert(
                            handle,
                            ScriptInstance {
                                instance: None,
                                parent: None,
                                position: position.unwrap_or(Vec3::ZERO),
                                tint: [tint[0], tint[1], tint[2], opacity],
                                rate_scale,
                                time_scale,
                                size_scale,
                            },
                        );
                        continue;
                    };
                    let parent_entity = parent.and_then(|target| game.resolve_target(target));
                    let world = parent_entity
                        .and_then(|entity| scene.world(entity).ok())
                        .filter(|world| world.is_finite())
                        .unwrap_or_else(|| Mat4::from_translation(position.unwrap_or(Vec3::ZERO)));
                    let mut desc = CpuInstanceDesc::new(effect);
                    desc.seed = seed;
                    desc.component_seed = seed;
                    desc.stable_order = u64::from(handle.index());
                    desc.world = world;
                    desc.playing = true;
                    desc.tint = [tint[0], tint[1], tint[2], opacity];
                    desc.rate_scale = rate_scale;
                    desc.time_scale = time_scale;
                    desc.size_scale = size_scale;
                    let instance = match game.particles_mut().activate(desc) {
                        Ok(id) => Some(id),
                        Err(AdmissionRejection::BudgetExhausted) => {
                            self.note("particle: budget exhausted".to_string());
                            None
                        }
                        Err(AdmissionRejection::Unsupported) => {
                            self.note("particle: effect is not supported".to_string());
                            None
                        }
                    };
                    self.script_instances.insert(
                        handle,
                        ScriptInstance {
                            instance,
                            parent: parent_entity,
                            position: position.unwrap_or(Vec3::ZERO),
                            tint: [tint[0], tint[1], tint[2], opacity],
                            rate_scale,
                            time_scale,
                            size_scale,
                        },
                    );
                }
                ParticleCommand::StopAll => {
                    let ids: Vec<_> = self.script_instances.drain().collect();
                    for (_, script) in ids {
                        if let Some(id) = script.instance {
                            game.particles_mut().remove(id);
                        }
                    }
                }
                ParticleCommand::Stop { effect: handle } => {
                    if let Some(script) = self.script_instances.remove(&handle)
                        && let Some(id) = script.instance
                    {
                        game.particles_mut().remove(id);
                    }
                }
                ParticleCommand::SetParent { effect: handle, parent } => {
                    let parent = parent.and_then(|target| game.resolve_target(target));
                    let mut update = None;
                    if let Some(script) = self.script_instances.get_mut(&handle) {
                        if parent.is_none()
                            && let Some(id) = script.instance
                            && let Some(instance) = game.particles().cpu.instance(id)
                        {
                            let (_, _, translation) = instance.world.to_scale_rotation_translation();
                            script.position = translation;
                        }
                        script.parent = parent;
                        update = Some((script.instance, parent, script.position));
                    }
                    if let Some((Some(id), parent, position)) = update {
                        let world = parent
                            .and_then(|entity| scene.world(entity).ok())
                            .filter(|world| world.is_finite())
                            .unwrap_or_else(|| Mat4::from_translation(position));
                        game.particles_mut().cpu.set_instance_world(id, world);
                    }
                }
                ParticleCommand::SetPosition {
                    effect: handle,
                    position,
                } => {
                    if let Some(script) = self.script_instances.get_mut(&handle) {
                        script.parent = None;
                        script.position = position;
                        if let Some(id) = script.instance {
                            game.particles_mut()
                                .cpu
                                .set_instance_world(id, Mat4::from_translation(position));
                        }
                    }
                }
                ParticleCommand::SetTint {
                    effect: handle,
                    tint,
                    opacity,
                } => {
                    let mut update = None;
                    if let Some(script) = self.script_instances.get_mut(&handle) {
                        script.tint = [tint[0], tint[1], tint[2], opacity];
                        update = script.instance.map(|id| (id, script.params()));
                    }
                    if let Some((id, params)) = update {
                        game.particles_mut().cpu.set_instance_params(id, params);
                    }
                }
                ParticleCommand::SetRateScale {
                    effect: handle,
                    value,
                } => {
                    let mut update = None;
                    if let Some(script) = self.script_instances.get_mut(&handle) {
                        script.rate_scale = value;
                        update = script.instance.map(|id| (id, script.params()));
                    }
                    if let Some((id, params)) = update {
                        game.particles_mut().cpu.set_instance_params(id, params);
                    }
                }
                ParticleCommand::SetTimeScale {
                    effect: handle,
                    value,
                } => {
                    let mut update = None;
                    if let Some(script) = self.script_instances.get_mut(&handle) {
                        script.time_scale = value;
                        update = script.instance.map(|id| (id, script.params()));
                    }
                    if let Some((id, params)) = update {
                        game.particles_mut().cpu.set_instance_params(id, params);
                    }
                }
            }
        }
    }

    fn sync_script_instances(&mut self, scene: &Scene, game: &mut game::Game) {
        let mut remove = Vec::new();
        let handles: Vec<_> = self.script_instances.keys().copied().collect();
        for handle in handles {
            let Some(script) = self.script_instances.get_mut(&handle) else {
                continue;
            };
            if let Some(id) = script.instance {
                let finished = match game.particles().cpu.instance(id) {
                    Some(instance) => instance.is_finished(),
                    None => true,
                };
                if finished {
                    remove.push((handle, Some(id)));
                    continue;
                }
                let world = script
                    .parent
                    .and_then(|entity| scene.world(entity).ok())
                    .filter(|world| world.is_finite())
                    .unwrap_or_else(|| Mat4::from_translation(script.position));
                game.particles_mut().cpu.set_instance_world(id, world);
            }
        }
        for (handle, id) in remove {
            self.script_instances.remove(&handle);
            if let Some(id) = id {
                game.particles_mut().remove(id);
            }
            game.particle_finished(handle);
        }
    }

    fn find_source(&self, id: AssetId) -> Option<PathBuf> {
        fn walk(directory: &Path, id: AssetId, depth: usize) -> Option<PathBuf> {
            if depth > 8 {
                return None;
            }
            let listing = std::fs::read_dir(directory).ok()?;
            let mut children: Vec<PathBuf> = listing.flatten().map(|entry| entry.path()).collect();
            children.sort();
            for path in children {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                if path.is_dir() {
                    if matches!(name, "cooked" | "target" | "src" | "node_modules" | ".git") {
                        continue;
                    }
                    if let Some(found) = walk(&path, id, depth + 1) {
                        return Some(found);
                    }
                    continue;
                }
                if !name.ends_with(".particle.ron") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(document) = particles::parse_effect(&text) else {
                    continue;
                };
                if AssetId::parse(&document.guid) == Some(id) {
                    return Some(path);
                }
            }
            None
        }
        for root in &self.search_roots {
            if let Some(found) = walk(root, id, 0) {
                return Some(found);
            }
        }
        None
    }

    fn ensure_effect(
        &mut self,
        id: AssetId,
        runtime: &mut game::ParticleRuntime,
        mut render: Option<&mut render::Context>,
    ) {
        let Some(source) = self.sources.get(&id).cloned() else {
            return;
        };
        let stamp = SourceStamp::read(&source);
        let existing = match self.effects.get(&id) {
            Some(EffectState::Loaded(loaded)) => Some((
                loaded.stamp,
                loaded.texture_source.clone(),
                loaded.texture_stamp,
            )),
            Some(EffectState::Failed(_, failed_stamp)) if *failed_stamp == stamp => {
                return;
            }
            Some(EffectState::Failed(_, _)) | None => None,
        };
        let has_loaded = existing.is_some();
        if let Some((existing_stamp, texture_source, texture_stamp)) = existing.as_ref() {
            let texture_unchanged = texture_source
                .as_ref()
                .map(|path| SourceStamp::read(path))
                == *texture_stamp;
            if *existing_stamp == stamp && texture_unchanged {
                return;
            }
        }
        if has_loaded {
            if let Err(err) =
                self.load_effect_from_path(id, &source, runtime, render.as_deref_mut(), true)
            {
                self.note(err);
                if let Some(EffectState::Loaded(loaded)) = self.effects.get_mut(&id) {
                    loaded.stamp = stamp;
                    loaded.texture_stamp = loaded
                        .texture_source
                        .as_ref()
                        .map(|path| SourceStamp::read(path));
                }
            }
        } else {
            match self.load_effect_core(&source, render.as_deref_mut(), stamp, false) {
                Ok(loaded) => {
                    self.insert_effect_texture(&loaded);
                    runtime.register_effect(id, loaded.effect.clone());
                    self.effects.insert(id, EffectState::Loaded(loaded));
                    self.prune_effect_textures(Some(runtime), render);
                }
                Err(message) => {
                    self.note(message.clone());
                    self.effects
                        .insert(id, EffectState::Failed(message, stamp));
                }
            }
        }
    }

    fn load_effect_from_path(
        &mut self,
        id: AssetId,
        source: &Path,
        runtime: &mut game::ParticleRuntime,
        mut render: Option<&mut render::Context>,
        mark_reload: bool,
    ) -> Result<(), String> {
        let stamp = SourceStamp::read(source);
        let loaded = self.load_effect_core(source, render.as_deref_mut(), stamp, mark_reload)?;
        self.insert_effect_texture(&loaded);
        runtime.register_effect(id, loaded.effect.clone());
        self.effects.insert(id, EffectState::Loaded(loaded));
        self.prune_effect_textures(Some(runtime), render);
        Ok(())
    }

    fn load_effect_core(
        &mut self,
        source: &Path,
        render: Option<&mut render::Context>,
        stamp: SourceStamp,
        mark_reload: bool,
    ) -> Result<LoadedEffect, String> {
        let result = {
            let _guard = asset::lock_file_ops();
            asset::particle::ensure_cooked(source)
                .and_then(|cooked| asset::particle::load_cooked(&cooked.ptcl))
        };
        let effect = Arc::new(result.map_err(|err| err.to_string())?);
        let version = self.next_version.saturating_add(1);
        self.next_version = version;
        let texture_source = asset::particle::texture_source(source, &effect).ok();
        let texture_stamp = texture_source.as_ref().map(|path| SourceStamp::read(path));
        let mut loaded = LoadedEffect {
            effect: effect.clone(),
            texture_asset: None,
            texture: ParticleTextureId::INVALID,
            stamp,
            texture_source,
            texture_stamp,
            version,
        };
        if let Some(render) = render {
            if let Ok((asset, index)) = load_particle_texture(render, source, &effect) {
                loaded.texture_asset = Some(asset);
                loaded.texture = ParticleTextureId(index);
            }
        }
        let _ = mark_reload;
        Ok(loaded)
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
            Some(EffectState::Loaded(loaded)) => Some((id, loaded.effect.clone(), loaded.version)),
            _ => None,
        });
        let failed = effect_id.and_then(|id| match self.effects.get(&id) {
            Some(EffectState::Failed(message, _)) => Some(message.clone()),
            _ => None,
        });
        let Some((id, effect, version)) = loaded else {
            if let Some(binding) = self.bindings.get_mut(&entity) {
                if let Some(instance) = binding.instance.take() {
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
                        effect_version: 0,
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
                binding.status = if binding.effect_version != version {
                    InstanceStatus::RestartPlayRequired
                } else {
                    status_for(runtime, instance_id, component.playing)
                };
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
                effect_version: version,
            },
        );
    }

    fn rebuild_reports(&mut self) {
        self.reports.clear();
        self.entity_statuses.clear();
        for (entity, binding) in &self.bindings {
            let id = binding.instance.unwrap_or_else(|| entity.packed());
            self.reports.push(InstanceReport {
                id,
                status: binding.status.clone(),
            });
            self.entity_statuses
                .push((*entity, binding.status.clone()));
        }
        self.reports.sort_unstable_by_key(|report| report.id);
        self.entity_statuses
            .sort_unstable_by_key(|(entity, _)| entity.packed());
    }

    pub fn entity_statuses(&self) -> &[(Entity, InstanceStatus)] {
        &self.entity_statuses
    }

    pub fn entity_instances(
        &self,
        runtime: &game::ParticleRuntime,
    ) -> Vec<(Entity, Option<particles::Backend>, u32)> {
        let mut out = Vec::with_capacity(self.bindings.len());
        for (entity, binding) in &self.bindings {
            let (backend, slots) = binding
                .instance
                .and_then(|id| runtime.cpu.instance(id))
                .map(|instance| (Some(instance.backend), instance.slot_capacity()))
                .unwrap_or((None, 0));
            out.push((*entity, backend, slots));
        }
        out.sort_unstable_by_key(|(entity, _, _)| entity.packed());
        out
    }

    pub fn build_frame_into(
        &mut self,
        frame: &mut ParticleFrame,
        scene: &Scene,
        runtime: &mut game::ParticleRuntime,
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
        runtime.advance_gpu_time(frame.gpu_dt);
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
                .position(|entry| Arc::ptr_eq(&entry.effect, &instance.effect))
            {
                Some(index) => index as u32,
                None => {
                    let texture = self
                        .effect_textures
                        .get(&(Arc::as_ptr(&instance.effect) as usize))
                        .map(|(_, texture)| *texture)
                        .or_else(|| {
                            self.effects.get(&guid).and_then(|state| match state {
                                EffectState::Loaded(loaded) => Some(loaded.texture),
                                EffectState::Failed(_, _) => None,
                            })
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
        .request_texture(
            cooked.id,
            render::TextureClass::Color,
            &cooked.ktx2,
            render::TexturePolicy::Pinned,
        )
        .map_err(|err| err.to_string())?;
    let index = render
        .texture_index(texture)
        .map_err(|err| err.to_string())?;
    Ok((cooked.id, index))
}

#[cfg(test)]
mod tests {
    use super::*;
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
        table.sources.insert(id, effect_path.clone());
        let mut game = game::Game::new(&game::GameSettings::default()).unwrap();
        table.sync(&scene, &mut game, None, true, 7);
        assert_eq!(game.particles().instances().len(), 1);
        let report = &table.reports[0];
        assert_eq!(report.status, InstanceStatus::FallbackCpu("gpu_unavailable"));

        {
            let access = scene.tick_access();
            game.particles_mut().step_tick(0, &access);
        }
        let mut frame = ParticleFrame::default();
        table.build_frame_into(
            &mut frame,
            &scene,
            game.particles_mut(),
            1.0,
            false,
            1.0 / 64.0,
        );
        assert_eq!(frame.effects.len(), 1);
        assert_eq!(frame.effects[0].texture, ParticleTextureId::INVALID);
        assert_eq!(frame.instances.len(), 1);
        assert_eq!(frame.cpu_particles.len(), 4);
        assert!(frame.sort_enabled);

        let mut component = *scene.get::<ParticleEmitter>(entity).unwrap().unwrap();
        component.playing = false;
        scene.insert(entity, component).unwrap();
        scene.update();
        let before = frame.cpu_particles.clone();
        table.sync(&scene, &mut game, None, true, 7);
        {
            let access = scene.tick_access();
            game.particles_mut().step_tick(1, &access);
        }
        table.build_frame_into(
            &mut frame,
            &scene,
            game.particles_mut(),
            1.0,
            false,
            1.0 / 64.0,
        );
        assert_eq!(frame.cpu_particles, before);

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
        table.sync(&scene, &mut game, None, true, 7);
        assert!(table.reports.iter().any(|report| matches!(
            &report.status,
            InstanceStatus::Unsupported(message) if !message.is_empty()
        )));

        // Saving/recooking the effect keeps the live instance on the old version and reports
        // that a Play restart applies the new one.
        table
            .hot_reload(&effect_path, game.particles_mut(), None)
            .unwrap();
        table.sync(&scene, &mut game, None, true, 7);
        assert!(
            table
                .entity_statuses()
                .iter()
                .any(|(_, status)| *status == InstanceStatus::RestartPlayRequired)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn script_particle_commands_activate_a_visual_instance() {
        let root =
            std::env::temp_dir().join(format!("anchor-app-script-particles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let scripts = root.join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::write(
            scripts.join("fx.luau"),
            r#"
local M = {}
function M.update(world, self, dt)
    particles.play("11111111-1111-4111-8111-111111111111", {
        position = vector.create(1, 2, 3),
    })
end
return M
"#,
        )
        .unwrap();
        let effect_path = root.join("smoke.particle.ron");
        std::fs::write(&effect_path, EFFECT).unwrap();
        let id = AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();

        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                scene::Script {
                    module: "fx.luau".to_string(),
                },
            )
            .unwrap();
        scene.update();
        let mut game = game::Game::new(&game::GameSettings::default()).unwrap();
        game.set_script_root(&scripts);
        game.set_playing(true);
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            game::Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let commands = game.take_particle_commands();
        assert_eq!(commands.len(), 1, "{commands:?}");
        let mut table = ParticleTable::default();
        table.register_source(id, effect_path);
        table.apply_script_commands(commands, &mut game, &scene, None);
        table.sync(&scene, &mut game, None, true, 7);
        assert_eq!(game.particles().instances().len(), 1);
        let instance = &game.particles().instances()[0];
        assert_eq!(instance.world.w_axis.truncate(), Vec3::new(1.0, 2.0, 3.0));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lifecycle_removes_instances_releases_budget_and_applies_hot_reload_on_restart() {
        let root = std::env::temp_dir().join(format!(
            "anchor-app-particle-lifecycle-{}",
            std::process::id()
        ));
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
        table.sources.insert(id, effect_path.clone());
        let mut game = game::Game::new(&game::GameSettings::default()).unwrap();
        table.sync(&scene, &mut game, None, true, 7);
        assert_eq!(game.particles().instances().len(), 1);
        assert_eq!(game.particles().cpu.budget().cpu_used(), 16);
        let old_ptr = Arc::as_ptr(&game.particles().instances()[0].effect);

        // Removing the emitter component destroys the instance and releases its slice.
        scene.remove::<ParticleEmitter>(entity).unwrap();
        scene.update();
        table.sync(&scene, &mut game, None, true, 7);
        assert!(game.particles().instances().is_empty());
        assert_eq!(game.particles().cpu.budget().cpu_used(), 0);
        assert_eq!(game.particles().cpu.budget().gpu_used(), 0);

        // Re-adding it activates a fresh instance.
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
        table.sync(&scene, &mut game, None, true, 7);
        assert_eq!(game.particles().instances().len(), 1);

        // A hot reload swaps the catalog for new activations only.
        std::fs::write(
            &effect_path,
            EFFECT.replace("max_particles: 16", "max_particles: 20"),
        )
        .unwrap();
        table
            .hot_reload(&effect_path, game.particles_mut(), None)
            .unwrap();
        table.sync(&scene, &mut game, None, true, 7);
        let live = &game.particles().instances()[0];
        assert_eq!(
            Arc::as_ptr(&live.effect),
            old_ptr,
            "the live instance keeps its old Arc"
        );
        assert!(
            table
                .entity_statuses()
                .iter()
                .any(|(_, status)| *status == InstanceStatus::RestartPlayRequired)
        );
        let live_hash = live.effect.source_hash;
        // Restart Play: Stop clears runtime, Play re-syncs with the newly cooked effect.
        game.reset_particles();
        table.clear_instances(None);
        table.preload_effects(&scene, game.particles_mut(), None);
        table.sync(&scene, &mut game, None, true, 7);
        let restarted = &game.particles().instances()[0];
        assert_ne!(
            restarted.effect.source_hash, live_hash,
            "restart activates the new cooked effect"
        );
        assert_eq!(game.particles().cpu.budget().cpu_used(), 20);

        // Scene change clears table state and runtime instances cleanly.
        table.scene_changed(HashMap::new(), None);
        game.reset_particles();
        assert!(game.particles().instances().is_empty());
        assert_eq!(game.particles().cpu.budget().cpu_used(), 0);
        assert!(table.entity_statuses().is_empty());
        let _ = std::fs::remove_file(&effect_path);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn two_versions_of_one_guid_get_separate_frame_effects() {
        let older = Arc::new(particles::cook_text(EFFECT).unwrap());
        let newer = Arc::new(
            particles::cook_text(&EFFECT.replace("max_particles: 16", "max_particles: 20")).unwrap(),
        );
        assert_eq!(older.guid, newer.guid);
        let mut runtime = game::ParticleRuntime::new();
        runtime
            .activate(CpuInstanceDesc::new(older))
            .unwrap();
        runtime
            .activate(CpuInstanceDesc::new(newer))
            .unwrap();
        let mut table = ParticleTable::default();
        let scene = Scene::new();
        let mut frame = ParticleFrame::default();
        table.build_frame_into(&mut frame, &scene, &mut runtime, 1.0, false, 0.0);
        assert_eq!(frame.effects.len(), 2);
        assert_eq!(frame.instances.len(), 2);
        assert_ne!(frame.instances[0].effect_index, frame.instances[1].effect_index);
    }
}

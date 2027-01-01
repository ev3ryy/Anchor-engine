use std::collections::HashMap;
use std::path::{Path, PathBuf};

use window::winit::window::Window;

use crate::{App, materials, scene_io, workspace};

impl<P: game::Project> App<P> {
    pub(crate) fn init_online_assets(&mut self) {
        let Some(init) = self.online_init.take() else {
            return;
        };
        let crate::online::OnlineInit {
            session,
            loaded,
            scene_path,
        } = *init;
        if let Ok(settings) = editor::load_engine_settings(&session.engine_path) {
            self.sounds.apply_settings(&settings.audio);
        }
        self.workspace = Some(session);
        let directory = scene_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let wanted_materials = self.wanted_materials(&loaded, &directory);
        let wanted_meshes = self.wanted_meshes(&loaded, &directory);
        let wanted_particles = self.wanted_particles(&loaded, &directory);
        let wanted_sounds = self.wanted_sounds(&loaded, &directory);
        let wanted_rigs = self.wanted_rigs(&loaded, &directory);
        let wanted_animations = self.wanted_animations(&loaded, &directory);
        self.drop_unused_assets(&wanted_materials, &wanted_meshes);
        self.load_materials(&wanted_materials);
        self.load_meshes(&wanted_meshes);
        self.particles.set_search_roots(self.particle_search_roots());
        self.particles
            .scene_changed(wanted_particles, self.render.as_mut());
        self.sounds.scene_changed(wanted_sounds);
        self.game.reset_particles();
        self.game.particles_mut().clear_effects();
        self.particles.clear_instances(self.render.as_mut());
        self.animation_runtime.reset();
        self.animation_sync.clear();
        self.animation_driver.reset();
        self.animations.scene_changed(
            wanted_rigs,
            wanted_animations,
            &mut self.animation_runtime,
            &mut self.animation_sync,
        );
        if let Some(status) = self.animations.take_status() {
            eprintln!("online animation: {status}");
        }
        self.skyboxes = loaded.skyboxes;
        self.scene_guid = loaded.guid;
        self.scene_path = Some(scene_path);
    }

    pub(crate) fn save_scene(&mut self, save_as: bool) {
        let Some(path) = self.pick_save_path(save_as) else {
            return;
        };
        let _guard = asset::lock_file_ops();
        let result = if self.prefab_editing {
            scene_io::write_prefab(
                &self.scene,
                &self.scene_guid,
                &path,
                &self.prefab_node_ids,
                &self.materials.files(),
                &self.meshes.files(),
                &self.sounds.files(),
                &self.particles.files(),
                &self.animations.rig_files(),
                &self.animations.animation_files(),
                &self.skyboxes,
            )
        } else {
            scene_io::write(
                &self.scene,
                &self.scene_guid,
                &path,
                &self.materials.files(),
                &self.meshes.files(),
                &self.sounds.files(),
                &self.particles.files(),
                &self.animations.rig_files(),
                &self.animations.animation_files(),
                &self.skyboxes,
                self.view.game,
                self.loaded_document.as_ref(),
                self.prefabs.records(),
            )
        };
        match result {
            Ok(warning) => {
                self.file_status.set(match warning {
                    Some(warning) => format!("Saved {} ({warning})", path.display()),
                    None => format!("Saved {}", path.display()),
                });
                self.scene_path = Some(path);
            }
            Err(err) => {
                eprintln!("failed to save scene: {err}");
                self.file_status.set(format!("Save failed: {err}"));
            }
        }
    }

    pub(crate) fn create_prefab_from_selection(&mut self, entity: scene::Entity) {
        if self.scene.local(entity).is_err() {
            return;
        }
        let folder = match self.workspace.as_ref() {
            Some(session) => session.assets.clone(),
            None => self
                .scene_path
                .as_ref()
                .and_then(|path| path.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from(".")),
        };
        if let Err(err) = std::fs::create_dir_all(&folder) {
            self.file_status
                .set(format!("prefab folder {}: {err}", folder.display()));
            return;
        }
        let mut reserved = std::collections::HashSet::new();
        let path = asset::unique_name(&folder, "new_prefab", ".prefab.ron", &mut reserved);
        let guid = asset::new_guid();
        let built = asset::scene_subtree_to_document_with_lookup(
            &self.scene,
            entity,
            &guid,
            |_| None,
        );
        let (mut document, mapping) = match built {
            Ok(value) => value,
            Err(err) => {
                self.file_status.set(format!("Prefab failed: {err}"));
                return;
            }
        };
        if let Some(root) = document.nodes.iter_mut().find(|node| node.parent.is_none()) {
            root.transform = Default::default();
        }
        let fill = |table: &mut std::collections::BTreeMap<String, String>,
                    files: &[(scene::AssetId, PathBuf)]| {
            for (id, file) in files {
                let stored = asset::scene_material_path(file, &path).0;
                table.insert(id.canonical(), stored);
            }
        };
        let materials = self.materials.files();
        let meshes = self.meshes.files();
        let sounds = self.sounds.files();
        let particles = self.particles.files();
        let rigs = self.animations.rig_files();
        let animations = self.animations.animation_files();
        fill(&mut document.materials, &materials);
        fill(&mut document.meshes, &meshes);
        fill(&mut document.sounds, &sounds);
        fill(&mut document.particles, &particles);
        fill(&mut document.rigs, &rigs);
        fill(&mut document.animations, &animations);
        if let Err(err) = asset::validate_prefab(&document) {
            self.file_status.set(format!("Prefab failed: {err}"));
            return;
        }
        let text = match asset::format_document(&document) {
            Ok(text) => text,
            Err(err) => {
                self.file_status.set(format!("Prefab failed: {err}"));
                return;
            }
        };
        if let Err(err) = asset::write_atomic(&path, text.as_bytes()) {
            self.file_status.set(format!("Prefab failed: {err}"));
            return;
        }
        let absolute = asset::lexical_absolute(&path);
        self.prefabs.insert(editor::PrefabInstanceRecord {
            root: entity,
            source_path: absolute,
            nodes: mapping,
        });
        self.file_status
            .set(format!("Created prefab {}", path.display()));
    }

    pub(crate) fn import_model(&mut self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let Some(source) = model_dialog(window).pick_file() else {
            return;
        };
        let Some(output) = rfd::FileDialog::new()
            .set_parent(window)
            .set_title("Import into folder")
            .pick_folder()
        else {
            return;
        };
        let generation = self.session_generation;
        self.file_status
            .set(format!("Importing {}…", source.display()));
        self.submit_asset_job(crate::jobs::Job::ImportGltf {
            generation,
            source,
            folder: output,
        });
    }

    pub(crate) fn open_scene(&mut self) {
        let Some(path) = self.pick_open_path() else {
            return;
        };
        self.open_scene_at(path);
    }

    pub(crate) fn open_scene_at(&mut self, path: PathBuf) {
        let _frame = profile::frame!("open scene");
        profile::message(&path.display().to_string());
        let started = std::time::Instant::now();
        let read = {
            let _guard = asset::lock_file_ops();
            scene_io::read(&path)
        };
        match read {
            Ok(loaded) => {
                let parsed = started.elapsed();
                let skipped = loaded.warnings.len();
                self.release_skybox();
                let directory = path.parent().unwrap_or_else(|| Path::new("."));
                let wanted_materials = self.wanted_materials(&loaded, directory);
                let wanted_meshes = self.wanted_meshes(&loaded, directory);
                let wanted_sounds = self.wanted_sounds(&loaded, directory);
                let wanted_particles = self.wanted_particles(&loaded, directory);
                let wanted_rigs = self.wanted_rigs(&loaded, directory);
                let wanted_animations = self.wanted_animations(&loaded, directory);
                self.particles.set_search_roots(self.particle_search_roots());
                self.drop_unused_assets(&wanted_materials, &wanted_meshes);
                self.load_materials(&wanted_materials);
                self.load_meshes(&wanted_meshes);
                self.sounds.scene_changed(wanted_sounds);
                self.particles
                    .scene_changed(wanted_particles, self.render.as_mut());
                self.animation_runtime.reset();
                self.animation_sync.clear();
                self.animation_driver.reset();
                self.animation_restart_required = false;
                self.animations.scene_changed(
                    wanted_rigs,
                    wanted_animations,
                    &mut self.animation_runtime,
                    &mut self.animation_sync,
                );
                let animation_status = self.animations.take_status();
                let assets = started.elapsed().saturating_sub(parsed);
                let texture_count = {
                    let _guard = asset::lock_file_ops();
                    self.recook_textures(&loaded.materials)
                };
                self.skyboxes = loaded.skyboxes;
                self.prefabs.clear();
                for binding in &loaded.prefab_bindings {
                    self.prefabs.insert(editor::PrefabInstanceRecord {
                        root: binding.root,
                        source_path: binding.source_path.clone(),
                        nodes: binding.nodes.clone(),
                    });
                }
                self.prefab_editing = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(".prefab.ron"));
                self.prefab_node_ids = loaded
                    .node_entities
                    .iter()
                    .map(|(id, entity)| (*entity, *id))
                    .collect();
                self.scene = loaded.scene;
                self.scene_guid = loaded.guid;
                self.scene_path = Some(path.clone());
                self.loaded_document = Some(loaded.document);
                self.playback.reset();
                self.hud.reset();
                self.game.set_script_root(&self.script_root(directory));
                self.game.stop(&mut self.scene);
                self.game.particles_mut().clear_effects();
                self.view.game = loaded.game_camera;
                if let Some(physics) = self.physics.as_mut() {
                    physics.clear();
                }
                if let Some(editor) = self.editor.as_mut() {
                    editor.clear_selection();
                    editor.clear_history();
                }
                self.scene.update();
                let elapsed = started.elapsed();
                eprintln!(
                    "open {} in {elapsed:?} (parse {parsed:?}, assets {assets:?}, {texture_count} textures)",
                    path.display()
                );
                let opened = match skipped {
                    0 => format!("Opened {} ({elapsed:.1?})", path.display()),
                    skipped => format!(
                        "Opened {} ({elapsed:.1?}, {skipped} component(s) skipped)",
                        path.display()
                    ),
                };
                self.file_status.set(opened);
                if let Some(status) = animation_status {
                    self.game_status.set(status);
                }
            }
            Err(err) => {
                eprintln!("failed to open scene: {err}");
                self.file_status.set(format!("Open failed: {err}"));
            }
        }
    }

    /// Script folder for a scene: the project's, or `<scene folder>/scripts` without one.
    fn script_root(&self, scene_directory: &Path) -> PathBuf {
        match self.workspace.as_ref() {
            Some(session) => session.scripts.clone(),
            None => scene_directory.join(workspace::DEFAULT_SCRIPTS),
        }
    }

    /// Roots an asset path stored in a scene may resolve against: the scene's folder first, then
    /// the project's asset folder.
    fn asset_roots(&self, scene_directory: &Path) -> Vec<PathBuf> {
        let mut roots = vec![scene_directory.to_path_buf()];
        if let Some(session) = self.workspace.as_ref() {
            roots.push(session.assets.clone());
        }
        roots
    }

    fn wanted_materials(
        &mut self,
        loaded: &scene_io::Loaded,
        directory: &Path,
    ) -> HashMap<scene::AssetId, PathBuf> {
        let mut wanted = HashMap::new();
        let roots = self.asset_roots(directory);
        let roots: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
        for (guid, stored) in &loaded.materials {
            let Some(id) = scene::AssetId::parse(guid) else {
                self.materials.note(format!("asset guid: {guid}"));
                continue;
            };
            wanted.insert(id, asset::resolve_stored_in(stored, &roots));
        }
        wanted
    }

    fn wanted_meshes(
        &mut self,
        loaded: &scene_io::Loaded,
        directory: &Path,
    ) -> HashMap<scene::AssetId, PathBuf> {
        let mut wanted = HashMap::new();
        let roots = self.asset_roots(directory);
        let roots: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
        for (guid, stored) in &loaded.meshes {
            let Some(id) = scene::AssetId::parse(guid) else {
                self.file_status.set(format!("mesh guid: {guid}"));
                continue;
            };
            wanted.insert(id, asset::resolve_stored_in(stored, &roots));
        }
        wanted
    }

    fn wanted_particles(
        &mut self,
        loaded: &scene_io::Loaded,
        directory: &Path,
    ) -> HashMap<scene::AssetId, PathBuf> {
        let mut wanted = HashMap::new();
        let roots = self.asset_roots(directory);
        let roots: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
        for (guid, stored) in &loaded.particles {
            let Some(id) = scene::AssetId::parse(guid) else {
                self.file_status.set(format!("particle guid: {guid}"));
                continue;
            };
            wanted.insert(id, asset::resolve_stored_in(stored, &roots));
        }
        wanted
    }

    fn wanted_rigs(
        &mut self,
        loaded: &scene_io::Loaded,
        directory: &Path,
    ) -> HashMap<scene::AssetId, PathBuf> {
        let mut wanted = HashMap::new();
        let roots = self.asset_roots(directory);
        let roots: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
        for (guid, stored) in &loaded.rigs {
            let Some(id) = scene::AssetId::parse(guid) else {
                self.file_status.set(format!("rig guid: {guid}"));
                continue;
            };
            wanted.insert(id, asset::resolve_stored_in(stored, &roots));
        }
        wanted
    }

    fn wanted_animations(
        &mut self,
        loaded: &scene_io::Loaded,
        directory: &Path,
    ) -> HashMap<scene::AssetId, PathBuf> {
        let mut wanted = HashMap::new();
        let roots = self.asset_roots(directory);
        let roots: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
        for (guid, stored) in &loaded.animations {
            let Some(id) = scene::AssetId::parse(guid) else {
                self.file_status.set(format!("animation guid: {guid}"));
                continue;
            };
            wanted.insert(id, asset::resolve_stored_in(stored, &roots));
        }
        wanted
    }

    fn wanted_sounds(
        &mut self,
        loaded: &scene_io::Loaded,
        directory: &Path,
    ) -> HashMap<scene::AssetId, PathBuf> {
        let mut wanted = self
            .project_roots()
            .map(|roots| crate::sounds::scan_sources(&roots))
            .unwrap_or_default();
        let roots = self.asset_roots(directory);
        for (guid, stored) in &loaded.sounds {
            let Some(id) = scene::AssetId::parse(guid) else {
                self.file_status.set(format!("audio guid: {guid}"));
                continue;
            };
            match crate::sounds::resolve_scene_sound_path(stored, &roots) {
                Ok(resolved) => {
                    wanted.insert(id, resolved);
                }
                Err(message) => self.file_status.set(message),
            }
        }
        wanted
    }

    fn drop_unused_assets(
        &mut self,
        materials: &HashMap<scene::AssetId, PathBuf>,
        meshes: &HashMap<scene::AssetId, PathBuf>,
    ) {
        let dropped_materials = self.materials.retain(|id, entry| {
            materials
                .get(&id)
                .is_some_and(|path| asset::path_key(&entry.path) == asset::path_key(path))
        });
        for id in dropped_materials {
            materials::release_slot_for(self.render.as_mut(), self.gpu.remove(&id));
        }
        let dropped_meshes = self.meshes.retain(|id, entry| {
            meshes
                .get(&id)
                .is_some_and(|path| asset::path_key(&entry.path) == asset::path_key(path))
        });
        if let Some(render) = self.render.as_mut() {
            for id in dropped_meshes {
                render.free_mesh(id);
            }
        }
    }

    fn load_materials(&mut self, wanted: &HashMap<scene::AssetId, PathBuf>) {
        use rayon::prelude::*;
        let jobs: Vec<_> = wanted
            .iter()
            .filter(|(id, path)| !self.materials.path_matches(**id, path))
            .map(|(id, path)| (*id, path.clone()))
            .collect();
        let results: Vec<_> = jobs
            .into_par_iter()
            .map(|(id, absolute)| {
                let _fiber = profile::enter_fiber();
                let _span = profile::span!("load_material", profile::COLOR_ASSET);
                match asset::load_material(&absolute) {
                    Ok(document) => Ok((id, absolute, document)),
                    Err(err) => Err((id, absolute, err.to_string())),
                }
            })
            .collect();
        for result in results {
            match result {
                Ok((id, absolute, document)) => {
                    self.materials.insert_loaded_doc(id, &absolute, document);
                }
                Err((id, absolute, err)) => {
                    self.materials.insert_failed(id, &absolute, err);
                }
            }
        }
    }

    fn load_meshes(&mut self, wanted: &HashMap<scene::AssetId, PathBuf>) {
        use rayon::prelude::*;
        let jobs: Vec<_> = wanted
            .iter()
            .filter(|(id, path)| !self.meshes.path_matches(**id, path))
            .map(|(id, path)| (*id, path.clone()))
            .collect();
        let results: Vec<_> = jobs
            .into_par_iter()
            .map(|(id, absolute)| {
                let _fiber = profile::enter_fiber();
                let _span = profile::span!("read_mesh", profile::COLOR_ASSET);
                match asset::read_mesh(&absolute) {
                    Ok(data) => Ok((id, absolute, data)),
                    Err(err) => Err((id, err.to_string())),
                }
            })
            .collect();
        for result in results {
            match result {
                Ok((id, absolute, data)) => self.meshes.insert_loaded(id, &absolute, data),
                Err((id, err)) => {
                    self.file_status
                        .set(format!("mesh {}: {err}", id.canonical()));
                }
            }
        }
    }

    fn recook_textures(
        &mut self,
        _stored_materials: &std::collections::BTreeMap<String, String>,
    ) -> usize {
        use rayon::prelude::*;
        let textures = self.materials.texture_sources();
        textures
            .par_iter()
            .filter(|source| {
                let _fiber = profile::enter_fiber();
                let _span = profile::span!("cook", profile::COLOR_ASSET);
                asset::ensure_cooked(source)
                    .map(|cooked| cooked.rebuilt)
                    .unwrap_or(false)
            })
            .count()
    }

    // ---- asset browser ---------------------------------------------------

    pub(crate) fn open_asset(&mut self, path: PathBuf, kind: editor::browser::AssetKind) {
        use editor::browser::AssetKind;
        match kind {
            AssetKind::Scene | AssetKind::Prefab => self.open_scene_at(path),
            AssetKind::Model => self.import_gltf(&path),
            AssetKind::Script => {
                if let Err(err) = editor::shell::open(&path) {
                    self.file_status.set(err);
                }
            }
            // Material, texture and audio assets open in the browser's preview pane.
            AssetKind::Material
            | AssetKind::Texture
            | AssetKind::Hdri
            | AssetKind::Audio
            | AssetKind::Particle
            | AssetKind::Mesh
            | AssetKind::Rig
            | AssetKind::Animation => {}
        }
    }

    fn import_gltf(&mut self, source: &Path) {
        let Some(folder) = source.parent().map(Path::to_path_buf) else {
            return;
        };
        let generation = self.session_generation;
        self.file_status
            .set(format!("Importing {}…", source.display()));
        self.submit_asset_job(crate::jobs::Job::ImportGltf {
            generation,
            source: source.to_path_buf(),
            folder,
        });
    }

    /// Re-cooks one texture and refreshes every material that names it.
    pub(crate) fn recook_texture(&mut self, path: &Path) {
        let generation = self.session_generation;
        self.file_status.set(format!("Cooking {}…", path.display()));
        self.submit_asset_job(crate::jobs::Job::Recook {
            generation,
            path: path.to_path_buf(),
        });
    }

    /// Loads a mesh file and puts it on `entity`, so a browser drop or a model choice has a body.
    pub(crate) fn assign_mesh(&mut self, entity: scene::Entity, id: scene::AssetId, path: PathBuf) {
        let generation = self.session_generation;
        self.submit_asset_job(crate::jobs::Job::ReadMesh {
            generation,
            entity,
            id,
            path,
        });
    }

    /// Copies dropped files into `folder`, cooks images, and reports one line.
    pub(crate) fn import_files(&mut self, paths: &[PathBuf], folder: &Path) {
        let Some(roots) = self.project_roots() else {
            self.file_status.set("Import failed: no project is open");
            return;
        };
        let generation = self.session_generation;
        self.file_status
            .set(format!("Importing {} file(s)…", paths.len()));
        self.submit_asset_job(crate::jobs::Job::ImportFiles {
            generation,
            roots,
            paths: paths.to_vec(),
            folder: folder.to_path_buf(),
        });
    }

    /// Applies the browser's asset requests after the frame's UI is drawn.
    pub(crate) fn apply_browser_requests(&mut self, requests: Vec<editor::browser::Request>) {
        for request in requests {
            match request {
                editor::browser::Request::Move { plans } => {
                    self.apply_asset_moves(plans);
                }
                editor::browser::Request::Delete { paths } => {
                    self.delete_assets(paths);
                }
                editor::browser::Request::Import { paths, folder } => {
                    self.import_files(&paths, &folder);
                }
                editor::browser::Request::CreateFolder { parent } => {
                    let Some(roots) = self.project_roots() else {
                        self.file_status
                            .set("Create folder failed: no project is open");
                        continue;
                    };
                    match crate::jobs::create_folder(&roots, &parent) {
                        Ok(path) => {
                            if let Some(editor) = self.editor.as_mut() {
                                editor.refresh_assets();
                            }
                            self.file_status.set(format!("Created {}", path.display()));
                        }
                        Err(err) => self.file_status.set(format!("Create folder failed: {err}")),
                    }
                }
                editor::browser::Request::CreateAsset { folder, kind } => {
                    let Some(roots) = self.project_roots() else {
                        self.file_status
                            .set("Create asset failed: no project is open");
                        continue;
                    };
                    match crate::jobs::create_asset(&roots, &folder, kind) {
                        Ok(path) => {
                            if let Some(editor) = self.editor.as_mut() {
                                editor.refresh_assets();
                            }
                            self.file_status.set(format!("Created {}", path.display()));
                        }
                        Err(err) => self.file_status.set(format!("Create asset failed: {err}")),
                    }
                }
                editor::browser::Request::Duplicate { sources } => {
                    self.duplicate_assets(sources);
                }
            }
        }
    }

    pub(crate) fn duplicate_assets(&mut self, sources: Vec<PathBuf>) {
        let Some(roots) = self.project_roots() else {
            self.file_status.set("Duplicate failed: no project is open");
            return;
        };
        let generation = self.session_generation;
        self.file_status
            .set(format!("Duplicating {} asset(s)…", sources.len()));
        self.submit_asset_job(crate::jobs::Job::Duplicate {
            generation,
            roots,
            sources,
        });
    }

    pub(crate) fn apply_asset_moves(&mut self, plans: Vec<editor::browser::MovePlan>) {
        if plans.is_empty() {
            return;
        }
        let Some(roots) = self.project_roots() else {
            self.file_status.set("Move failed: no project is open");
            return;
        };
        let generation = self.session_generation;
        self.file_status
            .set(format!("Moving {} asset(s)…", plans.len()));
        self.submit_asset_job(crate::jobs::Job::ApplyMoves {
            generation,
            roots,
            plans,
        });
    }

    pub(crate) fn delete_assets(&mut self, paths: Vec<PathBuf>) {
        let Some(roots) = self.project_roots() else {
            self.file_status.set("Delete failed: no project is open");
            return;
        };
        let generation = self.session_generation;
        self.file_status.set("Deleting assets…");
        self.submit_asset_job(crate::jobs::Job::Delete {
            generation,
            roots,
            paths,
        });
    }

    fn pick_save_path(&self, save_as: bool) -> Option<PathBuf> {
        if !save_as && let Some(path) = self.scene_path.clone() {
            return Some(path);
        }
        file_dialog(self.window.as_ref())
            .save_file()
            .map(ensure_ron)
    }

    fn pick_open_path(&self) -> Option<PathBuf> {
        file_dialog(self.window.as_ref()).pick_file()
    }

    // ---- project ---------------------------------------------------------

    pub(crate) fn new_project(&mut self) {
        let Some(path) = workspace_dialog(self.window.as_ref())
            .save_file()
            .map(workspace::ensure_project)
        else {
            return;
        };
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("project")
            .to_string();
        let project = workspace::Project {
            name: name.clone(),
            version: workspace::VERSION,
            editor: workspace::DEFAULT_EDITOR.to_string(),
            engine: workspace::DEFAULT_ENGINE.to_string(),
            start_scene: String::new(),
            scripts: workspace::DEFAULT_SCRIPTS.to_string(),
            assets: workspace::DEFAULT_ASSETS.to_string(),
            rust: workspace::Rust::default(),
            game: None,
        };
        self.persist_editor_settings();
        self.persist_engine_settings();
        if let Err(err) = workspace::save(&path, &project) {
            eprintln!("failed to create project: {err}");
            self.file_status.set(format!("Project failed: {err}"));
            return;
        }
        self.activate_project(path, project);
    }

    pub(crate) fn open_project(&mut self) {
        let Some(path) = workspace_dialog(self.window.as_ref()).pick_file() else {
            return;
        };
        self.open_project_at(path);
    }

    /// Writes a runnable project into a chosen folder and opens it. The folder is the project: it
    /// gets its own `Cargo.toml`, `src/`, `scripts/`, `scenes/` and `assets/`.
    pub(crate) fn scaffold_project(&mut self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let Some(root) = rfd::FileDialog::new()
            .set_parent(window)
            .set_title("New project folder")
            .pick_folder()
        else {
            return;
        };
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
        if let Err(err) = crate::scaffold::create(&root, &name, &engine_root) {
            eprintln!("failed to scaffold project: {err}");
            self.file_status.set(format!("Project failed: {err}"));
            return;
        }
        self.open_project_at(root.join("project.ron"));
    }

    pub(crate) fn open_project_at(&mut self, path: PathBuf) {
        self.persist_editor_settings();
        self.persist_engine_settings();
        let path = workspace::locate(&path).unwrap_or(path);
        match workspace::load(&path) {
            Ok(project) => self.activate_project(path, project),
            Err(err) => {
                eprintln!("failed to open project: {err}");
                self.file_status.set(format!("Project failed: {err}"));
            }
        }
    }

    fn activate_project(&mut self, project_path: PathBuf, project: workspace::Project) {
        self.session_generation = self.session_generation.wrapping_add(1);
        self.sounds.stop_preview();
        let editor_path = workspace::editor_path(&project_path, &project.editor);
        let engine_path = workspace::engine_path(&project_path, &project.engine);
        let scripts = workspace::resolve_path(&project_path, &project.scripts);
        let assets = workspace::resolve_path(&project_path, &project.assets);
        let name = project.name;
        let mut persist_editor = true;
        let mut persist_engine = true;
        let mut note = None;
        match editor::load_settings(&editor_path) {
            Ok(settings) => {
                if let Some(editor) = self.editor.as_mut() {
                    editor.apply_settings(settings);
                }
            }
            Err(editor::SettingsError::Missing) => {
                let Some(settings) = self.editor.as_ref().map(|editor| editor.export_settings())
                else {
                    self.file_status.set("Project failed: editor is not ready");
                    return;
                };
                if let Err(err) = editor::save_settings(&editor_path, &settings) {
                    eprintln!("failed to create editor settings: {err}");
                    note = Some(err);
                }
            }
            Err(editor::SettingsError::Invalid(err)) => {
                eprintln!("failed to read editor settings: {err}");
                if let Some(editor) = self.editor.as_mut() {
                    editor.apply_settings(editor::EditorSettings::fallback());
                }
                persist_editor = false;
                note = Some(err);
            }
        }
        match editor::load_engine_settings(&engine_path) {
            Ok(settings) => {
                self.sounds.apply_settings(&settings.audio);
                if let Some(editor) = self.editor.as_mut() {
                    editor.apply_engine_settings(settings);
                }
            }
            Err(editor::EngineSettingsError::Missing) => {
                let settings = match self.editor.as_ref() {
                    Some(editor) => editor.export_engine_settings(),
                    None => editor::EngineSettings::fallback(),
                };
                if self.editor.is_some()
                    && let Err(err) = editor::save_engine_settings(&engine_path, &settings)
                {
                    eprintln!("failed to create engine settings: {err}");
                    note = Some(err);
                }
                self.sounds.apply_settings(&settings.audio);
            }
            Err(editor::EngineSettingsError::Invalid(err)) => {
                eprintln!("failed to read engine settings: {err}");
                self.sounds.apply_settings(&audio::AudioSettings::default());
                if let Some(editor) = self.editor.as_mut() {
                    editor.apply_engine_settings(editor::EngineSettings::fallback());
                }
                persist_engine = false;
                note = Some(err);
            }
        }
        // The project owns gameplay settings; the editor shows and edits its copy.
        if let Some(game) = project.game.as_ref()
            && let Some(editor) = self.editor.as_mut()
        {
            editor.apply_game_settings(game.clone());
        }
        self.sync_engine_settings();
        let start_scene = project.start_scene.trim().to_string();
        self.workspace = Some(workspace::Session {
            project_path: project_path.clone(),
            editor_path,
            engine_path,
            scripts,
            assets,
            persist_editor,
            persist_engine,
        });
        let opened = self
            .workspace
            .as_ref()
            .map(|session| session.project_path.display().to_string())
            .unwrap_or_default();
        self.file_status.set(match note {
            Some(err) if persist_editor && persist_engine => format!("Project failed: {err}"),
            Some(err) => format!("Project {name} ({err})"),
            None => format!("Project {name} ({opened})"),
        });
        if !start_scene.is_empty() {
            let scene = workspace::start_scene_path(&project_path, &start_scene);
            self.open_scene_at(scene);
        }
    }

    pub(crate) fn persist_editor_settings(&mut self) {
        let Some(session) = self.workspace.as_ref() else {
            return;
        };
        if !session.persist_editor {
            return;
        }
        let path = session.editor_path.clone();
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let settings = editor.export_settings();
        if let Err(err) = editor::save_settings(&path, &settings) {
            eprintln!("failed to save editor settings: {err}");
        }
    }

    pub(crate) fn persist_engine_settings(&mut self) {
        let Some(session) = self.workspace.as_ref() else {
            return;
        };
        if !session.persist_engine {
            return;
        }
        let path = session.engine_path.clone();
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let settings = editor.export_engine_settings();
        if let Err(err) = editor::save_engine_settings(&path, &settings) {
            eprintln!("failed to save engine settings: {err}");
        }
    }

    /// Writes the Game panel's gameplay settings back into `project.ron`, which owns them.
    pub(crate) fn persist_project_game_settings(&mut self) {
        let Some(session) = self.workspace.as_ref() else {
            return;
        };
        let path = session.project_path.clone();
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let game = editor.game_settings().clone();
        let Ok(mut project) = workspace::load(&path) else {
            return;
        };
        if project.game.as_ref() == Some(&game) {
            return;
        }
        project.game = Some(game);
        if let Err(err) = workspace::save(&path, &project) {
            eprintln!("failed to save project settings: {err}");
        }
    }
}

fn file_dialog(window: Option<&Window>) -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new().add_filter("Scene", &["ron"]);
    match window {
        Some(window) => dialog.set_parent(window),
        None => dialog,
    }
}

fn model_dialog(window: &Window) -> rfd::FileDialog {
    rfd::FileDialog::new()
        .set_parent(window)
        .add_filter("glTF", &["gltf", "glb"])
}

fn workspace_dialog(window: Option<&Window>) -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new()
        .add_filter("Project", &["ron"])
        .add_filter("Anchor workspace", &["anchor"]);
    match window {
        Some(window) => dialog.set_parent(window),
        None => dialog,
    }
}

fn ensure_ron(path: PathBuf) -> PathBuf {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ron"))
    {
        path
    } else {
        path.with_extension("ron")
    }
}

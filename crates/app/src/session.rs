use std::collections::HashMap;
use std::path::{Path, PathBuf};

use window::winit::window::Window;

use crate::{App, materials, scene_io, workspace};

impl<P: game::Project> App<P> {
    pub(crate) fn save_scene(&mut self, save_as: bool) {
        let Some(path) = self.pick_save_path(save_as) else {
            return;
        };
        match scene_io::write(
            &self.scene,
            &self.scene_guid,
            &path,
            &self.materials.files(),
            &self.meshes.files(),
            &self.skyboxes,
            self.view.game,
            self.loaded_document.as_ref(),
        ) {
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
        match asset::import_model(&source, &output) {
            Ok(report) => {
                let warnings = report.warnings.join("; ");
                self.open_scene_at(report.scene);
                if !warnings.is_empty() {
                    let line = format!("{} ({warnings})", self.file_status.text());
                    self.file_status.set(line);
                }
            }
            Err(err) => {
                eprintln!("failed to import model: {err}");
                self.file_status.set(format!("Import failed: {err}"));
            }
        }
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
        match scene_io::read(&path) {
            Ok(loaded) => {
                let parsed = started.elapsed();
                let skipped = loaded.warnings.len();
                self.release_skybox();
                let directory = path.parent().unwrap_or_else(|| Path::new("."));
                let wanted_materials = self.wanted_materials(&loaded, directory);
                let wanted_meshes = self.wanted_meshes(&loaded, directory);
                self.drop_unused_assets(&wanted_materials, &wanted_meshes);
                self.load_materials(&wanted_materials);
                self.load_meshes(&wanted_meshes);
                let assets = started.elapsed().saturating_sub(parsed);
                let texture_count = self.recook_textures(&loaded.materials);
                self.skyboxes = loaded.skyboxes;
                self.scene = loaded.scene;
                self.scene_guid = loaded.guid;
                self.scene_path = Some(path.clone());
                self.loaded_document = Some(loaded.document);
                self.playback.reset();
                self.game.set_script_root(&self.script_root(directory));
                self.game.stop(&mut self.scene);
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

    fn drop_unused_assets(
        &mut self,
        materials: &HashMap<scene::AssetId, PathBuf>,
        meshes: &HashMap<scene::AssetId, PathBuf>,
    ) {
        let dropped_materials = self
            .materials
            .retain(|id, entry| materials.get(&id).is_some_and(|path| entry.path == *path));
        for id in dropped_materials {
            materials::release_slot_for(self.render.as_mut(), self.gpu.remove(&id));
        }
        let dropped_meshes = self
            .meshes
            .retain(|id, entry| meshes.get(&id).is_some_and(|path| entry.path == *path));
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
            AssetKind::Scene => self.open_scene_at(path),
            AssetKind::Model => self.import_gltf(&path),
            AssetKind::Script => {
                if let Err(err) = editor::shell::open(&path) {
                    self.file_status.set(err);
                }
            }
            // Material and texture assets open in the browser's preview pane, which owns them.
            AssetKind::Material | AssetKind::Texture | AssetKind::Hdri | AssetKind::Mesh => {}
        }
    }

    fn import_gltf(&mut self, source: &Path) {
        let Some(folder) = source.parent().map(Path::to_path_buf) else {
            return;
        };
        match asset::import_model(source, &folder) {
            Ok(report) => {
                self.open_scene_at(report.scene);
                if let Some(editor) = self.editor.as_mut() {
                    editor.refresh_assets();
                }
                if !report.warnings.is_empty() {
                    self.file_status.set(report.warnings.join("; "));
                }
            }
            Err(err) => self.file_status.set(format!("Import failed: {err}")),
        }
    }

    /// Re-cooks one texture and refreshes every material that names it.
    pub(crate) fn recook_texture(&mut self, path: &Path) {
        let _span = profile::span!("recook", profile::COLOR_ASSET);
        match asset::ensure_cooked(path) {
            Ok(cooked) => {
                if let Some(editor) = self.editor.as_mut() {
                    editor.forget_asset(path);
                    editor.refresh_assets();
                }
                self.file_status
                    .set(format!("Cooked {} ({})", path.display(), cooked.id.canonical()));
            }
            Err(err) => self.file_status.set(err.to_string()),
        }
    }

    /// Loads a mesh file and puts it on `entity`, so a browser drop or a model choice has a body.
    pub(crate) fn assign_mesh(
        &mut self,
        entity: scene::Entity,
        id: scene::AssetId,
        path: PathBuf,
    ) {
        match asset::read_mesh(&path) {
            Ok(data) => {
                self.meshes.insert_loaded(id, &path, data);
                let material = self
                    .scene
                    .get::<scene::MeshRenderer>(entity)
                    .ok()
                    .flatten()
                    .map(|mesh| mesh.material)
                    .unwrap_or(scene::DEFAULT_MATERIAL);
                let _ = self.scene.insert(
                    entity,
                    scene::MeshRenderer {
                        model: scene::Model::Mesh(id),
                        material,
                    },
                );
                self.file_status
                    .set(format!("Assigned {}", path.display()));
                self.scene.update();
            }
            Err(err) => self.file_status.set(format!("mesh {}: {err}", id.canonical())),
        }
    }

    /// Copies dropped files into `folder`, cooks images, and reports one line.
    pub(crate) fn import_files(&mut self, paths: &[PathBuf], folder: &Path) {
        let mut copied = 0usize;
        let mut failed = Vec::new();
        for source in paths {
            let Some(name) = source.file_name() else {
                continue;
            };
            if source.is_dir() {
                failed.push(format!("{}: a folder", source.display()));
                continue;
            }
            let destination = folder.join(name);
            if let Err(err) = std::fs::create_dir_all(folder) {
                failed.push(format!("{}: {err}", folder.display()));
                continue;
            }
            match std::fs::copy(source, &destination) {
                Ok(_) => {
                    copied += 1;
                    if editor::browser::AssetKind::from_path(source)
                        .is_some_and(|kind| kind.texture_usage().is_some())
                    {
                        if let Err(err) = asset::prepare_texture(
                            &destination,
                            editor::browser::AssetKind::from_path(source)
                                .and_then(|kind| kind.texture_usage())
                                .unwrap_or(asset::TextureUsage::Color),
                        ) {
                            failed.push(err.to_string());
                        }
                    }
                }
                Err(err) => failed.push(format!("{}: {err}", source.display())),
            }
        }
        if let Some(editor) = self.editor.as_mut() {
            editor.refresh_assets();
        }
        let mut line = format!("Imported {copied} file(s) into {}", folder.display());
        if !failed.is_empty() {
            line.push_str(&format!("; {} failed: {}", failed.len(), failed.join("; ")));
        }
        self.file_status.set(line);
    }

    /// Applies the browser's rename and delete requests after the frame's UI is drawn.
    pub(crate) fn apply_browser_requests(&mut self, requests: Vec<editor::browser::Request>) {
        for request in requests {
            match request {
                editor::browser::Request::Rename { from, to, follow } => {
                    if let Err(err) = std::fs::rename(&from, &to) {
                        self.file_status.set(format!("Rename failed: {err}"));
                        continue;
                    }
                    for (old, new) in follow {
                        if let Err(err) = std::fs::rename(&old, &new) {
                            self.file_status
                                .set(format!("Sidecar rename failed: {err}"));
                        }
                    }
                    if let Some(editor) = self.editor.as_mut() {
                        editor.forget_asset(&from);
                        editor.refresh_assets();
                    }
                    self.file_status.set(format!(
                        "Renamed to {} (scene references keep the old path)",
                        to.display()
                    ));
                }
                editor::browser::Request::Delete { paths } => {
                    let mut removed = 0usize;
                    for path in &paths {
                        if path.exists() && std::fs::remove_file(path).is_ok() {
                            removed += 1;
                        }
                    }
                    for path in &paths {
                        if let Some(editor) = self.editor.as_mut() {
                            editor.forget_asset(path);
                        }
                    }
                    if let Some(editor) = self.editor.as_mut() {
                        editor.refresh_assets();
                    }
                    self.file_status.set(format!("Deleted {removed} file(s)"));
                }
                editor::browser::Request::Import { paths, folder } => {
                    self.import_files(&paths, &folder);
                }
            }
        }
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
                    self.file_status
                        .set("Project failed: editor is not ready");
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
                if let Some(editor) = self.editor.as_mut() {
                    editor.apply_engine_settings(settings);
                }
            }
            Err(editor::EngineSettingsError::Missing) => {
                let Some(settings) = self
                    .editor
                    .as_ref()
                    .map(|editor| editor.export_engine_settings())
                else {
                    self.file_status
                        .set("Project failed: editor is not ready");
                    return;
                };
                if let Err(err) = editor::save_engine_settings(&engine_path, &settings) {
                    eprintln!("failed to create engine settings: {err}");
                    note = Some(err);
                }
            }
            Err(editor::EngineSettingsError::Invalid(err)) => {
                eprintln!("failed to read engine settings: {err}");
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

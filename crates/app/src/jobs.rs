use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use scene::{AssetId, MeshData};

use crate::App;

pub(crate) type Wake = Arc<dyn Fn() + Send + Sync + 'static>;

pub(crate) enum Job {
    Recook {
        generation: u64,
        path: PathBuf,
    },
    ImportGltf {
        generation: u64,
        source: PathBuf,
        folder: PathBuf,
    },
    ImportFiles {
        generation: u64,
        paths: Vec<PathBuf>,
        folder: PathBuf,
    },
    ReadMesh {
        generation: u64,
        entity: scene::Entity,
        id: AssetId,
        path: PathBuf,
    },
}

impl Job {
    fn generation(&self) -> u64 {
        match self {
            Self::Recook { generation, .. }
            | Self::ImportGltf { generation, .. }
            | Self::ImportFiles { generation, .. }
            | Self::ReadMesh { generation, .. } => *generation,
        }
    }
}

pub(crate) enum Done {
    Recook {
        generation: u64,
        path: PathBuf,
        result: Result<String, String>,
    },
    ImportedGltf {
        generation: u64,
        scene: PathBuf,
        result: Result<Vec<String>, String>,
    },
    ImportedFiles {
        generation: u64,
        folder: PathBuf,
        copied: usize,
        failed: Vec<String>,
    },
    MeshLoaded {
        generation: u64,
        entity: scene::Entity,
        id: AssetId,
        path: PathBuf,
        result: Result<MeshData, String>,
    },
    Failed {
        generation: u64,
        message: String,
    },
}

pub(crate) struct Jobs {
    tx: Sender<Job>,
    done: Receiver<Done>,
}

impl Jobs {
    pub(crate) fn new(wake: Wake) -> Self {
        let (job_tx, job_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("asset-jobs".to_string())
            .spawn(move || worker(job_rx, done_tx, wake));
        if let Err(err) = spawned {
            eprintln!("failed to start the asset job worker: {err}");
        }
        Self {
            tx: job_tx,
            done: done_rx,
        }
    }

    pub(crate) fn submit(&self, job: Job) -> Result<(), String> {
        self.tx
            .send(job)
            .map_err(|_| "the asset job worker is not running".to_string())
    }

    pub(crate) fn poll(&self) -> Vec<Done> {
        let mut done = Vec::new();
        while let Ok(item) = self.done.try_recv() {
            done.push(item);
        }
        done
    }
}

fn worker(jobs: Receiver<Job>, done: Sender<Done>, wake: Wake) {
    for job in jobs {
        let generation = job.generation();
        let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(job)))
            .unwrap_or_else(|_| Done::Failed {
                generation,
                message: "asset job panicked".to_string(),
            });
        let sent = done.send(finished).is_ok();
        wake();
        if !sent {
            return;
        }
    }
}

fn run(job: Job) -> Done {
    match job {
        Job::Recook { generation, path } => {
            let result = asset::ensure_cooked(&path)
                .map(|cooked| cooked.id.canonical())
                .map_err(|err| err.to_string());
            Done::Recook {
                generation,
                path,
                result,
            }
        }
        Job::ImportGltf {
            generation,
            source,
            folder,
        } => match asset::import_model(&source, &folder) {
            Ok(report) => Done::ImportedGltf {
                generation,
                scene: report.scene,
                result: Ok(report.warnings),
            },
            Err(err) => Done::ImportedGltf {
                generation,
                scene: PathBuf::new(),
                result: Err(err.to_string()),
            },
        },
        Job::ImportFiles {
            generation,
            paths,
            folder,
        } => {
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
                if let Err(err) = std::fs::create_dir_all(&folder) {
                    failed.push(format!("{}: {err}", folder.display()));
                    continue;
                }
                match std::fs::copy(&source, &destination) {
                    Ok(_) => {
                        copied += 1;
                        if let Some(kind) = editor::browser::AssetKind::from_path(&source)
                            && let Some(usage) = kind.texture_usage()
                            && let Err(err) = asset::prepare_texture(&destination, usage)
                        {
                            failed.push(err.to_string());
                        }
                    }
                    Err(err) => failed.push(format!("{}: {err}", source.display())),
                }
            }
            Done::ImportedFiles {
                generation,
                folder,
                copied,
                failed,
            }
        }
        Job::ReadMesh {
            generation,
            entity,
            id,
            path,
        } => {
            let result = asset::read_mesh(&path).map_err(|err| err.to_string());
            Done::MeshLoaded {
                generation,
                entity,
                id,
                path,
                result,
            }
        }
    }
}

impl<P: game::Project> App<P> {
    pub(crate) fn poll_jobs(&mut self) {
        let done = self.jobs.poll();
        for item in done {
            match item {
                Done::Recook {
                    generation,
                    path,
                    result,
                } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    match result {
                        Ok(id) => {
                            if let Some(editor) = self.editor.as_mut() {
                                editor.forget_asset(&path);
                                editor.refresh_assets();
                            }
                            self.file_status.set(format!(
                                "Cooked {} ({id})",
                                path.display()
                            ));
                        }
                        Err(err) => self.file_status.set(err),
                    }
                }
                Done::ImportedGltf {
                    generation,
                    scene,
                    result,
                } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    match result {
                        Ok(warnings) => {
                            self.open_scene_at(scene);
                            if let Some(editor) = self.editor.as_mut() {
                                editor.refresh_assets();
                            }
                            if !warnings.is_empty() {
                                self.file_status.set(format!(
                                    "{} ({})",
                                    self.file_status.text(),
                                    warnings.join("; ")
                                ));
                            }
                        }
                        Err(err) => self.file_status.set(format!("Import failed: {err}")),
                    }
                }
                Done::ImportedFiles {
                    generation,
                    folder,
                    copied,
                    failed,
                } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    if let Some(editor) = self.editor.as_mut() {
                        editor.refresh_assets();
                    }
                    let mut line = format!("Imported {copied} file(s) into {}", folder.display());
                    if !failed.is_empty() {
                        line.push_str(&format!(
                            "; {} failed: {}",
                            failed.len(),
                            failed.join("; ")
                        ));
                    }
                    self.file_status.set(line);
                }
                Done::MeshLoaded {
                    generation,
                    entity,
                    id,
                    path,
                    result,
                } => {
                    if generation != self.session_generation {
                        continue;
                    }
                    if self.scene.local(entity).is_err() {
                        continue;
                    }
                    match result {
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
                            self.file_status.set(format!("Assigned {}", path.display()));
                            self.scene.update();
                        }
                        Err(err) => {
                            self.file_status
                                .set(format!("mesh {}: {err}", id.canonical()));
                        }
                    }
                }
                Done::Failed {
                    generation,
                    message,
                } => {
                    if generation == self.session_generation {
                        self.file_status.set(message);
                    }
                }
            }
        }
    }

    pub(crate) fn submit_asset_job(&mut self, job: Job) {
        if let Err(err) = self.jobs.submit(job) {
            self.file_status.set(err);
        }
    }
}

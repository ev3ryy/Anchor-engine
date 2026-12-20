use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::time::SystemTime;

use egui::TextureHandle;

use crate::browser::raster;
use crate::browser::AssetKind;

/// Results uploaded to egui per frame. A folder of fresh images must not queue a hundred texture
/// uploads into one frame.
const UPLOADS_PER_FRAME: usize = 4;
/// Jobs in flight at once; further tiles draw a placeholder until a slot frees.
const MAX_INFLIGHT: usize = 16;
/// Preview extent: the tile is 64 pt, so this stays sharp under fractional scaling.
const THUMB_SIZE: u32 = 128;

pub(crate) enum Thumb {
    #[allow(dead_code)]
    Pending,
    Ready(TextureHandle),
    Failed(String),
}

struct Job {
    key: PathBuf,
    stamp: Option<SystemTime>,
    kind: AssetKind,
}

struct Finished {
    key: PathBuf,
    stamp: Option<SystemTime>,
    image: Result<egui::ColorImage, String>,
}

pub(crate) struct Cache {
    handles: HashMap<PathBuf, Thumb>,
    stamps: HashMap<PathBuf, Option<SystemTime>>,
    inflight: HashSet<PathBuf>,
    jobs: SyncSender<Job>,
    results: Receiver<Finished>,
}

impl Default for Cache {
    fn default() -> Self {
        let (jobs, job_rx) = sync_channel::<Job>(MAX_INFLIGHT);
        let (result_tx, results) = channel::<Finished>();
        std::thread::Builder::new()
            .name("asset-thumbs".to_string())
            .spawn(move || worker(job_rx, result_tx))
            .ok();
        Self {
            handles: HashMap::new(),
            stamps: HashMap::new(),
            inflight: HashSet::new(),
            jobs,
            results,
        }
    }
}

impl Cache {
    /// The handle for `path`, queueing a render when none exists or the file changed.
    ///
    /// Call only for tiles that are actually drawn: an off-screen row must not queue work.
    pub(crate) fn thumb(
        &mut self,
        _ctx: &egui::Context,
        path: &Path,
        kind: AssetKind,
    ) -> Option<&Thumb> {
        let stamp = std::fs::metadata(path).and_then(|meta| meta.modified()).ok();
        let stale = self.stamps.get(path) != Some(&stamp);
        if stale {
            self.handles.remove(path);
            self.stamps.insert(path.to_path_buf(), stamp);
        }
        if !self.handles.contains_key(path)
            && !self.inflight.contains(path)
            && self.inflight.len() < MAX_INFLIGHT
            && !matches!(kind, AssetKind::Scene | AssetKind::Script | AssetKind::Model)
        {
            if self
                .jobs
                .try_send(Job {
                    key: path.to_path_buf(),
                    stamp,
                    kind,
                })
                .is_ok()
            {
                self.inflight.insert(path.to_path_buf());
            }
            self.handles.insert(path.to_path_buf(), Thumb::Pending);
        }
        self.handles.get(path)
    }

    /// Moves finished renders from the worker into egui textures.
    pub(crate) fn pump(&mut self, ctx: &egui::Context) {
        for _ in 0..UPLOADS_PER_FRAME {
            let Ok(done) = self.results.try_recv() else {
                break;
            };
            self.inflight.remove(&done.key);
            if self.stamps.get(&done.key) != Some(&done.stamp) {
                // The file changed again while the worker was reading it; the tile re-queues.
                continue;
            }
            let thumb = match done.image {
                Ok(image) => Thumb::Ready(ctx.load_texture(
                    done.key.to_string_lossy().to_string(),
                    image,
                    egui::TextureOptions::LINEAR,
                )),
                Err(message) => Thumb::Failed(message),
            };
            self.handles.insert(done.key, thumb);
        }
    }

    /// Drops a cached result, for a rename or a delete.
    pub(crate) fn forget(&mut self, path: &Path) {
        self.handles.remove(path);
        self.stamps.remove(path);
    }

    #[cfg(test)]
    pub(crate) fn inflight(&self) -> usize {
        self.inflight.len()
    }
}

fn worker(jobs: Receiver<Job>, results: std::sync::mpsc::Sender<Finished>) {
    let mut sphere = None;
    for job in jobs {
        let image = render(&job, &mut sphere);
        if results
            .send(Finished {
                key: job.key,
                stamp: job.stamp,
                image,
            })
            .is_err()
        {
            return;
        }
    }
}

fn render(job: &Job, sphere: &mut Option<scene::MeshData>) -> Result<egui::ColorImage, String> {
    let pixels = match job.kind {
        AssetKind::Texture | AssetKind::Hdri => {
            let preview =
                asset::texture_preview(&job.key, THUMB_SIZE).map_err(|err| err.to_string())?;
            fit_square(&preview)
        }
        AssetKind::Mesh => {
            let mesh = asset::read_mesh(&job.key).map_err(|err| err.to_string())?;
            raster::render(&mesh, 0.6, 0.35, THUMB_SIZE, &raster::Shade::default())
        }
        AssetKind::Material => {
            let document = asset::load_material(&job.key).map_err(|err| err.to_string())?;
            let sphere = sphere.get_or_insert_with(unit_sphere);
            let albedo = document.albedo.as_ref().and_then(|stored| {
                let directory = job.key.parent().unwrap_or_else(|| Path::new("."));
                let source = asset::resolve_stored(stored, directory);
                asset::texture_preview(&source, 128).ok()
            });
            let shade = raster::Shade {
                color: document.color,
                metallic: document.metallic,
                roughness: document.roughness,
                albedo,
            };
            raster::render(sphere, 0.7, 0.3, THUMB_SIZE, &shade)
        }
        AssetKind::Scene | AssetKind::Script | AssetKind::Model => {
            return Err("no thumbnail".to_string());
        }
    };
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [THUMB_SIZE as usize, THUMB_SIZE as usize],
        &pixels,
    ))
}

fn unit_sphere() -> scene::MeshData {
    let cpu = render::primitive::build(scene::Primitive::Sphere);
    let vertices = cpu
        .vertices
        .into_iter()
        .map(|vertex| scene::MeshVertex {
            position: vertex.position,
            normal: vertex.normal,
            uv: vertex.uv,
        })
        .collect();
    scene::MeshData::from_parts(vertices, cpu.indices).expect("primitive sphere is valid")
}

/// Centres `preview` on a transparent square canvas so tiles line up.
fn fit_square(preview: &asset::Preview) -> Vec<u8> {
    let extent = THUMB_SIZE;
    let mut out = vec![0u8; (extent * extent * 4) as usize];
    let scale = (extent as f32 / preview.width.max(1) as f32)
        .min(extent as f32 / preview.height.max(1) as f32);
    let width = ((preview.width as f32 * scale).round() as u32).clamp(1, extent);
    let height = ((preview.height as f32 * scale).round() as u32).clamp(1, extent);
    let left = (extent - width) / 2;
    let top = (extent - height) / 2;
    for y in 0..height {
        let source_y = (y as f32 / scale) as u32;
        for x in 0..width {
            let source_x = (x as f32 / scale) as u32;
            if source_x >= preview.width || source_y >= preview.height {
                continue;
            }
            let from = ((source_y * preview.width + source_x) * 4) as usize;
            let to = (((top + y) * extent + left + x) * 4) as usize;
            out[to..to + 4].copy_from_slice(&preview.rgba[from..from + 4]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Cache, Thumb};
    use crate::browser::AssetKind;
    use std::path::PathBuf;

    fn png() -> PathBuf {
        let root = std::env::temp_dir().join(format!("engine-thumbs-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tile.png");
        let image = image::RgbaImage::from_raw(2, 2, vec![200u8; 16]).unwrap();
        image.save(&path).unwrap();
        path
    }

    #[test]
    fn a_second_request_for_an_inflight_path_is_not_queued() {
        let ctx = egui::Context::default();
        let path = png();
        let mut cache = Cache::default();
        let _ = cache.thumb(&ctx, &path, AssetKind::Texture);
        let _ = cache.thumb(&ctx, &path, AssetKind::Texture);
        assert!(cache.inflight() <= 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn scenes_and_scripts_never_queue_a_job() {
        let ctx = egui::Context::default();
        let mut cache = Cache::default();
        assert!(cache.thumb(&ctx, &png(), AssetKind::Scene).is_none());
        assert_eq!(cache.inflight(), 0);
    }

    #[test]
    fn a_failed_render_is_reported() {
        let ctx = egui::Context::default();
        let root = std::env::temp_dir().join(format!("engine-thumbs-fail-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("broken.mesh");
        std::fs::write(&path, b"not a mesh").unwrap();
        let mut cache = Cache::default();
        let _ = cache.thumb(&ctx, &path, AssetKind::Mesh);
        // The worker answers out of band; give it a bounded number of frames to deliver.
        let mut failed = false;
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            cache.pump(&ctx);
            if matches!(cache.handles.get(&path), Some(Thumb::Failed(_))) {
                failed = true;
                break;
            }
        }
        assert!(failed, "a broken mesh must report a cached failure");
        let _ = std::fs::remove_dir_all(&root);
    }
}

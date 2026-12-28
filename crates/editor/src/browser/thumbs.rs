use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use egui::TextureHandle;

use crate::browser::raster;
use crate::browser::{
    AssetKind, FileStamp, WAVEFORM_MAX_FRAMES, WakeSlot, wake,
};

/// Results uploaded to egui per frame. A folder of fresh images must not queue a hundred texture
/// uploads into one frame.
const UPLOADS_PER_FRAME: usize = 4;
/// Jobs in flight or queued at once; further tiles draw a placeholder until a slot frees.
const MAX_QUEUE: usize = 64;
/// Two workers bound decode/raster memory while still keeping a visible page warm.
const WORKERS: usize = 2;
/// Ready textures kept in GPU memory; older off-screen entries are dropped and re-rendered when
/// revisited rather than growing without bound across a large project.
const MAX_TEXTURES: usize = 256;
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
    stamp: FileStamp,
    kind: AssetKind,
}

struct Finished {
    key: PathBuf,
    stamp: FileStamp,
    image: Result<egui::ColorImage, String>,
}

struct Queue {
    jobs: VecDeque<Job>,
    stop: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    results: Sender<Finished>,
    wake: Mutex<WakeSlot>,
}

impl Shared {
    fn stop(&self) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.stop = true;
            queue.jobs.clear();
        }
        self.ready.notify_all();
    }

    fn clear_pending(&self) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.jobs.clear();
        }
    }

    fn notify_wake(&self) {
        let slot = self
            .wake
            .lock()
            .ok()
            .map(|slot| Arc::clone(&slot));
        if let Some(slot) = slot {
            wake(&slot);
        }
    }
}

struct Pool {
    shared: Arc<Shared>,
    results: Receiver<Finished>,
}

impl Pool {
    fn start(wake_slot: WakeSlot) -> Self {
        let (results, receiver) = mpsc::channel();
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                jobs: VecDeque::new(),
                stop: false,
            }),
            ready: Condvar::new(),
            results,
            wake: Mutex::new(wake_slot),
        });
        for index in 0..WORKERS {
            let worker_shared = Arc::clone(&shared);
            let spawned = std::thread::Builder::new()
                .name(format!("asset-thumbs-{index}"))
                .spawn(move || worker(worker_shared));
            if let Err(err) = spawned {
                eprintln!("asset browser: failed to start a thumbnail worker: {err}");
            }
        }
        Self {
            shared,
            results: receiver,
        }
    }
}

pub(crate) struct Cache {
    handles: HashMap<PathBuf, Thumb>,
    order: VecDeque<PathBuf>,
    stamps: HashMap<PathBuf, FileStamp>,
    active: HashSet<PathBuf>,
    pool: Option<Pool>,
    wake: WakeSlot,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            handles: HashMap::new(),
            order: VecDeque::new(),
            stamps: HashMap::new(),
            active: HashSet::new(),
            pool: None,
            wake: Arc::new(OnceLock::new()),
        }
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.take() {
            pool.shared.stop();
        }
    }
}

impl Cache {
    pub(crate) fn set_wake_slot(&mut self, wake_slot: WakeSlot) {
        self.wake = Arc::clone(&wake_slot);
        if let Some(pool) = &self.pool
            && let Ok(mut slot) = pool.shared.wake.lock()
        {
            *slot = wake_slot;
        }
    }

    /// The handle for `path`, queueing a render when none exists or the file changed.
    ///
    /// Call only for tiles that are actually drawn: off-screen tiles must not queue work.
    pub(crate) fn thumb(
        &mut self,
        _ctx: &egui::Context,
        path: &Path,
        kind: AssetKind,
        stamp: Option<FileStamp>,
    ) -> Option<&Thumb> {
        let stamp = match stamp {
            Some(stamp) => stamp,
            None => self
                .stamps
                .get(path)
                .copied()
                .unwrap_or_else(|| FileStamp::read(path)),
        };
        let stale = self.stamps.get(path) != Some(&stamp);
        if stale {
            self.handles.remove(path);
            self.stamps.insert(path.to_path_buf(), stamp);
        }
        let thumbnailable = !matches!(
            kind,
            AssetKind::Scene | AssetKind::Script | AssetKind::Model
        );
        if thumbnailable
            && !self.handles.contains_key(path)
            && !self.active.contains(path)
        {
            if self.pool.is_none() {
                self.pool = Some(Pool::start(Arc::clone(&self.wake)));
            }
            let queued = self
                .pool
                .as_ref()
                .is_some_and(|pool| {
                    pool.shared.queue.lock().is_ok_and(|mut queue| {
                        if queue.stop || queue.jobs.len() >= MAX_QUEUE {
                            false
                        } else {
                            queue.jobs.push_back(Job {
                                key: path.to_path_buf(),
                                stamp,
                                kind,
                            });
                            pool.shared.ready.notify_one();
                            true
                        }
                    })
                });
            if queued {
                self.active.insert(path.to_path_buf());
                self.handles.insert(path.to_path_buf(), Thumb::Pending);
            }
        }
        self.handles.get(path)
    }

    /// Moves finished renders from the workers into egui textures.
    pub(crate) fn pump(&mut self, ctx: &egui::Context) {
        let Some(pool) = &self.pool else {
            return;
        };
        for _ in 0..UPLOADS_PER_FRAME {
            let Ok(done) = pool.results.try_recv() else {
                break;
            };
            self.active.remove(&done.key);
            if self.stamps.get(&done.key) != Some(&done.stamp) {
                continue;
            }
            let key = done.key;
            let thumb = match done.image {
                Ok(image) => Thumb::Ready(ctx.load_texture(
                    key.to_string_lossy().to_string(),
                    image,
                    egui::TextureOptions::LINEAR,
                )),
                Err(message) => Thumb::Failed(message),
            };
            self.order.push_back(key.clone());
            self.handles.insert(key.clone(), thumb);
            while self.order.len() > MAX_TEXTURES {
                let Some(old) = self.order.pop_front() else {
                    break;
                };
                if old != key && !self.active.contains(&old) {
                    self.handles.remove(&old);
                }
            }
        }
    }

    /// Drops a cached result, for a rename or a delete.
    pub(crate) fn forget(&mut self, path: &Path) {
        self.handles.remove(path);
        self.stamps.remove(path);
        self.active.remove(path);
        self.order.retain(|key| key != path);
    }

    pub(crate) fn clear(&mut self) {
        self.handles.clear();
        self.order.clear();
        self.stamps.clear();
        self.active.clear();
        if let Some(pool) = &self.pool {
            pool.shared.clear_pending();
        }
    }

    #[cfg(test)]
    pub(crate) fn inflight(&self) -> usize {
        self.active.len()
    }
}

fn worker(shared: Arc<Shared>) {
    let mut sphere = None;
    loop {
        let job = {
            let Ok(mut queue) = shared.queue.lock() else {
                return;
            };
            loop {
                if let Some(job) = queue.jobs.pop_front() {
                    break Some(job);
                }
                if queue.stop {
                    break None;
                }
                match shared.ready.wait(queue) {
                    Ok(next) => queue = next,
                    Err(_) => return,
                }
            }
        };
        let Some(job) = job else {
            return;
        };
        let key = job.key.clone();
        let stamp = job.stamp;
        let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render(&job, &mut sphere)
        }))
        .unwrap_or_else(|_| Err("thumbnail render panicked".to_string()));
        let sent = shared
            .results
            .send(Finished {
                key,
                stamp,
                image,
            })
            .is_ok();
        shared.notify_wake();
        if !sent {
            return;
        }
    }
}

fn render(job: &Job, sphere: &mut Option<scene::MeshData>) -> Result<egui::ColorImage, String> {
    let pixels = match job.kind {
        AssetKind::Texture | AssetKind::Hdri => {
            if let Ok(Some(bytes)) = asset::fresh_thumbnail(&job.key) {
                return Ok(egui::ColorImage::from_rgba_unmultiplied(
                    [THUMB_SIZE as usize, THUMB_SIZE as usize],
                    &bytes,
                ));
            }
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
        AssetKind::Audio => audio_thumbnail(&job.key)?,
        AssetKind::Scene | AssetKind::Script | AssetKind::Model => {
            return Err("no thumbnail".to_string());
        }
    };
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [THUMB_SIZE as usize, THUMB_SIZE as usize],
        &pixels,
    ))
}

fn audio_thumbnail(path: &Path) -> Result<Vec<u8>, String> {
    let waveform = asset::audio_waveform(path, 48, WAVEFORM_MAX_FRAMES)
        .map_err(|err| err.to_string())?;
    let extent = THUMB_SIZE as usize;
    let mut pixels = vec![24u8; extent * extent * 4];
    for pixel in pixels.chunks_exact_mut(4) {
        pixel[0] = 24;
        pixel[1] = 28;
        pixel[2] = 34;
        pixel[3] = 255;
    }
    let middle = extent / 2;
    let half = extent * 2 / 5;
    let count = waveform.peaks.len().max(1);
    for (index, &peak) in waveform.peaks.iter().enumerate() {
        let x = (index * extent / count).min(extent - 1);
        let height = ((peak.clamp(0.0, 1.0)) * half as f32).max(1.0) as usize;
        let top = middle.saturating_sub(height);
        let bottom = (middle + height).min(extent - 1);
        for y in top..=bottom {
            let offset = (y * extent + x) * 4;
            if let Some(pixel) = pixels.get_mut(offset..offset + 4) {
                pixel.copy_from_slice(&[120, 190, 255, 255]);
            }
        }
    }
    Ok(pixels)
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
            if from + 4 <= preview.rgba.len() && to + 4 <= out.len() {
                out[to..to + 4].copy_from_slice(&preview.rgba[from..from + 4]);
            }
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
        let _ = cache.thumb(&ctx, &path, AssetKind::Texture, None);
        let _ = cache.thumb(&ctx, &path, AssetKind::Texture, None);
        assert!(cache.inflight() <= 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn scenes_and_scripts_never_queue_a_job() {
        let ctx = egui::Context::default();
        let mut cache = Cache::default();
        assert!(cache.thumb(&ctx, &png(), AssetKind::Scene, None).is_none());
        assert_eq!(cache.inflight(), 0);
    }

    #[test]
    fn audio_files_render_a_waveform_thumbnail() {
        const OGG_BEEP: &[u8] = include_bytes!("../../../asset/src/audio/testdata/beep.ogg");
        let ctx = egui::Context::default();
        let root = std::env::temp_dir().join(format!("engine-thumbs-audio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("beep.ogg");
        std::fs::write(&path, OGG_BEEP).unwrap();
        let mut cache = Cache::default();
        let _ = cache.thumb(&ctx, &path, AssetKind::Audio, None);
        let mut ready = false;
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            cache.pump(&ctx);
            if matches!(cache.handles.get(&path), Some(Thumb::Ready(_))) {
                ready = true;
                break;
            }
        }
        assert!(ready, "audio files must produce a waveform thumbnail");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_render_is_reported() {
        let ctx = egui::Context::default();
        let root = std::env::temp_dir().join(format!("engine-thumbs-fail-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("broken.mesh");
        std::fs::write(&path, b"not a mesh").unwrap();
        let mut cache = Cache::default();
        let _ = cache.thumb(&ctx, &path, AssetKind::Mesh, None);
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

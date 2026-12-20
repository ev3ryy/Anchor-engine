use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};

use scene::AssetId;

use crate::Error;
use crate::bindless::Bindless;
use crate::commands::CommandBundle;
use crate::texture::{ImageLevel, ImageSource, Staged, TextureClass, TextureFormat, TextureId};

struct Resident {
    id: TextureId,
    refs: u32,
    token: u64,
}

enum Job {
    Load {
        id: AssetId,
        path: PathBuf,
        token: u64,
    },
}

enum Loaded {
    Ready {
        id: AssetId,
        token: u64,
        image: asset::CookedImage,
    },
    Failed {
        id: AssetId,
        token: u64,
    },
}

struct Queued {
    id: AssetId,
    path: PathBuf,
    token: u64,
}

pub struct TextureCache {
    residents: HashMap<AssetId, Resident>,
    requests: Option<SyncSender<Job>>,
    ready: Option<Receiver<Loaded>>,
    workers: Vec<JoinHandle<()>>,
    /// Jobs that did not fit in the bounded request channel.
    queued: VecDeque<Queued>,
    /// One decoded image that did not fit in this frame's staging budget.
    peeked: Option<Loaded>,
    /// Sent to a worker and not yet taken from `ready`.
    in_flight: u32,
    token: u64,
}

fn worker_count() -> usize {
    thread::available_parallelism()
        .map(|count| count.get().clamp(2, 8))
        .unwrap_or(4)
}

impl TextureCache {
    pub fn new() -> Self {
        Self {
            residents: HashMap::new(),
            requests: None,
            ready: None,
            workers: Vec::new(),
            queued: VecDeque::new(),
            peeked: None,
            in_flight: 0,
            token: 0,
        }
    }

    /// Path-based requests lazily start the legacy file loader. The `anchor.render/v1` path feeds
    /// cooked bytes from the asset service and never starts these threads.
    fn ensure_workers(&mut self) -> Result<(), Error> {
        if self.requests.is_some() {
            return Ok(());
        }
        let workers_n = worker_count();
        let (requests_tx, requests_rx) = mpsc::sync_channel(workers_n);
        let (ready_tx, ready_rx) = mpsc::sync_channel(workers_n);
        let requests_rx = Arc::new(Mutex::new(requests_rx));
        let mut workers = Vec::new();
        for index in 0..workers_n {
            let ready_tx = ready_tx.clone();
            let requests_rx = requests_rx.clone();
            if let Ok(worker) = thread::Builder::new()
                .name(format!("texture-load-{index}"))
                .spawn(move || load_thread(&requests_rx, ready_tx))
            {
                workers.push(worker);
            }
        }
        drop(ready_tx);
        if workers.is_empty() {
            return Err(Error::TextureLoad("texture loader unavailable".into()));
        }
        self.requests = Some(requests_tx);
        self.ready = Some(ready_rx);
        self.workers = workers;
        Ok(())
    }

    pub fn busy(&self) -> bool {
        self.in_flight > 0 || self.peeked.is_some() || !self.queued.is_empty()
    }

    pub fn resident_count(&self) -> usize {
        self.residents.len()
    }

    pub fn inflight_count(&self) -> u32 {
        self.in_flight
    }

    pub fn request(
        &mut self,
        bindless: &mut Bindless,
        id: AssetId,
        class: TextureClass,
        path: &Path,
    ) -> Result<TextureId, Error> {
        if let Some(resident) = self.residents.get_mut(&id) {
            resident.refs = resident.refs.saturating_add(1);
            return Ok(resident.id);
        }
        self.ensure_workers()?;
        let texture = bindless.reserve_texture(class)?;
        self.token = self.token.wrapping_add(1);
        let token = self.token;
        self.residents.insert(
            id,
            Resident {
                id: texture,
                refs: 1,
                token,
            },
        );
        self.queued.push_back(Queued {
            id,
            path: path.to_path_buf(),
            token,
        });
        if let Err(err) = self.pump(bindless) {
            self.queued.retain(|job| job.token != token);
            self.residents.remove(&id);
            let _ = bindless.free_texture(texture);
            return Err(err);
        }
        Ok(texture)
    }

    pub fn release(&mut self, bindless: &mut Bindless, id: AssetId) -> Result<(), Error> {
        let Some(resident) = self.residents.get_mut(&id) else {
            return Err(Error::StaleTexture);
        };
        resident.refs = resident.refs.saturating_sub(1);
        if resident.refs > 0 {
            return Ok(());
        }
        let texture = resident.id;
        self.token = self.token.wrapping_add(1);
        self.residents.remove(&id);
        self.queued.retain(|job| job.id != id);
        bindless.free_texture(texture)
    }

    /// Uploads cooked KTX2 bytes supplied by the caller. Unlike [`Self::request`], no file read
    /// or worker thread is involved: the asset service already loaded the blob.
    pub fn upload_bytes(
        &mut self,
        bindless: &mut Bindless,
        commands: &CommandBundle,
        queue: ash::vk::Queue,
        id: AssetId,
        class: TextureClass,
        bytes: &[u8],
    ) -> Result<TextureId, Error> {
        let image = asset::parse_ktx2(bytes).map_err(|err| Error::TextureLoad(err.to_string()))?;
        let texture = if let Some(resident) = self.residents.get_mut(&id) {
            self.token = self.token.wrapping_add(1);
            resident.token = self.token;
            resident.id
        } else {
            let texture = bindless.reserve_texture(class)?;
            self.token = self.token.wrapping_add(1);
            self.residents.insert(
                id,
                Resident {
                    id: texture,
                    refs: 1,
                    token: self.token,
                },
            );
            texture
        };
        match stage(bindless, texture, &image) {
            Ok(Staged::Overflow) => {
                return Err(Error::TextureLoad(
                    "texture does not fit the staging budget".into(),
                ));
            }
            Ok(Staged::Fit | Staged::Oversized) => {}
            Err(err) => {
                let _ = bindless.show_error(texture);
                return Err(err);
            }
        }
        submit_pending(bindless, commands, queue)?;
        Ok(texture)
    }

    pub fn reload(
        &mut self,
        bindless: &mut Bindless,
        commands: &CommandBundle,
        queue: ash::vk::Queue,
        id: AssetId,
        bytes: &[u8],
    ) -> Result<(), Error> {
        let Some(resident) = self.residents.get_mut(&id) else {
            return Err(Error::StaleTexture);
        };
        self.token = self.token.wrapping_add(1);
        resident.token = self.token;
        let texture = resident.id;
        let image = match asset::parse_ktx2(bytes) {
            Ok(image) => image,
            Err(err) => {
                bindless.show_error(texture)?;
                return Err(Error::TextureLoad(err.to_string()));
            }
        };
        match stage(bindless, texture, &image) {
            Ok(Staged::Overflow) => {
                return Err(Error::TextureLoad(
                    "texture does not fit the staging budget".into(),
                ));
            }
            Ok(Staged::Fit | Staged::Oversized) => {}
            Err(err) => {
                let _ = bindless.show_error(texture);
                return Err(err);
            }
        }
        submit_pending(bindless, commands, queue)
    }

    /// Push queued requests even when no decoded texture is ready.
    pub fn pump(&mut self, bindless: &mut Bindless) -> Result<(), Error> {
        let Some(tx) = self.requests.as_ref() else {
            return Ok(());
        };
        while let Some(job) = self.queued.front() {
            let message = Job::Load {
                id: job.id,
                path: job.path.clone(),
                token: job.token,
            };
            match tx.try_send(message) {
                Ok(()) => {
                    self.queued.pop_front();
                    self.in_flight = self.in_flight.saturating_add(1);
                }
                Err(TrySendError::Full(_)) => break,
                Err(TrySendError::Disconnected(_)) => {
                    let queued = std::mem::take(&mut self.queued);
                    for job in queued {
                        self.fail_job(bindless, job.id, job.token);
                    }
                    return Err(Error::TextureLoad("texture loader stopped".into()));
                }
            }
        }
        Ok(())
    }

    pub fn poll(&mut self, bindless: &mut Bindless) -> Result<(), Error> {
        self.pump(bindless)?;
        loop {
            let loaded = if let Some(loaded) = self.peeked.take() {
                loaded
            } else {
                let Some(ready) = self.ready.as_ref() else {
                    break;
                };
                match ready.try_recv() {
                    Ok(loaded) => {
                        self.in_flight = self.in_flight.saturating_sub(1);
                        loaded
                    }
                    Err(_) => break,
                }
            };
            match loaded {
                Loaded::Ready { id, token, image } => {
                    let Some(resident) = self.residents.get(&id) else {
                        continue;
                    };
                    if resident.token != token {
                        continue;
                    }
                    let texture = resident.id;
                    match stage(bindless, texture, &image) {
                        Ok(Staged::Fit) => {}
                        Ok(Staged::Oversized) => break,
                        Ok(Staged::Overflow) => {
                            self.peeked = Some(Loaded::Ready { id, token, image });
                            break;
                        }
                        Err(_) => {
                            let _ = bindless.show_error(texture);
                        }
                    }
                }
                Loaded::Failed { id, token } => {
                    self.fail_job(bindless, id, token);
                }
            }
        }
        Ok(())
    }

    fn fail_job(&mut self, bindless: &mut Bindless, id: AssetId, token: u64) {
        let Some(resident) = self.residents.get(&id) else {
            return;
        };
        if resident.token != token {
            return;
        }
        let _ = bindless.show_error(resident.id);
    }
}

impl Drop for TextureCache {
    fn drop(&mut self) {
        // `ready` sender lives in the workers. Drop the request sender and the
        // ready receiver before joining, or a worker blocked on send never exits.
        self.requests.take();
        self.ready.take();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn load_thread(requests: &Mutex<Receiver<Job>>, ready: SyncSender<Loaded>) {
    profile::set_thread_name(std::thread::current().name().unwrap_or("texture-load"));
    loop {
        let job = {
            let Ok(rx) = requests.lock() else {
                break;
            };
            rx.recv()
        };
        let Ok(job) = job else {
            break;
        };
        let Job::Load { id, path, token } = job;
        let _fiber = profile::enter_fiber();
        let _span = profile::span!("load_ktx2", profile::COLOR_ASSET);
        let loaded = match asset::load_ktx2(&path) {
            Ok(image) => Loaded::Ready { id, token, image },
            Err(_) => Loaded::Failed { id, token },
        };
        if ready.send(loaded).is_err() {
            break;
        }
    }
}

fn stage(
    bindless: &mut Bindless,
    id: TextureId,
    image: &asset::CookedImage,
) -> Result<Staged, Error> {
    let format = TextureFormat::from_vulkan(image.format).ok_or(Error::UnsupportedFormat)?;
    let levels: Vec<ImageLevel> = image
        .levels
        .iter()
        .map(|level| ImageLevel {
            width: level.width,
            height: level.height,
            offset: level.offset,
            bytes: level.bytes,
        })
        .collect();
    bindless.prepare_image(
        id,
        ImageSource {
            format,
            bytes: &image.bytes,
            levels: &levels,
        },
    )
}

fn submit_pending(
    bindless: &mut Bindless,
    commands: &CommandBundle,
    queue: ash::vk::Queue,
) -> Result<(), Error> {
    if !bindless.has_pending_upload() {
        return bindless.finish_upload_deferred().map(|_| ());
    }
    if let Err(err) = commands.submit(queue, |device, command_buffer| {
        bindless.record_upload(device, command_buffer);
        Ok(())
    }) {
        bindless.cancel_upload();
        return Err(err);
    }
    bindless.finish_upload_deferred()?;
    // queue_wait_idle inside submit has finished the copy, so the bytes can go.
    bindless.release_staging();
    Ok(())
}

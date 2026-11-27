use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use scene::AssetId;

use crate::Error;
use crate::bindless::Bindless;
use crate::commands::CommandBundle;
use crate::texture::{ImageLevel, ImageSource, TextureClass, TextureFormat, TextureId};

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
    Stop,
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

pub struct TextureCache {
    residents: HashMap<AssetId, Resident>,
    requests: Sender<Job>,
    ready: Receiver<Loaded>,
    worker: Option<JoinHandle<()>>,
    token: u64,
}

impl TextureCache {
    pub fn new() -> Self {
        let (requests_tx, requests_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("texture-load".into())
            .spawn(move || load_thread(requests_rx, ready_tx))
            .ok();
        Self {
            residents: HashMap::new(),
            requests: requests_tx,
            ready: ready_rx,
            worker,
            token: 0,
        }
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
        if self
            .requests
            .send(Job::Load {
                id,
                path: path.to_path_buf(),
                token,
            })
            .is_err()
        {
            self.residents.remove(&id);
            let _ = bindless.free_texture(texture);
            return Err(Error::TextureLoad("texture loader stopped".into()));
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
        bindless.free_texture(texture)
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
        stage(bindless, texture, &image)?;
        submit_pending(bindless, commands, queue)
    }

    pub fn poll(
        &mut self,
        bindless: &mut Bindless,
        commands: &CommandBundle,
        queue: ash::vk::Queue,
    ) -> Result<(), Error> {
        let mut staged = false;
        while let Ok(loaded) = self.ready.try_recv() {
            match loaded {
                Loaded::Ready { id, token, image } => {
                    let Some(resident) = self.residents.get(&id) else {
                        continue;
                    };
                    if resident.token != token {
                        continue;
                    }
                    let texture = resident.id;
                    if stage(bindless, texture, &image).is_err() {
                        let _ = bindless.show_error(texture);
                        continue;
                    }
                    staged = true;
                }
                Loaded::Failed { id, token } => {
                    let Some(resident) = self.residents.get(&id) else {
                        continue;
                    };
                    if resident.token != token {
                        continue;
                    }
                    let _ = bindless.show_error(resident.id);
                }
            }
        }
        if staged || bindless.has_pending_upload() {
            submit_pending(bindless, commands, queue)?;
        }
        Ok(())
    }
}

impl Drop for TextureCache {
    fn drop(&mut self) {
        let _ = self.requests.send(Job::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn load_thread(requests: Receiver<Job>, ready: Sender<Loaded>) {
    while let Ok(job) = requests.recv() {
        match job {
            Job::Stop => break,
            Job::Load { id, path, token } => {
                let loaded = match asset::load_ktx2(&path) {
                    Ok(image) => Loaded::Ready { id, token, image },
                    Err(_) => Loaded::Failed { id, token },
                };
                if ready.send(loaded).is_err() {
                    break;
                }
            }
        }
    }
}

fn stage(bindless: &mut Bindless, id: TextureId, image: &asset::CookedImage) -> Result<(), Error> {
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
    bindless.finish_upload_deferred().map(|_| ())
}

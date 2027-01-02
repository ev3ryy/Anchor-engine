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
use crate::streaming::{Streaming, base_level, tail_bytes};
use crate::texture::{ImageLevel, ImageSource, Staged, TextureClass, TextureFormat, TextureId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TexturePolicy {
    Pinned,
    Streamed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoadFrom {
    Full,
    Base,
    Exact(u32),
}

const PRIORITY_PINNED: u32 = 1000;
const PRIORITY_EVICT: u32 = 600;
const PRIORITY_BASE: u32 = 500;
const PRIORITY_PROMOTE: u32 = 100;
const DEMOTE_FRAMES: u64 = 90;
const RELEASE_FRAMES: u64 = 900;
const MAX_EVICTIONS_PER_FRAME: usize = 16;

struct Resident {
    id: TextureId,
    refs: u32,
    token: u64,
    path: PathBuf,
    class: TextureClass,
    policy: TexturePolicy,
    base_width: u32,
    base_height: u32,
    full_levels: u32,
    format: Option<TextureFormat>,
    /// Original level index of the image's mip 0. Equal to `full_levels` when no image is resident.
    resident_from: u32,
    /// Original level index a load will produce when it finishes; `None` when idle.
    pending_from: Option<u32>,
    visible_frame: u64,
    satisfied_frames: u64,
    demand_k: Option<u32>,
}

impl Resident {
    fn has_image(&self) -> bool {
        self.full_levels > 0 && self.resident_from < self.full_levels
    }

    fn is_pending(&self) -> bool {
        self.pending_from.is_some()
    }

    fn base_from(&self) -> Option<u32> {
        if self.full_levels > 0 {
            Some(base_level(self.base_width, self.base_height, self.full_levels))
        } else {
            None
        }
    }

    fn tail_bytes_at(&self, from: u32) -> Option<u64> {
        self.format.map(|format| {
            tail_bytes(
                format,
                self.base_width,
                self.base_height,
                from,
                self.full_levels,
            )
        })
    }
}

enum Job {
    Load {
        id: AssetId,
        path: PathBuf,
        token: u64,
        from: LoadFrom,
    },
}

enum Loaded {
    Ready {
        id: AssetId,
        token: u64,
        from_level: u32,
        base_width: u32,
        base_height: u32,
        full_levels: u32,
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
    from: LoadFrom,
    priority: u32,
    seq: u64,
}

pub struct TextureCache {
    residents: HashMap<AssetId, Resident>,
    slot_assets: HashMap<u32, AssetId>,
    requests: Option<SyncSender<Job>>,
    ready: Option<Receiver<Loaded>>,
    workers: Vec<JoinHandle<()>>,
    queued: Vec<Queued>,
    waiting: VecDeque<Loaded>,
    in_flight: u32,
    token: u64,
    seq: u64,
    just_loaded: bool,
}

fn worker_count() -> usize {
    thread::available_parallelism()
        .map(|count| count.get().clamp(2, 8))
        .unwrap_or(4)
}

impl TextureCache {
    pub fn new() -> Self {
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
        Self {
            residents: HashMap::new(),
            slot_assets: HashMap::new(),
            requests: Some(requests_tx),
            ready: Some(ready_rx),
            workers,
            queued: Vec::new(),
            waiting: VecDeque::new(),
            in_flight: 0,
            token: 0,
            seq: 0,
            just_loaded: false,
        }
    }

    pub fn busy(&self) -> bool {
        self.just_loaded
            || self.in_flight > 0
            || !self.queued.is_empty()
            || !self.waiting.is_empty()
    }

    pub fn begin_frame(&mut self) {
        self.just_loaded = false;
    }

    pub fn resident_count(&self) -> usize {
        self.residents.len()
    }

    pub fn inflight_count(&self) -> u32 {
        self.in_flight
    }

    pub fn pending_loads(&self) -> u32 {
        self.in_flight
            .saturating_add(self.queued.len() as u32)
            .saturating_add(self.waiting.len() as u32)
    }

    pub fn request(
        &mut self,
        bindless: &mut Bindless,
        id: AssetId,
        class: TextureClass,
        path: &Path,
        policy: TexturePolicy,
    ) -> Result<TextureId, Error> {
        if let Some(resident) = self.residents.get_mut(&id) {
            resident.refs = resident.refs.saturating_add(1);
            let existing = resident.id;
            if policy == TexturePolicy::Pinned {
                self.set_policy(bindless, id, policy)?;
            }
            return Ok(existing);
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
                path: path.to_path_buf(),
                class,
                policy,
                base_width: 0,
                base_height: 0,
                full_levels: 0,
                format: None,
                resident_from: 0,
                pending_from: None,
                visible_frame: 0,
                satisfied_frames: 0,
                demand_k: None,
            },
        );
        self.slot_assets.insert(texture.index, id);
        if policy == TexturePolicy::Pinned {
            self.queue_load(id, LoadFrom::Full, PRIORITY_PINNED);
            if let Err(err) = self.pump(bindless) {
                self.queued.retain(|job| job.id != id);
                self.residents.remove(&id);
                self.slot_assets.remove(&texture.index);
                let _ = bindless.free_texture(texture);
                return Err(err);
            }
        }
        Ok(texture)
    }

    pub fn set_policy(
        &mut self,
        bindless: &mut Bindless,
        id: AssetId,
        policy: TexturePolicy,
    ) -> Result<(), Error> {
        let Some(resident) = self.residents.get_mut(&id) else {
            return Ok(());
        };
        if resident.policy == policy {
            return Ok(());
        }
        resident.policy = policy;
        if policy == TexturePolicy::Pinned {
            let full = resident.has_image() && resident.resident_from == 0;
            if !full {
                self.queue_load(id, LoadFrom::Full, PRIORITY_PINNED);
            }
            self.pump(bindless)?;
        }
        Ok(())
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
        self.slot_assets.remove(&texture.index);
        self.queued.retain(|job| job.id != id);
        self.waiting.retain(|loaded| match loaded {
            Loaded::Ready { id: loaded, .. } | Loaded::Failed { id: loaded, .. } => *loaded != id,
        });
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
        let Some(resident) = self.residents.get(&id) else {
            return Err(Error::StaleTexture);
        };
        let texture = resident.id;
        let image = match asset::parse_ktx2(bytes) {
            Ok(image) => image,
            Err(err) => {
                bindless.show_error(texture)?;
                return Err(Error::TextureLoad(err.to_string()));
            }
        };
        let Some(format) = TextureFormat::from_vulkan(image.format) else {
            bindless.show_error(texture)?;
            return Err(Error::UnsupportedFormat);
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
        let full_levels = image.levels.len() as u32;
        let base_width = image.width;
        let base_height = image.height;
        if let Some(resident) = self.residents.get_mut(&id) {
            self.token = self.token.wrapping_add(1);
            resident.token = self.token;
            resident.base_width = base_width;
            resident.base_height = base_height;
            resident.full_levels = full_levels;
            resident.format = Some(format);
            resident.resident_from = 0;
            resident.pending_from = None;
            resident.demand_k = None;
            resident.satisfied_frames = 0;
        }
        bindless.set_texture_stream(texture.index, base_width, base_height, full_levels, 0);
        Ok(())
    }

    fn queue_load(&mut self, id: AssetId, from: LoadFrom, priority: u32) {
        let Some(resident) = self.residents.get_mut(&id) else {
            return;
        };
        self.token = self.token.wrapping_add(1);
        let token = self.token;
        resident.token = token;
        let pending_from = match from {
            LoadFrom::Full => 0,
            LoadFrom::Base => {
                if resident.full_levels > 0 {
                    base_level(resident.base_width, resident.base_height, resident.full_levels)
                } else {
                    0
                }
            }
            LoadFrom::Exact(k) => k,
        };
        resident.pending_from = Some(pending_from);
        let path = resident.path.clone();
        self.queued.retain(|job| job.id != id);
        self.seq = self.seq.wrapping_add(1);
        self.queued.push(Queued {
            id,
            path,
            token,
            from,
            priority,
            seq: self.seq,
        });
    }

    /// Push queued requests even when no decoded texture is ready.
    pub fn pump(&mut self, bindless: &mut Bindless) -> Result<(), Error> {
        let Some(tx) = self.requests.as_ref() else {
            return Err(Error::TextureLoad("texture loader stopped".into()));
        };
        loop {
            let Some(index) = self
                .queued
                .iter()
                .enumerate()
                .max_by_key(|(_, job)| (job.priority, std::cmp::Reverse(job.seq)))
                .map(|(index, _)| index)
            else {
                break;
            };
            let job = self.queued.remove(index);
            let message = Job::Load {
                id: job.id,
                path: job.path,
                token: job.token,
                from: job.from,
            };
            match tx.try_send(message) {
                Ok(()) => {
                    self.in_flight = self.in_flight.saturating_add(1);
                }
                Err(TrySendError::Full(message)) => {
                    let Job::Load {
                        id,
                        path,
                        token,
                        from,
                    } = message;
                    self.queued.push(Queued {
                        id,
                        path,
                        token,
                        from,
                        priority: job.priority,
                        seq: job.seq,
                    });
                    break;
                }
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

    pub fn poll(
        &mut self,
        bindless: &mut Bindless,
        streaming: &Streaming,
        _frame: u64,
    ) -> Result<(), Error> {
        self.pump(bindless)?;
        let mut budget_blocked = false;
        loop {
            let loaded = if let Some(ready) = self.ready.as_ref() {
                match ready.try_recv() {
                    Ok(loaded) => {
                        self.in_flight = self.in_flight.saturating_sub(1);
                        loaded
                    }
                    Err(_) => {
                        if budget_blocked {
                            break;
                        }
                        match self.waiting.pop_front() {
                            Some(loaded) => loaded,
                            None => break,
                        }
                    }
                }
            } else {
                break;
            };
            match loaded {
                Loaded::Failed { id, token } => {
                    self.fail_job(bindless, id, token);
                }
                Loaded::Ready {
                    id,
                    token,
                    from_level,
                    base_width,
                    base_height,
                    full_levels,
                    image,
                } => {
                    let Some(resident) = self.residents.get(&id) else {
                        continue;
                    };
                    if resident.token != token {
                        continue;
                    }
                    let texture = resident.id;
                    let policy = resident.policy;
                    let current_from = resident.resident_from;
                    let has_image = resident.has_image();
                    let metadata_known = resident.full_levels > 0;
                    let coarser = has_image && from_level > current_from;
                    let incoming = image.levels.iter().map(|level| level.bytes as u64).sum::<u64>();
                    if policy == TexturePolicy::Streamed
                        && streaming.enabled()
                        && metadata_known
                        && !coarser
                        && streaming.target_bytes() > 0
                        && bindless.texture_bytes().saturating_add(incoming)
                            > streaming.target_bytes()
                    {
                        self.waiting.push_back(Loaded::Ready {
                            id,
                            token,
                            from_level,
                            base_width,
                            base_height,
                            full_levels,
                            image,
                        });
                        budget_blocked = true;
                        continue;
                    }
                    let format = TextureFormat::from_vulkan(image.format);
                    match stage(bindless, texture, &image) {
                        Ok(Staged::Fit) => {}
                        Ok(Staged::Oversized) => {
                            self.commit_loaded(
                                id, texture, format, from_level, base_width, base_height,
                                full_levels, bindless,
                            );
                            break;
                        }
                        Ok(Staged::Overflow) => {
                            self.waiting.push_front(Loaded::Ready {
                                id,
                                token,
                                from_level,
                                base_width,
                                base_height,
                                full_levels,
                                image,
                            });
                            break;
                        }
                        Err(_) => {
                            let _ = bindless.show_error(texture);
                            if let Some(resident) = self.residents.get_mut(&id) {
                                if resident.token == token {
                                    resident.pending_from = None;
                                }
                            }
                            continue;
                        }
                    }
                    self.commit_loaded(
                        id, texture, format, from_level, base_width, base_height, full_levels,
                        bindless,
                    );
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_loaded(
        &mut self,
        id: AssetId,
        texture: TextureId,
        format: Option<TextureFormat>,
        from_level: u32,
        base_width: u32,
        base_height: u32,
        full_levels: u32,
        bindless: &mut Bindless,
    ) {
        if let Some(resident) = self.residents.get_mut(&id) {
            resident.base_width = base_width;
            resident.base_height = base_height;
            resident.full_levels = full_levels;
            resident.format = format;
            resident.resident_from = from_level;
            resident.pending_from = None;
            resident.demand_k = None;
            resident.satisfied_frames = 0;
        }
        self.just_loaded = true;
        bindless.set_texture_stream(
            texture.index,
            base_width,
            base_height,
            full_levels,
            from_level,
        );
    }

    pub fn apply_demands(&mut self, demands: &[(u32, u32)], _frame: u64) {
        for &(slot, k) in demands {
            let Some(&asset) = self.slot_assets.get(&slot) else {
                continue;
            };
            let Some(resident) = self.residents.get_mut(&asset) else {
                continue;
            };
            if resident.policy == TexturePolicy::Streamed && k < resident.resident_from {
                resident.demand_k = Some(resident.demand_k.map_or(k, |old| old.min(k)));
            }
        }
    }

    pub fn note_visible(
        &mut self,
        bindless: &mut Bindless,
        slots: &[u32],
        frame: u64,
    ) -> Result<(), Error> {
        let mut requests = Vec::new();
        for &slot in slots {
            let Some(&asset) = self.slot_assets.get(&slot) else {
                continue;
            };
            let Some(resident) = self.residents.get_mut(&asset) else {
                continue;
            };
            resident.visible_frame = frame;
            if resident.policy == TexturePolicy::Streamed
                && !resident.is_pending()
                && !resident.has_image()
            {
                requests.push(asset);
            }
        }
        requests.sort_unstable();
        requests.dedup();
        for asset in requests {
            self.queue_load(asset, LoadFrom::Base, PRIORITY_BASE);
        }
        self.pump(bindless)
    }

    pub fn update_streaming(
        &mut self,
        bindless: &mut Bindless,
        streaming: &mut Streaming,
        frame: u64,
    ) -> Result<(), Error> {
        let total = bindless.texture_bytes();
        let target = streaming.target_bytes();
        let mut promotions: Vec<(AssetId, u32)> = Vec::new();
        let mut demotions: Vec<(AssetId, u32, u32)> = Vec::new();
        let mut releases: Vec<AssetId> = Vec::new();
        let mut base_requests: Vec<AssetId> = Vec::new();
        let mut base_need = 0u64;
        for (&asset, resident) in &mut self.residents {
            if resident.policy != TexturePolicy::Streamed {
                resident.demand_k = None;
                continue;
            }
            if resident.full_levels == 0 {
                resident.demand_k = None;
                if resident.visible_frame == frame && !resident.is_pending() {
                    base_requests.push(asset);
                }
                continue;
            }
            let base = base_level(resident.base_width, resident.base_height, resident.full_levels);
            let visible = resident.visible_frame == frame;
            let demand = resident.demand_k.take();
            if let Some(k) = demand {
                resident.satisfied_frames = 0;
                if resident.resident_from > k
                    && !resident.pending_from.is_some_and(|pending| pending <= k)
                {
                    promotions.push((asset, k));
                }
            } else if visible {
                resident.satisfied_frames = resident.satisfied_frames.saturating_add(1);
                if resident.satisfied_frames > DEMOTE_FRAMES
                    && resident.has_image()
                    && resident.resident_from < base
                    && !resident.is_pending()
                {
                    demotions.push((asset, base, PRIORITY_PROMOTE));
                }
            } else if resident.visible_frame > 0 {
                let unseen = frame.saturating_sub(resident.visible_frame);
                if unseen > RELEASE_FRAMES
                    && resident.has_image()
                    && !resident.is_pending()
                {
                    releases.push(asset);
                } else if unseen > DEMOTE_FRAMES
                    && resident.has_image()
                    && resident.resident_from < base
                    && !resident.is_pending()
                {
                    demotions.push((asset, base, PRIORITY_PROMOTE));
                }
            }
            if visible && !resident.has_image() && !resident.is_pending() {
                base_requests.push(asset);
            }
        }
        base_requests.sort_unstable();
        base_requests.dedup();
        for &asset in &base_requests {
            let Some(resident) = self.residents.get(&asset) else {
                continue;
            };
            if !resident.has_image()
                && let Some(base) = resident.base_from()
            {
                base_need = base_need.saturating_add(
                    resident.tail_bytes_at(base).unwrap_or(0),
                );
            }
        }
        for asset in base_requests {
            self.queue_load(asset, LoadFrom::Base, PRIORITY_BASE);
        }

        promotions.sort_by_key(|&(_, k)| k);
        let enforce = streaming.enabled() && target > 0;
        let mut projected = total.saturating_add(base_need);
        let mut blocked_need = 0u64;
        let mut planned_promotions = Vec::new();
        for (asset, k) in promotions {
            let Some(resident) = self.residents.get(&asset) else {
                continue;
            };
            let incoming = resident.tail_bytes_at(k).unwrap_or(0);
            let current = if resident.has_image() {
                resident.tail_bytes_at(resident.resident_from).unwrap_or(0)
            } else {
                0
            };
            let delta = incoming.saturating_sub(current);
            if enforce && projected.saturating_add(delta) > target {
                blocked_need = blocked_need.saturating_add(delta);
                continue;
            }
            planned_promotions.push((asset, k, delta));
            projected = projected.saturating_add(delta);
        }
        for (asset, k, _) in planned_promotions {
            self.queue_load(asset, LoadFrom::Exact(k), PRIORITY_PROMOTE);
            streaming.note_promotion();
        }

        let mut evict_slots = 0usize;
        let mut freed = 0u64;
        let need = if enforce {
            total
                .saturating_add(blocked_need)
                .saturating_add(base_need)
                .saturating_sub(target)
        } else {
            0
        };
        if need > 0 {
            let mut victims: Vec<(AssetId, bool, u64, u64, u32)> = Vec::new();
            for (&asset, resident) in &self.residents {
                if resident.policy != TexturePolicy::Streamed
                    || !resident.has_image()
                    || resident.is_pending()
                {
                    continue;
                }
                let Some(base) = resident.base_from() else {
                    continue;
                };
                let Some(current) = resident.tail_bytes_at(resident.resident_from) else {
                    continue;
                };
                let Some(base_bytes) = resident.tail_bytes_at(base) else {
                    continue;
                };
                let savings = current.saturating_sub(base_bytes);
                let visible = resident.visible_frame == frame;
                victims.push((asset, visible, resident.visible_frame, savings, base));
            }
            victims.sort_by_key(|&(_, visible, last_seen, savings, _)| {
                (visible, last_seen, std::cmp::Reverse(savings))
            });
            for (asset, _visible, _last_seen, savings, base) in victims {
                if freed >= need || evict_slots >= MAX_EVICTIONS_PER_FRAME {
                    break;
                }
                let Some(resident) = self.residents.get(&asset) else {
                    continue;
                };
                if resident.resident_from >= base {
                    continue;
                }
                if savings > 0 {
                    self.queue_load(asset, LoadFrom::Base, PRIORITY_EVICT);
                    streaming.note_demotion();
                    freed = freed.saturating_add(savings);
                    evict_slots += 1;
                }
            }
        }
        if enforce && total > target && freed < total - target {
            let mut extra: Vec<(AssetId, u64, bool)> = Vec::new();
            for (&asset, resident) in &self.residents {
                if resident.policy != TexturePolicy::Streamed
                    || !resident.has_image()
                    || resident.is_pending()
                {
                    continue;
                }
                let Some(current) = resident.tail_bytes_at(resident.resident_from) else {
                    continue;
                };
                let visible = resident.visible_frame == frame;
                extra.push((asset, current, visible));
            }
            extra.sort_by_key(|&(_, _, visible)| visible);
            for (asset, bytes, visible) in extra {
                if freed >= need || visible || evict_slots >= MAX_EVICTIONS_PER_FRAME {
                    break;
                }
                self.release_streamed_image(bindless, streaming, asset)?;
                freed = freed.saturating_add(bytes);
                evict_slots += 1;
            }
        }

        for (asset, k, priority) in demotions {
            if let Some(resident) = self.residents.get(&asset)
                && resident.resident_from < k
                && !resident.is_pending()
            {
                self.queue_load(asset, LoadFrom::Exact(k), priority);
                streaming.note_demotion();
            }
        }
        for asset in releases {
            self.release_streamed_image(bindless, streaming, asset)?;
        }
        self.pump(bindless)?;
        Ok(())
    }

    fn release_streamed_image(
        &mut self,
        bindless: &mut Bindless,
        streaming: &mut Streaming,
        asset: AssetId,
    ) -> Result<(), Error> {
        let Some(resident) = self.residents.get_mut(&asset) else {
            return Ok(());
        };
        if !resident.has_image() {
            return Ok(());
        }
        self.token = self.token.wrapping_add(1);
        resident.token = self.token;
        resident.pending_from = None;
        resident.resident_from = resident.full_levels;
        resident.demand_k = None;
        resident.satisfied_frames = 0;
        let id = resident.id;
        let class = resident.class;
        let index = id.index;
        let base_width = resident.base_width;
        let base_height = resident.base_height;
        let full_levels = resident.full_levels;
        self.queued.retain(|job| job.id != asset);
        bindless.release_texture_image(id, class)?;
        bindless.set_texture_stream(index, base_width, base_height, full_levels, full_levels);
        streaming.note_release();
        Ok(())
    }

    pub fn pinned_bytes(&self) -> u64 {
        self.residents
            .values()
            .filter(|resident| resident.policy == TexturePolicy::Pinned)
            .filter_map(|resident| resident.tail_bytes_at(0))
            .sum()
    }

    fn fail_job(&mut self, bindless: &mut Bindless, id: AssetId, token: u64) {
        let Some(resident) = self.residents.get(&id) else {
            return;
        };
        if resident.token != token {
            return;
        }
        let _ = bindless.show_error(resident.id);
        if let Some(resident) = self.residents.get_mut(&id) {
            if resident.token == token {
                resident.pending_from = None;
            }
        }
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
        let Job::Load {
            id,
            path,
            token,
            from,
        } = job;
        let _fiber = profile::enter_fiber();
        let _span = profile::span!("load_ktx2", profile::COLOR_ASSET);
        let loaded = match load_levels(&path, from) {
            Ok((from_level, base_width, base_height, full_levels, image)) => Loaded::Ready {
                id,
                token,
                from_level,
                base_width,
                base_height,
                full_levels,
                image,
            },
            Err(_) => Loaded::Failed { id, token },
        };
        if ready.send(loaded).is_err() {
            break;
        }
    }
}

fn load_levels(
    path: &Path,
    from: LoadFrom,
) -> Result<(u32, u32, u32, u32, asset::CookedImage), Error> {
    match from {
        LoadFrom::Full => {
            let image = asset::load_ktx2(path).map_err(|err| Error::TextureLoad(err.to_string()))?;
            let full_levels = image.levels.len() as u32;
            let width = image.width;
            let height = image.height;
            Ok((0, width, height, full_levels, image))
        }
        LoadFrom::Base | LoadFrom::Exact(_) => {
            let header = asset::ktx2_header(path).map_err(|err| Error::TextureLoad(err.to_string()))?;
            let level = match from {
                LoadFrom::Base => base_level(header.width, header.height, header.levels),
                LoadFrom::Exact(level) => level.min(header.levels.saturating_sub(1)),
                LoadFrom::Full => 0,
            };
            let image = asset::load_ktx2_levels(path, level)
                .map_err(|err| Error::TextureLoad(err.to_string()))?;
            Ok((level, header.width, header.height, header.levels, image))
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

use ash::{Device, Instance, vk};

use crate::Error;
use crate::gpu::{GpuBuffer, GpuImage, ImageRegion};

pub const FALLBACK_COUNT: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureId {
    pub index: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SamplerId {
    LinearRepeat = 0,
    LinearClamp = 1,
    NearestRepeat = 2,
    NearestClamp = 3,
}

/// Which 1×1 fallback a missing texture shows until its bytes arrive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureClass {
    Color,
    Normal,
    Linear,
    Orm,
}

impl TextureClass {
    pub fn fallback_index(self) -> u32 {
        match self {
            Self::Color | Self::Linear => 0,
            Self::Normal => 2,
            Self::Orm => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureFormat {
    Rgba8Srgb,
    Rgba8Unorm,
    Bc7Srgb,
    Bc7Unorm,
    Bc5Unorm,
    Bc4Unorm,
    Rgba16Float,
}

impl TextureFormat {
    pub fn vulkan(self) -> vk::Format {
        match self {
            Self::Rgba8Srgb => vk::Format::R8G8B8A8_SRGB,
            Self::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
            Self::Bc7Srgb => vk::Format::BC7_SRGB_BLOCK,
            Self::Bc7Unorm => vk::Format::BC7_UNORM_BLOCK,
            Self::Bc5Unorm => vk::Format::BC5_UNORM_BLOCK,
            Self::Bc4Unorm => vk::Format::BC4_UNORM_BLOCK,
            Self::Rgba16Float => vk::Format::R16G16B16A16_SFLOAT,
        }
    }

    pub fn from_vulkan(format: u32) -> Option<Self> {
        let format = format as i32;
        Some(match vk::Format::from_raw(format) {
            vk::Format::R8G8B8A8_SRGB => Self::Rgba8Srgb,
            vk::Format::R8G8B8A8_UNORM => Self::Rgba8Unorm,
            vk::Format::BC7_SRGB_BLOCK => Self::Bc7Srgb,
            vk::Format::BC7_UNORM_BLOCK => Self::Bc7Unorm,
            vk::Format::BC5_UNORM_BLOCK => Self::Bc5Unorm,
            vk::Format::BC4_UNORM_BLOCK => Self::Bc4Unorm,
            vk::Format::R16G16B16A16_SFLOAT => Self::Rgba16Float,
            _ => return None,
        })
    }

    /// Compressed block size. Uncompressed RGBA8 has no block.
    pub fn block_bytes(self) -> Option<u32> {
        match self {
            Self::Bc4Unorm => Some(8),
            Self::Bc5Unorm | Self::Bc7Unorm | Self::Bc7Srgb => Some(16),
            Self::Rgba8Srgb | Self::Rgba8Unorm | Self::Rgba16Float => None,
        }
    }

    fn copy_align(self) -> usize {
        match self {
            Self::Rgba16Float => 8,
            _ => self.block_bytes().unwrap_or(4) as usize,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageLevel {
    pub width: u32,
    pub height: u32,
    pub offset: usize,
    pub bytes: usize,
}

pub struct ImageSource<'a> {
    pub format: TextureFormat,
    pub bytes: &'a [u8],
    pub levels: &'a [ImageLevel],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlannedCopy {
    pub buffer_offset: u64,
    pub mip_level: u32,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
}

pub fn mip_count(width: u32, height: u32) -> u32 {
    let extent = width.max(height).max(1);
    u32::BITS - extent.leading_zeros()
}

pub fn level_extent(width: u32, height: u32, level: u32) -> (u32, u32) {
    ((width >> level).max(1), (height >> level).max(1))
}

pub fn level_byte_count(format: TextureFormat, width: u32, height: u32) -> usize {
    match format.block_bytes() {
        Some(block) => {
            let blocks_x = ((width + 3) / 4) as usize;
            let blocks_y = ((height + 3) / 4) as usize;
            blocks_x * blocks_y * block as usize
        }
        None => {
            let texel = if format == TextureFormat::Rgba16Float {
                8
            } else {
                4
            };
            width as usize * height as usize * texel
        }
    }
}

/// Tight mip chain laid out from level 0. Offsets stay aligned to the block size.
pub fn plan_copies(format: TextureFormat, width: u32, height: u32) -> Vec<PlannedCopy> {
    let mut offset = 0u64;
    (0..mip_count(width, height))
        .map(|level| {
            let (level_width, level_height) = level_extent(width, height, level);
            let bytes = level_byte_count(format, level_width, level_height);
            let copy = PlannedCopy {
                buffer_offset: offset,
                mip_level: level,
                width: level_width,
                height: level_height,
                bytes,
            };
            offset += bytes as u64;
            copy
        })
        .collect()
}

struct TextureSlot {
    generation: u32,
    live: bool,
    image: Option<GpuImage>,
    pending: Option<GpuImage>,
    pending_view: Option<vk::ImageView>,
    current_view: vk::ImageView,
    leases: u32,
    pending_free: bool,
    leased_old: Vec<GpuImage>,
}

struct PendingTexture {
    index: u32,
    generation: u32,
    mip_levels: u32,
    regions: Vec<ImageRegion>,
    image: GpuImage,
    staging: vk::Buffer,
}

/// One frame copies at most this much, and at most [`FRAME_IMAGE_CAP`] images.
const STAGING_CAPACITY: usize = 32 * 1024 * 1024;
const FRAME_IMAGE_CAP: usize = 16;

pub(crate) enum Staged {
    /// Bytes landed in the 32MB staging buffer.
    Fit,
    /// One texture larger than 32MB landed in a temporary buffer. Stop the frame.
    Oversized,
    /// Does not fit in what this frame has left. Nothing was written.
    Overflow,
}

struct FreedTexture {
    index: u32,
    image: Option<GpuImage>,
    pending: Option<GpuImage>,
}

pub struct TextureStore {
    device: Device,
    instance: Instance,
    physical_device: vk::PhysicalDevice,
    staging: Option<GpuBuffer>,
    staging_used: usize,
    frame_images: usize,
    /// A >32MB texture took the frame. Further copies wait until it retires.
    holding_oversize: bool,
    oversized: Vec<GpuBuffer>,
    /// The last submitted frame still reads `staging` / `oversized`.
    upload_inflight: bool,
    textures: Vec<TextureSlot>,
    free_textures: Vec<u32>,
    pending: Vec<PendingTexture>,
    freed: Vec<FreedTexture>,
    fallback_views: [vk::ImageView; FALLBACK_COUNT as usize],
    fallback_ids: [TextureId; FALLBACK_COUNT as usize],
}

impl TextureStore {
    pub fn new(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        capacity: u32,
    ) -> Self {
        Self {
            device: device.clone(),
            instance: instance.clone(),
            physical_device,
            staging: None,
            staging_used: 0,
            frame_images: 0,
            holding_oversize: false,
            oversized: Vec::new(),
            upload_inflight: false,
            textures: (0..capacity)
                .map(|_| TextureSlot {
                    generation: 0,
                    live: false,
                    image: None,
                    pending: None,
                    pending_view: None,
                    current_view: vk::ImageView::null(),
                    leases: 0,
                    pending_free: false,
                    leased_old: Vec::new(),
                })
                .collect(),
            free_textures: (FALLBACK_COUNT..capacity).rev().collect(),
            pending: Vec::new(),
            freed: Vec::new(),
            fallback_views: [vk::ImageView::null(); FALLBACK_COUNT as usize],
            fallback_ids: [TextureId {
                index: 0,
                generation: 0,
            }; FALLBACK_COUNT as usize],
        }
    }

    pub fn prepare_fallbacks(&mut self) -> Result<(), Error> {
        let pixels: [([u8; 4], TextureFormat); FALLBACK_COUNT as usize] = [
            ([255, 255, 255, 255], TextureFormat::Rgba8Srgb),
            ([0, 0, 0, 255], TextureFormat::Rgba8Srgb),
            ([128, 128, 255, 255], TextureFormat::Rgba8Unorm),
            ([255, 255, 0, 255], TextureFormat::Rgba8Unorm),
            ([255, 0, 255, 255], TextureFormat::Rgba8Srgb),
        ];
        for (index, (texel, format)) in pixels.into_iter().enumerate() {
            let level = ImageLevel {
                width: 1,
                height: 1,
                offset: 0,
                bytes: 4,
            };
            self.prepare_now(
                index as u32,
                ImageSource {
                    format,
                    bytes: &texel,
                    levels: &[level],
                },
                false,
            )?;
        }
        Ok(())
    }

    pub fn prepare(&mut self, width: u32, height: u32, pixels: &[u8]) -> Result<(), Error> {
        let index = self.allocate()?;
        let level = ImageLevel {
            width,
            height,
            offset: 0,
            bytes: pixels.len(),
        };
        if let Err(err) = self.prepare_now(
            index,
            ImageSource {
                format: TextureFormat::Rgba8Srgb,
                bytes: pixels,
                levels: std::slice::from_ref(&level),
            },
            false,
        ) {
            self.free_textures.push(index);
            return Err(err);
        }
        Ok(())
    }

    pub fn prepare_into(
        &mut self,
        id: TextureId,
        source: ImageSource<'_>,
    ) -> Result<Staged, Error> {
        self.require_live(id)?;
        let staged = self.prepare_index(id.index, source, true)?;
        if matches!(staged, Staged::Overflow) {
            return Ok(staged);
        }
        if let Some(newest) = self.pending.iter().rposition(|item| item.index == id.index) {
            let stale: Vec<_> = self
                .pending
                .iter()
                .enumerate()
                .filter(|(position, item)| item.index == id.index && *position != newest)
                .map(|(position, _)| position)
                .collect();
            for position in stale.into_iter().rev() {
                self.pending.remove(position);
            }
        }
        Ok(staged)
    }

    pub fn queue_view(&mut self, id: TextureId, view: vk::ImageView) -> Result<(), Error> {
        self.require_live(id)?;
        let slot = &mut self.textures[id.index as usize];
        if let Some(image) = slot.pending.take() {
            drop(image);
        }
        slot.pending_view = Some(view);
        Ok(())
    }

    /// Total device memory held by texture images, including pending and lease-retired images.
    pub fn bytes(&self) -> u64 {
        let mut total = 0u64;
        for slot in &self.textures {
            if let Some(image) = slot.image.as_ref() {
                total += image.bytes();
            }
            if let Some(image) = slot.pending.as_ref() {
                total += image.bytes();
            }
            for image in &slot.leased_old {
                total += image.bytes();
            }
        }
        for item in &self.pending {
            total += item.image.bytes();
        }
        for item in &self.freed {
            if let Some(image) = item.image.as_ref() {
                total += image.bytes();
            }
            if let Some(image) = item.pending.as_ref() {
                total += image.bytes();
            }
        }
        total
    }

    /// Switches a live slot back to its class fallback view and drops its image once the frame
    /// fence signals. The slot and its handle stay valid so the texture can be re-uploaded later.
    pub fn release_image(&mut self, id: TextureId, class: TextureClass) -> Result<(), Error> {
        self.require_live(id)?;
        let view = self.fallback_views[class.fallback_index() as usize];
        self.queue_view(id, view)
    }

    pub fn reserve(&mut self, class: TextureClass) -> Result<TextureId, Error> {
        let index = self.allocate()?;
        let slot = &mut self.textures[index as usize];
        let generation = next_generation(slot.generation);
        slot.generation = generation;
        slot.live = true;
        slot.image = None;
        slot.pending = None;
        slot.pending_view = None;
        slot.current_view = self.fallback_views[class.fallback_index() as usize];
        slot.leases = 0;
        slot.pending_free = false;
        slot.leased_old.clear();
        Ok(TextureId { index, generation })
    }

    pub fn lease_view(&mut self, id: TextureId) -> Result<vk::ImageView, Error> {
        let slot = self
            .textures
            .get_mut(id.index as usize)
            .ok_or(Error::StaleTexture)?;
        if !slot.live
            || slot.generation != id.generation
            || slot.current_view == vk::ImageView::null()
        {
            return Err(Error::StaleTexture);
        }
        slot.leases = slot.leases.saturating_add(1);
        Ok(slot.current_view)
    }

    pub fn release_lease(&mut self, id: TextureId) -> Result<(), Error> {
        let Some(slot) = self.textures.get_mut(id.index as usize) else {
            return Err(Error::StaleTexture);
        };
        if !slot.live || slot.generation != id.generation {
            return Err(Error::StaleTexture);
        }
        slot.leases = slot.leases.saturating_sub(1);
        if slot.leases == 0 {
            slot.leased_old.clear();
            if slot.pending_free {
                self.free_live(id.index);
            }
        }
        Ok(())
    }

    pub fn fallback(&self, class: TextureClass) -> TextureId {
        self.fallback_ids[class.fallback_index() as usize]
    }

    pub fn error_texture(&self) -> TextureId {
        self.fallback_ids[4]
    }

    pub fn error_view(&self) -> vk::ImageView {
        self.fallback_views[4]
    }

    pub fn class_view(&self, class: TextureClass) -> vk::ImageView {
        self.fallback_views[class.fallback_index() as usize]
    }

    pub fn record(&self, device: &Device, command_buffer: vk::CommandBuffer) {
        for item in &self.pending {
            crate::gpu::record_image_upload(
                device,
                command_buffer,
                item.staging,
                item.image.image(),
                item.mip_levels,
                &item.regions,
            );
        }
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn cancel_upload(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        for item in pending {
            self.release_unused(item.index);
        }
        self.release_staging();
    }

    /// Previous frame's fence has signaled, so the GPU is done with the copy.
    pub fn retire_submitted(&mut self) {
        if self.upload_inflight {
            self.release_staging();
        }
    }

    /// The copy was submitted. Staging stays intact until [`retire_submitted`].
    pub fn arm_inflight(&mut self) {
        if self.staging_used > 0 || !self.oversized.is_empty() {
            self.upload_inflight = true;
        }
    }

    pub(crate) fn release_staging(&mut self) {
        self.staging_used = 0;
        self.frame_images = 0;
        self.holding_oversize = false;
        self.oversized.clear();
        self.upload_inflight = false;
    }

    pub fn finish_immediate(
        &mut self,
        mut write_sampled: impl FnMut(u32, vk::ImageView) -> Result<(), Error>,
    ) -> Result<Vec<TextureId>, Error> {
        let pending = std::mem::take(&mut self.pending);
        self.release_staging();
        let mut published = Vec::with_capacity(pending.len());
        for item in pending {
            let view = item.image.view;
            if let Err(err) = write_sampled(item.index, view) {
                self.release_unused(item.index);
                drop(item.image);
                for rest in published {
                    let _ = self.free(rest);
                }
                return Err(err);
            }
            let id = TextureId {
                index: item.index,
                generation: item.generation,
            };
            let slot = &mut self.textures[item.index as usize];
            slot.generation = item.generation;
            slot.live = true;
            slot.image = Some(item.image);
            slot.current_view = view;
            slot.leases = 0;
            slot.pending_free = false;
            slot.leased_old.clear();
            if item.index < FALLBACK_COUNT {
                self.fallback_views[item.index as usize] = view;
                self.fallback_ids[item.index as usize] = id;
            }
            published.push(id);
        }
        Ok(published)
    }

    /// Keeps the current descriptor until [`flush`] after the frame fence.
    /// Staging bytes stay live until [`retire_submitted`].
    pub fn finish_deferred(&mut self) -> Result<Vec<TextureId>, Error> {
        let pending = std::mem::take(&mut self.pending);
        let mut ids = Vec::with_capacity(pending.len());
        for item in pending {
            let slot = &mut self.textures[item.index as usize];
            if !slot.live || slot.generation != item.generation {
                drop(item.image);
                continue;
            }
            if let Some(previous) = slot.pending.replace(item.image) {
                drop(previous);
            }
            slot.pending_view = None;
            ids.push(TextureId {
                index: item.index,
                generation: item.generation,
            });
        }
        Ok(ids)
    }

    pub fn free(&mut self, id: TextureId) -> Result<(), Error> {
        if id.index < FALLBACK_COUNT {
            return Err(Error::StaleTexture);
        }
        let slot = self
            .textures
            .get_mut(id.index as usize)
            .ok_or(Error::StaleTexture)?;
        if !slot.live || slot.generation != id.generation {
            return Err(Error::StaleTexture);
        }
        if slot.leases > 0 {
            slot.pending_free = true;
            return Ok(());
        }
        self.free_live(id.index);
        Ok(())
    }

    fn free_live(&mut self, index: u32) {
        let slot = &mut self.textures[index as usize];
        slot.live = false;
        slot.generation = next_generation(slot.generation);
        slot.leased_old.clear();
        slot.pending_free = false;
        slot.current_view = vk::ImageView::null();
        self.freed.push(FreedTexture {
            index,
            image: slot.image.take(),
            pending: slot.pending.take(),
        });
        slot.pending_view = None;
    }

    /// Whether the texture's uploaded image (or its error fallback) is current in the bindless
    /// descriptor set. `false` while the asynchronous load is still pending.
    pub fn is_loaded(&self, id: TextureId) -> bool {
        let Some(slot) = self.textures.get(id.index as usize) else {
            return false;
        };
        slot.live
            && slot.generation == id.generation
            && (slot.image.is_some() || slot.current_view == self.fallback_views[4])
    }

    pub fn index(&self, id: TextureId) -> Result<u32, Error> {
        let slot = self
            .textures
            .get(id.index as usize)
            .ok_or(Error::StaleTexture)?;
        if !slot.live || slot.generation != id.generation {
            return Err(Error::StaleTexture);
        }
        Ok(id.index)
    }

    pub fn flush(
        &mut self,
        mut write_sampled: impl FnMut(u32, vk::ImageView) -> Result<(), Error>,
    ) {
        let freed = std::mem::take(&mut self.freed);
        let mut retry_free = Vec::new();
        for item in freed {
            if write_sampled(item.index, self.fallback_views[0]).is_err() {
                retry_free.push(item);
                continue;
            }
            drop(item.image);
            drop(item.pending);
            self.free_textures.push(item.index);
        }
        self.freed = retry_free;

        let mut updates = Vec::new();
        for (index, slot) in self.textures.iter().enumerate() {
            if !slot.live {
                continue;
            }
            if let Some(view) = slot
                .pending
                .as_ref()
                .map(|image| image.view)
                .or(slot.pending_view)
            {
                updates.push((index as u32, view));
            }
        }
        for (index, view) in updates {
            if write_sampled(index, view).is_err() {
                continue;
            }
            let slot = &mut self.textures[index as usize];
            let old = slot.image.take();
            if let Some(image) = slot.pending.take() {
                slot.image = Some(image);
            }
            slot.pending_view = None;
            slot.current_view = view;
            if let Some(old) = old {
                if slot.leases > 0 {
                    slot.leased_old.push(old);
                } else {
                    drop(old);
                }
            }
        }
    }

    fn allocate(&mut self) -> Result<u32, Error> {
        self.free_textures.pop().ok_or(Error::OutOfTextures)
    }

    fn require_live(&self, id: TextureId) -> Result<(), Error> {
        let slot = self
            .textures
            .get(id.index as usize)
            .ok_or(Error::StaleTexture)?;
        if !slot.live || slot.generation != id.generation {
            return Err(Error::StaleTexture);
        }
        Ok(())
    }

    fn release_unused(&mut self, index: u32) {
        if index < FALLBACK_COUNT {
            return;
        }
        let slot = &self.textures[index as usize];
        if slot.live {
            return;
        }
        self.free_textures.push(index);
    }

    fn prepare_now(
        &mut self,
        index: u32,
        source: ImageSource<'_>,
        keep_generation: bool,
    ) -> Result<(), Error> {
        match self.prepare_index(index, source, keep_generation)? {
            Staged::Overflow => Err(Error::InvalidImage),
            Staged::Fit | Staged::Oversized => Ok(()),
        }
    }

    fn prepare_index(
        &mut self,
        index: u32,
        source: ImageSource<'_>,
        keep_generation: bool,
    ) -> Result<Staged, Error> {
        if source.levels.is_empty() || source.bytes.is_empty() {
            return Err(Error::InvalidImage);
        }
        let align = source.format.copy_align();
        for level in source.levels {
            if level.width == 0 || level.height == 0 {
                return Err(Error::InvalidImage);
            }
            let expected = level_byte_count(source.format, level.width, level.height);
            if level.bytes != expected
                || level.offset % align != 0
                || level
                    .offset
                    .checked_add(level.bytes)
                    .is_none_or(|end| end > source.bytes.len())
            {
                return Err(Error::InvalidImage);
            }
        }
        let Some(placed) = self.stage_bytes(source.bytes, align.max(16))? else {
            return Ok(Staged::Overflow);
        };
        let regions = source
            .levels
            .iter()
            .enumerate()
            .map(|(level_index, level)| ImageRegion {
                buffer_offset: placed.offset + level.offset as vk::DeviceSize,
                mip_level: level_index as u32,
                extent: vk::Extent2D {
                    width: level.width,
                    height: level.height,
                },
            })
            .collect();
        let base_level = source.levels[0];
        let generation = if keep_generation {
            self.textures[index as usize].generation
        } else {
            next_generation(self.textures[index as usize].generation)
        };
        let image = GpuImage::sampled(
            &self.instance,
            self.physical_device,
            &self.device,
            vk::Extent2D {
                width: base_level.width,
                height: base_level.height,
            },
            source.format.vulkan(),
            source.levels.len() as u32,
        )?;
        self.pending.push(PendingTexture {
            index,
            generation,
            mip_levels: source.levels.len() as u32,
            regions,
            image,
            staging: placed.buffer,
        });
        Ok(if placed.oversized {
            Staged::Oversized
        } else {
            Staged::Fit
        })
    }

    /// `None` means the bytes stay with the caller until a later frame.
    fn stage_bytes(&mut self, bytes: &[u8], align: usize) -> Result<Option<Placement>, Error> {
        if self.holding_oversize || self.frame_images >= FRAME_IMAGE_CAP {
            return Ok(None);
        }
        let start = align_up(self.staging_used, align);
        let Some(end) = start.checked_add(bytes.len()) else {
            return Ok(None);
        };
        if end <= STAGING_CAPACITY {
            self.ensure_main_staging()?;
            let staging = self.staging.as_ref().expect("staging buffer");
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    staging.mapped().add(start),
                    bytes.len(),
                );
            }
            self.staging_used = end;
            self.frame_images += 1;
            return Ok(Some(Placement {
                buffer: staging.buffer,
                offset: start as vk::DeviceSize,
                oversized: false,
            }));
        }
        if self.staging_used != 0 {
            return Ok(None);
        }
        let temp = GpuBuffer::host_visible(
            &self.instance,
            self.physical_device,
            &self.device,
            (bytes.len().max(4)) as vk::DeviceSize,
            vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), temp.mapped(), bytes.len());
        }
        let buffer = temp.buffer;
        self.oversized.push(temp);
        self.frame_images += 1;
        self.holding_oversize = true;
        Ok(Some(Placement {
            buffer,
            offset: 0,
            oversized: true,
        }))
    }

    fn ensure_main_staging(&mut self) -> Result<(), Error> {
        if self.staging.is_some() {
            return Ok(());
        }
        self.staging = Some(GpuBuffer::host_visible(
            &self.instance,
            self.physical_device,
            &self.device,
            STAGING_CAPACITY as vk::DeviceSize,
            vk::BufferUsageFlags::TRANSFER_SRC,
        )?);
        Ok(())
    }
}

struct Placement {
    buffer: vk::Buffer,
    offset: vk::DeviceSize,
    oversized: bool,
}

fn align_up(value: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (value + align - 1) & !(align - 1)
}

fn next_generation(generation: u32) -> u32 {
    let next = generation.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

#[cfg(test)]
mod tests {
    use super::{PlannedCopy, TextureFormat, level_byte_count, mip_count, plan_copies};

    fn bytes(copies: &[PlannedCopy]) -> Vec<usize> {
        copies.iter().map(|copy| copy.bytes).collect()
    }

    #[test]
    fn pot_chain_is_four_levels_for_bc7_and_bc5() {
        assert_eq!(mip_count(8, 8), 4);
        let bc7 = plan_copies(TextureFormat::Bc7Srgb, 8, 8);
        let bc5 = plan_copies(TextureFormat::Bc5Unorm, 8, 8);
        assert_eq!(
            bc7.iter()
                .map(|copy| (copy.width, copy.height))
                .collect::<Vec<_>>(),
            [(8, 8), (4, 4), (2, 2), (1, 1)]
        );
        assert_eq!(bytes(&bc7), vec![64, 16, 16, 16]);
        assert_eq!(bytes(&bc5), bytes(&bc7));
        assert_eq!(
            bc7.iter()
                .map(|copy| copy.buffer_offset)
                .collect::<Vec<_>>(),
            vec![0, 64, 80, 96]
        );
        assert!(bc7.iter().all(|copy| copy.buffer_offset % 16 == 0));
    }

    #[test]
    fn bc4_chain_is_half_the_bc5_payload() {
        let bc4 = plan_copies(TextureFormat::Bc4Unorm, 8, 8);
        assert_eq!(bytes(&bc4), vec![32, 8, 8, 8]);
        assert!(bc4.iter().all(|copy| copy.buffer_offset % 8 == 0));
        assert_eq!(level_byte_count(TextureFormat::Bc4Unorm, 1, 1), 8);
        assert_eq!(level_byte_count(TextureFormat::Bc5Unorm, 1, 1), 16);
    }

    #[test]
    fn odd_extent_keeps_texel_size_and_one_block() {
        assert_eq!(mip_count(5, 3), 3);
        let copies = plan_copies(TextureFormat::Bc7Unorm, 5, 3);
        assert_eq!(
            copies
                .iter()
                .map(|copy| (copy.width, copy.height, copy.bytes))
                .collect::<Vec<_>>(),
            [(5, 3, 32), (2, 1, 16), (1, 1, 16)]
        );
    }
}

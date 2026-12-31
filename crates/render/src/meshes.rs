use std::collections::HashMap;

use ash::vk;
use scene::{AssetId, MeshData};

use crate::Error;
use crate::culling::{self, Bounds};
use crate::gpu::GpuBuffer;
use crate::primitive::DrawMesh;

struct Slab {
    buffer: Option<GpuBuffer>,
    address: u64,
    refs: u32,
}

struct Live {
    vertex_slab: usize,
    index_slab: usize,
    skin_slab: Option<usize>,
    vertex_offset: u64,
    index_offset: u64,
    skin_offset: u64,
    index_count: u32,
    skin_joint_count: u16,
    bounds: Bounds,
    vertex_bytes: Vec<u8>,
    index_bytes: Vec<u8>,
    skin_bytes: Vec<u8>,
    copied: bool,
}

struct Pending {
    vertex_bytes: Vec<u8>,
    index_bytes: Vec<u8>,
    skin_bytes: Vec<u8>,
    index_count: u32,
    skin_joint_count: u16,
    bounds: Bounds,
}

pub(crate) struct Upload {
    pub staging: GpuBuffer,
    pub copies: Vec<(vk::Buffer, vk::BufferCopy)>,
}

pub(crate) struct MeshCache {
    vertices: Vec<Slab>,
    indices: Vec<Slab>,
    skins: Vec<Slab>,
    live: HashMap<AssetId, Live>,
    pending: HashMap<AssetId, Pending>,
    retired: Vec<GpuBuffer>,
    inflight: Option<GpuBuffer>,
}

impl MeshCache {
    pub(crate) fn new() -> Self {
        Self {
            vertices: Vec::new(),
            indices: Vec::new(),
            skins: Vec::new(),
            live: HashMap::new(),
            pending: HashMap::new(),
            retired: Vec::new(),
            inflight: None,
        }
    }

    pub(crate) fn queue(&mut self, id: AssetId, mesh: &MeshData) {
        self.free(id);
        let (skin_bytes, skin_joint_count) = match &mesh.skin {
            Some(skin) => (skin_vertex_bytes(&skin.vertices), skin.joint_count),
            None => (Vec::new(), 0),
        };
        self.pending.insert(
            id,
            Pending {
                vertex_bytes: vertex_bytes(&mesh.vertices),
                index_bytes: index_bytes(&mesh.indices),
                skin_bytes,
                index_count: mesh.indices.len() as u32,
                skin_joint_count,
                bounds: culling::Bounds::from_min_max(mesh.aabb.min, mesh.aabb.max),
            },
        );
    }

    pub(crate) fn free(&mut self, id: AssetId) {
        self.pending.remove(&id);
        let Some(mesh) = self.live.remove(&id) else {
            return;
        };
        release_slab(&mut self.vertices, &mut self.retired, mesh.vertex_slab);
        release_slab(&mut self.indices, &mut self.retired, mesh.index_slab);
        if let Some(skin_slab) = mesh.skin_slab {
            release_slab(&mut self.skins, &mut self.retired, skin_slab);
        }
    }

    pub(crate) fn streaming(&self) -> bool {
        !self.pending.is_empty() || self.live.values().any(|mesh| !mesh.copied)
    }

    pub(crate) fn clear(&mut self) {
        self.pending.clear();
        self.live.clear();
        for slab in self
            .vertices
            .drain(..)
            .chain(self.indices.drain(..))
            .chain(self.skins.drain(..))
        {
            if let Some(buffer) = slab.buffer {
                self.retired.push(buffer);
            }
        }
    }

    /// Drops buffers whose last frame has finished. Call after `wait_frame`.
    pub(crate) fn retire(&mut self) {
        self.retired.clear();
        self.inflight = None;
    }

    pub(crate) fn prepare(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
    ) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let pending = std::mem::take(&mut self.pending);
        let vertex_total: u64 = pending
            .values()
            .map(|mesh| align_up(mesh.vertex_bytes.len() as u64, VERTEX_ALIGN))
            .sum();
        let index_total: u64 = pending
            .values()
            .map(|mesh| align_up(mesh.index_bytes.len() as u64, INDEX_ALIGN))
            .sum();
        let skin_total: u64 = pending
            .values()
            .map(|mesh| align_up(mesh.skin_bytes.len() as u64, SKIN_ALIGN))
            .sum();
        let vertex_slab = match alloc_slab(
            instance,
            physical_device,
            device,
            vertex_total,
            vk::BufferUsageFlags::VERTEX_BUFFER
                | vk::BufferUsageFlags::TRANSFER_DST
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
        ) {
            Ok(slab) => slab,
            Err(err) => {
                self.pending = pending;
                return Err(err);
            }
        };
        let index_slab = match alloc_slab(
            instance,
            physical_device,
            device,
            index_total,
            vk::BufferUsageFlags::INDEX_BUFFER
                | vk::BufferUsageFlags::TRANSFER_DST
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
        ) {
            Ok(slab) => slab,
            Err(err) => {
                if let Some(buffer) = vertex_slab.buffer {
                    self.retired.push(buffer);
                }
                self.pending = pending;
                return Err(err);
            }
        };
        let skin_slab = if skin_total > 0 {
            match alloc_slab(
                instance,
                physical_device,
                device,
                skin_total,
                vk::BufferUsageFlags::VERTEX_BUFFER
                    | vk::BufferUsageFlags::TRANSFER_DST
                    | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            ) {
                Ok(slab) => Some(slab),
                Err(err) => {
                    if let Some(buffer) = index_slab.buffer {
                        self.retired.push(buffer);
                    }
                    if let Some(buffer) = vertex_slab.buffer {
                        self.retired.push(buffer);
                    }
                    self.pending = pending;
                    return Err(err);
                }
            }
        } else {
            None
        };
        let vertex_index = self.vertices.len();
        let index_index = self.indices.len();
        self.vertices.push(Slab {
            buffer: vertex_slab.buffer,
            address: vertex_slab.address,
            refs: 0,
        });
        self.indices.push(Slab {
            buffer: index_slab.buffer,
            address: index_slab.address,
            refs: 0,
        });
        let skin_index = skin_slab.map(|slab| {
            let index = self.skins.len();
            self.skins.push(Slab {
                buffer: slab.buffer,
                address: slab.address,
                refs: 0,
            });
            index
        });
        let mut vertex_offset = 0u64;
        let mut index_offset = 0u64;
        let mut skin_offset = 0u64;
        for (id, mesh) in pending {
            let vertex_bytes = mesh.vertex_bytes.len() as u64;
            let index_bytes = mesh.index_bytes.len() as u64;
            let skin_bytes = mesh.skin_bytes.len() as u64;
            let has_skin = skin_index.is_some() && skin_bytes > 0;
            let mesh_skin_slab = if has_skin { skin_index } else { None };
            let mesh_skin_offset = if has_skin { skin_offset } else { 0 };
            self.live.insert(
                id,
                Live {
                    vertex_slab: vertex_index,
                    index_slab: index_index,
                    skin_slab: mesh_skin_slab,
                    vertex_offset,
                    index_offset,
                    skin_offset: mesh_skin_offset,
                    index_count: mesh.index_count,
                    skin_joint_count: mesh.skin_joint_count,
                    bounds: mesh.bounds,
                    vertex_bytes: mesh.vertex_bytes,
                    index_bytes: mesh.index_bytes,
                    skin_bytes: mesh.skin_bytes,
                    copied: false,
                },
            );
            vertex_offset += align_up(vertex_bytes, VERTEX_ALIGN);
            index_offset += align_up(index_bytes, INDEX_ALIGN);
            if has_skin {
                skin_offset += align_up(skin_bytes, SKIN_ALIGN);
                if let Some(slab) = skin_index {
                    self.skins[slab].refs += 1;
                }
            }
            self.vertices[vertex_index].refs += 1;
            self.indices[index_index].refs += 1;
        }
        Ok(())
    }

    pub(crate) fn upload(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
    ) -> Result<Option<Upload>, Error> {
        for mesh in self.live.values_mut() {
            if !mesh.copied
                && mesh.vertex_bytes.is_empty()
                && mesh.index_bytes.is_empty()
                && mesh.skin_bytes.is_empty()
            {
                mesh.copied = true;
            }
        }
        let mut vertex_span = vec![0u64; self.vertices.len()];
        let mut index_span = vec![0u64; self.indices.len()];
        let mut skin_span = vec![0u64; self.skins.len()];
        for mesh in self.live.values() {
            if mesh.copied {
                continue;
            }
            let vertex_end = mesh.vertex_offset + mesh.vertex_bytes.len() as u64;
            let index_end = mesh.index_offset + mesh.index_bytes.len() as u64;
            vertex_span[mesh.vertex_slab] = vertex_span[mesh.vertex_slab].max(vertex_end);
            index_span[mesh.index_slab] = index_span[mesh.index_slab].max(index_end);
            if let Some(skin_slab) = mesh.skin_slab {
                let skin_end = mesh.skin_offset + mesh.skin_bytes.len() as u64;
                skin_span[skin_slab] = skin_span[skin_slab].max(skin_end);
            }
        }
        let mut bases =
            Vec::with_capacity(self.vertices.len() + self.indices.len() + self.skins.len());
        let mut cursor = 0u64;
        for span in vertex_span
            .iter()
            .chain(index_span.iter())
            .chain(skin_span.iter())
        {
            bases.push(cursor);
            cursor += *span;
        }
        if cursor == 0 {
            return Ok(None);
        }
        let staging = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            cursor,
            vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        let index_base = self.vertices.len();
        let skin_base = index_base + self.indices.len();
        let mut copies = Vec::new();
        for (slab_index, span) in vertex_span.iter().enumerate() {
            if *span == 0 {
                continue;
            }
            let Some(buffer) = self.vertices[slab_index].buffer.as_ref() else {
                continue;
            };
            copies.push((
                buffer.buffer,
                vk::BufferCopy::default()
                    .src_offset(bases[slab_index])
                    .dst_offset(0)
                    .size(*span),
            ));
        }
        for (slab_index, span) in index_span.iter().enumerate() {
            if *span == 0 {
                continue;
            }
            let Some(buffer) = self.indices[slab_index].buffer.as_ref() else {
                continue;
            };
            copies.push((
                buffer.buffer,
                vk::BufferCopy::default()
                    .src_offset(bases[index_base + slab_index])
                    .dst_offset(0)
                    .size(*span),
            ));
        }
        for (slab_index, span) in skin_span.iter().enumerate() {
            if *span == 0 {
                continue;
            }
            let Some(buffer) = self.skins[slab_index].buffer.as_ref() else {
                continue;
            };
            copies.push((
                buffer.buffer,
                vk::BufferCopy::default()
                    .src_offset(bases[skin_base + slab_index])
                    .dst_offset(0)
                    .size(*span),
            ));
        }
        for mesh in self.live.values() {
            if mesh.copied {
                continue;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(
                    mesh.vertex_bytes.as_ptr(),
                    staging
                        .mapped()
                        .add((bases[mesh.vertex_slab] + mesh.vertex_offset) as usize),
                    mesh.vertex_bytes.len(),
                );
                std::ptr::copy_nonoverlapping(
                    mesh.index_bytes.as_ptr(),
                    staging
                        .mapped()
                        .add((bases[index_base + mesh.index_slab] + mesh.index_offset) as usize),
                    mesh.index_bytes.len(),
                );
                if let Some(skin_slab) = mesh.skin_slab {
                    std::ptr::copy_nonoverlapping(
                        mesh.skin_bytes.as_ptr(),
                        staging
                            .mapped()
                            .add((bases[skin_base + skin_slab] + mesh.skin_offset) as usize),
                        mesh.skin_bytes.len(),
                    );
                }
            }
        }
        Ok(Some(Upload { staging, copies }))
    }

    pub(crate) fn finish(&mut self, staging: GpuBuffer) {
        for mesh in self.live.values_mut() {
            if !mesh.copied {
                mesh.copied = true;
                mesh.vertex_bytes.clear();
                mesh.index_bytes.clear();
                mesh.skin_bytes.clear();
            }
        }
        self.inflight = Some(staging);
    }

    pub(crate) fn index_count(&self, id: AssetId) -> Option<u32> {
        // Pending meshes are not GPU-resident yet; reporting them as drawable
        // would let plan_draws select them and panic in draw_mesh.
        self.live.get(&id).map(|mesh| mesh.index_count)
    }

    pub(crate) fn bounds(&self, id: AssetId) -> Option<Bounds> {
        self.live.get(&id).map(|mesh| mesh.bounds)
    }

    pub(crate) fn skin_joint_count(&self, id: AssetId) -> Option<u16> {
        self.live
            .get(&id)
            .and_then(|mesh| mesh.skin_slab.map(|_| mesh.skin_joint_count))
    }

    pub(crate) fn draw_mesh(&self, _device: &ash::Device, id: AssetId) -> Option<DrawMesh> {
        let mesh = self.live.get(&id)?;
        let vertices = &self.vertices[mesh.vertex_slab];
        let indices = &self.indices[mesh.index_slab];
        let (skin, skin_address, skin_offset) = match mesh.skin_slab {
            Some(skin_slab) => {
                let skin = &self.skins[skin_slab];
                (
                    skin.buffer.as_ref()?.buffer,
                    skin.address + mesh.skin_offset,
                    mesh.skin_offset,
                )
            }
            None => (vk::Buffer::null(), 0, 0),
        };
        Some(DrawMesh {
            vertex: vertices.buffer.as_ref()?.buffer,
            index: indices.buffer.as_ref()?.buffer,
            skin,
            vertex_address: vertices.address + mesh.vertex_offset,
            index_address: indices.address + mesh.index_offset,
            skin_address,
            vertex_offset: mesh.vertex_offset,
            index_offset: mesh.index_offset,
            skin_offset,
            skinned: mesh.skin_slab.is_some(),
            host: false,
        })
    }
}

const VERTEX_ALIGN: u64 = 32;
const INDEX_ALIGN: u64 = 4;
const SKIN_ALIGN: u64 = 16;

fn release_slab(slabs: &mut [Slab], retired: &mut Vec<GpuBuffer>, index: usize) {
    let Some(slab) = slabs.get_mut(index) else {
        return;
    };
    slab.refs = slab.refs.saturating_sub(1);
    if slab.refs == 0
        && let Some(buffer) = slab.buffer.take()
    {
        retired.push(buffer);
    }
}

fn align_up(value: u64, align: u64) -> u64 {
    (value + align - 1) & !(align - 1)
}

fn alloc_slab(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: &ash::Device,
    size: u64,
    usage: vk::BufferUsageFlags,
) -> Result<Slab, Error> {
    let size = size.max(4);
    let buffer = GpuBuffer::device_local(
        instance,
        physical_device,
        device,
        size as vk::DeviceSize,
        usage,
    )?;
    let address = buffer.device_address(device);
    Ok(Slab {
        buffer: Some(buffer),
        address,
        refs: 0,
    })
}

pub(crate) fn record(device: &ash::Device, command_buffer: vk::CommandBuffer, upload: &Upload) {
    if upload.copies.is_empty() {
        return;
    }
    let staging_barrier = vk::BufferMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::HOST)
        .src_access_mask(vk::AccessFlags2::HOST_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .buffer(upload.staging.buffer)
        .offset(0)
        .size(vk::WHOLE_SIZE);
    let ready = vk::DependencyInfo::default()
        .buffer_memory_barriers(std::slice::from_ref(&staging_barrier));
    unsafe { device.cmd_pipeline_barrier2(command_buffer, &ready) };
    let mut groups: Vec<(vk::Buffer, Vec<vk::BufferCopy>)> = Vec::new();
    for (buffer, region) in &upload.copies {
        if let Some((_, regions)) = groups.iter_mut().find(|(existing, _)| existing == buffer) {
            regions.push(*region);
        } else {
            groups.push((*buffer, vec![*region]));
        }
    }
    for (buffer, regions) in &groups {
        unsafe {
            device.cmd_copy_buffer(command_buffer, upload.staging.buffer, *buffer, regions);
        }
    }
    let mut unique = Vec::new();
    for (buffer, _) in &upload.copies {
        if !unique.contains(buffer) {
            unique.push(*buffer);
        }
    }
    let barriers: Vec<_> = unique
        .iter()
        .map(|buffer| {
            vk::BufferMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COPY)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(
                    vk::PipelineStageFlags2::VERTEX_ATTRIBUTE_INPUT
                        | vk::PipelineStageFlags2::INDEX_INPUT
                        | vk::PipelineStageFlags2::COMPUTE_SHADER,
                )
                .dst_access_mask(
                    vk::AccessFlags2::VERTEX_ATTRIBUTE_READ
                        | vk::AccessFlags2::INDEX_READ
                        | vk::AccessFlags2::SHADER_READ,
                )
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .buffer(*buffer)
                .offset(0)
                .size(vk::WHOLE_SIZE)
        })
        .collect();
    let published = vk::DependencyInfo::default().buffer_memory_barriers(&barriers);
    unsafe { device.cmd_pipeline_barrier2(command_buffer, &published) };
}

fn vertex_bytes(vertices: &[scene::MeshVertex]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vertices.len() * 32);
    for vertex in vertices {
        for value in vertex.position {
            bytes.extend(value.to_le_bytes());
        }
        for value in vertex.normal {
            bytes.extend(value.to_le_bytes());
        }
        for value in vertex.uv {
            bytes.extend(value.to_le_bytes());
        }
    }
    bytes
}

fn index_bytes(indices: &[u32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(indices.len() * 4);
    for index in indices {
        bytes.extend(index.to_le_bytes());
    }
    bytes
}

fn skin_vertex_bytes(vertices: &[scene::SkinVertex]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vertices.len() * 12);
    for vertex in vertices {
        for joint in vertex.joints {
            bytes.extend(joint.to_le_bytes());
        }
        bytes.extend_from_slice(&vertex.weights);
    }
    bytes
}

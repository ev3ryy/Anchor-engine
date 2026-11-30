use std::collections::HashMap;

use ash::vk;
use scene::{AssetId, MeshData};

use crate::Error;
use crate::culling::{self, Bounds};
use crate::gpu::GpuBuffer;
use crate::primitive::DrawMesh;

struct Live {
    vertices: GpuBuffer,
    indices: GpuBuffer,
    index_count: u32,
    bounds: Bounds,
    vertex_bytes: Vec<u8>,
    index_bytes: Vec<u8>,
    copied: bool,
}

struct Pending {
    vertex_bytes: Vec<u8>,
    index_bytes: Vec<u8>,
    index_count: u32,
    bounds: Bounds,
}

pub(crate) struct Upload {
    pub staging: GpuBuffer,
    pub copies: Vec<(vk::Buffer, vk::BufferCopy)>,
}

pub(crate) struct MeshCache {
    live: HashMap<AssetId, Live>,
    pending: HashMap<AssetId, Pending>,
    retired: Vec<GpuBuffer>,
    inflight: Option<GpuBuffer>,
}

impl MeshCache {
    pub(crate) fn new() -> Self {
        Self {
            live: HashMap::new(),
            pending: HashMap::new(),
            retired: Vec::new(),
            inflight: None,
        }
    }

    pub(crate) fn queue(&mut self, id: AssetId, mesh: &MeshData) {
        self.free(id);
        self.pending.insert(
            id,
            Pending {
                vertex_bytes: vertex_bytes(&mesh.vertices),
                index_bytes: index_bytes(&mesh.indices),
                index_count: mesh.indices.len() as u32,
                bounds: culling::Bounds::from_min_max(mesh.aabb.min, mesh.aabb.max),
            },
        );
    }

    pub(crate) fn free(&mut self, id: AssetId) {
        self.pending.remove(&id);
        if let Some(live) = self.live.remove(&id) {
            if live.copied {
                self.retired.push(live.vertices);
                self.retired.push(live.indices);
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        let ids: Vec<_> = self
            .live
            .keys()
            .copied()
            .chain(self.pending.keys().copied())
            .collect();
        for id in ids {
            self.free(id);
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
        let pending = std::mem::take(&mut self.pending);
        let mut rest = pending.into_iter();
        while let Some((id, pending)) = rest.next() {
            let vertices = match GpuBuffer::device_local(
                instance,
                physical_device,
                device,
                pending.vertex_bytes.len() as vk::DeviceSize,
                vk::BufferUsageFlags::VERTEX_BUFFER
                    | vk::BufferUsageFlags::TRANSFER_DST
                    | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            ) {
                Ok(buffer) => buffer,
                Err(err) => {
                    self.pending.insert(id, pending);
                    self.pending.extend(rest);
                    return Err(err);
                }
            };
            let indices = match GpuBuffer::device_local(
                instance,
                physical_device,
                device,
                pending.index_bytes.len() as vk::DeviceSize,
                vk::BufferUsageFlags::INDEX_BUFFER
                    | vk::BufferUsageFlags::TRANSFER_DST
                    | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            ) {
                Ok(buffer) => buffer,
                Err(err) => {
                    self.pending.insert(id, pending);
                    self.pending.extend(rest);
                    return Err(err);
                }
            };
            self.live.insert(
                id,
                Live {
                    vertices,
                    indices,
                    index_count: pending.index_count,
                    bounds: pending.bounds,
                    vertex_bytes: pending.vertex_bytes,
                    index_bytes: pending.index_bytes,
                    copied: false,
                },
            );
        }
        Ok(())
    }

    pub(crate) fn upload(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
    ) -> Result<Option<Upload>, Error> {
        let needed: usize = self
            .live
            .values()
            .filter(|mesh| !mesh.copied)
            .map(|mesh| mesh.vertex_bytes.len() + mesh.index_bytes.len())
            .sum();
        if needed == 0 {
            return Ok(None);
        }
        let staging = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            needed as vk::DeviceSize,
            vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        let mut copies = Vec::new();
        let mut offset = 0usize;
        for mesh in self.live.values() {
            if mesh.copied {
                continue;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(
                    mesh.vertex_bytes.as_ptr(),
                    staging.mapped().add(offset),
                    mesh.vertex_bytes.len(),
                );
            }
            copies.push((
                mesh.vertices.buffer,
                vk::BufferCopy::default()
                    .src_offset(offset as vk::DeviceSize)
                    .dst_offset(0)
                    .size(mesh.vertex_bytes.len() as vk::DeviceSize),
            ));
            offset += mesh.vertex_bytes.len();
            unsafe {
                std::ptr::copy_nonoverlapping(
                    mesh.index_bytes.as_ptr(),
                    staging.mapped().add(offset),
                    mesh.index_bytes.len(),
                );
            }
            copies.push((
                mesh.indices.buffer,
                vk::BufferCopy::default()
                    .src_offset(offset as vk::DeviceSize)
                    .dst_offset(0)
                    .size(mesh.index_bytes.len() as vk::DeviceSize),
            ));
            offset += mesh.index_bytes.len();
        }
        Ok(Some(Upload { staging, copies }))
    }

    pub(crate) fn finish(&mut self, staging: GpuBuffer) {
        for mesh in self.live.values_mut() {
            if !mesh.copied {
                mesh.copied = true;
                mesh.vertex_bytes.clear();
                mesh.index_bytes.clear();
            }
        }
        self.inflight = Some(staging);
    }

    pub(crate) fn index_count(&self, id: AssetId) -> Option<u32> {
        self.live
            .get(&id)
            .map(|mesh| mesh.index_count)
            .or_else(|| self.pending.get(&id).map(|mesh| mesh.index_count))
    }

    pub(crate) fn bounds(&self, id: AssetId) -> Option<Bounds> {
        self.live
            .get(&id)
            .map(|mesh| mesh.bounds)
            .or_else(|| self.pending.get(&id).map(|mesh| mesh.bounds))
    }

    pub(crate) fn draw_mesh(&self, device: &ash::Device, id: AssetId) -> Option<DrawMesh> {
        let mesh = self.live.get(&id)?;
        Some(DrawMesh {
            vertex: mesh.vertices.buffer,
            index: mesh.indices.buffer,
            vertex_address: mesh.vertices.device_address(device),
            index_address: mesh.indices.device_address(device),
            host: false,
        })
    }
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
    for (destination, region) in &upload.copies {
        unsafe {
            device.cmd_copy_buffer(
                command_buffer,
                upload.staging.buffer,
                *destination,
                std::slice::from_ref(region),
            );
        }
    }
    let barriers: Vec<_> = upload
        .copies
        .iter()
        .map(|(buffer, _)| {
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

//! Vulkan UI overlay driven by `AnchorRenderUiPacket`.

use std::mem::size_of;
use std::sync::Arc;

use ash::vk;
use egui::epaint::{ImageData, ImageDelta, Primitive, Vertex};
use egui::{ClippedPrimitive, Color32, Pos2, Rect, TextureId, TextureOptions, Vec2};
use egui_ash_renderer::allocator::DefaultAllocator;
use egui_ash_renderer::vulkan::{
    create_vulkan_descriptor_set, create_vulkan_descriptor_set_layout,
};
use egui_ash_renderer::{DynamicRendering, Options, RenderMode, Renderer};

use crate::abi::{
    AnchorRenderUiClipRect, AnchorRenderUiImageDelta, AnchorRenderUiPacket, AnchorRenderUiVertex,
};
use crate::{Context, Error, Overlay};

pub const VIEWPORT_TEXTURE_ID: u32 = 0x8000_0000;

type GpuRenderer = Renderer<DefaultAllocator>;

struct ViewportTexture {
    sampler: vk::Sampler,
    pool: vk::DescriptorPool,
    layout: vk::DescriptorSetLayout,
    set: vk::DescriptorSet,
    view: vk::ImageView,
    texture_id: TextureId,
}

pub struct UiOverlay {
    renderer: Option<GpuRenderer>,
    device: ash::Device,
    pool: vk::CommandPool,
    viewport: Option<ViewportTexture>,
    primitives: Vec<ClippedPrimitive>,
    mesh_pool: Vec<egui::Mesh>,
    pending_set: Vec<(TextureId, ImageDelta)>,
    pending_work: Vec<(TextureId, ImageDelta)>,
    pending_free: Vec<TextureId>,
    free_ready: Vec<TextureId>,
    pixels_per_point: f32,
}

impl UiOverlay {
    pub fn new(context: &Context, dpi: u32) -> Result<Self, Error> {
        let device = context.device().clone();
        let pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
                    .queue_family_index(context.graphics_queue_family()),
                None,
            )
        }?;
        let format = context.color_format();
        let renderer = match GpuRenderer::with_default_allocator(
            context.instance(),
            context.physical_device(),
            device.clone(),
            RenderMode::DynamicRendering(DynamicRendering {
                color_attachment_format: format,
                depth_attachment_format: None,
                stencil_attachment_format: None,
            }),
            Options {
                in_flight_frames: 1,
                srgb_framebuffer: is_srgb(format),
                ..Default::default()
            },
        ) {
            Ok(renderer) => Some(renderer),
            Err(err) => {
                eprintln!("render: UI renderer init failed: {err}");
                unsafe { device.destroy_command_pool(pool, None) };
                return Err(Error::Overlay(err.to_string()));
            }
        };
        Ok(Self {
            renderer,
            device,
            pool,
            viewport: None,
            primitives: Vec::new(),
            mesh_pool: Vec::new(),
            pending_set: Vec::new(),
            pending_work: Vec::new(),
            pending_free: Vec::new(),
            free_ready: Vec::new(),
            pixels_per_point: (dpi.max(48) as f32 / 96.0).clamp(0.5, 4.0),
        })
    }

    fn release_primitives(&mut self) {
        for primitive in self.primitives.drain(..) {
            if let Primitive::Mesh(mesh) = primitive.primitive {
                self.mesh_pool.push(mesh);
            }
        }
    }

    pub fn clear_packet(&mut self) {
        self.release_primitives();
        self.pending_set.clear();
        self.pending_free.clear();
    }

    pub(crate) fn ensure_viewport(&mut self, view: vk::ImageView) -> Result<TextureId, Error> {
        let Some(renderer) = self.renderer.as_mut() else {
            return Err(Error::Overlay("UI renderer is unavailable".to_string()));
        };
        if let Some(viewport) = self.viewport.as_mut() {
            if viewport.view != view {
                viewport.view = view;
                let image_info = [vk::DescriptorImageInfo {
                    sampler: viewport.sampler,
                    image_view: view,
                    image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                }];
                let writes = [vk::WriteDescriptorSet::default()
                    .dst_set(viewport.set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .image_info(&image_info)];
                unsafe { self.device.update_descriptor_sets(&writes, &[]) };
            }
            return Ok(viewport.texture_id);
        }
        let sampler = unsafe {
            self.device
                .create_sampler(&sampler_info(), None)
                .map_err(Error::Vulkan)?
        };
        let layout = match create_vulkan_descriptor_set_layout(&self.device) {
            Ok(layout) => layout,
            Err(err) => {
                unsafe { self.device.destroy_sampler(sampler, None) };
                return Err(Error::Overlay(err.to_string()));
            }
        };
        let sizes = [vk::DescriptorPoolSize {
            ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
            descriptor_count: 1,
        }];
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .pool_sizes(&sizes)
            .max_sets(1);
        let pool = match unsafe { self.device.create_descriptor_pool(&pool_info, None) } {
            Ok(pool) => pool,
            Err(err) => {
                unsafe {
                    self.device.destroy_descriptor_set_layout(layout, None);
                    self.device.destroy_sampler(sampler, None);
                }
                return Err(Error::Vulkan(err));
            }
        };
        let set = match create_vulkan_descriptor_set(&self.device, layout, pool, view, sampler) {
            Ok(set) => set,
            Err(err) => {
                unsafe {
                    self.device.destroy_descriptor_pool(pool, None);
                    self.device.destroy_descriptor_set_layout(layout, None);
                    self.device.destroy_sampler(sampler, None);
                }
                return Err(Error::Overlay(err.to_string()));
            }
        };
        let texture_id = renderer.add_user_texture(set);
        self.viewport = Some(ViewportTexture {
            sampler,
            pool,
            layout,
            set,
            view,
            texture_id,
        });
        Ok(texture_id)
    }

    pub fn submit_packet(&mut self, packet: &AnchorRenderUiPacket) -> Result<(), Error> {
        self.release_primitives();
        self.pending_set.clear();
        self.pending_free.clear();
        let Some(renderer) = self.renderer.as_mut() else {
            return Ok(());
        };
        let _ = renderer;
        let viewport_texture = self
            .viewport
            .as_ref()
            .map(|viewport| viewport.texture_id)
            .unwrap_or(TextureId::User(0));
        if packet.struct_size < size_of::<AnchorRenderUiPacket>() as u32 {
            return Err(Error::Overlay("UI packet is truncated".to_string()));
        }
        if (packet.vertex_count != 0 && packet.vertices.is_null())
            || (packet.index_count != 0 && packet.indices.is_null())
            || (packet.rect_count != 0 && packet.rects.is_null())
            || (packet.image_delta_count != 0 && packet.image_deltas.is_null())
            || (packet.free_texture_count != 0 && packet.free_textures.is_null())
        {
            return Err(Error::Overlay("UI packet has a null buffer".to_string()));
        }
        let vertices = if packet.vertex_count == 0 {
            &[][..]
        } else {
            // SAFETY: caller borrows vertex_count elements for the draw call.
            unsafe { std::slice::from_raw_parts(packet.vertices, packet.vertex_count as usize) }
        };
        let indices = if packet.index_count == 0 {
            &[][..]
        } else {
            // SAFETY: caller borrows index_count elements for the draw call.
            unsafe { std::slice::from_raw_parts(packet.indices, packet.index_count as usize) }
        };
        let rects = if packet.rect_count == 0 {
            &[][..]
        } else {
            // SAFETY: caller borrows rect_count elements for the draw call.
            unsafe { std::slice::from_raw_parts(packet.rects, packet.rect_count as usize) }
        };
        let mut index_cursor = 0usize;
        let mut primitive_count = 0usize;
        for (rect_index, rect) in rects.iter().enumerate() {
            let count = if rect.reserved != 0 {
                rect.reserved as usize
            } else if rect_index + 1 == rects.len() {
                indices.len().saturating_sub(index_cursor)
            } else {
                0
            };
            if count == 0 || index_cursor + count > indices.len() {
                continue;
            }
            let slice = &indices[index_cursor..index_cursor + count];
            index_cursor += count;
            let Some(&min_index) = slice.iter().min() else {
                continue;
            };
            let Some(&max_index) = slice.iter().max() else {
                continue;
            };
            let (min_index, max_index) = (min_index as usize, max_index as usize);
            if max_index >= vertices.len() || min_index > max_index {
                continue;
            }
            let clip_rect = Rect::from_min_max(
                Pos2::new(rect.min[0], rect.min[1]),
                Pos2::new(rect.max[0], rect.max[1]),
            );
            let texture_id = logical_texture(rect.texture_id, viewport_texture);
            let fill = |mesh: &mut egui::Mesh| {
                mesh.vertices.clear();
                mesh.indices.clear();
                mesh.texture_id = texture_id;
                for vertex in &vertices[min_index..=max_index] {
                    mesh.vertices.push(Vertex {
                        pos: Pos2::new(vertex.position[0], vertex.position[1]),
                        uv: Pos2::new(vertex.uv[0], vertex.uv[1]),
                        color: Color32::from_rgba_premultiplied(
                            channel(vertex.color[0]),
                            channel(vertex.color[1]),
                            channel(vertex.color[2]),
                            channel(vertex.color[3]),
                        ),
                    });
                }
                for index in slice {
                    mesh.indices.push(*index - min_index as u32);
                }
            };
            if let Some(existing) = self.primitives.get_mut(primitive_count) {
                existing.clip_rect = clip_rect;
                if let Primitive::Mesh(mesh) = &mut existing.primitive {
                    fill(mesh);
                } else {
                    let mut mesh = egui::Mesh {
                        indices: Vec::new(),
                        vertices: Vec::new(),
                        texture_id,
                    };
                    fill(&mut mesh);
                    existing.primitive = Primitive::Mesh(mesh);
                }
                primitive_count += 1;
                continue;
            }
            let mut mesh = self.mesh_pool.pop().unwrap_or_else(|| egui::Mesh {
                indices: Vec::new(),
                vertices: Vec::new(),
                texture_id,
            });
            fill(&mut mesh);
            self.primitives.push(ClippedPrimitive {
                clip_rect,
                primitive: Primitive::Mesh(mesh),
            });
            primitive_count += 1;
        }
        if primitive_count < self.primitives.len() {
            for extra in self.primitives.drain(primitive_count..) {
                if let Primitive::Mesh(mesh) = extra.primitive {
                    self.mesh_pool.push(mesh);
                }
            }
        }
        if packet.image_delta_count != 0 {
            let deltas = unsafe {
                std::slice::from_raw_parts(packet.image_deltas, packet.image_delta_count as usize)
            };
            for delta in deltas {
                if delta.struct_size < size_of::<AnchorRenderUiImageDelta>() as u32 {
                    continue;
                }
                if delta.bytes_per_pixel != 4 || delta.region_width == 0 || delta.region_height == 0 {
                    continue;
                }
                let expected = (delta.region_width as usize) * (delta.region_height as usize) * 4;
                if delta.len < expected as u64
                    || delta.pixels.is_null()
                    || delta.row_stride < delta.region_width * 4
                {
                    continue;
                }
                let bytes = unsafe {
                    std::slice::from_raw_parts(delta.pixels, delta.len as usize)
                };
                let mut pixels = Vec::with_capacity((delta.region_width * delta.region_height) as usize);
                for row in 0..delta.region_height as usize {
                    let start = row * delta.row_stride as usize;
                    let end = start + delta.region_width as usize * 4;
                    let Some(row_bytes) = bytes.get(start..end) else {
                        break;
                    };
                    for pixel in row_bytes.chunks_exact(4) {
                        pixels.push(Color32::from_rgba_premultiplied(
                            pixel[0], pixel[1], pixel[2], pixel[3],
                        ));
                    }
                }
                if pixels.len() != (delta.region_width * delta.region_height) as usize {
                    continue;
                }
                let whole = delta.offset_x == 0
                    && delta.offset_y == 0
                    && delta.width == delta.region_width
                    && delta.height == delta.region_height;
                let image = egui::ColorImage {
                    size: [delta.region_width as usize, delta.region_height as usize],
                    source_size: Vec2::new(delta.region_width as f32, delta.region_height as f32),
                    pixels,
                };
                let image_delta = ImageDelta {
                    image: ImageData::Color(Arc::new(image)),
                    options: TextureOptions::LINEAR,
                    pos: if whole {
                        None
                    } else {
                        Some([delta.offset_x as usize, delta.offset_y as usize])
                    },
                };
                self.pending_set
                    .push((TextureId::Managed(u64::from(delta.texture_id)), image_delta));
            }
        }
        if packet.free_texture_count != 0 {
            let free = unsafe {
                std::slice::from_raw_parts(packet.free_textures, packet.free_texture_count as usize)
            };
            for id in free {
                self.pending_free.push(TextureId::Managed(u64::from(*id)));
            }
        }
        Ok(())
    }

    pub(crate) fn prepare(&mut self, queue: vk::Queue) -> Result<(), Error> {
        if let Some(renderer) = self.renderer.as_mut() {
            while let Some(id) = self.free_ready.first().copied() {
                renderer.free_texture(id).map_err(overlay_error)?;
                self.free_ready.remove(0);
            }
            self.pending_work.clear();
            std::mem::swap(&mut self.pending_set, &mut self.pending_work);
            let mut processed = 0usize;
            let mut failure = None;
            while processed < self.pending_work.len() {
                let (id, delta) = &self.pending_work[processed];
                match renderer.set_texture(queue, self.pool, *id, delta) {
                    Ok(()) => processed += 1,
                    Err(err) => {
                        failure = Some(err);
                        break;
                    }
                }
            }
            if let Some(err) = failure {
                self.pending_set.extend(self.pending_work.drain(processed..));
                return Err(overlay_error(err));
            }
            self.pending_work.clear();
            self.free_ready.append(&mut self.pending_free);
        }
        Ok(())
    }

    pub(crate) fn paint(&mut self, overlay: Overlay<'_>) -> Result<(), Error> {
        if let Some(view) = overlay.scene_view {
            let _ = self.ensure_viewport(view)?;
        }
        // The viewport texture id must be stable for the primitives built before paint. The first
        // frame creates it with the scene view, so rebuild the mapping in that case.
        if let Some(viewport) = self.viewport.as_ref()
            && self
                .primitives
                .iter()
                .any(|primitive| match &primitive.primitive {
                    Primitive::Mesh(mesh) => mesh.texture_id == TextureId::User(0),
                    _ => false,
                })
            && viewport.texture_id != TextureId::User(0)
        {
            for primitive in &mut self.primitives {
                if let Primitive::Mesh(mesh) = &mut primitive.primitive
                    && mesh.texture_id == TextureId::User(0)
                {
                    mesh.texture_id = viewport.texture_id;
                }
            }
        }
        let color = vk::RenderingAttachmentInfo::default()
            .image_view(overlay.color_view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(overlay.load_op)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: [0.10, 0.10, 0.10, 1.0],
                },
            });
        let rendering = vk::RenderingInfo::default()
            .render_area(vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: overlay.extent,
            })
            .layer_count(1)
            .color_attachments(std::slice::from_ref(&color));
        unsafe {
            overlay
                .device
                .cmd_begin_rendering(overlay.command_buffer, &rendering);
        }
        let drawn = if let Some(renderer) = self.renderer.as_mut() {
            renderer
                .cmd_draw(
                    overlay.command_buffer,
                    overlay.extent,
                    self.pixels_per_point,
                    &self.primitives,
                )
                .map_err(overlay_error)
        } else {
            Ok(())
        };
        unsafe {
            overlay.device.cmd_end_rendering(overlay.command_buffer);
        }
        drawn
    }
}

impl Drop for UiOverlay {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            if let Some(viewport) = self.viewport.take() {
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.remove_user_texture(viewport.texture_id);
                }
                self.device.destroy_descriptor_pool(viewport.pool, None);
                self.device
                    .destroy_descriptor_set_layout(viewport.layout, None);
                self.device.destroy_sampler(viewport.sampler, None);
            }
            if self.pool != vk::CommandPool::null() {
                self.device.destroy_command_pool(self.pool, None);
                self.pool = vk::CommandPool::null();
            }
        }
    }
}

fn overlay_error(err: impl std::fmt::Display) -> Error {
    Error::Overlay(err.to_string())
}

pub(crate) fn overlay_clear(overlay: Overlay<'_>) -> Result<(), Error> {
    let color = vk::RenderingAttachmentInfo::default()
        .image_view(overlay.color_view)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(overlay.load_op)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
            color: vk::ClearColorValue {
                float32: [0.10, 0.10, 0.10, 1.0],
            },
        });
    let rendering = vk::RenderingInfo::default()
        .render_area(vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: overlay.extent,
        })
        .layer_count(1)
        .color_attachments(std::slice::from_ref(&color));
    unsafe {
        overlay
            .device
            .cmd_begin_rendering(overlay.command_buffer, &rendering);
        overlay.device.cmd_end_rendering(overlay.command_buffer);
    }
    Ok(())
}

fn channel(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn logical_texture(id: u32, viewport: TextureId) -> TextureId {
    if id == VIEWPORT_TEXTURE_ID {
        viewport
    } else if id & 0x8000_0000 != 0 {
        // Only the reserved viewport id is defined; other high-bit ids fall back to the WHITE
        // texture managed by egui.
        TextureId::Managed(0)
    } else {
        TextureId::Managed(u64::from(id))
    }
}

fn is_srgb(format: vk::Format) -> bool {
    matches!(
        format,
        vk::Format::R8G8B8A8_SRGB
            | vk::Format::B8G8R8A8_SRGB
            | vk::Format::A8B8G8R8_SRGB_PACK32
            | vk::Format::R8G8B8_SRGB
            | vk::Format::B8G8R8_SRGB
    )
}

fn sampler_info() -> vk::SamplerCreateInfo<'static> {
    vk::SamplerCreateInfo::default()
        .mag_filter(vk::Filter::LINEAR)
        .min_filter(vk::Filter::LINEAR)
        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
        .max_lod(0.0)
}

const _: () = {
    assert!(size_of::<AnchorRenderUiVertex>() == 32);
    assert!(size_of::<AnchorRenderUiClipRect>() == 24);
    assert!(size_of::<AnchorRenderUiImageDelta>() == 56);
    assert!(size_of::<AnchorRenderUiPacket>() == 104);
};

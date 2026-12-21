//! Serializes egui's tessellated output and texture deltas into `AnchorRenderUiPacket`.

use std::mem::size_of;
use std::ptr;

use egui::epaint::Primitive;
use egui::{ClippedPrimitive, TexturesDelta, TextureId};
use render::abi::{
    AnchorRenderUiClipRect, AnchorRenderUiImageDelta, AnchorRenderUiPacket, AnchorRenderUiVertex,
};

/// Logical texture id reserved for the scene viewport image.
pub const VIEWPORT_TEXTURE_ID: u32 = 0x8000_0000;

fn logical_texture(id: TextureId) -> u32 {
    match id {
        TextureId::Managed(index) => u32::try_from(index).unwrap_or(u32::MAX),
        TextureId::User(index) => VIEWPORT_TEXTURE_ID | (index as u32 & 0x7fff_ffff),
    }
}

pub struct UiPacketData {
    vertices: Vec<AnchorRenderUiVertex>,
    indices: Vec<u32>,
    rects: Vec<AnchorRenderUiClipRect>,
    texture_ids: Vec<u32>,
    image_deltas: Vec<AnchorRenderUiImageDelta>,
    delta_pixels: Vec<Box<[u8]>>,
    free_textures: Vec<u32>,
    pub packet: AnchorRenderUiPacket,
}

impl Default for UiPacketData {
    fn default() -> Self {
        Self::new()
    }
}

impl UiPacketData {
    pub fn new() -> Self {
        Self {
            vertices: Vec::new(),
            indices: Vec::new(),
            rects: Vec::new(),
            texture_ids: Vec::new(),
            image_deltas: Vec::new(),
            delta_pixels: Vec::new(),
            free_textures: Vec::new(),
            packet: AnchorRenderUiPacket::default(),
        }
    }

    pub fn build(&mut self, primitives: &[ClippedPrimitive], delta: &TexturesDelta) {
        self.vertices.clear();
        self.indices.clear();
        self.rects.clear();
        self.texture_ids.clear();
        self.image_deltas.clear();
        self.delta_pixels.clear();
        self.free_textures.clear();

        for clipped in primitives {
            let Primitive::Mesh(mesh) = &clipped.primitive else {
                continue;
            };
            if mesh.indices.is_empty() || mesh.vertices.is_empty() {
                continue;
            }
            let base = self.vertices.len() as u32;
            self.vertices.reserve(mesh.vertices.len());
            for vertex in &mesh.vertices {
                let color = vertex.color.to_array();
                self.vertices.push(AnchorRenderUiVertex {
                    position: [vertex.pos.x, vertex.pos.y],
                    uv: [vertex.uv.x, vertex.uv.y],
                    color: [
                        f32::from(color[0]) / 255.0,
                        f32::from(color[1]) / 255.0,
                        f32::from(color[2]) / 255.0,
                        f32::from(color[3]) / 255.0,
                    ],
                });
            }
            self.indices.reserve(mesh.indices.len());
            for index in &mesh.indices {
                self.indices.push(base.saturating_add(*index));
            }
            let texture_id = logical_texture(mesh.texture_id);
            if !self.texture_ids.contains(&texture_id) {
                self.texture_ids.push(texture_id);
            }
            self.rects.push(AnchorRenderUiClipRect {
                min: [clipped.clip_rect.min.x, clipped.clip_rect.min.y],
                max: [clipped.clip_rect.max.x, clipped.clip_rect.max.y],
                texture_id,
                reserved: mesh.indices.len() as u32,
            });
        }

        let mut sets: Vec<_> = delta.set.iter().collect();
        sets.sort_by_key(|(id, _)| **id);
        for (id, deltas) in sets {
            let TextureId::Managed(index) = id else {
                continue;
            };
            let Ok(texture_id) = u32::try_from(*index) else {
                continue;
            };
            for image_delta in deltas {
                let egui::epaint::ImageData::Color(image) = &image_delta.image;
                let width = image.size[0] as u32;
                let height = image.size[1] as u32;
                let mut bytes = Vec::with_capacity(image.pixels.len() * 4);
                for pixel in &image.pixels {
                    bytes.extend_from_slice(&pixel.to_array());
                }
                self.delta_pixels.push(bytes.into_boxed_slice());
                let (offset_x, offset_y) = image_delta
                    .pos
                    .map(|[x, y]| (x as u32, y as u32))
                    .unwrap_or((0, 0));
                self.image_deltas.push(AnchorRenderUiImageDelta {
                    struct_size: size_of::<AnchorRenderUiImageDelta>() as u32,
                    texture_id,
                    width,
                    height,
                    offset_x,
                    offset_y,
                    region_width: width,
                    region_height: height,
                    pixels: ptr::null(),
                    len: 0,
                    bytes_per_pixel: 4,
                    row_stride: width * 4,
                });
            }
        }
        for (index, pixels) in self.delta_pixels.iter().enumerate() {
            if let Some(delta) = self.image_deltas.get_mut(index) {
                delta.pixels = pixels.as_ptr();
                delta.len = pixels.len() as u64;
            }
        }
        for id in &delta.free {
            let TextureId::Managed(index) = id else {
                continue;
            };
            if let Ok(id) = u32::try_from(*index) {
                self.free_textures.push(id);
            }
        }
        self.free_textures.sort_unstable();
        self.free_textures.dedup();
        self.packet = self.packet();
    }

    fn packet(&self) -> AnchorRenderUiPacket {
        AnchorRenderUiPacket {
            struct_size: size_of::<AnchorRenderUiPacket>() as u32,
            reserved: 0,
            vertices: if self.vertices.is_empty() {
                ptr::null()
            } else {
                self.vertices.as_ptr()
            },
            vertex_count: self.vertices.len() as u32,
            reserved0: 0,
            indices: if self.indices.is_empty() {
                ptr::null()
            } else {
                self.indices.as_ptr()
            },
            index_count: self.indices.len() as u32,
            reserved1: 0,
            rects: if self.rects.is_empty() {
                ptr::null()
            } else {
                self.rects.as_ptr()
            },
            rect_count: self.rects.len() as u32,
            reserved2: 0,
            texture_ids: if self.texture_ids.is_empty() {
                ptr::null()
            } else {
                self.texture_ids.as_ptr()
            },
            texture_id_count: self.texture_ids.len() as u32,
            reserved3: 0,
            image_deltas: if self.image_deltas.is_empty() {
                ptr::null()
            } else {
                self.image_deltas.as_ptr()
            },
            image_delta_count: self.image_deltas.len() as u32,
            reserved4: 0,
            free_textures: if self.free_textures.is_empty() {
                ptr::null()
            } else {
                self.free_textures.as_ptr()
            },
            free_texture_count: self.free_textures.len() as u32,
            reserved5: 0,
        }
    }
}

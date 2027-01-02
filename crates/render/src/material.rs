use crate::Error;
use crate::texture::{SamplerId, TextureId};

pub const MATERIAL_CAPACITY: u32 = 16384;
pub const PARAM_STRIDE: usize = 256;
pub const HEADER_STRIDE: usize = 80;
pub const TYPE_UNLIT: u32 = 1;
pub const TYPE_PBR: u32 = 2;
pub const LIGHT_CAPACITY: u32 = 128;
pub const LIGHT_STRIDE: usize = 64;
pub const LIGHT_DIRECTIONAL: u32 = 0;
pub const LIGHT_POINT: u32 = 1;
pub const LIGHT_SPOT: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct MaterialRef {
    type_id: u32,
    flags: u32,
    param_offset: u32,
    param_size: u32,
    textures: [u32; 8],
    samplers: [u32; 8],
}

const _: () = assert!(std::mem::size_of::<MaterialRef>() == HEADER_STRIDE);
const _: () = assert!(std::mem::size_of::<FramePush>() == 96);
const _: () = assert!(std::mem::size_of::<GpuLight>() == LIGHT_STRIDE);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FramePush {
    pub view_proj: [f32; 16],
    pub material_index: u32,
    pub instance_base: u32,
    pub light_count: u32,
    pub pad2: u32,
    pub view_position: [f32; 4],
}

const _: () = assert!(std::mem::offset_of!(FramePush, material_index) == 64);
const _: () = assert!(std::mem::offset_of!(FramePush, instance_base) == 68);
const _: () = assert!(std::mem::offset_of!(FramePush, light_count) == 72);
const _: () = assert!(std::mem::offset_of!(FramePush, view_position) == 80);

/// Matches the scalar-layout `Light` block in `bindless.slang` (64 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GpuLight {
    pub position: [f32; 3],
    pub light_type: u32,
    pub color: [f32; 3],
    pub intensity: f32,
    pub direction: [f32; 3],
    pub range: f32,
    pub inner_cone_cos: f32,
    pub outer_cone_cos: f32,
    pub shadow_index: i32,
    pub shadow_bias: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaterialId {
    pub index: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug)]
pub enum MaterialDesc {
    Unlit {
        color: [f32; 4],
        albedo: TextureId,
        sampler: SamplerId,
    },
    Pbr {
        color: [f32; 4],
        metallic: f32,
        roughness: f32,
        alpha_cutoff: f32,
        albedo: TextureId,
        normal: TextureId,
        orm: TextureId,
        sampler: SamplerId,
    },
}

struct Slot {
    generation: u32,
    live: bool,
    dirty: bool,
    header: MaterialRef,
    params: [u8; PARAM_STRIDE],
}

pub struct MaterialStore {
    slots: Vec<Slot>,
    free: Vec<u32>,
}

impl MaterialStore {
    pub fn new(capacity: u32) -> Self {
        let slots = (0..capacity)
            .map(|_| Slot {
                generation: 0,
                live: false,
                dirty: false,
                header: MaterialRef {
                    type_id: 0,
                    flags: 0,
                    param_offset: 0,
                    param_size: 0,
                    textures: [0; 8],
                    samplers: [0; 8],
                },
                params: [0; PARAM_STRIDE],
            })
            .collect();
        let free = (0..capacity).rev().collect();
        Self { slots, free }
    }

    pub fn create(
        &mut self,
        albedo: u32,
        sampler: SamplerId,
        color: [f32; 4],
    ) -> Result<MaterialId, Error> {
        let index = self.free.pop().ok_or(Error::OutOfMaterials)?;
        let slot = &mut self.slots[index as usize];
        slot.generation = next_generation(slot.generation);
        slot.live = true;
        write_unlit(slot, index, albedo, sampler, color);
        Ok(MaterialId {
            index,
            generation: slot.generation,
        })
    }

    pub fn update(
        &mut self,
        id: MaterialId,
        albedo: u32,
        sampler: SamplerId,
        color: [f32; 4],
    ) -> Result<(), Error> {
        let slot = self.slot_mut(id)?;
        write_unlit(slot, id.index, albedo, sampler, color);
        Ok(())
    }

    pub fn create_pbr(
        &mut self,
        albedo: u32,
        normal: u32,
        orm: u32,
        sampler: SamplerId,
        color: [f32; 4],
        metallic: f32,
        roughness: f32,
        alpha_cutoff: f32,
    ) -> Result<MaterialId, Error> {
        let index = self.free.pop().ok_or(Error::OutOfMaterials)?;
        let slot = &mut self.slots[index as usize];
        slot.generation = next_generation(slot.generation);
        slot.live = true;
        write_pbr(
            slot,
            index,
            albedo,
            normal,
            orm,
            sampler,
            color,
            metallic,
            roughness,
            alpha_cutoff,
        );
        Ok(MaterialId {
            index,
            generation: slot.generation,
        })
    }

    pub fn update_pbr(
        &mut self,
        id: MaterialId,
        albedo: u32,
        normal: u32,
        orm: u32,
        sampler: SamplerId,
        color: [f32; 4],
        metallic: f32,
        roughness: f32,
        alpha_cutoff: f32,
    ) -> Result<(), Error> {
        let index = id.index;
        let slot = self.slot_mut(id)?;
        write_pbr(
            slot,
            index,
            albedo,
            normal,
            orm,
            sampler,
            color,
            metallic,
            roughness,
            alpha_cutoff,
        );
        Ok(())
    }

    pub fn free(&mut self, id: MaterialId) -> Result<(), Error> {
        {
            let slot = self.slot_mut(id)?;
            slot.live = false;
            slot.generation = next_generation(slot.generation);
            slot.header = MaterialRef {
                type_id: 0,
                flags: 0,
                param_offset: id.index * PARAM_STRIDE as u32,
                param_size: 0,
                textures: [0; 8],
                samplers: [0; 8],
            };
            slot.params = [0; PARAM_STRIDE];
            slot.dirty = true;
        }
        self.free.push(id.index);
        Ok(())
    }

    /// Texture slots used by a live material: `(albedo, normal, orm, type_id)`.
    pub fn textures(&self, index: u32) -> Option<([u32; 3], u32)> {
        let slot = self.slots.get(index as usize)?;
        if !slot.live {
            return None;
        }
        Some((
            [
                slot.header.textures[0],
                slot.header.textures[1],
                slot.header.textures[2],
            ],
            slot.header.type_id,
        ))
    }

    pub fn is_cutout(&self, index: u32) -> bool {
        let Some(slot) = self.slots.get(index as usize) else {
            return false;
        };
        if !slot.live || slot.header.type_id != TYPE_PBR {
            return false;
        }
        let bytes: [u8; 4] = slot.params[24..28].try_into().unwrap_or([0; 4]);
        f32::from_le_bytes(bytes) > 0.0
    }

    pub fn index(&self, id: MaterialId) -> Result<u32, Error> {
        let slot = self
            .slots
            .get(id.index as usize)
            .ok_or(Error::StaleMaterial)?;
        if !slot.live || slot.generation != id.generation {
            return Err(Error::StaleMaterial);
        }
        Ok(id.index)
    }

    pub fn flush(&mut self, headers: *mut u8, params: *mut u8) {
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if !slot.dirty {
                continue;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(
                    (&slot.header as *const MaterialRef).cast::<u8>(),
                    headers.add(index * HEADER_STRIDE),
                    HEADER_STRIDE,
                );
                std::ptr::copy_nonoverlapping(
                    slot.params.as_ptr(),
                    params.add(index * PARAM_STRIDE),
                    PARAM_STRIDE,
                );
            }
            slot.dirty = false;
        }
    }

    fn slot_mut(&mut self, id: MaterialId) -> Result<&mut Slot, Error> {
        let slot = self
            .slots
            .get_mut(id.index as usize)
            .ok_or(Error::StaleMaterial)?;
        if !slot.live || slot.generation != id.generation {
            return Err(Error::StaleMaterial);
        }
        Ok(slot)
    }
}

fn write_unlit(slot: &mut Slot, index: u32, albedo: u32, sampler: SamplerId, color: [f32; 4]) {
    let mut textures = [0; 8];
    let mut samplers = [0; 8];
    textures[0] = albedo;
    samplers[0] = sampler as u32;
    slot.header = MaterialRef {
        type_id: TYPE_UNLIT,
        flags: 0,
        param_offset: index * PARAM_STRIDE as u32,
        param_size: 16,
        textures,
        samplers,
    };
    slot.params = [0; PARAM_STRIDE];
    write_color(&mut slot.params, color);
    slot.dirty = true;
}

fn write_pbr(
    slot: &mut Slot,
    index: u32,
    albedo: u32,
    normal: u32,
    orm: u32,
    sampler: SamplerId,
    color: [f32; 4],
    metallic: f32,
    roughness: f32,
    alpha_cutoff: f32,
) {
    let mut textures = [0; 8];
    let mut samplers = [0; 8];
    textures[0] = albedo;
    textures[1] = normal;
    textures[2] = orm;
    samplers[0] = sampler as u32;
    slot.header = MaterialRef {
        type_id: TYPE_PBR,
        flags: 0,
        param_offset: index * PARAM_STRIDE as u32,
        param_size: 32,
        textures,
        samplers,
    };
    slot.params = [0; PARAM_STRIDE];
    write_color(&mut slot.params, color);
    write_f32(&mut slot.params, 16, metallic);
    write_f32(&mut slot.params, 20, roughness);
    write_f32(&mut slot.params, 24, alpha_cutoff);
    slot.dirty = true;
}

fn write_color(params: &mut [u8], color: [f32; 4]) {
    for (index, channel) in color.into_iter().enumerate() {
        let start = index * 4;
        params[start..start + 4].copy_from_slice(&channel.to_le_bytes());
    }
}

fn write_f32(params: &mut [u8], offset: usize, value: f32) {
    params[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn next_generation(generation: u32) -> u32 {
    let next = generation.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

/// Signed mip bias in quarter-mip steps, stored in the high byte of `flags`.
pub fn mip_bias_quarters(flags: u32) -> i8 {
    (flags >> 24) as u8 as i8
}

pub fn with_mip_bias(flags: u32, quarters: i8) -> u32 {
    (flags & 0x00FF_FFFF) | ((quarters as u8 as u32) << 24)
}

#[cfg(test)]
mod tests {
    use super::{
        HEADER_STRIDE, LIGHT_STRIDE, MaterialRef, MaterialStore, PARAM_STRIDE, TYPE_PBR,
        TYPE_UNLIT, write_color,
    };
    use crate::texture::SamplerId;

    #[test]
    fn the_table_fills_at_capacity() {
        let mut store = MaterialStore::new(super::MATERIAL_CAPACITY);
        for _ in 0..super::MATERIAL_CAPACITY {
            store
                .create(0, SamplerId::LinearRepeat, [1.0, 1.0, 1.0, 1.0])
                .expect("slot");
        }
        let error = store.create(0, SamplerId::LinearRepeat, [1.0, 1.0, 1.0, 1.0]);
        assert!(matches!(error, Err(crate::Error::OutOfMaterials)));
    }

    #[test]
    fn frame_push_tail_starts_at_byte_64() {
        assert_eq!(std::mem::size_of::<super::FramePush>(), 96);
        assert_eq!(std::mem::offset_of!(super::FramePush, material_index), 64);
        assert_eq!(std::mem::offset_of!(super::FramePush, instance_base), 68);
        assert_eq!(std::mem::offset_of!(super::FramePush, view_position), 80);
    }

    #[test]
    fn pbr_params_pack_factors_after_the_color() {
        let mut store = MaterialStore::new(2);
        let id = store
            .create_pbr(
                4,
                5,
                6,
                SamplerId::LinearClamp,
                [0.2, 0.4, 0.6, 0.8],
                0.25,
                0.75,
                0.1,
            )
            .expect("pbr");
        let slot = &store.slots[id.index as usize];
        assert_eq!(slot.header.type_id, TYPE_PBR);
        assert_eq!(slot.header.textures[0], 4);
        assert_eq!(slot.header.textures[1], 5);
        assert_eq!(slot.header.textures[2], 6);
        assert_eq!(slot.header.samplers[0], SamplerId::LinearClamp as u32);
        assert_eq!(slot.header.param_size, 32);
        assert_eq!(&slot.params[0..4], &0.2f32.to_le_bytes());
        assert_eq!(&slot.params[16..20], &0.25f32.to_le_bytes());
        assert_eq!(&slot.params[20..24], &0.75f32.to_le_bytes());
        assert_eq!(&slot.params[24..28], &0.1f32.to_le_bytes());
        assert!(slot.params[28..].iter().all(|byte| *byte == 0));
        assert_eq!(std::mem::size_of::<super::GpuLight>(), LIGHT_STRIDE);
    }

    #[test]
    fn unlit_color_is_sixteen_bytes_at_the_slot_origin() {
        let mut params = [0u8; PARAM_STRIDE];
        write_color(&mut params, [1.0, 0.5, 0.25, 1.0]);
        assert_eq!(&params[0..4], &1.0f32.to_le_bytes());
        assert_eq!(&params[4..8], &0.5f32.to_le_bytes());
        assert_eq!(&params[8..12], &0.25f32.to_le_bytes());
        assert_eq!(&params[12..16], &1.0f32.to_le_bytes());
        assert!(params[16..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn create_marks_only_the_cpu_slot_dirty() {
        let mut store = MaterialStore::new(4);
        let id = store
            .create(3, SamplerId::LinearRepeat, [1.0, 1.0, 1.0, 1.0])
            .expect("material");
        assert_eq!(store.index(id).expect("index"), id.index);
        let slot = &store.slots[id.index as usize];
        assert!(slot.dirty);
        assert_eq!(slot.header.type_id, TYPE_UNLIT);
        assert_eq!(slot.header.textures[0], 3);
        assert_eq!(slot.header.param_offset, id.index * PARAM_STRIDE as u32);
        assert_eq!(slot.header.param_size, 16);
        assert_eq!(std::mem::size_of::<MaterialRef>(), HEADER_STRIDE);
    }

    #[test]
    fn mip_bias_lives_in_the_high_byte_of_flags() {
        use super::{mip_bias_quarters, with_mip_bias};
        let flags = with_mip_bias(0x0012_3456, -4);
        assert_eq!(flags & 0x00FF_FFFF, 0x0012_3456);
        assert_eq!(mip_bias_quarters(flags), -4);
        assert_eq!(mip_bias_quarters(with_mip_bias(0, 0)), 0);
        assert_eq!(mip_bias_quarters(with_mip_bias(0, 7)), 7);
        assert_eq!(std::mem::size_of::<MaterialRef>(), HEADER_STRIDE);
    }
}

use bytemuck::{Pod, Zeroable};

use crate::Error;
use crate::curve::{ColorLut, ScalarLut};
use crate::document::{
    BlendMode, FrameMode, LightingMode, RenderMode, ShapeKind, SimulationMode, VelocityKind,
};

pub const MODULE_KIND_GRAVITY: u32 = 0;
pub const MODULE_KIND_DRAG: u32 = 1;
pub const MODULE_KIND_WIND: u32 = 2;
pub const MODULE_KIND_TURBULENCE: u32 = 3;
pub const MODULE_KIND_COLLISION: u32 = 4;
pub const MODULE_KIND_KILL_PLANE: u32 = 5;

pub const EVENT_BIT_COLLISION: u32 = 1;
pub const EVENT_BIT_DEATH: u32 = 2;

pub const LAYER_BIT_WORLD: u32 = 1;
pub const LAYER_BIT_PROP: u32 = 2;
pub const LAYER_BIT_CHARACTER: u32 = 4;

/// Shared settings of a cooked effect. Every field is a 32-bit scalar so CPU and Slang agree on
/// the 64-byte layout without padding surprises.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct EffectParamsPod {
    pub simulation: u32,
    pub deterministic: u32,
    pub blend: u32,
    pub render: u32,
    pub lighting: u32,
    pub emitter_count: u32,
    pub module_count: u32,
    pub max_particles: u32,
    pub atlas_columns: u32,
    pub atlas_rows: u32,
    pub atlas_count: u32,
    pub atlas_frame_count: u32,
    pub texture_index: u32,
    pub priority: i32,
    pub soft_distance: f32,
    pub collision_layers: u32,
}

impl EffectParamsPod {
    pub fn simulation_mode(&self) -> Result<SimulationMode, Error> {
        SimulationMode::from_code(self.simulation)
            .ok_or_else(|| Error::Format(format!("unknown simulation mode {}", self.simulation)))
    }

    pub fn is_deterministic(&self) -> bool {
        self.deterministic != 0
    }

    pub fn blend_mode(&self) -> Result<BlendMode, Error> {
        BlendMode::from_code(self.blend)
            .ok_or_else(|| Error::Format(format!("unknown blend mode {}", self.blend)))
    }

    pub fn render_mode(&self) -> Result<RenderMode, Error> {
        RenderMode::from_code(self.render)
            .ok_or_else(|| Error::Format(format!("unknown render mode {}", self.render)))
    }

    pub fn lighting_mode(&self) -> Result<LightingMode, Error> {
        LightingMode::from_code(self.lighting)
            .ok_or_else(|| Error::Format(format!("unknown lighting mode {}", self.lighting)))
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct EmitterPod {
    pub name: [u8; 64],
    pub max_particles: u32,
    pub spawn_rate: f32,
    pub spawn_duration: f32,
    pub spawn_delay: f32,
    pub spawn_loop: u32,
    pub shape_kind: u32,
    pub shape_radius: f32,
    pub shape_half_extents: [f32; 3],
    pub shape_angle_deg: f32,
    pub shape_surface: u32,
    pub velocity_kind: u32,
    pub velocity_direction: [f32; 3],
    pub velocity_angle_deg: f32,
    pub velocity_speed: [f32; 2],
    pub velocity_radial: f32,
    pub lifetime: [f32; 2],
    pub rotation: [f32; 2],
    pub frame_mode: u32,
    pub module_start: u32,
    pub module_count: u32,
    pub event_mask: u32,
    pub burst_count: u32,
    pub burst_times: [f32; 8],
    pub burst_counts: [u32; 8],
    pub reserved: [u32; 3],
}

impl EmitterPod {
    pub fn name_str(&self) -> Result<&str, Error> {
        fixed_str(&self.name, "emitter name")
    }

    pub fn shape(&self) -> Result<ShapeKind, Error> {
        ShapeKind::from_code(self.shape_kind)
            .ok_or_else(|| Error::Format(format!("unknown shape kind {}", self.shape_kind)))
    }

    pub fn velocity(&self) -> Result<VelocityKind, Error> {
        VelocityKind::from_code(self.velocity_kind)
            .ok_or_else(|| Error::Format(format!("unknown velocity kind {}", self.velocity_kind)))
    }

    pub fn frame(&self) -> Result<FrameMode, Error> {
        FrameMode::from_code(self.frame_mode)
            .ok_or_else(|| Error::Format(format!("unknown frame mode {}", self.frame_mode)))
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ModulePod {
    pub kind: u32,
    pub flags: u32,
    pub params: [f32; 4],
    pub vector: [f32; 3],
    pub scalar: f32,
    pub reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct EmitterLutPod {
    pub size: ScalarLut,
    pub color: ColorLut,
}

impl EmitterLutPod {
    pub fn color(&self) -> &ColorLut {
        &self.color
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct AtlasFramePod {
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct TextureRefPod {
    pub path: [u8; 256],
}

impl TextureRefPod {
    pub fn path_str(&self) -> Result<&str, Error> {
        fixed_str(&self.path, "texture path")
    }
}

pub fn fixed_str<'a>(bytes: &'a [u8], what: &str) -> Result<&'a str, Error> {
    let Some(end) = bytes.iter().position(|byte| *byte == 0) else {
        return Err(Error::Format(format!("{what} is not NUL-terminated")));
    };
    if bytes[end..].iter().any(|byte| *byte != 0) {
        return Err(Error::Format(format!("{what} has non-zero padding")));
    }
    let text = std::str::from_utf8(&bytes[..end])
        .map_err(|_| Error::Format(format!("{what} is not UTF-8")))?;
    if text.is_empty() {
        return Err(Error::Format(format!("{what} is empty")));
    }
    Ok(text)
}

pub fn fixed_bytes<const N: usize>(text: &str, what: &str) -> Result<[u8; N], Error> {
    let text = text.as_bytes();
    if text.is_empty() || text.len() >= N {
        return Err(Error::Cook(format!(
            "{what} is {} bytes, limit {}",
            text.len(),
            N - 1
        )));
    }
    let mut out = [0u8; N];
    out[..text.len()].copy_from_slice(text);
    Ok(out)
}

const _: () = assert!(std::mem::size_of::<EffectParamsPod>() == 64);
const _: () = assert!(std::mem::size_of::<EmitterPod>() == 256);
const _: () = assert!(std::mem::offset_of!(EmitterPod, shape_kind) == 84);
const _: () = assert!(std::mem::offset_of!(EmitterPod, module_start) == 164);
const _: () = assert!(std::mem::offset_of!(EmitterPod, burst_times) == 180);
const _: () = assert!(std::mem::offset_of!(EmitterPod, burst_counts) == 212);
const _: () = assert!(std::mem::size_of::<ModulePod>() == 48);
const _: () = assert!(std::mem::offset_of!(ModulePod, vector) == 24);
const _: () = assert!(std::mem::size_of::<EmitterLutPod>() == 1280);
const _: () = assert!(std::mem::offset_of!(EmitterLutPod, color) == 256);
const _: () = assert!(std::mem::size_of::<AtlasFramePod>() == 16);
const _: () = assert!(std::mem::size_of::<TextureRefPod>() == 256);

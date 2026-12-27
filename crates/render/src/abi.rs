//! C ABI shared by the in-process render facade and the `render` plugin.
//!
//! The canonical declarations live in `launcher/include/anchor_render.h`; the layout checks here
//! and the `_Static_assert`s in that header must stay in lockstep.

use std::ffi::c_void;
use std::mem::size_of;

use crate::plugin_abi::{LauncherAbi, LauncherResolver, LauncherService};

pub type Status = i32;

pub const OK: Status = 0;
pub const ERROR: Status = 1;
pub const INVALID: Status = 2;
pub const UNAVAILABLE: Status = 3;
pub const QUEUE_FULL: Status = 4;

pub const VERSION: u32 = 1;
pub const SERVICE_NAME: &std::ffi::CStr = c"anchor.render";

pub const DRAW_OK: u32 = 0;
pub const DRAW_OUT_OF_DATE: u32 = 1;
pub const DRAW_MINIMIZED: u32 = 2;
pub const DRAW_SKIPPED: u32 = 3;

pub const TARGET_SWAPCHAIN: u32 = 0;
pub const TARGET_VIEWPORT: u32 = 1;

pub const MODEL_PRIMITIVE: u32 = 0;
pub const MODEL_MESH: u32 = 1;

pub const TEXTURE_COLOR: u32 = 0;
pub const TEXTURE_NORMAL: u32 = 1;
pub const TEXTURE_LINEAR: u32 = 2;
pub const TEXTURE_ORM: u32 = 3;

pub const SAMPLER_LINEAR_REPEAT: u32 = 0;
pub const SAMPLER_LINEAR_CLAMP: u32 = 1;
pub const SAMPLER_NEAREST_REPEAT: u32 = 2;
pub const SAMPLER_NEAREST_CLAMP: u32 = 3;

pub const MSAA_OFF: u32 = 0;
pub const MSAA_X2: u32 = 1;
pub const MSAA_X4: u32 = 2;
pub const MSAA_X8: u32 = 3;

pub const TONEMAP_NONE: u32 = 0;
pub const TONEMAP_ACES: u32 = 1;
pub const TONEMAP_REINHARD: u32 = 2;

pub const RESOURCE_MESH: u32 = 1;
pub const RESOURCE_TEXTURE: u32 = 2;
pub const RESOURCE_MATERIAL: u32 = 3;

pub const MATERIAL_ALBEDO: u32 = 1 << 0;
pub const MATERIAL_NORMAL: u32 = 1 << 1;
pub const MATERIAL_ORM: u32 = 1 << 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorAssetId {
    pub bytes: [u8; 16],
}

impl From<AnchorAssetId> for scene::AssetId {
    fn from(value: AnchorAssetId) -> Self {
        scene::AssetId(value.bytes)
    }
}

impl From<scene::AssetId> for AnchorAssetId {
    fn from(value: scene::AssetId) -> Self {
        Self { bytes: value.0 }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderSurface {
    pub struct_size: u32,
    pub kind: u32,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: u32,
    pub reserved: u32,
    pub generation: u64,
    pub window: *mut c_void,
    pub instance: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderExtent {
    pub struct_size: u32,
    pub width_px: u32,
    pub height_px: u32,
    pub reserved: u32,
    pub generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AnchorRenderSettings {
    pub struct_size: u32,
    pub vsync: u32,
    pub msaa: u32,
    pub fxaa_enabled: u32,
    pub exposure: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub tonemap: u32,
    pub gamma_correct: u32,
    pub bloom_enabled: u32,
    pub bloom_intensity: f32,
    pub bloom_threshold: f32,
    pub bloom_knee: f32,
    pub bloom_radius: f32,
    pub vignette_enabled: u32,
    pub vignette_intensity: f32,
    pub vignette_radius: f32,
    pub vignette_smoothness: f32,
    pub grain_enabled: u32,
    pub grain_intensity: f32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderMesh {
    pub struct_size: u32,
    pub reserved: u32,
    pub id: AnchorAssetId,
    pub generation: u64,
    pub data: *const u8,
    pub len: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderTexture {
    pub struct_size: u32,
    pub class_id: u32,
    pub id: AnchorAssetId,
    pub generation: u64,
    pub data: *const u8,
    pub len: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderMaterial {
    pub struct_size: u32,
    pub sampler: u32,
    pub id: AnchorAssetId,
    pub generation: u64,
    pub color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub alpha_cutoff: f32,
    pub reserved: u32,
    pub albedo: AnchorAssetId,
    pub normal: AnchorAssetId,
    pub orm: AnchorAssetId,
    pub texture_mask: u32,
    pub reserved2: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderResources {
    pub struct_size: u32,
    pub reserved: u32,
    pub meshes: *const AnchorRenderMesh,
    pub mesh_count: u32,
    pub reserved0: u32,
    pub textures: *const AnchorRenderTexture,
    pub texture_count: u32,
    pub reserved1: u32,
    pub materials: *const AnchorRenderMaterial,
    pub material_count: u32,
    pub reserved2: u32,
    pub removals: *const AnchorAssetId,
    pub removal_count: u32,
    pub reserved3: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderDraw {
    pub struct_size: u32,
    pub model_kind: u32,
    pub entity: u64,
    pub world: [f32; 16],
    pub model: u32,
    pub reserved: u32,
    pub mesh: AnchorAssetId,
    pub material: AnchorAssetId,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderLight {
    pub struct_size: u32,
    pub light_type: u32,
    pub entity: u64,
    pub position: [f32; 3],
    pub intensity: f32,
    pub direction: [f32; 3],
    pub range: f32,
    pub color: [f32; 3],
    pub inner_cone_cos: f32,
    pub outer_cone_cos: f32,
    pub reserved_float: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderEnvironment {
    pub struct_size: u32,
    pub present: u32,
    pub sky: [f32; 3],
    pub ambient_intensity: f32,
    pub ground: [f32; 3],
    pub skybox_intensity: f32,
    pub skybox_rotation: f32,
    pub skybox_present: u32,
    pub skybox: AnchorAssetId,
    pub skybox_generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderCamera {
    pub struct_size: u32,
    pub reserved: u32,
    pub position: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderDebugLine {
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderFrame {
    pub struct_size: u32,
    pub target: u32,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub camera: AnchorRenderCamera,
    pub draws: *const AnchorRenderDraw,
    pub draw_count: u32,
    pub reserved0: u32,
    pub lights: *const AnchorRenderLight,
    pub light_count: u32,
    pub reserved1: u32,
    pub environment: *const AnchorRenderEnvironment,
    pub selection: *const u64,
    pub selection_count: u32,
    pub reserved2: u32,
    pub debug_lines: *const AnchorRenderDebugLine,
    pub debug_line_count: u32,
    pub reserved3: u32,
    pub outline_color: [f32; 4],
    pub outline_width: u32,
    pub reserved4: u32,
    pub frame_index: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderUiVertex {
    pub position: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderUiClipRect {
    pub min: [f32; 2],
    pub max: [f32; 2],
    pub texture_id: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderUiImageDelta {
    pub struct_size: u32,
    pub texture_id: u32,
    pub width: u32,
    pub height: u32,
    pub offset_x: u32,
    pub offset_y: u32,
    pub region_width: u32,
    pub region_height: u32,
    pub pixels: *const u8,
    pub len: u64,
    pub bytes_per_pixel: u32,
    pub row_stride: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderUiPacket {
    pub struct_size: u32,
    pub reserved: u32,
    pub vertices: *const AnchorRenderUiVertex,
    pub vertex_count: u32,
    pub reserved0: u32,
    pub indices: *const u32,
    pub index_count: u32,
    pub reserved1: u32,
    pub rects: *const AnchorRenderUiClipRect,
    pub rect_count: u32,
    pub reserved2: u32,
    pub texture_ids: *const u32,
    pub texture_id_count: u32,
    pub reserved3: u32,
    pub image_deltas: *const AnchorRenderUiImageDelta,
    pub image_delta_count: u32,
    pub reserved4: u32,
    pub free_textures: *const u32,
    pub free_texture_count: u32,
    pub reserved5: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderResult {
    pub struct_size: u32,
    pub status: u32,
    pub width_px: u32,
    pub height_px: u32,
    pub draw_count: u32,
    pub batch_count: u32,
    pub streaming: u32,
    pub gpu_ms_valid: u32,
    pub gpu_ms: f32,
    pub wait_ms: f32,
    pub frame_index: u64,
    pub cpu_ms: f32,
    pub reserved5: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderCaps {
    pub struct_size: u32,
    pub msaa_mask: u32,
    pub color_format: u32,
    pub max_texture_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderStats {
    pub struct_size: u32,
    pub frames: u32,
    pub draws: u32,
    pub batches: u32,
    pub streaming: u32,
    pub textures: u32,
    pub meshes: u32,
    pub materials: u32,
    pub queued_completions: u32,
    pub reserved: u32,
    pub last_wait_ms: f32,
    pub last_gpu_ms: f32,
    pub last_gpu_ms_valid: u32,
    pub reserved2: u32,
    pub last_cpu_ms: f32,
    pub reserved3: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AnchorRenderResourceResult {
    pub struct_size: u32,
    pub kind: u32,
    pub status: Status,
    pub id: AnchorAssetId,
    pub generation: u64,
}

pub type OpenFn = unsafe extern "C" fn(
    *mut c_void,
    *const AnchorRenderSurface,
    *const AnchorRenderSettings,
) -> Status;
pub type ResizeFn = unsafe extern "C" fn(*mut c_void, *const AnchorRenderExtent) -> Status;
pub type ConfigureFn =
    unsafe extern "C" fn(*mut c_void, *const AnchorRenderSettings) -> Status;
pub type CloseFn = unsafe extern "C" fn(*mut c_void) -> Status;
pub type SubmitResourcesFn =
    unsafe extern "C" fn(*mut c_void, *const AnchorRenderResources) -> Status;
pub type DrawFrameFn = unsafe extern "C" fn(
    *mut c_void,
    *const AnchorRenderFrame,
    *const AnchorRenderUiPacket,
    *mut AnchorRenderResult,
) -> Status;
pub type GetCapsFn = unsafe extern "C" fn(*mut c_void, *mut AnchorRenderCaps) -> Status;
pub type GetStatsFn = unsafe extern "C" fn(*mut c_void, *mut AnchorRenderStats) -> Status;
pub type PollCompletionsFn = unsafe extern "C" fn(
    *mut c_void,
    *mut AnchorRenderResourceResult,
    u32,
    *mut u32,
) -> Status;

#[repr(C)]
pub struct AnchorRender {
    pub struct_size: u32,
    pub version: u32,
    pub open: OpenFn,
    pub resize: ResizeFn,
    pub configure: ConfigureFn,
    pub close: CloseFn,
    pub submit_resources: SubmitResourcesFn,
    pub draw_frame: DrawFrameFn,
    pub get_caps: GetCapsFn,
    pub get_stats: GetStatsFn,
    pub poll_resource_completions: PollCompletionsFn,
}

#[repr(C)]
pub struct RenderServiceRoot {
    pub backend: *mut c_void,
    pub resolver: *const LauncherResolver,
    pub scope: *mut c_void,
    pub jobs_binding: u32,
    pub reserved: u32,
}

const _: () = {
    assert!(size_of::<AnchorAssetId>() == 16);
    assert!(size_of::<AnchorRenderSurface>() == 48);
    assert!(std::mem::offset_of!(AnchorRenderSurface, instance) == 40);
    assert!(size_of::<AnchorRenderExtent>() == 24);
    assert!(std::mem::offset_of!(AnchorRenderExtent, generation) == 16);
    assert!(size_of::<AnchorRenderSettings>() == 84);
    assert!(std::mem::offset_of!(AnchorRenderSettings, reserved) == 80);
    assert!(size_of::<AnchorRenderMesh>() == 48);
    assert!(std::mem::offset_of!(AnchorRenderMesh, len) == 40);
    assert!(size_of::<AnchorRenderTexture>() == 48);
    assert!(std::mem::offset_of!(AnchorRenderTexture, len) == 40);
    assert!(size_of::<AnchorRenderMaterial>() == 120);
    assert!(std::mem::offset_of!(AnchorRenderMaterial, reserved2) == 116);
    assert!(size_of::<AnchorRenderResources>() == 72);
    assert!(std::mem::offset_of!(AnchorRenderResources, reserved3) == 68);
    assert!(size_of::<AnchorRenderDraw>() == 120);
    assert!(std::mem::offset_of!(AnchorRenderDraw, material) == 104);
    assert!(size_of::<AnchorRenderLight>() == 72);
    assert!(std::mem::offset_of!(AnchorRenderLight, reserved_float) == 68);
    assert!(size_of::<AnchorRenderEnvironment>() == 72);
    assert!(std::mem::offset_of!(AnchorRenderEnvironment, skybox_generation) == 64);
    assert!(size_of::<AnchorRenderCamera>() == 40);
    assert!(std::mem::offset_of!(AnchorRenderCamera, far) == 36);
    assert!(size_of::<AnchorRenderDebugLine>() == 40);
    assert!(std::mem::offset_of!(AnchorRenderDebugLine, color) == 24);
    assert!(size_of::<AnchorRenderFrame>() == 160);
    assert!(std::mem::offset_of!(AnchorRenderFrame, frame_index) == 152);
    assert!(size_of::<AnchorRenderUiVertex>() == 32);
    assert!(std::mem::offset_of!(AnchorRenderUiVertex, color) == 16);
    assert!(size_of::<AnchorRenderUiClipRect>() == 24);
    assert!(std::mem::offset_of!(AnchorRenderUiClipRect, reserved) == 20);
    assert!(size_of::<AnchorRenderUiImageDelta>() == 56);
    assert!(std::mem::offset_of!(AnchorRenderUiImageDelta, row_stride) == 52);
    assert!(size_of::<AnchorRenderUiPacket>() == 104);
    assert!(std::mem::offset_of!(AnchorRenderUiPacket, reserved5) == 100);
    assert!(size_of::<AnchorRenderResult>() == 56);
    assert!(std::mem::offset_of!(AnchorRenderResult, frame_index) == 40);
    assert!(std::mem::offset_of!(AnchorRenderResult, reserved5) == 52);
    assert!(size_of::<AnchorRenderCaps>() == 16);
    assert!(std::mem::offset_of!(AnchorRenderCaps, max_texture_size) == 12);
    assert!(size_of::<AnchorRenderStats>() == 64);
    assert!(std::mem::offset_of!(AnchorRenderStats, reserved2) == 52);
    assert!(std::mem::offset_of!(AnchorRenderStats, reserved3) == 60);
    assert!(size_of::<AnchorRenderResourceResult>() == 40);
    assert!(std::mem::offset_of!(AnchorRenderResourceResult, generation) == 32);
    assert!(size_of::<AnchorRender>() == 80);
    assert!(std::mem::offset_of!(AnchorRender, poll_resource_completions) == 72);
    assert!(size_of::<RenderServiceRoot>() == 32);
    assert!(size_of::<LauncherAbi>() == 8);
    assert!(size_of::<LauncherService>() == 24);
};

impl Default for AnchorRenderSettings {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            vsync: 0,
            msaa: MSAA_OFF,
            fxaa_enabled: 0,
            exposure: 1.0,
            contrast: 1.0,
            saturation: 1.0,
            tonemap: TONEMAP_ACES,
            gamma_correct: 0,
            bloom_enabled: 1,
            bloom_intensity: 0.04,
            bloom_threshold: 1.0,
            bloom_knee: 0.5,
            bloom_radius: 1.0,
            vignette_enabled: 0,
            vignette_intensity: 0.35,
            vignette_radius: 0.8,
            vignette_smoothness: 0.4,
            grain_enabled: 0,
            grain_intensity: 0.04,
            reserved: 0,
        }
    }
}

impl From<&crate::RenderSettings> for AnchorRenderSettings {
    fn from(settings: &crate::RenderSettings) -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            vsync: u32::from(settings.vsync),
            msaa: match settings.msaa {
                crate::MsaaSamples::Off => MSAA_OFF,
                crate::MsaaSamples::X2 => MSAA_X2,
                crate::MsaaSamples::X4 => MSAA_X4,
                crate::MsaaSamples::X8 => MSAA_X8,
            },
            fxaa_enabled: u32::from(settings.fxaa_enabled),
            exposure: settings.exposure,
            contrast: settings.contrast,
            saturation: settings.saturation,
            tonemap: match settings.tonemap {
                crate::TonemapMode::None => TONEMAP_NONE,
                crate::TonemapMode::Aces => TONEMAP_ACES,
                crate::TonemapMode::Reinhard => TONEMAP_REINHARD,
            },
            gamma_correct: u32::from(settings.gamma_correct),
            bloom_enabled: u32::from(settings.bloom_enabled),
            bloom_intensity: settings.bloom_intensity,
            bloom_threshold: settings.bloom_threshold,
            bloom_knee: settings.bloom_knee,
            bloom_radius: settings.bloom_radius,
            vignette_enabled: u32::from(settings.vignette_enabled),
            vignette_intensity: settings.vignette_intensity,
            vignette_radius: settings.vignette_radius,
            vignette_smoothness: settings.vignette_smoothness,
            grain_enabled: u32::from(settings.grain_enabled),
            grain_intensity: settings.grain_intensity,
            reserved: 0,
        }
    }
}

impl AnchorRenderSettings {
    pub fn to_settings(self) -> Option<crate::RenderSettings> {
        if self.struct_size < size_of::<Self>() as u32 {
            return None;
        }
        let msaa = match self.msaa {
            MSAA_OFF => crate::MsaaSamples::Off,
            MSAA_X2 => crate::MsaaSamples::X2,
            MSAA_X4 => crate::MsaaSamples::X4,
            MSAA_X8 => crate::MsaaSamples::X8,
            _ => return None,
        };
        let tonemap = match self.tonemap {
            TONEMAP_NONE => crate::TonemapMode::None,
            TONEMAP_ACES => crate::TonemapMode::Aces,
            TONEMAP_REINHARD => crate::TonemapMode::Reinhard,
            _ => return None,
        };
        Some(crate::RenderSettings {
            vsync: self.vsync != 0,
            msaa,
            fxaa_enabled: self.fxaa_enabled != 0,
            exposure: self.exposure,
            contrast: self.contrast,
            saturation: self.saturation,
            tonemap,
            gamma_correct: self.gamma_correct != 0,
            bloom_enabled: self.bloom_enabled != 0,
            bloom_intensity: self.bloom_intensity,
            bloom_threshold: self.bloom_threshold,
            bloom_knee: self.bloom_knee,
            bloom_radius: self.bloom_radius,
            vignette_enabled: self.vignette_enabled != 0,
            vignette_intensity: self.vignette_intensity,
            vignette_radius: self.vignette_radius,
            vignette_smoothness: self.vignette_smoothness,
            grain_enabled: self.grain_enabled != 0,
            grain_intensity: self.grain_intensity,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_through_the_abi() {
        let mut settings = crate::RenderSettings::default();
        settings.vsync = true;
        settings.msaa = crate::MsaaSamples::X4;
        settings.fxaa_enabled = true;
        settings.exposure = 1.25;
        settings.tonemap = crate::TonemapMode::Reinhard;
        settings.bloom_radius = 2.0;
        let abi = AnchorRenderSettings::from(&settings);
        assert_eq!(abi.struct_size, 84);
        assert_eq!(abi.to_settings().unwrap(), settings);
    }
}

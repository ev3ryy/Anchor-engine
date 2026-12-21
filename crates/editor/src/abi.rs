//! C-layout declarations for `anchor.editor/v1`.
//!
//! The canonical declarations live in `launcher/include/anchor_editor.h`; layouts here mirror
//! `anchor.h`, `anchor_asset.h` and `anchor_render.h`.

#![allow(non_camel_case_types)]

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;

use asset::abi::{AnchorAssetChange, AnchorAssetId};
use render::abi::{
    AnchorRenderCamera, AnchorRenderDebugLine, AnchorRenderUiPacket,
};
use runtime::scene_abi::{AnchorSceneEdit, AnchorSceneSnapshot};

pub type Status = i32;
pub const OK: Status = 0;
pub const ERROR: Status = 1;
pub const INVALID: Status = 2;
pub const UNAVAILABLE: Status = 3;

pub const VERSION: u32 = 1;
pub const SERVICE_NAME: &std::ffi::CStr = c"anchor.editor";

pub const FLAG_WANTS_KEYBOARD: u32 = 1 << 0;
pub const FLAG_WANTS_POINTER: u32 = 1 << 1;
pub const FLAG_WANTS_REPAINT: u32 = 1 << 2;
pub const FLAG_VIEWPORT_VALID: u32 = 1 << 3;
pub const FLAG_CAPTURE_KEYBOARD: u32 = 1 << 4;
pub const FLAG_CAPTURE_POINTER: u32 = 1 << 5;

pub const ACTION_OPEN_SCENE: u32 = 1;
pub const ACTION_SAVE_SCENE: u32 = 2;
pub const ACTION_SAVE_SCENE_AS: u32 = 3;
pub const ACTION_IMPORT_MODEL: u32 = 4;
pub const ACTION_NEW_PROJECT: u32 = 5;
pub const ACTION_OPEN_PROJECT: u32 = 6;
pub const ACTION_SCAFFOLD_PROJECT: u32 = 7;
pub const ACTION_PLAY: u32 = 8;
pub const ACTION_PAUSE: u32 = 9;
pub const ACTION_STOP: u32 = 10;
pub const ACTION_ASSIGN_MATERIAL: u32 = 11;
pub const ACTION_ASSIGN_SKYBOX: u32 = 12;
pub const ACTION_MATERIAL_EDITED: u32 = 13;
pub const ACTION_RESTORE_MATERIALS: u32 = 14;
pub const ACTION_OPEN_ASSET: u32 = 15;
pub const ACTION_RECOOK_TEXTURE: u32 = 16;
pub const ACTION_IMPORT_FILES: u32 = 17;
pub const ACTION_REVEAL: u32 = 18;
pub const ACTION_STATUS: u32 = 19;
pub const ACTION_REFRESH_ASSETS: u32 = 20;
pub const ACTION_ENGINE_SETTINGS: u32 = 21;

pub const ACTION_FLAG_WRITE_DISK: u32 = 1 << 0;

pub const PLAYBACK_STOPPED: u32 = 0;
pub const PLAYBACK_PLAYING: u32 = 1;
pub const PLAYBACK_PAUSED: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LauncherAbi {
    pub struct_size: u32,
    pub version: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LauncherString {
    pub data: *const u8,
    pub len: u64,
}

impl Default for LauncherString {
    fn default() -> Self {
        Self {
            data: ptr::null(),
            len: 0,
        }
    }
}

impl LauncherString {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr(),
            len: bytes.len() as u64,
        }
    }

    pub unsafe fn as_bytes(self) -> Result<&'static [u8], ()> {
        if self.len > isize::MAX as u64 {
            return Err(());
        }
        if self.len == 0 {
            return Ok(&[]);
        }
        if self.data.is_null() {
            return Err(());
        }
        // SAFETY: callers borrow bytes for the call/phase.
        Ok(unsafe { std::slice::from_raw_parts(self.data, self.len as usize) })
    }

    pub unsafe fn as_str(self) -> Result<&'static str, ()> {
        // SAFETY: same borrow rules as as_bytes.
        let bytes = unsafe { self.as_bytes() }?;
        std::str::from_utf8(bytes).map_err(|_| ())
    }

    pub unsafe fn string(self) -> Result<String, ()> {
        // SAFETY: same borrow rules as as_bytes.
        unsafe { self.as_str() }.map(str::to_string)
    }

    pub unsafe fn path(self) -> Result<std::path::PathBuf, ()> {
        // SAFETY: same borrow rules as as_bytes.
        unsafe { self.as_str() }.map(std::path::PathBuf::from)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LauncherInputEvent {
    pub kind: u32,
    pub device: u32,
    pub code: u32,
    pub a: i32,
    pub b: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LauncherInput {
    pub struct_size: u32,
    pub count: u32,
    pub events: *const LauncherInputEvent,
    pub dropped: u64,
    pub text: LauncherString,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorEditorConfig {
    pub struct_size: u32,
    pub reserved: u32,
    pub project_root: LauncherString,
    pub assets_root: LauncherString,
    pub scripts_root: LauncherString,
    pub scene_path: LauncherString,
    pub editor_settings_path: LauncherString,
    pub engine_settings_path: LauncherString,
    pub project_file: LauncherString,
    pub has_project: u32,
    pub reserved2: u32,
}

impl Default for AnchorEditorConfig {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            reserved: 0,
            project_root: LauncherString::default(),
            assets_root: LauncherString::default(),
            scripts_root: LauncherString::default(),
            scene_path: LauncherString::default(),
            editor_settings_path: LauncherString::default(),
            engine_settings_path: LauncherString::default(),
            project_file: LauncherString::default(),
            has_project: 0,
            reserved2: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorEditorAsset {
    pub struct_size: u32,
    pub kind: u32,
    pub id: AnchorAssetId,
    pub generation: u64,
    pub path: LauncherString,
    pub error: LauncherString,
}

impl Default for AnchorEditorAsset {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            kind: 0,
            id: AnchorAssetId::default(),
            generation: 0,
            path: LauncherString::default(),
            error: LauncherString::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorEditorAssetView {
    pub struct_size: u32,
    pub reserved: u32,
    pub materials: *const AnchorEditorAsset,
    pub material_count: u32,
    pub reserved0: u32,
    pub meshes: *const AnchorEditorAsset,
    pub mesh_count: u32,
    pub reserved1: u32,
}

impl Default for AnchorEditorAssetView {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            reserved: 0,
            materials: ptr::null(),
            material_count: 0,
            reserved0: 0,
            meshes: ptr::null(),
            mesh_count: 0,
            reserved1: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorEditorInput {
    pub struct_size: u32,
    pub reserved: u32,
    pub now_ns: u64,
    pub frame_index: u64,
    pub dt: f32,
    pub window_width_px: u32,
    pub window_height_px: u32,
    pub dpi: u32,
    pub flags: u32,
    pub input: *const LauncherInput,
}

impl Default for AnchorEditorInput {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            reserved: 0,
            now_ns: 0,
            frame_index: 0,
            dt: 0.0,
            window_width_px: 0,
            window_height_px: 0,
            dpi: 96,
            flags: 0,
            input: ptr::null(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorEditorFailure {
    pub name: LauncherString,
    pub error: LauncherString,
}

impl Default for AnchorEditorFailure {
    fn default() -> Self {
        Self {
            name: LauncherString::default(),
            error: LauncherString::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorEditorDiagnostics {
    pub struct_size: u32,
    pub playback: u32,
    pub game_camera: u64,
    pub debug_lines: *const AnchorRenderDebugLine,
    pub debug_line_count: u32,
    pub reserved0: u32,
    pub failed_scripts: *const AnchorEditorFailure,
    pub failed_script_count: u32,
    pub reserved1: u32,
    pub console: *const LauncherString,
    pub console_count: u32,
    pub reserved2: u32,
    pub status: LauncherString,
}

impl Default for AnchorEditorDiagnostics {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            playback: 0,
            game_camera: 0,
            debug_lines: ptr::null(),
            debug_line_count: 0,
            reserved0: 0,
            failed_scripts: ptr::null(),
            failed_script_count: 0,
            reserved1: 0,
            console: ptr::null(),
            console_count: 0,
            reserved2: 0,
            status: LauncherString::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorEditorAction {
    pub struct_size: u32,
    pub kind: u32,
    pub path: *const u8,
    pub path_len: u64,
    pub text: *const u8,
    pub text_len: u64,
    pub entity: u64,
    pub asset: AnchorAssetId,
    pub flags: u32,
    pub reserved: u32,
}

impl Default for AnchorEditorAction {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            kind: 0,
            path: ptr::null(),
            path_len: 0,
            text: ptr::null(),
            text_len: 0,
            entity: 0,
            asset: AnchorAssetId::default(),
            flags: 0,
            reserved: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorEditorFrame {
    pub struct_size: u32,
    pub flags: u32,
    pub revision: u64,
    pub world: u64,
    pub ui: AnchorRenderUiPacket,
    pub camera: AnchorRenderCamera,
    pub viewport_width_px: u32,
    pub viewport_height_px: u32,
    pub edits: *const AnchorSceneEdit,
    pub edit_count: u32,
    pub reserved: u32,
    pub actions: *const AnchorEditorAction,
    pub action_count: u32,
    pub reserved2: u32,
    pub pick_requested: u32,
    pub reserved3: u32,
    pub pick_id: u64,
    pub pick_origin: [f32; 3],
    pub pick_direction: [f32; 3],
    pub pick_max_distance: f32,
    pub reserved4: u32,
    pub selection: *const u64,
    pub selection_count: u32,
    pub reserved5: u32,
}

impl Default for AnchorEditorFrame {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            flags: 0,
            revision: 0,
            world: 0,
            ui: AnchorRenderUiPacket::default(),
            camera: AnchorRenderCamera::default(),
            viewport_width_px: 0,
            viewport_height_px: 0,
            edits: ptr::null(),
            edit_count: 0,
            reserved: 0,
            actions: ptr::null(),
            action_count: 0,
            reserved2: 0,
            pick_requested: 0,
            reserved3: 0,
            pick_id: 0,
            pick_origin: [0.0; 3],
            pick_direction: [0.0; 3],
            pick_max_distance: 0.0,
            reserved4: 0,
            selection: ptr::null(),
            selection_count: 0,
            reserved5: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorEditorResult {
    pub struct_size: u32,
    pub status: Status,
    pub changed: u32,
    pub reserved: u32,
    pub revision: u64,
    pub world: u64,
    pub undo_token: u64,
    pub created: *const u64,
    pub created_count: u32,
    pub reserved2: u32,
    pub action_index: u64,
    pub action_kind: u32,
    pub reserved3: u32,
}

impl Default for AnchorEditorResult {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            status: 0,
            changed: 0,
            reserved: 0,
            revision: 0,
            world: 0,
            undo_token: 0,
            created: ptr::null(),
            created_count: 0,
            reserved2: 0,
            action_index: 0,
            action_kind: 0,
            reserved3: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorEditorReport {
    pub struct_size: u32,
    pub flags: u32,
    pub revision: u64,
    pub world: u64,
    pub results: *const AnchorEditorResult,
    pub result_count: u32,
    pub reserved: u32,
    pub pick_id: u64,
    pub pick_entity: u64,
    pub pick_distance: f32,
    pub pick_hit: u32,
}

impl Default for AnchorEditorReport {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            flags: 0,
            revision: 0,
            world: 0,
            results: ptr::null(),
            result_count: 0,
            reserved: 0,
            pick_id: 0,
            pick_entity: 0,
            pick_distance: 0.0,
            pick_hit: 0,
        }
    }
}

pub type OpenFn = unsafe extern "C" fn(*mut c_void, *const AnchorEditorConfig) -> Status;
pub type CloseFn = unsafe extern "C" fn(*mut c_void) -> Status;
pub type BeginFrameFn = unsafe extern "C" fn(
    *mut c_void,
    *const AnchorEditorInput,
    *const AnchorSceneSnapshot,
    *const AnchorEditorAssetView,
    *const AnchorEditorDiagnostics,
    *mut AnchorEditorFrame,
) -> Status;
pub type ReportResultsFn = unsafe extern "C" fn(*mut c_void, *const AnchorEditorReport) -> Status;
pub type InvalidateAssetsFn =
    unsafe extern "C" fn(*mut c_void, *const AnchorAssetChange, u32) -> Status;

#[repr(C)]
pub struct AnchorEditor {
    pub struct_size: u32,
    pub version: u32,
    pub open: OpenFn,
    pub close: CloseFn,
    pub begin_frame: BeginFrameFn,
    pub report_results: ReportResultsFn,
    pub invalidate_assets: InvalidateAssetsFn,
}

const _: () = {
    assert!(size_of::<LauncherString>() == 16);
    assert!(size_of::<LauncherInputEvent>() == 20);
    assert!(size_of::<LauncherInput>() == 40);
    assert!(size_of::<AnchorEditorConfig>() == 128);
    assert!(std::mem::offset_of!(AnchorEditorConfig, reserved2) == 124);
    assert!(size_of::<AnchorEditorAsset>() == 64);
    assert!(std::mem::offset_of!(AnchorEditorAsset, error) == 48);
    assert!(size_of::<AnchorEditorAssetView>() == 40);
    assert!(std::mem::offset_of!(AnchorEditorAssetView, reserved1) == 36);
    assert!(size_of::<AnchorEditorInput>() == 56);
    assert!(std::mem::offset_of!(AnchorEditorInput, input) == 48);
    assert!(size_of::<AnchorEditorFailure>() == 32);
    assert!(size_of::<AnchorEditorDiagnostics>() == 80);
    assert!(std::mem::offset_of!(AnchorEditorDiagnostics, status) == 64);
    assert!(size_of::<AnchorEditorAction>() == 72);
    assert!(std::mem::offset_of!(AnchorEditorAction, reserved) == 68);
    assert!(size_of::<AnchorEditorFrame>() == 272);
    assert!(std::mem::offset_of!(AnchorEditorFrame, reserved4) == 252);
    assert!(std::mem::offset_of!(AnchorEditorFrame, selection) == 256);
    assert!(std::mem::offset_of!(AnchorEditorFrame, reserved5) == 268);
    assert!(size_of::<AnchorEditorResult>() == 72);
    assert!(std::mem::offset_of!(AnchorEditorResult, reserved3) == 68);
    assert!(size_of::<AnchorEditorReport>() == 64);
    assert!(std::mem::offset_of!(AnchorEditorReport, pick_hit) == 60);
    assert!(size_of::<AnchorEditor>() == 48);
};

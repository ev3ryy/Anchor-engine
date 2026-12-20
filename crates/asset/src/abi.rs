//! C ABI shared by the in-process Rust adapter and the `asset` plugin.
//!
//! The canonical declarations live in `launcher/include/anchor_asset.h`; the layout checks here
//! and the `_Static_assert`s in that header must stay in lockstep.

use std::ffi::{c_char, c_void};
use std::mem::size_of;

pub type Status = i32;

pub const OK: Status = 0;
pub const ERROR: Status = 1;
pub const INVALID: Status = 2;
pub const UNAVAILABLE: Status = 3;
pub const QUEUE_FULL: Status = 4;
pub const CANCELLED: Status = 5;
pub const OVERFLOW: Status = 6;
pub const STALE: Status = 7;
pub const MISSING: Status = 8;

pub const VERSION: u32 = 1;
pub const SERVICE_NAME: &std::ffi::CStr = c"anchor.asset";
pub const TOOLS_SERVICE_NAME: &std::ffi::CStr = c"anchor.asset.tools";

pub const MOUNT_DIRECTORY: u32 = 1;
pub const MOUNT_PAK: u32 = 2;

pub const KIND_UNKNOWN: u32 = 0;
pub const KIND_SCENE: u32 = 1;
pub const KIND_PREFAB: u32 = 2;
pub const KIND_TEXTURE: u32 = 3;
pub const KIND_MESH: u32 = 4;
pub const KIND_MATERIAL: u32 = 5;
pub const KIND_BLOB: u32 = 6;

pub const CHANGE_ADDED: u32 = 0;
pub const CHANGE_MODIFIED: u32 = 1;
pub const CHANGE_REMOVED: u32 = 2;

pub const COOK_KEEP: u32 = 0;
pub const COOK_COLOR: u32 = 1;
pub const COOK_NORMAL: u32 = 2;
pub const COOK_LINEAR: u32 = 3;
pub const COOK_ORM: u32 = 4;
pub const COOK_HDRI: u32 = 5;

pub const TASK_IMPORT_MODEL: u32 = 1;
pub const TASK_COOK_TEXTURE: u32 = 2;
pub const TASK_BUILD_PAK: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnchorAssetId {
    pub bytes: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorAssetMount {
    pub struct_size: u32,
    pub kind: u32,
    pub generation: u64,
    pub entries: u64,
}

impl Default for AnchorAssetMount {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            kind: 0,
            generation: 0,
            entries: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorAssetRequest {
    pub struct_size: u32,
    pub reserved: u32,
    pub id: AnchorAssetId,
}

impl Default for AnchorAssetRequest {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            reserved: 0,
            id: AnchorAssetId::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorAssetReady {
    pub struct_size: u32,
    pub status: Status,
    pub id: AnchorAssetId,
    pub kind: u32,
    pub reserved: u32,
    pub generation: u64,
}

impl Default for AnchorAssetReady {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            status: 0,
            id: AnchorAssetId::default(),
            kind: 0,
            reserved: 0,
            generation: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorAssetView {
    pub struct_size: u32,
    pub kind: u32,
    pub id: AnchorAssetId,
    pub generation: u64,
    pub lease: u64,
    pub data: *const u8,
    pub len: u64,
    pub reserved: u64,
}

impl Default for AnchorAssetView {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            kind: 0,
            id: AnchorAssetId::default(),
            generation: 0,
            lease: 0,
            data: std::ptr::null(),
            len: 0,
            reserved: 0,
        }
    }
}

pub type MountFn =
    unsafe extern "C" fn(*mut c_void, crate::plugin_abi::LauncherString, *mut AnchorAssetMount) -> Status;
pub type RequestBatchFn = unsafe extern "C" fn(
    *mut c_void,
    *const AnchorAssetRequest,
    u32,
    *mut u32,
) -> Status;
pub type PollReadyFn =
    unsafe extern "C" fn(*mut c_void, *mut AnchorAssetReady, u32, *mut u32) -> Status;
pub type AcquireBlobFn = unsafe extern "C" fn(
    *mut c_void,
    *const AnchorAssetId,
    u64,
    *mut AnchorAssetView,
) -> Status;
pub type ReleaseBlobFn = unsafe extern "C" fn(*mut c_void, u64) -> Status;
pub type UnmountFn =
    unsafe extern "C" fn(*mut c_void, crate::plugin_abi::LauncherString) -> Status;

#[repr(C)]
pub struct AnchorAsset {
    pub struct_size: u32,
    pub version: u32,
    pub mount: MountFn,
    pub request_batch: RequestBatchFn,
    pub poll_ready: PollReadyFn,
    pub acquire_blob: AcquireBlobFn,
    pub release_blob: ReleaseBlobFn,
    pub unmount: UnmountFn,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorAssetChange {
    pub struct_size: u32,
    pub change: u32,
    pub path: *const c_char,
    pub path_len: u64,
    pub stamp_ns: u64,
    pub kind: u32,
    pub reserved: u32,
}

impl Default for AnchorAssetChange {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            change: 0,
            path: std::ptr::null(),
            path_len: 0,
            stamp_ns: 0,
            kind: 0,
            reserved: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorAssetTaskResult {
    pub struct_size: u32,
    pub status: Status,
    pub ticket: u64,
    pub kind: u32,
    pub reserved: u32,
}

impl Default for AnchorAssetTaskResult {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            status: 0,
            ticket: 0,
            kind: 0,
            reserved: 0,
        }
    }
}

pub type ScanChangesFn = unsafe extern "C" fn(
    *mut c_void,
    crate::plugin_abi::LauncherString,
    *mut AnchorAssetChange,
    u32,
    *mut u32,
) -> Status;
pub type SubmitToolFn =
    unsafe extern "C" fn(*mut c_void, crate::plugin_abi::LauncherString, crate::plugin_abi::LauncherString, *mut u64) -> Status;
pub type CookTextureFn = unsafe extern "C" fn(
    *mut c_void,
    crate::plugin_abi::LauncherString,
    u32,
    *mut u64,
) -> Status;
pub type PollTaskFn = unsafe extern "C" fn(
    *mut c_void,
    *mut AnchorAssetTaskResult,
    u32,
    *mut u32,
) -> Status;

#[repr(C)]
pub struct AnchorAssetTools {
    pub struct_size: u32,
    pub version: u32,
    pub scan_changes: ScanChangesFn,
    pub import_model: SubmitToolFn,
    pub cook_texture: CookTextureFn,
    pub build_pak: SubmitToolFn,
    pub poll_task: PollTaskFn,
}

const _: () = {
    assert!(size_of::<AnchorAssetId>() == 16);
    assert!(std::mem::align_of::<AnchorAssetId>() == 1);
    assert!(size_of::<AnchorAssetMount>() == 24);
    assert!(std::mem::offset_of!(AnchorAssetMount, entries) == 16);
    assert!(std::mem::align_of::<AnchorAssetMount>() == 8);
    assert!(size_of::<AnchorAssetRequest>() == 24);
    assert!(std::mem::offset_of!(AnchorAssetRequest, id) == 8);
    assert!(std::mem::align_of::<AnchorAssetRequest>() == 4);
    assert!(size_of::<AnchorAssetReady>() == 40);
    assert!(std::mem::offset_of!(AnchorAssetReady, generation) == 32);
    assert!(std::mem::align_of::<AnchorAssetReady>() == 8);
    assert!(size_of::<AnchorAssetView>() == 64);
    assert!(std::mem::offset_of!(AnchorAssetView, reserved) == 56);
    assert!(std::mem::align_of::<AnchorAssetView>() == 8);
    assert!(size_of::<AnchorAsset>() == 56);
    assert!(std::mem::offset_of!(AnchorAsset, unmount) == 48);
    assert!(std::mem::align_of::<AnchorAsset>() == 8);
    assert!(size_of::<AnchorAssetChange>() == 40);
    assert!(std::mem::offset_of!(AnchorAssetChange, reserved) == 36);
    assert!(std::mem::align_of::<AnchorAssetChange>() == 8);
    assert!(size_of::<AnchorAssetTaskResult>() == 24);
    assert!(std::mem::offset_of!(AnchorAssetTaskResult, reserved) == 20);
    assert!(std::mem::align_of::<AnchorAssetTaskResult>() == 8);
    assert!(size_of::<AnchorAssetTools>() == 48);
    assert!(std::mem::offset_of!(AnchorAssetTools, poll_task) == 40);
    assert!(std::mem::align_of::<AnchorAssetTools>() == 8);
};

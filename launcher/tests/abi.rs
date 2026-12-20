use std::ffi::{c_char, c_void};

pub const VERSION: u32 = 1;
pub type Status = i32;
pub const OK: Status = 0;
pub const ERROR: Status = 1;
pub const INVALID: Status = 2;
pub const UNAVAILABLE: Status = 3;
pub const QUEUE_FULL: Status = 4;
pub const CANCELLED: Status = 5;

#[repr(C)]
pub struct Abi {
    pub struct_size: u32,
    pub version: u32,
}

impl Abi {
    pub const fn v1<T>() -> Self {
        Self {
            struct_size: size_of::<T>() as u32,
            version: VERSION,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Text {
    pub data: *const u8,
    pub len: u64,
}

impl Text {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr(),
            len: bytes.len() as u64,
        }
    }
}

#[repr(C)]
pub struct Service {
    pub ops: *const c_void,
    pub state: *mut c_void,
    pub scope: *mut c_void,
}

#[repr(C)]
pub struct Resolver {
    pub abi: Abi,
    pub find: unsafe extern "C" fn(*mut c_void, Text, *mut u32) -> Status,
    pub resolve: unsafe extern "C" fn(*mut c_void, u32, *mut Service) -> Status,
}

#[repr(C)]
pub struct Window {
    pub struct_size: u32,
    pub surface_kind: u32,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: u32,
    pub flags: u32,
    pub generation: u64,
    pub window: *mut c_void,
    pub instance: *mut c_void,
}

#[repr(C)]
pub struct InputEvent {
    pub kind: u32,
    pub device: u32,
    pub code: u32,
    pub a: i32,
    pub b: i32,
}

#[repr(C)]
pub struct Input {
    pub struct_size: u32,
    pub count: u32,
    pub events: *const InputEvent,
    pub dropped: u64,
    pub text: Text,
}

#[repr(C)]
pub struct FrameInput {
    pub struct_size: u32,
    pub reserved: u32,
    pub now_ns: u64,
    pub frame_index: u64,
    pub input: *const Input,
    pub window: *const Window,
}

#[repr(C)]
pub struct FrameRequest {
    pub struct_size: u32,
    pub action: u32,
    pub wake_ns: u64,
    pub exit_code: i32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Context {
    pub struct_size: u32,
    pub reserved: u32,
    pub args: Text,
    pub initial_window: *const Window,
    pub services: *const Resolver,
    pub scope: *mut c_void,
}

#[repr(C)]
pub struct Entry {
    pub abi: Abi,
    pub start: unsafe extern "C" fn(*mut c_void, *const Context) -> Status,
    pub frame: unsafe extern "C" fn(*mut c_void, *const FrameInput, *mut FrameRequest) -> Status,
    pub stop: unsafe extern "C" fn(*mut c_void),
}

#[repr(C)]
pub struct WindowCommand {
    pub struct_size: u32,
    pub kind: u32,
    pub title: Text,
    pub a: u32,
    pub b: u32,
}

#[repr(C)]
pub struct PlatformRun {
    pub struct_size: u32,
    pub reserved: u32,
    pub user: *mut c_void,
    pub now_ns: unsafe extern "C" fn() -> u64,
    pub begin: unsafe extern "C" fn(*mut c_void, *const Window) -> Status,
    pub on_frame:
        unsafe extern "C" fn(*mut c_void, *const Input, *const Window, *mut FrameRequest) -> Status,
    pub end: unsafe extern "C" fn(*mut c_void),
}

#[repr(C)]
pub struct Platform {
    pub abi: Abi,
    pub open: unsafe extern "C" fn(*mut c_void, Text) -> Status,
    pub run: unsafe extern "C" fn(*mut c_void, *const PlatformRun) -> Status,
    pub command: unsafe extern "C" fn(*mut c_void, *const WindowCommand) -> Status,
    pub close: unsafe extern "C" fn(*mut c_void),
}

#[repr(C)]
pub struct BackgroundTask {
    pub struct_size: u32,
    pub reserved: u32,
    pub run: unsafe extern "C" fn(
        *mut c_void,
        unsafe extern "C" fn(*const c_void) -> u32,
        *const c_void,
    ) -> Status,
    pub context: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BackgroundResult {
    pub ticket: u64,
    pub status: Status,
    pub reserved: u32,
}

#[repr(C)]
pub struct Jobs {
    pub abi: Abi,
    pub run_chunks: unsafe extern "C" fn(
        *mut c_void,
        u64,
        u64,
        unsafe extern "C" fn(*mut c_void, u64, u64),
        *mut c_void,
    ) -> Status,
    pub try_submit_background:
        unsafe extern "C" fn(*mut c_void, *const BackgroundTask, *mut u64) -> Status,
    pub poll_background:
        unsafe extern "C" fn(*mut c_void, *mut BackgroundResult, u32, *mut u32) -> Status,
}

#[repr(C)]
pub struct EngineApi {
    pub api_version: u32,
    pub struct_size: u32,
    owner: u64,
    host: *mut c_void,
    before_register: [*const c_void; 5],
    pub service_register: unsafe extern "C" fn(*mut Self, *const c_char, u32, *mut c_void) -> i32,
    after_register: [*const c_void; 3],
}

#[repr(C)]
pub struct PluginDesc {
    pub api_version: u32,
    pub struct_size: u32,
    pub name: *const c_char,
    pub version: u32,
    pub state_size: usize,
    pub deps: [*const c_char; 8],
    pub init: unsafe extern "C" fn(*mut EngineApi, *mut c_void) -> i32,
    pub update: unsafe extern "C" fn(*mut c_void, *mut c_void, f32) -> i32,
    pub shutdown: unsafe extern "C" fn(*mut c_void),
    pub on_reload: Option<unsafe extern "C" fn(*mut EngineApi, *mut c_void, *mut c_void) -> i32>,
    pub migrate: Option<unsafe extern "C" fn(*const c_void, u32, *mut c_void) -> i32>,
}

// SAFETY: the descriptor and its string pointers designate immutable static data.
unsafe impl Sync for PluginDesc {}

macro_rules! layout {
    ($ty:ty, $size:literal, $align:literal, $field:ident, $offset:literal) => {
        const _: () = {
            assert!(size_of::<$ty>() == $size);
            assert!(align_of::<$ty>() == $align);
            assert!(std::mem::offset_of!($ty, $field) == $offset);
        };
    };
}

layout!(Abi, 8, 4, version, 4);
layout!(Text, 16, 8, len, 8);
layout!(Service, 24, 8, scope, 16);
layout!(Resolver, 24, 8, resolve, 16);
layout!(Window, 48, 8, instance, 40);
layout!(InputEvent, 20, 4, b, 16);
layout!(Input, 40, 8, text, 24);
layout!(FrameInput, 40, 8, window, 32);
layout!(FrameRequest, 24, 8, reserved, 20);
layout!(Context, 48, 8, scope, 40);
layout!(Entry, 32, 8, stop, 24);
layout!(WindowCommand, 32, 8, b, 28);
layout!(PlatformRun, 48, 8, end, 40);
layout!(Platform, 40, 8, close, 32);
layout!(BackgroundTask, 24, 8, context, 16);
layout!(BackgroundResult, 16, 8, reserved, 12);
layout!(Jobs, 32, 8, poll_background, 24);
layout!(EngineApi, 96, 8, service_register, 64);
layout!(PluginDesc, 136, 8, init, 96);

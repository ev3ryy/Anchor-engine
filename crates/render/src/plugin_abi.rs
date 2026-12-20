#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_void};
use std::mem::size_of;
use std::path::PathBuf;

use crate::abi::Status;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LauncherAbi {
    pub struct_size: u32,
    pub version: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LauncherString {
    pub data: *const u8,
    pub len: u64,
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
        // SAFETY: the launcher borrows string bytes for the duration of the call/phase.
        Ok(unsafe { std::slice::from_raw_parts(self.data, self.len as usize) })
    }

    #[allow(dead_code)]
    pub unsafe fn path(self) -> Result<PathBuf, ()> {
        // SAFETY: string bytes are valid for the call and must be UTF-8.
        let bytes = unsafe { self.as_bytes() }?;
        let text = std::str::from_utf8(bytes).map_err(|_| ())?;
        Ok(PathBuf::from(text))
    }
}

#[repr(C)]
pub struct LauncherContext {
    pub struct_size: u32,
    pub reserved: u32,
    pub args: LauncherString,
    pub initial_window: *const c_void,
    pub services: *const LauncherResolver,
    pub scope: *mut c_void,
}

#[repr(C)]
pub struct LauncherService {
    pub ops: *const c_void,
    pub state: *mut c_void,
    pub scope: *mut c_void,
}

pub type LauncherFindFn = unsafe extern "C" fn(*mut c_void, LauncherString, *mut u32) -> Status;
pub type LauncherResolveFn = unsafe extern "C" fn(*mut c_void, u32, *mut LauncherService) -> Status;

#[repr(C)]
pub struct LauncherResolver {
    pub abi: LauncherAbi,
    pub find: LauncherFindFn,
    pub resolve: LauncherResolveFn,
}

pub type LauncherCancelledFn = unsafe extern "C" fn(*const c_void) -> u32;
pub type LauncherBackgroundFn =
    unsafe extern "C" fn(*mut c_void, LauncherCancelledFn, *const c_void) -> Status;

#[repr(C)]
pub struct LauncherBackgroundTask {
    pub struct_size: u32,
    pub reserved: u32,
    pub run: LauncherBackgroundFn,
    pub context: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LauncherBackgroundResult {
    pub ticket: u64,
    pub status: Status,
    pub reserved: u32,
}

#[repr(C)]
pub struct LauncherJobs {
    pub abi: LauncherAbi,
    pub run_chunks: unsafe extern "C" fn(),
    pub try_submit_background: unsafe extern "C" fn(
        *mut c_void,
        *const LauncherBackgroundTask,
        *mut u64,
    ) -> Status,
    pub poll_background: unsafe extern "C" fn(
        *mut c_void,
        *mut LauncherBackgroundResult,
        u32,
        *mut u32,
    ) -> Status,
}

type LogFn = unsafe extern "C" fn(*mut EngineApi, u32, *const c_char, *const c_char);
type ProfZoneFn = unsafe extern "C" fn(*mut EngineApi, *const c_char) -> u16;
type EventRegisterFn =
    unsafe extern "C" fn(*mut EngineApi, *const c_char, usize) -> *mut c_void;
type EventSubscribeFn =
    unsafe extern "C" fn(*mut EngineApi, *mut c_void, *const c_void, *mut c_void) -> i32;
type EventPostFn = unsafe extern "C" fn(*mut EngineApi, *mut c_void, *mut c_void, *const c_void);
type ServiceRegisterFn =
    unsafe extern "C" fn(*mut EngineApi, *const c_char, u32, *mut c_void) -> i32;
type ServiceRefFn =
    unsafe extern "C" fn(*mut EngineApi, *const c_char, u32, *mut c_void) -> i32;
type JobSubmitFn = unsafe extern "C" fn(*mut EngineApi, *const c_void, *const c_void, usize) -> i32;
type JobCancelledFn = unsafe extern "C" fn(*mut EngineApi) -> i32;

#[repr(C)]
pub struct EngineApi {
    pub api_version: u32,
    pub struct_size: u32,
    pub owner: u64,
    pub host: *mut c_void,
    pub log: LogFn,
    pub prof_zone_id: ProfZoneFn,
    pub event_register: EventRegisterFn,
    pub event_subscribe: EventSubscribeFn,
    pub event_post: EventPostFn,
    pub service_register: ServiceRegisterFn,
    pub service_ref: ServiceRefFn,
    pub job_submit: JobSubmitFn,
    pub job_cancelled: JobCancelledFn,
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

const _: () = {
    assert!(size_of::<LauncherAbi>() == 8);
    assert!(size_of::<LauncherString>() == 16);
    assert!(std::mem::offset_of!(LauncherString, len) == 8);
    assert!(size_of::<LauncherContext>() == 48);
    assert!(std::mem::offset_of!(LauncherContext, scope) == 40);
    assert!(size_of::<LauncherService>() == 24);
    assert!(std::mem::offset_of!(LauncherService, scope) == 16);
    assert!(size_of::<LauncherResolver>() == 24);
    assert!(std::mem::offset_of!(LauncherResolver, resolve) == 16);
    assert!(size_of::<LauncherBackgroundTask>() == 24);
    assert!(std::mem::offset_of!(LauncherBackgroundTask, context) == 16);
    assert!(size_of::<LauncherBackgroundResult>() == 16);
    assert!(std::mem::offset_of!(LauncherBackgroundResult, reserved) == 12);
    assert!(size_of::<LauncherJobs>() == 32);
    assert!(std::mem::offset_of!(LauncherJobs, poll_background) == 24);
    assert!(size_of::<EngineApi>() == 96);
    assert!(std::mem::offset_of!(EngineApi, service_register) == 64);
    assert!(size_of::<PluginDesc>() == 136);
    assert!(std::mem::offset_of!(PluginDesc, init) == 96);
};

//! `physics` plugin descriptor for the c-engine launcher.

use std::ffi::{c_char, c_void};
use std::mem::size_of;
use std::ptr::null_mut;

use crate::abi::{SERVICE_NAME, VERSION};
use crate::service::{ANCHOR_PHYSICS_VTABLE, PhysicsServiceRoot};

const API_VERSION: u32 = 1;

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
struct EngineApi {
    api_version: u32,
    struct_size: u32,
    owner: u64,
    host: *mut c_void,
    log: LogFn,
    prof_zone_id: ProfZoneFn,
    event_register: EventRegisterFn,
    event_subscribe: EventSubscribeFn,
    event_post: EventPostFn,
    service_register: ServiceRegisterFn,
    service_ref: ServiceRefFn,
    job_submit: JobSubmitFn,
    job_cancelled: JobCancelledFn,
}

#[repr(C)]
pub struct PluginDesc {
    api_version: u32,
    struct_size: u32,
    name: *const c_char,
    version: u32,
    state_size: usize,
    deps: [*const c_char; 8],
    init: unsafe extern "C" fn(*mut EngineApi, *mut c_void) -> i32,
    update: unsafe extern "C" fn(*mut c_void, *mut c_void, f32) -> i32,
    shutdown: unsafe extern "C" fn(*mut c_void),
    on_reload: Option<unsafe extern "C" fn(*mut EngineApi, *mut c_void, *mut c_void) -> i32>,
    migrate: Option<unsafe extern "C" fn(*const c_void, u32, *mut c_void) -> i32>,
}

// SAFETY: the descriptor and its string pointers designate immutable static data.
unsafe impl Sync for PluginDesc {}

#[repr(C)]
struct PluginState {
    // Must stay first: the physics vtable receives this pointer as `void* state` and casts it to
    // PhysicsServiceRoot.
    root: PhysicsServiceRoot,
    api: *mut EngineApi,
}

const _: () = {
    assert!(size_of::<EngineApi>() == 96);
    assert!(std::mem::offset_of!(EngineApi, service_register) == 64);
    assert!(size_of::<PluginDesc>() == 136);
    assert!(std::mem::offset_of!(PluginDesc, init) == 96);
    assert!(size_of::<PluginState>() == 16);
    assert!(std::mem::offset_of!(PluginState, root) == 0);
    assert!(std::mem::offset_of!(PluginState, api) == 8);
};

unsafe extern "C" fn plugin_init(api: *mut EngineApi, state: *mut c_void) -> i32 {
    if api.is_null() || state.is_null() {
        return 0;
    }
    // SAFETY: c-engine passes the versioned API table and zeroed host state.
    let api_ref = unsafe { &*api };
    if api_ref.api_version != API_VERSION || api_ref.struct_size < size_of::<EngineApi>() as u32 {
        return 0;
    }
    // SAFETY: the host allocated state_size zeroed bytes for PluginState.
    let state_ref = unsafe { &mut *state.cast::<PluginState>() };
    if !state_ref.root.backend.is_null() {
        return 0;
    }
    state_ref.api = api;
    // SAFETY: the vtable is a static immutable table.
    let status = unsafe {
        (api_ref.service_register)(
            api,
            SERVICE_NAME.as_ptr(),
            VERSION,
            std::ptr::from_ref(&ANCHOR_PHYSICS_VTABLE).cast_mut().cast(),
        )
    };
    i32::from(status != 0)
}

unsafe extern "C" fn plugin_update(_: *mut c_void, _: *mut c_void, _: f32) -> i32 {
    1
}

unsafe extern "C" fn plugin_shutdown(state: *mut c_void) {
    if state.is_null() {
        return;
    }
    // SAFETY: state is the host-allocated provider root.
    let state_ref = unsafe { &mut *state.cast::<PluginState>() };
    state_ref.api = null_mut();
    if !state_ref.root.backend.is_null() {
        // SAFETY: backend came from Box::into_raw in open_world and is cleared here.
        unsafe { drop(Box::from_raw(state_ref.root.backend)) };
        state_ref.root.backend = null_mut();
    }
    #[cfg(feature = "alloc-metrics")]
    profile::write_plugin_allocation_report("physics");
}

static DESC: PluginDesc = PluginDesc {
    api_version: API_VERSION,
    struct_size: size_of::<PluginDesc>() as u32,
    name: c"physics".as_ptr(),
    version: 1,
    state_size: size_of::<PluginState>(),
    deps: [std::ptr::null(); 8],
    init: plugin_init,
    update: plugin_update,
    shutdown: plugin_shutdown,
    on_reload: None,
    migrate: None,
};

#[unsafe(export_name = "plugin_get_desc_physics")]
pub extern "C" fn plugin_get_desc() -> *const PluginDesc {
    &DESC
}

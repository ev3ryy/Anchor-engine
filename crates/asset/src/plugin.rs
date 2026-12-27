//! `asset` plugin descriptor for the c-engine launcher.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use crate::abi::{OK, SERVICE_NAME, TOOLS_SERVICE_NAME, VERSION};
use crate::plugin_abi::{EngineApi, LauncherContext, PluginDesc};
use crate::service::{
    ANCHOR_ASSET_TOOLS_VTABLE, ANCHOR_ASSET_VTABLE, AssetBackend, AssetServiceRoot,
};
use crate::abi::Status;

const API_VERSION: u32 = 1;

#[repr(C)]
pub struct PluginState {
    // Must stay first: both vtables receive this pointer as `void* state` and cast it to
    // AssetServiceRoot.
    pub root: AssetServiceRoot,
    pub api: *mut EngineApi,
}

const _: () = {
    assert!(size_of::<PluginState>() == 40);
    assert!(std::mem::offset_of!(PluginState, root) == 0);
    assert!(std::mem::offset_of!(PluginState, api) == 32);
    assert!(std::mem::align_of::<PluginState>() == 8);
};

// SAFETY: the descriptor and its string pointers designate immutable static data.
unsafe impl Sync for PluginDesc {}

unsafe extern "C" fn plugin_init(api: *mut EngineApi, state: *mut c_void) -> i32 {
    if api.is_null() || state.is_null() {
        return 0;
    }
    // SAFETY: c-engine passes the versioned API table and zeroed host state.
    let api_ref = unsafe { &*api };
    if api_ref.api_version != API_VERSION
        || api_ref.struct_size < size_of::<EngineApi>() as u32
    {
        return 0;
    }
    // SAFETY: the host allocated state_size zeroed bytes for PluginState.
    let state_ref = unsafe { &mut *state.cast::<PluginState>() };
    if !state_ref.root.backend.is_null() {
        return 0;
    }
    state_ref.api = api;
    let backend = Box::into_raw(Box::new(AssetBackend::default()));
    state_ref.root = AssetServiceRoot {
        backend,
        resolver: std::ptr::null(),
        scope: std::ptr::null_mut(),
        jobs_binding: 0,
        reserved: 0,
    };
    // SAFETY: both vtables are immutable static tables.
    let asset_ok = unsafe {
        (api_ref.service_register)(
            api,
            SERVICE_NAME.as_ptr(),
            VERSION,
            std::ptr::from_ref(&ANCHOR_ASSET_VTABLE).cast_mut().cast(),
        )
    };
    if asset_ok == 0 {
        // SAFETY: backend was allocated above and no service references it yet.
        unsafe {
            drop(Box::from_raw(state_ref.root.backend));
        }
        state_ref.root.backend = null_mut();
        return 0;
    }
    // SAFETY: same as asset registration; tools table is another immutable static table.
    let tools_ok = unsafe {
        (api_ref.service_register)(
            api,
            TOOLS_SERVICE_NAME.as_ptr(),
            VERSION,
            std::ptr::from_ref(&ANCHOR_ASSET_TOOLS_VTABLE).cast_mut().cast(),
        )
    };
    if tools_ok == 0 {
        // SAFETY: asset service will be rolled back by the registry; release our backend.
        unsafe {
            drop(Box::from_raw(state_ref.root.backend));
        }
        state_ref.root.backend = null_mut();
        return 0;
    }
    1
}

unsafe extern "C" fn plugin_update(_: *mut c_void, _: *mut c_void, _: f32) -> i32 {
    1
}

unsafe extern "C" fn plugin_shutdown(state: *mut c_void) {
    if state.is_null() {
        return;
    }
    // SAFETY: state is the host-allocated provider root; all launcher jobs were drained first.
    let state_ref = unsafe { &mut *state.cast::<PluginState>() };
    if !state_ref.root.backend.is_null() {
        // SAFETY: backend came from Box::into_raw in plugin_init and is cleared here.
        unsafe {
            drop(Box::from_raw(state_ref.root.backend));
        }
        state_ref.root.backend = null_mut();
    }
    state_ref.api = null_mut();
    #[cfg(feature = "alloc-metrics")]
    profile::write_plugin_allocation_report("asset");
}

/// Optional launcher hook: gives the provider its own scope so it can resolve `launcher.jobs`.
#[unsafe(export_name = "plugin_launcher_bind_asset")]
pub unsafe extern "C" fn plugin_launcher_bind(
    state: *mut c_void,
    context: *const LauncherContext,
) -> Status {
    if state.is_null() || context.is_null() {
        return crate::abi::INVALID;
    }
    // SAFETY: the launcher borrows the context for this call.
    let context = unsafe { &*context };
    if context.struct_size < size_of::<LauncherContext>() as u32 {
        return crate::abi::INVALID;
    }
    // SAFETY: state is PluginState whose first field is AssetServiceRoot.
    let root = unsafe { &mut *state.cast::<AssetServiceRoot>() };
    if root.backend.is_null() {
        return crate::abi::UNAVAILABLE;
    }
    root.resolver = context.services;
    root.scope = context.scope;
    root.jobs_binding = 0;
    root.reserved = 0;
    OK
}

static DESC: PluginDesc = PluginDesc {
    api_version: API_VERSION,
    struct_size: size_of::<PluginDesc>() as u32,
    name: c"asset".as_ptr(),
    version: 1,
    state_size: size_of::<PluginState>(),
    deps: [std::ptr::null(); 8],
    init: plugin_init,
    update: plugin_update,
    shutdown: plugin_shutdown,
    on_reload: None,
    migrate: None,
};

#[unsafe(export_name = "plugin_get_desc_asset")]
pub extern "C" fn plugin_get_desc() -> *const PluginDesc {
    &DESC
}

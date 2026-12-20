use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{self, null_mut};

use crate::abi::*;
use crate::backend::Backend;

/// Root state owned by the provider. The plugin stores it as its first field (offset zero), and
/// the in-process Rust adapter allocates the same layout, so one vtable serves both.
#[repr(C)]
pub struct PhysicsServiceRoot {
    pub backend: *mut Backend,
}

pub fn vtable() -> &'static AnchorPhysics {
    &ANCHOR_PHYSICS_VTABLE
}

fn guard(run: impl FnOnce() -> Status) -> Status {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(status) => status,
        Err(_) => ERROR,
    }
}

unsafe fn root<'a>(state: *mut c_void) -> Result<&'a PhysicsServiceRoot, Status> {
    if state.is_null() {
        return Err(INVALID);
    }
    // SAFETY: the caller passes the provider root state whose first field is PhysicsServiceRoot.
    Ok(unsafe { &*state.cast::<PhysicsServiceRoot>() })
}

unsafe fn backend<'a>(state: *mut c_void) -> Result<&'a mut Backend, Status> {
    let root = unsafe { root(state) }?;
    if root.backend.is_null() {
        return Err(UNAVAILABLE);
    }
    // SAFETY: the root owns this heap Backend while open; only the engine thread calls the service.
    Ok(unsafe { &mut *root.backend })
}

unsafe extern "C" fn open_world(
    state: *mut c_void,
    config: *const AnchorPhysicsWorldConfig,
    capacity: *const AnchorPhysicsCapacity,
) -> Status {
    guard(|| {
        if state.is_null() || config.is_null() || capacity.is_null() {
            return INVALID;
        }
        // SAFETY: the calls borrows the provider root and the caller-owned config structs.
        let root = match unsafe { root(state) } {
            Ok(root) => root,
            Err(status) => return status,
        };
        if !root.backend.is_null() {
            return ERROR;
        }
        // SAFETY: config is a live pointer for this call.
        let config = unsafe { &*config };
        // SAFETY: capacity is a live pointer for this call.
        let capacity = unsafe { &*capacity };
        if config.struct_size < size_of::<AnchorPhysicsWorldConfig>() as u32
            || capacity.struct_size < size_of::<AnchorPhysicsCapacity>() as u32
        {
            return INVALID;
        }
        match Backend::new(config, capacity) {
            Ok(backend) => {
                // SAFETY: the root is exclusively owned by the provider and currently closed.
                unsafe {
                    (*state.cast::<PhysicsServiceRoot>()).backend = Box::into_raw(Box::new(backend));
                }
                OK
            }
            Err(_) => ERROR,
        }
    })
}

unsafe extern "C" fn reset_world(state: *mut c_void) -> Status {
    guard(|| match unsafe { backend(state) } {
        Ok(backend) => {
            backend.reset_world();
            OK
        }
        Err(status) => status,
    })
}

unsafe extern "C" fn close_world(state: *mut c_void) -> Status {
    guard(|| {
        if state.is_null() {
            return INVALID;
        }
        // SAFETY: state is the provider root; the caller is the engine thread.
        let root = unsafe { &mut *state.cast::<PhysicsServiceRoot>() };
        if root.backend.is_null() {
            return OK;
        }
        // SAFETY: the pointer came from Box::into_raw in open_world and is cleared here.
        unsafe { drop(Box::from_raw(root.backend)) };
        root.backend = null_mut();
        OK
    })
}

unsafe extern "C" fn configure(state: *mut c_void, settings: *const AnchorPhysicsSettings) -> Status {
    guard(|| {
        if settings.is_null() {
            return INVALID;
        }
        // SAFETY: settings is a live pointer for this call.
        let settings = unsafe { &*settings };
        if settings.struct_size < size_of::<AnchorPhysicsSettings>() as u32 {
            return INVALID;
        }
        match unsafe { backend(state) } {
            Ok(backend) => match backend.configure(settings) {
                Ok(()) => OK,
                Err(crate::Error::Invalid(_)) => INVALID,
                Err(_) => ERROR,
            },
            Err(status) => status,
        }
    })
}

unsafe extern "C" fn get_stats(state: *mut c_void, out: *mut AnchorPhysicsStats) -> Status {
    guard(|| {
        if out.is_null() {
            return INVALID;
        }
        // SAFETY: out is a writable caller allocation for this call.
        let out = unsafe { &mut *out };
        if out.struct_size < size_of::<AnchorPhysicsStats>() as u32 {
            return INVALID;
        }
        match unsafe { backend(state) } {
            Ok(backend) => {
                backend.stats(out);
                OK
            }
            Err(status) => status,
        }
    })
}

unsafe extern "C" fn apply_body_delta(
    state: *mut c_void,
    removals: *const u64,
    removal_count: u32,
    upserts: *const AnchorPhysicsBody,
    upsert_count: u32,
) -> Status {
    guard(|| {
        if (removal_count != 0 && removals.is_null()) || (upsert_count != 0 && upserts.is_null()) {
            return INVALID;
        }
        // SAFETY: count-zero may carry a null pointer; otherwise the caller borrows the arrays.
        let removal_slice = if removal_count == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(removals, removal_count as usize) }
        };
        // SAFETY: same as removals.
        let upsert_slice = if upsert_count == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(upserts, upsert_count as usize) }
        };
        match unsafe { backend(state) } {
            Ok(backend) => match backend.apply_body_delta(removal_slice, upsert_slice) {
                Ok(()) => OK,
                Err(crate::Error::Invalid(_)) => INVALID,
                Err(_) => ERROR,
            },
            Err(status) => status,
        }
    })
}

unsafe extern "C" fn query_batch(
    state: *mut c_void,
    requests: *const AnchorPhysicsQuery,
    request_count: u32,
    out_hits: *mut AnchorPhysicsHit,
    hit_capacity: u32,
    out_hit_count: *mut u32,
) -> Status {
    guard(|| {
        if out_hit_count.is_null()
            || (request_count != 0 && requests.is_null())
            || (hit_capacity != 0 && out_hits.is_null())
        {
            return INVALID;
        }
        // SAFETY: count-zero may carry a null pointer; otherwise the caller borrows the array.
        let request_slice = if request_count == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(requests, request_count as usize) }
        };
        // SAFETY: out_hits is a writable caller buffer of hit_capacity entries.
        let hit_slice = if hit_capacity == 0 {
            &mut [][..]
        } else {
            unsafe { std::slice::from_raw_parts_mut(out_hits, hit_capacity as usize) }
        };
        match unsafe { backend(state) } {
            Ok(backend) => match backend.query_batch(request_slice, hit_slice) {
                Ok(output) => {
                    // SAFETY: validated non-null above; this call owns the out parameter.
                    unsafe { *out_hit_count = output.hit_count };
                    if output.overflow { OVERFLOW } else { OK }
                }
                Err(crate::Error::Invalid(_)) => INVALID,
                Err(_) => ERROR,
            },
            Err(status) => status,
        }
    })
}

unsafe extern "C" fn step(
    state: *mut c_void,
    tick: u64,
    commands: *const AnchorPhysicsCommand,
    command_count: u32,
    out_poses: *mut AnchorPhysicsPose,
    pose_capacity: u32,
    out_pose_count: *mut u32,
    out_contacts: *mut AnchorPhysicsContact,
    contact_capacity: u32,
    out_contact_count: *mut u32,
) -> Status {
    guard(|| {
        if out_pose_count.is_null()
            || out_contact_count.is_null()
            || (command_count != 0 && commands.is_null())
            || (pose_capacity != 0 && out_poses.is_null())
            || (contact_capacity != 0 && out_contacts.is_null())
        {
            return INVALID;
        }
        // SAFETY: count-zero may carry a null pointer; otherwise the caller borrows the array.
        let command_slice = if command_count == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(commands, command_count as usize) }
        };
        // SAFETY: out_poses is a writable caller buffer of pose_capacity entries.
        let pose_slice = if pose_capacity == 0 {
            &mut [][..]
        } else {
            unsafe { std::slice::from_raw_parts_mut(out_poses, pose_capacity as usize) }
        };
        // SAFETY: out_contacts is a writable caller buffer of contact_capacity entries.
        let contact_slice = if contact_capacity == 0 {
            &mut [][..]
        } else {
            unsafe { std::slice::from_raw_parts_mut(out_contacts, contact_capacity as usize) }
        };
        match unsafe { backend(state) } {
            Ok(backend) => match backend.step(tick, command_slice, pose_slice, contact_slice) {
                Ok(output) => {
                    // SAFETY: both out parameters were validated non-null above.
                    unsafe {
                        *out_pose_count = output.pose_count;
                        *out_contact_count = output.contact_count;
                    }
                    if output.overflow { OVERFLOW } else { OK }
                }
                Err(crate::Error::Invalid(_)) => INVALID,
                Err(_) => ERROR,
            },
            Err(status) => status,
        }
    })
}

pub static ANCHOR_PHYSICS_VTABLE: AnchorPhysics = AnchorPhysics {
    struct_size: size_of::<AnchorPhysics>() as u32,
    version: VERSION,
    open_world,
    reset_world,
    close_world,
    configure,
    get_stats,
    apply_body_delta,
    query_batch,
    step,
};

/// Allocate a standalone provider root for the in-process Rust adapter.
pub(crate) fn allocate_root() -> *mut PhysicsServiceRoot {
    Box::into_raw(Box::new(PhysicsServiceRoot {
        backend: ptr::null_mut(),
    }))
}

/// Free a root created by [`allocate_root`]. The world must be closed first.
pub(crate) unsafe fn free_root(root: *mut PhysicsServiceRoot) {
    // SAFETY: root came from Box::into_raw in allocate_root and is not used afterwards.
    unsafe { drop(Box::from_raw(root)) };
}

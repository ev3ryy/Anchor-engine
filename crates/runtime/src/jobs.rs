//! Minimal client for the launcher-owned `launcher.jobs/v1` service.
//!
//! The binding ID is kept, never the resolved context pointer: every call resolves the provider
//! through the session resolver, as the `ops + state` contract requires.

use std::ffi::c_void;
use std::mem::size_of;

const OK: i32 = 0;
const VERSION: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct LauncherAbi {
    struct_size: u32,
    version: u32,
}

#[repr(C)]
struct LauncherService {
    ops: *const c_void,
    state: *mut c_void,
    scope: *mut c_void,
}

pub type ChunkFn = unsafe extern "C" fn(*mut c_void, u64, u64);
type ResolveFn = unsafe extern "C" fn(*mut c_void, u32, *mut LauncherService) -> i32;

#[repr(C)]
struct LauncherResolver {
    abi: LauncherAbi,
    find: *const c_void,
    resolve: ResolveFn,
}

#[repr(C)]
struct LauncherJobsV1 {
    abi: LauncherAbi,
    run_chunks: unsafe extern "C" fn(*mut c_void, u64, u64, ChunkFn, *mut c_void) -> i32,
    try_submit_background: *const c_void,
    poll_background: *const c_void,
}

const _: () = {
    assert!(size_of::<LauncherAbi>() == 8);
    assert!(size_of::<LauncherService>() == 24);
    assert!(size_of::<LauncherResolver>() == 24);
    assert!(size_of::<LauncherJobsV1>() == 32);
};

pub struct JobsService {
    resolver: *const LauncherResolver,
    scope: *mut c_void,
    binding: u32,
}

impl JobsService {
    /// # Safety
    /// `resolver` and `scope` must stay borrowed for the provider's whole session.
    pub unsafe fn new(resolver: *const c_void, scope: *mut c_void, binding: u32) -> Self {
        Self {
            resolver: resolver.cast(),
            scope,
            binding,
        }
    }

    /// Runs the caller's disjoint-range callback over the frame job pool.
    ///
    /// Returns `Ok(())` after every range ran synchronously (the launcher may still choose its
    /// small-input sequential path). Errors leave the work with the caller, which falls back to
    /// its sequential path.
    pub fn run_chunks(
        &self,
        count: u64,
        item_size: u64,
        callback: ChunkFn,
        context: *mut c_void,
    ) -> Result<(), i32> {
        if self.resolver.is_null() || self.scope.is_null() || self.binding == 0 {
            return Err(3);
        }
        // SAFETY: the resolver/scope were borrowed from the live launch context.
        let resolver = unsafe { &*self.resolver };
        if resolver.abi.version != VERSION
            || resolver.abi.struct_size < size_of::<LauncherResolver>() as u32
        {
            return Err(2);
        }
        let mut service = LauncherService {
            ops: std::ptr::null(),
            state: std::ptr::null_mut(),
            scope: std::ptr::null_mut(),
        };
        // SAFETY: the binding was returned by this resolver for this scope.
        let status = unsafe { (resolver.resolve)(self.scope, self.binding, &mut service) };
        if status != OK || service.ops.is_null() || service.state.is_null() {
            return Err(if status == OK { 2 } else { status });
        }
        // SAFETY: every launcher.jobs table begins with LauncherAbi and has LauncherJobs layout.
        let abi = unsafe { &*service.ops.cast::<LauncherAbi>() };
        if abi.version != VERSION || abi.struct_size < size_of::<LauncherJobsV1>() as u32 {
            return Err(2);
        }
        let table = unsafe { &*service.ops.cast::<LauncherJobsV1>() };
        // SAFETY: context is caller-owned and valid through the synchronous call.
        let status = unsafe { (table.run_chunks)(service.state, count, item_size, callback, context) };
        if status == OK { Ok(()) } else { Err(status) }
    }
}

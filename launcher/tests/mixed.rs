mod abi;

use std::ffi::c_void;
use std::ptr::{self, null};
use std::sync::atomic::{AtomicBool, Ordering};

use abi::*;

#[repr(C)]
struct Counter {
    abi: Abi,
    add: unsafe extern "C" fn(*mut c_void, u64) -> u64,
    stress_alloc: unsafe extern "C" fn(*mut c_void),
}

const _: () = {
    assert!(size_of::<Counter>() == 24);
    assert!(std::mem::offset_of!(Counter, stress_alloc) == 16);
};

struct Gate {
    running: AtomicBool,
}

const ITEMS: usize = 8192;
const BACKGROUND_CAPACITY: u32 = 64;
const WAIT: u32 = 1;
const EXIT: u32 = 2;

#[repr(C)]
struct State {
    services: *const Resolver,
    scope: *mut c_void,
    jobs: u32,
    provider: u32,
    platform: u32,
    gate: *mut Gate,
    quick_ticket: u64,
    first_held_ticket: u64,
    wake_ns: u64,
    fail_frame: bool,
    chunks_complete: bool,
    values: [u32; ITEMS],
}

fn check(status: Status) -> Result<(), Status> {
    if status == OK { Ok(()) } else { Err(status) }
}

unsafe fn binding(resolver: &Resolver, scope: *mut c_void, name: &[u8]) -> Result<u32, Status> {
    let mut id = 0;
    // SAFETY: the resolver and scope came from the active launch context.
    check(unsafe { (resolver.find)(scope, Text::from_bytes(name), &mut id) })?;
    Ok(id)
}

unsafe fn resolve(resolver: &Resolver, scope: *mut c_void, id: u32) -> Result<Service, Status> {
    let mut service = Service {
        ops: null(),
        state: ptr::null_mut(),
        scope: ptr::null_mut(),
    };
    // SAFETY: this is a live scope and service ID; service is a writable out parameter.
    check(unsafe { (resolver.resolve)(scope, id, &mut service) })?;
    Ok(service)
}

unsafe extern "C" fn start(opaque: *mut c_void, context: *const Context) -> Status {
    // SAFETY: the host passes the aligned State storage and borrows the launch context for start.
    let result = unsafe {
        (|| -> Result<(), Status> {
            let context = &*context;
            let args = if context.args.len == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(context.args.data, context.args.len as usize)
            };
            if (*context.initial_window).width_px != 640 {
                return Err(ERROR);
            }
            let gate = Box::new(Gate {
                running: AtomicBool::new(false),
            });
            if args == b"fail-start" {
                drop(gate);
                println!("mixed: cleaned partial start");
                return Err(ERROR);
            }
            let resolver = &*context.services;
            let provider = binding(resolver, context.scope, b"counter")?;
            let platform = binding(resolver, context.scope, b"window")?;
            let jobs = binding(resolver, context.scope, b"launcher.jobs")?;
            let counter = resolve(resolver, context.scope, provider)?;
            if (*counter.ops.cast::<Abi>()).struct_size != size_of::<Counter>() as u32 {
                return Err(INVALID);
            }
            let ops = &*counter.ops.cast::<Counter>();
            if counter.state.is_null() || (ops.add)(counter.state, 2) != 42 {
                return Err(ERROR);
            }
            let job_service = resolve(resolver, context.scope, jobs)?;
            let job_ops = &*job_service.ops.cast::<Jobs>();
            let task = BackgroundTask {
                struct_size: size_of::<BackgroundTask>() as u32,
                reserved: 0,
                run: quick,
                context: ptr::null_mut(),
            };
            let mut ticket = 0;
            if (job_ops.try_submit_background)(job_service.state, &task, &mut ticket) != UNAVAILABLE
            {
                return Err(ERROR);
            }
            opaque.cast::<State>().write(State {
                services: resolver,
                scope: context.scope,
                jobs,
                provider,
                platform,
                gate: Box::into_raw(gate),
                quick_ticket: 0,
                first_held_ticket: 0,
                wake_ns: 0,
                fail_frame: args == b"fail-frame",
                chunks_complete: false,
                values: [0; ITEMS],
            });
            println!("mixed: start");
            Ok(())
        })()
    };
    result.err().unwrap_or(OK)
}

unsafe extern "C" fn quick(
    _: *mut c_void,
    _: unsafe extern "C" fn(*const c_void) -> u32,
    _: *const c_void,
) -> Status {
    OK
}

unsafe extern "C" fn hold(
    context: *mut c_void,
    cancelled: unsafe extern "C" fn(*const c_void) -> u32,
    token: *const c_void,
) -> Status {
    // SAFETY: the owner keeps this atomic gate alive through the launcher drain.
    let gate = unsafe { &*context.cast::<Gate>() };
    gate.running.store(true, Ordering::Release);
    // SAFETY: the token is valid for the duration of this callback.
    while unsafe { cancelled(token) } == 0 {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    CANCELLED
}

unsafe extern "C" fn write_range(context: *mut c_void, begin: u64, end: u64) {
    for i in begin..end {
        // SAFETY: the launcher assigns disjoint ranges inside the borrowed output array.
        unsafe { context.cast::<u32>().add(i as usize).write(i as u32 + 1) };
    }
}

const EMPTY: BackgroundResult = BackgroundResult {
    ticket: 0,
    status: 0,
    reserved: 0,
};

unsafe extern "C" fn frame(
    opaque: *mut c_void,
    input: *const FrameInput,
    out: *mut FrameRequest,
) -> Status {
    // SAFETY: start initialized State; input, output and all resolved tables are borrowed for this frame.
    let result = unsafe {
        (|| -> Result<(), Status> {
            let state = &mut *opaque.cast::<State>();
            let input = &*input;
            let out = &mut *out;
            let services = &*state.services;
            let service = resolve(services, state.scope, state.jobs)?;
            let jobs = &*service.ops.cast::<Jobs>();
            let counter = resolve(services, state.scope, state.provider)?;
            if input.frame_index == 0 {
                let packet = &*input.input;
                if packet.count != 2
                    || packet.dropped != 0
                    || (*packet.events).code != u32::from(b'A')
                    || (*packet.events.add(1)).kind != 10
                    || packet.text.len != 2
                    || std::slice::from_raw_parts(packet.text.data, 2) != "é".as_bytes()
                    || (*input.window).flags != 1
                {
                    return Err(ERROR);
                }
                let platform = resolve(services, state.scope, state.platform)?;
                let command = WindowCommand {
                    struct_size: size_of::<WindowCommand>() as u32,
                    kind: 4,
                    title: Text::from_bytes(b""),
                    a: 1,
                    b: 0,
                };
                check(((*platform.ops.cast::<Platform>()).command)(
                    platform.state,
                    &command,
                ))?;
                let task = BackgroundTask {
                    struct_size: size_of::<BackgroundTask>() as u32,
                    reserved: 0,
                    run: quick,
                    context: ptr::null_mut(),
                };
                check((jobs.try_submit_background)(
                    service.state,
                    &task,
                    &mut state.quick_ticket,
                ))?;
                state.wake_ns = input.now_ns + 5_000_000;
                out.action = WAIT;
                out.wake_ns = state.wake_ns;
                return Ok(());
            }
            if input.now_ns < state.wake_ns || input.now_ns - state.wake_ns > 5_000_000_000 {
                return Err(ERROR);
            }

            if state.first_held_ticket == 0 {
                let other = resolve(services, counter.scope, state.jobs)?;
                let mut result = EMPTY;
                let mut count = 0;
                check((jobs.poll_background)(
                    other.state,
                    &mut result,
                    1,
                    &mut count,
                ))?;
                if count != 0 {
                    return Err(ERROR);
                }
                check((jobs.poll_background)(
                    service.state,
                    &mut result,
                    1,
                    &mut count,
                ))?;
                if count == 0 {
                    return Ok(());
                }
                if result.ticket != state.quick_ticket || result.status != OK {
                    return Err(ERROR);
                }

                let task = BackgroundTask {
                    struct_size: size_of::<BackgroundTask>() as u32,
                    reserved: 0,
                    run: hold,
                    context: state.gate.cast(),
                };
                let mut ticket = 0;
                for _ in 0..BACKGROUND_CAPACITY {
                    check((jobs.try_submit_background)(
                        service.state,
                        &task,
                        &mut ticket,
                    ))?;
                    if state.first_held_ticket == 0 {
                        state.first_held_ticket = ticket;
                    }
                }
                let mut refused_ticket = 0;
                if (jobs.try_submit_background)(service.state, &task, &mut refused_ticket)
                    != QUEUE_FULL
                    || refused_ticket != 0
                {
                    return Err(ERROR);
                }
            }
            if !(*state.gate).running.load(Ordering::Acquire) || (*input.window).width_px != 960 {
                return Ok(());
            }

            let ops = &*counter.ops.cast::<Counter>();
            (ops.stress_alloc)(counter.state);
            check((jobs.run_chunks)(
                service.state,
                ITEMS as u64,
                size_of::<u32>() as u64,
                write_range,
                state.values.as_mut_ptr().cast(),
            ))?;
            if state
                .values
                .iter()
                .copied()
                .enumerate()
                .any(|(i, value)| value != i as u32 + 1)
                || (ops.add)(counter.state, 8) != 50
            {
                return Err(ERROR);
            }
            state.chunks_complete = true;
            println!("mixed: CPU group finished with background job held");
            if state.fail_frame {
                return Err(ERROR);
            }
            out.action = EXIT;
            Ok(())
        })()
    };
    result.err().unwrap_or(OK)
}

unsafe extern "C" fn stop(opaque: *mut c_void) {
    // SAFETY: start initialized State and the launcher has drained both pools before stop.
    unsafe {
        let state = &mut *opaque.cast::<State>();
        drop(Box::from_raw(state.gate));
        state.gate = ptr::null_mut();
        if !state.chunks_complete {
            return;
        }
        let Ok(service) = resolve(&*state.services, state.scope, state.jobs) else {
            return;
        };
        let jobs = &*service.ops.cast::<Jobs>();
        let mut seen = 0u64;
        loop {
            let mut results = [EMPTY; 7];
            let mut count = 0;
            if (jobs.poll_background)(
                service.state,
                results.as_mut_ptr(),
                results.len() as u32,
                &mut count,
            ) != OK
            {
                return;
            }
            if count == 0 {
                break;
            }
            for result in results.iter().take(count as usize) {
                let Some(index) = result.ticket.checked_sub(state.first_held_ticket) else {
                    return;
                };
                if index >= u64::from(BACKGROUND_CAPACITY) || result.status != CANCELLED {
                    return;
                }
                let bit = 1 << index;
                if seen & bit != 0 {
                    return;
                }
                seen |= bit;
            }
        }
        if seen == u64::MAX {
            println!("mixed: stop collected 64 cancellations");
        }
    }
}

static ENTRY: Entry = Entry {
    abi: Abi::v1::<Entry>(),
    start,
    frame,
    stop,
};

unsafe extern "C" fn init(api: *mut EngineApi, _: *mut c_void) -> i32 {
    // SAFETY: c-engine initialized the versioned API table and retains it through shutdown.
    unsafe {
        ((*api).service_register)(
            api,
            c"launcher.entry".as_ptr(),
            VERSION,
            ptr::from_ref(&ENTRY).cast_mut().cast(),
        )
    }
}

unsafe extern "C" fn update(_: *mut c_void, _: *mut c_void, _: f32) -> i32 {
    1
}
unsafe extern "C" fn shutdown(_: *mut c_void) {
    println!("mixed: shutdown");
}

static DESC: PluginDesc = PluginDesc {
    api_version: 1,
    struct_size: size_of::<PluginDesc>() as u32,
    name: c"mixed-entry".as_ptr(),
    version: 1,
    state_size: size_of::<State>(),
    deps: [
        c"stateful".as_ptr(),
        c"test-platform".as_ptr(),
        null(),
        null(),
        null(),
        null(),
        null(),
        null(),
    ],
    init,
    update,
    shutdown,
    on_reload: None,
    migrate: None,
};

#[cfg_attr(launcher_static, unsafe(export_name = "launcher_test_rust_desc"))]
#[cfg_attr(not(launcher_static), unsafe(no_mangle))]
extern "C" fn plugin_get_desc() -> *const PluginDesc {
    &DESC
}

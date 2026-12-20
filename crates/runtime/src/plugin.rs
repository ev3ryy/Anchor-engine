#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::ptr::{self, null, null_mut};

use crate::client::{WindowInfo, WindowRequest};
use crate::frame_packet::FramePrepMode;
use crate::{InputEvent, Runtime, ingest_batch, scene_io};

const ABI_VERSION: u32 = 1;
const OK: i32 = 0;
const ERROR: i32 = 1;
const INVALID: i32 = 2;
const UNAVAILABLE: i32 = 3;

const FRAME_NEXT: u32 = 0;
const FRAME_EXIT: u32 = 2;

const WINDOW_FOCUSED: u32 = 1;
const WINDOW_COMMAND_CURSOR: u32 = 3;

type Status = i32;

#[repr(C)]
struct LauncherAbi {
    struct_size: u32,
    version: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LauncherString {
    data: *const u8,
    len: u64,
}

impl LauncherString {
    fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr(),
            len: bytes.len() as u64,
        }
    }

    unsafe fn as_bytes(self) -> Result<&'static [u8], ()> {
        if self.len == 2305843009213693952 || self.len > isize::MAX as u64 {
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

    unsafe fn path(self) -> Result<PathBuf, ()> {
        let bytes = unsafe { self.as_bytes() }?;
        let text = std::str::from_utf8(bytes).map_err(|_| ())?;
        Ok(PathBuf::from(text))
    }
}

#[repr(C)]
struct LauncherContext {
    struct_size: u32,
    reserved: u32,
    args: LauncherString,
    initial_window: *const LauncherWindow,
    services: *const LauncherResolver,
    scope: *mut c_void,
}

#[repr(C)]
struct LauncherWindow {
    struct_size: u32,
    surface_kind: u32,
    width_px: u32,
    height_px: u32,
    dpi: u32,
    flags: u32,
    generation: u64,
    window: *mut c_void,
    instance: *mut c_void,
}

#[repr(C)]
struct LauncherInputEvent {
    kind: u32,
    device: u32,
    code: u32,
    a: i32,
    b: i32,
}

#[repr(C)]
struct LauncherInput {
    struct_size: u32,
    count: u32,
    events: *const LauncherInputEvent,
    dropped: u64,
    text: LauncherString,
}

#[repr(C)]
struct LauncherFrameInput {
    struct_size: u32,
    reserved: u32,
    now_ns: u64,
    frame_index: u64,
    input: *const LauncherInput,
    window: *const LauncherWindow,
}

#[repr(C)]
struct LauncherFrameRequest {
    struct_size: u32,
    action: u32,
    wake_ns: u64,
    exit_code: i32,
    reserved: u32,
}

#[repr(C)]
struct LauncherService {
    ops: *const c_void,
    state: *mut c_void,
    scope: *mut c_void,
}

#[repr(C)]
struct LauncherResolver {
    abi: LauncherAbi,
    find: unsafe extern "C" fn(*mut c_void, LauncherString, *mut u32) -> Status,
    resolve: unsafe extern "C" fn(*mut c_void, u32, *mut LauncherService) -> Status,
}

#[repr(C)]
struct LauncherEntry {
    abi: LauncherAbi,
    start: unsafe extern "C" fn(*mut c_void, *const LauncherContext) -> Status,
    frame: unsafe extern "C" fn(
        *mut c_void,
        *const LauncherFrameInput,
        *mut LauncherFrameRequest,
    ) -> Status,
    stop: unsafe extern "C" fn(*mut c_void),
}

#[repr(C)]
struct LauncherWindowCommand {
    struct_size: u32,
    kind: u32,
    title: LauncherString,
    a: u32,
    b: u32,
}

#[repr(C)]
struct LauncherPlatformVtable {
    abi: LauncherAbi,
    open: *const c_void,
    run: *const c_void,
    command: unsafe extern "C" fn(*mut c_void, *const LauncherWindowCommand) -> Status,
    close: *const c_void,
}

#[repr(C)]
struct AnchorRay {
    struct_size: u32,
    reserved: u32,
    origin: [f32; 3],
    direction: [f32; 3],
    max_distance: f32,
}

#[repr(C)]
struct AnchorRayHit {
    struct_size: u32,
    entity_index: u32,
    entity_generation: u32,
    distance: f32,
}

#[repr(C)]
struct AnchorSceneVtable {
    struct_size: u32,
    version: u32,
    open_scene: unsafe extern "C" fn(*mut c_void, LauncherString) -> Status,
    save_scene: unsafe extern "C" fn(*mut c_void, LauncherString) -> Status,
    read_snapshot: unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void) -> Status,
    read_changes: unsafe extern "C" fn(*mut c_void, u64, *mut c_void) -> Status,
    apply_edits: unsafe extern "C" fn(*mut c_void, u64, *const c_void, u64, *mut c_void) -> Status,
    pick_ray: unsafe extern "C" fn(*mut c_void, *const AnchorRay, *mut AnchorRayHit) -> Status,
    set_playback: unsafe extern "C" fn(*mut c_void, u32) -> Status,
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

const _: () = {
    assert!(size_of::<LauncherAbi>() == 8);
    assert!(size_of::<LauncherString>() == 16);
    assert!(std::mem::offset_of!(LauncherString, len) == 8);
    assert!(size_of::<LauncherContext>() == 48);
    assert!(std::mem::offset_of!(LauncherContext, scope) == 40);
    assert!(size_of::<LauncherWindow>() == 48);
    assert!(std::mem::offset_of!(LauncherWindow, instance) == 40);
    assert!(size_of::<LauncherInputEvent>() == 20);
    assert!(std::mem::offset_of!(LauncherInputEvent, b) == 16);
    assert!(size_of::<LauncherInput>() == 40);
    assert!(std::mem::offset_of!(LauncherInput, text) == 24);
    assert!(size_of::<LauncherFrameInput>() == 40);
    assert!(std::mem::offset_of!(LauncherFrameInput, window) == 32);
    assert!(size_of::<LauncherFrameRequest>() == 24);
    assert!(std::mem::offset_of!(LauncherFrameRequest, reserved) == 20);
    assert!(size_of::<LauncherEntry>() == 32);
    assert!(std::mem::offset_of!(LauncherEntry, stop) == 24);
    assert!(size_of::<LauncherService>() == 24);
    assert!(std::mem::offset_of!(LauncherService, scope) == 16);
    assert!(size_of::<LauncherResolver>() == 24);
    assert!(std::mem::offset_of!(LauncherResolver, resolve) == 16);
    assert!(size_of::<EngineApi>() == 96);
    assert!(std::mem::offset_of!(EngineApi, service_register) == 64);
    assert!(size_of::<PluginDesc>() == 136);
    assert!(std::mem::offset_of!(PluginDesc, init) == 96);
    assert!(size_of::<AnchorSceneVtable>() == 64);
    assert!(size_of::<AnchorRay>() == 36);
    assert!(size_of::<AnchorRayHit>() == 16);
    assert!(size_of::<LauncherWindowCommand>() == 32);
    assert!(size_of::<LauncherPlatformVtable>() == 40);
    assert!(size_of::<PluginState>() == 40);
};

#[repr(C)]
struct PluginState {
    api: *mut EngineApi,
    handle: *mut Headless,
    jobs_binding: u32,
    reserved: u32,
    resolver: *const LauncherResolver,
    scope: *mut c_void,
}

struct Headless {
    runtime: Runtime<game::Empty>,
    max_frames: Option<u64>,
    max_ticks: Option<u64>,
    frames: u64,
    ticks: u64,
    last_now_ns: Option<u64>,
    project: String,
    state_hash: bool,
    deterministic: bool,
    asset_report: bool,
    render_report: bool,
    resolver: *const LauncherResolver,
    scope: *mut c_void,
    platform_binding: u32,
    input_dropped_reported: bool,
}

impl Headless {
    fn send_window_request(&mut self) {
        let request = self.runtime.take_window_request();
        let Some(request) = request else {
            return;
        };
        if self.platform_binding == 0 || self.resolver.is_null() || self.scope.is_null() {
            return;
        }
        // SAFETY: resolver and scope are borrowed for the whole session.
        let resolver = unsafe { &*self.resolver };
        let binding = self.platform_binding;
        let mut service = LauncherService {
            ops: null(),
            state: null_mut(),
            scope: null_mut(),
        };
        // SAFETY: binding and service are valid for this call.
        let status = unsafe { (resolver.resolve)(self.scope, binding, &mut service) };
        if status != OK || service.ops.is_null() || service.state.is_null() {
            return;
        }
        // SAFETY: every launcher.platform table begins with LauncherAbi and has the v1 layout.
        let abi = unsafe { &*service.ops.cast::<LauncherAbi>() };
        if abi.version != ABI_VERSION || abi.struct_size < size_of::<LauncherPlatformVtable>() as u32
        {
            return;
        }
        let platform = unsafe { &*service.ops.cast::<LauncherPlatformVtable>() };
        let (visible, locked) = match request {
            WindowRequest::Cursor { visible, locked } => (visible, locked),
        };
        let command = LauncherWindowCommand {
            struct_size: size_of::<LauncherWindowCommand>() as u32,
            kind: WINDOW_COMMAND_CURSOR,
            title: LauncherString::from_bytes(&[]),
            a: u32::from(visible),
            b: u32::from(locked),
        };
        // SAFETY: service.state and command are valid for the call.
        let _ = unsafe { (platform.command)(service.state, &command) };
    }
}

#[derive(Default)]
struct Options {
    project: Option<PathBuf>,
    max_frames: Option<u64>,
    max_ticks: Option<u64>,
    state_hash: bool,
    deterministic: bool,
    asset_report: bool,
    render_report: bool,
    frame_prep: FramePrepMode,
}

fn split_args(args: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for ch in args.chars() {
        match quote {
            Some(open) => {
                if ch == open {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    started = true;
                }
                ch if ch.is_whitespace() => {
                    if started {
                        tokens.push(std::mem::take(&mut current));
                        started = false;
                    }
                }
                ch => {
                    current.push(ch);
                    started = true;
                }
            },
        }
    }
    if quote.is_some() {
        return Err("unterminated quote in arguments".to_string());
    }
    if started {
        tokens.push(current);
    }
    Ok(tokens)
}

fn parse_options(args: &str) -> Result<Options, String> {
    let mut options = Options::default();
    let tokens = split_args(args)?;
    let mut tokens = tokens.iter();
    while let Some(token) = tokens.next() {
        match token.as_str() {
            "--game" | "--editor" | "--headless" => {}
            "--state-hash" => options.state_hash = true,
            "--deterministic" => options.deterministic = true,
            "--asset-report" => options.asset_report = true,
            "--render-report" => options.render_report = true,
            "--frame-prep" => {
                let value = tokens
                    .next()
                    .ok_or_else(|| "--frame-prep requires auto, serial or jobs".to_string())?;
                options.frame_prep = match value.as_str() {
                    "auto" => FramePrepMode::Auto,
                    "serial" => FramePrepMode::Serial,
                    "jobs" => FramePrepMode::Jobs,
                    _ => return Err(format!("invalid --frame-prep value '{value}'")),
                };
            }
            "--project" => {
                let path = tokens
                    .next()
                    .ok_or_else(|| "--project requires a path".to_string())?;
                options.project = Some(PathBuf::from(path));
            }
            "--frames" | "--max-frames" | "--headless-frames" => {
                let value = tokens
                    .next()
                    .ok_or_else(|| format!("{token} requires a count"))?;
                let count = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid {token} value '{value}'"))?;
                if count == 0 {
                    return Err(format!("{token} must be positive"));
                }
                options.max_frames = Some(count);
            }
            "--ticks" => {
                let value = tokens
                    .next()
                    .ok_or_else(|| "--ticks requires a count".to_string())?;
                let count = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --ticks value '{value}'"))?;
                if count == 0 {
                    return Err("--ticks must be positive".to_string());
                }
                options.max_ticks = Some(count);
            }
            other if !other.starts_with('-') => {
                options.project = Some(PathBuf::from(other));
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    if options.project.is_none() {
        return Err("a project path is required".to_string());
    }
    if options.max_frames.is_none()
        && let Ok(value) = std::env::var("ANCHOR_HEADLESS_FRAMES")
        && let Ok(count) = value.parse::<u64>()
        && count > 0
    {
        options.max_frames = Some(count);
    }
    Ok(options)
}

fn state_from<'a>(opaque: *mut c_void) -> Result<&'a mut PluginState, Status> {
    if opaque.is_null() {
        return Err(INVALID);
    }
    // SAFETY: the launcher passes the provider state pointer it allocated for this plugin.
    Ok(unsafe { &mut *opaque.cast::<PluginState>() })
}

fn handle_from<'a>(opaque: *mut c_void) -> Result<&'a mut Headless, Status> {
    let state = state_from(opaque)?;
    if state.handle.is_null() {
        return Err(UNAVAILABLE);
    }
    // SAFETY: handle is owned by this plugin state until stop or shutdown clears it.
    Ok(unsafe { &mut *state.handle })
}

unsafe fn bind_physics(
    context: &LauncherContext,
) -> Result<Option<physics::Physics>, Status> {
    if context.services.is_null() || context.scope.is_null() {
        return Err(INVALID);
    }
    // SAFETY: services and scope are borrowed from the live launch context for the session.
    let resolver = unsafe { &*context.services };
    let mut binding = 0u32;
    // SAFETY: resolver and scope are live; binding is a writable out parameter.
    let status = unsafe {
        (resolver.find)(
            context.scope,
            LauncherString::from_bytes(b"physics"),
            &mut binding,
        )
    };
    if status == UNAVAILABLE {
        return Ok(None);
    }
    if status != OK || binding == 0 {
        return Err(if status == OK { INVALID } else { status });
    }
    let mut service = LauncherService {
        ops: null(),
        state: null_mut(),
        scope: null_mut(),
    };
    // SAFETY: binding was returned by find for this scope; service is writable.
    let status = unsafe { (resolver.resolve)(context.scope, binding, &mut service) };
    if status != OK || service.ops.is_null() || service.state.is_null() {
        return Err(if status == OK { INVALID } else { status });
    }
    // SAFETY: the provider root stays live for the whole plugin session; the returned Physics
    // closes its world in Drop while both plugins are still loaded.
    match unsafe {
        physics::Physics::open_service(
            service.ops,
            service.state,
            &physics::PhysicsSettings::default(),
        )
    } {
        Ok(physics) => Ok(Some(physics)),
        Err(err) => {
            eprintln!("runtime: physics service rejected: {err}");
            Err(ERROR)
        }
    }
}

fn absorb(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x100_0000_01b3);
    }
}

fn state_hash(runtime: &Runtime<game::Empty>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for entity in runtime.scene.live_entities() {
        absorb(&mut hash, &entity.packed().to_le_bytes());
        if let Ok(local) = runtime.scene.local(entity) {
            for value in [
                local.translation.x,
                local.translation.y,
                local.translation.z,
                local.rotation.x,
                local.rotation.y,
                local.rotation.z,
                local.rotation.w,
                local.scale.x,
                local.scale.y,
                local.scale.z,
            ] {
                absorb(&mut hash, &value.to_bits().to_le_bytes());
            }
        }
    }
    if let Some(physics) = runtime.physics.as_ref() {
        absorb(&mut hash, &(physics.body_count() as u64).to_le_bytes());
        absorb(&mut hash, &(physics.character_count() as u64).to_le_bytes());
        for (entity, _) in runtime.scene.iter::<scene::Character>() {
            if let Some(pose) = physics.character_pose(entity) {
                for value in [
                    pose.position.x,
                    pose.position.y,
                    pose.position.z,
                    f32::from(pose.on_ground),
                ] {
                    absorb(&mut hash, &value.to_bits().to_le_bytes());
                }
            }
        }
        for contact in physics.contacts() {
            absorb(&mut hash, &contact.a.packed().to_le_bytes());
            absorb(&mut hash, &contact.b.packed().to_le_bytes());
            absorb(&mut hash, &[u8::from(contact.began), u8::from(contact.sensor)]);
        }
    }
    hash
}

unsafe fn find_role(
    context: &LauncherContext,
    role: &[u8],
) -> Result<Option<u32>, Status> {
    if context.services.is_null() || context.scope.is_null() {
        return Err(INVALID);
    }
    // SAFETY: services and scope are borrowed from the live launch context for the session.
    let resolver = unsafe { &*context.services };
    let mut binding = 0u32;
    // SAFETY: resolver and scope are live; binding is a writable out parameter.
    let status = unsafe {
        (resolver.find)(
            context.scope,
            LauncherString::from_bytes(role),
            &mut binding,
        )
    };
    match status {
        OK if binding != 0 => Ok(Some(binding)),
        OK => Err(INVALID),
        UNAVAILABLE => Ok(None),
        other => Err(other),
    }
}

unsafe fn bind_render(
    context: &LauncherContext,
) -> Result<Option<render::runtime::RenderService>, Status> {
    let Some(binding) = (unsafe { find_role(context, b"render") })? else {
        return Ok(None);
    };
    if context.services.is_null() || context.scope.is_null() {
        return Err(INVALID);
    }
    // SAFETY: services and scope are borrowed from the live launch context for the session.
    let resolver = unsafe { &*context.services };
    let mut service = LauncherService {
        ops: null(),
        state: null_mut(),
        scope: null_mut(),
    };
    // SAFETY: binding was returned by find for this scope; service is writable.
    let status = unsafe { (resolver.resolve)(context.scope, binding, &mut service) };
    if status != OK || service.ops.is_null() || service.state.is_null() {
        return Err(if status == OK { INVALID } else { status });
    }
    // SAFETY: the provider root stays live while runtime is stopped before module unload.
    match unsafe { render::runtime::RenderService::open_service(service.ops, service.state) } {
        Ok(service) => Ok(Some(service)),
        Err(status) => {
            eprintln!("runtime: render service rejected");
            Err(status)
        }
    }
}

unsafe fn bind_jobs(
    state: &mut PluginState,
    context: &LauncherContext,
) -> Result<(), Status> {
    if context.services.is_null() {
        return Err(INVALID);
    }
    // SAFETY: services and scope are borrowed from the live launch context for the session.
    let resolver = unsafe { &*context.services };
    if context.scope.is_null() {
        return Err(INVALID);
    }
    let mut binding = 0u32;
    // SAFETY: resolver and scope are live; binding is a writable out parameter.
    let status = unsafe { (resolver.find)(context.scope, LauncherString::from_bytes(b"launcher.jobs"), &mut binding) };
    if status != OK || binding == 0 {
        return Err(if status == OK { INVALID } else { status });
    }
    let mut service = LauncherService {
        ops: null(),
        state: null_mut(),
        scope: null_mut(),
    };
    // SAFETY: binding was just returned by find for this scope; service is writable.
    let status = unsafe { (resolver.resolve)(context.scope, binding, &mut service) };
    if status != OK || service.ops.is_null() {
        return Err(if status == OK { INVALID } else { status });
    }
    // SAFETY: every launcher.jobs table begins with LauncherAbi.
    let abi = unsafe { &*service.ops.cast::<LauncherAbi>() };
    if abi.struct_size < size_of::<LauncherAbi>() as u32 || abi.version != ABI_VERSION {
        return Err(INVALID);
    }
    state.jobs_binding = binding;
    state.resolver = context.services;
    state.scope = context.scope;
    Ok(())
}

unsafe fn bind_asset(
    context: &LauncherContext,
) -> Result<Option<asset::runtime::AssetService>, Status> {
    if context.services.is_null() || context.scope.is_null() {
        return Err(INVALID);
    }
    // SAFETY: services and scope are borrowed from the live launch context for the session.
    let resolver = unsafe { &*context.services };
    let mut binding = 0u32;
    // SAFETY: resolver and scope are live; binding is a writable out parameter.
    let status = unsafe {
        (resolver.find)(
            context.scope,
            LauncherString::from_bytes(b"asset"),
            &mut binding,
        )
    };
    if status == UNAVAILABLE {
        return Ok(None);
    }
    if status != OK || binding == 0 {
        return Err(if status == OK { INVALID } else { status });
    }
    let mut service = LauncherService {
        ops: null(),
        state: null_mut(),
        scope: null_mut(),
    };
    // SAFETY: binding was returned by find for this scope; service is writable.
    let status = unsafe { (resolver.resolve)(context.scope, binding, &mut service) };
    if status != OK || service.ops.is_null() || service.state.is_null() {
        return Err(if status == OK { INVALID } else { status });
    }
    // SAFETY: the provider root stays live while runtime is stopped before module unload.
    match unsafe { asset::runtime::AssetService::open_service(service.ops, service.state) } {
        Ok(service) => Ok(Some(service)),
        Err(status) => {
            eprintln!("runtime: asset service rejected");
            Err(status)
        }
    }
}

unsafe extern "C" fn entry_start(
    opaque: *mut c_void,
    context: *const LauncherContext,
) -> Status {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() {
            return INVALID;
        }
        // SAFETY: the launcher borrows the launch context for the duration of start.
        let context = unsafe { &*context };
        if context.struct_size < size_of::<LauncherContext>() as u32 {
            return INVALID;
        }
        let state = match state_from(opaque) {
            Ok(state) => state,
            Err(status) => return status,
        };
        if !state.handle.is_null() {
            return INVALID;
        }
        if let Err(status) = unsafe { bind_jobs(state, context) } {
            return status;
        }
        let external_physics = match unsafe { bind_physics(context) } {
            Ok(physics) => physics,
            Err(status) => return status,
        };
        let external_asset = match unsafe { bind_asset(context) } {
            Ok(asset) => asset,
            Err(status) => return status,
        };
        let external_render = match unsafe { bind_render(context) } {
            Ok(render) => render,
            Err(status) => return status,
        };
        let jobs_service = if state.jobs_binding != 0 {
            Some(unsafe {
                crate::jobs::JobsService::new(
                    context.services.cast(),
                    context.scope,
                    state.jobs_binding,
                )
            })
        } else {
            None
        };
        let platform_binding = match unsafe { find_role(context, b"window") } {
            Ok(binding) => binding,
            Err(status) => return status,
        }
        .or_else(|| match unsafe { find_role(context, b"platform") } {
            Ok(binding) => binding,
            Err(_) => None,
        })
        .unwrap_or(0);
        let args = match unsafe { context.args.as_bytes() } {
            Ok(bytes) => match std::str::from_utf8(bytes) {
                Ok(text) => text.to_string(),
                Err(_) => return INVALID,
            },
            Err(()) => return INVALID,
        };
        let options = match parse_options(&args) {
            Ok(options) => options,
            Err(message) => {
                eprintln!("runtime: {message}");
                return ERROR;
            }
        };
        let project_path = options.project.as_deref().unwrap_or_else(|| std::path::Path::new(""));
        let mut runtime = Runtime::new_with_physics(game::Empty, true, external_physics)
            .with_asset(external_asset)
            .with_render(external_render)
            .with_jobs(jobs_service);
        runtime.set_frame_prep_mode(options.frame_prep);
        if runtime.render.is_some() && !context.initial_window.is_null() {
            // SAFETY: the launcher borrows the initial window state for start.
            let window = unsafe { &*context.initial_window };
            if window.struct_size < size_of::<LauncherWindow>() as u32 {
                return INVALID;
            }
            if window.surface_kind != 0 {
                let surface = render::AnchorRenderSurface {
                    struct_size: size_of::<render::AnchorRenderSurface>() as u32,
                    kind: window.surface_kind,
                    width_px: window.width_px,
                    height_px: window.height_px,
                    dpi: window.dpi,
                    reserved: 0,
                    generation: window.generation,
                    window: window.window,
                    instance: window.instance,
                };
                if let Err(message) =
                    runtime.open_render(&surface, &render::RenderSettings::default())
                {
                    eprintln!("runtime: {message}");
                    return ERROR;
                }
            }
        }
        if let Err(message) = runtime.init_project() {
            eprintln!("runtime: project init failed: {message}");
            return ERROR;
        }
        let activated = match runtime.open_project_file(project_path) {
            Ok(activated) => activated,
            Err(message) => {
                eprintln!("runtime: failed to open project {}: {message}", project_path.display());
                return ERROR;
            }
        };
        if let Some(message) = runtime.set_playback(crate::PlaybackState::Playing, game::Capture::default()) {
            eprintln!("runtime: failed to start scripts: {message}");
            return ERROR;
        }
        runtime.request_cursor_grab();
        let resolver = state.resolver;
        let scope = state.scope;
        let handle = Box::new(Headless {
            runtime,
            max_frames: options.max_frames,
            max_ticks: options.max_ticks,
            frames: 0,
            ticks: 0,
            last_now_ns: None,
            project: activated.name,
            state_hash: options.state_hash,
            deterministic: options.deterministic,
            asset_report: options.asset_report,
            render_report: options.render_report,
            resolver,
            scope,
            platform_binding,
            input_dropped_reported: false,
        });
        state.handle = Box::into_raw(handle);
        OK
    }));
    match result {
        Ok(status) => status,
        Err(_) => {
            eprintln!("runtime: panic during start");
            ERROR
        }
    }
}

unsafe extern "C" fn entry_frame(
    opaque: *mut c_void,
    input: *const LauncherFrameInput,
    out: *mut LauncherFrameRequest,
) -> Status {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if input.is_null() || out.is_null() {
            return INVALID;
        }
        // SAFETY: the launcher borrows input and out for the call.
        let input = unsafe { &*input };
        // SAFETY: out is a writable FrameRequest owned by the caller.
        let out = unsafe { &mut *out };
        if input.struct_size < size_of::<LauncherFrameInput>() as u32 {
            return INVALID;
        }
        *out = LauncherFrameRequest {
            struct_size: size_of::<LauncherFrameRequest>() as u32,
            action: FRAME_NEXT,
            wake_ns: 0,
            exit_code: 0,
            reserved: 0,
        };
        let handle = match handle_from(opaque) {
            Ok(handle) => handle,
            Err(status) => return status,
        };
        let dt_ns = if handle.deterministic {
            crate::TICK_INTERVAL_NS / 16
        } else {
            handle
                .last_now_ns
                .map_or(0, |previous| input.now_ns.saturating_sub(previous))
        };
        handle.last_now_ns = Some(input.now_ns);

        let mut focused = None;
        let mut window_info = WindowInfo::default();
        let mut closed = false;
        if !input.window.is_null() {
            // SAFETY: the platform borrows the live window state for the frame.
            let window = unsafe { &*input.window };
            if window.struct_size < size_of::<LauncherWindow>() as u32 {
                return INVALID;
            }
            window_info = WindowInfo {
                surface_kind: window.surface_kind,
                width_px: window.width_px,
                height_px: window.height_px,
                dpi: window.dpi,
                flags: window.flags,
                generation: window.generation,
            };
            closed = window_info.closed();
            if window.surface_kind != 0 {
                focused = Some(window.flags & WINDOW_FOCUSED != 0);
            }
        }
        if closed {
            out.action = FRAME_EXIT;
            out.exit_code = 0;
            return OK;
        }
        let mut events = Vec::new();
        let mut dropped = 0u64;
        if !input.input.is_null() {
            // SAFETY: the launcher borrows the input packet for the frame.
            let packet = unsafe { &*input.input };
            if packet.struct_size < size_of::<LauncherInput>() as u32 {
                return INVALID;
            }
            if packet.count != 0 && packet.events.is_null() {
                return INVALID;
            }
            // SAFETY: count events were provided by the platform for this frame.
            let raw = if packet.count == 0 {
                &[][..]
            } else {
                unsafe { std::slice::from_raw_parts(packet.events, packet.count as usize) }
            };
            events.reserve(raw.len());
            for event in raw {
                events.push(InputEvent {
                    kind: event.kind,
                    device: event.device,
                    code: event.code,
                    a: event.a,
                    b: event.b,
                });
            }
            dropped = packet.dropped;
        }
        let stats = ingest_batch(&mut handle.runtime.input, &events, dropped, focused);
        if stats.dropped > 0 && !handle.input_dropped_reported {
            eprintln!("runtime: input queue dropped {} event(s)", stats.dropped);
            handle.input_dropped_reported = true;
        }
        if window_info.has_surface() {
            handle.runtime.game_input(focused.unwrap_or(false));
            handle.send_window_request();
        }
        let report = handle
            .runtime
            .simulate_frame(dt_ns, game::Capture::default());
        handle.runtime.end_input_frame();
        if window_info.has_surface() {
            if let Err(message) = handle.runtime.render_frame(&window_info) {
                eprintln!("runtime: {message}");
                return ERROR;
            }
            handle.send_window_request();
        }
        handle.frames = handle.frames.saturating_add(1);
        handle.ticks = handle.ticks.saturating_add(u64::from(report.ticks));
        for message in report.messages {
            eprintln!("runtime: {message}");
        }
        let _ = &handle.project;
        let done_frames = handle
            .max_frames
            .is_some_and(|limit| handle.frames >= limit);
        let done_ticks = handle
            .max_ticks
            .is_some_and(|limit| handle.ticks >= limit);
        if done_frames || done_ticks {
            out.action = FRAME_EXIT;
            out.exit_code = 0;
            out.wake_ns = 0;
        } else {
            out.action = FRAME_NEXT;
        }
        OK
    }));
    match result {
        Ok(status) => status,
        Err(_) => {
            eprintln!("runtime: panic during frame");
            ERROR
        }
    }
}

unsafe extern "C" fn entry_stop(opaque: *mut c_void) {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let Ok(state) = state_from(opaque) else {
            return;
        };
        if !state.handle.is_null() {
            // SAFETY: handle was allocated with Box::into_raw in start and is cleared here.
            let handle = unsafe { Box::from_raw(state.handle) };
            if handle.state_hash {
                println!("runtime state {:016x}", state_hash(&handle.runtime));
            }
            if handle.asset_report {
                println!(
                    "runtime assets: {} loaded, {} failed",
                    handle.runtime.asset_ready, handle.runtime.asset_failed
                );
            }
            if handle.render_report
                && let Some(report) = handle.runtime.render_report()
            {
                println!(
                    "runtime render: frames {} draws {} batches {} streaming {} textures {} meshes {} materials {} prep_jobs {} prep_serial {} queued {}",
                    report.frames,
                    report.draws,
                    report.batches,
                    report.streaming,
                    report.textures,
                    report.meshes,
                    report.materials,
                    report.prep_jobs_frames,
                    report.prep_serial_frames,
                    report.queued_completions,
                );
            }
            drop(handle);
            state.handle = null_mut();
        }
    }));
    if result.is_err() {
        eprintln!("runtime: panic during stop");
    }
}

static ENTRY: LauncherEntry = LauncherEntry {
    abi: LauncherAbi {
        struct_size: size_of::<LauncherEntry>() as u32,
        version: ABI_VERSION,
    },
    start: entry_start,
    frame: entry_frame,
    stop: entry_stop,
};

unsafe extern "C" fn scene_open(opaque: *mut c_void, source: LauncherString) -> Status {
    let Ok(handle) = handle_from(opaque) else {
        return UNAVAILABLE;
    };
    let Ok(path) = (unsafe { source.path() }) else {
        return INVALID;
    };
    match handle.runtime.open_scene_at(path) {
        Ok(_) => OK,
        Err(err) => {
            eprintln!("runtime: open scene failed: {err}");
            ERROR
        }
    }
}

unsafe extern "C" fn scene_save(opaque: *mut c_void, target: LauncherString) -> Status {
    let Ok(handle) = handle_from(opaque) else {
        return UNAVAILABLE;
    };
    let Ok(path) = (unsafe { target.path() }) else {
        return INVALID;
    };
    let runtime = &handle.runtime;
    match scene_io::write(
        &runtime.scene,
        &runtime.scene_guid,
        &path,
        &[],
        &[],
        &runtime.skyboxes,
        runtime.game_camera,
        runtime.loaded_document.as_ref(),
    ) {
        Ok(_) => OK,
        Err(err) => {
            eprintln!("runtime: save scene failed: {err}");
            ERROR
        }
    }
}

// temp hack: editor snapshot/change/edit/pick operations are wired to the runtime API in phase 6.
unsafe extern "C" fn scene_read_snapshot(
    _: *mut c_void,
    _: *const c_void,
    _: *mut c_void,
) -> Status {
    UNAVAILABLE
}

unsafe extern "C" fn scene_read_changes(_: *mut c_void, _: u64, _: *mut c_void) -> Status {
    UNAVAILABLE
}

unsafe extern "C" fn scene_apply_edits(
    _: *mut c_void,
    _: u64,
    _: *const c_void,
    _: u64,
    _: *mut c_void,
) -> Status {
    UNAVAILABLE
}

unsafe extern "C" fn scene_pick_ray(
    _: *mut c_void,
    _: *const AnchorRay,
    _: *mut AnchorRayHit,
) -> Status {
    UNAVAILABLE
}

unsafe extern "C" fn scene_set_playback(opaque: *mut c_void, mode: u32) -> Status {
    let Ok(handle) = handle_from(opaque) else {
        return UNAVAILABLE;
    };
    let state = match mode {
        0 => crate::PlaybackState::Stopped,
        1 => crate::PlaybackState::Playing,
        2 => crate::PlaybackState::Paused,
        _ => return INVALID,
    };
    match handle
        .runtime
        .set_playback(state, game::Capture::default())
    {
        None => OK,
        Some(err) => {
            eprintln!("runtime: playback failed: {err}");
            ERROR
        }
    }
}

static SCENE: AnchorSceneVtable = AnchorSceneVtable {
    struct_size: size_of::<AnchorSceneVtable>() as u32,
    version: ABI_VERSION,
    open_scene: scene_open,
    save_scene: scene_save,
    read_snapshot: scene_read_snapshot,
    read_changes: scene_read_changes,
    apply_edits: scene_apply_edits,
    pick_ray: scene_pick_ray,
    set_playback: scene_set_playback,
};

unsafe extern "C" fn plugin_init(api: *mut EngineApi, state: *mut c_void) -> i32 {
    if api.is_null() || state.is_null() {
        return 0;
    }
    // SAFETY: c-engine passes the versioned API table and zeroed host state.
    let api_ref = unsafe { &*api };
    if api_ref.api_version != ABI_VERSION
        || api_ref.struct_size < size_of::<EngineApi>() as u32
    {
        return 0;
    }
    // SAFETY: the host zeroed state_size bytes for this plugin's root layout.
    let state_ref = unsafe { &mut *state.cast::<PluginState>() };
    state_ref.api = api;
    // SAFETY: both vtable pointers designate immutable static tables.
    let entry_ok = unsafe {
        (api_ref.service_register)(
            api,
            c"launcher.entry".as_ptr(),
            ABI_VERSION,
            ptr::from_ref(&ENTRY).cast_mut().cast(),
        )
    };
    let scene_ok = unsafe {
        (api_ref.service_register)(
            api,
            c"anchor.scene".as_ptr(),
            ABI_VERSION,
            ptr::from_ref(&SCENE).cast_mut().cast(),
        )
    };
    if entry_ok == 0 || scene_ok == 0 {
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
    // SAFETY: state is the host-allocated provider root; any live handle is owned here.
    let state_ref = unsafe { &mut *state.cast::<PluginState>() };
    if !state_ref.handle.is_null() {
        // SAFETY: handle was allocated with Box::into_raw and not yet freed.
        unsafe { drop(Box::from_raw(state_ref.handle)) };
        state_ref.handle = null_mut();
    }
}

static DESC: PluginDesc = PluginDesc {
    api_version: ABI_VERSION,
    struct_size: size_of::<PluginDesc>() as u32,
    name: c"runtime".as_ptr(),
    version: 1,
    state_size: size_of::<PluginState>(),
    deps: [null(); 8],
    init: plugin_init,
    update: plugin_update,
    shutdown: plugin_shutdown,
    on_reload: None,
    migrate: None,
};

#[unsafe(export_name = "plugin_get_desc_runtime")]
pub extern "C" fn plugin_get_desc() -> *const PluginDesc {
    &DESC
}

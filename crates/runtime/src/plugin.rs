#![allow(non_camel_case_types)]
#![doc(hidden)]

#[cfg(panic = "abort")]
compile_error!(
    "runtime plugin requires panic=unwind so exported callbacks can contain project panics"
);

use std::ffi::{c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::ptr::{self, null, null_mut};

use crate::edit::{EditCommand, EditError};
use crate::editor_abi::{
    self, ACTION_ASSIGN_MATERIAL, ACTION_ASSIGN_SKYBOX, ACTION_ENGINE_SETTINGS, ACTION_IMPORT_FILES,
    ACTION_MATERIAL_EDITED, ACTION_OPEN_ASSET, ACTION_OPEN_PROJECT, ACTION_OPEN_SCENE, ACTION_PAUSE,
    ACTION_PLAY, ACTION_IMPORT_MODEL, ACTION_RECOOK_TEXTURE, ACTION_REFRESH_ASSETS, ACTION_RESTORE_MATERIALS,
    ACTION_REVEAL, ACTION_SAVE_SCENE, ACTION_SAVE_SCENE_AS, ACTION_STATUS, ACTION_STOP,
    AnchorEditor, AnchorEditorAction, AnchorEditorAsset, AnchorEditorAssetView, AnchorEditorConfig,
    AnchorEditorDiagnostics, AnchorEditorFailure, AnchorEditorFrame, AnchorEditorReport,
    AnchorEditorResult, AnchorEditorInput as EditorInputPacket, AnchorRenderDebugLine,
    LauncherInput as EditorLauncherInput, LauncherInputEvent as EditorInputEvent,
    LauncherString as EditorString,
};
use crate::prep::FramePrepMode;
use crate::window::WindowInfo;
#[cfg(feature = "render")]
use crate::window::WindowRequest;
use crate::scene_abi::{
    AnchorSceneChanges, AnchorSceneEdit, AnchorSceneEditResult, AnchorSceneSnapshot, SceneArena,
    decode_value, text,
};
use crate::{InputEvent, Runtime, ingest_batch, scene_io};

const ABI_VERSION: u32 = 1;
const OK: i32 = 0;
const ERROR: i32 = 1;
const INVALID: i32 = 2;
const UNAVAILABLE: i32 = 3;

const FRAME_NEXT: u32 = 0;
const FRAME_EXIT: u32 = 2;

const WINDOW_FOCUSED: u32 = 1;
#[cfg(feature = "render")]
const WINDOW_COMMAND_CURSOR: u32 = 3;

pub type Status = i32;

#[repr(C)]
struct LauncherAbi {
    struct_size: u32,
    version: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LauncherString {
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
pub struct LauncherContext {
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
pub struct LauncherFrameInput {
    struct_size: u32,
    reserved: u32,
    now_ns: u64,
    frame_index: u64,
    input: *const LauncherInput,
    window: *const LauncherWindow,
}

#[repr(C)]
pub struct LauncherFrameRequest {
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
pub struct LauncherEntry {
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
pub struct AnchorRay {
    struct_size: u32,
    reserved: u32,
    origin: [f32; 3],
    direction: [f32; 3],
    max_distance: f32,
}

#[repr(C)]
pub struct AnchorRayHit {
    struct_size: u32,
    entity_index: u32,
    entity_generation: u32,
    distance: f32,
}

#[repr(C)]
pub struct AnchorSceneVtable {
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
pub struct EngineApi {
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

const STATE_POISONED: u32 = 1 << 0;

#[repr(C)]
struct PluginState {
    api: *mut EngineApi,
    handle: *mut c_void,
    jobs_binding: u32,
    flags: u32,
    resolver: *const LauncherResolver,
    scope: *mut c_void,
}

impl PluginState {
    fn poisoned(&self) -> bool {
        self.flags & STATE_POISONED != 0
    }

    fn poison(&mut self) {
        self.flags |= STATE_POISONED;
    }
}

struct Headless<P: game::Project> {
    runtime: Runtime<P>,
    max_frames: Option<u64>,
    max_ticks: Option<u64>,
    frames: u64,
    ticks: u64,
    last_now_ns: Option<u64>,
    project: String,
    state_hash: bool,
    deterministic: bool,
    replay: Option<crate::replay::ReplaySession>,
    asset_report: bool,
    render_report: bool,
    metrics_path: Option<PathBuf>,
    fixed_dt_ns: Option<u64>,
    resolver: *const LauncherResolver,
    scope: *mut c_void,
    platform_binding: u32,
    input_dropped_reported: bool,
    scene_arena: SceneArena,
    edit_created: Vec<u64>,
    editor_binding: u32,
    editor_mode: bool,
    editor_opened: bool,
    editor_scratch: EditorScratch,
    input_events: Vec<InputEvent>,
    input_text: String,
}

struct ScratchStrings {
    boxes: Vec<Box<[u8]>>,
}

impl ScratchStrings {
    fn new() -> Self {
        Self { boxes: Vec::new() }
    }

    fn clear(&mut self) {
        self.boxes.clear();
    }

    fn put(&mut self, bytes: &[u8]) -> EditorString {
        if bytes.is_empty() {
            return EditorString {
                data: ptr::null(),
                len: 0,
            };
        }
        let boxed: Box<[u8]> = bytes.to_vec().into_boxed_slice();
        let data = boxed.as_ptr();
        let len = boxed.len() as u64;
        self.boxes.push(boxed);
        EditorString { data, len }
    }

    fn put_str(&mut self, text: &str) -> EditorString {
        self.put(text.as_bytes())
    }
}

struct EditorScratch {
    strings: ScratchStrings,
    assets: Vec<AnchorEditorAsset>,
    failures: Vec<AnchorEditorFailure>,
    console_strings: Vec<EditorString>,
    console_history: Vec<String>,
    debug_lines: Vec<AnchorRenderDebugLine>,
    input_events: Vec<EditorInputEvent>,
    results: Vec<AnchorEditorResult>,
    created: Vec<u64>,
    material_ids: Vec<scene::AssetId>,
    mesh_ids: Vec<scene::AssetId>,
    selection: Vec<scene::Entity>,
    status: String,
    reload_editor: bool,
}

impl EditorScratch {
    fn new() -> Self {
        Self {
            strings: ScratchStrings::new(),
            assets: Vec::new(),
            failures: Vec::new(),
            console_strings: Vec::new(),
            console_history: Vec::new(),
            debug_lines: Vec::new(),
            input_events: Vec::new(),
            results: Vec::new(),
            created: Vec::new(),
            material_ids: Vec::new(),
            mesh_ids: Vec::new(),
            selection: Vec::new(),
            status: String::new(),
            reload_editor: false,
        }
    }
}

impl<P: game::Project> Headless<P> {
    #[cfg(feature = "render")]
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
    replay: Option<PathBuf>,
    max_frames: Option<u64>,
    max_ticks: Option<u64>,
    state_hash: bool,
    deterministic: bool,
    asset_report: bool,
    render_report: bool,
    metrics: Option<PathBuf>,
    metrics_warmup: u64,
    fixed_dt_ns: Option<u64>,
    frame_prep: FramePrepMode,
    game: bool,
    editor: bool,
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
            "--game" => options.game = true,
            "--editor" => options.editor = true,
            "--headless" => {}
            "--state-hash" => options.state_hash = true,
            "--deterministic" => options.deterministic = true,
            "--asset-report" => options.asset_report = true,
            "--render-report" => options.render_report = true,
            "--metrics" => {
                let path = tokens
                    .next()
                    .ok_or_else(|| "--metrics requires a path".to_string())?;
                options.metrics = Some(PathBuf::from(path));
            }
            "--metrics-warmup" => {
                let value = tokens
                    .next()
                    .ok_or_else(|| "--metrics-warmup requires a count".to_string())?;
                options.metrics_warmup = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --metrics-warmup value '{value}'"))?;
            }
            "--fixed-dt-ns" => {
                let value = tokens
                    .next()
                    .ok_or_else(|| "--fixed-dt-ns requires nanoseconds".to_string())?;
                let dt = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --fixed-dt-ns value '{value}'"))?;
                options.fixed_dt_ns = Some(dt);
            }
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
            "--replay" => {
                let path = tokens
                    .next()
                    .ok_or_else(|| "--replay requires a replay file".to_string())?;
                options.replay = Some(PathBuf::from(path));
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
    if options.project.is_none() && options.replay.is_none() {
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

fn handle_from<'a, P: game::Project + 'static>(
    opaque: *mut c_void,
) -> Result<&'a mut Headless<P>, Status> {
    let state = state_from(opaque)?;
    if state.poisoned() {
        return Err(ERROR);
    }
    if state.handle.is_null() {
        return Err(UNAVAILABLE);
    }
    // SAFETY: handle is owned by this plugin state until stop or shutdown clears it and was
    // allocated for this concrete project type by entry_start.
    Ok(unsafe { &mut *state.handle.cast::<Headless<P>>() })
}

fn boundary<T>(
    state: *mut c_void,
    stage: &'static str,
    fallback: T,
    run: impl FnOnce() -> T,
) -> T {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(value) => value,
        Err(_) => {
            if !state.is_null() {
                // SAFETY: every callback receives the provider state pointer allocated by the
                // launcher; the state stays live until shutdown even when poisoned.
                let state = unsafe { &mut *state.cast::<PluginState>() };
                state.poison();
            }
            eprintln!("runtime: panic during {stage}; session poisoned");
            fallback
        }
    }
}

unsafe fn bind_physics(
    context: &LauncherContext,
) -> Result<physics::Physics, Status> {
    let Some(binding) = (unsafe { find_role(context, b"physics") })? else {
        eprintln!("runtime: physics role is required");
        return Err(ERROR);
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
    // SAFETY: the provider root stays live for the whole plugin session; the returned Physics
    // closes its world in Drop while both plugins are still loaded.
    match unsafe {
        physics::Physics::open_service(
            service.ops,
            service.state,
            &physics::PhysicsSettings::default(),
        )
    } {
        Ok(physics) => Ok(physics),
        Err(err) => {
            eprintln!("runtime: physics service rejected: {err}");
            Err(ERROR)
        }
    }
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

#[cfg(feature = "render")]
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

unsafe fn resolve_editor(
    resolver: *const LauncherResolver,
    scope: *mut c_void,
    binding: u32,
) -> Result<(*const AnchorEditor, *mut c_void), Status> {
    if resolver.is_null() || scope.is_null() || binding == 0 {
        return Err(UNAVAILABLE);
    }
    // SAFETY: resolver and scope are borrowed from the live launch context.
    let resolver_ref = unsafe { &*resolver };
    let mut service = LauncherService {
        ops: null(),
        state: null_mut(),
        scope: null_mut(),
    };
    // SAFETY: binding was returned by find for this scope; service is writable.
    let status = unsafe { (resolver_ref.resolve)(scope, binding, &mut service) };
    if status != OK || service.ops.is_null() || service.state.is_null() {
        return Err(if status == OK { INVALID } else { status });
    }
    // SAFETY: provider table begins with LauncherAbi and stays live for the session.
    let abi = unsafe { &*service.ops.cast::<LauncherAbi>() };
    if abi.version != ABI_VERSION
        || abi.struct_size < std::mem::size_of::<AnchorEditor>() as u32
    {
        return Err(INVALID);
    }
    let table = service.ops.cast::<AnchorEditor>();
    // SAFETY: table is an immutable provider vtable.
    let table_ref = unsafe { &*table };
    if table_ref.struct_size != std::mem::size_of::<AnchorEditor>() as u32
        || table_ref.version != ABI_VERSION
    {
        return Err(INVALID);
    }
    Ok((table, service.state))
}

struct EditorSessionGuard {
    resolver: *const LauncherResolver,
    scope: *mut c_void,
    binding: u32,
    open: bool,
}

impl EditorSessionGuard {
    fn disarm(&mut self) {
        self.open = false;
    }
}

impl Drop for EditorSessionGuard {
    fn drop(&mut self) {
        if !self.open {
            return;
        }
        let closed = catch_unwind(AssertUnwindSafe(|| unsafe {
            close_editor_service(self.resolver, self.scope, self.binding);
        }));
        if closed.is_err() {
            eprintln!("runtime: panic while closing editor service");
        }
    }
}

unsafe fn close_editor_service(
    resolver: *const LauncherResolver,
    scope: *mut c_void,
    binding: u32,
) {
    if let Ok((table, editor_state)) = unsafe { resolve_editor(resolver, scope, binding) } {
        // SAFETY: provider stays loaded until modules_unload after entry stop.
        let _ = unsafe { ((*table).close)(editor_state) };
    }
}

unsafe fn open_editor_service<P: game::Project>(
    resolver: *const LauncherResolver,
    scope: *mut c_void,
    binding: u32,
    runtime: &Runtime<P>,
) -> Result<EditorSessionGuard, Status> {
    let (table, state) = unsafe { resolve_editor(resolver, scope, binding) }?;
    let mut strings = Vec::<Box<[u8]>>::new();
    let mut put = |bytes: &[u8]| -> EditorString {
        let boxed: Box<[u8]> = bytes.to_vec().into_boxed_slice();
        let data = boxed.as_ptr();
        let len = boxed.len() as u64;
        strings.push(boxed);
        EditorString { data, len }
    };
    let mut config = AnchorEditorConfig::default();
    if let Some(session) = runtime.workspace.as_ref() {
        config.has_project = 1;
        if let Some(parent) = session.project_path.parent() {
            config.project_root = put(parent.to_string_lossy().as_bytes());
        }
        config.assets_root = put(session.assets.to_string_lossy().as_bytes());
        config.scripts_root = put(session.scripts.to_string_lossy().as_bytes());
        config.editor_settings_path = put(session.editor_path.to_string_lossy().as_bytes());
        config.engine_settings_path = put(session.engine_path.to_string_lossy().as_bytes());
        config.project_file = put(session.project_path.to_string_lossy().as_bytes());
    }
    if let Some(scene) = runtime.scene_path.as_ref() {
        config.scene_path = put(scene.to_string_lossy().as_bytes());
    }
    // SAFETY: table/state are live and config borrows strings through this call.
    let status = unsafe { ((*table).open)(state, &config) };
    if status == OK {
        Ok(EditorSessionGuard {
            resolver,
            scope,
            binding,
            open: true,
        })
    } else {
        Err(status)
    }
}

unsafe fn action_text(ptr: *const u8, len: u64) -> Result<String, ()> {
    // SAFETY: action strings are borrowed for this call.
    let bytes = unsafe { text(ptr, len) }?;
    Ok(bytes.to_string())
}

fn save_current_scene<P: game::Project>(
    runtime: &mut Runtime<P>,
    path: &std::path::Path,
) -> Status {
    let materials: Vec<_> = runtime
        .material_paths
        .iter()
        .map(|(id, path)| (*id, path.clone()))
        .collect();
    let meshes: Vec<_> = runtime
        .mesh_paths
        .iter()
        .map(|(id, path)| (*id, path.clone()))
        .collect();
    match scene_io::write(
        &runtime.scene,
        &runtime.scene_guid,
        path,
        &materials,
        &meshes,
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

fn request_asset<P: game::Project>(runtime: &mut Runtime<P>, id: scene::AssetId) {
    if runtime.asset.is_some() && !runtime.asset_pending.contains(&id) {
        runtime.asset_pending.push_back(id);
    }
}

fn perform_editor_action<P: game::Project>(
    runtime: &mut Runtime<P>,
    scratch: &mut EditorScratch,
    action: &AnchorEditorAction,
) -> Status {
    let path = if action.path_len == 0 {
        None
    } else {
        // SAFETY: action strings are borrowed for this call.
        match unsafe { action_text(action.path, action.path_len) } {
            Ok(text) => Some(PathBuf::from(text)),
            Err(()) => return INVALID,
        }
    };
    let text = if action.text_len == 0 {
        None
    } else {
        // SAFETY: action strings are borrowed for this call.
        match unsafe { action_text(action.text, action.text_len) } {
            Ok(text) => Some(text),
            Err(()) => return INVALID,
        }
    };
    match action.kind {
        ACTION_PLAY => match runtime.set_playback(crate::PlaybackState::Playing, game::Capture::default()) {
            None => OK,
            Some(message) => {
                scratch.status = message;
                ERROR
            }
        },
        ACTION_PAUSE => {
            runtime.set_playback(crate::PlaybackState::Paused, game::Capture::default());
            OK
        }
        ACTION_STOP => {
            runtime.set_playback(crate::PlaybackState::Stopped, game::Capture::default());
            OK
        }
        ACTION_SAVE_SCENE | ACTION_SAVE_SCENE_AS => {
            let Some(target) = path.or_else(|| runtime.scene_path.clone()) else {
                return INVALID;
            };
            let status = save_current_scene(runtime, &target);
            if status == OK && action.kind == ACTION_SAVE_SCENE_AS {
                runtime.scene_path = Some(target);
            }
            status
        }
        ACTION_OPEN_SCENE => {
            let Some(path) = path else {
                return INVALID;
            };
            match runtime.open_scene_at(path) {
                Ok(_) => OK,
                Err(err) => {
                    scratch.status = err;
                    ERROR
                }
            }
        }
        ACTION_OPEN_PROJECT => {
            let Some(path) = path else {
                return INVALID;
            };
            match runtime.open_project_file(&path) {
                Ok(_) => {
                    scratch.reload_editor = true;
                    OK
                }
                Err(err) => {
                    scratch.status = err;
                    ERROR
                }
            }
        }
        ACTION_IMPORT_MODEL => {
            let Some(source) = path else {
                return INVALID;
            };
            let output = text
                .map(PathBuf::from)
                .or_else(|| source.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from("."));
            match asset::tools::import_model(&source, &output) {
                Ok(report) => {
                    if !report.warnings.is_empty() {
                        scratch.status = report.warnings.join("; ");
                    }
                    match runtime.open_scene_at(report.scene) {
                        Ok(_) => OK,
                        Err(err) => {
                            scratch.status = err;
                            ERROR
                        }
                    }
                }
                Err(err) => {
                    scratch.status = err.to_string();
                    ERROR
                }
            }
        }
        ACTION_OPEN_ASSET => {
            let Some(path) = path else {
                return INVALID;
            };
            match action.asset.bytes[0] {
                1 => match runtime.open_scene_at(path) {
                    Ok(_) => OK,
                    Err(err) => {
                        scratch.status = err;
                        ERROR
                    }
                },
                7 => {
                    let Some(folder) = path.parent().map(Path::to_path_buf) else {
                        return INVALID;
                    };
                    match asset::tools::import_model(&path, &folder) {
                        Ok(report) => match runtime.open_scene_at(report.scene) {
                            Ok(_) => OK,
                            Err(err) => {
                                scratch.status = err;
                                ERROR
                            }
                        },
                        Err(err) => {
                            scratch.status = err.to_string();
                            ERROR
                        }
                    }
                }
                6 => match crate::shell::open(&path) {
                    Ok(()) => OK,
                    Err(err) => {
                        scratch.status = err;
                        ERROR
                    }
                },
                _ => OK,
            }
        }
        ACTION_ASSIGN_MATERIAL => {
            let Some(path) = path else {
                return INVALID;
            };
            match asset::load_material(&path) {
                Ok(document) => {
                    let Some(id) = scene::AssetId::parse(&document.guid) else {
                        return INVALID;
                    };
                    runtime.material_paths.insert(id, path);
                    request_asset(runtime, id);
                    if action.entity != 0
                        && let Some(entity) = scene::Entity::unpacked(action.entity)
                    {
                        let revision = runtime.edit_state.revision;
                        if let Err(err) = runtime.apply_edit_commands(
                            revision,
                            &[EditCommand::SetField {
                                entity,
                                component: "mesh".to_string(),
                                field: "material".to_string(),
                                value: scene::FieldValue::AssetId(id),
                            }],
                        ) {
                            scratch.status = err.to_string();
                            return ERROR;
                        }
                    }
                    OK
                }
                Err(err) => {
                    scratch.status = err.to_string();
                    ERROR
                }
            }
        }
        ACTION_ASSIGN_SKYBOX => {
            let Some(path) = path else {
                return INVALID;
            };
            let id = scene::AssetId(action.asset.bytes);
            runtime.skyboxes.insert(id, path);
            request_asset(runtime, id);
            OK
        }
        ACTION_MATERIAL_EDITED | ACTION_RESTORE_MATERIALS => {
            let Some(path) = path else {
                return INVALID;
            };
            let Some(text) = text else {
                return INVALID;
            };
            match asset::parse_material(&text) {
                Ok(document) => {
                    if action.kind == ACTION_RESTORE_MATERIALS
                        || action.flags & editor_abi::ACTION_FLAG_WRITE_DISK != 0
                    {
                        if let Err(err) = asset::save_material(&path, &document) {
                            scratch.status = err.to_string();
                            return ERROR;
                        }
                    }
                    if let Some(id) = scene::AssetId::parse(&document.guid) {
                        runtime.material_paths.insert(id, path);
                        request_asset(runtime, id);
                    }
                    OK
                }
                Err(err) => {
                    scratch.status = err.to_string();
                    ERROR
                }
            }
        }
        ACTION_RECOOK_TEXTURE => {
            let Some(path) = path else {
                return INVALID;
            };
            match asset::tools::ensure_cooked(&path) {
                Ok(_) => OK,
                Err(err) => {
                    scratch.status = err.to_string();
                    ERROR
                }
            }
        }
        ACTION_IMPORT_FILES => {
            let (Some(source), Some(folder)) = (path, text) else {
                return INVALID;
            };
            let folder = PathBuf::from(folder);
            let Some(name) = source.file_name() else {
                return INVALID;
            };
            if source.is_dir() {
                return INVALID;
            }
            if let Err(err) = std::fs::create_dir_all(&folder) {
                scratch.status = err.to_string();
                return ERROR;
            }
            let destination = folder.join(name);
            if let Err(err) = std::fs::copy(&source, &destination) {
                scratch.status = err.to_string();
                return ERROR;
            }
            let extension = source
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.to_ascii_lowercase());
            let usage = match extension.as_deref() {
                Some("png") | Some("jpg") | Some("jpeg") | Some("tga") => {
                    Some(asset::TextureUsage::Color)
                }
                Some("hdr") | Some("exr") => Some(asset::TextureUsage::Hdri),
                _ => None,
            };
            if let Some(usage) = usage
                && let Err(err) = asset::tools::prepare_texture(&destination, usage)
            {
                scratch.status = err.to_string();
                return ERROR;
            }
            OK
        }
        ACTION_ENGINE_SETTINGS => {
            let Some(text) = text else {
                return INVALID;
            };
            match crate::engine_settings::parse(&text) {
                Ok(settings) => {
                    #[cfg(feature = "render")]
                    if let Some(render) = settings.render.as_ref() {
                        runtime.configure_render(render);
                    }
                    if let Some(physics) = settings.physics.as_ref()
                        && let Err(err) = runtime.apply_physics_settings(physics)
                    {
                        scratch.status = err.to_string();
                        return ERROR;
                    }
                    if let Some(game) = settings.game.as_ref()
                        && let Err(err) = runtime.game.apply_settings(game)
                    {
                        scratch.status = err.to_string();
                        return ERROR;
                    }
                    OK
                }
                Err(err) => {
                    scratch.status = err;
                    ERROR
                }
            }
        }
        ACTION_REVEAL => {
            let Some(path) = path else {
                return INVALID;
            };
            match crate::shell::reveal(&path) {
                Ok(()) => OK,
                Err(err) => {
                    scratch.status = err;
                    ERROR
                }
            }
        }
        ACTION_STATUS => {
            if let Some(message) = text {
                scratch.status = message;
            }
            OK
        }
        ACTION_REFRESH_ASSETS => OK,
        _ => UNAVAILABLE,
    }
}

struct EditorRenderPacket {
    #[cfg(feature = "render")]
    ui: render::AnchorRenderUiPacket,
    #[cfg(feature = "render")]
    camera: render::Camera,
    #[cfg(feature = "render")]
    viewport: Option<[u32; 2]>,
    capture: game::Capture,
}

unsafe fn run_editor_frame<P: game::Project>(
    handle: &mut Headless<P>,
    window: &WindowInfo,
    now_ns: u64,
    frame_index: u64,
    dt_ns: u64,
    events: &[InputEvent],
    text: &str,
    focused: bool,
) -> Result<EditorRenderPacket, Status> {
    let resolver = handle.resolver;
    let scope = handle.scope;
    let binding = handle.editor_binding;
    if handle.editor_scratch.reload_editor {
        handle.editor_scratch.reload_editor = false;
        unsafe { close_editor_service(resolver, scope, binding) };
        handle.editor_opened = false;
        let mut guard =
            unsafe { open_editor_service(resolver, scope, binding, &handle.runtime) }?;
        guard.disarm();
        handle.editor_opened = true;
    }
    let (table, editor_state) = unsafe { resolve_editor(resolver, scope, binding) }?;
    handle.runtime.pump_assets();
    let model = handle.runtime.scene_model();
    let snapshot = handle.scene_arena.fill_snapshot(&model);
    let scratch = &mut handle.editor_scratch;
    scratch.strings.clear();
    scratch.assets.clear();
    scratch.failures.clear();
    scratch.console_strings.clear();
    scratch.debug_lines.clear();
    scratch.input_events.clear();
    scratch.results.clear();
    scratch.created.clear();
    scratch.material_ids.clear();
    scratch
        .material_ids
        .extend(handle.runtime.material_paths.keys().copied());
    scratch.material_ids.sort();
    for index in 0..scratch.material_ids.len() {
        let id = scratch.material_ids[index];
        let Some(path) = handle.runtime.material_paths.get(&id) else {
            continue;
        };
        let path = scratch.strings.put(path.to_string_lossy().as_bytes());
        let generation = handle.runtime.asset_generations.get(&id).copied().unwrap_or(0);
        scratch.assets.push(AnchorEditorAsset {
            struct_size: std::mem::size_of::<AnchorEditorAsset>() as u32,
            kind: asset::abi::KIND_MATERIAL,
            id: asset::AnchorAssetId { bytes: id.0 },
            generation,
            path,
            error: EditorString {
                data: ptr::null(),
                len: 0,
            },
        });
    }
    let material_count = scratch.assets.len();
    scratch.mesh_ids.clear();
    scratch
        .mesh_ids
        .extend(handle.runtime.mesh_paths.keys().copied());
    scratch.mesh_ids.sort();
    for index in 0..scratch.mesh_ids.len() {
        let id = scratch.mesh_ids[index];
        let Some(path) = handle.runtime.mesh_paths.get(&id) else {
            continue;
        };
        let path = scratch.strings.put(path.to_string_lossy().as_bytes());
        let generation = handle.runtime.asset_generations.get(&id).copied().unwrap_or(0);
        scratch.assets.push(AnchorEditorAsset {
            struct_size: std::mem::size_of::<AnchorEditorAsset>() as u32,
            kind: asset::abi::KIND_MESH,
            id: asset::AnchorAssetId { bytes: id.0 },
            generation,
            path,
            error: EditorString {
                data: ptr::null(),
                len: 0,
            },
        });
    }
    let mesh_count = scratch.assets.len() - material_count;
    let assets_ptr = scratch.assets.as_ptr();
    let asset_view = AnchorEditorAssetView {
        struct_size: std::mem::size_of::<AnchorEditorAssetView>() as u32,
        reserved: 0,
        materials: if material_count == 0 {
            ptr::null()
        } else {
            assets_ptr
        },
        material_count: material_count as u32,
        reserved0: 0,
        meshes: if mesh_count == 0 {
            ptr::null()
        } else {
            assets_ptr.wrapping_add(material_count)
        },
        mesh_count: mesh_count as u32,
        reserved1: 0,
    };

    handle
        .runtime
        .game
        .take_console(&mut scratch.console_history);
    if scratch.console_history.len() > 2000 {
        let excess = scratch.console_history.len() - 2000;
        scratch.console_history.drain(..excess);
    }
    scratch.console_strings.clear();
    for index in 0..scratch.console_history.len() {
        let bytes = scratch.console_history[index].as_bytes();
        let data = if bytes.is_empty() {
            ptr::null()
        } else {
            bytes.as_ptr()
        };
        scratch.console_strings.push(EditorString {
            data,
            len: bytes.len() as u64,
        });
    }
    let failed = handle.runtime.game.failed_scripts();
    for (entity, error) in failed {
        let name_text = handle
            .runtime
            .scene
            .get::<scene::Name>(*entity)
            .ok()
            .flatten()
            .map(|name| name.as_str().to_string())
            .unwrap_or_else(|| format!("entity {}", entity.index()));
        let name = scratch.strings.put_str(&name_text);
        let error = scratch.strings.put_str(error);
        scratch.failures.push(AnchorEditorFailure { name, error });
    }
    scratch.debug_lines.clear();
    for (a, b, color) in handle
        .runtime
        .game
        .debug_lines()
        .iter()
        .chain(handle.runtime.project_debug_lines.iter())
    {
        scratch.debug_lines.push(AnchorRenderDebugLine {
            a: a.to_array(),
            b: b.to_array(),
            color: *color,
        });
    }
    let status = scratch.strings.put_str(&scratch.status);
    let playback = match handle.runtime.playback.state {
        crate::PlaybackState::Stopped => 0,
        crate::PlaybackState::Playing => 1,
        crate::PlaybackState::Paused => 2,
    };
    let diagnostics = AnchorEditorDiagnostics {
        struct_size: std::mem::size_of::<AnchorEditorDiagnostics>() as u32,
        playback,
        game_camera: handle.runtime.game_camera.map_or(0, |entity| entity.packed()),
        debug_lines: if scratch.debug_lines.is_empty() {
            ptr::null()
        } else {
            scratch.debug_lines.as_ptr()
        },
        debug_line_count: scratch.debug_lines.len() as u32,
        reserved0: 0,
        failed_scripts: if scratch.failures.is_empty() {
            ptr::null()
        } else {
            scratch.failures.as_ptr()
        },
        failed_script_count: scratch.failures.len() as u32,
        reserved1: 0,
        console: if scratch.console_strings.is_empty() {
            ptr::null()
        } else {
            scratch.console_strings.as_ptr()
        },
        console_count: scratch.console_strings.len() as u32,
        reserved2: 0,
        status,
    };
    for event in events {
        scratch.input_events.push(EditorInputEvent {
            kind: event.kind,
            device: event.device,
            code: event.code,
            a: event.a,
            b: event.b,
        });
    }
    let text_bytes = text.as_bytes();
    let launcher_input = EditorLauncherInput {
        struct_size: std::mem::size_of::<EditorLauncherInput>() as u32,
        count: scratch.input_events.len() as u32,
        events: if scratch.input_events.is_empty() {
            ptr::null()
        } else {
            scratch.input_events.as_ptr()
        },
        dropped: 0,
        text: EditorString {
            data: if text_bytes.is_empty() {
                ptr::null()
            } else {
                text_bytes.as_ptr()
            },
            len: text_bytes.len() as u64,
        },
    };
    let width_px = if window.width_px == 0 { 1280 } else { window.width_px };
    let height_px = if window.height_px == 0 { 720 } else { window.height_px };
    let dpi = if window.dpi == 0 { 96 } else { window.dpi };
    let input_packet = EditorInputPacket {
        struct_size: std::mem::size_of::<EditorInputPacket>() as u32,
        reserved: 0,
        now_ns,
        frame_index,
        dt: dt_ns as f32 / 1_000_000_000.0,
        window_width_px: width_px,
        window_height_px: height_px,
        dpi,
        flags: u32::from(focused),
        input: &launcher_input,
    };
    let mut editor_frame: AnchorEditorFrame = unsafe { std::mem::zeroed() };
    editor_frame.struct_size = std::mem::size_of::<AnchorEditorFrame>() as u32;
    // SAFETY: all pointers are valid through this call and the provider is loaded.
    let status_code = unsafe {
        ((*table).begin_frame)(
            editor_state,
            &input_packet,
            &snapshot,
            &asset_view,
            &diagnostics,
            &mut editor_frame,
        )
    };
    if status_code != OK {
        return Err(if status_code == OK { ERROR } else { status_code });
    }
    if editor_frame.edit_count != 0 {
        if editor_frame.edits.is_null()
            || editor_frame.edit_count as u64 > u32::MAX as u64
        {
            return Err(INVALID);
        }
        let raw = unsafe {
            std::slice::from_raw_parts(editor_frame.edits, editor_frame.edit_count as usize)
        };
        let mut decoded = Vec::with_capacity(raw.len());
        for edit in raw {
            match unsafe { decode_edit(edit) } {
                Ok(command) => decoded.push(command),
                Err(()) => return Err(INVALID),
            }
        }
        match handle.runtime.apply_edit_commands(editor_frame.revision, &decoded) {
            Ok(outcome) => {
                scratch.created.clear();
                scratch
                    .created
                    .extend(outcome.created.iter().map(|entity| entity.packed()));
                let mut result = AnchorEditorResult {
                    struct_size: std::mem::size_of::<AnchorEditorResult>() as u32,
                    ..unsafe { std::mem::zeroed() }
                };
                result.action_kind = 0;
                result.status = OK;
                result.changed = u32::from(outcome.changed);
                result.revision = outcome.revision;
                result.world = outcome.world;
                result.undo_token = outcome.undo_token;
                result.created = if scratch.created.is_empty() {
                    ptr::null()
                } else {
                    scratch.created.as_ptr()
                };
                result.created_count = scratch.created.len() as u32;
                scratch.results.push(result);
            }
            Err(err) => {
                let status = match err {
                    EditError::Playing => ERROR,
                    _ => INVALID,
                };
                let mut result = AnchorEditorResult {
                    struct_size: std::mem::size_of::<AnchorEditorResult>() as u32,
                    ..unsafe { std::mem::zeroed() }
                };
                result.action_kind = 0;
                result.status = status;
                result.revision = handle.runtime.edit_state.revision;
                result.world = handle.runtime.edit_state.world;
                scratch.results.push(result);
            }
        }
    }
    if editor_frame.action_count != 0 && !editor_frame.actions.is_null() {
        let actions =
            unsafe { std::slice::from_raw_parts(editor_frame.actions, editor_frame.action_count as usize) }
                .to_vec();
        for (index, action) in actions.iter().enumerate() {
            let status = perform_editor_action(&mut handle.runtime, scratch, action);
            let mut result = AnchorEditorResult {
                struct_size: std::mem::size_of::<AnchorEditorResult>() as u32,
                ..unsafe { std::mem::zeroed() }
            };
            result.action_index = index as u64;
            result.action_kind = action.kind;
            result.status = status;
            result.revision = handle.runtime.edit_state.revision;
            result.world = handle.runtime.edit_state.world;
            scratch.results.push(result);
        }
    }
    let mut pick_id = 0u64;
    let mut pick_entity = 0u64;
    let mut pick_distance = 0.0f32;
    let mut pick_hit = 0u32;
    if editor_frame.pick_requested != 0 && handle.runtime.edit_state.world == editor_frame.world {
        pick_id = editor_frame.pick_id;
        let origin = scene::Vec3::from_array(editor_frame.pick_origin);
        let direction = scene::Vec3::from_array(editor_frame.pick_direction);
        if let Some((entity, distance)) =
            handle
                .runtime
                .pick_ray(origin, direction, editor_frame.pick_max_distance)
        {
            pick_entity = entity.packed();
            pick_distance = distance;
            pick_hit = 1;
        }
    }
    let report = AnchorEditorReport {
        struct_size: std::mem::size_of::<AnchorEditorReport>() as u32,
        flags: 0,
        revision: handle.runtime.edit_state.revision,
        world: handle.runtime.edit_state.world,
        results: if scratch.results.is_empty() {
            ptr::null()
        } else {
            scratch.results.as_ptr()
        },
        result_count: scratch.results.len() as u32,
        reserved: 0,
        pick_id,
        pick_entity,
        pick_distance,
        pick_hit,
    };
    // SAFETY: provider is live and the report borrows scratch buffers for this call.
    let status_code = unsafe { ((*table).report_results)(editor_state, &report) };
    if status_code != OK {
        return Err(if status_code == OK { ERROR } else { status_code });
    }
    scratch.selection.clear();
    if editor_frame.selection_count != 0 {
        if editor_frame.selection.is_null() {
            return Err(INVALID);
        }
        if handle.runtime.edit_state.world == editor_frame.world {
            let raw = unsafe {
                std::slice::from_raw_parts(
                    editor_frame.selection,
                    editor_frame.selection_count as usize,
                )
            };
            for packed in raw {
                if let Some(entity) = scene::Entity::unpacked(*packed) {
                    scratch.selection.push(entity);
                }
            }
        }
    }
    #[cfg(feature = "render")]
    let camera = {
        let mut camera = render::Camera::new();
        camera.set_pose(
            scene::Vec3::from_array(editor_frame.camera.position),
            editor_frame.camera.yaw,
            editor_frame.camera.pitch,
        );
        camera.set_lens(
            editor_frame.camera.fov_y,
            editor_frame.camera.near,
            editor_frame.camera.far,
        );
        camera
    };
    #[cfg(feature = "render")]
    let viewport = if editor_frame.flags & editor_abi::FLAG_VIEWPORT_VALID != 0
        && editor_frame.viewport_width_px > 0
        && editor_frame.viewport_height_px > 0
    {
        Some([
            editor_frame.viewport_width_px,
            editor_frame.viewport_height_px,
        ])
    } else {
        Some([1, 1])
    };
    Ok(EditorRenderPacket {
        #[cfg(feature = "render")]
        ui: editor_frame.ui,
        #[cfg(feature = "render")]
        camera,
        #[cfg(feature = "render")]
        viewport,
        capture: game::Capture {
            keyboard: editor_frame.flags & editor_abi::FLAG_WANTS_KEYBOARD != 0,
            pointer: editor_frame.flags & editor_abi::FLAG_WANTS_POINTER != 0,
        },
    })
}

pub unsafe fn entry_start<P: game::Project + 'static>(
    opaque: *mut c_void,
    context: *const LauncherContext,
    create: fn() -> P,
) -> Status {
    boundary(opaque, "start", ERROR, || {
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
        if state.poisoned() {
            return ERROR;
        }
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
        #[cfg(feature = "render")]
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
        let editor_binding = match unsafe { find_role(context, b"editor") } {
            Ok(binding) => binding.unwrap_or(0),
            Err(status) => return status,
        };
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
        if options.editor && options.replay.is_some() {
            eprintln!("runtime: --editor cannot be combined with --replay");
            return ERROR;
        }
        let mut replay_session = match options.replay.as_deref() {
            Some(path) => match crate::replay::ReplaySession::load(path) {
                Ok(session) => Some(session),
                Err(message) => {
                    eprintln!("runtime: replay: {message}");
                    return ERROR;
                }
            },
            None => None,
        };
        let editor_mode = replay_session.is_none()
            && (options.editor || (editor_binding != 0 && !options.game));
        if editor_mode && editor_binding == 0 {
            eprintln!("runtime: editor mode requires an editor service");
            return ERROR;
        }
        let project_path = match replay_session.as_ref() {
            Some(session) => session.project_path().to_path_buf(),
            None => options
                .project
                .clone()
                .unwrap_or_else(|| std::path::PathBuf::from("")),
        };
        let project_path = project_path.as_path();
        let project = create();
        let mut runtime =
            Runtime::with_resolved_physics(project, !editor_mode, external_physics)
                .with_asset(external_asset)
                .with_jobs(jobs_service);
        if options.metrics.is_some() {
            runtime.enable_metrics(options.metrics_warmup);
        }
        #[cfg(feature = "render")]
        {
            runtime = runtime.with_render(external_render);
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
        let mut editor_guard = None;
        if let Some(session) = replay_session.as_mut() {
            if let Err(message) = session.prepare(&mut runtime) {
                eprintln!("runtime: replay: {message}");
                return ERROR;
            }
        } else if editor_mode {
            match unsafe {
                open_editor_service(context.services, context.scope, editor_binding, &runtime)
            } {
                Ok(guard) => editor_guard = Some(guard),
                Err(status) => {
                    eprintln!("runtime: editor open failed (status {status})");
                    return ERROR;
                }
            }
        } else if let Some(message) =
            runtime.set_playback(crate::PlaybackState::Playing, game::Capture::default())
        {
            eprintln!("runtime: failed to start scripts: {message}");
            let _ = runtime.set_playback(crate::PlaybackState::Stopped, game::Capture::default());
            return ERROR;
        }
        #[cfg(feature = "render")]
        if !editor_mode && replay_session.is_none() {
            runtime.request_cursor_grab();
        }
        let resolver = state.resolver;
        let scope = state.scope;
        runtime.metrics.mark_entry_initialized();
        let editor_opened = editor_guard.is_some();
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
            replay: replay_session,
            asset_report: options.asset_report,
            render_report: options.render_report,
            metrics_path: options.metrics,
            fixed_dt_ns: options.fixed_dt_ns,
            resolver,
            scope,
            platform_binding,
            input_dropped_reported: false,
            scene_arena: SceneArena::new(),
            edit_created: Vec::new(),
            editor_binding,
            editor_mode,
            editor_opened,
            editor_scratch: EditorScratch::new(),
            input_events: Vec::new(),
            input_text: String::new(),
        });
        state.handle = Box::into_raw(handle).cast::<c_void>();
        if let Some(mut guard) = editor_guard {
            guard.disarm();
        }
        OK
    })
}

pub unsafe extern "C" fn entry_frame<P: game::Project + 'static>(
    opaque: *mut c_void,
    input: *const LauncherFrameInput,
    out: *mut LauncherFrameRequest,
) -> Status {
    boundary(opaque, "frame", ERROR, || {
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
        let handle = match handle_from::<P>(opaque) {
            Ok(handle) => handle,
            Err(status) => return status,
        };
        if handle.replay.is_some() {
            let done = match handle.replay.as_mut() {
                Some(session) if !session.is_done() => match session.run_frame(&mut handle.runtime) {
                    Ok(output) => {
                        let done = output.done;
                        output.emit();
                        done
                    }
                    Err(message) => {
                        eprintln!("runtime: replay: {message}");
                        return ERROR;
                    }
                },
                _ => true,
            };
            if done {
                out.action = FRAME_EXIT;
                out.exit_code = 0;
            }
            return OK;
        }
        let dt_ns = if let Some(fixed) = handle.fixed_dt_ns {
            fixed
        } else if handle.deterministic {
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
        handle.runtime.metrics.begin_frame(dt_ns);
        let mut events = std::mem::take(&mut handle.input_events);
        let mut input_text = std::mem::take(&mut handle.input_text);
        events.clear();
        input_text.clear();
        let status = (|| -> Status {
            let input_started = std::time::Instant::now();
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
                if packet.text.len != 0 && packet.text.data.is_null() {
                    return INVALID;
                }
                if packet.text.len != 0 {
                    // SAFETY: text bytes borrowed for this call.
                    let bytes = unsafe {
                        std::slice::from_raw_parts(packet.text.data, packet.text.len as usize)
                    };
                    let Ok(text) = std::str::from_utf8(bytes) else {
                        return INVALID;
                    };
                    input_text.push_str(text);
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
            #[cfg(feature = "render")]
            if window_info.has_surface() && !handle.editor_mode {
                handle.runtime.game_input(focused.unwrap_or(false));
                handle.send_window_request();
            }
            handle.runtime.metrics.add_phase(
                crate::metrics::Phase::Input,
                input_started.elapsed(),
            );
            let mut capture = game::Capture::default();
            let mut editor_packet = None;
            if handle.editor_mode {
                let editor_started = std::time::Instant::now();
                match unsafe {
                    run_editor_frame(
                        handle,
                        &window_info,
                        input.now_ns,
                        input.frame_index,
                        dt_ns,
                        &events,
                        &input_text,
                        focused.unwrap_or(true),
                    )
                } {
                    Ok(packet) => {
                        capture = packet.capture;
                        editor_packet = Some(packet);
                    }
                    Err(status) => return status,
                }
                handle.runtime.metrics.add_phase(
                    crate::metrics::Phase::Editor,
                    editor_started.elapsed(),
                );
            }
            let report = handle.runtime.simulate_frame(dt_ns, capture);
            handle.runtime.end_input_frame();
            handle.runtime.metrics.mark_frame_submitted();
            #[cfg(feature = "render")]
            if window_info.has_surface() {
                let render_result = if let Some(packet) = editor_packet.as_ref() {
                    let camera = (handle.runtime.playback.state == crate::PlaybackState::Stopped)
                        .then_some(packet.camera);
                    handle.runtime.render_frame_packet(
                        &window_info,
                        &packet.ui as *const render::AnchorRenderUiPacket,
                        packet.viewport,
                        camera,
                        &handle.editor_scratch.selection,
                    )
                } else {
                    handle.runtime.render_frame(&window_info)
                };
                if let Err(message) = render_result {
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
            handle.runtime.metrics.end_frame();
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
        })();
        handle.input_events = events;
        handle.input_text = input_text;
        status
    })
}

fn take_handle<P: game::Project + 'static>(state: &mut PluginState) -> Option<Box<Headless<P>>> {
    if state.handle.is_null() {
        return None;
    }
    let raw = state.handle;
    state.handle = null_mut();
    // SAFETY: handle was allocated with Box::into_raw in start for this concrete project type
    // and is cleared here once.
    Some(unsafe { Box::from_raw(raw.cast::<Headless<P>>()) })
}

fn emit_reports<P: game::Project + 'static>(handle: &Headless<P>) {
    if handle.state_hash && handle.replay.is_none() {
        let report = crate::diagnostics::frame_state_hash(&handle.runtime);
        println!("{}", report.line());
    }
    if handle.asset_report {
        println!(
            "runtime assets: {} loaded, {} failed",
            handle.runtime.asset_ready, handle.runtime.asset_failed
        );
    }
    if let Some(path) = handle.metrics_path.as_deref()
        && let Err(err) = handle.runtime.metrics.write_json(path)
    {
        eprintln!("runtime: metrics report: {err}");
    }
    #[cfg(feature = "render")]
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
}

fn finish_session<P: game::Project + 'static>(state: &mut PluginState, report: bool) {
    let Some(handle) = take_handle::<P>(state) else {
        return;
    };
    let was_poisoned = state.poisoned();
    if handle.editor_mode && handle.editor_opened {
        let closed = catch_unwind(AssertUnwindSafe(|| unsafe {
            close_editor_service(handle.resolver, handle.scope, handle.editor_binding);
        }));
        if closed.is_err() {
            state.poison();
            eprintln!("runtime: panic while closing editor service");
        }
    }
    if report && !was_poisoned && !state.poisoned() {
        let reported = catch_unwind(AssertUnwindSafe(|| emit_reports(&handle)));
        if reported.is_err() {
            state.poison();
            eprintln!("runtime: panic during stop; session poisoned");
        }
    }
    let dropped = catch_unwind(AssertUnwindSafe(move || drop(handle)));
    if dropped.is_err() {
        state.poison();
        eprintln!("runtime: panic while stopping session; session poisoned");
    }
}

pub unsafe extern "C" fn entry_stop<P: game::Project + 'static>(opaque: *mut c_void) {
    boundary(opaque, "stop", (), || {
        let Ok(state) = state_from(opaque) else {
            return;
        };
        finish_session::<P>(state, true);
    });
}

pub unsafe extern "C" fn scene_open<P: game::Project + 'static>(
    opaque: *mut c_void,
    source: LauncherString,
) -> Status {
    boundary(opaque, "scene open", ERROR, || {
        let handle = match handle_from::<P>(opaque) {
            Ok(handle) => handle,
            Err(status) => return status,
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
    })
}

pub unsafe extern "C" fn scene_save<P: game::Project + 'static>(
    opaque: *mut c_void,
    target: LauncherString,
) -> Status {
    boundary(opaque, "scene save", ERROR, || {
        let handle = match handle_from::<P>(opaque) {
            Ok(handle) => handle,
            Err(status) => return status,
        };
        let Ok(path) = (unsafe { target.path() }) else {
            return INVALID;
        };
        let runtime = &handle.runtime;
        let materials: Vec<_> = runtime
            .material_paths
            .iter()
            .map(|(id, path)| (*id, path.clone()))
            .collect();
        let meshes: Vec<_> = runtime
            .mesh_paths
            .iter()
            .map(|(id, path)| (*id, path.clone()))
            .collect();
        match scene_io::write(
            &runtime.scene,
            &runtime.scene_guid,
            &path,
            &materials,
            &meshes,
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
    })
}

pub unsafe extern "C" fn scene_read_snapshot<P: game::Project + 'static>(
    opaque: *mut c_void,
    request: *const c_void,
    out: *mut c_void,
) -> Status {
    boundary(opaque, "scene read snapshot", ERROR, || {
        if out.is_null() {
            return INVALID;
        }
        if !request.is_null() {
            // SAFETY: request is an optional caller-owned struct whose first field is struct_size.
            let size = unsafe { *(request.cast::<u32>()) };
            if size < 4 {
                return INVALID;
            }
        }
        let handle = match handle_from::<P>(opaque) {
            Ok(handle) => handle,
            Err(status) => return status,
        };
        let Headless {
            runtime,
            scene_arena,
            ..
        } = handle;
        let model = runtime.scene_model();
        let snapshot = scene_arena.fill_snapshot(&model);
        // SAFETY: out is caller-writable and layout matches AnchorSceneSnapshot.
        unsafe { *out.cast::<AnchorSceneSnapshot>() = snapshot };
        OK
    })
}

pub unsafe extern "C" fn scene_read_changes<P: game::Project + 'static>(
    opaque: *mut c_void,
    since_revision: u64,
    out: *mut c_void,
) -> Status {
    boundary(opaque, "scene read changes", ERROR, || {
        if out.is_null() {
            return INVALID;
        }
        let handle = match handle_from::<P>(opaque) {
            Ok(handle) => handle,
            Err(status) => return status,
        };
        let Headless {
            runtime,
            scene_arena,
            ..
        } = handle;
        let changes = runtime.scene_changes(since_revision);
        let packet = scene_arena.fill_changes(&changes);
        // SAFETY: out is caller-writable and layout matches AnchorSceneChanges.
        unsafe { *out.cast::<AnchorSceneChanges>() = packet };
        OK
    })
}

unsafe fn decode_edit(edit: &AnchorSceneEdit) -> Result<EditCommand, ()> {
    if edit.struct_size < std::mem::size_of::<AnchorSceneEdit>() as u32 {
        return Err(());
    }
    let entity = || {
        scene::Entity::unpacked(edit.entity).ok_or(())
    };
    Ok(match edit.kind {
        crate::scene_abi::EDIT_SPAWN => EditCommand::Spawn {
            parent: if edit.flags & crate::scene_abi::EDIT_HAS_PARENT != 0 {
                Some(scene::Entity::unpacked(edit.parent).ok_or(())?)
            } else {
                None
            },
            name: if edit.component_len == 0 {
                None
            } else {
                // SAFETY: component string is borrowed for this call.
                Some(unsafe { text(edit.component, edit.component_len) }?.to_string())
            },
            translation: scene::Vec3::from_array(edit.translation),
            rotation: scene::Quat::from_xyzw(
                edit.rotation[0],
                edit.rotation[1],
                edit.rotation[2],
                edit.rotation[3],
            ),
            scale: scene::Vec3::from_array(edit.scale),
        },
        crate::scene_abi::EDIT_DESPAWN => EditCommand::Despawn { entity: entity()? },
        crate::scene_abi::EDIT_DUPLICATE => EditCommand::Duplicate { entity: entity()? },
        crate::scene_abi::EDIT_SET_PARENT => EditCommand::SetParent {
            entity: entity()?,
            parent: if edit.flags & crate::scene_abi::EDIT_HAS_PARENT != 0 {
                Some(scene::Entity::unpacked(edit.parent).ok_or(())?)
            } else {
                None
            },
        },
        crate::scene_abi::EDIT_SET_TRANSFORM => EditCommand::SetTransform {
            entity: entity()?,
            translation: scene::Vec3::from_array(edit.translation),
            rotation: scene::Quat::from_xyzw(
                edit.rotation[0],
                edit.rotation[1],
                edit.rotation[2],
                edit.rotation[3],
            ),
            scale: scene::Vec3::from_array(edit.scale),
        },
        crate::scene_abi::EDIT_SET_NAME => EditCommand::SetName {
            entity: entity()?,
            // SAFETY: component borrows its bytes for this call.
            name: unsafe { text(edit.component, edit.component_len) }?.to_string(),
        },
        crate::scene_abi::EDIT_SET_FIELD => EditCommand::SetField {
            entity: entity()?,
            // SAFETY: strings are borrowed for this call.
            component: unsafe { text(edit.component, edit.component_len) }?.to_string(),
            // SAFETY: same borrow rules.
            field: unsafe { text(edit.field, edit.field_len) }?.to_string(),
            value: decode_value(&edit.value)?,
        },
        crate::scene_abi::EDIT_ADD_COMPONENT => EditCommand::AddComponent {
            entity: entity()?,
            // SAFETY: string is borrowed for this call.
            component: unsafe { text(edit.component, edit.component_len) }?.to_string(),
        },
        crate::scene_abi::EDIT_REMOVE_COMPONENT => EditCommand::RemoveComponent {
            entity: entity()?,
            // SAFETY: string is borrowed for this call.
            component: unsafe { text(edit.component, edit.component_len) }?.to_string(),
        },
        crate::scene_abi::EDIT_SET_GAME_CAMERA => EditCommand::SetGameCamera {
            entity: if edit.entity == 0 {
                None
            } else {
                Some(scene::Entity::unpacked(edit.entity).ok_or(())?)
            },
        },
        crate::scene_abi::EDIT_RESTORE_SNAPSHOT => EditCommand::RestoreSnapshot {
            token: edit.entity,
        },
        _ => return Err(()),
    })
}

pub unsafe extern "C" fn scene_apply_edits<P: game::Project + 'static>(
    opaque: *mut c_void,
    expected_revision: u64,
    commands: *const c_void,
    len: u64,
    out_result: *mut c_void,
) -> Status {
    boundary(opaque, "scene apply edits", ERROR, || {
        if out_result.is_null() || (len != 0 && commands.is_null()) {
            return INVALID;
        }
        let handle = match handle_from::<P>(opaque) {
            Ok(handle) => handle,
            Err(status) => return status,
        };
        let Headless {
            runtime,
            edit_created,
            ..
        } = handle;
        let mut decoded = Vec::new();
        if len != 0 {
            if len > u32::MAX as u64 {
                return INVALID;
            }
            // SAFETY: the caller supplied len descriptors for this call.
            let raw = unsafe { std::slice::from_raw_parts(commands.cast::<AnchorSceneEdit>(), len as usize) };
            decoded.reserve(raw.len());
            for edit in raw {
                // SAFETY: each descriptor is decoded only for this call.
                match unsafe { decode_edit(edit) } {
                    Ok(command) => decoded.push(command),
                    Err(()) => return INVALID,
                }
            }
        }
        let mut result = AnchorSceneEditResult::default();
        match runtime.apply_edit_commands(expected_revision, &decoded) {
            Ok(outcome) => {
                edit_created.clear();
                edit_created.extend(outcome.created.iter().map(|entity| entity.packed()));
                result.status = OK;
                result.changed = u32::from(outcome.changed);
                result.revision = outcome.revision;
                result.world = outcome.world;
                result.undo_token = outcome.undo_token;
                result.created = if edit_created.is_empty() {
                    null()
                } else {
                    edit_created.as_ptr()
                };
                result.created_count = edit_created.len() as u32;
            }
            Err(err) => {
                result.status = match err {
                    EditError::Playing => ERROR,
                    _ => INVALID,
                };
                result.revision = runtime.edit_state.revision;
                result.world = runtime.edit_state.world;
                result.changed = 0;
                // SAFETY: out_result is writable.
                unsafe { *out_result.cast::<AnchorSceneEditResult>() = result };
                if let EditError::Playing = err {
                    eprintln!("runtime: {err}");
                }
                return result.status;
            }
        }
        // SAFETY: out_result is caller-writable and layout matches AnchorSceneEditResult.
        unsafe { *out_result.cast::<AnchorSceneEditResult>() = result };
        OK
    })
}

pub unsafe extern "C" fn scene_pick_ray<P: game::Project + 'static>(
    opaque: *mut c_void,
    ray: *const AnchorRay,
    out_hit: *mut AnchorRayHit,
) -> Status {
    boundary(opaque, "scene pick ray", ERROR, || {
        if ray.is_null() || out_hit.is_null() {
            return INVALID;
        }
        // SAFETY: ray and out_hit are borrowed/writable for this call.
        let ray = unsafe { &*ray };
        if ray.struct_size < std::mem::size_of::<AnchorRay>() as u32 {
            return INVALID;
        }
        let origin = scene::Vec3::new(ray.origin[0], ray.origin[1], ray.origin[2]);
        let direction = scene::Vec3::new(ray.direction[0], ray.direction[1], ray.direction[2]);
        let handle = match handle_from::<P>(opaque) {
            Ok(handle) => handle,
            Err(status) => return status,
        };
        let hit = handle
            .runtime
            .pick_ray(origin, direction, ray.max_distance);
        let mut out = AnchorRayHit {
            struct_size: std::mem::size_of::<AnchorRayHit>() as u32,
            entity_index: 0,
            entity_generation: 0,
            distance: 0.0,
        };
        if let Some((entity, distance)) = hit {
            out.entity_index = entity.index();
            out.entity_generation = (entity.packed() >> 32) as u32;
            out.distance = distance;
        }
        // SAFETY: out_hit is caller-writable.
        unsafe { *out_hit = out };
        OK
    })
}

pub unsafe extern "C" fn scene_set_playback<P: game::Project + 'static>(
    opaque: *mut c_void,
    mode: u32,
) -> Status {
    boundary(opaque, "scene set playback", ERROR, || {
        let handle = match handle_from::<P>(opaque) {
            Ok(handle) => handle,
            Err(status) => return status,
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
    })
}

pub const fn launcher_entry(
    start: unsafe extern "C" fn(*mut c_void, *const LauncherContext) -> Status,
    frame: unsafe extern "C" fn(
        *mut c_void,
        *const LauncherFrameInput,
        *mut LauncherFrameRequest,
    ) -> Status,
    stop: unsafe extern "C" fn(*mut c_void),
) -> LauncherEntry {
    LauncherEntry {
        abi: LauncherAbi {
            struct_size: size_of::<LauncherEntry>() as u32,
            version: ABI_VERSION,
        },
        start,
        frame,
        stop,
    }
}

pub const fn scene_vtable(
    open_scene: unsafe extern "C" fn(*mut c_void, LauncherString) -> Status,
    save_scene: unsafe extern "C" fn(*mut c_void, LauncherString) -> Status,
    read_snapshot: unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void) -> Status,
    read_changes: unsafe extern "C" fn(*mut c_void, u64, *mut c_void) -> Status,
    apply_edits: unsafe extern "C" fn(
        *mut c_void,
        u64,
        *const c_void,
        u64,
        *mut c_void,
    ) -> Status,
    pick_ray: unsafe extern "C" fn(*mut c_void, *const AnchorRay, *mut AnchorRayHit) -> Status,
    set_playback: unsafe extern "C" fn(*mut c_void, u32) -> Status,
) -> AnchorSceneVtable {
    AnchorSceneVtable {
        struct_size: size_of::<AnchorSceneVtable>() as u32,
        version: ABI_VERSION,
        open_scene,
        save_scene,
        read_snapshot,
        read_changes,
        apply_edits,
        pick_ray,
        set_playback,
    }
}

pub const fn plugin_desc(
    name: *const c_char,
    init: unsafe extern "C" fn(*mut EngineApi, *mut c_void) -> i32,
    update: unsafe extern "C" fn(*mut c_void, *mut c_void, f32) -> i32,
    shutdown: unsafe extern "C" fn(*mut c_void),
) -> PluginDesc {
    PluginDesc {
        api_version: ABI_VERSION,
        struct_size: size_of::<PluginDesc>() as u32,
        name,
        version: 1,
        state_size: size_of::<PluginState>(),
        deps: [null(); 8],
        init,
        update,
        shutdown,
        on_reload: None,
        migrate: None,
    }
}

pub unsafe fn plugin_init<P: game::Project + 'static>(
    api: *mut EngineApi,
    state: *mut c_void,
    entry: &'static LauncherEntry,
    scene: &'static AnchorSceneVtable,
) -> i32 {
    boundary(state, "plugin init", 0, || {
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
        if !state_ref.api.is_null() || !state_ref.handle.is_null() {
            return 0;
        }
        state_ref.api = api;
        // SAFETY: both vtable pointers designate immutable static tables.
        let entry_ok = unsafe {
            (api_ref.service_register)(
                api,
                c"launcher.entry".as_ptr(),
                ABI_VERSION,
                ptr::from_ref(entry).cast_mut().cast(),
            )
        };
        if entry_ok == 0 {
            state_ref.api = null_mut();
            return 0;
        }
        let scene_ok = unsafe {
            (api_ref.service_register)(
                api,
                c"anchor.scene".as_ptr(),
                ABI_VERSION,
                ptr::from_ref(scene).cast_mut().cast(),
            )
        };
        if scene_ok == 0 {
            state_ref.api = null_mut();
            return 0;
        }
        1
    })
}

pub unsafe fn plugin_update<P: game::Project + 'static>(
    _ctx: *mut c_void,
    state: *mut c_void,
    _dt: f32,
) -> i32 {
    boundary(state, "plugin update", 0, || {
        if state.is_null() {
            return 0;
        }
        // SAFETY: state is the provider root allocated by c-engine.
        let state_ref = unsafe { &*state.cast::<PluginState>() };
        if state_ref.poisoned() {
            return 0;
        }
        1
    })
}

pub unsafe fn plugin_shutdown<P: game::Project + 'static>(state: *mut c_void) {
    boundary(state, "plugin shutdown", (), || {
        if state.is_null() {
            return;
        }
        // SAFETY: state is the host-allocated provider root; any live handle is owned here.
        let state_ref = unsafe { &mut *state.cast::<PluginState>() };
        finish_session::<P>(state_ref, false);
        state_ref.api = null_mut();
        state_ref.jobs_binding = 0;
        state_ref.resolver = null();
        state_ref.scope = null_mut();
        #[cfg(feature = "alloc-metrics")]
        profile::write_plugin_allocation_report("runtime");
    });
}

#[macro_export]
macro_rules! export_runtime_plugin {
    ($project:ty $(,)?) => {
        $crate::export_runtime_plugin!(
            @emit $project,
            <$project as ::std::default::Default>::default(),
            "plugin_get_desc_runtime"
        );
    };
    ($project:ty, $create:expr $(,)?) => {
        $crate::export_runtime_plugin!(@emit $project, $create, "plugin_get_desc_runtime");
    };
    (@emit $project:ty, $create:expr, $symbol:literal) => {
        const _: () = {
            #[cfg(panic = "abort")]
            compile_error!(
                "runtime plugin requires panic=unwind so exported callbacks can contain project panics"
            );
            fn __anchor_runtime_create() -> $project {
                $create
            }
            unsafe extern "C" fn __anchor_runtime_start(
                opaque: *mut ::std::ffi::c_void,
                context: *const $crate::plugin::LauncherContext,
            ) -> $crate::plugin::Status {
                unsafe {
                    $crate::plugin::entry_start::<$project>(
                        opaque,
                        context,
                        __anchor_runtime_create,
                    )
                }
            }
            static ENTRY: $crate::plugin::LauncherEntry = $crate::plugin::launcher_entry(
                __anchor_runtime_start,
                $crate::plugin::entry_frame::<$project>,
                $crate::plugin::entry_stop::<$project>,
            );
            static SCENE: $crate::plugin::AnchorSceneVtable = $crate::plugin::scene_vtable(
                $crate::plugin::scene_open::<$project>,
                $crate::plugin::scene_save::<$project>,
                $crate::plugin::scene_read_snapshot::<$project>,
                $crate::plugin::scene_read_changes::<$project>,
                $crate::plugin::scene_apply_edits::<$project>,
                $crate::plugin::scene_pick_ray::<$project>,
                $crate::plugin::scene_set_playback::<$project>,
            );
            unsafe extern "C" fn __anchor_runtime_init(
                api: *mut $crate::plugin::EngineApi,
                state: *mut ::std::ffi::c_void,
            ) -> i32 {
                unsafe {
                    $crate::plugin::plugin_init::<$project>(api, state, &ENTRY, &SCENE)
                }
            }
            unsafe extern "C" fn __anchor_runtime_update(
                ctx: *mut ::std::ffi::c_void,
                state: *mut ::std::ffi::c_void,
                dt: f32,
            ) -> i32 {
                unsafe { $crate::plugin::plugin_update::<$project>(ctx, state, dt) }
            }
            unsafe extern "C" fn __anchor_runtime_shutdown(state: *mut ::std::ffi::c_void) {
                unsafe { $crate::plugin::plugin_shutdown::<$project>(state) }
            }
            static DESC: $crate::plugin::PluginDesc = $crate::plugin::plugin_desc(
                c"runtime".as_ptr(),
                __anchor_runtime_init,
                __anchor_runtime_update,
                __anchor_runtime_shutdown,
            );
            #[unsafe(export_name = $symbol)]
            pub extern "C" fn plugin_get_desc() -> *const $crate::plugin::PluginDesc {
                &DESC
            }
        };
    };
}

#[cfg(feature = "empty-plugin")]
crate::export_runtime_plugin!(@emit game::Empty, game::Empty, "plugin_get_desc_runtime");

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use game::{GameSettings, StateCoverage};

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PanicAt {
        Never,
        Update,
        Tick,
        Diagnostics,
    }

    #[derive(Default)]
    struct Probe {
        updates: AtomicUsize,
        ticks: AtomicUsize,
        diagnostics: AtomicUsize,
        drops: AtomicUsize,
    }

    struct ProbeProject {
        probe: Arc<Probe>,
        panic_at: PanicAt,
    }

    impl ProbeProject {
        fn new(panic_at: PanicAt) -> (Self, Arc<Probe>) {
            let probe = Arc::new(Probe::default());
            (
                Self {
                    probe: Arc::clone(&probe),
                    panic_at,
                },
                probe,
            )
        }
    }

    impl game::Project for ProbeProject {
        const CONTENT_ONLY: bool = false;

        fn settings(&self) -> GameSettings {
            GameSettings {
                scripts_enabled: false,
                ..GameSettings::default()
            }
        }

        fn update(&mut self, _ctx: &mut game::Context<'_>, _dt: f32) {
            self.probe.updates.fetch_add(1, Ordering::SeqCst);
            if self.panic_at == PanicAt::Update {
                panic!("probe update panic");
            }
        }

        fn tick(&mut self, _ctx: &mut game::TickContext<'_>) {
            self.probe.ticks.fetch_add(1, Ordering::SeqCst);
            if self.panic_at == PanicAt::Tick {
                panic!("probe tick panic");
            }
        }

        fn write_diagnostics(
            &self,
            _ctx: &game::DiagnosticsContext<'_>,
            out: &mut Vec<u8>,
        ) -> Result<StateCoverage, &'static str> {
            self.probe.diagnostics.fetch_add(1, Ordering::SeqCst);
            if self.panic_at == PanicAt::Diagnostics {
                panic!("probe diagnostics panic");
            }
            out.extend_from_slice(b"probe");
            Ok(StateCoverage::Covered)
        }
    }

    impl Drop for ProbeProject {
        fn drop(&mut self) {
            self.probe.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn test_state() -> Box<PluginState> {
        Box::new(PluginState {
            api: null_mut(),
            handle: null_mut(),
            jobs_binding: 0,
            flags: 0,
            resolver: null(),
            scope: null_mut(),
        })
    }

    fn headless<P: game::Project>(runtime: Runtime<P>) -> Headless<P> {
        Headless {
            runtime,
            max_frames: None,
            max_ticks: None,
            frames: 0,
            ticks: 0,
            last_now_ns: None,
            project: String::new(),
            state_hash: false,
            deterministic: false,
            replay: None,
            asset_report: false,
            render_report: false,
            metrics_path: None,
            fixed_dt_ns: None,
            resolver: null(),
            scope: null_mut(),
            platform_binding: 0,
            input_dropped_reported: false,
            scene_arena: SceneArena::new(),
            edit_created: Vec::new(),
            editor_binding: 0,
            editor_mode: false,
            editor_opened: false,
            editor_scratch: EditorScratch::new(),
            input_events: Vec::new(),
            input_text: String::new(),
        }
    }

    fn install<P: game::Project>(state: &mut PluginState, handle: Headless<P>) {
        state.handle = Box::into_raw(Box::new(handle)).cast::<c_void>();
    }

    fn frame_input(now_ns: u64) -> LauncherFrameInput {
        LauncherFrameInput {
            struct_size: size_of::<LauncherFrameInput>() as u32,
            reserved: 0,
            now_ns,
            frame_index: 0,
            input: null(),
            window: null(),
        }
    }

    fn frame_request() -> LauncherFrameRequest {
        LauncherFrameRequest {
            struct_size: size_of::<LauncherFrameRequest>() as u32,
            action: FRAME_NEXT,
            wake_ns: 0,
            exit_code: 0,
            reserved: 0,
        }
    }

    #[test]
    fn update_panic_poisons_session_and_blocks_further_callbacks() {
        let (project, probe) = ProbeProject::new(PanicAt::Update);
        let mut runtime = Runtime::without_physics(project, true);
        runtime.init_project().unwrap();
        runtime.set_playback(crate::PlaybackState::Playing, game::Capture::default());
        let mut handle = headless(runtime);
        handle.fixed_dt_ns = Some(0);
        let mut state = test_state();
        install(&mut state, handle);
        let state_ptr = (&mut *state) as *mut PluginState as *mut c_void;

        let input = frame_input(1);
        let mut out = frame_request();
        let status = unsafe { entry_frame::<ProbeProject>(state_ptr, &input, &mut out) };
        assert_eq!(status, ERROR);
        assert!(state.poisoned());
        assert_eq!(probe.updates.load(Ordering::SeqCst), 1);

        let again = unsafe { entry_frame::<ProbeProject>(state_ptr, &input, &mut out) };
        assert_eq!(again, ERROR);
        assert_eq!(probe.updates.load(Ordering::SeqCst), 1);
        let mut snapshot = AnchorSceneSnapshot::default();
        let scene = unsafe {
            scene_read_snapshot::<ProbeProject>(
                state_ptr,
                null(),
                (&mut snapshot as *mut AnchorSceneSnapshot).cast(),
            )
        };
        assert_eq!(scene, ERROR);
        assert_eq!(probe.updates.load(Ordering::SeqCst), 1);

        unsafe { entry_stop::<ProbeProject>(state_ptr) };
        assert!(state.handle.is_null());
        assert_eq!(probe.drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn tick_panic_poisons_and_plugin_shutdown_drops_without_callbacks() {
        let (project, probe) = ProbeProject::new(PanicAt::Tick);
        let mut runtime = Runtime::in_process(project, true).unwrap();
        runtime.init_project().unwrap();
        runtime.set_playback(crate::PlaybackState::Playing, game::Capture::default());
        let mut handle = headless(runtime);
        handle.fixed_dt_ns = Some(crate::TICK_INTERVAL_NS);
        let mut state = test_state();
        install(&mut state, handle);
        let state_ptr = (&mut *state) as *mut PluginState as *mut c_void;

        let input = frame_input(1);
        let mut out = frame_request();
        let status = unsafe { entry_frame::<ProbeProject>(state_ptr, &input, &mut out) };
        assert_eq!(status, ERROR);
        assert!(state.poisoned());
        assert_eq!(probe.updates.load(Ordering::SeqCst), 1);
        assert_eq!(probe.ticks.load(Ordering::SeqCst), 1);
        let updates = probe.updates.load(Ordering::SeqCst);
        let ticks = probe.ticks.load(Ordering::SeqCst);

        unsafe { plugin_shutdown::<ProbeProject>(state_ptr) };
        assert!(state.handle.is_null());
        assert_eq!(probe.drops.load(Ordering::SeqCst), 1);
        assert_eq!(probe.updates.load(Ordering::SeqCst), updates);
        assert_eq!(probe.ticks.load(Ordering::SeqCst), ticks);
    }

    #[test]
    fn stop_catches_diagnostics_panic_and_still_releases_the_session() {
        let (project, probe) = ProbeProject::new(PanicAt::Diagnostics);
        let mut runtime = Runtime::without_physics(project, true);
        runtime.init_project().unwrap();
        let mut handle = headless(runtime);
        handle.state_hash = true;
        let mut state = test_state();
        install(&mut state, handle);
        let state_ptr = (&mut *state) as *mut PluginState as *mut c_void;

        unsafe { entry_stop::<ProbeProject>(state_ptr) };
        assert!(state.handle.is_null());
        assert!(state.poisoned());
        assert_eq!(probe.diagnostics.load(Ordering::SeqCst), 1);
        assert_eq!(probe.drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn boundary_marks_state_poisoned_and_returns_fallback() {
        let mut state = test_state();
        let state_ptr = (&mut *state) as *mut PluginState as *mut c_void;
        let value = boundary(state_ptr, "test", ERROR, || -> Status {
            panic!("test boundary panic");
        });
        assert_eq!(value, ERROR);
        assert!(state.poisoned());
    }

    static EDITOR_OPENS: AtomicUsize = AtomicUsize::new(0);
    static EDITOR_CLOSES: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn fake_editor_open(
        _state: *mut c_void,
        config: *const AnchorEditorConfig,
    ) -> Status {
        assert!(!config.is_null());
        EDITOR_OPENS.fetch_add(1, Ordering::SeqCst);
        OK
    }

    unsafe extern "C" fn fake_editor_close(_state: *mut c_void) -> Status {
        EDITOR_CLOSES.fetch_add(1, Ordering::SeqCst);
        OK
    }

    unsafe extern "C" fn fake_editor_begin_frame(
        _state: *mut c_void,
        _input: *const EditorInputPacket,
        _snapshot: *const crate::scene_abi::AnchorSceneSnapshot,
        _assets: *const editor_abi::AnchorEditorAssetView,
        _diagnostics: *const editor_abi::AnchorEditorDiagnostics,
        _out: *mut editor_abi::AnchorEditorFrame,
    ) -> Status {
        UNAVAILABLE
    }

    unsafe extern "C" fn fake_editor_report(
        _state: *mut c_void,
        _report: *const editor_abi::AnchorEditorReport,
    ) -> Status {
        UNAVAILABLE
    }

    unsafe extern "C" fn fake_editor_invalidate(
        _state: *mut c_void,
        _changes: *const asset::abi::AnchorAssetChange,
        _count: u32,
    ) -> Status {
        UNAVAILABLE
    }

    static FAKE_EDITOR: editor_abi::AnchorEditor = editor_abi::AnchorEditor {
        struct_size: size_of::<editor_abi::AnchorEditor>() as u32,
        version: editor_abi::VERSION,
        open: fake_editor_open,
        close: fake_editor_close,
        begin_frame: fake_editor_begin_frame,
        report_results: fake_editor_report,
        invalidate_assets: fake_editor_invalidate,
    };

    unsafe extern "C" fn fake_find(
        _state: *mut c_void,
        _role: LauncherString,
        _out: *mut u32,
    ) -> Status {
        UNAVAILABLE
    }

    unsafe extern "C" fn fake_resolve(
        _state: *mut c_void,
        _binding: u32,
        out: *mut LauncherService,
    ) -> Status {
        if out.is_null() {
            return INVALID;
        }
        unsafe {
            *out = LauncherService {
                ops: (&FAKE_EDITOR as *const editor_abi::AnchorEditor).cast(),
                state: 1 as *mut c_void,
                scope: null_mut(),
            };
        }
        OK
    }

    static FAKE_RESOLVER: LauncherResolver = LauncherResolver {
        abi: LauncherAbi {
            struct_size: size_of::<LauncherResolver>() as u32,
            version: ABI_VERSION,
        },
        find: fake_find,
        resolve: fake_resolve,
    };

    #[test]
    fn editor_guard_closes_opened_provider_on_drop() {
        EDITOR_OPENS.store(0, Ordering::SeqCst);
        EDITOR_CLOSES.store(0, Ordering::SeqCst);
        let (project, _) = ProbeProject::new(PanicAt::Never);
        let runtime = Runtime::without_physics(project, false);
        let scope = 1 as *mut c_void;
        let guard = unsafe {
            open_editor_service(&FAKE_RESOLVER, scope, 1, &runtime)
        }
        .unwrap();
        assert_eq!(EDITOR_OPENS.load(Ordering::SeqCst), 1);
        assert_eq!(EDITOR_CLOSES.load(Ordering::SeqCst), 0);
        drop(guard);
        assert_eq!(EDITOR_CLOSES.load(Ordering::SeqCst), 1);

        let runtime = Runtime::without_physics(ProbeProject::new(PanicAt::Never).0, false);
        let mut guard = unsafe {
            open_editor_service(&FAKE_RESOLVER, scope, 1, &runtime)
        }
        .unwrap();
        guard.disarm();
        drop(guard);
        assert_eq!(EDITOR_CLOSES.load(Ordering::SeqCst), 1);
    }

    static FAKE_JOBS_ABI: LauncherAbi = LauncherAbi {
        struct_size: size_of::<LauncherAbi>() as u32,
        version: ABI_VERSION,
    };

    unsafe extern "C" fn jobs_only_find(
        _state: *mut c_void,
        role: LauncherString,
        out: *mut u32,
    ) -> Status {
        if out.is_null() {
            return INVALID;
        }
        // SAFETY: role bytes are borrowed for this callback.
        let Ok(bytes) = (unsafe { role.as_bytes() }) else {
            return INVALID;
        };
        if bytes == b"launcher.jobs" {
            unsafe { *out = 1 };
            OK
        } else {
            UNAVAILABLE
        }
    }

    unsafe extern "C" fn jobs_only_resolve(
        _state: *mut c_void,
        binding: u32,
        out: *mut LauncherService,
    ) -> Status {
        if binding != 1 || out.is_null() {
            return INVALID;
        }
        unsafe {
            *out = LauncherService {
                ops: (&FAKE_JOBS_ABI as *const LauncherAbi).cast(),
                state: 1 as *mut c_void,
                scope: null_mut(),
            };
        }
        OK
    }

    static JOBS_ONLY_RESOLVER: LauncherResolver = LauncherResolver {
        abi: LauncherAbi {
            struct_size: size_of::<LauncherResolver>() as u32,
            version: ABI_VERSION,
        },
        find: jobs_only_find,
        resolve: jobs_only_resolve,
    };

    fn create_probe() -> ProbeProject {
        ProbeProject::new(PanicAt::Never).0
    }

    #[test]
    fn missing_physics_role_is_a_start_error_not_in_process_fallback() {
        let mut state = test_state();
        let context = LauncherContext {
            struct_size: size_of::<LauncherContext>() as u32,
            reserved: 0,
            args: LauncherString {
                data: null(),
                len: 0,
            },
            initial_window: null(),
            services: &JOBS_ONLY_RESOLVER,
            scope: 1 as *mut c_void,
        };
        let state_ptr = (&mut *state) as *mut PluginState as *mut c_void;
        let status = unsafe { entry_start::<ProbeProject>(state_ptr, &context, create_probe) };
        assert_eq!(status, ERROR);
        assert!(!state.poisoned());
        assert!(state.handle.is_null());
    }

    #[cfg(feature = "render")]
    mod render_cleanup {
        use super::*;

        static RENDER_OPENS: AtomicUsize = AtomicUsize::new(0);
        static RENDER_CLOSES: AtomicUsize = AtomicUsize::new(0);
        static PHYSICS_CLOSES: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn physics_open(
            _state: *mut c_void,
            config: *const physics::abi::AnchorPhysicsWorldConfig,
            capacity: *const physics::abi::AnchorPhysicsCapacity,
        ) -> Status {
            if config.is_null() || capacity.is_null() {
                return INVALID;
            }
            OK
        }

        unsafe extern "C" fn physics_close(_state: *mut c_void) -> Status {
            PHYSICS_CLOSES.fetch_add(1, Ordering::SeqCst);
            OK
        }

        unsafe extern "C" fn physics_reset(_state: *mut c_void) -> Status {
            UNAVAILABLE
        }

        unsafe extern "C" fn physics_configure(
            _state: *mut c_void,
            _settings: *const physics::abi::AnchorPhysicsSettings,
        ) -> Status {
            UNAVAILABLE
        }

        unsafe extern "C" fn physics_stats(
            _state: *mut c_void,
            _out: *mut physics::abi::AnchorPhysicsStats,
        ) -> Status {
            UNAVAILABLE
        }

        unsafe extern "C" fn physics_delta(
            _state: *mut c_void,
            _removals: *const u64,
            _removal_count: u32,
            _upserts: *const physics::abi::AnchorPhysicsBody,
            _upsert_count: u32,
        ) -> Status {
            UNAVAILABLE
        }

        unsafe extern "C" fn physics_query(
            _state: *mut c_void,
            _queries: *const physics::abi::AnchorPhysicsQuery,
            _query_count: u32,
            _hits: *mut physics::abi::AnchorPhysicsHit,
            _hit_capacity: u32,
            _hit_count: *mut u32,
        ) -> Status {
            UNAVAILABLE
        }

        unsafe extern "C" fn physics_step(
            _state: *mut c_void,
            _tick: u64,
            _commands: *const physics::abi::AnchorPhysicsCommand,
            _command_count: u32,
            _poses: *mut physics::abi::AnchorPhysicsPose,
            _pose_capacity: u32,
            _pose_count: *mut u32,
            _contacts: *mut physics::abi::AnchorPhysicsContact,
            _contact_capacity: u32,
            _contact_count: *mut u32,
        ) -> Status {
            UNAVAILABLE
        }

        static FAKE_PHYSICS: physics::abi::AnchorPhysics = physics::abi::AnchorPhysics {
            struct_size: size_of::<physics::abi::AnchorPhysics>() as u32,
            version: physics::abi::VERSION,
            open_world: physics_open,
            reset_world: physics_reset,
            close_world: physics_close,
            configure: physics_configure,
            get_stats: physics_stats,
            apply_body_delta: physics_delta,
            query_batch: physics_query,
            step: physics_step,
        };

        unsafe extern "C" fn render_open(
            _state: *mut c_void,
            surface: *const render::AnchorRenderSurface,
            _settings: *const render::abi::AnchorRenderSettings,
        ) -> Status {
            if surface.is_null() {
                return INVALID;
            }
            RENDER_OPENS.fetch_add(1, Ordering::SeqCst);
            OK
        }

        unsafe extern "C" fn render_close(_state: *mut c_void) -> Status {
            RENDER_CLOSES.fetch_add(1, Ordering::SeqCst);
            OK
        }

        unsafe extern "C" fn render_resize(
            _state: *mut c_void,
            _extent: *const render::abi::AnchorRenderExtent,
        ) -> Status {
            UNAVAILABLE
        }

        unsafe extern "C" fn render_configure(
            _state: *mut c_void,
            _settings: *const render::abi::AnchorRenderSettings,
        ) -> Status {
            UNAVAILABLE
        }

        unsafe extern "C" fn render_submit(
            _state: *mut c_void,
            _resources: *const render::abi::AnchorRenderResources,
        ) -> Status {
            UNAVAILABLE
        }

        unsafe extern "C" fn render_draw(
            _state: *mut c_void,
            _frame: *const render::abi::AnchorRenderFrame,
            _ui: *const render::abi::AnchorRenderUiPacket,
            _out: *mut render::abi::AnchorRenderResult,
        ) -> Status {
            UNAVAILABLE
        }

        unsafe extern "C" fn render_caps(
            _state: *mut c_void,
            _out: *mut render::abi::AnchorRenderCaps,
        ) -> Status {
            UNAVAILABLE
        }

        unsafe extern "C" fn render_stats(
            _state: *mut c_void,
            _out: *mut render::abi::AnchorRenderStats,
        ) -> Status {
            UNAVAILABLE
        }

        unsafe extern "C" fn render_poll(
            _state: *mut c_void,
            _out: *mut render::abi::AnchorRenderResourceResult,
            _capacity: u32,
            _out_count: *mut u32,
        ) -> Status {
            UNAVAILABLE
        }

        static FAKE_RENDER: render::abi::AnchorRender = render::abi::AnchorRender {
            struct_size: size_of::<render::abi::AnchorRender>() as u32,
            version: render::abi::VERSION,
            open: render_open,
            resize: render_resize,
            configure: render_configure,
            close: render_close,
            submit_resources: render_submit,
            draw_frame: render_draw,
            get_caps: render_caps,
            get_stats: render_stats,
            poll_resource_completions: render_poll,
        };

        unsafe extern "C" fn find(
            _state: *mut c_void,
            role: LauncherString,
            out: *mut u32,
        ) -> Status {
            if out.is_null() {
                return INVALID;
            }
            // SAFETY: role bytes are borrowed for this callback.
            let Ok(bytes) = (unsafe { role.as_bytes() }) else {
                return INVALID;
            };
            let binding = match bytes {
                b"launcher.jobs" => 1,
                b"physics" => 2,
                b"render" => 3,
                _ => return UNAVAILABLE,
            };
            unsafe { *out = binding };
            OK
        }

        unsafe extern "C" fn resolve(
            _state: *mut c_void,
            binding: u32,
            out: *mut LauncherService,
        ) -> Status {
            if out.is_null() {
                return INVALID;
            }
            let (ops, state): (*const c_void, *mut c_void) = match binding {
                1 => (
                    (&FAKE_JOBS_ABI as *const LauncherAbi).cast(),
                    1 as *mut c_void,
                ),
                2 => (
                    (&FAKE_PHYSICS as *const physics::abi::AnchorPhysics).cast(),
                    2 as *mut c_void,
                ),
                3 => (
                    (&FAKE_RENDER as *const render::abi::AnchorRender).cast(),
                    3 as *mut c_void,
                ),
                _ => return INVALID,
            };
            unsafe {
                *out = LauncherService {
                    ops,
                    state,
                    scope: null_mut(),
                };
            }
            OK
        }

        static RESOLVER: LauncherResolver = LauncherResolver {
            abi: LauncherAbi {
                struct_size: size_of::<LauncherResolver>() as u32,
                version: ABI_VERSION,
            },
            find,
            resolve,
        };

        #[test]
        fn start_error_after_render_open_closes_provider_and_physics_world() {
            RENDER_OPENS.store(0, Ordering::SeqCst);
            RENDER_CLOSES.store(0, Ordering::SeqCst);
            PHYSICS_CLOSES.store(0, Ordering::SeqCst);
            let mut state = test_state();
            let window = LauncherWindow {
                struct_size: size_of::<LauncherWindow>() as u32,
                surface_kind: 1,
                width_px: 128,
                height_px: 64,
                dpi: 96,
                flags: 1,
                generation: 1,
                window: 1 as *mut c_void,
                instance: null_mut(),
            };
            let args = b"--project missing-project.ron";
            let context = LauncherContext {
                struct_size: size_of::<LauncherContext>() as u32,
                reserved: 0,
                args: LauncherString {
                    data: args.as_ptr(),
                    len: args.len() as u64,
                },
                initial_window: &window,
                services: &RESOLVER,
                scope: 1 as *mut c_void,
            };
            let state_ptr = (&mut *state) as *mut PluginState as *mut c_void;
            let status =
                unsafe { entry_start::<ProbeProject>(state_ptr, &context, create_probe) };
            assert_eq!(status, ERROR);
            assert!(!state.poisoned());
            assert!(state.handle.is_null());
            assert_eq!(RENDER_OPENS.load(Ordering::SeqCst), 1);
            assert_eq!(RENDER_CLOSES.load(Ordering::SeqCst), 1);
            assert_eq!(PHYSICS_CLOSES.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn constructors_are_explicit_about_physics() {
        let none = Runtime::without_physics(ProbeProject::new(PanicAt::Never).0, true);
        assert!(none.physics.is_none());
        let in_process = Runtime::in_process(ProbeProject::new(PanicAt::Never).0, true).unwrap();
        assert!(in_process.physics.is_some());
        let backend = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
        let resolved = Runtime::with_resolved_physics(
            ProbeProject::new(PanicAt::Never).0,
            true,
            backend,
        );
        assert!(resolved.physics.is_some());
    }
}

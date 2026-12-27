//! `launcher.platform/v1` backend over winit for the editor.
//!
//! The main thread owns the winit event loop, the window and every platform callback.

#![allow(non_camel_case_types)]

use std::cell::RefCell;
use std::ffi::{c_char, c_void};
use std::mem::size_of;
use std::ptr::{self, null_mut};
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Fullscreen, Window, WindowId};

const ABI_VERSION: u32 = 1;
const OK: i32 = 0;
const ERROR: i32 = 1;
const INVALID: i32 = 2;
const UNAVAILABLE: i32 = 3;
const QUEUE_FULL: i32 = 4;

const SURFACE_NONE: u32 = 0;
const SURFACE_WIN32: u32 = 1;
const WINDOW_FOCUSED: u32 = 1;
const WINDOW_MINIMIZED: u32 = 2;
const WINDOW_CLOSED: u32 = 4;

const INPUT_KEY_DOWN: u32 = 1;
const INPUT_KEY_UP: u32 = 2;
const INPUT_MOUSE_MOVE: u32 = 3;
const INPUT_MOUSE_BUTTON_DOWN: u32 = 4;
const INPUT_MOUSE_BUTTON_UP: u32 = 5;
const INPUT_MOUSE_WHEEL: u32 = 6;
const INPUT_TEXT: u32 = 10;
const INPUT_IME_PREEDIT: u32 = 11;
const INPUT_DROP_PATH: u32 = 12;
const INPUT_POINTER_MOVE: u32 = 13;

const WINDOW_CLOSE: u32 = 1;
const WINDOW_TITLE: u32 = 2;
const WINDOW_CURSOR: u32 = 3;
const WINDOW_FULLSCREEN: u32 = 4;

const FRAME_NEXT: u32 = 0;
const FRAME_WAIT: u32 = 1;
const FRAME_EXIT: u32 = 2;

type Status = i32;

#[repr(C)]
#[derive(Clone, Copy)]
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

#[repr(C)]
#[derive(Clone, Copy)]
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
#[derive(Clone, Copy)]
struct LauncherInputEvent {
    kind: u32,
    device: u32,
    code: u32,
    a: i32,
    b: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LauncherInput {
    struct_size: u32,
    count: u32,
    events: *const LauncherInputEvent,
    dropped: u64,
    text: LauncherString,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LauncherWindowCommand {
    struct_size: u32,
    kind: u32,
    title: LauncherString,
    a: u32,
    b: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LauncherFrameRequest {
    struct_size: u32,
    action: u32,
    wake_ns: u64,
    exit_code: i32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LauncherPlatformRun {
    struct_size: u32,
    reserved: u32,
    user: *mut c_void,
    now_ns: unsafe extern "C" fn() -> u64,
    begin: unsafe extern "C" fn(*mut c_void, *const LauncherWindow) -> Status,
    on_frame: unsafe extern "C" fn(
        *mut c_void,
        *const LauncherInput,
        *const LauncherWindow,
        *mut LauncherFrameRequest,
    ) -> Status,
    end: unsafe extern "C" fn(*mut c_void),
}

#[repr(C)]
struct LauncherPlatform {
    abi: LauncherAbi,
    open: unsafe extern "C" fn(*mut c_void, LauncherString) -> Status,
    run: unsafe extern "C" fn(*mut c_void, *const LauncherPlatformRun) -> Status,
    command: unsafe extern "C" fn(*mut c_void, *const LauncherWindowCommand) -> Status,
    close: unsafe extern "C" fn(*mut c_void),
}

#[repr(C)]
struct EngineApi {
    api_version: u32,
    struct_size: u32,
    owner: u64,
    host: *mut c_void,
    log: *const c_void,
    prof_zone_id: *const c_void,
    event_register: *const c_void,
    event_subscribe: *const c_void,
    event_post: *const c_void,
    service_register:
        unsafe extern "C" fn(*mut EngineApi, *const c_char, u32, *mut c_void) -> i32,
    service_ref: *const c_void,
    job_submit: *const c_void,
    job_cancelled: *const c_void,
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
    update: unsafe extern "C" fn(*mut ThreadCtx, *mut c_void, f32) -> i32,
    shutdown: unsafe extern "C" fn(*mut c_void),
    on_reload: *const c_void,
    migrate: *const c_void,
}

#[repr(C)]
struct ThreadCtx {
    _opaque: [u8; 0],
}

unsafe impl Sync for PluginDesc {}

#[repr(C)]
struct PluginState {
    api: *mut EngineApi,
    context: *mut c_void,
}

const _: () = {
    assert!(size_of::<LauncherAbi>() == 8);
    assert!(size_of::<LauncherString>() == 16);
    assert!(size_of::<LauncherWindow>() == 48);
    assert!(size_of::<LauncherInputEvent>() == 20);
    assert!(size_of::<LauncherInput>() == 40);
    assert!(size_of::<LauncherWindowCommand>() == 32);
    assert!(size_of::<LauncherFrameRequest>() == 24);
    assert!(size_of::<LauncherPlatformRun>() == 48);
    assert!(size_of::<LauncherPlatform>() == 40);
    assert!(size_of::<EngineApi>() == 96);
    assert!(size_of::<PluginDesc>() == 136);
    assert!(size_of::<PluginState>() == 16);
};

enum PendingWindowCommand {
    Close,
    Title(String),
    Cursor { visible: bool, locked: bool },
    Fullscreen(bool),
}

struct NativeShared {
    commands: RefCell<Vec<PendingWindowCommand>>,
    cursor_visible: RefCell<bool>,
    cursor_locked: RefCell<bool>,
    fullscreen: RefCell<bool>,
}

impl NativeShared {
    fn new() -> Self {
        Self {
            commands: RefCell::new(Vec::new()),
            cursor_visible: RefCell::new(true),
            cursor_locked: RefCell::new(false),
            fullscreen: RefCell::new(false),
        }
    }
}

struct PlatformContext {
    event_loop: Option<EventLoop<()>>,
    shared: *mut NativeShared,
    result: Status,
}

struct App {
    shared: *mut NativeShared,
    window: Option<Window>,
    callbacks: LauncherPlatformRun,
    began: bool,
    ended: bool,
    status: Status,
    pending_events: Vec<LauncherInputEvent>,
    pending_text: Vec<u8>,
    width_px: u32,
    height_px: u32,
    dpi: u32,
    flags: u32,
    generation: u64,
    last_request: LauncherFrameRequest,
    wake_at: Option<Instant>,
    closed: bool,
    ime_active: bool,
}

impl App {
    fn push_event(&mut self, kind: u32, device: u32, code: u32, a: i32, b: i32) {
        if self.pending_events.len() < 4096 {
            self.pending_events.push(LauncherInputEvent {
                kind,
                device,
                code,
                a,
                b,
            });
        }
    }

    fn push_text(&mut self, kind: u32, text: &str) {
        let offset = self.pending_text.len();
        self.pending_text.extend_from_slice(text.as_bytes());
        let len = self.pending_text.len() - offset;
        self.push_event(kind, 0, 0, offset as i32, len as i32);
    }

    fn snapshot(&self) -> LauncherWindow {
        let (mut window, mut instance) = (ptr::null_mut(), ptr::null_mut());
        let mut surface_kind = SURFACE_NONE;
        #[cfg(windows)]
        if let Some(native) = self.window.as_ref() {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(handle) = native.window_handle()
                && let RawWindowHandle::Win32(handle) = handle.as_raw()
            {
                surface_kind = SURFACE_WIN32;
                window = handle.hwnd.get() as *mut c_void;
                instance = handle
                    .hinstance
                    .map(|value| value.get() as *mut c_void)
                    .unwrap_or(ptr::null_mut());
            }
        }
        let _ = (surface_kind, window, instance);
        LauncherWindow {
            struct_size: size_of::<LauncherWindow>() as u32,
            surface_kind,
            width_px: self.width_px,
            height_px: self.height_px,
            dpi: self.dpi,
            flags: self.flags | if self.closed { WINDOW_CLOSED } else { 0 },
            generation: self.generation,
            window,
            instance,
        }
    }

    fn update_size(&mut self, size: PhysicalSize<u32>) {
        if self.width_px != size.width || self.height_px != size.height {
            self.width_px = size.width;
            self.height_px = size.height;
            self.generation = self.generation.saturating_add(1);
        }
    }

    fn apply_commands(&mut self, event_loop: &ActiveEventLoop) {
        let commands = {
            // SAFETY: shared is valid for the run call.
            let shared = unsafe { &*self.shared };
            std::mem::take(&mut *shared.commands.borrow_mut())
        };
        for command in commands {
            let Some(window) = self.window.as_ref() else {
                continue;
            };
            match command {
                PendingWindowCommand::Close => {
                    self.closed = true;
                    event_loop.exit();
                }
                PendingWindowCommand::Title(title) => window.set_title(&title),
                PendingWindowCommand::Cursor { visible, locked } => {
                    // SAFETY: shared is valid for the run call.
                    let shared = unsafe { &*self.shared };
                    *shared.cursor_visible.borrow_mut() = visible;
                    *shared.cursor_locked.borrow_mut() = locked;
                    window.set_cursor_visible(visible);
                    if locked {
                        let _ = window
                            .set_cursor_grab(CursorGrabMode::Locked)
                            .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined));
                    } else {
                        let _ = window.set_cursor_grab(CursorGrabMode::None);
                    }
                }
                PendingWindowCommand::Fullscreen(enabled) => {
                    // SAFETY: shared is valid for the run call.
                    let shared = unsafe { &*self.shared };
                    *shared.fullscreen.borrow_mut() = enabled;
                    window.set_fullscreen(enabled.then_some(Fullscreen::Borderless(None)));
                }
            }
        }
    }

    fn run_frame(&mut self, event_loop: &ActiveEventLoop) {
        if !self.began || self.ended || self.closed {
            return;
        }
        self.apply_commands(event_loop);
        let window = self.snapshot();
        let input = LauncherInput {
            struct_size: size_of::<LauncherInput>() as u32,
            count: self.pending_events.len() as u32,
            events: if self.pending_events.is_empty() {
                ptr::null()
            } else {
                self.pending_events.as_ptr()
            },
            dropped: 0,
            text: LauncherString {
                data: if self.pending_text.is_empty() {
                    ptr::null()
                } else {
                    self.pending_text.as_ptr()
                },
                len: self.pending_text.len() as u64,
            },
        };
        let mut request = LauncherFrameRequest {
            struct_size: size_of::<LauncherFrameRequest>() as u32,
            action: FRAME_NEXT,
            wake_ns: 0,
            exit_code: 0,
            reserved: 0,
        };
        // SAFETY: callbacks were supplied by the launcher and user is its host pointer.
        let status = unsafe { (self.callbacks.on_frame)(self.callbacks.user, &input, &window, &mut request) };
        self.pending_events.clear();
        self.pending_text.clear();
        self.status = status;
        if status != OK {
            event_loop.exit();
            return;
        }
        match request.action {
            FRAME_EXIT => {
                self.closed = true;
                event_loop.exit();
            }
            FRAME_WAIT => {
                self.wake_at = Some(if request.wake_ns == 0 {
                    Instant::now()
                } else {
                    // SAFETY: the launcher supplied now_ns for this session.
                    let now = unsafe { (self.callbacks.now_ns)() };
                    let delta = request.wake_ns.saturating_sub(now);
                    Instant::now() + Duration::from_nanos(delta.min(1_000_000_000))
                });
                self.last_request = request;
            }
            _ => {
                self.wake_at = None;
                self.last_request = request;
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Anchor Engine")
            .with_inner_size(LogicalSize::new(1280.0, 720.0));
        let window = match event_loop.create_window(attrs) {
            Ok(window) => window,
            Err(err) => {
                eprintln!("window: create failed: {err}");
                self.status = ERROR;
                event_loop.exit();
                return;
            }
        };
        let _ = window.set_ime_allowed(true);
        let size = window.inner_size();
        let scale = window.scale_factor();
        self.width_px = size.width;
        self.height_px = size.height;
        self.dpi = (scale * 96.0).round().max(48.0) as u32;
        self.generation = 1;
        self.flags = WINDOW_FOCUSED;
        self.window = Some(window);
        let snapshot = self.snapshot();
        // SAFETY: callbacks and user are the launcher's begin hook.
        let status = unsafe { (self.callbacks.begin)(self.callbacks.user, &snapshot) };
        if status != OK {
            self.status = status;
            event_loop.exit();
            return;
        }
        self.began = true;
        event_loop.set_control_flow(ControlFlow::Poll);
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let is_redraw = matches!(event, WindowEvent::RedrawRequested);
        match event {
            WindowEvent::CloseRequested => {
                self.closed = true;
                event_loop.exit();
            }
            WindowEvent::Destroyed => {
                self.closed = true;
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                self.update_size(size);
                self.flags &= !WINDOW_MINIMIZED;
                if size.width == 0 || size.height == 0 {
                    self.flags |= WINDOW_MINIMIZED;
                }
            }
            WindowEvent::ScaleFactorChanged {
                scale_factor,
                mut inner_size_writer,
            } => {
                let _ = &mut inner_size_writer;
                self.dpi = (scale_factor * 96.0).round().max(48.0) as u32;
                if let Some(window) = self.window.as_ref() {
                    self.update_size(window.inner_size());
                }
                self.generation = self.generation.saturating_add(1);
            }
            WindowEvent::Focused(focused) => {
                if focused {
                    self.flags |= WINDOW_FOCUSED;
                } else {
                    self.flags &= !WINDOW_FOCUSED;
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key
                    && let Some((vk, extended)) = map_key(code)
                {
                    let kind = if event.state == ElementState::Pressed {
                        INPUT_KEY_DOWN
                    } else {
                        INPUT_KEY_UP
                    };
                    self.push_event(
                        kind,
                        0,
                        vk,
                        if event.state == ElementState::Pressed { 1 } else { 0 },
                        i32::from(extended),
                    );
                    if event.state == ElementState::Pressed && !self.ime_active {
                        if let Some(text) = event.text.as_ref()
                            && !text.is_empty()
                        {
                            self.push_text(INPUT_TEXT, text);
                        }
                    }
                }
            }
            WindowEvent::Ime(ime) => match ime {
                Ime::Preedit(text, _) => {
                    self.ime_active = !text.is_empty();
                    self.push_text(INPUT_IME_PREEDIT, &text);
                }
                Ime::Commit(text) => {
                    self.ime_active = false;
                    if !text.is_empty() {
                        self.push_text(INPUT_TEXT, &text);
                    }
                }
                Ime::Disabled => {
                    self.ime_active = false;
                }
                _ => {}
            },
            WindowEvent::CursorMoved { position, .. } => {
                let x = position.x.round() as i32;
                let y = position.y.round() as i32;
                self.push_event(INPUT_POINTER_MOVE, 0, 0, x, y);
            }
            WindowEvent::CursorEntered { .. } | WindowEvent::CursorLeft { .. } => {}
            WindowEvent::MouseInput { state, button, .. } => {
                let code = match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 1,
                    MouseButton::Middle => 2,
                    MouseButton::Back => 3,
                    MouseButton::Forward => 4,
                    MouseButton::Other(value) => u32::from(value),
                };
                let kind = if state == ElementState::Pressed {
                    INPUT_MOUSE_BUTTON_DOWN
                } else {
                    INPUT_MOUSE_BUTTON_UP
                };
                self.push_event(
                    kind,
                    0,
                    code,
                    if state == ElementState::Pressed { 1 } else { 0 },
                    0,
                );
            }
            WindowEvent::MouseWheel { delta, .. } => match delta {
                MouseScrollDelta::LineDelta(x, y) => {
                    self.push_event(INPUT_MOUSE_WHEEL, 0, 0, (y * 120.0).round() as i32, 0);
                    if x != 0.0 {
                        self.push_event(INPUT_MOUSE_WHEEL, 0, 1, (x * 120.0).round() as i32, 0);
                    }
                }
                MouseScrollDelta::PixelDelta(PhysicalPosition { x, y }) => {
                    self.push_event(INPUT_MOUSE_WHEEL, 0, 0, y.round() as i32, 0);
                    if x != 0.0 {
                        self.push_event(INPUT_MOUSE_WHEEL, 0, 1, x.round() as i32, 0);
                    }
                }
            },
            WindowEvent::DroppedFile(path) => {
                self.push_text(INPUT_DROP_PATH, &path.to_string_lossy());
            }
            WindowEvent::RedrawRequested => {
                self.run_frame(event_loop);
            }
            _ => {}
        }
        if !is_redraw
            && let Some(window) = self.window.as_ref()
            && !self.closed
        {
            window.request_redraw();
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: winit::event::DeviceId,
        event: winit::event::DeviceEvent,
    ) {
        if let winit::event::DeviceEvent::MouseMotion { delta } = event {
            self.push_event(
                INPUT_MOUSE_MOVE,
                0,
                0,
                delta.0.round() as i32,
                delta.1.round() as i32,
            );
        }
    }

    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: winit::event::StartCause) {
        if matches!(
            cause,
            winit::event::StartCause::ResumeTimeReached { .. } | winit::event::StartCause::Poll
        ) {
            if let Some(window) = self.window.as_ref() {
                window.request_redraw();
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.closed || !self.began || self.ended {
            event_loop.exit();
            return;
        }
        let flow = match self.last_request.action {
            FRAME_WAIT => {
                let wake = self.wake_at.unwrap_or_else(Instant::now);
                if wake <= Instant::now() {
                    if let Some(window) = self.window.as_ref() {
                        window.request_redraw();
                    }
                    ControlFlow::Poll
                } else {
                    ControlFlow::WaitUntil(wake)
                }
            }
            _ => {
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
                ControlFlow::Poll
            }
        };
        event_loop.set_control_flow(flow);
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if self.began && !self.ended {
            // SAFETY: end is required once after successful begin.
            unsafe { (self.callbacks.end)(self.callbacks.user) };
            self.ended = true;
        }
    }
}

fn map_key(code: KeyCode) -> Option<(u32, bool)> {
    Some(match code {
        KeyCode::KeyA => (0x41, false),
        KeyCode::KeyB => (0x42, false),
        KeyCode::KeyC => (0x43, false),
        KeyCode::KeyD => (0x44, false),
        KeyCode::KeyE => (0x45, false),
        KeyCode::KeyF => (0x46, false),
        KeyCode::KeyG => (0x47, false),
        KeyCode::KeyH => (0x48, false),
        KeyCode::KeyI => (0x49, false),
        KeyCode::KeyJ => (0x4a, false),
        KeyCode::KeyK => (0x4b, false),
        KeyCode::KeyL => (0x4c, false),
        KeyCode::KeyM => (0x4d, false),
        KeyCode::KeyN => (0x4e, false),
        KeyCode::KeyO => (0x4f, false),
        KeyCode::KeyP => (0x50, false),
        KeyCode::KeyQ => (0x51, false),
        KeyCode::KeyR => (0x52, false),
        KeyCode::KeyS => (0x53, false),
        KeyCode::KeyT => (0x54, false),
        KeyCode::KeyU => (0x55, false),
        KeyCode::KeyV => (0x56, false),
        KeyCode::KeyW => (0x57, false),
        KeyCode::KeyX => (0x58, false),
        KeyCode::KeyY => (0x59, false),
        KeyCode::KeyZ => (0x5a, false),
        KeyCode::Digit0 => (0x30, false),
        KeyCode::Digit1 => (0x31, false),
        KeyCode::Digit2 => (0x32, false),
        KeyCode::Digit3 => (0x33, false),
        KeyCode::Digit4 => (0x34, false),
        KeyCode::Digit5 => (0x35, false),
        KeyCode::Digit6 => (0x36, false),
        KeyCode::Digit7 => (0x37, false),
        KeyCode::Digit8 => (0x38, false),
        KeyCode::Digit9 => (0x39, false),
        KeyCode::ArrowLeft => (0x25, true),
        KeyCode::ArrowUp => (0x26, true),
        KeyCode::ArrowRight => (0x27, true),
        KeyCode::ArrowDown => (0x28, true),
        KeyCode::ShiftLeft => (0x10, false),
        KeyCode::ShiftRight => (0x10, true),
        KeyCode::ControlLeft => (0x11, false),
        KeyCode::ControlRight => (0x11, true),
        KeyCode::AltLeft => (0x12, false),
        KeyCode::AltRight => (0x12, true),
        KeyCode::SuperLeft => (0x5b, false),
        KeyCode::SuperRight => (0x5c, true),
        KeyCode::Escape => (0x1b, false),
        KeyCode::Space => (0x20, false),
        KeyCode::Backspace => (0x08, false),
        KeyCode::Tab => (0x09, false),
        KeyCode::Enter => (0x0d, false),
        KeyCode::Delete => (0x2e, true),
        KeyCode::Home => (0x24, true),
        KeyCode::End => (0x23, true),
        KeyCode::PageUp => (0x21, true),
        KeyCode::PageDown => (0x22, true),
        KeyCode::F1 => (0x70, false),
        KeyCode::F2 => (0x71, false),
        KeyCode::F3 => (0x72, false),
        KeyCode::F4 => (0x73, false),
        KeyCode::F5 => (0x74, false),
        KeyCode::F6 => (0x75, false),
        KeyCode::F7 => (0x76, false),
        KeyCode::F8 => (0x77, false),
        KeyCode::F9 => (0x78, false),
        KeyCode::F10 => (0x79, false),
        KeyCode::F11 => (0x7a, false),
        KeyCode::F12 => (0x7b, false),
        _ => return None,
    })
}

unsafe extern "C" fn platform_open(opaque: *mut c_void, _args: LauncherString) -> Status {
    if opaque.is_null() {
        return INVALID;
    }
    // SAFETY: opaque is PluginState allocated by c-engine.
    let state = unsafe { &mut *opaque.cast::<PluginState>() };
    if !state.context.is_null() {
        return INVALID;
    }
    let event_loop = match EventLoop::builder().build() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            eprintln!("window: event loop init failed: {err}");
            return ERROR;
        }
    };
    let shared = Box::into_raw(Box::new(NativeShared::new()));
    let context = Box::into_raw(Box::new(PlatformContext {
        event_loop: Some(event_loop),
        shared,
        result: OK,
    }));
    state.context = context.cast();
    OK
}

unsafe extern "C" fn platform_run(
    opaque: *mut c_void,
    callbacks: *const LauncherPlatformRun,
) -> Status {
    if opaque.is_null() || callbacks.is_null() {
        return INVALID;
    }
    // SAFETY: opaque is PluginState and callbacks is borrowed for this call.
    let state = unsafe { &mut *opaque.cast::<PluginState>() };
    if state.context.is_null() {
        return UNAVAILABLE;
    }
    // SAFETY: context was allocated in platform_open and cleared in platform_close.
    let context = unsafe { &mut *state.context.cast::<PlatformContext>() };
    let Some(event_loop) = context.event_loop.take() else {
        return INVALID;
    };
    // SAFETY: callbacks points to the launcher's run descriptor for this call.
    let callbacks = unsafe { *callbacks };
    if callbacks.struct_size < size_of::<LauncherPlatformRun>() as u32
        || callbacks.begin as *const () as usize == 0
        || callbacks.on_frame as *const () as usize == 0
        || callbacks.end as *const () as usize == 0
        || callbacks.now_ns as *const () as usize == 0
    {
        return INVALID;
    }
    let mut app = App {
        shared: context.shared,
        window: None,
        callbacks,
        began: false,
        ended: false,
        status: OK,
        pending_events: Vec::new(),
        pending_text: Vec::new(),
        width_px: 1280,
        height_px: 720,
        dpi: 96,
        flags: 0,
        generation: 1,
        last_request: LauncherFrameRequest {
            struct_size: size_of::<LauncherFrameRequest>() as u32,
            action: FRAME_NEXT,
            wake_ns: 0,
            exit_code: 0,
            reserved: 0,
        },
        wake_at: None,
        closed: false,
        ime_active: false,
    };
    let status = match event_loop.run_app(&mut app) {
        Ok(()) => {
            if app.began && !app.ended {
                // SAFETY: end is required once after successful begin.
                unsafe { (callbacks.end)(callbacks.user) };
            }
            app.status
        }
        Err(err) => {
            eprintln!("window: event loop failed: {err}");
            if app.began && !app.ended {
                // SAFETY: end is required once after successful begin.
                unsafe { (callbacks.end)(callbacks.user) };
            }
            ERROR
        }
    };
    context.result = status;
    status
}

unsafe extern "C" fn platform_command(
    opaque: *mut c_void,
    command: *const LauncherWindowCommand,
) -> Status {
    if opaque.is_null() || command.is_null() {
        return INVALID;
    }
    // SAFETY: opaque is PluginState; command is borrowed for this call.
    let state = unsafe { &*opaque.cast::<PluginState>() };
    if state.context.is_null() {
        return UNAVAILABLE;
    }
    // SAFETY: context is live for the session.
    let context = unsafe { &*state.context.cast::<PlatformContext>() };
    // SAFETY: command is a caller-owned descriptor for this call.
    let command = unsafe { &*command };
    if command.struct_size < size_of::<LauncherWindowCommand>() as u32 {
        return INVALID;
    }
    let pending = match command.kind {
        WINDOW_CLOSE => PendingWindowCommand::Close,
        WINDOW_TITLE => {
            if command.title.len > 128
                || (command.title.len != 0 && command.title.data.is_null())
            {
                return INVALID;
            }
            // SAFETY: title bytes were validated and are borrowed for this call.
            let bytes = if command.title.len == 0 {
                &[][..]
            } else {
                unsafe { std::slice::from_raw_parts(command.title.data, command.title.len as usize) }
            };
            let title = match std::str::from_utf8(bytes) {
                Ok(text) => text.to_string(),
                Err(_) => return INVALID,
            };
            PendingWindowCommand::Title(title)
        }
        WINDOW_CURSOR => PendingWindowCommand::Cursor {
            visible: command.a != 0,
            locked: command.b != 0,
        },
        WINDOW_FULLSCREEN => PendingWindowCommand::Fullscreen(command.a != 0),
        _ => return INVALID,
    };
    // SAFETY: shared is live for the session.
    let shared = unsafe { &*context.shared };
    let mut queue = shared.commands.borrow_mut();
    if queue.len() >= 16 {
        return QUEUE_FULL;
    }
    queue.push(pending);
    OK
}

unsafe extern "C" fn platform_close(opaque: *mut c_void) {
    if opaque.is_null() {
        return;
    }
    // SAFETY: opaque is PluginState allocated by c-engine.
    let state = unsafe { &mut *opaque.cast::<PluginState>() };
    if state.context.is_null() {
        return;
    }
    // SAFETY: context was allocated in platform_open.
    let context = unsafe { Box::from_raw(state.context.cast::<PlatformContext>()) };
    if !context.shared.is_null() {
        // SAFETY: shared was allocated in platform_open alongside context.
        unsafe { drop(Box::from_raw(context.shared)) };
    }
    state.context = null_mut();
}

static PLATFORM: LauncherPlatform = LauncherPlatform {
    abi: LauncherAbi {
        struct_size: size_of::<LauncherPlatform>() as u32,
        version: ABI_VERSION,
    },
    open: platform_open,
    run: platform_run,
    command: platform_command,
    close: platform_close,
};

unsafe extern "C" fn plugin_init(api: *mut EngineApi, opaque: *mut c_void) -> i32 {
    if api.is_null() || opaque.is_null() {
        return 0;
    }
    // SAFETY: c-engine passes the versioned API table and zeroed host state.
    let api_ptr = api;
    let api = unsafe { &*api_ptr };
    if api.api_version != ABI_VERSION || api.struct_size < size_of::<EngineApi>() as u32 {
        return 0;
    }
    // SAFETY: state is the zeroed host root.
    let state = unsafe { &mut *opaque.cast::<PluginState>() };
    if !state.api.is_null() {
        return 0;
    }
    state.api = api_ptr;
    // SAFETY: api_ptr is the live launcher API table and PLATFORM is immutable static data.
    let registered = unsafe {
        (api.service_register)(
            api_ptr,
            c"launcher.platform".as_ptr(),
            ABI_VERSION,
            ptr::from_ref(&PLATFORM).cast_mut().cast(),
        )
    };
    if registered == 0 {
        state.api = null_mut();
        return 0;
    }
    1
}

unsafe extern "C" fn plugin_update(
    _ctx: *mut ThreadCtx,
    _opaque: *mut c_void,
    _dt: f32,
) -> i32 {
    1
}

unsafe extern "C" fn plugin_shutdown(opaque: *mut c_void) {
    if opaque.is_null() {
        return;
    }
    // SAFETY: state is the host provider root.
    let state = unsafe { &mut *opaque.cast::<PluginState>() };
    if !state.context.is_null() {
        // SAFETY: context is owned by this provider root.
        unsafe { platform_close(opaque) };
    }
    state.api = null_mut();
    #[cfg(feature = "alloc-metrics")]
    profile::write_plugin_allocation_report("winit");
}

static DESC: PluginDesc = PluginDesc {
    api_version: ABI_VERSION,
    struct_size: size_of::<PluginDesc>() as u32,
    name: c"winit".as_ptr(),
    version: 1,
    state_size: size_of::<PluginState>(),
    deps: [ptr::null(); 8],
    init: plugin_init,
    update: plugin_update,
    shutdown: plugin_shutdown,
    on_reload: ptr::null(),
    migrate: ptr::null(),
};

#[unsafe(export_name = "plugin_get_desc_winit")]
pub extern "C" fn plugin_get_desc() -> *const PluginDesc {
    &DESC
}

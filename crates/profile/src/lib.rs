//! Instrumentation for Tracy. With the `tracy` feature off, every call compiles to nothing.
//!
//! The pinned client speaks the Tracy 0.15 protocol (`tracy-client-sys` 0.31).
//! Use Tracy Profiler **0.15.x** — other GUI versions will fail to talk to the client.
//!
//! GPU contexts must be created only after the profiler connects (`ondemand`); creating
//! them earlier can crash the Tracy GUI (see wolfpld/tracy#1150).

use std::alloc::{GlobalAlloc, Layout};
use std::io::Write;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

static ALLOC_EVENTS: AtomicU64 = AtomicU64::new(0);
static REALLOC_EVENTS: AtomicU64 = AtomicU64::new(0);
static DEALLOC_EVENTS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static REALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static DEALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_BYTES: AtomicI64 = AtomicI64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllocationStats {
    pub allocs: u64,
    pub reallocs: u64,
    pub deallocs: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllocationMetrics {
    pub alloc_events: u64,
    pub realloc_events: u64,
    pub dealloc_events: u64,
    pub alloc_bytes: u64,
    pub realloc_bytes: u64,
    pub dealloc_bytes: u64,
    pub live_bytes: i64,
}

pub fn allocation_stats() -> AllocationStats {
    AllocationStats {
        allocs: ALLOC_EVENTS.load(Ordering::Relaxed),
        reallocs: REALLOC_EVENTS.load(Ordering::Relaxed),
        deallocs: DEALLOC_EVENTS.load(Ordering::Relaxed),
    }
}

/// Allocation events, requested bytes and live requested bytes observed by this module's
/// allocator. Each Rust cdylib built with its `alloc-metrics` feature has its own copy of these
/// counters; a single plugin's counters are never a process-wide result.
pub fn allocation_metrics() -> AllocationMetrics {
    AllocationMetrics {
        alloc_events: ALLOC_EVENTS.load(Ordering::Relaxed),
        realloc_events: REALLOC_EVENTS.load(Ordering::Relaxed),
        dealloc_events: DEALLOC_EVENTS.load(Ordering::Relaxed),
        alloc_bytes: ALLOC_BYTES.load(Ordering::Relaxed),
        realloc_bytes: REALLOC_BYTES.load(Ordering::Relaxed),
        dealloc_bytes: DEALLOC_BYTES.load(Ordering::Relaxed),
        live_bytes: LIVE_BYTES.load(Ordering::Relaxed),
    }
}

/// Appends one JSONL allocation-scope record to the file named by `ANCHOR_ALLOC_REPORT`.
/// Best-effort: a missing env var or unwritable file leaves the run unaffected.
pub fn write_plugin_allocation_report(plugin: &str) {
    let Ok(path) = std::env::var("ANCHOR_ALLOC_REPORT") else {
        return;
    };
    let metrics = allocation_metrics();
    let line = format!(
        "{{\"plugin\":\"{}\",\"scope\":\"module_global_allocator\",\"alloc_events\":{},\"realloc_events\":{},\"dealloc_events\":{},\"alloc_bytes\":{},\"realloc_bytes\":{},\"dealloc_bytes\":{},\"live_bytes\":{}}}\n",
        plugin.replace('"', "\\\""),
        metrics.alloc_events,
        metrics.realloc_events,
        metrics.dealloc_events,
        metrics.alloc_bytes,
        metrics.realloc_bytes,
        metrics.dealloc_bytes,
        metrics.live_bytes,
    );
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Wraps an allocator with event and requested-byte counters. Installing it as the global
/// allocator requires a crate-level `#[global_allocator]` under the `alloc-metrics` feature.
pub struct TrackingAllocator<A> {
    inner: A,
}

impl<A> TrackingAllocator<A> {
    pub const fn new(inner: A) -> Self {
        Self { inner }
    }
}

// SAFETY: every method forwards to `inner` unchanged; counters are added around the call.
unsafe impl<A: GlobalAlloc> GlobalAlloc for TrackingAllocator<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_EVENTS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        LIVE_BYTES.fetch_add(layout.size() as i64, Ordering::Relaxed);
        // SAFETY: the caller's layout contract is forwarded unchanged to `inner`.
        unsafe { self.inner.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        DEALLOC_EVENTS.fetch_add(1, Ordering::Relaxed);
        DEALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        LIVE_BYTES.fetch_sub(layout.size() as i64, Ordering::Relaxed);
        // SAFETY: `pointer` came from a matching `alloc` on `inner`.
        unsafe { self.inner.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        REALLOC_EVENTS.fetch_add(1, Ordering::Relaxed);
        REALLOC_BYTES.fetch_add(size as u64, Ordering::Relaxed);
        LIVE_BYTES.fetch_add(size as i64 - layout.size() as i64, Ordering::Relaxed);
        // SAFETY: `pointer` came from `alloc` and `size` is the requested new size.
        unsafe { self.inner.realloc(pointer, layout, size) }
    }
}

/// Wraps a `GlobalAlloc` and counts calls for the baseline report. The fixture binary installs it
/// through `anchor::profile`; the engine binary keeps its Tracy allocator.
pub struct CountingAllocator<A> {
    inner: A,
}

impl<A> CountingAllocator<A> {
    pub const fn new(inner: A) -> Self {
        Self { inner }
    }
}

// SAFETY: every method forwards to `inner` unchanged; the counters are the only added work.
unsafe impl<A: GlobalAlloc> GlobalAlloc for CountingAllocator<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_EVENTS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's layout contract is forwarded unchanged to `inner`.
        unsafe { self.inner.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        DEALLOC_EVENTS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: `pointer` came from a matching `alloc` on `inner`.
        unsafe { self.inner.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        REALLOC_EVENTS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: `pointer` came from `alloc` and `size` is the requested new size.
        unsafe { self.inner.realloc(pointer, layout, size) }
    }
}

pub const COLOR_FRAME: u32 = 0x42A5F5;
pub const COLOR_SCENE: u32 = 0x66BB6A;
pub const COLOR_RENDER: u32 = 0xFFA726;
pub const COLOR_EDITOR: u32 = 0xAB47BC;
pub const COLOR_ASSET: u32 = 0xFFEE58;
pub const COLOR_PHYSICS: u32 = 0x26C6DA;
pub const COLOR_GAME: u32 = 0xEC407A;

#[cfg(feature = "tracy")]
mod enabled {
    use std::sync::atomic::{AtomicI64, Ordering};

    pub use tracy_client::{
        GpuContext, GpuContextType, GpuSpan, ProfiledAllocator, SpanLocation, register_demangler,
    };

    static DEVICE_BYTES: AtomicI64 = AtomicI64::new(0);
    static HOST_BYTES: AtomicI64 = AtomicI64::new(0);

    register_demangler!();

    pub fn start() {
        let client = tracy_client::Client::start();
        client.set_thread_name("main");
        configure_plots(&client);
    }

    fn configure_plots(client: &tracy_client::Client) {
        let number = tracy_client::PlotConfiguration::default();
        let memory =
            tracy_client::PlotConfiguration::default().format(tracy_client::PlotFormat::Memory);
        client.plot_config(tracy_client::plot_name!("frame.ms"), number.clone());
        client.plot_config(tracy_client::plot_name!("scene.entities"), number.clone());
        client.plot_config(tracy_client::plot_name!("scene.draws"), number.clone());
        client.plot_config(tracy_client::plot_name!("scene.lights"), number.clone());
        client.plot_config(tracy_client::plot_name!("physics.bodies"), number.clone());
        client.plot_config(tracy_client::plot_name!("render.batches"), number.clone());
        client.plot_config(
            tracy_client::plot_name!("textures.resident"),
            number.clone(),
        );
        client.plot_config(tracy_client::plot_name!("textures.inflight"), number);
        client.plot_config(tracy_client::plot_name!("gpu.device_bytes"), memory.clone());
        client.plot_config(tracy_client::plot_name!("gpu.host_bytes"), memory);
    }

    pub fn set_thread_name(name: &str) {
        if let Some(client) = tracy_client::Client::running() {
            client.set_thread_name(name);
        }
    }

    pub fn frame_mark() {
        if let Some(client) = tracy_client::Client::running() {
            client.frame_mark();
        }
    }

    pub fn message(text: &str) {
        if let Some(client) = tracy_client::Client::running() {
            client.message(text, 0);
        }
    }

    pub fn connected() -> bool {
        tracy_client::Client::is_connected()
    }

    pub fn frame_image(rgba: &[u8], width: u16, height: u16, offset: u8) {
        if !connected() {
            return;
        }
        if let Some(client) = tracy_client::Client::running() {
            client.frame_image(rgba, width, height, offset, false);
        }
    }

    pub struct SpanGuard {
        _span: Option<tracy_client::Span>,
    }

    pub fn begin_span(location: &'static SpanLocation, color: u32) -> SpanGuard {
        let Some(client) = tracy_client::Client::running() else {
            return SpanGuard { _span: None };
        };
        let span = client.span(location, 0);
        if color != 0 {
            span.emit_color(color);
        }
        SpanGuard { _span: Some(span) }
    }

    pub struct FrameGuard {
        _frame: Option<tracy_client::Frame>,
    }

    pub fn begin_frame(name: tracy_client::FrameName) -> FrameGuard {
        FrameGuard {
            _frame: tracy_client::Client::running().map(|client| client.non_continuous_frame(name)),
        }
    }

    pub struct FiberGuard {
        active: bool,
    }

    pub fn enter_fiber() -> FiberGuard {
        unsafe { tracy_client::sys::___tracy_fiber_enter(fiber_name()) };
        FiberGuard { active: true }
    }

    impl Drop for FiberGuard {
        fn drop(&mut self) {
            if self.active {
                unsafe { tracy_client::sys::___tracy_fiber_leave() };
            }
        }
    }

    fn fiber_name() -> *const std::ffi::c_char {
        thread_local! {
            static NAME: *const std::ffi::c_char = {
                let current = std::thread::current();
                let label = current.name().unwrap_or("worker").to_owned();
                let mut bytes = Vec::with_capacity(label.len() + 1);
                bytes.extend_from_slice(label.as_bytes());
                bytes.push(0);
                let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
                leaked.as_ptr().cast()
            };
        }
        NAME.with(|name| *name)
    }

    fn plot(name: tracy_client::PlotName, value: f64) {
        if let Some(client) = tracy_client::Client::running() {
            client.plot(name, value);
        }
    }

    pub fn plot_frame_ms(value: f64) {
        plot(tracy_client::plot_name!("frame.ms"), value);
    }

    pub fn plot_entities(value: f64) {
        plot(tracy_client::plot_name!("scene.entities"), value);
    }

    pub fn plot_draws(value: f64) {
        plot(tracy_client::plot_name!("scene.draws"), value);
    }

    pub fn plot_lights(value: f64) {
        plot(tracy_client::plot_name!("scene.lights"), value);
    }

    pub fn plot_physics_bodies(value: f64) {
        plot(tracy_client::plot_name!("physics.bodies"), value);
    }

    pub fn plot_batches(value: f64) {
        plot(tracy_client::plot_name!("render.batches"), value);
    }

    pub fn plot_textures_resident(value: f64) {
        plot(tracy_client::plot_name!("textures.resident"), value);
    }

    pub fn plot_textures_inflight(value: f64) {
        plot(tracy_client::plot_name!("textures.inflight"), value);
    }

    pub fn track_gpu_memory(delta: i64, device_local: bool) {
        let cell = if device_local {
            &DEVICE_BYTES
        } else {
            &HOST_BYTES
        };
        cell.fetch_add(delta, Ordering::Relaxed);
    }

    pub fn plot_gpu_memory() {
        plot(
            tracy_client::plot_name!("gpu.device_bytes"),
            DEVICE_BYTES.load(Ordering::Relaxed) as f64,
        );
        plot(
            tracy_client::plot_name!("gpu.host_bytes"),
            HOST_BYTES.load(Ordering::Relaxed) as f64,
        );
    }

    pub fn new_gpu_context(timestamp: i64, period: f32) -> Option<GpuContext> {
        tracy_client::Client::running()?
            .new_gpu_context(Some("graphics"), GpuContextType::Vulkan, timestamp, period)
            .ok()
    }
}

#[cfg(not(feature = "tracy"))]
mod enabled {
    pub fn start() {}

    pub fn set_thread_name(_name: &str) {}

    pub fn frame_mark() {}

    pub fn message(_text: &str) {}

    pub fn connected() -> bool {
        false
    }

    pub fn frame_image(_rgba: &[u8], _width: u16, _height: u16, _offset: u8) {}

    pub struct SpanGuard;

    impl SpanGuard {
        pub fn noop() -> Self {
            Self
        }
    }

    pub struct FrameGuard;

    impl FrameGuard {
        pub fn noop() -> Self {
            Self
        }
    }

    pub struct FiberGuard;

    pub fn enter_fiber() -> FiberGuard {
        FiberGuard
    }

    pub fn plot_frame_ms(_value: f64) {}

    pub fn plot_entities(_value: f64) {}

    pub fn plot_draws(_value: f64) {}

    pub fn plot_lights(_value: f64) {}

    pub fn plot_physics_bodies(_value: f64) {}

    pub fn plot_batches(_value: f64) {}

    pub fn plot_textures_resident(_value: f64) {}

    pub fn plot_textures_inflight(_value: f64) {}

    pub fn track_gpu_memory(_delta: i64, _device_local: bool) {}

    pub fn plot_gpu_memory() {}
}

pub use enabled::*;

#[cfg(feature = "tracy")]
pub use tracy_client::{frame_name, span_location};

#[cfg(feature = "tracy")]
#[macro_export]
macro_rules! span {
    ($name:literal) => {
        $crate::begin_span($crate::span_location!($name), 0)
    };
    ($name:literal, $color:expr) => {
        $crate::begin_span($crate::span_location!($name), $color)
    };
}

#[cfg(not(feature = "tracy"))]
#[macro_export]
macro_rules! span {
    ($name:literal) => {
        $crate::SpanGuard::noop()
    };
    ($name:literal, $color:expr) => {{
        let _ = $color;
        $crate::SpanGuard::noop()
    }};
}

#[cfg(feature = "tracy")]
#[macro_export]
macro_rules! frame {
    ($name:literal) => {
        $crate::begin_frame($crate::frame_name!($name))
    };
}

#[cfg(not(feature = "tracy"))]
#[macro_export]
macro_rules! frame {
    ($name:literal) => {
        $crate::FrameGuard::noop()
    };
}

#[cfg(feature = "tracy")]
#[macro_export]
macro_rules! gpu_zone {
    ($gpu:expr, $device:expr, $command_buffer:expr, $name:literal) => {
        $gpu.open($device, $command_buffer, $crate::span_location!($name))
    };
}

#[cfg(not(feature = "tracy"))]
#[macro_export]
macro_rules! gpu_zone {
    ($gpu:expr, $device:expr, $command_buffer:expr, $name:literal) => {{
        let _ = ($device, $command_buffer, $name);
        $gpu.open_noop()
    }};
}

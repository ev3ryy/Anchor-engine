//! Instrumentation for Tracy. With the `tracy` feature off, every call compiles to nothing.
//!
//! The pinned client speaks the Tracy 0.15 protocol (`tracy-client-sys` 0.31).
//! Use Tracy Profiler **0.15.x** — other GUI versions will fail to talk to the client.
//!
//! GPU contexts must be created only after the profiler connects (`ondemand`); creating
//! them earlier can crash the Tracy GUI (see wolfpld/tracy#1150).

pub const COLOR_FRAME: u32 = 0x42A5F5;
pub const COLOR_SCENE: u32 = 0x66BB6A;
pub const COLOR_RENDER: u32 = 0xFFA726;
pub const COLOR_EDITOR: u32 = 0xAB47BC;
pub const COLOR_ASSET: u32 = 0xFFEE58;
pub const COLOR_PHYSICS: u32 = 0x26C6DA;
pub const COLOR_GAME: u32 = 0xEC407A;
pub const COLOR_ANIMATION: u32 = 0x5C6BC0;
pub const COLOR_UI: u32 = 0x26A69A;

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
        client.plot_config(
            tracy_client::plot_name!("textures.inflight"),
            number.clone(),
        );
        client.plot_config(tracy_client::plot_name!("audio.voices"), number.clone());
        client.plot_config(tracy_client::plot_name!("audio.streams"), number.clone());
        client.plot_config(
            tracy_client::plot_name!("audio.dropped_commands"),
            number.clone(),
        );
        client.plot_config(
            tracy_client::plot_name!("audio.dropped_events"),
            number.clone(),
        );
        client.plot_config(tracy_client::plot_name!("audio.mix_ms"), number.clone());
        client.plot_config(
            tracy_client::plot_name!("particles.active_instances"),
            number.clone(),
        );
        client.plot_config(
            tracy_client::plot_name!("particles.cpu_slots"),
            number.clone(),
        );
        client.plot_config(
            tracy_client::plot_name!("particles.gpu_slots"),
            number.clone(),
        );
        client.plot_config(
            tracy_client::plot_name!("particles.budget_rejections"),
            number.clone(),
        );
        client.plot_config(
            tracy_client::plot_name!("particles.spawn_drops"),
            number.clone(),
        );
        client.plot_config(
            tracy_client::plot_name!("particles.gpu_live"),
            number.clone(),
        );
        client.plot_config(
            tracy_client::plot_name!("particles.gpu_dropped"),
            number.clone(),
        );
        client.plot_config(tracy_client::plot_name!("anim.active"), number.clone());
        client.plot_config(
            tracy_client::plot_name!("anim.joints_sampled"),
            number.clone(),
        );
        client.plot_config(
            tracy_client::plot_name!("anim.palette_joints"),
            number.clone(),
        );
        client.plot_config(tracy_client::plot_name!("anim.crossfades"), number.clone());
        client.plot_config(
            tracy_client::plot_name!("anim.events_emitted"),
            number.clone(),
        );
        client.plot_config(tracy_client::plot_name!("ui.glyphs"), number.clone());
        client.plot_config(tracy_client::plot_name!("ui.atlas_pages"), number.clone());
        client.plot_config(
            tracy_client::plot_name!("ui.atlas_evictions"),
            number.clone(),
        );
        client.plot_config(
            tracy_client::plot_name!("ui.text_cache_hits"),
            number.clone(),
        );
        client.plot_config(
            tracy_client::plot_name!("ui.text_cache_misses"),
            number.clone(),
        );
        client.plot_config(tracy_client::plot_name!("ui.textures"), number.clone());
        client.plot_config(tracy_client::plot_name!("ui.overflow"), number.clone());
        client.plot_config(tracy_client::plot_name!("ui.repaint_reasons"), number);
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

    pub fn plot_audio_voices(value: f64) {
        plot(tracy_client::plot_name!("audio.voices"), value);
    }

    pub fn plot_audio_streams(value: f64) {
        plot(tracy_client::plot_name!("audio.streams"), value);
    }

    pub fn plot_audio_dropped_commands(value: f64) {
        plot(tracy_client::plot_name!("audio.dropped_commands"), value);
    }

    pub fn plot_audio_dropped_events(value: f64) {
        plot(tracy_client::plot_name!("audio.dropped_events"), value);
    }

    pub fn plot_audio_mix_ms(value: f64) {
        plot(tracy_client::plot_name!("audio.mix_ms"), value);
    }

    pub fn plot_particles_active_instances(value: f64) {
        plot(tracy_client::plot_name!("particles.active_instances"), value);
    }

    pub fn plot_particles_cpu_slots(value: f64) {
        plot(tracy_client::plot_name!("particles.cpu_slots"), value);
    }

    pub fn plot_particles_gpu_slots(value: f64) {
        plot(tracy_client::plot_name!("particles.gpu_slots"), value);
    }

    pub fn plot_particles_budget_rejections(value: f64) {
        plot(tracy_client::plot_name!("particles.budget_rejections"), value);
    }

    pub fn plot_particles_spawn_drops(value: f64) {
        plot(tracy_client::plot_name!("particles.spawn_drops"), value);
    }

    pub fn plot_particles_gpu_live(value: f64) {
        plot(tracy_client::plot_name!("particles.gpu_live"), value);
    }

    pub fn plot_particles_gpu_dropped(value: f64) {
        plot(tracy_client::plot_name!("particles.gpu_dropped"), value);
    }

    pub fn plot_anim_active(value: f64) {
        plot(tracy_client::plot_name!("anim.active"), value);
    }

    pub fn plot_anim_joints_sampled(value: f64) {
        plot(tracy_client::plot_name!("anim.joints_sampled"), value);
    }

    pub fn plot_anim_palette_joints(value: f64) {
        plot(tracy_client::plot_name!("anim.palette_joints"), value);
    }

    pub fn plot_anim_crossfades(value: f64) {
        plot(tracy_client::plot_name!("anim.crossfades"), value);
    }

    pub fn plot_anim_events_emitted(value: f64) {
        plot(tracy_client::plot_name!("anim.events_emitted"), value);
    }

    pub fn plot_ui_vertices(value: f64) {
        plot(tracy_client::plot_name!("ui.vertices"), value);
    }

    pub fn plot_ui_batches(value: f64) {
        plot(tracy_client::plot_name!("ui.batches"), value);
    }

    pub fn plot_ui_glyphs(value: f64) {
        plot(tracy_client::plot_name!("ui.glyphs"), value);
    }

    pub fn plot_ui_atlas_pages(value: f64) {
        plot(tracy_client::plot_name!("ui.atlas_pages"), value);
    }

    pub fn plot_ui_atlas_evictions(value: f64) {
        plot(tracy_client::plot_name!("ui.atlas_evictions"), value);
    }

    pub fn plot_ui_text_cache_hits(value: f64) {
        plot(tracy_client::plot_name!("ui.text_cache_hits"), value);
    }

    pub fn plot_ui_text_cache_misses(value: f64) {
        plot(tracy_client::plot_name!("ui.text_cache_misses"), value);
    }

    pub fn plot_ui_textures(value: f64) {
        plot(tracy_client::plot_name!("ui.textures"), value);
    }

    pub fn plot_ui_overflow(value: f64) {
        plot(tracy_client::plot_name!("ui.overflow"), value);
    }

    pub fn plot_ui_repaint_reasons(value: f64) {
        plot(tracy_client::plot_name!("ui.repaint_reasons"), value);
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

    pub fn plot_audio_voices(_value: f64) {}

    pub fn plot_audio_streams(_value: f64) {}

    pub fn plot_audio_dropped_commands(_value: f64) {}

    pub fn plot_audio_dropped_events(_value: f64) {}

    pub fn plot_audio_mix_ms(_value: f64) {}

    pub fn plot_particles_active_instances(_value: f64) {}

    pub fn plot_particles_cpu_slots(_value: f64) {}

    pub fn plot_particles_gpu_slots(_value: f64) {}

    pub fn plot_particles_budget_rejections(_value: f64) {}

    pub fn plot_particles_spawn_drops(_value: f64) {}

    pub fn plot_particles_gpu_live(_value: f64) {}

    pub fn plot_particles_gpu_dropped(_value: f64) {}

    pub fn plot_anim_active(_value: f64) {}

    pub fn plot_anim_joints_sampled(_value: f64) {}

    pub fn plot_anim_palette_joints(_value: f64) {}

    pub fn plot_anim_crossfades(_value: f64) {}

    pub fn plot_anim_events_emitted(_value: f64) {}

    pub fn plot_ui_vertices(_value: f64) {}

    pub fn plot_ui_batches(_value: f64) {}

    pub fn plot_ui_glyphs(_value: f64) {}

    pub fn plot_ui_atlas_pages(_value: f64) {}

    pub fn plot_ui_atlas_evictions(_value: f64) {}

    pub fn plot_ui_text_cache_hits(_value: f64) {}

    pub fn plot_ui_text_cache_misses(_value: f64) {}

    pub fn plot_ui_textures(_value: f64) {}

    pub fn plot_ui_overflow(_value: f64) {}

    pub fn plot_ui_repaint_reasons(_value: f64) {}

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

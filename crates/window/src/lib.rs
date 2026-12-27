#[cfg(feature = "alloc-metrics")]
#[global_allocator]
static ANCHOR_ALLOC: profile::TrackingAllocator<std::alloc::System> =
    profile::TrackingAllocator::new(std::alloc::System);

pub use winit;

mod plugin;

use winit::error::OsError;
use winit::event_loop::ActiveEventLoop;
use winit::window::{CursorGrabMode, Window};

pub fn create(event_loop: &ActiveEventLoop) -> Result<Window, OsError> {
    let attrs = Window::default_attributes()
        .with_title("Anchor Engine")
        .with_maximized(true);
    event_loop.create_window(attrs)
}

/// Confines and hides the cursor, for first-person mouse look in game mode. Locked is preferred
/// where it works; Confined is the Windows fallback.
pub fn grab_cursor(window: &Window) -> bool {
    let grabbed = window
        .set_cursor_grab(CursorGrabMode::Locked)
        .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined))
        .is_ok();
    window.set_cursor_visible(false);
    grabbed
}

/// Releases the cursor and shows it again. Idempotent.
pub fn release_cursor(window: &Window) {
    let _ = window.set_cursor_grab(CursorGrabMode::None);
    let _ = window.set_cursor_visible(true);
}


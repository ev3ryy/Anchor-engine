pub use winit;

use winit::dpi::{LogicalPosition, LogicalSize};
use winit::error::OsError;
use winit::event_loop::ActiveEventLoop;
use winit::window::{CursorGrabMode, CursorIcon, Window};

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

pub fn set_cursor_icon(window: &Window, icon: CursorIcon) {
    window.set_cursor(icon);
}

pub fn set_title(window: &Window, title: &str) {
    window.set_title(title);
}

pub fn set_ime_allowed(window: &Window, allowed: bool) {
    window.set_ime_allowed(allowed);
}

/// Logical points relative to the window's top-left corner.
pub fn set_ime_cursor_area(window: &Window, x: f32, y: f32, width: f32, height: f32) {
    window.set_ime_cursor_area(
        LogicalPosition::new(x.max(0.0), y.max(0.0)),
        LogicalSize::new(width.max(1.0), height.max(1.0)),
    );
}

pub fn clipboard_get() -> Option<String> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    clipboard.get_text().ok()
}

pub fn clipboard_set(text: &str) -> bool {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        return false;
    };
    clipboard.set_text(text.to_owned()).is_ok()
}

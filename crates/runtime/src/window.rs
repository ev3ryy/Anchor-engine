//! Platform window state carried by `launcher.frame/v1`; independent of the render backend.

pub const WINDOW_FOCUSED: u32 = 1;
pub const WINDOW_MINIMIZED: u32 = 2;
pub const WINDOW_CLOSED: u32 = 4;

#[derive(Clone, Copy, Debug, Default)]
pub struct WindowInfo {
    pub surface_kind: u32,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: u32,
    pub flags: u32,
    pub generation: u64,
}

impl WindowInfo {
    pub fn focused(self) -> bool {
        self.flags & WINDOW_FOCUSED != 0
    }

    pub fn minimized(self) -> bool {
        self.flags & WINDOW_MINIMIZED != 0 || self.width_px == 0 || self.height_px == 0
    }

    pub fn closed(self) -> bool {
        self.flags & WINDOW_CLOSED != 0
    }

    pub fn has_surface(self) -> bool {
        self.surface_kind != 0
    }
}

#[derive(Clone, Copy, Debug)]
pub enum WindowRequest {
    Cursor { visible: bool, locked: bool },
}

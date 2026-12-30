use crate::{Color, CornerRadius, Point, Shadow, Size, Stroke, TextStyle, Vec2};

/// Projects world-space positions into logical UI points for one frame. The matrix is
/// column-major, matching `glam::Mat4::to_cols_array()` and the scene pass's `view_proj`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldProjection {
    view_proj: [f32; 16],
    camera_position: [f32; 3],
    size_px: [f32; 2],
    logical_size: Size,
    pixels_per_point: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedPoint {
    /// Logical points from the target's top-left corner. Points behind the camera are reflected
    /// through the camera axis by their camera-space direction so clamping can pin them to an edge.
    pub point: Point,
    /// False when the point is at or behind the camera plane (`w <= 0`).
    pub in_front: bool,
    /// Euclidean distance from the camera position in world units.
    pub distance: f32,
}

impl WorldProjection {
    pub fn new(
        view_proj: [f32; 16],
        camera_position: [f32; 3],
        size_px: [u32; 2],
        pixels_per_point: f32,
    ) -> Self {
        let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };
        let width = size_px[0] as f32;
        let height = size_px[1] as f32;
        Self {
            view_proj,
            camera_position,
            size_px: [width, height],
            logical_size: Size::new(width / ppp, height / ppp),
            pixels_per_point: ppp,
        }
    }

    pub fn logical_size(&self) -> Size {
        self.logical_size
    }

    pub fn size_px(&self) -> [u32; 2] {
        [self.size_px[0] as u32, self.size_px[1] as u32]
    }

    pub fn pixels_per_point(&self) -> f32 {
        self.pixels_per_point
    }

    pub fn project(&self, world: [f32; 3]) -> Option<ProjectedPoint> {
        if !world.iter().all(|value| value.is_finite()) {
            return None;
        }
        let m = &self.view_proj;
        let x = m[0] * world[0] + m[4] * world[1] + m[8] * world[2] + m[12];
        let y = m[1] * world[0] + m[5] * world[1] + m[9] * world[2] + m[13];
        let w = m[3] * world[0] + m[7] * world[1] + m[11] * world[2] + m[15];
        if !x.is_finite() || !y.is_finite() || !w.is_finite() {
            return None;
        }
        let in_front = w > 0.0;
        let denominator = if in_front { w } else { w.abs() };
        let denominator = if denominator > 1.0e-6 {
            denominator
        } else {
            1.0e-6
        };
        let ndc_x = x / denominator;
        let ndc_y = y / denominator;
        let screen_x = (ndc_x * 0.5 + 0.5) * self.size_px[0] / self.pixels_per_point;
        let screen_y = (ndc_y * 0.5 + 0.5) * self.size_px[1] / self.pixels_per_point;
        if !screen_x.is_finite() || !screen_y.is_finite() {
            return None;
        }
        let dx = world[0] as f64 - self.camera_position[0] as f64;
        let dy = world[1] as f64 - self.camera_position[1] as f64;
        let dz = world[2] as f64 - self.camera_position[2] as f64;
        let distance = (dx * dx + dy * dy + dz * dz).sqrt() as f32;
        Some(ProjectedPoint {
            point: Point::new(screen_x, screen_y),
            in_front,
            distance: if distance.is_finite() { distance } else { 0.0 },
        })
    }
}

/// Screen-space options shared by `world_text` and `world_rect`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldMarkerOptions {
    pub offset: Vec2,
    pub clamp: bool,
    pub margin: f32,
    pub opacity: f32,
    pub sort_by_depth: bool,
    pub fade_distance: Option<f32>,
}

impl Default for WorldMarkerOptions {
    fn default() -> Self {
        Self {
            offset: Vec2::ZERO,
            clamp: false,
            margin: 0.0,
            opacity: 1.0,
            sort_by_depth: false,
            fade_distance: None,
        }
    }
}

impl WorldMarkerOptions {
    pub fn offset(mut self, offset: Vec2) -> Self {
        self.offset = offset;
        self
    }

    pub fn clamp(mut self, enabled: bool, margin: f32) -> Self {
        self.clamp = enabled;
        self.margin = margin;
        self
    }

    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }

    pub fn sort_by_depth(mut self, enabled: bool) -> Self {
        self.sort_by_depth = enabled;
        self
    }

    pub fn fade_distance(mut self, distance: Option<f32>) -> Self {
        self.fade_distance = distance;
        self
    }
}

/// Size and paint state of a `world_rect` marker. Sizes are logical points; the marker is never
/// scaled by camera distance.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldRectStyle {
    pub size: Size,
    pub corner_radius: CornerRadius,
    pub fill: Option<Color>,
    pub border: Option<Stroke>,
    pub shadow: Option<Shadow>,
}

impl WorldRectStyle {
    pub fn filled(size: Size, fill: Color) -> Self {
        Self {
            size,
            fill: Some(fill),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum WorldMarkerKind {
    Text {
        text_start: u32,
        text_end: u32,
        style: TextStyle,
    },
    Rect {
        size: Size,
        corner_radius: CornerRadius,
        fill: Option<Color>,
        border: Option<Stroke>,
        shadow: Option<Shadow>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct WorldMarker {
    pub(crate) layer: u32,
    pub(crate) clip: Option<crate::Rect>,
    pub(crate) position: [f32; 3],
    pub(crate) options: WorldMarkerOptions,
    pub(crate) kind: WorldMarkerKind,
}

impl WorldMarker {
    pub(crate) fn sort_by_depth(&self) -> bool {
        self.options.sort_by_depth
    }
}

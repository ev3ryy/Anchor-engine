use serde::{Deserialize, Serialize};
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Self = Self::new(0.0, 0.0);

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub const fn splat(v: f32) -> Self {
        Self::new(v, v)
    }

    pub fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y
    }

    pub fn length_squared(self) -> f32 {
        self.dot(self)
    }

    pub fn length(self) -> f32 {
        self.length_squared().sqrt()
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

impl Add for Vec2 {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl AddAssign for Vec2 {
    fn add_assign(&mut self, rhs: Self) {
        self.x += rhs.x;
        self.y += rhs.y;
    }
}

impl Sub for Vec2 {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Mul<f32> for Vec2 {
    type Output = Self;

    fn mul(self, rhs: f32) -> Self {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

impl Div<f32> for Vec2 {
    type Output = Self;

    fn div(self, rhs: f32) -> Self {
        Self::new(self.x / rhs, self.y / rhs)
    }
}

impl Neg for Vec2 {
    type Output = Self;

    fn neg(self) -> Self {
        Self::new(-self.x, -self.y)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const ZERO: Self = Self::new(0.0, 0.0);

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    pub fn distance(self, other: Self) -> f32 {
        (self - other).length()
    }
}

impl Add<Vec2> for Point {
    type Output = Self;

    fn add(self, rhs: Vec2) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl Sub<Vec2> for Point {
    type Output = Self;

    fn sub(self, rhs: Vec2) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Sub for Point {
    type Output = Vec2;

    fn sub(self, rhs: Self) -> Vec2 {
        Vec2::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl From<Point> for Vec2 {
    fn from(point: Point) -> Self {
        Self::new(point.x, point.y)
    }
}

impl From<Vec2> for Point {
    fn from(vector: Vec2) -> Self {
        Self::new(vector.x, vector.y)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

impl Size {
    pub const ZERO: Self = Self::new(0.0, 0.0);

    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }

    pub const fn splat(v: f32) -> Self {
        Self::new(v, v)
    }

    pub fn area(self) -> f32 {
        self.width * self.height
    }

    pub fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    pub fn is_finite(self) -> bool {
        self.width.is_finite() && self.height.is_finite()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub min: Point,
    pub max: Point,
}

impl Rect {
    pub const ZERO: Self = Self {
        min: Point::ZERO,
        max: Point::ZERO,
    };

    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self::from_min_max(Point::new(x, y), Point::new(x + width, y + height))
    }

    pub const fn from_min_max(min: Point, max: Point) -> Self {
        Self { min, max }
    }

    pub const fn from_min_size(min: Point, size: Size) -> Self {
        Self::from_min_max(min, Point::new(min.x + size.width, min.y + size.height))
    }

    pub fn from_center_size(center: Point, size: Size) -> Self {
        let half = Vec2::new(size.width * 0.5, size.height * 0.5);
        Self::from_min_max(center - half, center + half)
    }

    pub fn x(self) -> f32 {
        self.min.x
    }

    pub fn y(self) -> f32 {
        self.min.y
    }

    pub fn width(self) -> f32 {
        self.max.x - self.min.x
    }

    pub fn height(self) -> f32 {
        self.max.y - self.min.y
    }

    pub fn size(self) -> Size {
        Size::new(self.width(), self.height())
    }

    pub fn center(self) -> Point {
        Point::new(
            (self.min.x + self.max.x) * 0.5,
            (self.min.y + self.max.y) * 0.5,
        )
    }

    pub fn is_finite(self) -> bool {
        self.min.is_finite() && self.max.is_finite()
    }

    pub fn is_empty(self) -> bool {
        !(self.width() > 0.0 && self.height() > 0.0)
    }

    pub fn contains(self, point: Point) -> bool {
        point.x >= self.min.x
            && point.y >= self.min.y
            && point.x < self.max.x
            && point.y < self.max.y
    }

    pub fn translate(self, offset: Vec2) -> Self {
        Self::from_min_max(self.min + offset, self.max + offset)
    }

    pub fn expand(self, amount: f32) -> Self {
        Self::from_min_max(
            Point::new(self.min.x - amount, self.min.y - amount),
            Point::new(self.max.x + amount, self.max.y + amount),
        )
    }

    pub fn inset(self, amount: f32) -> Self {
        self.expand(-amount)
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let min = Point::new(self.min.x.max(other.min.x), self.min.y.max(other.min.y));
        let max = Point::new(self.max.x.min(other.max.x), self.max.y.min(other.max.y));
        let rect = Self::from_min_max(min, max);
        if rect.is_empty() || !rect.is_finite() {
            None
        } else {
            Some(rect)
        }
    }

    pub fn union(self, other: Self) -> Self {
        Self::from_min_max(
            Point::new(self.min.x.min(other.min.x), self.min.y.min(other.min.y)),
            Point::new(self.max.x.max(other.max.x), self.max.y.max(other.max.y)),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Constraints {
    pub min: Size,
    pub max: Size,
}

impl Default for Constraints {
    fn default() -> Self {
        Self::none()
    }
}

impl Constraints {
    pub const fn new(min: Size, max: Size) -> Self {
        Self { min, max }
    }

    pub const fn none() -> Self {
        Self::new(Size::ZERO, Size::new(f32::INFINITY, f32::INFINITY))
    }

    pub const fn tight(size: Size) -> Self {
        Self::new(size, size)
    }

    pub fn constrain(&self, size: Size) -> Size {
        let width = constrain_axis(size.width, self.min.width, self.max.width);
        let height = constrain_axis(size.height, self.min.height, self.max.height);
        Size::new(width, height)
    }

    pub fn is_tight(&self) -> bool {
        self.min == self.max
    }
}

fn constrain_axis(value: f32, min: f32, max: f32) -> f32 {
    let value = if value.is_finite() { value } else { max };
    let max = if max.is_nan() || max < min { min } else { max };
    let min_value = if min.is_finite() { min } else { 0.0 };
    value.max(min_value).min(max)
}

/// Logical-point corner radii, clockwise from top-left. Clamped to the rect half extent at
/// tessellation time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CornerRadius {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl CornerRadius {
    pub const ZERO: Self = Self::uniform(0.0);

    pub const fn uniform(radius: f32) -> Self {
        Self {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }

    pub const fn new(top_left: f32, top_right: f32, bottom_right: f32, bottom_left: f32) -> Self {
        Self {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        }
    }

    pub fn as_array(self) -> [f32; 4] {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
    }

    pub fn is_uniform(self) -> bool {
        self.top_left == self.top_right
            && self.top_left == self.bottom_right
            && self.top_left == self.bottom_left
    }

    pub fn max_radius(self) -> f32 {
        self.as_array()
            .into_iter()
            .filter(|r| r.is_finite())
            .fold(0.0, f32::max)
    }

    pub fn clamped(self, size: Size) -> Self {
        let limit = size.width.min(size.height).max(0.0) * 0.5;
        let clamp = |r: f32| {
            if r.is_finite() {
                r.clamp(0.0, limit)
            } else {
                0.0
            }
        };
        Self::new(
            clamp(self.top_left),
            clamp(self.top_right),
            clamp(self.bottom_right),
            clamp(self.bottom_left),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_intersection_and_empty() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        let b = Rect::new(5.0, 5.0, 10.0, 10.0);
        assert_eq!(
            a.intersection(b),
            Some(Rect::from_min_max(
                Point::new(5.0, 5.0),
                Point::new(10.0, 10.0)
            ))
        );
        assert_eq!(a.intersection(Rect::new(20.0, 0.0, 1.0, 1.0)), None);
        assert_eq!(a.intersection(Rect::new(10.0, 0.0, 1.0, 1.0)), None);
        assert!(Rect::new(0.0, 0.0, 0.0, 10.0).is_empty());
    }

    #[test]
    fn constraints_clamp_to_exact_range() {
        let c = Constraints::tight(Size::new(20.0, 10.0));
        assert_eq!(c.constrain(Size::new(5.0, 100.0)), Size::new(20.0, 10.0));
        let c = Constraints::new(Size::new(4.0, 4.0), Size::new(8.0, 8.0));
        assert_eq!(c.constrain(Size::splat(1.0)), Size::splat(4.0));
        assert_eq!(
            Constraints::none().constrain(Size::new(3.0, 4.0)),
            Size::new(3.0, 4.0)
        );
    }

    #[test]
    fn corner_radius_clamps_to_min_half_extent_and_ignores_non_finite() {
        let radius = CornerRadius::new(100.0, 5.0, f32::NAN, -2.0).clamped(Size::new(20.0, 40.0));
        assert_eq!(radius, CornerRadius::new(10.0, 5.0, 0.0, 0.0));
        assert_eq!(radius.max_radius(), 10.0);
        assert!(!radius.is_uniform());
        assert!(CornerRadius::uniform(3.0).is_uniform());
    }
}

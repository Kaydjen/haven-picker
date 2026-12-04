//! Geometry in physical screen pixels unless a doc comment says otherwise.

use std::ops::{Add, Sub};

use serde::{Deserialize, Serialize};

use crate::ids::MonitorId;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Vector {
    pub dx: f32,
    pub dy: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub w: f32,
    pub h: f32,
}

/// Axis-aligned rectangle, `x`/`y` is the top-left corner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Physical pixels per logical pixel (1.0 = 96 dpi, 2.25 = 225 %).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DpiScale(pub f32);

impl Default for DpiScale {
    fn default() -> Self {
        Self(1.0)
    }
}

/// One display as the platform reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: MonitorId,
    /// Full monitor rectangle in virtual-desktop coordinates.
    pub rect: Rect,
    /// Rectangle without the taskbar.
    pub work_area: Rect,
    pub dpi_scale: DpiScale,
    pub refresh_hz: u32,
    pub primary: bool,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

impl Vector {
    pub const fn new(dx: f32, dy: f32) -> Self {
        Self { dx, dy }
    }

    pub fn len(self) -> f32 {
        self.dx.hypot(self.dy)
    }

    /// Angle in degrees, 0 = up, clockwise, in `[0, 360)` (the sketch's convention).
    pub fn angle_deg(self) -> f32 {
        let a = self.dx.atan2(-self.dy).to_degrees();
        if a < 0.0 { a + 360.0 } else { a }
    }
}

impl Sub for Point {
    type Output = Vector;

    fn sub(self, o: Self) -> Vector {
        Vector::new(self.x - o.x, self.y - o.y)
    }
}

impl Add<Vector> for Point {
    type Output = Self;

    fn add(self, v: Vector) -> Self {
        Self::new(self.x + v.dx, self.y + v.dy)
    }
}

impl Add for Vector {
    type Output = Self;

    fn add(self, o: Self) -> Self {
        Self::new(self.dx + o.dx, self.dy + o.dy)
    }
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn centre(&self) -> Point {
        Point::new(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// Moves `centre` so that a square of half-size `radius` around it stays inside this
    /// rectangle (the ring is kept fully on screen). A rectangle too small keeps its centre.
    pub fn clamp_centre(&self, centre: Point, radius: f32) -> Point {
        let clamp = |v: f32, lo: f32, hi: f32| {
            if lo > hi {
                f32::midpoint(lo, hi)
            } else {
                v.clamp(lo, hi)
            }
        };
        Point::new(
            clamp(centre.x, self.x + radius, self.right() - radius),
            clamp(centre.y, self.y + radius, self.bottom() - radius),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angle_is_clockwise_from_up() {
        assert!((Vector::new(0.0, -1.0).angle_deg() - 0.0).abs() < 1e-4);
        assert!((Vector::new(1.0, 0.0).angle_deg() - 90.0).abs() < 1e-4);
        assert!((Vector::new(0.0, 1.0).angle_deg() - 180.0).abs() < 1e-4);
        assert!((Vector::new(-1.0, 0.0).angle_deg() - 270.0).abs() < 1e-4);
    }

    #[test]
    fn clamp_keeps_ring_on_screen() {
        let r = Rect::new(0.0, 0.0, 1000.0, 800.0);
        assert_eq!(
            r.clamp_centre(Point::new(10.0, 790.0), 100.0),
            Point::new(100.0, 700.0)
        );
        assert_eq!(
            r.clamp_centre(Point::new(500.0, 400.0), 100.0),
            Point::new(500.0, 400.0)
        );
        assert_eq!(
            r.clamp_centre(Point::new(0.0, 0.0), 600.0),
            Point::new(500.0, 400.0)
        );
    }

    #[test]
    fn point_math() {
        let v = Point::new(4.0, 6.0) - Point::new(1.0, 2.0);
        assert!((v.len() - 5.0).abs() < 1e-5);
        assert_eq!(Point::new(1.0, 2.0) + v, Point::new(4.0, 6.0));
    }
}

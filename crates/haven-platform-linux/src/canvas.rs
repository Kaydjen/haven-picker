//! The pixels the renderer draws into, and which parts of a shared-memory buffer are out of
//! date. Pixels are premultiplied BGRA, which is what `Argb8888` means in memory.

use haven_api::Rect;

/// A rectangle of whole pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Area {
    pub fn full(w: i32, h: i32) -> Self {
        Self { x: 0, y: 0, w, h }
    }

    /// The whole pixels `r` touches inside a `w` x `h` picture.
    pub fn covering(r: Rect, w: i32, h: i32) -> Option<Self> {
        let left = (r.x.floor() as i32).max(0);
        let top = (r.y.floor() as i32).max(0);
        let right = (r.right().ceil() as i32).min(w);
        let bottom = (r.bottom().ceil() as i32).min(h);
        (right > left && bottom > top).then(|| Self {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        })
    }

    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self {
            x,
            y,
            w: (self.x + self.w).max(other.x + other.w) - x,
            h: (self.y + self.h).max(other.y + other.h) - y,
        }
    }
}

pub(crate) fn union(a: Option<Area>, b: Option<Area>) -> Option<Area> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (a, b) => a.or(b),
    }
}

/// The picture of one surface as the renderer last drew it. It outlives the shared-memory
/// buffers, so the compositor never sees a half-drawn frame and drawing never waits for it.
#[derive(Debug, Default)]
pub(crate) struct Canvas {
    pub width: i32,
    pub height: i32,
    pub data: Vec<u8>,
}

impl Canvas {
    /// A new size starts transparent; the same size keeps the picture.
    pub fn resize(&mut self, width: i32, height: i32) {
        if (width, height) != (self.width, self.height) {
            self.width = width;
            self.height = height;
            self.data.clear();
            self.data.resize(width as usize * height as usize * 4, 0);
        }
    }
}

/// Copies `area` of a `width` pixels wide picture, faded to `alpha`.
pub(crate) fn copy_area(src: &[u8], dst: &mut [u8], width: i32, area: Area, alpha: u8) {
    let stride = width as usize * 4;
    let len = area.w as usize * 4;
    for y in area.y..area.y + area.h {
        let start = y as usize * stride + area.x as usize * 4;
        let (Some(from), Some(to)) = (src.get(start..start + len), dst.get_mut(start..start + len))
        else {
            return;
        };
        if alpha == 255 {
            to.copy_from_slice(from);
        } else {
            for (to, from) in to.iter_mut().zip(from) {
                *to = ((u16::from(*from) * u16::from(alpha) + 127) / 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dirty_rectangle_is_widened_to_pixels_and_clipped() {
        let a = Area::covering(Rect::new(-2.0, 1.5, 4.2, 2.0), 10, 10);
        assert_eq!(
            a,
            Some(Area {
                x: 0,
                y: 1,
                w: 3,
                h: 3
            })
        );
        assert_eq!(Area::covering(Rect::new(20.0, 0.0, 4.0, 4.0), 10, 10), None);
    }

    #[test]
    fn stale_areas_add_up() {
        let a = Area {
            x: 1,
            y: 1,
            w: 2,
            h: 2,
        };
        let b = Area {
            x: 5,
            y: 0,
            w: 1,
            h: 1,
        };
        assert_eq!(
            union(Some(a), Some(b)),
            Some(Area {
                x: 1,
                y: 0,
                w: 5,
                h: 3
            })
        );
        assert_eq!(union(None, Some(b)), Some(b));
        assert_eq!(union(Some(a), None), Some(a));
    }

    #[test]
    fn only_the_area_is_copied_and_it_is_faded() {
        let src = vec![200u8; 3 * 2 * 4];
        let mut dst = vec![0u8; src.len()];
        copy_area(
            &src,
            &mut dst,
            3,
            Area {
                x: 1,
                y: 1,
                w: 1,
                h: 1,
            },
            255,
        );
        assert_eq!(dst.iter().map(|b| u32::from(*b)).sum::<u32>(), 4 * 200);
        assert_eq!(&dst[16..20], [200; 4]);
        copy_area(&src, &mut dst, 3, Area::full(3, 2), 128);
        assert!(dst.iter().all(|b| *b == 100));
    }

    #[test]
    fn a_new_size_starts_transparent() {
        let mut c = Canvas::default();
        c.resize(2, 2);
        c.data[0] = 9;
        c.resize(2, 2);
        assert_eq!(c.data[0], 9);
        c.resize(3, 2);
        assert_eq!(c.data, vec![0; 24]);
    }
}

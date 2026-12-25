//! Where the wheel levels and the panel are and which of them are shown, in virtual-desktop
//! pixels. The same rules as the Windows windows follow.

use haven_api::{MonitorId, Placement, Point, Rect};

/// Wheel levels; the panel takes the slot after them.
pub(crate) const LEVELS: usize = 4;
pub(crate) const PANEL: usize = LEVELS;
pub(crate) const SLOTS: usize = LEVELS + 1;

/// Room around the ring for its shadow and hover growth.
const SIDE_FACTOR: f32 = 1.1;
/// Height of the panel relative to the wheel's side before the renderer says its own.
const PANEL_ASPECT: f32 = 522.0 / 945.0;

fn wheel_side(radius: f32) -> i32 {
    let s = (radius.max(0.0) * 2.0 * SIDE_FACTOR).ceil() as i32;
    ((s + 1) & !1).max(16)
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Slot {
    pub x: i32,
    pub y: i32,
    /// Zero until the slot has a buffer.
    pub w: i32,
    pub h: i32,
    pub visible: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Scene {
    pub slots: [Slot; SLOTS],
    /// The monitor the menu was opened on; its surfaces live there.
    pub monitor: Option<MonitorId>,
    work: Rect,
    anchor: Option<Point>,
    /// The user dragged the panel: a new size keeps its place.
    pub dragged: bool,
}

impl Scene {
    /// The size of a slot, returned so that its canvas can follow.
    pub fn resize(&mut self, slot: usize, w: i32, h: i32) -> (i32, i32) {
        let s = &mut self.slots[slot];
        (s.w, s.h) = (w.max(1), h.max(1));
        let size = (s.w, s.h);
        if slot == PANEL && !self.dragged {
            self.layout_panel();
        }
        size
    }

    pub fn show(&mut self, level: usize, p: &Placement) {
        let s = &mut self.slots[level];
        if s.w == 0 {
            (s.w, s.h) = (wheel_side(p.radius), wheel_side(p.radius));
        }
        s.x = (p.centre.x - s.w as f32 / 2.0).round() as i32;
        s.y = (p.centre.y - s.h as f32 / 2.0).round() as i32;
        s.visible = true;
        if level == 0 {
            let side = s.w;
            self.monitor = Some(p.monitor.id);
            self.work = p.monitor.work_area;
            self.anchor = None;
            self.dragged = false;
            let panel = &mut self.slots[PANEL];
            if panel.w == 0 {
                panel.w = side;
                panel.h = ((side as f32 * PANEL_ASPECT).round() as i32).max(8);
            }
            self.layout_panel();
        }
    }

    pub fn show_panel(&mut self, monitor: Option<MonitorId>, work: Rect, anchor: Point) {
        self.monitor = monitor.or(self.monitor);
        self.work = work;
        self.anchor = Some(anchor);
        self.layout_panel();
    }

    pub fn hide_panel(&mut self) {
        self.slots[PANEL].visible = false;
        self.dragged = false;
    }

    pub fn drag_to(&mut self, x: i32, y: i32) {
        (self.slots[PANEL].x, self.slots[PANEL].y) = (x, y);
        self.dragged = true;
    }

    pub fn hide(&mut self) {
        for s in &mut self.slots {
            s.visible = false;
        }
        self.anchor = None;
        self.dragged = false;
    }

    /// Whether `slot` can be committed; a commit of the panel shows it.
    pub fn commit(&mut self, slot: usize) -> Result<(), &'static str> {
        if slot == PANEL {
            if self.slots[slot].w == 0 {
                return Err("no_buffer");
            }
            self.slots[slot].visible = true;
        }
        if self.slots[slot].visible {
            Ok(())
        } else {
            Err("not_shown")
        }
    }

    pub fn any_visible(&self) -> bool {
        self.slots.iter().any(|s| s.visible)
    }

    pub fn panel_contains(&self, p: Point) -> bool {
        self.slots[PANEL].visible && self.panel_rect().contains(p)
    }

    pub fn panel_rect(&self) -> Rect {
        let s = self.slots[PANEL];
        Rect::new(s.x as f32, s.y as f32, s.w as f32, s.h as f32)
    }

    /// Centred on the anchor if there is one, else in the middle below the wheel (above it if there is no
    /// room below), inside the work area.
    fn layout_panel(&mut self) {
        let (pw, ph) = (self.slots[PANEL].w, self.slots[PANEL].h);
        if pw == 0 {
            return;
        }
        let work = self.work;
        let (lo_x, hi_x) = (work.x as i32, (work.right() as i32 - pw).max(work.x as i32));
        let (lo_y, hi_y) = (
            work.y as i32,
            (work.bottom() as i32 - ph).max(work.y as i32),
        );
        let (x, y) = if let Some(a) = self.anchor {
            let x = (a.x - pw as f32 / 2.0).round() as i32;
            let y = (a.y - ph as f32 / 2.0).round() as i32;
            if work.w > 0.0 && work.h > 0.0 {
                (x.clamp(lo_x, hi_x), y.clamp(lo_y, hi_y))
            } else {
                (x, y)
            }
        } else {
            let wheel = self.slots[0];
            let below = wheel.y + wheel.h;
            let y = if below + ph <= work.bottom() as i32 {
                below
            } else {
                (wheel.y - ph).max(lo_y)
            };
            ((wheel.x + (wheel.w - pw) / 2).clamp(lo_x, hi_x), y)
        };
        (self.slots[PANEL].x, self.slots[PANEL].y) = (x, y);
    }
}

#[cfg(test)]
mod tests {
    use haven_api::{DpiScale, MonitorInfo};

    use super::*;

    fn placement(x: f32, y: f32, radius: f32, level: u8) -> Placement {
        let rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        Placement {
            monitor: MonitorInfo {
                id: MonitorId(7),
                rect,
                work_area: rect,
                dpi_scale: DpiScale(1.0),
                refresh_hz: 60,
                primary: true,
            },
            centre: Point::new(x, y),
            radius,
            level,
        }
    }

    #[test]
    fn a_wheel_is_centred_and_takes_the_resized_size() {
        let mut s = Scene::default();
        s.resize(0, 400, 400);
        s.show(0, &placement(960.0, 300.0, 180.0, 0));
        assert_eq!((s.slots[0].x, s.slots[0].y), (760, 100));
        assert_eq!(s.monitor, Some(MonitorId(7)));
        assert!(s.commit(0).is_ok());
        assert_eq!(s.commit(1), Err("not_shown"));
    }

    #[test]
    fn the_panel_is_below_the_wheel_or_above_without_room() {
        let mut s = Scene::default();
        s.resize(0, 400, 400);
        s.show(0, &placement(960.0, 300.0, 180.0, 0));
        s.resize(PANEL, 400, 100);
        assert_eq!((s.slots[PANEL].x, s.slots[PANEL].y), (760, 500));
        s.show(0, &placement(960.0, 870.0, 180.0, 0));
        assert_eq!(s.slots[PANEL].y, 570);
        s.resize(PANEL, 560, 40);
        assert_eq!((s.slots[PANEL].x, s.slots[PANEL].y), (680, 630));
    }

    #[test]
    fn a_dragged_panel_keeps_its_place_until_the_menu_goes() {
        let mut s = Scene::default();
        s.resize(0, 400, 400);
        s.show(0, &placement(960.0, 300.0, 180.0, 0));
        s.drag_to(10, 20);
        s.resize(PANEL, 400, 150);
        assert_eq!((s.slots[PANEL].x, s.slots[PANEL].y), (10, 20));
        s.hide();
        s.show(0, &placement(960.0, 300.0, 180.0, 0));
        assert_eq!((s.slots[PANEL].x, s.slots[PANEL].y), (760, 500));
    }

    #[test]
    fn a_lone_panel_is_kept_inside_the_work_area() {
        let mut s = Scene::default();
        assert_eq!(s.commit(PANEL), Err("no_buffer"));
        s.resize(PANEL, 300, 100);
        let work = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        s.show_panel(Some(MonitorId(1)), work, Point::new(1900.0, 10.0));
        assert_eq!((s.slots[PANEL].x, s.slots[PANEL].y), (1620, 0));
        assert!(!s.any_visible());
        assert!(s.commit(PANEL).is_ok());
        assert!(s.panel_contains(Point::new(1700.0, 50.0)));
        s.hide_panel();
        assert!(!s.any_visible());
    }
}

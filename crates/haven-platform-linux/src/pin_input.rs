//! What the mouse and the keyboard do with the pinned fields, without any surface: the rules of
//! the Windows pinned windows. Points are physical pixels.

use std::time::{Duration, Instant};

use haven_api::{PinnedMouse, PinnedRegions, Point, Rect};

use crate::panel::{Clicks, DRAG_PX, Shape};

/// What an input asks for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Out {
    Mouse(PinnedMouse),
    Unpin,
    /// The wanted top-left corner of the dragged field, not yet kept on a monitor.
    Move(Point),
    /// A drag ended.
    Dropped,
}

/// The mouse at one moment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct At {
    pub cursor: Point,
    /// The field's top-left corner.
    pub origin: Point,
}

impl At {
    fn local(self) -> Point {
        Point::new(self.cursor.x - self.origin.x, self.cursor.y - self.origin.y)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Press {
    #[default]
    None,
    /// On the unpin button: the release decides.
    Pin,
    /// In the field text; `local` is the last point reported.
    Text {
        local: Point,
    },
    /// Not yet moved far enough to be a drag; `click` if a release asks for the keyboard.
    Pending {
        cursor: Point,
        origin: Point,
        click: bool,
    },
    Dragging {
        cursor: Point,
        origin: Point,
    },
}

fn whole(p: Point) -> (i32, i32) {
    (p.x.floor() as i32, p.y.floor() as i32)
}

fn inside(rect: Option<Rect>, p: Point) -> bool {
    rect.is_some_and(|r| r.contains(p))
}

/// The mouse on one field. There is one mouse, so one of these for all of them.
#[derive(Debug, Default)]
pub(crate) struct PinMouse {
    press: Press,
    clicks: Clicks,
    hover: bool,
}

impl PinMouse {
    pub fn dragging(&self) -> bool {
        matches!(self.press, Press::Dragging { .. })
    }

    pub fn shape(&self, regions: &PinnedRegions, at: At) -> Shape {
        let local = at.local();
        if !self.dragging() && inside(regions.text, local) && !inside(regions.pin, local) {
            Shape::Text
        } else {
            Shape::Arrow
        }
    }

    /// The left button went down; `reach` is how far apart the presses of a multi-click may be.
    pub fn down(
        &mut self,
        regions: &PinnedRegions,
        at: At,
        (alt, shift): (bool, bool),
        now: Instant,
        reach: f32,
    ) -> Option<Out> {
        let local = at.local();
        let pending = |click| Press::Pending {
            cursor: at.cursor,
            origin: at.origin,
            click,
        };
        self.press = if alt {
            pending(false)
        } else if inside(regions.pin, local) {
            Press::Pin
        } else if inside(regions.text, local) {
            Press::Text { local }
        } else {
            pending(true)
        };
        matches!(self.press, Press::Text { .. }).then(|| {
            let clicks = self.clicks.click(at.cursor, now, reach);
            let (x, y) = whole(local);
            Out::Mouse(PinnedMouse::TextDown {
                x,
                y,
                clicks,
                shift,
            })
        })
    }

    fn text_drag(local: Point) -> Out {
        let (x, y) = whole(local);
        Out::Mouse(PinnedMouse::TextDrag { x, y })
    }

    pub fn motion(&mut self, regions: &PinnedRegions, at: At) -> Vec<Out> {
        let mut out = Vec::new();
        let over_pin = inside(regions.pin, at.local());
        if over_pin != self.hover {
            self.hover = over_pin;
            out.push(Out::Mouse(PinnedMouse::PinHover(over_pin)));
        }
        match self.press {
            Press::Text { local } if local != at.local() => {
                self.press = Press::Text { local: at.local() };
                out.push(Self::text_drag(at.local()));
            }
            Press::Pending { cursor, origin, .. }
                if (at.cursor.x - cursor.x).abs() > DRAG_PX
                    || (at.cursor.y - cursor.y).abs() > DRAG_PX =>
            {
                self.press = Press::Dragging { cursor, origin };
                out.push(Out::Mouse(PinnedMouse::Drag(true)));
                out.extend(self.motion(regions, at));
            }
            Press::Dragging { cursor, origin } => out.push(Out::Move(Point::new(
                origin.x + at.cursor.x - cursor.x,
                origin.y + at.cursor.y - cursor.y,
            ))),
            _ => {}
        }
        out
    }

    /// The left button came up.
    pub fn up(&mut self, regions: &PinnedRegions, at: At) -> Vec<Out> {
        match std::mem::take(&mut self.press) {
            Press::Pin if inside(regions.pin, at.local()) => vec![Out::Unpin],
            Press::Pending { click: true, .. } => vec![Out::Mouse(PinnedMouse::EndClick)],
            Press::Dragging { .. } => vec![Out::Mouse(PinnedMouse::Drag(false)), Out::Dropped],
            _ => Vec::new(),
        }
    }

    /// The pointer left the field.
    pub fn leave(&mut self) -> Option<Out> {
        std::mem::take(&mut self.hover).then_some(Out::Mouse(PinnedMouse::PinHover(false)))
    }

    /// The field is gone; a drag that was running ends.
    pub fn reset(&mut self) -> Option<Out> {
        self.hover = false;
        matches!(std::mem::take(&mut self.press), Press::Dragging { .. })
            .then_some(Out::Mouse(PinnedMouse::Drag(false)))
    }

    /// Whether a text selection is held left or right of the text, so that it scrolls on.
    pub fn at_text_edge(&self, regions: &PinnedRegions) -> bool {
        let Press::Text { local } = self.press else {
            return false;
        };
        regions
            .text
            .is_some_and(|r| local.x < r.x || local.x >= r.right())
    }

    /// One step of that scrolling.
    pub fn edge_step(&self, regions: &PinnedRegions) -> Option<Out> {
        match self.press {
            Press::Text { local } if self.at_text_edge(regions) => Some(Self::text_drag(local)),
            _ => None,
        }
    }
}

/// How long a field that lost the keyboard may take to get it back before that counts.
pub(crate) const FOCUS_SETTLE: Duration = Duration::from_millis(60);

/// Which field is to have the keyboard, which one has it and what the core was told.
#[derive(Debug, Default)]
pub(crate) struct PinFocus {
    wanted: Option<u64>,
    has: Option<u64>,
    told: Option<u64>,
}

impl PinFocus {
    /// The field whose surface asks for the keyboard.
    pub fn wanted(&self) -> Option<u64> {
        self.wanted
    }

    pub fn has(&self) -> Option<u64> {
        self.has
    }

    pub fn want(&mut self, id: u64) {
        self.wanted = Some(id);
    }

    /// The keyboard came to `id`; the changes to tell.
    pub fn enter(&mut self, id: u64) -> Vec<(u64, bool)> {
        self.wanted = Some(id);
        self.has = Some(id);
        if self.told == Some(id) {
            return Vec::new();
        }
        self.told
            .replace(id)
            .map(|old| (old, false))
            .into_iter()
            .chain([(id, true)])
            .collect()
    }

    /// The keyboard left `id`'s surface; it may still come back.
    pub fn leave(&mut self, id: u64) {
        if self.has == Some(id) {
            self.has = None;
        }
    }

    /// `id` is to lose the keyboard; `true` if the core has to hear that.
    pub fn lose(&mut self, id: u64) -> bool {
        self.leave(id);
        if self.wanted == Some(id) {
            self.wanted = None;
        }
        let told = self.told == Some(id);
        if told {
            self.told = None;
        }
        told
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regions() -> PinnedRegions {
        PinnedRegions {
            pin: Some(Rect::new(260.0, 5.0, 30.0, 30.0)),
            text: Some(Rect::new(10.0, 5.0, 200.0, 30.0)),
        }
    }

    fn at(x: f32, y: f32) -> At {
        At {
            cursor: Point::new(100.0 + x, 200.0 + y),
            origin: Point::new(100.0, 200.0),
        }
    }

    fn down(m: &mut PinMouse, a: At, alt: bool) -> Option<Out> {
        m.down(&regions(), a, (alt, false), Instant::now(), 4.0)
    }

    #[test]
    fn the_pin_unpins_only_when_released_on_it() {
        let mut m = PinMouse::default();
        assert_eq!(down(&mut m, at(270.0, 10.0), false), None);
        assert_eq!(m.up(&regions(), at(270.0, 10.0)), [Out::Unpin]);
        down(&mut m, at(270.0, 10.0), false);
        assert_eq!(m.up(&regions(), at(100.0, 10.0)), []);
    }

    #[test]
    fn text_presses_count_and_a_selection_scrolls_at_the_edge() {
        let mut m = PinMouse::default();
        let now = Instant::now();
        for clicks in [1, 2, 3, 1] {
            let out = m.down(&regions(), at(20.0, 20.0), (false, false), now, 4.0);
            assert!(
                matches!(out, Some(Out::Mouse(PinnedMouse::TextDown { clicks: c, .. })) if c == clicks),
                "{out:?}"
            );
        }
        assert_eq!(
            m.motion(&regions(), at(400.0, 20.0)),
            [PinMouse::text_drag(Point::new(400.0, 20.0))]
        );
        assert!(m.at_text_edge(&regions()));
        assert!(m.edge_step(&regions()).is_some());
        assert_eq!(m.up(&regions(), at(400.0, 20.0)), []);
        assert!(!m.at_text_edge(&regions()));
    }

    #[test]
    fn the_rim_drags_and_a_plain_click_on_it_ends_as_one() {
        let mut m = PinMouse::default();
        down(&mut m, at(230.0, 2.0), false);
        assert_eq!(m.motion(&regions(), at(233.0, 2.0)), []);
        assert_eq!(
            m.up(&regions(), at(233.0, 2.0)),
            [Out::Mouse(PinnedMouse::EndClick)]
        );
        down(&mut m, at(230.0, 2.0), false);
        assert_eq!(
            m.motion(&regions(), at(250.0, 12.0)),
            [
                Out::Mouse(PinnedMouse::Drag(true)),
                Out::Move(Point::new(120.0, 210.0))
            ]
        );
        assert_eq!(
            m.up(&regions(), at(250.0, 12.0)),
            [Out::Mouse(PinnedMouse::Drag(false)), Out::Dropped]
        );
        // With Alt the text drags too, and a press without a move does nothing.
        assert_eq!(down(&mut m, at(20.0, 20.0), true), None);
        assert_eq!(m.up(&regions(), at(20.0, 20.0)), []);
    }

    #[test]
    fn hover_and_the_text_shape() {
        let mut m = PinMouse::default();
        assert_eq!(
            m.motion(&regions(), at(270.0, 10.0)),
            [Out::Mouse(PinnedMouse::PinHover(true))]
        );
        assert_eq!(m.motion(&regions(), at(271.0, 10.0)), []);
        assert!(m.leave().is_some());
        assert!(m.leave().is_none());
        assert_eq!(m.shape(&regions(), at(20.0, 20.0)), Shape::Text);
        assert_eq!(m.shape(&regions(), at(270.0, 20.0)), Shape::Arrow);
    }

    #[test]
    fn each_focus_change_is_told_once() {
        let mut f = PinFocus::default();
        f.want(1);
        assert_eq!(f.enter(1), [(1, true)]);
        // Away to the menu and back.
        f.leave(1);
        assert_eq!(f.enter(1), []);
        assert_eq!(f.enter(2), [(1, false), (2, true)]);
        f.leave(2);
        assert!(f.lose(2));
        assert!(!f.lose(2));
        assert_eq!((f.wanted(), f.has()), (None, None));
    }
}

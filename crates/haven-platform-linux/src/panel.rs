//! What the mouse does on the panel: the rules of the Windows panel window, without any surface.
//! Points are physical pixels, `local` ones counted from the panel's top-left corner.

use std::time::{Duration, Instant};

use haven_api::{OPEN_BUTTON, PinnedMouse, Point, Rect, RequestId, RowAction, UiEvent};

/// Movement that turns a press on the panel's rim into a drag.
pub(crate) const DRAG_PX: f32 = 4.0;
/// Presses this close in time and place count as one multi-click (KDE's default time).
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// How far apart the presses of a multi-click may be, in logical pixels.
pub(crate) const DOUBLE_CLICK_PX: f32 = 4.0;
/// How often a text selection held outside the field scrolls it on.
pub(crate) const EDGE_SCROLL: Duration = Duration::from_millis(30);
/// One wheel notch in the high resolution unit.
const NOTCH: i32 = 120;
/// Continuous scrolling that counts as one line.
const LINE_PIXELS: f64 = 15.0;

const FIELD: &str = "haven:field";
const ROW: &str = "haven:row:";

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HitRegion {
    pub rect: Rect,
    pub card: RequestId,
    pub button: String,
}

/// What an input asks for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Out {
    Ui(UiEvent),
    /// Lines to scroll the result list, positive is down.
    Scroll(i32),
    /// The panel's new top-left corner, not yet kept on a monitor.
    Move(Point),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Shape {
    Arrow,
    Text,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Press {
    #[default]
    None,
    /// On a button or a row: the release decides.
    Button,
    /// In the field text; `local` is the last point reported.
    Text {
        local: Point,
    },
    /// On the rim, not yet moved far enough to be a drag.
    Pending {
        cursor: Point,
        origin: Point,
    },
    Dragging {
        cursor: Point,
        origin: Point,
    },
}

/// The mouse at one moment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct At {
    pub cursor: Point,
    /// The panel's top-left corner.
    pub origin: Point,
}

impl At {
    fn local(self) -> Point {
        Point::new(self.cursor.x - self.origin.x, self.cursor.y - self.origin.y)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Clicks {
    last: Option<(Instant, Point)>,
    count: u8,
}

impl Clicks {
    /// 1, 2, 3 and over again.
    pub fn click(&mut self, at: Point, now: Instant, reach: f32) -> u8 {
        let again = self.last.is_some_and(|(then, p)| {
            now.saturating_duration_since(then) <= DOUBLE_CLICK
                && (at.x - p.x).abs() <= reach
                && (at.y - p.y).abs() <= reach
        });
        self.count = if again && self.count < 3 {
            self.count + 1
        } else {
            1
        };
        self.last = Some((now, at));
        self.count
    }
}

#[derive(Debug, Default)]
pub(crate) struct Panel {
    regions: Vec<HitRegion>,
    press: Press,
    clicks: Clicks,
    hovering: bool,
    /// Scrolling not yet worth a line.
    notches: i32,
    pixels: f64,
}

fn hit(regions: &[HitRegion], p: Point) -> Option<&HitRegion> {
    regions.iter().rev().find(|r| r.rect.contains(p))
}

/// Regions of the search field and its result list are not part of a card.
fn is_field(r: &HitRegion) -> bool {
    matches!(r.button.as_str(), "haven:pin" | FIELD | "haven:field_close")
        || r.button.starts_with(ROW)
}

fn whole(p: Point) -> (i32, i32) {
    (p.x.floor() as i32, p.y.floor() as i32)
}

impl Panel {
    /// Whether the panel takes the mouse at all: without regions it is click-through.
    pub fn takes_mouse(&self) -> bool {
        !self.regions.is_empty()
    }

    pub fn set_regions(&mut self, regions: Vec<HitRegion>) {
        if regions.is_empty() {
            self.hovering = false;
        }
        self.regions = regions;
    }

    /// The panel left the screen.
    pub fn reset(&mut self) {
        self.press = Press::None;
        self.hovering = false;
    }

    pub fn hover(&mut self, inside: bool) -> Option<Out> {
        (self.hovering != inside).then(|| {
            self.hovering = inside;
            Out::Ui(UiEvent::PanelHover { inside })
        })
    }

    /// The card an outside click closes: one without a search field and without a button that
    /// opens something.
    pub fn dismissed_by_outside_click(&self) -> Option<RequestId> {
        let mut cards = self.regions.iter().filter(|r| !is_field(r)).peekable();
        let first = cards.peek()?.card;
        cards.all(|r| r.button != OPEN_BUTTON).then_some(first)
    }

    pub fn dragging(&self) -> bool {
        matches!(self.press, Press::Dragging { .. })
    }

    pub fn shape(&self, at: At) -> Shape {
        match hit(&self.regions, at.local()) {
            Some(r) if r.button == FIELD && !self.dragging() => Shape::Text,
            _ => Shape::Arrow,
        }
    }

    /// The left button went down on the panel; `scale` is the monitor's.
    pub fn down(&mut self, at: At, mods: Modifiers, now: Instant, scale: f32) -> Option<Out> {
        let local = at.local();
        let has_field = self.regions.iter().any(is_field);
        let pending = Press::Pending {
            cursor: at.cursor,
            origin: at.origin,
        };
        if mods.alt && has_field {
            self.press = pending;
            return None;
        }
        match hit(&self.regions, local) {
            Some(r) if r.button == FIELD => {
                let clicks = self
                    .clicks
                    .click(at.cursor, now, DOUBLE_CLICK_PX * scale.max(1.0));
                self.press = Press::Text { local };
                let (x, y) = whole(local);
                Some(Out::Ui(UiEvent::FieldMouse {
                    mouse: PinnedMouse::TextDown {
                        x,
                        y,
                        clicks,
                        shift: mods.shift,
                    },
                }))
            }
            None if has_field => {
                self.press = pending;
                None
            }
            _ => {
                self.press = Press::Button;
                None
            }
        }
    }

    fn text_drag(local: Point) -> Out {
        let (x, y) = whole(local);
        Out::Ui(UiEvent::FieldMouse {
            mouse: PinnedMouse::TextDrag { x, y },
        })
    }

    /// The mouse moved with the button held.
    pub fn motion(&mut self, at: At) -> Option<Out> {
        match self.press {
            Press::Text { local } if local != at.local() => {
                self.press = Press::Text { local: at.local() };
                Some(Self::text_drag(at.local()))
            }
            Press::Pending { cursor, origin }
                if (at.cursor.x - cursor.x).abs() > DRAG_PX
                    || (at.cursor.y - cursor.y).abs() > DRAG_PX =>
            {
                self.press = Press::Dragging { cursor, origin };
                self.motion(at)
            }
            Press::Dragging { cursor, origin } => Some(Out::Move(Point::new(
                origin.x + at.cursor.x - cursor.x,
                origin.y + at.cursor.y - cursor.y,
            ))),
            _ => None,
        }
    }

    /// Whether a text selection is held left or right of the field, so that it scrolls on.
    pub fn at_text_edge(&self) -> bool {
        let Press::Text { local } = self.press else {
            return false;
        };
        self.regions
            .iter()
            .find(|r| r.button == FIELD)
            .is_some_and(|r| local.x < r.rect.x || local.x >= r.rect.right())
    }

    /// One step of that scrolling.
    pub fn edge_step(&self) -> Option<Out> {
        match self.press {
            Press::Text { local } if self.at_text_edge() => Some(Self::text_drag(local)),
            _ => None,
        }
    }

    /// The left button came up.
    pub fn up(&mut self, at: At, mods: Modifiers) -> Option<Out> {
        match std::mem::take(&mut self.press) {
            Press::Pending { .. } => Some(Out::Ui(UiEvent::PanelFocus)),
            Press::Dragging { .. } => Some(Out::Ui(UiEvent::PanelMoved { pos: at.origin })),
            Press::Button => {
                let r = hit(&self.regions, at.local())?;
                Some(Out::Ui(match r.button.strip_prefix(ROW) {
                    Some(index) => UiEvent::RowClick {
                        index: index.parse().ok()?,
                        action: RowAction::from_mods(mods.shift, mods.ctrl),
                    },
                    None => UiEvent::CardButton {
                        card: r.card,
                        button: r.button.clone(),
                    },
                }))
            }
            Press::None | Press::Text { .. } => None,
        }
    }

    /// The wheel over the panel: a result list scrolls by lines. `value120` and `discrete` are
    /// what a notched wheel reports, `pixels` what a touchpad does.
    pub fn wheel(&mut self, value120: i32, discrete: i32, pixels: f64) -> Option<Out> {
        if !self.regions.iter().any(|r| r.button.starts_with(ROW)) {
            return None;
        }
        let lines = if value120 != 0 {
            self.notches += value120;
            let lines = self.notches / NOTCH;
            self.notches -= lines * NOTCH;
            lines
        } else if discrete != 0 {
            discrete
        } else {
            self.pixels += pixels;
            let lines = (self.pixels / LINE_PIXELS) as i32;
            self.pixels -= f64::from(lines) * LINE_PIXELS;
            lines
        };
        (lines != 0).then_some(Out::Scroll(lines))
    }
}

/// `pos` moved so that a panel of this size stays inside `area`.
pub(crate) fn keep_inside(pos: Point, size: (f32, f32), area: Rect) -> Point {
    Point::new(
        pos.x.min(area.right() - size.0).max(area.x).round(),
        pos.y.min(area.bottom() - size.1).max(area.y).round(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(button: &str, x: f32, y: f32, w: f32, h: f32) -> HitRegion {
        HitRegion {
            rect: Rect::new(x, y, w, h),
            card: RequestId(3),
            button: button.into(),
        }
    }

    fn search() -> Panel {
        let mut p = Panel::default();
        p.set_regions(vec![
            region(FIELD, 10.0, 10.0, 200.0, 30.0),
            region("haven:pin", 220.0, 10.0, 30.0, 30.0),
            region("haven:row:4", 10.0, 50.0, 240.0, 30.0),
        ]);
        p
    }

    fn at(x: f32, y: f32) -> At {
        At {
            cursor: Point::new(100.0 + x, 200.0 + y),
            origin: Point::new(100.0, 200.0),
        }
    }

    fn down(p: &mut Panel, a: At, mods: Modifiers) -> Option<Out> {
        p.down(a, mods, Instant::now(), 1.0)
    }

    #[test]
    fn a_row_click_carries_its_index_and_modifiers() {
        let mut p = search();
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(down(&mut p, at(20.0, 60.0), shift), None);
        assert_eq!(
            p.up(at(20.0, 60.0), shift),
            Some(Out::Ui(UiEvent::RowClick {
                index: 4,
                action: RowAction::from_mods(true, false),
            }))
        );
        assert_eq!(p.up(at(20.0, 60.0), shift), None);
    }

    #[test]
    fn a_button_sends_its_card_and_name() {
        let mut p = search();
        down(&mut p, at(230.0, 20.0), Modifiers::default());
        assert_eq!(
            p.up(at(230.0, 20.0), Modifiers::default()),
            Some(Out::Ui(UiEvent::CardButton {
                card: RequestId(3),
                button: "haven:pin".into(),
            }))
        );
    }

    #[test]
    fn the_field_counts_clicks_and_follows_a_drag() {
        let mut p = search();
        let now = Instant::now();
        for (n, clicks) in [(0, 1), (1, 2), (2, 3), (3, 1)] {
            let out = p.down(at(20.0, 20.0), Modifiers::default(), now, 1.0);
            let Some(Out::Ui(UiEvent::FieldMouse {
                mouse: PinnedMouse::TextDown { clicks: got, .. },
            })) = out
            else {
                panic!("press {n}: {out:?}");
            };
            assert_eq!(got, clicks, "press {n}");
        }
        assert_eq!(
            p.motion(at(50.0, 20.0)),
            Some(Panel::text_drag(Point::new(50.0, 20.0)))
        );
        assert_eq!(p.motion(at(50.0, 20.0)), None);
        assert!(!p.at_text_edge());
        p.motion(at(400.0, 20.0));
        assert!(p.at_text_edge());
        assert!(p.edge_step().is_some());
        assert_eq!(p.up(at(400.0, 20.0), Modifiers::default()), None);
        assert!(!p.at_text_edge());
    }

    #[test]
    fn the_rim_drags_and_a_plain_click_on_it_asks_for_the_focus() {
        let mut p = search();
        down(&mut p, at(5.0, 5.0), Modifiers::default());
        assert_eq!(p.motion(at(8.0, 5.0)), None);
        assert_eq!(
            p.up(at(8.0, 5.0), Modifiers::default()),
            Some(Out::Ui(UiEvent::PanelFocus))
        );
        down(&mut p, at(5.0, 5.0), Modifiers::default());
        assert_eq!(
            p.motion(at(25.0, 15.0)),
            Some(Out::Move(Point::new(120.0, 210.0)))
        );
        assert!(p.dragging());
        assert!(matches!(
            p.up(at(25.0, 15.0), Modifiers::default()),
            Some(Out::Ui(UiEvent::PanelMoved { .. }))
        ));
        // With Alt the field drags too.
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        assert_eq!(down(&mut p, at(20.0, 20.0), alt), None);
        assert!(matches!(p.motion(at(60.0, 20.0)), Some(Out::Move(_))));
    }

    #[test]
    fn only_a_list_scrolls_and_small_steps_add_up() {
        let mut p = search();
        assert_eq!(p.wheel(120, 1, 15.0), Some(Out::Scroll(1)));
        assert_eq!(p.wheel(-60, 0, -7.0), None);
        assert_eq!(p.wheel(-60, 0, -7.0), Some(Out::Scroll(-1)));
        assert_eq!(p.wheel(0, 0, 10.0), None);
        assert_eq!(p.wheel(0, 0, 10.0), Some(Out::Scroll(1)));
        p.set_regions(vec![region(FIELD, 0.0, 0.0, 10.0, 10.0)]);
        assert_eq!(p.wheel(120, 1, 15.0), None);
    }

    #[test]
    fn hover_is_told_once_and_the_text_shape_only_over_the_field() {
        let mut p = search();
        assert!(p.hover(true).is_some());
        assert!(p.hover(true).is_none());
        assert!(p.hover(false).is_some());
        assert_eq!(p.shape(at(20.0, 20.0)), Shape::Text);
        assert_eq!(p.shape(at(230.0, 20.0)), Shape::Arrow);
    }

    #[test]
    fn an_outside_click_closes_only_a_plain_card() {
        let mut p = Panel::default();
        assert_eq!(p.dismissed_by_outside_click(), None);
        assert!(!p.takes_mouse());
        p.set_regions(vec![region("ok", 0.0, 0.0, 10.0, 10.0)]);
        assert_eq!(p.dismissed_by_outside_click(), Some(RequestId(3)));
        p.set_regions(vec![region(OPEN_BUTTON, 0.0, 0.0, 10.0, 10.0)]);
        assert_eq!(p.dismissed_by_outside_click(), None);
        assert_eq!(search().dismissed_by_outside_click(), None);
    }

    #[test]
    fn a_dragged_panel_stays_on_the_monitor() {
        let area = Rect::new(0.0, 0.0, 1920.0, 1036.0);
        let size = (500.0, 200.0);
        assert_eq!(
            keep_inside(Point::new(-40.0, 2000.0), size, area),
            Point::new(0.0, 836.0)
        );
        assert_eq!(
            keep_inside(Point::new(300.0, 300.0), size, area),
            Point::new(300.0, 300.0)
        );
    }
}

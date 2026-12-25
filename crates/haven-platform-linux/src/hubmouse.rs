//! What the mouse's buttons and wheel are reported as, and the left button held on the player.

use haven_api::HubMouse;

use crate::claims::MouseMode;

/// `BTN_LEFT`, `BTN_RIGHT` and `BTN_MIDDLE`.
pub(crate) const LEFT: u32 = 0x110;
pub(crate) const RIGHT: u32 = 0x111;
const MIDDLE: u32 = 0x112;
/// The side buttons. Mice name them `BTN_SIDE` and `BTN_EXTRA`, some `BTN_BACK` and
/// `BTN_FORWARD`.
const SIDE: u32 = 0x113;
const EXTRA: u32 = 0x114;
const FORWARD: u32 = 0x115;
const BACK: u32 = 0x116;

/// `value120` of one notch.
const NOTCH_120: f32 = 120.0;
/// What a wheel notch scrolls where only the distance is told.
const NOTCH_PIXELS: f64 = 15.0;

/// What a press outside haven's panel is reported as.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Report {
    Click,
    Outside,
    Hub(HubMouse),
    Side { forward: bool },
}

#[derive(Debug, Default)]
pub(crate) struct HubButtons {
    /// The side buttons are caught.
    pub side: bool,
    /// `LeftDown` was reported and its `LeftUp` is owed.
    held: bool,
    /// Scrolled distance not yet a whole notch, down positive.
    pixels: f64,
}

impl HubButtons {
    /// One report at most for one press, by the mode at the time of the press.
    pub fn press(&mut self, mode: MouseMode, button: u32) -> Option<Report> {
        let forward = match button {
            SIDE | BACK => Some(false),
            EXTRA | FORWARD => Some(true),
            _ => None,
        };
        if let Some(forward) = forward {
            let asked = self.side && matches!(mode, MouseMode::Armed | MouseMode::Hub);
            return asked.then_some(Report::Side { forward });
        }
        match mode {
            MouseMode::Armed if button == LEFT => Some(Report::Click),
            MouseMode::Observe if button == LEFT || button == RIGHT => Some(Report::Outside),
            MouseMode::Hub => {
                let input = match button {
                    LEFT => {
                        self.held = true;
                        HubMouse::LeftDown
                    }
                    RIGHT => HubMouse::RightDown,
                    MIDDLE => HubMouse::MiddleDown,
                    _ => return None,
                };
                Some(Report::Hub(input))
            }
            _ => None,
        }
    }

    /// The held left button is up, or its release cannot arrive any more. Whatever the mode is
    /// by now; `None` when nothing is owed.
    pub fn end(&mut self) -> Option<HubMouse> {
        std::mem::take(&mut self.held).then_some(HubMouse::LeftUp)
    }

    /// The wheel in `Hub` mode: `value120` and `discrete` are what a notched wheel reports
    /// besides the distance, `pixels` alone what a touchpad does. Positive is down here, up in
    /// the report.
    pub fn wheel(&mut self, value120: i32, discrete: i32, pixels: f64) -> Option<HubMouse> {
        let notches = if value120 != 0 {
            self.pixels = 0.0;
            -value120 as f32 / NOTCH_120
        } else if discrete != 0 {
            self.pixels = 0.0;
            -discrete as f32
        } else {
            if pixels * self.pixels < 0.0 {
                self.pixels = 0.0;
            }
            self.pixels += pixels;
            let whole = (self.pixels / NOTCH_PIXELS).trunc();
            self.pixels -= whole * NOTCH_PIXELS;
            -whole as f32
        };
        (notches != 0.0).then_some(HubMouse::Wheel { notches })
    }

    /// The scrolling stopped, or the mouse is not the player's any more.
    pub fn drop_wheel(&mut self) {
        self.pixels = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODES: [MouseMode; 4] = [
        MouseMode::Off,
        MouseMode::Armed,
        MouseMode::Observe,
        MouseMode::Hub,
    ];

    fn notches(notches: f32) -> HubMouse {
        HubMouse::Wheel { notches }
    }

    #[test]
    fn one_press_is_at_most_one_report() {
        let mut b = HubButtons::default();
        for button in [LEFT, RIGHT, MIDDLE, 0x113] {
            assert_eq!(b.press(MouseMode::Off, button), None);
        }
        assert_eq!(b.press(MouseMode::Armed, LEFT), Some(Report::Click));
        assert_eq!(b.press(MouseMode::Armed, RIGHT), None);
        assert_eq!(b.press(MouseMode::Armed, MIDDLE), None);
        assert_eq!(b.press(MouseMode::Observe, LEFT), Some(Report::Outside));
        assert_eq!(b.press(MouseMode::Observe, RIGHT), Some(Report::Outside));
        assert_eq!(b.press(MouseMode::Observe, MIDDLE), None);
        for (button, input) in [
            (LEFT, HubMouse::LeftDown),
            (RIGHT, HubMouse::RightDown),
            (MIDDLE, HubMouse::MiddleDown),
        ] {
            assert_eq!(b.press(MouseMode::Hub, button), Some(Report::Hub(input)));
        }
        assert_eq!(b.press(MouseMode::Hub, 0x113), None);
    }

    #[test]
    fn side_buttons_are_taken_only_when_asked() {
        let buttons = [(SIDE, false), (EXTRA, true), (FORWARD, true), (BACK, false)];
        for side in [false, true] {
            for mode in MODES {
                let mut b = HubButtons {
                    side,
                    ..HubButtons::default()
                };
                let taken = side && matches!(mode, MouseMode::Armed | MouseMode::Hub);
                for (button, forward) in buttons {
                    let want = taken.then_some(Report::Side { forward });
                    assert_eq!(b.press(mode, button), want, "{mode:?} {side} {button:#x}");
                }
                // No release is reported for them.
                assert_eq!(b.end(), None);
            }
        }
    }

    #[test]
    fn a_hub_press_ends_exactly_once() {
        for later in MODES {
            let mut b = HubButtons::default();
            b.press(MouseMode::Hub, LEFT);
            // Other buttons meanwhile do not end it, and a change of mode asks nothing here.
            b.press(later, RIGHT);
            b.press(later, MIDDLE);
            assert_eq!(b.end(), Some(HubMouse::LeftUp));
            assert_eq!(b.end(), None);
        }
    }

    #[test]
    fn a_press_outside_hub_mode_owes_no_release() {
        for mode in [MouseMode::Off, MouseMode::Armed, MouseMode::Observe] {
            let mut b = HubButtons::default();
            b.press(mode, LEFT);
            assert_eq!(b.end(), None);
        }
    }

    #[test]
    fn a_wheel_notch_counts_once() {
        let mut b = HubButtons::default();
        // A mouse tells the notch and the distance together.
        assert_eq!(b.wheel(-120, 0, -15.0), Some(notches(1.0)));
        assert_eq!(b.wheel(120, 0, 15.0), Some(notches(-1.0)));
        assert_eq!(b.wheel(0, -1, -15.0), Some(notches(1.0)));
        // A fine wheel.
        assert_eq!(b.wheel(-30, 0, -3.75), Some(notches(0.25)));
        // The distance alone.
        assert_eq!(b.wheel(0, 0, -15.0), Some(notches(1.0)));
        assert_eq!(b.wheel(0, 0, 30.0), Some(notches(-2.0)));
        assert_eq!(b.wheel(0, 0, 0.0), None);
    }

    #[test]
    fn small_scrolls_add_up_without_a_flood() {
        let mut b = HubButtons::default();
        let got: Vec<_> = (0..40).filter_map(|_| b.wheel(0, 0, 1.5)).collect();
        assert_eq!(got, [HubMouse::Wheel { notches: -1.0 }; 4]);
        // Turning back, or a stop, starts anew.
        assert_eq!(b.wheel(0, 0, 10.0), None);
        assert_eq!(b.wheel(0, 0, -10.0), None);
        b.drop_wheel();
        assert_eq!(b.wheel(0, 0, -10.0), None);
        assert_eq!(b.wheel(0, 0, -5.0), Some(notches(1.0)));
    }
}

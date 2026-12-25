//! The logic of the mouse hook without the OS: what a button or wheel message means in the
//! current mode, whether it is swallowed, and which releases are still owed to the hook. The
//! hook callback feeds it real messages; the tests feed it fake ones.

use haven_api::HubMouse;

// The values of the window messages of the same names.
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MBUTTONDOWN: u32 = 0x0207;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_XBUTTONDOWN: u32 = 0x020B;
pub const WM_XBUTTONUP: u32 = 0x020C;

/// Wheel units of one notch.
const NOTCH: f32 = 120.0;
/// A precision touchpad sends many small steps; they are gathered up to a quarter notch.
const WHEEL_STEP: i32 = 30;

const LEFT: u8 = 1;
const RIGHT: u8 = 2;
const MIDDLE: u8 = 4;
const BACK: u8 = 8;
const FORWARD: u8 = 16;

/// What the hook is installed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookMode {
    /// The left click chooses.
    Swallow,
    /// Clicks outside the panel are only noticed.
    ObserveOutside,
    /// The mouse is the player's.
    Hub,
    /// Disarmed: only the releases still owed are swallowed.
    Off,
}

/// What the hook remembers between two messages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    /// Buttons whose press was swallowed, so their release is too.
    swallowed: u8,
    /// The left button went down as `HubMouse::LeftDown`: its release is reported.
    hub_left: bool,
    /// Wheel units not yet reported.
    wheel: i32,
}

impl Held {
    /// No release is owed: a disarmed hook can be removed.
    pub fn idle(self) -> bool {
        self.swallowed == 0
    }

    /// The hook left `Hub`: what the wheel gathered belongs to no one.
    pub fn drop_wheel(&mut self) {
        self.wheel = 0;
    }
}

/// What the core is told.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Report {
    Click,
    Outside,
    Hub(HubMouse),
    Side { forward: bool },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Verdict {
    pub report: Option<Report>,
    pub swallow: bool,
}

const PASS: Verdict = Verdict {
    report: None,
    swallow: false,
};

fn swallow(report: Option<Report>) -> Verdict {
    Verdict {
        report,
        swallow: true,
    }
}

/// One message of the low-level mouse hook. `mouse_data` is that of `MSLLHOOKSTRUCT`;
/// `side`: the back and forward buttons are caught too. `on_panel` (the pointer is over haven's
/// clickable panel) is only asked when it matters.
pub fn decide(
    mode: HookMode,
    side: bool,
    held: &mut Held,
    msg: u32,
    mouse_data: u32,
    on_panel: impl FnOnce() -> bool,
) -> Verdict {
    match msg {
        WM_LBUTTONDOWN => press(mode, held, LEFT, on_panel),
        WM_RBUTTONDOWN => press(mode, held, RIGHT, on_panel),
        WM_MBUTTONDOWN => press(mode, held, MIDDLE, on_panel),
        WM_LBUTTONUP => release(held, LEFT),
        WM_RBUTTONUP => release(held, RIGHT),
        WM_MBUTTONUP => release(held, MIDDLE),
        WM_XBUTTONDOWN => match x_button(mouse_data) {
            Some(button) => side_press(mode, side, held, button, on_panel),
            None => PASS,
        },
        WM_XBUTTONUP => match x_button(mouse_data) {
            Some(button) => release(held, button),
            None => PASS,
        },
        WM_MOUSEWHEEL if mode == HookMode::Hub && !on_panel() => wheel(held, mouse_data),
        _ => PASS,
    }
}

fn press(
    mode: HookMode,
    held: &mut Held,
    button: u8,
    on_panel: impl FnOnce() -> bool,
) -> Verdict {
    // A new press: an earlier release of this button never reached the hook.
    held.swallowed &= !button;
    if button == LEFT {
        held.hub_left = false;
    }
    let report = match mode {
        HookMode::Swallow if button == LEFT => Report::Click,
        HookMode::ObserveOutside if button != MIDDLE => Report::Outside,
        HookMode::Hub => Report::Hub(match button {
            LEFT => HubMouse::LeftDown,
            RIGHT => HubMouse::RightDown,
            _ => HubMouse::MiddleDown,
        }),
        _ => return PASS,
    };
    if on_panel() {
        return PASS;
    }
    if report == Report::Outside {
        return Verdict {
            report: Some(report),
            swallow: false,
        };
    }
    held.swallowed |= button;
    if report == Report::Hub(HubMouse::LeftDown) {
        held.hub_left = true;
    }
    swallow(Some(report))
}

/// The high word names the side button: 1 is back, 2 is forward.
fn x_button(mouse_data: u32) -> Option<u8> {
    match mouse_data >> 16 {
        1 => Some(BACK),
        2 => Some(FORWARD),
        _ => None,
    }
}

fn side_press(
    mode: HookMode,
    side: bool,
    held: &mut Held,
    button: u8,
    on_panel: impl FnOnce() -> bool,
) -> Verdict {
    // As in `press`.
    held.swallowed &= !button;
    let asked = side && matches!(mode, HookMode::Swallow | HookMode::Hub);
    if !asked || on_panel() {
        return PASS;
    }
    held.swallowed |= button;
    swallow(Some(Report::Side {
        forward: button == FORWARD,
    }))
}

fn release(held: &mut Held, button: u8) -> Verdict {
    if held.swallowed & button == 0 {
        return PASS;
    }
    held.swallowed &= !button;
    let hub = button == LEFT && std::mem::take(&mut held.hub_left);
    swallow(hub.then_some(Report::Hub(HubMouse::LeftUp)))
}

fn wheel(held: &mut Held, mouse_data: u32) -> Verdict {
    // The signed high word; up (away from the user) is positive.
    let delta = i32::from((mouse_data >> 16) as u16 as i16);
    if delta.signum() == -held.wheel.signum() {
        held.wheel = 0;
    }
    held.wheel += delta;
    if held.wheel.abs() < WHEEL_STEP {
        return swallow(None);
    }
    let notches = std::mem::take(&mut held.wheel) as f32 / NOTCH;
    swallow(Some(Report::Hub(HubMouse::Wheel { notches })))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODES: [HookMode; 4] = [
        HookMode::Swallow,
        HookMode::ObserveOutside,
        HookMode::Hub,
        HookMode::Off,
    ];
    const BUTTONS: [(u32, u32); 3] = [
        (WM_LBUTTONDOWN, WM_LBUTTONUP),
        (WM_RBUTTONDOWN, WM_RBUTTONUP),
        (WM_MBUTTONDOWN, WM_MBUTTONUP),
    ];

    fn send(mode: HookMode, held: &mut Held, msg: u32) -> Verdict {
        decide(mode, false, held, msg, 0, || false)
    }

    fn turn(held: &mut Held, delta: i16) -> Verdict {
        let data = u32::from(delta as u16) << 16;
        decide(HookMode::Hub, false, held, WM_MOUSEWHEEL, data, || false)
    }

    fn hub(input: HubMouse) -> Verdict {
        swallow(Some(Report::Hub(input)))
    }

    #[test]
    fn hub_takes_every_button() {
        let mut held = Held::default();
        let down = [HubMouse::LeftDown, HubMouse::RightDown, HubMouse::MiddleDown];
        for ((press, release), input) in BUTTONS.into_iter().zip(down) {
            assert_eq!(send(HookMode::Hub, &mut held, press), hub(input));
            let up = send(HookMode::Hub, &mut held, release);
            let left = (release == WM_LBUTTONUP).then_some(Report::Hub(HubMouse::LeftUp));
            assert_eq!(up, swallow(left));
            assert!(held.idle());
        }
    }

    #[test]
    fn a_swallowed_press_keeps_its_release_in_every_mode() {
        for (press, release) in BUTTONS {
            for later in MODES {
                let mut held = Held::default();
                assert!(send(HookMode::Hub, &mut held, press).swallow);
                assert!(!held.idle());
                let up = send(later, &mut held, release);
                assert!(up.swallow, "{press:#x} then {later:?}");
                assert_eq!(up.report.is_some(), release == WM_LBUTTONUP);
                // Exactly once.
                assert_eq!(send(later, &mut held, release), PASS);
                assert!(held.idle());
            }
        }
    }

    #[test]
    fn a_click_is_reported_once_and_its_release_is_not() {
        for later in MODES {
            let mut held = Held::default();
            let down = send(HookMode::Swallow, &mut held, WM_LBUTTONDOWN);
            assert_eq!(down, swallow(Some(Report::Click)));
            assert_eq!(send(later, &mut held, WM_LBUTTONUP), swallow(None));
        }
    }

    #[test]
    fn a_release_without_a_swallowed_press_passes() {
        for (press, release) in BUTTONS {
            for before in [HookMode::Off, HookMode::ObserveOutside] {
                for later in MODES {
                    let mut held = Held::default();
                    assert!(!send(before, &mut held, press).swallow);
                    assert_eq!(send(later, &mut held, release), PASS);
                }
            }
        }
    }

    #[test]
    fn other_modes_take_no_more_than_before() {
        let mut held = Held::default();
        for msg in [WM_RBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEWHEEL] {
            assert_eq!(send(HookMode::Swallow, &mut held, msg), PASS);
        }
        for msg in [WM_MBUTTONDOWN, WM_MOUSEWHEEL] {
            assert_eq!(send(HookMode::ObserveOutside, &mut held, msg), PASS);
        }
        for msg in [WM_LBUTTONDOWN, WM_RBUTTONDOWN] {
            let seen = send(HookMode::ObserveOutside, &mut held, msg);
            assert_eq!((seen.report, seen.swallow), (Some(Report::Outside), false));
        }
        for msg in [WM_LBUTTONDOWN, WM_RBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEWHEEL] {
            assert_eq!(send(HookMode::Off, &mut held, msg), PASS);
        }
        assert!(held.idle());
    }

    #[test]
    fn the_panel_keeps_its_mouse() {
        let mut held = Held::default();
        for mode in MODES {
            for msg in [WM_LBUTTONDOWN, WM_RBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEWHEEL] {
                assert_eq!(decide(mode, false, &mut held, msg, 120 << 16, || true), PASS);
            }
        }
        assert!(held.idle());
    }

    /// Back and forward: `mouse_data` of each and whether it is forward.
    const SIDES: [(u32, bool); 2] = [(1 << 16, false), (2 << 16, true)];

    fn x(mode: HookMode, side: bool, held: &mut Held, msg: u32, data: u32) -> Verdict {
        decide(mode, side, held, msg, data, || false)
    }

    #[test]
    fn side_buttons_are_taken_only_when_asked() {
        for side in [false, true] {
            for mode in MODES {
                for (data, forward) in SIDES {
                    let mut held = Held::default();
                    let down = x(mode, side, &mut held, WM_XBUTTONDOWN, data);
                    let up = x(mode, side, &mut held, WM_XBUTTONUP, data);
                    if side && matches!(mode, HookMode::Swallow | HookMode::Hub) {
                        assert_eq!(down, swallow(Some(Report::Side { forward })), "{mode:?}");
                        assert_eq!(up, swallow(None), "{mode:?}");
                    } else {
                        assert_eq!((down, up), (PASS, PASS), "{mode:?} {side}");
                    }
                    assert!(held.idle());
                }
            }
        }
    }

    #[test]
    fn a_swallowed_side_press_keeps_its_release() {
        for later in MODES {
            for (data, _) in SIDES {
                let mut held = Held::default();
                x(HookMode::Swallow, true, &mut held, WM_XBUTTONDOWN, data);
                assert!(!held.idle());
                let up = x(later, false, &mut held, WM_XBUTTONUP, data);
                assert_eq!(up, swallow(None), "{later:?}");
                assert_eq!(x(later, false, &mut held, WM_XBUTTONUP, data), PASS);
                assert!(held.idle());
            }
        }
    }

    #[test]
    fn side_buttons_over_the_panel_and_unknown_ones_pass() {
        let mut held = Held::default();
        for mode in MODES {
            let down = decide(mode, true, &mut held, WM_XBUTTONDOWN, 1 << 16, || true);
            assert_eq!(down, PASS);
            assert_eq!(x(mode, true, &mut held, WM_XBUTTONDOWN, 3 << 16), PASS);
        }
        assert!(held.idle());
    }

    #[test]
    fn a_lost_release_is_forgotten_at_the_next_press() {
        let mut held = Held::default();
        send(HookMode::Hub, &mut held, WM_LBUTTONDOWN);
        assert_eq!(send(HookMode::Off, &mut held, WM_LBUTTONDOWN), PASS);
        assert!(held.idle());
        assert_eq!(send(HookMode::Off, &mut held, WM_LBUTTONUP), PASS);
    }

    #[test]
    fn wheel_notches_are_signed_and_small_steps_gathered() {
        let mut held = Held::default();
        let notches = |n| hub(HubMouse::Wheel { notches: n });
        assert_eq!(turn(&mut held, 120), notches(1.0));
        assert_eq!(turn(&mut held, -240), notches(-2.0));
        assert_eq!(turn(&mut held, 12), swallow(None));
        assert_eq!(turn(&mut held, 12), swallow(None));
        assert_eq!(turn(&mut held, 12), notches(0.3));
        // Turning back starts anew.
        assert_eq!(turn(&mut held, 24), swallow(None));
        assert_eq!(turn(&mut held, -24), swallow(None));
        assert_eq!(turn(&mut held, -6), notches(-0.25));
    }
}

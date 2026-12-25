//! Why haven holds the keyboard and the mouse, and the order of hotkey events around taking
//! them.

use haven_api::{FilterMode, HotkeyEdge, MenuId, Stamp};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum MouseMode {
    #[default]
    Off,
    /// A left click chooses.
    Armed,
    /// Clicks outside of haven's panel are only noticed.
    Observe,
    /// Buttons and wheel are the player's.
    Hub,
}

/// Every reason for the grab. It exists as long as one of them holds and is destroyed with the
/// last one, which is the only way the compositor gives the keyboard back.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Claims {
    pub pointer: bool,
    pub keys: FilterMode,
    pub mouse: MouseMode,
    /// A hotkey was pressed and it is not known yet whether a menu follows.
    pub provisional: bool,
}

impl Default for Claims {
    fn default() -> Self {
        Self {
            pointer: false,
            keys: FilterMode::Off,
            mouse: MouseMode::Off,
            provisional: false,
        }
    }
}

impl Claims {
    /// A card (`FilterMode::Card`) appears by itself, so it never takes the keyboard.
    pub fn wants_grab(self) -> bool {
        let keys = !matches!(self.keys, FilterMode::Off | FilterMode::Card);
        self.pointer || keys || self.mouse != MouseMode::Off || self.provisional
    }
}

pub(crate) type Edge = (MenuId, HotkeyEdge, Stamp);

/// Holds a press back until the pointer position is known; its release never overtakes it.
#[derive(Debug, Default)]
pub(crate) struct Presses {
    pending: Option<(MenuId, Stamp, Option<Stamp>)>,
}

impl Presses {
    /// Holds this press; returns what an earlier one still owed.
    pub fn hold(&mut self, menu: MenuId, at: Stamp) -> Vec<Edge> {
        let owed = self.flush();
        self.pending = Some((menu, at, None));
        owed
    }

    /// The release to post now, or `None` when it waits behind its press.
    pub fn release(&mut self, menu: MenuId, at: Stamp) -> Option<Edge> {
        match &mut self.pending {
            Some((held, _, released)) if *held == menu => {
                *released = Some(at);
                None
            }
            _ => Some((menu, HotkeyEdge::Released, at)),
        }
    }

    /// Everything held, in order.
    pub fn flush(&mut self) -> Vec<Edge> {
        let Some((menu, at, released)) = self.pending.take() else {
            return Vec::new();
        };
        let mut out = vec![(menu.clone(), HotkeyEdge::Pressed, at)];
        if let Some(at) = released {
            out.push((menu, HotkeyEdge::Released, at));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_never_takes_the_grab() {
        let mut c = Claims::default();
        assert!(!c.wants_grab());
        c.keys = FilterMode::Card;
        assert!(!c.wants_grab());
    }

    #[test]
    fn the_grab_stays_until_the_last_reason_goes() {
        let mut c = Claims {
            provisional: true,
            ..Claims::default()
        };
        assert!(c.wants_grab());
        c.pointer = true;
        c.keys = FilterMode::Sticky { can_pop: false };
        c.mouse = MouseMode::Armed;
        c.provisional = false;
        c.keys = FilterMode::Off;
        c.mouse = MouseMode::Off;
        assert!(c.wants_grab());
        c.pointer = false;
        assert!(!c.wants_grab());
        for keys in [FilterMode::Search, FilterMode::EscOnly] {
            c.keys = keys;
            assert!(c.wants_grab());
        }
    }

    #[test]
    fn the_player_mouse_holds_the_grab() {
        let c = Claims {
            mouse: MouseMode::Hub,
            ..Claims::default()
        };
        assert!(c.wants_grab());
    }

    #[test]
    fn a_quick_release_follows_its_press() {
        let menu = MenuId::new("main");
        let mut p = Presses::default();
        assert_eq!(p.hold(menu.clone(), Stamp(1)), []);
        assert_eq!(p.release(menu.clone(), Stamp(2)), None);
        assert_eq!(
            p.flush(),
            [
                (menu.clone(), HotkeyEdge::Pressed, Stamp(1)),
                (menu.clone(), HotkeyEdge::Released, Stamp(2)),
            ]
        );
        assert_eq!(p.flush(), []);
        assert_eq!(
            p.release(menu.clone(), Stamp(3)),
            Some((menu, HotkeyEdge::Released, Stamp(3)))
        );
    }

    #[test]
    fn a_second_press_pushes_the_first_one_out() {
        let (a, b) = (MenuId::new("a"), MenuId::new("b"));
        let mut p = Presses::default();
        p.hold(a.clone(), Stamp(1));
        assert_eq!(p.hold(b, Stamp(2)), [(a, HotkeyEdge::Pressed, Stamp(1))]);
    }
}

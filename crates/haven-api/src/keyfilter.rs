//! The synchronous swallow/pass decision of the keyboard hook (design 3.4, table 4.1). Pure, so
//! it is unit-tested here and called from the hook callback.

use crate::input::{KeyName, Mods};

/// What the hook does with a key, set by the owner thread at every state change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FilterMode {
    /// Closed, Closing, Hold, blind mode, elevated foreground.
    Off,
    /// Sticky; `can_pop` when Backspace would pop a level (depth > 0).
    Sticky {
        can_pop: bool,
    },
    Search,
    /// A result card is shown and the menu is closed: Esc, Enter and the digits 1-3 answer it.
    Card,
    /// The wheel is open where typing is off: only Esc is caught (it closes the menu).
    EscOnly,
}

impl FilterMode {
    /// Encoding for the atomic flag shared with the hook thread.
    pub fn to_bits(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Sticky { can_pop: false } => 1,
            Self::Sticky { can_pop: true } => 2,
            Self::Search => 3,
            Self::Card => 4,
            Self::EscOnly => 5,
        }
    }

    /// Unknown bits decode to `Off` (the safe choice: nothing is swallowed).
    pub fn from_bits(bits: u8) -> Self {
        match bits {
            1 => Self::Sticky { can_pop: false },
            2 => Self::Sticky { can_pop: true },
            3 => Self::Search,
            4 => Self::Card,
            5 => Self::EscOnly,
            _ => Self::Off,
        }
    }
}

/// One key-down as the hook sees it, already classified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyProbe {
    pub name: KeyName,
    /// The digit of a top-row or numpad digit key (`0..=9`).
    pub digit: Option<u8>,
    pub mods: Mods,
    /// The key belongs to the menu hotkey chord (always passes).
    pub in_chord: bool,
    /// The key was already down when the hook was armed (passes entirely, repeat and up).
    pub down_at_arm: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Swallow,
}

/// The hook's decision function; a plain `fn` so it can be handed to the hook thread.
pub type KeyFilter = fn(FilterMode, &KeyProbe) -> Verdict;

/// The filter implementing table 4.1.
pub fn filter_key(mode: FilterMode, k: &KeyProbe) -> Verdict {
    if k.in_chord || k.down_at_arm || mode == FilterMode::Off {
        return Verdict::Pass;
    }
    if k.mods.is_combo() {
        return ctrl_combo(mode, k);
    }
    let swallow = match mode {
        FilterMode::Off => false,
        FilterMode::Sticky { can_pop } => match k.name {
            KeyName::Esc | KeyName::Printable => true,
            KeyName::Backspace => can_pop,
            _ => false,
        },
        FilterMode::Card => {
            matches!(k.name, KeyName::Esc | KeyName::Enter) || matches!(k.digit, Some(1..=3))
        }
        FilterMode::EscOnly => k.name == KeyName::Esc,
        FilterMode::Search => matches!(
            k.name,
            KeyName::Printable
                | KeyName::Backspace
                | KeyName::Delete
                | KeyName::Home
                | KeyName::End
                | KeyName::Left
                | KeyName::Right
                | KeyName::Up
                | KeyName::Down
                | KeyName::Tab
                | KeyName::Enter
                | KeyName::Esc
        ),
    };
    if swallow {
        Verdict::Swallow
    } else {
        Verdict::Pass
    }
}

/// Ctrl (with or without Shift) shortcuts of the field; Alt and Win combos always pass.
fn ctrl_combo(mode: FilterMode, k: &KeyProbe) -> Verdict {
    if !k.mods.ctrl || k.mods.alt || k.mods.win {
        return Verdict::Pass;
    }
    let swallow = match mode {
        FilterMode::Search => match k.name {
            KeyName::Letter(c) => matches!(c, 'a' | 'c' | 'v' | 'x' | 'z' | 'y' | 'p'),
            KeyName::Backspace
            | KeyName::Left
            | KeyName::Right
            | KeyName::Delete
            | KeyName::Home
            | KeyName::End
            | KeyName::Enter => true,
            _ => false,
        },
        // Without the field only the two keys that bring it up.
        FilterMode::Sticky { .. } => !k.mods.shift && matches!(k.name, KeyName::Letter('v' | 'z')),
        FilterMode::Off | FilterMode::Card | FilterMode::EscOnly => false,
    };
    if swallow {
        Verdict::Swallow
    } else {
        Verdict::Pass
    }
}

/// Remembers which virtual keys were swallowed on key-down so the matching key-up (and repeats)
/// are swallowed too, and only those.
#[derive(Debug, Default)]
pub struct SwallowTracker {
    swallowed: Vec<u32>,
}

impl SwallowTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Key-down or repeat. A repeat of a swallowed key stays swallowed whatever the mode is now.
    pub fn on_down(
        &mut self,
        vk: u32,
        mode: FilterMode,
        probe: &KeyProbe,
        filter: KeyFilter,
    ) -> Verdict {
        if self.swallowed.contains(&vk) {
            return Verdict::Swallow;
        }
        let v = filter(mode, probe);
        if v == Verdict::Swallow {
            self.swallowed.push(vk);
        }
        v
    }

    /// Key-up: swallowed only if the key-down was.
    pub fn on_up(&mut self, vk: u32) -> Verdict {
        if let Some(i) = self.swallowed.iter().position(|v| *v == vk) {
            self.swallowed.swap_remove(i);
            Verdict::Swallow
        } else {
            Verdict::Pass
        }
    }

    pub fn clear(&mut self) {
        self.swallowed.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(name: KeyName) -> KeyProbe {
        KeyProbe {
            name,
            digit: None,
            mods: Mods::default(),
            in_chord: false,
            down_at_arm: false,
        }
    }

    fn v(mode: FilterMode, name: KeyName) -> Verdict {
        filter_key(mode, &probe(name))
    }

    const STICKY: FilterMode = FilterMode::Sticky { can_pop: false };
    const STICKY_DEEP: FilterMode = FilterMode::Sticky { can_pop: true };

    #[test]
    fn off_swallows_nothing() {
        for n in [
            KeyName::Esc,
            KeyName::Printable,
            KeyName::Backspace,
            KeyName::Enter,
        ] {
            assert_eq!(v(FilterMode::Off, n), Verdict::Pass);
        }
    }

    #[test]
    fn sticky_table() {
        assert_eq!(v(STICKY, KeyName::Esc), Verdict::Swallow);
        assert_eq!(v(STICKY, KeyName::Printable), Verdict::Swallow);
        assert_eq!(v(STICKY, KeyName::Backspace), Verdict::Pass);
        assert_eq!(v(STICKY_DEEP, KeyName::Backspace), Verdict::Swallow);
        for n in [
            KeyName::Tab,
            KeyName::Up,
            KeyName::Down,
            KeyName::Left,
            KeyName::Enter,
            KeyName::F(5),
        ] {
            assert_eq!(v(STICKY, n), Verdict::Pass, "{n:?}");
        }
    }

    #[test]
    fn search_table() {
        for n in [
            KeyName::Printable,
            KeyName::Backspace,
            KeyName::Up,
            KeyName::Down,
            KeyName::Tab,
            KeyName::Enter,
            KeyName::Esc,
        ] {
            assert_eq!(v(FilterMode::Search, n), Verdict::Swallow, "{n:?}");
        }
        assert_eq!(v(FilterMode::Search, KeyName::F(1)), Verdict::Pass);
        assert_eq!(v(FilterMode::Search, KeyName::Other), Verdict::Pass);
    }

    #[test]
    fn ctrl_shortcuts_follow_the_table() {
        let ctrl = |name| KeyProbe {
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
            ..probe(name)
        };
        for c in ['a', 'c', 'v', 'x', 'z', 'y', 'p'] {
            assert_eq!(
                filter_key(FilterMode::Search, &ctrl(KeyName::Letter(c))),
                Verdict::Swallow
            );
        }
        assert_eq!(
            filter_key(FilterMode::Search, &ctrl(KeyName::Letter('w'))),
            Verdict::Pass
        );
        for n in [
            KeyName::Backspace,
            KeyName::Left,
            KeyName::Delete,
            KeyName::Enter,
        ] {
            assert_eq!(filter_key(FilterMode::Search, &ctrl(n)), Verdict::Swallow);
        }
        assert_eq!(
            filter_key(STICKY, &ctrl(KeyName::Letter('v'))),
            Verdict::Swallow
        );
        assert_eq!(
            filter_key(STICKY, &ctrl(KeyName::Letter('z'))),
            Verdict::Swallow
        );
        assert_eq!(
            filter_key(STICKY, &ctrl(KeyName::Letter('a'))),
            Verdict::Pass
        );
        assert_eq!(filter_key(STICKY, &ctrl(KeyName::Backspace)), Verdict::Pass);
        let alt = KeyProbe {
            mods: Mods {
                ctrl: true,
                alt: true,
                ..Mods::default()
            },
            ..probe(KeyName::Letter('v'))
        };
        assert_eq!(filter_key(FilterMode::Search, &alt), Verdict::Pass);
    }

    #[test]
    fn combos_chord_and_held_keys_pass() {
        for mode in [STICKY, FilterMode::Search] {
            for mods in [
                Mods {
                    ctrl: true,
                    ..Mods::default()
                },
                Mods {
                    alt: true,
                    ..Mods::default()
                },
                Mods {
                    win: true,
                    ..Mods::default()
                },
            ] {
                let k = KeyProbe {
                    mods,
                    ..probe(KeyName::Printable)
                };
                assert_eq!(filter_key(mode, &k), Verdict::Pass);
            }
            let shifted = KeyProbe {
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
                ..probe(KeyName::Printable)
            };
            assert_eq!(filter_key(mode, &shifted), Verdict::Swallow);
            let chord = KeyProbe {
                in_chord: true,
                ..probe(KeyName::Printable)
            };
            assert_eq!(filter_key(mode, &chord), Verdict::Pass);
            let held = KeyProbe {
                down_at_arm: true,
                ..probe(KeyName::Esc)
            };
            assert_eq!(filter_key(mode, &held), Verdict::Pass);
        }
    }

    #[test]
    fn card_mode_takes_only_its_keys() {
        let digit = |d| KeyProbe {
            digit: Some(d),
            ..probe(KeyName::Printable)
        };
        for d in 1..=3 {
            assert_eq!(filter_key(FilterMode::Card, &digit(d)), Verdict::Swallow);
        }
        assert_eq!(filter_key(FilterMode::Card, &digit(4)), Verdict::Pass);
        assert_eq!(v(FilterMode::Card, KeyName::Esc), Verdict::Swallow);
        assert_eq!(v(FilterMode::Card, KeyName::Enter), Verdict::Swallow);
        assert_eq!(v(FilterMode::Card, KeyName::Printable), Verdict::Pass);
        assert_eq!(v(FilterMode::Card, KeyName::Backspace), Verdict::Pass);
    }

    #[test]
    fn esc_only_catches_esc_and_nothing_else() {
        assert_eq!(v(FilterMode::EscOnly, KeyName::Esc), Verdict::Swallow);
        for n in [KeyName::Printable, KeyName::Enter, KeyName::Backspace, KeyName::Up] {
            assert_eq!(v(FilterMode::EscOnly, n), Verdict::Pass, "{n:?}");
        }
        let ctrl_v = KeyProbe {
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
            ..probe(KeyName::Letter('v'))
        };
        assert_eq!(filter_key(FilterMode::EscOnly, &ctrl_v), Verdict::Pass);
    }

    #[test]
    fn mode_bits_round_trip() {
        for m in [
            FilterMode::Off,
            STICKY,
            STICKY_DEEP,
            FilterMode::Search,
            FilterMode::Card,
            FilterMode::EscOnly,
        ] {
            assert_eq!(FilterMode::from_bits(m.to_bits()), m);
        }
        assert_eq!(FilterMode::from_bits(200), FilterMode::Off);
    }

    #[test]
    fn key_up_follows_key_down() {
        let mut t = SwallowTracker::new();
        let p = probe(KeyName::Printable);
        assert_eq!(t.on_down(65, STICKY, &p, filter_key), Verdict::Swallow);
        // repeat stays swallowed even after the mode went off
        assert_eq!(
            t.on_down(65, FilterMode::Off, &p, filter_key),
            Verdict::Swallow
        );
        assert_eq!(t.on_up(65), Verdict::Swallow);
        assert_eq!(t.on_up(65), Verdict::Pass);
        // a key passed on down also passes on up
        let tab = probe(KeyName::Tab);
        assert_eq!(t.on_down(9, STICKY, &tab, filter_key), Verdict::Pass);
        assert_eq!(t.on_up(9), Verdict::Pass);
    }
}

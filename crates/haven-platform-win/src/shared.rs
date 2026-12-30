//! State shared by the adapters: the clock and the chords of the registered menu hotkeys
//! (the keyboard hook lets them through, the injector waits for them to be released).

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use haven_api::{Clock, Mods};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use crate::clock::QpcClock;
use crate::keymap::{Chord, VK_LWIN, VK_RWIN, is_modifier_vk};

pub struct Shared {
    pub clock: Arc<QpcClock>,
    chords: Mutex<Vec<Chord>>,
    /// Chord of the menu that was opened by its hotkey (the only one the keyboard hook lets
    /// through as "chord", so the keys of other menus' chords can be typed).
    active: Mutex<Option<Chord>>,
    /// Screen rectangle of the clickable panel window, packed (see `pack_rect`); 0 = none.
    panel: AtomicU64,
    /// The clickable panel window itself; null = none.
    panel_window: AtomicPtr<core::ffi::c_void>,
    /// True while the foreground window is in exclusive fullscreen (`0xE8` mask tap skipped).
    exclusive_fullscreen: AtomicBool,
}

/// `x`, `y` as `i16` and `w`, `h` as `u16` in one word (a screen is far below 32k pixels a
/// side); an empty rectangle is 0.
fn pack_rect(x: i32, y: i32, w: i32, h: i32) -> u64 {
    if w <= 0 || h <= 0 {
        return 0;
    }
    let signed = |v: i32| u64::from(v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16 as u16);
    let size = |v: i32| u64::from(v.clamp(0, i32::from(u16::MAX)) as u16);
    signed(x) | signed(y) << 16 | size(w) << 32 | size(h) << 48
}

fn rect_has(packed: u64, px: i32, py: i32) -> bool {
    if packed == 0 {
        return false;
    }
    let x = i32::from(packed as u16 as i16);
    let y = i32::from((packed >> 16) as u16 as i16);
    let w = i32::from((packed >> 32) as u16);
    let h = i32::from((packed >> 48) as u16);
    px >= x && px < x + w && py >= y && py < y + h
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            clock: Arc::new(QpcClock::new()),
            chords: Mutex::new(Vec::new()),
            active: Mutex::new(None),
            panel: AtomicU64::new(0),
            panel_window: AtomicPtr::new(std::ptr::null_mut()),
            exclusive_fullscreen: AtomicBool::new(false),
        })
    }

    pub fn set_panel_window(&self, window: HWND) {
        self.panel_window.store(window, Ordering::Relaxed);
    }

    pub fn panel_window(&self) -> HWND {
        self.panel_window.load(Ordering::Relaxed)
    }

    pub fn set_exclusive_fullscreen(&self, v: bool) {
        self.exclusive_fullscreen.store(v, Ordering::Relaxed);
    }

    pub fn is_exclusive_fullscreen(&self) -> bool {
        self.exclusive_fullscreen.load(Ordering::Relaxed)
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock) as Arc<dyn Clock>
    }

    pub fn set_chords(&self, chords: Vec<Chord>) {
        *self.chords.lock().unwrap_or_else(PoisonError::into_inner) = chords;
    }

    pub fn chords(&self) -> Vec<Chord> {
        self.chords
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Sets the chord of the menu that is open now (`None` after its hook was disarmed).
    pub fn set_active_chord(&self, chord: Option<Chord>) {
        *self.active.lock().unwrap_or_else(PoisonError::into_inner) = chord;
    }

    /// Publishes where the panel window takes mouse clicks (`None` = nowhere). The mouse hook
    /// reads it without a lock.
    pub fn set_panel_rect(&self, rect: Option<(i32, i32, i32, i32)>) {
        let v = rect.map_or(0, |(x, y, w, h)| pack_rect(x, y, w, h));
        self.panel.store(v, Ordering::Relaxed);
    }

    /// The screen point is inside the clickable panel window.
    pub fn panel_has(&self, x: i32, y: i32) -> bool {
        rect_has(self.panel.load(Ordering::Relaxed), x, y)
    }

    /// `vk` belongs to the chord of the open menu (modifiers match either side; main key requires
    /// the chord's modifiers to match so bare/shifted letters stay typeable). Never blocks (the
    /// hook calls it): a busy lock counts as "not in the chord".
    pub fn in_chord(&self, vk: u32, mods: Mods) -> bool {
        self.active.try_lock().is_ok_and(|c| {
            c.as_ref().is_some_and(|ch| {
                if is_modifier_vk(vk) {
                    ch.contains_vk(vk)
                } else {
                    vk == ch.key
                        && mods.ctrl == ch.mods.ctrl
                        && mods.alt == ch.mods.alt
                        && mods.shift == ch.mods.shift
                        && mods.win == ch.mods.win
                }
            })
        })
    }

    /// Every key of every registered chord is physically up.
    pub fn chords_released(&self) -> bool {
        !self.chords().iter().any(|c| chord_down_any(*c))
    }
}

/// Physical state of one key (high bit of `GetAsyncKeyState`).
pub fn key_down(vk: u32) -> bool {
    // SAFETY: plain query.
    unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
}

/// All keys of the chord are down.
pub fn chord_held(c: Chord) -> bool {
    key_down(c.key)
        && (!c.mods.ctrl || key_down(crate::keymap::VK_CONTROL))
        && (!c.mods.alt || key_down(crate::keymap::VK_MENU))
        && (!c.mods.shift || key_down(crate::keymap::VK_SHIFT))
        && (!c.mods.win || key_down(VK_LWIN) || key_down(VK_RWIN))
}

/// Any key of the chord is down.
pub fn chord_down_any(c: Chord) -> bool {
    c.probe_vks().into_iter().any(key_down)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::{ChordMods, VK_LCONTROL};

    fn chord(key: u32) -> Chord {
        Chord {
            key,
            mods: ChordMods {
                ctrl: true,
                alt: false,
                shift: false,
                win: false,
            },
        }
    }

    #[test]
    fn only_the_open_menus_chord_counts() {
        let s = Shared::new();
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        s.set_chords(vec![chord(0x20), chord(0x7B)]);
        // nothing open: no key is a chord key
        assert!(!s.in_chord(0x20, ctrl));
        s.set_active_chord(Some(chord(0x7B)));
        assert!(s.in_chord(0x7B, ctrl));
        assert!(s.in_chord(VK_LCONTROL, Mods::default()));
        // Space belongs to another menu's chord: typeable
        assert!(!s.in_chord(0x20, ctrl));
        s.set_active_chord(None);
        assert!(!s.in_chord(0x7B, ctrl));
    }

    #[test]
    fn active_chord_with_modifiers_lets_bare_and_shifted_letter_be_typed() {
        let s = Shared::new();
        let none = Mods::default();
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        let win = Mods {
            win: true,
            ..Mods::default()
        };
        let ctrl_alt = Mods {
            ctrl: true,
            alt: true,
            ..Mods::default()
        };

        // Win+D: bare D and Shift+D are typeable; Win+D and LWin stay chord keys.
        s.set_active_chord(Some(Chord {
            key: 0x44,
            mods: ChordMods {
                win: true,
                ..ChordMods::default()
            },
        }));
        assert!(!s.in_chord(0x44, none));
        assert!(!s.in_chord(0x44, shift));
        assert!(s.in_chord(0x44, win));
        assert!(s.in_chord(VK_LWIN, none));

        // Ctrl+Alt+Space: bare Space is typeable; Ctrl+Alt+Space and LCtrl stay chord keys.
        s.set_active_chord(Some(Chord {
            key: 0x20,
            mods: ChordMods {
                ctrl: true,
                alt: true,
                ..ChordMods::default()
            },
        }));
        assert!(!s.in_chord(0x20, none));
        assert!(s.in_chord(0x20, ctrl_alt));
        assert!(s.in_chord(VK_LCONTROL, none));

        // Bare backquote (`) with no modifiers: bare ` stays a chord key.
        s.set_active_chord(Some(Chord {
            key: 0xC0,
            mods: ChordMods::default(),
        }));
        assert!(s.in_chord(0xC0, none));
        assert!(!s.in_chord(0xC0, shift));
    }

    #[test]
    fn exclusive_fullscreen_and_chords_store_all_variants() {
        let s = Shared::new();
        assert!(!s.is_exclusive_fullscreen());
        s.set_exclusive_fullscreen(true);
        assert!(s.is_exclusive_fullscreen());
        s.set_exclusive_fullscreen(false);
        assert!(!s.is_exclusive_fullscreen());

        let reg_chord = chord(0x20);
        let hook_chord = chord(0x44);
        s.set_chords(vec![reg_chord, hook_chord]);
        assert_eq!(s.chords(), vec![reg_chord, hook_chord]);
        // F24 (0x87) should not be physically held in normal test runs.
        s.set_chords(vec![Chord {
            key: 0x87,
            mods: ChordMods::default(),
        }]);
        assert!(s.chords_released());
    }
}

#[cfg(test)]
mod panel_rect_tests {
    use super::*;

    #[test]
    fn packed_rect_contains_its_points_and_not_the_edges() {
        let p = pack_rect(-1920, 40, 600, 200);
        assert!(rect_has(p, -1920, 40));
        assert!(rect_has(p, -1321, 239));
        assert!(!rect_has(p, -1320, 100));
        assert!(!rect_has(p, -1500, 240));
        assert!(!rect_has(p, -1921, 100));
    }

    #[test]
    fn an_empty_rect_contains_nothing() {
        assert!(!rect_has(pack_rect(0, 0, 0, 10), 0, 0));
        assert!(!rect_has(0, 0, 0));
    }
}

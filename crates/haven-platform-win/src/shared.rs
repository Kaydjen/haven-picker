//! State shared by the adapters: the clock and the chords of the registered menu hotkeys
//! (the keyboard hook lets them through, the injector waits for them to be released).

use std::sync::{Arc, Mutex, PoisonError};

use haven_api::Clock;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use crate::clock::QpcClock;
use crate::keymap::{Chord, VK_LWIN, VK_RWIN};

pub struct Shared {
    pub clock: Arc<QpcClock>,
    chords: Mutex<Vec<Chord>>,
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            clock: Arc::new(QpcClock::new()),
            chords: Mutex::new(Vec::new()),
        })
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

    /// `vk` belongs to any registered menu chord. Never blocks (the hook calls it): a busy lock
    /// counts as "not in a chord"... except it is only taken for a few instructions elsewhere.
    pub fn in_chord(&self, vk: u32) -> bool {
        self.chords
            .try_lock()
            .is_ok_and(|c| c.iter().any(|ch| ch.contains_vk(vk)))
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

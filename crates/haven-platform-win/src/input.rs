//! `Injector`: keys and text through `SendInput`, one event per call, every event tagged so our
//! own keyboard hook skips it.

use std::thread::sleep;
use std::time::{Duration, Instant};

use haven_api::{Hotkey, Inject, Injector, PlatformError, PlatformResult};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
};

use crate::keymap::{
    VK_CONTROL, VK_LWIN, VK_MENU, VK_SHIFT, hotkey_chord, is_extended_vk,
};
use crate::shared::Shared;
use crate::util::INJECT_MARKER;
use std::sync::Arc;

/// How long `inject` waits for the menu chord to be released.
const CHORD_WAIT: Duration = Duration::from_millis(1000);
/// Pause between the down and the up of the main key (some apps poll the key state).
const KEY_HOLD: Duration = Duration::from_millis(2);

fn send_one(ki: KEYBDINPUT) -> PlatformResult<()> {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    };
    // SAFETY: one fully initialised `INPUT` and its real size.
    let sent = unsafe { SendInput(1, &raw const input, size_of::<INPUT>() as i32) };
    if sent == 1 {
        Ok(())
    } else {
        Err(PlatformError::new(
            "input_blocked",
            "SendInput was refused (the target is probably elevated)",
        ))
    }
}

/// One key event: `wVk` plus `wScan` without the SCANCODE flag (works on the Russian layout).
pub fn send_key(vk: u32, up: bool) -> PlatformResult<()> {
    let mut flags = 0;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if is_extended_vk(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    // SAFETY: plain table lookup.
    let scan = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_VSC) } as u16;
    send_one(KEYBDINPUT {
        wVk: vk as u16,
        wScan: scan,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: INJECT_MARKER,
    })
}

fn send_unit(unit: u16, up: bool) -> PlatformResult<()> {
    send_one(KEYBDINPUT {
        wVk: 0,
        wScan: unit,
        dwFlags: KEYEVENTF_UNICODE | if up { KEYEVENTF_KEYUP } else { 0 },
        time: 0,
        dwExtraInfo: INJECT_MARKER,
    })
}

/// Sends the chord: modifiers down, key down and up, modifiers up. Releases what it pressed
/// when an event fails. Alt is only ever used as a modifier of another key.
pub fn send_hotkey(h: &Hotkey) -> PlatformResult<()> {
    let chord = hotkey_chord(h)
        .ok_or_else(|| PlatformError::new("invalid", format!("unknown key `{}`", h.key)))?;
    let mut mods = Vec::new();
    if chord.mods.ctrl {
        mods.push(VK_CONTROL);
    }
    if chord.mods.alt {
        mods.push(VK_MENU);
    }
    if chord.mods.shift {
        mods.push(VK_SHIFT);
    }
    if chord.mods.win {
        mods.push(VK_LWIN);
    }
    let mut pressed: Vec<u32> = Vec::new();
    let result = (|| {
        for m in &mods {
            send_key(*m, false)?;
            pressed.push(*m);
        }
        send_key(chord.key, false)?;
        pressed.push(chord.key);
        sleep(KEY_HOLD);
        Ok(())
    })();
    for vk in pressed.iter().rev() {
        let _ = send_key(*vk, true);
    }
    result
}

/// Types text with `KEYEVENTF_UNICODE`, one UTF-16 unit at a time.
pub fn send_text(text: &str) -> PlatformResult<()> {
    for unit in text.encode_utf16() {
        send_unit(unit, false)?;
        send_unit(unit, true)?;
    }
    Ok(())
}

pub struct WinInjector {
    shared: Arc<Shared>,
}

impl WinInjector {
    pub fn new(shared: &Arc<Shared>) -> Self {
        Self {
            shared: Arc::clone(shared),
        }
    }

    pub(crate) fn wait_chord_released(&self, limit: Duration) -> bool {
        let start = Instant::now();
        while !self.shared.chords_released() {
            if start.elapsed() > limit {
                return false;
            }
            sleep(Duration::from_millis(2));
        }
        true
    }
}

impl Injector for WinInjector {
    fn chord_released(&self) -> bool {
        self.shared.chords_released()
    }

    fn inject(&self, what: &Inject) -> PlatformResult<()> {
        if !self.wait_chord_released(CHORD_WAIT) {
            return Err(PlatformError::new(
                "timeout",
                "the menu hotkey is still held, nothing was sent",
            ));
        }
        match what {
            Inject::Keys(s) => {
                let h: Hotkey = s
                    .parse()
                    .map_err(|e: haven_api::HotkeyParseError| PlatformError::new("invalid", e.0))?;
                send_hotkey(&h)
            }
            Inject::Text(t) => send_text(t),
        }
    }
}

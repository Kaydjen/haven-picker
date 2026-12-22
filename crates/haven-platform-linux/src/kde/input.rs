//! `Injector` over `KWin`'s fake input. Text is typed key by key; windows of X11 programs do not
//! get such keys right, so for them it goes through the clipboard, which is put back after.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use haven_api::{Hotkey, HotkeyParseError, Inject, Injector, PlatformError, PlatformResult};
use zbus::zvariant::OwnedValue;

use super::codes;
use super::desk::{Desk, Keyboard};
use super::terminal::is_terminal;
use super::windows::Window;
use crate::clipboard::{Content, DataControl, hidden, text_content};

/// Before the paste keys: clipboard managers have read by then.
const QUIET: Duration = Duration::from_millis(50);
const QUIET_PATIENCE: Duration = Duration::from_millis(300);
/// How long the window has to ask for the text.
const PASTE_PATIENCE: Duration = Duration::from_secs(2);
const BUS_PATIENCE: Duration = Duration::from_millis(500);

pub struct KdeInjector {
    desk: Arc<Desk>,
}

impl KdeInjector {
    pub(crate) fn new(desk: Arc<Desk>) -> Self {
        Self { desk }
    }

    /// Whether the window belongs to an X11 program; `None` when `KWin` does not say.
    fn is_x11(&self, window: &Window) -> Option<bool> {
        let mut slot = self.desk.bus.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            *slot = zbus::blocking::connection::Builder::session()
                .and_then(|b| b.method_timeout(BUS_PATIENCE).build())
                .ok();
        }
        let reply = slot
            .as_ref()?
            .call_method(
                Some("org.kde.KWin"),
                "/KWin",
                Some("org.kde.KWin"),
                "getWindowInfo",
                &window.uuid,
            )
            .ok()?;
        let info: HashMap<String, OwnedValue> = reply.body().deserialize().ok()?;
        let machine: &str = info.get("clientMachine")?.downcast_ref().ok()?;
        Some(!machine.is_empty())
    }

    fn keys(&self, chord: &str) -> PlatformResult<()> {
        let hotkey: Hotkey = chord
            .parse()
            .map_err(|e: HotkeyParseError| PlatformError::new("invalid", e.0))?;
        let codes = codes::chord(&hotkey).ok_or_else(|| {
            PlatformError::new("invalid", format!("unknown key `{}`", hotkey.key))
        })?;
        let lease = borrow(&self.desk)?;
        if lease.chords.contains(&hotkey) {
            return Err(PlatformError::new(
                "invalid",
                format!("{hotkey} opens a haven menu, so it is not sent"),
            ));
        }
        self.desk.keyboard(|k| k.chord(&codes))
    }

    fn text(&self, text: &str) -> PlatformResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        let _lease = borrow(&self.desk)?;
        let window = self.desk.front();
        if let Some(keysyms) = codes::keysyms(text)
            && window.as_ref().and_then(|w| self.is_x11(w)) == Some(false)
            && self.desk.keyboard(Keyboard::types_text)?
        {
            return self.desk.keyboard(|k| k.type_keysyms(&keysyms));
        }
        let terminal = window.is_some_and(|w| is_terminal(&w.app_id));
        self.paste(text, terminal)
    }

    fn paste(&self, text: &str, terminal: bool) -> PlatformResult<()> {
        let clipboard = self
            .desk
            .clipboard
            .as_deref()
            .ok_or_else(|| PlatformError::unsupported("pasting text"))?;
        let chord: Hotkey = if terminal { "Ctrl+Shift+V" } else { "Ctrl+V" }
            .parse()
            .map_err(|e: HotkeyParseError| PlatformError::new("invalid", e.0))?;
        let codes = codes::chord(&chord).unwrap_or_default();
        // Fails before the clipboard is touched.
        self.desk.keyboard(|_| Ok(()))?;
        let before = clipboard.snapshot()?;
        self.desk
            .keyboard(|k| paste_keys(k, clipboard, text, &codes, before))
    }
}

/// Puts the text on the clipboard, has the window paste it and puts back what was there.
fn paste_keys(
    keyboard: &mut Keyboard,
    clipboard: &DataControl,
    text: &str,
    codes: &[u32],
    before: Content,
) -> PlatformResult<()> {
    let source = clipboard.set(hidden(text_content(text)))?;
    let sent = clipboard.sync().and_then(|()| {
        clipboard.wait_quiet(&source, QUIET, QUIET_PATIENCE);
        // With something else there, pasting would put that into the window.
        clipboard.sync()?;
        let served = clipboard.served(&source);
        if served.replaced {
            return Err(PlatformError::new(
                "busy",
                "another program wrote the clipboard, nothing was pasted",
            ));
        }
        keyboard.chord(codes)?;
        if clipboard.wait_read(&source, served.text_reads, PASTE_PATIENCE) {
            clipboard.wait_quiet(&source, QUIET, QUIET_PATIENCE);
            Ok(())
        } else {
            Err(PlatformError::new(
                "timeout",
                "the window did not take the pasted text",
            ))
        }
    });
    // What another program has copied meanwhile stays.
    clipboard.sync()?;
    if !clipboard.served(&source).replaced {
        clipboard.set(hidden(before))?;
        clipboard.sync()?;
    }
    sent
}

fn borrow(desk: &Desk) -> PlatformResult<crate::wayland::Lease<'_>> {
    desk.wayland
        .borrow_keyboard()
        .ok_or_else(|| PlatformError::new("busy", "haven still has the keyboard, nothing was sent"))
}

impl Injector for KdeInjector {
    fn chord_released(&self) -> bool {
        self.desk.modifiers_released()
    }

    fn inject(&self, what: &Inject) -> PlatformResult<()> {
        let _turn = self.desk.turn();
        match what {
            Inject::Keys(chord) => self.keys(chord),
            Inject::Text(text) => self.text(text),
        }
    }
}

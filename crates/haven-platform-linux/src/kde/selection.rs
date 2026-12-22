//! `SelectionReader`. The primary selection is not cleared when the text is deselected, so it
//! only counts where nothing better is possible: in a terminal, where Ctrl+C would interrupt,
//! and while haven itself has the keyboard. Elsewhere the window is asked to copy, as on
//! Windows, and the clipboard is put back.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use haven_api::{PlatformError, PlatformResult, SelectionReader};

use super::codes::LEFT_CTRL;
use super::desk::Desk;
use super::terminal::is_terminal;
use super::windows::Window;
use crate::clipboard::{DataControl, hidden};

const KEY_C: u32 = 46;
/// How long the window has to copy.
const COPY_PATIENCE: Duration = Duration::from_millis(400);
/// Some programs write the clipboard in steps.
const SETTLE: Duration = Duration::from_millis(6);

pub struct LinuxSelection {
    desk: Arc<Desk>,
}

impl LinuxSelection {
    pub(crate) fn new(desk: Arc<Desk>) -> Self {
        Self { desk }
    }
}

/// The primary selection, if it was made in this window.
fn primary(clipboard: &DataControl, window: &Window) -> PlatformResult<String> {
    clipboard.sync()?;
    if clipboard.primary_window() != Some(window.id) {
        return Ok(String::new());
    }
    Ok(clipboard.read_text(true)?.unwrap_or_default())
}

impl SelectionReader for LinuxSelection {
    fn read(&self) -> PlatformResult<String> {
        let clipboard = self
            .desk
            .clipboard
            .as_deref()
            .ok_or_else(|| PlatformError::unsupported("selection"))?;
        let _turn = self.desk.turn();
        let Some(window) = self.desk.front() else {
            return Ok(String::new());
        };
        if is_terminal(&window.app_id) {
            return primary(clipboard, &window);
        }
        let Some(_lease) = self.desk.wayland.borrow_keyboard() else {
            return primary(clipboard, &window);
        };
        self.desk.wait_modifiers()?;
        let before = clipboard.snapshot()?;
        let serial = clipboard.serial();
        self.desk.keyboard(|k| k.chord(&[LEFT_CTRL, KEY_C]))?;
        if !clipboard.wait_copy(serial, COPY_PATIENCE) {
            return Ok(String::new());
        }
        thread::sleep(SETTLE);
        clipboard.sync()?;
        let copied = clipboard.serial();
        let text = clipboard.read_text(false);
        clipboard.sync()?;
        // What another program has copied meanwhile stays.
        if clipboard.serial() == copied {
            clipboard.set(hidden(before))?;
            clipboard.sync()?;
        }
        Ok(text?.unwrap_or_default())
    }
}

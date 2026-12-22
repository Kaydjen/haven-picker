//! `Clipboard` and `SelectionReader`: not there yet.

use haven_api::{Clipboard, PlatformError, PlatformResult, SelectionReader};

pub struct LinuxClipboard;

impl Clipboard for LinuxClipboard {
    fn get(&self) -> PlatformResult<Option<String>> {
        Err(PlatformError::unsupported("clipboard"))
    }

    fn set(&self, _: &str) -> PlatformResult<()> {
        Err(PlatformError::unsupported("clipboard"))
    }
}

pub struct LinuxSelection;

impl SelectionReader for LinuxSelection {
    fn read(&self) -> PlatformResult<String> {
        Err(PlatformError::unsupported("selection"))
    }
}

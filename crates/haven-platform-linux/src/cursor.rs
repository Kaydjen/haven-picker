//! `CursorVisibility`: the cursor is left alone for now.

use haven_api::CursorVisibility;

pub struct LinuxCursor;

impl CursorVisibility for LinuxCursor {
    fn hide(&self) {}

    fn show(&self) {}
}

//! `CursorVisibility`: haven's grab shows no cursor image. The compositor gives the cursor back
//! with the grab, also when haven dies.

use std::sync::Arc;

use haven_api::CursorVisibility;

use crate::wayland::{Command, WaylandThread};

pub struct LinuxCursor {
    wayland: Arc<WaylandThread>,
}

impl LinuxCursor {
    pub(crate) fn new(wayland: Arc<WaylandThread>) -> Self {
        Self { wayland }
    }
}

impl CursorVisibility for LinuxCursor {
    fn hide(&self) {
        self.wayland.send(Command::CursorHidden(true));
    }

    fn show(&self) {
        self.wayland.send(Command::CursorHidden(false));
    }
}

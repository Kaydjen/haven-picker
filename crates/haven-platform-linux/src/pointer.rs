//! `PointerFeed` from the pointer events of haven's grab, in physical pixels.

use std::sync::Arc;

use haven_api::{PlatformResult, Point, PointerFeed, PointerMode, Sink};

use crate::wayland::{Command, WaylandThread};

pub struct LinuxPointer {
    wayland: Arc<WaylandThread>,
}

impl LinuxPointer {
    pub(crate) fn new(wayland: Arc<WaylandThread>) -> Self {
        Self { wayland }
    }
}

impl PointerFeed for LinuxPointer {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.wayland.attach(sink);
    }

    /// There is no raw input here: every mode follows the desktop's cursor.
    fn start(&self, _: PointerMode) -> PlatformResult<()> {
        self.wayland.send(Command::Pointer(true));
        Ok(())
    }

    fn stop(&self) {
        self.wayland.send(Command::Pointer(false));
    }

    fn cursor_position(&self) -> Option<Point> {
        self.wayland.cursor_position()
    }
}

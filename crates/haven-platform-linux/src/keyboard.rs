//! `KeyCapture` on the keyboard of haven's grab (see `keys` for what a press becomes).

use std::sync::Arc;

use haven_api::{FilterMode, KeyCapture, KeyFilter, PlatformResult, Sink};

use crate::wayland::{Command, WaylandThread};

pub struct LinuxKeyCapture {
    wayland: Arc<WaylandThread>,
}

impl LinuxKeyCapture {
    pub(crate) fn new(wayland: Arc<WaylandThread>) -> Self {
        Self { wayland }
    }
}

impl KeyCapture for LinuxKeyCapture {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.wayland.attach(sink);
    }

    fn arm(&self, filter: KeyFilter, mode: FilterMode) -> PlatformResult<()> {
        self.wayland.send(Command::Arm(filter, mode));
        Ok(())
    }

    fn set_mode(&self, mode: FilterMode) {
        self.wayland.send(Command::SetMode(mode));
    }

    fn disarm(&self) {
        self.wayland.send(Command::Disarm);
    }
}

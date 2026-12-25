//! `MouseHook` on the mouse of haven's grab.

use std::sync::Arc;

use haven_api::{MouseHook, PlatformResult, Sink};

use crate::claims::MouseMode;
use crate::wayland::{Command, WaylandThread};

pub struct LinuxMouseHook {
    wayland: Arc<WaylandThread>,
}

impl LinuxMouseHook {
    pub(crate) fn new(wayland: Arc<WaylandThread>) -> Self {
        Self { wayland }
    }
}

impl MouseHook for LinuxMouseHook {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.wayland.attach(sink);
    }

    fn arm(&self) -> PlatformResult<()> {
        self.wayland.send(Command::Mouse(MouseMode::Armed));
        Ok(())
    }

    fn observe_outside(&self) -> PlatformResult<()> {
        self.wayland.send(Command::Mouse(MouseMode::Observe));
        Ok(())
    }

    fn arm_hub(&self, _armed: bool) -> PlatformResult<()> {
        self.wayland.send(Command::Mouse(MouseMode::Hub));
        Ok(())
    }

    fn disarm(&self) {
        self.wayland.send(Command::Mouse(MouseMode::Off));
    }
}

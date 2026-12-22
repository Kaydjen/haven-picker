//! The pause between two frames of an animation.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::wayland::WaylandThread;

pub struct LinuxVsync {
    wayland: Arc<WaylandThread>,
}

impl LinuxVsync {
    pub(crate) fn new(wayland: Arc<WaylandThread>) -> Self {
        Self { wayland }
    }

    /// Sleeps one refresh period of the primary monitor.
    pub fn wait(&self) {
        let hz = self
            .wayland
            .layout()
            .monitors()
            .first()
            .map_or(0, |m| m.refresh_hz);
        let hz = if hz == 0 { 60 } else { hz };
        thread::sleep(Duration::from_secs(1) / hz);
    }
}

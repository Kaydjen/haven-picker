//! `Displays`: the monitors the Wayland thread last announced.

use std::sync::Arc;

use haven_api::{Displays, MonitorInfo, Point};

use crate::wayland::WaylandThread;

pub struct LinuxDisplays {
    wayland: Arc<WaylandThread>,
}

impl LinuxDisplays {
    pub(crate) fn new(wayland: Arc<WaylandThread>) -> Self {
        Self { wayland }
    }
}

impl Displays for LinuxDisplays {
    fn monitors(&self) -> Vec<MonitorInfo> {
        self.wayland.layout().monitors()
    }

    fn at_point(&self, p: Point) -> Option<MonitorInfo> {
        self.wayland.layout().at_point(p)
    }
}

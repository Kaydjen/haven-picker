//! `Tray`: no icon yet.

use std::sync::Arc;

use haven_api::{Sink, ToastKind, Tray, TrayStatus};

pub struct LinuxTray;

impl Tray for LinuxTray {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn set_status(&self, _: &TrayStatus) {}

    fn balloon(&self, _: ToastKind, _: &str) {}
}

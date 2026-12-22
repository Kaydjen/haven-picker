//! `MouseHook`: not there yet.

use std::sync::Arc;

use haven_api::{MouseHook, PlatformError, PlatformResult, Sink};

pub struct LinuxMouseHook;

impl MouseHook for LinuxMouseHook {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn arm(&self) -> PlatformResult<()> {
        Err(PlatformError::unsupported("mouse hook"))
    }

    fn observe_outside(&self) -> PlatformResult<()> {
        Err(PlatformError::unsupported("mouse hook"))
    }

    fn disarm(&self) {}
}

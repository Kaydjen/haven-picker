//! `KeyCapture`: not there yet.

use std::sync::Arc;

use haven_api::{FilterMode, KeyCapture, KeyFilter, PlatformError, PlatformResult, Sink};

pub struct LinuxKeyCapture;

impl KeyCapture for LinuxKeyCapture {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn arm(&self, _: KeyFilter, _: FilterMode) -> PlatformResult<()> {
        Err(PlatformError::unsupported("key capture"))
    }

    fn set_mode(&self, _: FilterMode) {}

    fn disarm(&self) {}
}

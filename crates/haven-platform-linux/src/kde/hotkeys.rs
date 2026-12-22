//! `HotkeyHost` over `KGlobalAccel`: not there yet.

use std::sync::Arc;

use haven_api::{BindingFailure, HotkeyBinding, HotkeyHost, PlatformError, PlatformResult, Sink};

pub struct KdeHotkeys;

impl HotkeyHost for KdeHotkeys {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn set(&self, _: &[HotkeyBinding]) -> PlatformResult<Vec<BindingFailure>> {
        Err(PlatformError::unsupported("hotkeys"))
    }
}

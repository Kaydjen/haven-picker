//! `Injector` over `KWin`'s fake input: not there yet.

use haven_api::{Inject, Injector, PlatformError, PlatformResult};

pub struct KdeInjector;

impl Injector for KdeInjector {
    fn chord_released(&self) -> bool {
        true
    }

    fn inject(&self, _: &Inject) -> PlatformResult<()> {
        Err(PlatformError::unsupported("inject"))
    }
}

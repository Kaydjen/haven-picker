//! `EnvWatch`: screen lock, front window and monitor changes are not watched yet.

use std::sync::Arc;

use haven_api::{EnvWatch, PlatformError, PlatformResult, Sink};

pub struct LinuxEnvWatch;

impl EnvWatch for LinuxEnvWatch {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn start(&self) -> PlatformResult<()> {
        Err(PlatformError::unsupported("environment watch"))
    }

    fn stop(&self) {}
}

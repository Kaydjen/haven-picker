//! `Launcher`: not there yet.

use haven_api::{Launcher, PlatformError, PlatformResult, RunAction};

pub struct LinuxLauncher;

impl Launcher for LinuxLauncher {
    fn run(&self, _: &RunAction) -> PlatformResult<()> {
        Err(PlatformError::unsupported("run"))
    }

    fn open(&self, _: &str) -> PlatformResult<()> {
        Err(PlatformError::unsupported("open"))
    }
}

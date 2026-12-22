//! `PointerFeed`: not there yet.

use std::sync::Arc;

use haven_api::{PlatformError, PlatformResult, Point, PointerFeed, PointerMode, Sink};

pub struct LinuxPointer;

impl PointerFeed for LinuxPointer {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn start(&self, _: PointerMode) -> PlatformResult<()> {
        Err(PlatformError::unsupported("pointer"))
    }

    fn stop(&self) {}

    fn cursor_position(&self) -> Option<Point> {
        None
    }
}

//! `Overlay`: the layer surfaces of the wheel and the panel. Nothing is drawn yet.

use std::sync::Arc;

use haven_api::{
    Overlay, PixelBuffer, Placement, PlatformError, PlatformResult, Point, Rect, RequestId, Sink,
    Surface,
};

use crate::wayland::WaylandThread;

pub struct LinuxOverlay {
    wayland: Arc<WaylandThread>,
}

impl LinuxOverlay {
    pub(crate) fn new(wayland: Arc<WaylandThread>) -> Self {
        Self { wayland }
    }
}

impl Overlay for LinuxOverlay {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.wayland.attach(sink);
    }

    fn show(&self, _: &Placement) -> PlatformResult<()> {
        Err(PlatformError::unsupported("overlay"))
    }

    fn hide(&self) {}

    fn with_buffer(&self, _: Surface, _: &mut dyn FnMut(PixelBuffer<'_>)) -> PlatformResult<()> {
        Err(PlatformError::unsupported("overlay"))
    }

    fn commit(&self, _: Surface, _: Option<Rect>, _: u8) -> PlatformResult<()> {
        Err(PlatformError::unsupported("overlay"))
    }

    fn resize(&self, _: Surface, _: u32, _: u32) -> PlatformResult<()> {
        Err(PlatformError::unsupported("overlay"))
    }

    fn show_panel(&self, _: Rect, _: Point) -> PlatformResult<()> {
        Err(PlatformError::unsupported("overlay"))
    }

    fn hide_panel(&self) {}

    fn set_card_regions(&self, _: RequestId, _: &[(String, Rect)]) {}
}

//! `PinnedWindows`: not there yet.

use std::sync::Arc;

use haven_api::{
    FieldId, PinnedRegions, PinnedWindows, PixelBuffer, PlatformError, PlatformResult, Point, Rect,
    Sink,
};

pub struct LinuxPinned;

impl PinnedWindows for LinuxPinned {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn create(&self, _: FieldId, _: Point, _: u32, _: u32) -> PlatformResult<()> {
        Err(PlatformError::unsupported("pinned windows"))
    }

    fn destroy(&self, _: FieldId) {}

    fn move_to(&self, _: FieldId, _: Point) {}

    fn resize(&self, _: FieldId, _: u32, _: u32) -> PlatformResult<()> {
        Err(PlatformError::unsupported("pinned windows"))
    }

    fn with_buffer(&self, _: FieldId, _: &mut dyn FnMut(PixelBuffer<'_>)) -> PlatformResult<()> {
        Err(PlatformError::unsupported("pinned windows"))
    }

    fn commit(&self, _: FieldId, _: Option<Rect>) -> PlatformResult<()> {
        Err(PlatformError::unsupported("pinned windows"))
    }

    fn focus(&self, _: FieldId) {}

    fn return_focus(&self) {}

    fn set_regions(&self, _: FieldId, _: PinnedRegions) {}

    fn hide_all(&self) {}

    fn show_all(&self) {}

    fn rect_of(&self, _: FieldId) -> Option<Rect> {
        None
    }
}

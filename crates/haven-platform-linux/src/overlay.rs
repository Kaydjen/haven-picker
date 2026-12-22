//! `Overlay`: where the wheel and the panel are is decided here, on the caller's thread; the
//! Wayland thread only puts it on the screen. Drawing goes into canvases of haven's own, so it
//! never waits for the compositor.

use std::sync::{Arc, MutexGuard, PoisonError};

use haven_api::{
    Overlay, PixelBuffer, Placement, PlatformError, PlatformResult, Point, Rect, RequestId, Sink,
    Surface,
};

use crate::panel::HitRegion;
use crate::scene::{LEVELS, PANEL, Scene};
use crate::wayland::{Command, WaylandThread};

pub struct LinuxOverlay {
    wayland: Arc<WaylandThread>,
}

fn slot_of(surface: Surface) -> PlatformResult<usize> {
    match surface {
        Surface::Panel => Ok(PANEL),
        Surface::Wheel(level) if usize::from(level) < LEVELS => Ok(usize::from(level)),
        Surface::Wheel(_) => Err(PlatformError::new("invalid", "wheel level too deep")),
    }
}

impl LinuxOverlay {
    pub(crate) fn new(wayland: Arc<WaylandThread>) -> Self {
        Self { wayland }
    }

    fn scene(&self) -> MutexGuard<'_, Scene> {
        self.wayland.shared.scene()
    }

    fn send(&self, scene: &Scene, commit: Option<(usize, Option<Rect>, u8)>) {
        self.wayland.send(Command::Scene {
            scene: scene.clone(),
            commit,
        });
    }

    fn resize_canvas(&self, slot: usize, (width, height): (i32, i32)) {
        self.wayland.shared.canvases[slot]
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .resize(width, height);
    }

    /// Gives every slot that has a size its canvas.
    fn fit_canvases(&self, scene: &Scene) {
        for (slot, s) in scene.slots.iter().enumerate() {
            if s.w > 0 {
                self.resize_canvas(slot, (s.w, s.h));
            }
        }
    }
}

impl Overlay for LinuxOverlay {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.wayland.attach(sink);
    }

    fn show(&self, placement: &Placement) -> PlatformResult<()> {
        let level = slot_of(Surface::Wheel(placement.level))?;
        let mut scene = self.scene();
        scene.show(level, placement);
        self.fit_canvases(&scene);
        self.send(&scene, None);
        Ok(())
    }

    fn hide(&self) {
        self.wayland.send(Command::Regions(Vec::new()));
        let mut scene = self.scene();
        scene.hide();
        self.send(&scene, None);
    }

    fn with_buffer(
        &self,
        surface: Surface,
        draw: &mut dyn FnMut(PixelBuffer<'_>),
    ) -> PlatformResult<()> {
        let mut canvas = self.wayland.shared.canvases[slot_of(surface)?]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if canvas.width == 0 {
            return Err(PlatformError::new(
                "no_buffer",
                "the surface has no buffer yet (show the wheel first)",
            ));
        }
        let (width, height) = (canvas.width as u32, canvas.height as u32);
        draw(PixelBuffer {
            width,
            height,
            stride: width as usize * 4,
            data: &mut canvas.data,
        });
        Ok(())
    }

    fn commit(&self, surface: Surface, dirty: Option<Rect>, alpha: u8) -> PlatformResult<()> {
        let slot = slot_of(surface)?;
        let mut scene = self.scene();
        scene
            .commit(slot)
            .map_err(|kind| PlatformError::new(kind, "the surface cannot be shown"))?;
        self.send(&scene, Some((slot, dirty, alpha)));
        Ok(())
    }

    fn resize(&self, surface: Surface, width: u32, height: u32) -> PlatformResult<()> {
        let slot = slot_of(surface)?;
        let mut scene = self.scene();
        let size = scene.resize(
            slot,
            i32::try_from(width).unwrap_or(i32::MAX),
            i32::try_from(height).unwrap_or(i32::MAX),
        );
        self.resize_canvas(slot, size);
        self.send(&scene, None);
        Ok(())
    }

    fn show_panel(&self, work_area: Rect, anchor: Point) -> PlatformResult<()> {
        let monitor = self.wayland.layout().to_local(anchor).map(|(id, ..)| id);
        let mut scene = self.scene();
        scene.show_panel(monitor, work_area, anchor);
        self.send(&scene, None);
        Ok(())
    }

    fn hide_panel(&self) {
        let mut scene = self.scene();
        scene.hide_panel();
        self.send(&scene, None);
    }

    fn set_card_regions(&self, card: RequestId, buttons: &[(String, Rect)]) {
        let regions = buttons
            .iter()
            .map(|(button, rect)| HitRegion {
                rect: *rect,
                card,
                button: button.clone(),
            })
            .collect();
        self.wayland.send(Command::Regions(regions));
    }
}

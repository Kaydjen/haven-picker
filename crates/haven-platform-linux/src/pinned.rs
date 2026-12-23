//! `PinnedWindows`: what a field shows and where it is wanted is kept here, on the caller's
//! thread; the Wayland thread puts it on the screen (`wayland/pins.rs`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use haven_api::{
    FieldId, PinnedRegions, PinnedWindows, PixelBuffer, PlatformError, PlatformResult, Point, Rect,
    Sink,
};

use crate::canvas::{Area, Canvas, union};
use crate::layout::Layout;
use crate::panel::keep_inside;
use crate::wayland::{Command, WaylandThread};

/// One pinned field.
pub(crate) struct Pin {
    /// The wanted top-left corner; `placed` says where it is shown.
    pub pos: Point,
    pub width: i32,
    pub height: i32,
    pub canvas: Arc<Mutex<Canvas>>,
    pub regions: PinnedRegions,
    /// Has a picture: nothing is shown before the first one.
    pub committed: bool,
    /// Drawn and not yet taken by the Wayland thread.
    pub damage: Option<Area>,
}

impl Pin {
    /// Where the field is on these monitors: the wanted place, or inside the nearest monitor
    /// while that place is on none of them.
    pub fn placed(&self, layout: &Layout) -> Point {
        let size = (self.width as f32, self.height as f32);
        let centre = Point::new(self.pos.x + size.0 / 2.0, self.pos.y + size.1 / 2.0);
        if layout.at_point(centre).is_some() {
            return self.pos;
        }
        layout
            .to_local(centre)
            .and_then(|(id, ..)| layout.monitors().into_iter().find(|m| m.id == id))
            .map_or(self.pos, |m| keep_inside(self.pos, size, m.work_area))
    }
}

#[derive(Default)]
pub(crate) struct Pins {
    pub fields: BTreeMap<u64, Pin>,
    /// All of them are off the screen for now.
    pub hidden: bool,
}

impl std::fmt::Debug for Pins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pins")
            .field("fields", &self.fields.len())
            .field("hidden", &self.hidden)
            .finish()
    }
}

/// What changed, for the Wayland thread.
pub(crate) enum PinCommand {
    /// The field is new, moved or redrawn.
    Sync(u64),
    Destroy(u64),
    Focus(u64),
    ReturnFocus,
    /// `Pins::hidden` changed.
    Visibility,
}

pub struct LinuxPinned {
    wayland: Arc<WaylandThread>,
}

fn missing() -> PlatformError {
    PlatformError::new("invalid", "no such pinned window")
}

fn side(v: u32) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX).clamp(1, 8192)
}

impl LinuxPinned {
    pub(crate) fn new(wayland: Arc<WaylandThread>) -> Self {
        Self { wayland }
    }

    fn pins(&self) -> MutexGuard<'_, Pins> {
        self.wayland.shared.pins()
    }

    fn send(&self, command: PinCommand) {
        self.wayland.send(Command::Pins(command));
    }

    /// Changes a field and tells the thread.
    fn change(&self, id: u64, change: impl FnOnce(&mut Pin)) -> PlatformResult<()> {
        change(self.pins().fields.get_mut(&id).ok_or_else(missing)?);
        self.send(PinCommand::Sync(id));
        Ok(())
    }

    fn set_hidden(&self, hidden: bool) {
        self.pins().hidden = hidden;
        self.send(PinCommand::Visibility);
    }
}

fn resize_pin(pin: &mut Pin, width: u32, height: u32) {
    (pin.width, pin.height) = (side(width), side(height));
    pin.canvas
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .resize(pin.width, pin.height);
}

impl PinnedWindows for LinuxPinned {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.wayland.attach(sink);
    }

    fn create(&self, id: FieldId, pos: Point, width: u32, height: u32) -> PlatformResult<()> {
        {
            let mut pins = self.pins();
            let pin = pins.fields.entry(id.0).or_insert_with(|| Pin {
                pos,
                width: 0,
                height: 0,
                canvas: Arc::default(),
                regions: PinnedRegions::default(),
                committed: false,
                damage: None,
            });
            pin.pos = pos;
            resize_pin(pin, width, height);
        }
        self.send(PinCommand::Sync(id.0));
        Ok(())
    }

    fn destroy(&self, id: FieldId) {
        self.pins().fields.remove(&id.0);
        self.send(PinCommand::Destroy(id.0));
    }

    fn move_to(&self, id: FieldId, pos: Point) {
        if self.pins().fields.get(&id.0).is_some_and(|p| p.pos != pos) {
            let _ = self.change(id.0, |p| p.pos = pos);
        }
    }

    fn resize(&self, id: FieldId, width: u32, height: u32) -> PlatformResult<()> {
        // Shown with the next picture.
        let mut pins = self.pins();
        resize_pin(
            pins.fields.get_mut(&id.0).ok_or_else(missing)?,
            width,
            height,
        );
        Ok(())
    }

    fn with_buffer(
        &self,
        id: FieldId,
        draw: &mut dyn FnMut(PixelBuffer<'_>),
    ) -> PlatformResult<()> {
        let canvas = Arc::clone(&self.pins().fields.get(&id.0).ok_or_else(missing)?.canvas);
        let mut canvas = canvas.lock().unwrap_or_else(PoisonError::into_inner);
        let (width, height) = (canvas.width as u32, canvas.height as u32);
        draw(PixelBuffer {
            width,
            height,
            stride: width as usize * 4,
            data: &mut canvas.data,
        });
        Ok(())
    }

    fn commit(&self, id: FieldId, dirty: Option<Rect>) -> PlatformResult<()> {
        self.change(id.0, |p| {
            let area = match dirty {
                Some(dirty) if p.committed => Area::covering(dirty, p.width, p.height),
                _ => Some(Area::full(p.width, p.height)),
            };
            p.damage = union(p.damage, area);
            p.committed = true;
        })
    }

    fn focus(&self, id: FieldId) {
        self.send(PinCommand::Focus(id.0));
    }

    fn return_focus(&self) {
        self.send(PinCommand::ReturnFocus);
    }

    fn set_regions(&self, id: FieldId, regions: PinnedRegions) {
        if let Some(pin) = self.pins().fields.get_mut(&id.0) {
            pin.regions = regions;
        }
    }

    fn hide_all(&self) {
        self.set_hidden(true);
    }

    fn show_all(&self) {
        self.set_hidden(false);
    }

    fn rect_of(&self, id: FieldId) -> Option<Rect> {
        let layout = self.wayland.layout();
        let pins = self.pins();
        let pin = pins.fields.get(&id.0)?;
        let pos = pin.placed(&layout);
        Some(Rect::new(pos.x, pos.y, pin.width as f32, pin.height as f32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Output;

    fn pin(x: f32, y: f32) -> Pin {
        Pin {
            pos: Point::new(x, y),
            width: 300,
            height: 40,
            canvas: Arc::default(),
            regions: PinnedRegions::default(),
            committed: false,
            damage: None,
        }
    }

    #[test]
    fn a_field_stays_where_it_is_wanted_while_a_monitor_is_there() {
        let layout = Layout::new(
            &[Output {
                id: 1,
                name: "DP-1".into(),
                logical_position: (0, 0),
                logical_size: (1920, 1080),
                mode: (1920, 1080),
                rotated: false,
                refresh_mhz: 60_000,
                work: None,
            }],
            &[],
        );
        // Partly off the edge, the centre still on it.
        assert_eq!(pin(1700.0, 10.0).placed(&layout), Point::new(1700.0, 10.0));
        // Its monitor is gone.
        assert_eq!(
            pin(2500.0, 500.0).placed(&layout),
            Point::new(1620.0, 500.0)
        );
    }

    #[test]
    fn hiding_keeps_the_fields() {
        let (wayland, sent) = WaylandThread::detached();
        let pinned = LinuxPinned::new(Arc::new(wayland));
        pinned
            .create(FieldId(1), Point::new(10.0, 20.0), 300, 40)
            .unwrap();
        let told = || {
            std::iter::from_fn(|| sent.try_recv().ok())
                .filter(|c| matches!(c, Command::Pins(PinCommand::Visibility)))
                .count()
        };
        for hidden in [true, false] {
            if hidden {
                pinned.hide_all();
            } else {
                pinned.show_all();
            }
            assert_eq!(told(), 1);
            assert_eq!(pinned.pins().hidden, hidden);
            assert_eq!(
                pinned.rect_of(FieldId(1)),
                Some(Rect::new(10.0, 20.0, 300.0, 40.0))
            );
        }
    }
}

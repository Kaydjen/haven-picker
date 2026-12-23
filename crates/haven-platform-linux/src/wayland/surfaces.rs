//! What is on the screen, all on the overlay layer:
//!
//! - the grab: a transparent cover per monitor that has the keyboard and the mouse;
//! - the picture: a cover with a subsurface per wheel level and one for the panel; it takes the
//!   mouse only on the panel, and only while there is no grab;
//! - the probe: a short-lived cover that only looks where the mouse is;
//! - a cover with one subsurface for each pinned field (`pins`).

use std::sync::PoisonError;
use std::time::{Duration, Instant};

use haven_api::{MonitorId, PlatformError, PlatformResult, Rect};
use smithay_client_toolkit::compositor::{CompositorHandler, Region};
use smithay_client_toolkit::reexports::client::globals::GlobalList;
use smithay_client_toolkit::reexports::client::protocol::wl_output::{self, WlOutput};
use smithay_client_toolkit::reexports::client::protocol::wl_shm::Format;
use smithay_client_toolkit::reexports::client::protocol::wl_subcompositor::WlSubcompositor;
use smithay_client_toolkit::reexports::client::protocol::wl_subsurface::WlSubsurface;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::wp_viewport::WpViewport;
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_compositor, delegate_layer, delegate_shm, delegate_simple};

use super::State;
use crate::canvas::{Area, Canvas, copy_area, union};
use crate::layout::monitor_id;
use crate::scene::{PANEL, SLOTS, Scene};

/// Buffers one surface may have in flight.
const BUFFERS: usize = 3;
/// When to try again after all of them were held by the compositor.
const RETRY: Duration = Duration::from_millis(4);

struct ShmBuffer {
    buffer: Buffer,
    width: i32,
    height: i32,
    /// Where it is behind the canvas.
    stale: Option<Area>,
}

/// What a slot has to show, kept while there is no surface for it.
#[derive(Default, Clone, Copy)]
struct Content {
    /// Committed since it became visible.
    committed: bool,
    alpha: u8,
    /// Changed and not yet on the screen.
    damage: Option<Area>,
}

/// A surface on a whole monitor that shows nothing of its own.
pub(super) struct Cover {
    pub layer: LayerSurface,
    viewport: WpViewport,
    pub monitor: MonitorId,
    pub configured: bool,
}

impl Cover {
    /// Fills the cover with nothing, at the size the compositor asks for.
    pub fn configure(&mut self, (width, height): (u32, u32), blank: &Buffer) {
        let side = |v: u32| i32::try_from(v).unwrap_or(i32::MAX).max(1);
        self.viewport.set_destination(side(width), side(height));
        if !self.configured {
            self.configured = true;
            let surface = self.layer.wl_surface();
            surface.attach(Some(blank.wl_buffer()), 0, 0);
            surface.damage_buffer(0, 0, 1, 1);
        }
        self.layer.commit();
    }
}

impl Drop for Cover {
    fn drop(&mut self) {
        // Before the surface, which the layer takes with it.
        self.viewport.destroy();
    }
}

/// A subsurface that shows a canvas.
pub(super) struct Child {
    pub surface: WlSurface,
    pub subsurface: WlSubsurface,
    viewport: WpViewport,
    buffers: Vec<ShmBuffer>,
    pub mapped: bool,
}

/// What became of a picture handed to a subsurface.
pub(super) enum Shown {
    /// Attached; a commit of the surface and of its parent puts it on the screen.
    Attached,
    /// The compositor still holds every buffer.
    Busy,
    Failed,
}

impl Child {
    pub fn unmap(&mut self) {
        if self.mapped {
            self.surface.attach(None, 0, 0);
            self.surface.commit();
            self.mapped = false;
        }
    }

    /// The canvas changed in `area`.
    pub fn outdate(&mut self, area: Option<Area>) {
        for buffer in &mut self.buffers {
            buffer.stale = union(buffer.stale, area);
        }
    }

    /// Attaches the canvas, shown `size` large in logical units, and takes `damage`.
    pub fn attach(
        &mut self,
        pool: &mut SlotPool,
        canvas: &Canvas,
        alpha: u8,
        damage: &mut Option<Area>,
        size: (i32, i32),
    ) -> Shown {
        let (w, h) = (canvas.width, canvas.height);
        self.buffers.retain(|b| (b.width, b.height) == (w, h));
        let free = self
            .buffers
            .iter()
            .position(|b| b.buffer.canvas(pool).is_some());
        let fresh = free.is_none();
        let index = match free {
            Some(index) => index,
            None if self.buffers.len() < BUFFERS => {
                match pool.create_buffer(w, h, w * 4, Format::Argb8888) {
                    Ok((buffer, _)) => {
                        self.buffers.push(ShmBuffer {
                            buffer,
                            width: w,
                            height: h,
                            stale: Some(Area::full(w, h)),
                        });
                        self.buffers.len() - 1
                    }
                    Err(e) => {
                        tracing::error!("cannot make a buffer: {e}");
                        return Shown::Failed;
                    }
                }
            }
            None => return Shown::Busy,
        };
        let target = &mut self.buffers[index];
        let Some(pixels) = target.buffer.canvas(pool) else {
            return Shown::Busy;
        };
        if let Some(stale) = target.stale.take() {
            copy_area(&canvas.data, pixels, w, stale, alpha);
        }
        if let Err(e) = target.buffer.attach_to(&self.surface) {
            tracing::error!("cannot attach a buffer: {e}");
            return Shown::Failed;
        }
        // A new size has no earlier picture to add damage to.
        let damage = match damage.take() {
            Some(area) if self.mapped && !fresh => area,
            _ => Area::full(w, h),
        };
        self.surface
            .damage_buffer(damage.x, damage.y, damage.w, damage.h);
        self.viewport.set_destination(size.0.max(1), size.1.max(1));
        Shown::Attached
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        self.viewport.destroy();
        self.subsurface.destroy();
        self.surface.destroy();
    }
}

struct Picture {
    // Dropped before the cover they are part of.
    children: Vec<Child>,
    cover: Cover,
    /// Where the panel's subsurface is, in the cover's logical units: x, y, width, height.
    panel_at: (i32, i32, i32, i32),
    /// The part of the cover that takes the mouse, as last set.
    input: Option<(i32, i32, i32, i32)>,
}

pub(super) struct Surfaces {
    subcompositor: WlSubcompositor,
    viewporter: WpViewporter,
    pub pool: SlotPool,
    /// One transparent pixel, stretched over every cover.
    pub blank: Buffer,
    pub scene: Scene,
    content: [Content; SLOTS],
    picture: Option<Picture>,
    pub grab: Vec<Cover>,
    pub probe: Vec<Cover>,
    retrying: bool,
    /// Set on a press, to log when the first frame of its menu was shown.
    pressed: Option<Instant>,
    awaiting_frame: Option<WlSurface>,
}

fn failed(what: &str, e: &dyn std::fmt::Display) -> PlatformError {
    PlatformError::new("os_error", format!("{what}: {e}"))
}

impl Surfaces {
    pub fn new(globals: &GlobalList, qh: &QueueHandle<State>, shm: &Shm) -> PlatformResult<Self> {
        let subcompositor = globals
            .bind(qh, 1..=1, ())
            .map_err(|e| failed("subsurfaces", &e))?;
        let viewporter = globals
            .bind(qh, 1..=1, ())
            .map_err(|e| failed("surface scaling", &e))?;
        let mut pool = SlotPool::new(4096, shm).map_err(|e| failed("shared memory", &e))?;
        let (blank, pixel) = pool
            .create_buffer(1, 1, 4, Format::Argb8888)
            .map_err(|e| failed("shared memory", &e))?;
        pixel.fill(0);
        Ok(Self {
            subcompositor,
            viewporter,
            pool,
            blank,
            scene: Scene::default(),
            content: [Content::default(); SLOTS],
            picture: None,
            grab: Vec::new(),
            probe: Vec::new(),
            retrying: false,
            pressed: None,
            awaiting_frame: None,
        })
    }
}

impl Surfaces {
    pub fn picture_cover(&self) -> Option<&Cover> {
        self.picture.as_ref().map(|p| &p.cover)
    }

    /// A hotkey was pressed just now: the next first frame of a wheel is timed.
    pub fn expect_frame(&mut self) {
        self.pressed = Some(Instant::now());
        self.awaiting_frame = None;
    }
}

impl State {
    pub(super) fn cover(
        &self,
        output: &WlOutput,
        monitor: MonitorId,
        keyboard: KeyboardInteractivity,
        takes_mouse: bool,
    ) -> Cover {
        let surface = self.compositor.create_surface(&self.qh);
        let layer = self.layers.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some("haven"),
            Some(output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(keyboard);
        if !takes_mouse {
            self.click_through(layer.wl_surface());
        }
        let viewport = self
            .surfaces
            .viewporter
            .get_viewport(layer.wl_surface(), &self.qh, ());
        layer.commit();
        Cover {
            layer,
            viewport,
            monitor,
            configured: false,
        }
    }

    pub(super) fn click_through(&self, surface: &WlSurface) {
        match Region::new(&self.compositor) {
            Ok(empty) => surface.set_input_region(Some(empty.wl_region())),
            Err(e) => tracing::error!("cannot make an input region: {e}"),
        }
    }

    pub(super) fn monitor_outputs(&self) -> Vec<(MonitorId, WlOutput)> {
        self.outputs
            .outputs()
            .filter_map(|o| {
                let info = self.outputs.info(&o)?;
                let name = info.name.as_deref().unwrap_or_default();
                Some((monitor_id(name, info.id), o))
            })
            .collect()
    }

    /// A cover on every monitor, so the mouse is seen wherever it is.
    pub(super) fn covers(&self, keyboard: KeyboardInteractivity) -> Vec<Cover> {
        self.monitor_outputs()
            .iter()
            .map(|(monitor, output)| self.cover(output, *monitor, keyboard, true))
            .collect()
    }

    pub(super) fn scene(&mut self, scene: Scene, commit: Option<(usize, Option<Rect>, u8)>) {
        self.surfaces.scene = scene;
        {
            // A drag may have moved the panel since this scene was made.
            let latest = self.shared.scene();
            if latest.dragged {
                let panel = latest.slots[PANEL];
                self.surfaces.scene.drag_to(panel.x, panel.y);
            }
        }
        self.panel_scene_changed();
        for (slot, content) in self.surfaces.content.iter_mut().enumerate() {
            if !self.surfaces.scene.slots[slot].visible {
                *content = Content::default();
            }
        }
        if let Some((slot, dirty, alpha)) = commit {
            self.take_damage(slot, dirty, alpha);
        }
        self.draw();
    }

    fn take_damage(&mut self, slot: usize, dirty: Option<Rect>, alpha: u8) {
        let (w, h) = {
            let canvas = self.shared.canvases[slot]
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (canvas.width, canvas.height)
        };
        let content = &mut self.surfaces.content[slot];
        let area = match dirty {
            Some(dirty) if content.committed && content.alpha == alpha => {
                Area::covering(dirty, w, h)
            }
            _ => Some(Area::full(w, h)),
        };
        content.committed = true;
        content.alpha = alpha;
        content.damage = union(content.damage, area);
        if let Some(picture) = &mut self.surfaces.picture {
            picture.children[slot].outdate(area);
        }
    }

    /// A click-through subsurface of a cover.
    pub(super) fn child(&self, cover: &Cover) -> Child {
        let surface = self.compositor.create_surface(&self.qh);
        self.click_through(&surface);
        let subsurface = self.surfaces.subcompositor.get_subsurface(
            &surface,
            cover.layer.wl_surface(),
            &self.qh,
            (),
        );
        let viewport = self
            .surfaces
            .viewporter
            .get_viewport(&surface, &self.qh, ());
        Child {
            surface,
            subsurface,
            viewport,
            buffers: Vec::new(),
            mapped: false,
        }
    }

    fn new_picture(&self, monitor: MonitorId) -> Option<Picture> {
        let (_, output) = self
            .monitor_outputs()
            .into_iter()
            .find(|(id, _)| *id == monitor)?;
        let cover = self.cover(&output, monitor, KeyboardInteractivity::None, false);
        // Made in slot order: later ones are on top.
        let children = (0..SLOTS).map(|_| self.child(&cover)).collect();
        Some(Picture {
            children,
            cover,
            panel_at: (0, 0, 0, 0),
            input: None,
        })
    }

    /// Brings the screen in step with the scene.
    pub(super) fn draw(&mut self) {
        let scene = &self.surfaces.scene;
        if !scene.any_visible() {
            self.drop_picture();
            return;
        }
        let layout = self.shared.layout();
        let panel = scene.slots[PANEL];
        let monitor = scene.monitor.or_else(|| {
            let corner = haven_api::Point::new(panel.x as f32, panel.y as f32);
            layout.to_local(corner).map(|(id, ..)| id)
        });
        let Some(info) = monitor.and_then(|id| layout.monitors().into_iter().find(|m| m.id == id))
        else {
            return;
        };
        if self
            .surfaces
            .picture
            .as_ref()
            .is_none_or(|p| p.cover.monitor != info.id)
        {
            self.drop_picture();
            self.surfaces.picture = self.new_picture(info.id);
        }
        let State {
            surfaces,
            shared,
            qh,
            ..
        } = self;
        let Some(picture) = surfaces.picture.as_mut().filter(|p| p.cover.configured) else {
            return;
        };
        let scale = info.dpi_scale.0;
        let logical = |v: f32| (v / scale).round() as i32;
        let mut busy = false;
        for (slot, child) in picture.children.iter_mut().enumerate() {
            let at = surfaces.scene.slots[slot];
            let content = &mut surfaces.content[slot];
            if !at.visible || !content.committed {
                child.unmap();
                continue;
            }
            let position = (
                logical(at.x as f32 - info.rect.x),
                logical(at.y as f32 - info.rect.y),
            );
            if content.damage.is_none() && child.mapped {
                // A wheel moves at once; the panel moves with its next picture.
                if slot != PANEL {
                    child.subsurface.set_position(position.0, position.1);
                }
                continue;
            }
            let canvas = shared.canvases[slot]
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let (w, h) = (canvas.width, canvas.height);
            if w == 0 || h == 0 {
                continue;
            }
            let size = (logical(w as f32), logical(h as f32));
            match child.attach(
                &mut surfaces.pool,
                &canvas,
                content.alpha,
                &mut content.damage,
                size,
            ) {
                Shown::Attached => {}
                Shown::Busy => {
                    busy = true;
                    continue;
                }
                Shown::Failed => continue,
            }
            child.subsurface.set_position(position.0, position.1);
            if slot == PANEL {
                picture.panel_at = (position.0, position.1, logical(w as f32), logical(h as f32));
            }
            if slot == 0 && surfaces.pressed.is_some() && surfaces.awaiting_frame.is_none() {
                child.surface.frame(qh, child.surface.clone());
                surfaces.awaiting_frame = Some(child.surface.clone());
            }
            child.surface.commit();
            child.mapped = true;
        }
        picture.cover.layer.commit();
        self.update_panel_input();
        let State { surfaces, .. } = self;
        if busy && !surfaces.retrying {
            surfaces.retrying = true;
            self.after(RETRY, |state| {
                state.surfaces.retrying = false;
                state.draw();
            });
        }
    }

    /// Without a grab the panel alone takes the mouse, where its regions are in use; with one
    /// the grab does, and the picture takes nothing.
    pub(super) fn update_panel_input(&mut self) {
        let wanted = self.surfaces.grab.is_empty()
            && self.mouse.panel.takes_mouse()
            && self.surfaces.scene.slots[PANEL].visible;
        let Some(picture) = &mut self.surfaces.picture else {
            return;
        };
        let input = (wanted && picture.children[PANEL].mapped).then_some(picture.panel_at);
        if picture.input == input {
            return;
        }
        match Region::new(&self.compositor) {
            Ok(region) => {
                if let Some((x, y, w, h)) = input {
                    region.add(x, y, w, h);
                }
                let surface = picture.cover.layer.wl_surface();
                surface.set_input_region(Some(region.wl_region()));
                picture.cover.layer.commit();
                picture.input = input;
            }
            Err(e) => tracing::error!("cannot make an input region: {e}"),
        }
    }

    /// Puts the panel where the scene now has it, without a new picture of it.
    pub(super) fn move_panel(&mut self) {
        let panel = self.surfaces.scene.panel_rect();
        let layout = self.shared.layout();
        let Some(picture) = &mut self.surfaces.picture else {
            return;
        };
        let Some(info) = layout
            .monitors()
            .into_iter()
            .find(|m| m.id == picture.cover.monitor)
        else {
            return;
        };
        let logical = |v: f32| (v / info.dpi_scale.0).round() as i32;
        let child = &picture.children[PANEL];
        picture.panel_at.0 = logical(panel.x - info.rect.x);
        picture.panel_at.1 = logical(panel.y - info.rect.y);
        child
            .subsurface
            .set_position(picture.panel_at.0, picture.panel_at.1);
        picture.cover.layer.commit();
        self.update_panel_input();
    }

    pub(super) fn drop_picture(&mut self) {
        // No leave event comes for a surface that is gone.
        if self.surfaces.picture.take().is_some() && self.surfaces.grab.is_empty() {
            self.shared.pointer().position = None;
        }
    }
}

impl LayerShellHandler for State {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if self.surfaces.grab.iter().any(|c| c.layer == *layer) {
            self.grab_closed();
        } else if self
            .surfaces
            .picture
            .as_ref()
            .is_some_and(|p| p.cover.layer == *layer)
        {
            self.drop_picture();
        }
        self.surfaces.probe.retain(|c| c.layer != *layer);
        self.pin_closed(layer);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if self.area_configured(layer) || self.pin_configured(layer, configure.new_size) {
            return;
        }
        let surfaces = &mut self.surfaces;
        let picture = surfaces.picture.as_mut().map(|p| &mut p.cover);
        let is_picture = picture.as_ref().is_some_and(|c| c.layer == *layer);
        let Some(cover) = surfaces
            .grab
            .iter_mut()
            .chain(surfaces.probe.iter_mut())
            .chain(picture)
            .find(|c| c.layer == *layer)
        else {
            return;
        };
        cover.configure(configure.new_size, &surfaces.blank);
        if is_picture {
            self.draw();
        }
    }
}

impl CompositorHandler for State {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, _: u32) {
        if self.surfaces.awaiting_frame.as_ref() == Some(surface) {
            self.surfaces.awaiting_frame = None;
            if let Some(pressed) = self.surfaces.pressed.take() {
                tracing::info!(
                    target: "latency",
                    press_to_shown_us = pressed.elapsed().as_micros() as u64,
                    "first frame"
                );
            }
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}

impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_compositor!(State);
delegate_layer!(State);
delegate_shm!(State);
delegate_simple!(State, WlSubcompositor, 1);
delegate_simple!(State, WpViewporter, 1);
smithay_client_toolkit::reexports::client::delegate_noop!(State: ignore WlSubsurface);
smithay_client_toolkit::reexports::client::delegate_noop!(State: ignore WpViewport);

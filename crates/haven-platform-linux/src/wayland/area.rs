//! The free area of each monitor. No protocol states it, so it is read off the compositor: a
//! popup of a full-screen layer is kept inside the part that panels leave free.
//!
//! Per monitor there are two layers that are never given a picture, so they show nothing and
//! take no input. The `parent` covers the whole monitor and carries the measuring popup. The
//! `watch` reserves no room itself, so it is sized anew whenever a panel changes that.

use haven_api::Rect;
use smithay_client_toolkit::delegate_xdg_popup;
use smithay_client_toolkit::error::GlobalError;
use smithay_client_toolkit::globals::{GlobalData, ProvidesBoundGlobal};
use smithay_client_toolkit::reexports::client::globals::GlobalList;
use smithay_client_toolkit::reexports::client::protocol::wl_output::WlOutput;
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle, delegate_dispatch};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_positioner::{
    Anchor as PopupAnchor, ConstraintAdjustment, Gravity,
};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_wm_base::XdgWmBase;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{Anchor, Layer, LayerSurface};
use smithay_client_toolkit::shell::xdg::popup::{Popup, PopupConfigure, PopupHandler};
use smithay_client_toolkit::shell::xdg::{XdgPositioner, XdgShell};

use super::State;

/// Larger than any monitor, so the constraints cut it to the free area.
const HUGE: i32 = 16_384;

/// `xdg_wm_base` alone: the toolkit's own shell type wants a handler for windows, and there
/// are none here.
struct Shell(XdgWmBase);

impl ProvidesBoundGlobal<XdgWmBase, 5> for Shell {
    fn bound_global(&self) -> Result<XdgWmBase, GlobalError> {
        Ok(self.0.clone())
    }
}

impl ProvidesBoundGlobal<XdgWmBase, 6> for Shell {
    fn bound_global(&self) -> Result<XdgWmBase, GlobalError> {
        Ok(self.0.clone())
    }
}

struct Watched {
    output: WlOutput,
    watch: LayerSurface,
    parent: LayerSurface,
    parent_ready: bool,
    /// The question in flight.
    popup: Option<Popup>,
    /// Ask again once it is answered.
    stale: bool,
    work: Option<Rect>,
}

pub(super) struct Areas {
    shell: Option<Shell>,
    watched: Vec<Watched>,
}

impl Areas {
    pub fn new(globals: &GlobalList, qh: &QueueHandle<State>) -> Self {
        let shell = globals
            .bind(qh, 1..=5, GlobalData)
            .map(Shell)
            .map_err(|e| tracing::warn!("the free area of the monitors stays unknown: {e}"))
            .ok();
        Self {
            shell,
            watched: Vec::new(),
        }
    }

    pub fn work(&self, output: &WlOutput) -> Option<Rect> {
        self.watched
            .iter()
            .find(|w| w.output == *output)
            .and_then(|w| w.work)
    }

    /// Whether a monitor has not been measured yet.
    pub fn waiting(&self) -> bool {
        self.shell.is_some() && self.watched.iter().any(|w| w.work.is_none())
    }

    pub fn forget(&mut self, output: &WlOutput) {
        self.watched.retain(|w| w.output != *output);
    }
}

impl State {
    fn area_layer(&self, output: &WlOutput, zone: i32) -> LayerSurface {
        let surface = self.compositor.create_surface(&self.qh);
        let layer = self.layers.create_layer_surface(
            &self.qh,
            surface,
            Layer::Top,
            Some("haven"),
            Some(output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(zone);
        layer.commit();
        layer
    }

    pub(super) fn watch_area(&mut self, output: &WlOutput) {
        if self.areas.shell.is_none() || self.areas.watched.iter().any(|w| w.output == *output) {
            return;
        }
        // The parent first: it must be ready when the watch asks its first question.
        let parent = self.area_layer(output, -1);
        let watch = self.area_layer(output, 0);
        self.areas.watched.push(Watched {
            output: output.clone(),
            watch,
            parent,
            parent_ready: false,
            popup: None,
            stale: false,
            work: None,
        });
    }

    /// Asks every monitor for its free area again. The answers arrive by themselves.
    pub(super) fn measure_areas(&mut self) {
        for index in 0..self.areas.watched.len() {
            self.measure_area(index);
        }
    }

    fn measure_area(&mut self, index: usize) {
        let Some(shell) = &self.areas.shell else {
            return;
        };
        let watched = &mut self.areas.watched[index];
        if !watched.parent_ready || watched.popup.is_some() {
            watched.stale = true;
            return;
        }
        watched.stale = false;
        let positioner = match XdgPositioner::new(shell) {
            Ok(positioner) => positioner,
            Err(e) => {
                tracing::warn!("cannot measure the free area: {e}");
                return;
            }
        };
        positioner.set_size(HUGE, HUGE);
        positioner.set_anchor_rect(0, 0, 1, 1);
        positioner.set_anchor(PopupAnchor::TopLeft);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_constraint_adjustment(
            ConstraintAdjustment::SlideX
                | ConstraintAdjustment::SlideY
                | ConstraintAdjustment::ResizeX
                | ConstraintAdjustment::ResizeY,
        );
        let surface = self.compositor.create_surface(&self.qh);
        match Popup::from_surface(None, &positioner, &self.qh, surface, shell) {
            Ok(popup) => {
                watched.parent.get_popup(popup.xdg_popup());
                popup.wl_surface().commit();
                watched.popup = Some(popup);
            }
            Err(e) => tracing::warn!("cannot measure the free area: {e}"),
        }
    }

    /// Takes the configure of a measuring layer; false if `layer` is not one.
    pub(super) fn area_configured(&mut self, layer: &LayerSurface) -> bool {
        let found = self
            .areas
            .watched
            .iter()
            .position(|w| w.watch == *layer || w.parent == *layer);
        let Some(index) = found else {
            return false;
        };
        let watched = &mut self.areas.watched[index];
        if watched.parent == *layer {
            watched.parent_ready = true;
            if watched.stale {
                self.measure_area(index);
            }
        } else {
            self.measure_area(index);
        }
        true
    }

    fn area_answered(&mut self, popup: &Popup, work: Option<Rect>) {
        let found = self
            .areas
            .watched
            .iter()
            .position(|w| w.popup.as_ref() == Some(popup));
        let Some(index) = found else {
            return;
        };
        let watched = &mut self.areas.watched[index];
        watched.popup = None;
        if let Some(work) = work
            && watched.work != Some(work)
        {
            watched.work = Some(work);
            self.publish(None);
        }
        if self.areas.watched[index].stale {
            self.measure_area(index);
        }
    }
}

impl PopupHandler for State {
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        popup: &Popup,
        config: PopupConfigure,
    ) {
        let (x, y) = config.position;
        let work = Rect::new(
            x as f32,
            y as f32,
            config.width as f32,
            config.height as f32,
        );
        self.area_answered(popup, Some(work));
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        self.area_answered(popup, None);
    }
}

delegate_dispatch!(State: [XdgWmBase: GlobalData] => XdgShell);
delegate_xdg_popup!(State);

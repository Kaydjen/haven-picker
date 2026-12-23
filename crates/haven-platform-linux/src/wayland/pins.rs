//! The pinned fields on the screen: for each a click-through cover of its monitor, with a
//! subsurface for the picture and an input region where that is. The cover stays put, so a drag
//! reads stable coordinates however fast the pointer runs.
//!
//! A field's surface asks for the keyboard (`on demand`) only after a click on it or a `focus`
//! call; `KWin` then gives it the keyboard at once. Asking for none again does not take it back:
//! that needs another window to be activated, or the surface to go.

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use haven_api::{FieldId, MonitorId, PinnedEvent, PlatformEvent, Point, Rect, UiEvent};
use smithay_client_toolkit::compositor::Region;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::seat::keyboard::KeyEvent as XkbKey;
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{KeyboardInteractivity, Layer, LayerSurface};

use super::State;
use super::surfaces::{Child, Cover, Shown};
use crate::canvas::{Area, union};
use crate::keys::{Press, window_key};
use crate::panel::{DOUBLE_CLICK_PX, EDGE_SCROLL, Shape, keep_inside};
use crate::pin_input::{At, FOCUS_SETTLE, Out, PinFocus, PinMouse};
use crate::pinned::PinCommand;

/// `BTN_LEFT`.
const LEFT: u32 = 0x110;
/// How long the keyboard may take to come back after the menu has gone.
const BACK_PATIENCE: Duration = Duration::from_millis(300);
/// How long `KWin` has to move the keyboard to the window that was activated for that.
const AWAY_PATIENCE: Duration = Duration::from_millis(200);
/// When to try again after the compositor held all buffers.
const RETRY: Duration = Duration::from_millis(4);

struct Pane {
    id: u64,
    // Dropped before the cover it is part of.
    child: Child,
    cover: Cover,
    /// Changed and not yet on the screen.
    damage: Option<Area>,
    /// The part of the cover that takes the mouse, as last set.
    input: Option<(i32, i32, i32, i32)>,
    /// The surface asks for the keyboard.
    asks: bool,
    /// In the layer under the menu's.
    lowered: bool,
}

#[derive(Default)]
pub(super) struct Panes {
    list: Vec<Pane>,
    focus: PinFocus,
    mouse: PinMouse,
    /// The field the left button is held on.
    pressed: Option<u64>,
    /// Keys down on the focused field, to tell repeats.
    keys: Vec<u32>,
    retrying: bool,
    scrolling: bool,
}

impl Panes {
    fn find(&self, id: u64) -> Option<usize> {
        self.list.iter().position(|p| p.id == id)
    }

    fn of_surface(&self, surface: &WlSurface) -> Option<u64> {
        self.list
            .iter()
            .find(|p| p.cover.layer.wl_surface() == surface)
            .map(|p| p.id)
    }
}

impl State {
    pub(super) fn pin_command(&mut self, command: PinCommand) {
        match command {
            PinCommand::Sync(id) => self.sync_pin(id),
            PinCommand::Destroy(id) => self.destroy_pin(id),
            PinCommand::Focus(id) => self.focus_pin(id),
            PinCommand::ReturnFocus => self.return_pin_focus(),
            PinCommand::Visibility => self.pin_visibility(),
        }
    }

    fn post_pin(&mut self, id: u64, event: PinnedEvent) {
        let at = self.events.now();
        self.post(PlatformEvent::Pinned {
            id: FieldId(id),
            event,
            at,
        });
    }

    /// Where a field is shown, with its size.
    fn pin_rect(&self, id: u64) -> Option<Rect> {
        let layout = self.shared.layout();
        let pins = self.shared.pins();
        let pin = pins.fields.get(&id)?;
        let pos = pin.placed(&layout);
        Some(Rect::new(pos.x, pos.y, pin.width as f32, pin.height as f32))
    }

    fn monitor_of(&self, rect: Rect) -> Option<MonitorId> {
        let centre = Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        self.shared.layout().to_local(centre).map(|(id, ..)| id)
    }

    /// Brings a field's surfaces in step with what is wanted of it.
    fn sync_pin(&mut self, id: u64) {
        let Some(rect) = self.pin_rect(id) else {
            return;
        };
        if self.shared.pins().hidden {
            return;
        }
        let Some(monitor) = self.monitor_of(rect) else {
            return;
        };
        // During a drag the field stays on the cover it was pressed on.
        let dragged = self.pins.pressed == Some(id) && self.pins.mouse.dragging();
        let index = match self.pins.find(id) {
            Some(i) if dragged || self.pins.list[i].cover.monitor == monitor => Some(i),
            found => {
                if let Some(i) = found {
                    self.drop_pane(i);
                }
                self.new_pane(id, monitor)
            }
        };
        if let Some(i) = index {
            self.draw_pin(i);
        }
    }

    fn new_pane(&mut self, id: u64, monitor: MonitorId) -> Option<usize> {
        let (_, output) = self
            .monitor_outputs()
            .into_iter()
            .find(|(m, _)| *m == monitor)?;
        // Without the keyboard: appearing never takes it.
        let cover = self.cover(&output, monitor, KeyboardInteractivity::None, false);
        let child = self.child(&cover);
        self.pins.list.push(Pane {
            id,
            child,
            cover,
            damage: None,
            input: None,
            asks: false,
            lowered: false,
        });
        Some(self.pins.list.len() - 1)
    }

    /// Takes a field's surfaces away; the compositor gives the keyboard back by itself.
    fn drop_pane(&mut self, index: usize) {
        let pane = self.pins.list.remove(index);
        self.pins.focus.leave(pane.id);
    }

    /// Puts a field's picture and place on the screen.
    fn draw_pin(&mut self, index: usize) {
        let layout = self.shared.layout();
        let Some(pane) = self.pins.list.get(index) else {
            return;
        };
        let (id, monitor) = (pane.id, pane.cover.monitor);
        let Some(info) = layout.monitors().into_iter().find(|m| m.id == monitor) else {
            return;
        };
        let State {
            pins,
            surfaces,
            shared,
            compositor,
            ..
        } = self;
        let Some(pane) = pins.list.get_mut(index) else {
            return;
        };
        let (rect, canvas, committed) = {
            let mut fields = shared.pins();
            let Some(pin) = fields.fields.get_mut(&id) else {
                return;
            };
            let damage = pin.damage.take();
            pane.damage = union(pane.damage, damage);
            pane.child.outdate(damage);
            let pos = pin.placed(&layout);
            (
                Rect::new(pos.x, pos.y, pin.width as f32, pin.height as f32),
                Arc::clone(&pin.canvas),
                pin.committed,
            )
        };
        if !pane.cover.configured || !committed {
            return;
        }
        let scale = info.dpi_scale.0;
        let logical = |v: f32| (v / scale).round() as i32;
        let position = (logical(rect.x - info.rect.x), logical(rect.y - info.rect.y));
        let size = (logical(rect.w), logical(rect.h));
        let mut busy = false;
        if pane.damage.is_some() || !pane.child.mapped {
            let canvas = canvas.lock().unwrap_or_else(PoisonError::into_inner);
            match pane
                .child
                .attach(&mut surfaces.pool, &canvas, 255, &mut pane.damage, size)
            {
                Shown::Attached => {
                    pane.child.subsurface.set_position(position.0, position.1);
                    pane.child.surface.commit();
                    pane.child.mapped = true;
                }
                Shown::Busy => busy = true,
                Shown::Failed => return,
            }
        } else {
            pane.child.subsurface.set_position(position.0, position.1);
        }
        let input = pane
            .child
            .mapped
            .then_some((position.0, position.1, size.0, size.1));
        if pane.input != input {
            match Region::new(compositor) {
                Ok(region) => {
                    if let Some((x, y, w, h)) = input {
                        region.add(x, y, w, h);
                    }
                    let surface = pane.cover.layer.wl_surface();
                    surface.set_input_region(Some(region.wl_region()));
                    pane.input = input;
                }
                Err(e) => tracing::error!("cannot make an input region: {e}"),
            }
        }
        pane.cover.layer.commit();
        if busy && !pins.retrying {
            pins.retrying = true;
            self.after(RETRY, |state| {
                state.pins.retrying = false;
                for i in 0..state.pins.list.len() {
                    state.draw_pin(i);
                }
            });
        }
    }

    /// Whether the layer is one of a field's; then its configure is handled here.
    pub(super) fn pin_configured(&mut self, layer: &LayerSurface, size: (u32, u32)) -> bool {
        let State { pins, surfaces, .. } = self;
        let Some(index) = pins.list.iter().position(|p| p.cover.layer == *layer) else {
            return false;
        };
        pins.list[index].cover.configure(size, &surfaces.blank);
        self.draw_pin(index);
        self.apply_pin_keyboard();
        true
    }

    pub(super) fn pin_closed(&mut self, layer: &LayerSurface) {
        if let Some(i) = self.pins.list.iter().position(|p| p.cover.layer == *layer) {
            let id = self.pins.list[i].id;
            self.drop_pane(i);
            self.lose_keyboard(id);
        }
    }

    pub(super) fn sync_pins(&mut self) {
        let ids: Vec<u64> = self.shared.pins().fields.keys().copied().collect();
        for id in ids {
            self.sync_pin(id);
        }
    }

    /// The monitors changed: every field gets new surfaces.
    pub(super) fn rebuild_pins(&mut self) {
        self.end_pin_press();
        while !self.pins.list.is_empty() {
            self.drop_pane(0);
        }
        self.sync_pins();
        self.watch_keyboard_return();
    }

    fn destroy_pin(&mut self, id: u64) {
        if self.pins.pressed == Some(id) {
            self.end_pin_press();
            self.shared.pointer().position = None;
        }
        let had = self.pins.focus.has() == Some(id);
        let window = self
            .shared
            .front
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .current(Instant::now());
        if let Some(i) = self.pins.find(id) {
            self.drop_pane(i);
        }
        // The core has forgotten the field: nothing to tell it.
        self.pins.focus.lose(id);
        self.keyboard_given_up();
        // With other fields there, `KWin` may give the keyboard to nobody. Activating in the
        // same moment does not help.
        if had
            && !self.pins.list.is_empty()
            && let Some(window) = window
        {
            self.after(FOCUS_SETTLE, move |state| {
                if !state.pins_hold() && state.surfaces.grab.is_empty() {
                    state.windows.activate(window.id);
                }
            });
        }
    }

    fn pin_visibility(&mut self) {
        let hidden = self.shared.pins().hidden;
        if hidden {
            self.end_pin_press();
            while !self.pins.list.is_empty() {
                self.drop_pane(0);
            }
            if let Some(id) = self.pins.focus.wanted() {
                self.lose_keyboard(id);
            }
        } else {
            self.sync_pins();
        }
    }

    // ---- keyboard ----

    /// Whether a field has, or is about to have, the keyboard.
    pub(super) fn pins_hold(&self) -> bool {
        self.pins.focus.wanted().is_some()
    }

    fn focus_pin(&mut self, id: u64) {
        if self.pins.find(id).is_none() {
            return;
        }
        self.shared
            .front
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .hold();
        // Asked before and not given: asking anew gets it.
        let again = self.pins.focus.wanted() == Some(id)
            && self.pins.focus.has() != Some(id)
            && self.surfaces.grab.is_empty();
        self.pins.focus.want(id);
        if again && let Some(i) = self.pins.find(id) {
            self.ask_keyboard(i, false);
        }
        self.apply_pin_keyboard();
    }

    fn ask_keyboard(&mut self, index: usize, asks: bool) {
        let Some(pane) = self.pins.list.get_mut(index) else {
            return;
        };
        if pane.asks == asks || !pane.cover.configured {
            return;
        }
        pane.asks = asks;
        pane.cover.layer.set_keyboard_interactivity(if asks {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::None
        });
        pane.cover.layer.commit();
    }

    /// Only the wanted field asks for the keyboard, and none while it is lent.
    pub(super) fn apply_pin_keyboard(&mut self) {
        let wanted = self.pins.focus.wanted().filter(|_| !self.lending.is_lent());
        for i in 0..self.pins.list.len() {
            let asks = Some(self.pins.list[i].id) == wanted;
            self.ask_keyboard(i, asks);
        }
    }

    /// The field is done with the keyboard.
    fn lose_keyboard(&mut self, id: u64) {
        let tell = self.pins.focus.lose(id);
        self.keyboard_given_up();
        if tell {
            self.post_pin(id, PinnedEvent::Focus(false));
        }
    }

    fn keyboard_given_up(&mut self) {
        self.apply_pin_keyboard();
        if self.pins_hold() {
            return;
        }
        self.pins.keys.clear();
        self.shared
            .front
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .unhold(Instant::now());
        self.front_let_go();
        if self.lending.is_wanted() {
            self.lending.returned = true;
            self.lend();
        }
    }

    pub(super) fn pin_keyboard_enter(&mut self, surface: &WlSurface) {
        let Some(id) = self.pins.of_surface(surface) else {
            return;
        };
        self.pins.keys.clear();
        for (field, on) in self.pins.focus.enter(id) {
            self.post_pin(field, PinnedEvent::Focus(on));
        }
        self.apply_pin_keyboard();
        // It came back after the menu while someone waits to send keys.
        self.pins_let_go();
    }

    pub(super) fn pin_keyboard_leave(&mut self, surface: &WlSurface) {
        // A surface haven has destroyed is in no list any more.
        let Some(id) = self.pins.of_surface(surface) else {
            return;
        };
        self.pins.focus.leave(id);
        self.pins.keys.clear();
        self.input.mods = haven_api::Mods::default();
        // Gone to the menu's grab: it comes back when that goes.
        if !self.surfaces.grab.is_empty() {
            return;
        }
        self.after(FOCUS_SETTLE, move |state| {
            if state.pins.focus.has() != Some(id) && state.surfaces.grab.is_empty() {
                state.lose_keyboard(id);
            }
        });
    }

    /// `KWin` keeps the surface that has the keyboard above those of its layer that appear
    /// later: the field that has it goes a layer down while the menu is open.
    pub(super) fn pins_under_menu(&mut self, open: bool) {
        let wanted = self.pins.focus.wanted();
        for pane in &mut self.pins.list {
            let lowered = open && Some(pane.id) == wanted;
            if pane.lowered != lowered {
                pane.lowered = lowered;
                pane.cover
                    .layer
                    .set_layer(if lowered { Layer::Top } else { Layer::Overlay });
                pane.cover.layer.commit();
            }
        }
    }

    /// The menu's grab has gone.
    pub(super) fn pins_after_grab(&mut self) {
        self.pins_under_menu(false);
        self.watch_keyboard_return();
        self.pins_let_go();
    }

    /// The keyboard should come back to the wanted field by itself; if not, it has lost it.
    fn watch_keyboard_return(&mut self) {
        let Some(id) = self.pins.focus.wanted() else {
            return;
        };
        self.after(BACK_PATIENCE, move |state| {
            if state.pins.focus.wanted() == Some(id)
                && state.pins.focus.has() != Some(id)
                && state.surfaces.grab.is_empty()
            {
                state.lose_keyboard(id);
            }
        });
    }

    /// Someone waits to send keys: they must not reach a field.
    pub(super) fn pins_let_go(&mut self) {
        if self.lending.is_wanted()
            && self.surfaces.grab.is_empty()
            && self.pins.focus.has().is_some()
        {
            self.return_pin_focus();
        }
    }

    /// Gives the keyboard to the window that had it before a field took it.
    fn return_pin_focus(&mut self) {
        let Some(id) = self.pins.focus.wanted() else {
            return;
        };
        if self.pins.focus.has() != Some(id) {
            self.lose_keyboard(id);
            return;
        }
        let window = self
            .shared
            .front
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .current(Instant::now());
        if window.is_some_and(|w| self.windows.activate(w.id)) {
            self.after(AWAY_PATIENCE, move |state| {
                if state.pins.focus.has() == Some(id) {
                    state.remap_pin(id);
                }
            });
        } else {
            self.remap_pin(id);
        }
    }

    /// With no window to activate, new surfaces are the way to let go of the keyboard.
    fn remap_pin(&mut self, id: u64) {
        if let Some(i) = self.pins.find(id) {
            self.drop_pane(i);
        }
        self.lose_keyboard(id);
        self.sync_pin(id);
    }

    pub(super) fn pin_key(&mut self, event: &XkbKey) {
        let Some(id) = self.pins.focus.has() else {
            return;
        };
        let repeat = self.pins.keys.contains(&event.raw_code);
        if !repeat {
            self.pins.keys.push(event.raw_code);
        }
        let key = window_key(
            &Press {
                code: event.raw_code,
                keysym: event.keysym,
                text: event.utf8.as_deref(),
                mods: self.input.mods,
            },
            repeat,
        );
        if let Some(key) = key {
            self.post_pin(id, PinnedEvent::Key(key));
        }
    }

    pub(super) fn pin_key_up(&mut self, code: u32) {
        self.pins.keys.retain(|k| *k != code);
    }

    // ---- mouse ----

    fn pin_out(&mut self, id: u64, out: Out) {
        match out {
            Out::Mouse(mouse) => {
                let at = self.events.now();
                self.post(PlatformEvent::Ui {
                    event: UiEvent::PinnedMouse {
                        id: FieldId(id),
                        mouse,
                    },
                    at,
                });
            }
            Out::Unpin => self.post_pin(id, PinnedEvent::Unpin),
            Out::Move(to) => self.drag_pin(id, to),
            Out::Dropped => self.pin_dropped(id),
        }
    }

    /// Moves the dragged field, held inside the work area of the monitor the mouse is on.
    fn drag_pin(&mut self, id: u64, to: Point) {
        let layout = self.shared.layout();
        let cursor = self.shared.pointer().last.unwrap_or(to);
        let Some(monitor) = layout
            .to_local(cursor)
            .and_then(|(m, ..)| layout.monitors().into_iter().find(|i| i.id == m))
        else {
            return;
        };
        if let Some(pin) = self.shared.pins().fields.get_mut(&id) {
            let size = (pin.width as f32, pin.height as f32);
            pin.pos = keep_inside(to, size, monitor.work_area);
        }
        if let Some(i) = self.pins.find(id) {
            self.draw_pin(i);
        }
    }

    /// A drag ended: the field moves to the surfaces of its monitor, and the core learns where
    /// it is.
    fn pin_dropped(&mut self, id: u64) {
        let Some(rect) = self.pin_rect(id) else {
            return;
        };
        let Some(monitor) = self.monitor_of(rect) else {
            return;
        };
        let focused = self.pins.focus.wanted() == Some(id);
        self.sync_pin(id);
        if focused {
            self.watch_keyboard_return();
        }
        self.post_pin(
            id,
            PinnedEvent::Moved {
                pos: Point::new(rect.x, rect.y),
                monitor: monitor.0.to_string(),
            },
        );
    }

    /// The button is no longer held, whatever happened to the field.
    fn end_pin_press(&mut self) {
        let dragging = self.pins.mouse.dragging();
        let out = self.pins.mouse.reset();
        if let Some(id) = self.pins.pressed.take() {
            if let Some(out) = out {
                self.pin_out(id, out);
            }
            if dragging {
                self.pin_dropped(id);
            }
        }
    }

    /// Scrolls a text selection held beside the field on for as long as it stays there.
    fn scroll_pin_selection(&mut self) {
        let Some(id) = self.pins.pressed else {
            return;
        };
        let at_edge = self
            .shared
            .pins()
            .fields
            .get(&id)
            .is_some_and(|p| self.pins.mouse.at_text_edge(&p.regions));
        if self.pins.scrolling || !at_edge {
            return;
        }
        self.pins.scrolling = true;
        self.after(EDGE_SCROLL, move |state| {
            state.pins.scrolling = false;
            let out = state
                .shared
                .pins()
                .fields
                .get(&id)
                .and_then(|p| state.pins.mouse.edge_step(&p.regions));
            if let Some(out) = out {
                state.pin_out(id, out);
            }
            state.scroll_pin_selection();
        });
    }

    /// Whether the event was for a pinned field; then it is handled here.
    pub(super) fn pin_pointer(&mut self, event: &PointerEvent) -> bool {
        let Some(id) = self.pins.of_surface(&event.surface) else {
            return false;
        };
        let Some(monitor) = self.pins.find(id).map(|i| self.pins.list[i].cover.monitor) else {
            return true;
        };
        let (x, y) = event.position;
        let layout = self.shared.layout();
        // Past the monitor's edge (a held button) the point belongs to the neighbour.
        let Some(position) = layout.from_logical(monitor, x, y) else {
            return true;
        };
        if matches!(event.kind, PointerEventKind::Leave { .. }) {
            self.shared.pointer().position = None;
            if let Some(out) = self.pins.mouse.leave() {
                self.pin_out(id, out);
            }
            return true;
        }
        {
            let mut pointer = self.shared.pointer();
            pointer.position = Some(position);
            pointer.last = Some(position);
        }
        let Some(rect) = self.pin_rect(id) else {
            return true;
        };
        let Some(regions) = self.shared.pins().fields.get(&id).map(|p| p.regions) else {
            return true;
        };
        let at = At {
            cursor: position,
            origin: Point::new(rect.x, rect.y),
        };
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                if matches!(event.kind, PointerEventKind::Enter { .. }) {
                    self.mouse.shape = None;
                }
                for out in self.pins.mouse.motion(&regions, at) {
                    self.pin_out(id, out);
                }
                self.scroll_pin_selection();
                let shape = self.pins.mouse.shape(&regions, at);
                self.apply_cursor(shape);
            }
            PointerEventKind::Press { button: LEFT, .. } => {
                self.pins.pressed = Some(id);
                self.focus_pin(id);
                let scale = layout.at_point(position).map_or(1.0, |m| m.dpi_scale.0);
                let mods = (self.input.mods.alt, self.input.mods.shift);
                let out = self.pins.mouse.down(
                    &regions,
                    at,
                    mods,
                    Instant::now(),
                    DOUBLE_CLICK_PX * scale.max(1.0),
                );
                if let Some(out) = out {
                    self.pin_out(id, out);
                }
            }
            PointerEventKind::Release { button: LEFT, .. } => {
                let out = self.pins.mouse.up(&regions, at);
                self.pins.pressed = None;
                for out in out {
                    self.pin_out(id, out);
                }
                self.apply_cursor(Shape::Arrow);
            }
            _ => {}
        }
        true
    }
}

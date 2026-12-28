//! The grab: when it exists, what its keyboard events become, and the order of the events haven
//! posts.

use std::sync::{PoisonError, mpsc};
use std::time::{Duration, Instant};

use haven_api::{
    HotkeyBinding, HotkeyEvent, Key, KeyEvent, MenuId, Mods, PlatformEvent, Point, PointerDelta,
    Stamp, Vector,
};
use smithay_client_toolkit::reexports::client::protocol::wl_keyboard::WlKeyboard;
use smithay_client_toolkit::reexports::client::protocol::wl_pointer::WlPointer;
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::seat::keyboard::{
    KeyEvent as XkbKey, KeyboardHandler, Keysym, Modifiers, RawModifiers,
};
use smithay_client_toolkit::reexports::protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_v1::ZwpRelativePointerV1;
use smithay_client_toolkit::seat::pointer::{ThemeSpec, ThemedPointer};
use smithay_client_toolkit::seat::relative_pointer::{RelativeMotionEvent, RelativePointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::KeyboardInteractivity;
use smithay_client_toolkit::{delegate_keyboard, delegate_relative_pointer, delegate_seat};

use super::State;
use crate::claims::{Claims, Edge};
use crate::keys::{Keyboard, Press};

/// Pointer movement is gathered this long.
const COALESCE: Duration = Duration::from_millis(2);
/// The longest a press or a query waits to learn where the mouse is.
const ENTER_WAIT: Duration = Duration::from_millis(50);
/// A press with no menu after it gives the keyboard back after this long.
const PROVISIONAL: Duration = Duration::from_millis(250);
/// The keyboard may move between the covers of two monitors.
const FOCUS_SETTLE: Duration = Duration::from_millis(60);

#[derive(Default)]
pub(super) struct Input {
    pub claims: Claims,
    pub keys: Keyboard,
    pub chords: Vec<HotkeyBinding>,
    pub mods: Mods,
    keyboard: Option<WlKeyboard>,
    pub pointer: Option<ThemedPointer>,
    /// The grab has the keyboard, on one of its covers.
    focused: bool,
    /// Where movement is counted from while the feed is on.
    base: Option<Point>,
    moved: Vector,
    /// How far the mouse itself went in the same time, also where the cursor could not follow.
    pushed: Vector,
    relative: Option<ZwpRelativePointerV1>,
    flushing: bool,
    pub cursor_hidden: bool,
    queries: Vec<mpsc::Sender<Option<Point>>>,
    /// Outdates the timers of earlier presses and queries.
    presses: u64,
    queried: u64,
}

impl State {
    pub(super) fn post(&mut self, event: PlatformEvent) {
        self.flush_movement();
        self.events.post(event);
    }

    fn post_edges(&mut self, edges: impl IntoIterator<Item = Edge>) {
        for (menu, edge, at) in edges {
            self.post(PlatformEvent::Hotkey(HotkeyEvent { menu, edge, at }));
        }
    }

    /// The key a release makes: a tap of a lone modifier.
    fn post_key(&mut self, key: Option<Key>) {
        if let Some(key) = key {
            let at = self.events.now();
            self.post(PlatformEvent::Key(KeyEvent {
                key,
                at,
                repeat: false,
                shift: false,
            }));
        }
    }

    /// Creates or destroys the grab as the claims say.
    pub(super) fn reconcile(&mut self) {
        let claims = &mut self.input.claims;
        // A real claim ends the provisional one.
        let real = Claims {
            provisional: false,
            ..*claims
        };
        if real.wants_grab() {
            claims.provisional = false;
        }
        let wanted = claims.wants_grab();
        // While the keyboard is lent the grab has to wait.
        if wanted
            && self.surfaces.grab.is_empty()
            && !self.lending.is_lent()
            // With every monitor asleep there is nothing to cover.
            && !self.shared.layout().monitors().is_empty()
        {
            // Before the window in front learns that it lost the focus.
            self.shared
                .front
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .grab();
            self.pins_under_menu(true);
            self.surfaces.grab = self.covers(KeyboardInteractivity::Exclusive);
            self.update_panel_input();
        } else if !wanted && !self.surfaces.grab.is_empty() {
            self.drop_grab();
        }
    }

    fn drop_grab(&mut self) {
        self.flush_movement();
        // Its release would go elsewhere.
        self.end_hub_press();
        self.surfaces.grab.clear();
        self.lending.returned = true;
        self.input.focused = false;
        self.input.keys.leave();
        self.input.mods = Mods::default();
        self.shared.pointer().position = None;
        self.shared
            .front
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .release(Instant::now());
        self.update_panel_input();
        self.lend();
        self.pins_after_grab();
        self.front_let_go();
    }

    /// The monitors changed: the grab has to cover the new ones.
    pub(super) fn rebuild_grab(&mut self) {
        self.drop_picture();
        if !self.surfaces.grab.is_empty() {
            if self.shared.layout().monitors().is_empty() {
                self.drop_grab();
            } else {
                self.end_hub_press();
                self.surfaces.grab = self.covers(KeyboardInteractivity::Exclusive);
            }
        }
        self.draw();
    }

    /// The compositor took the grab away.
    pub(super) fn grab_closed(&mut self) {
        // The loss is told first, so that a press on the player ends with nothing to act on.
        let held = self.mouse.hub.end();
        self.drop_grab();
        self.input.claims = Claims::default();
        let at = self.events.now();
        self.post(PlatformEvent::FocusLost(at));
        if let Some(input) = held {
            self.post(PlatformEvent::HubMouse { input, at });
        }
    }

    pub(super) fn press(&mut self, menu: MenuId, at: Stamp) {
        let chord = self
            .input
            .chords
            .iter()
            .find(|b| b.menu == menu)
            .map(|b| b.hotkey.clone());
        self.input.keys.set_chord(chord);
        self.measure_areas();
        self.surfaces.expect_frame();
        let owed = self.presses.hold(menu, at);
        self.post_edges(owed);
        self.input.presses += 1;
        let press = self.input.presses;
        if self.surfaces.grab.is_empty() {
            self.input.claims.provisional = true;
            self.reconcile();
            self.after(PROVISIONAL, move |state| {
                if state.input.presses == press {
                    state.input.claims.provisional = false;
                    state.reconcile();
                }
            });
        }
        if self.shared.pointer().position.is_some() {
            self.deliver_press();
        } else {
            self.after(ENTER_WAIT, move |state| {
                if state.input.presses == press {
                    state.deliver_press();
                }
            });
        }
    }

    pub(super) fn deliver_press(&mut self) {
        let edges = self.presses.flush();
        self.post_edges(edges);
    }

    pub(super) fn release(&mut self, menu: MenuId, at: Stamp) {
        let edge = self.presses.release(menu, at);
        self.post_edges(edge);
    }

    /// The pointer feed goes on or off.
    pub(super) fn feed(&mut self, on: bool) {
        self.flush_movement();
        self.input.claims.pointer = on;
        let (handed, position) = {
            let mut pointer = self.shared.pointer();
            (pointer.handed.take(), pointer.position)
        };
        self.input.base = if on { handed.or(position) } else { None };
        self.reconcile();
        if on && let Some(position) = position {
            self.moved_to(position);
        }
    }

    pub(super) fn moved_to(&mut self, position: Point) {
        {
            let mut pointer = self.shared.pointer();
            pointer.position = Some(position);
            pointer.last = Some(position);
        }
        if !self.input.claims.pointer {
            return;
        }
        if let Some(base) = self.input.base.replace(position) {
            self.input.moved = self.input.moved + (position - base);
            self.flush_soon();
        }
    }

    fn flush_soon(&mut self) {
        let gathered = self.input.moved != Vector::default() || self.input.pushed != Vector::default();
        if gathered && !self.input.flushing {
            self.input.flushing = true;
            self.after(COALESCE, |state| {
                state.input.flushing = false;
                state.flush_movement();
            });
        }
    }

    fn flush_movement(&mut self) {
        let moved = std::mem::take(&mut self.input.moved);
        let pushed = std::mem::take(&mut self.input.pushed);
        let mut delta = moved;
        // At the edge of the screen the cursor stops, but the hand goes on.
        let position = self.shared.pointer().position;
        if pushed != Vector::default()
            && let Some(position) = position
        {
            let held = self.shared.layout().held_back(position, pushed);
            if held.dx != 0.0 {
                delta.dx = held.dx;
            }
            if held.dy != 0.0 {
                delta.dy = held.dy;
            }
        }
        if delta != Vector::default() {
            let at = self.events.now();
            self.events
                .post(PlatformEvent::Pointer(PointerDelta { delta, at }));
        }
    }

    /// Where the mouse is, asked while nothing of haven's may be under it.
    pub(super) fn query(&mut self, answer: mpsc::Sender<Option<Point>>) {
        let known = self.shared.pointer().position;
        if known.is_some() {
            let _ = answer.send(known);
            return;
        }
        self.input.queries.push(answer);
        if self.surfaces.grab.is_empty() && self.surfaces.probe.is_empty() {
            self.surfaces.probe = self.covers(KeyboardInteractivity::None);
        }
        self.input.queried += 1;
        let query = self.input.queried;
        self.after(ENTER_WAIT, move |state| {
            if state.input.queried == query {
                state.answer(None);
            }
        });
    }

    pub(super) fn answer(&mut self, position: Option<Point>) {
        for query in self.input.queries.drain(..) {
            let _ = query.send(position);
        }
        self.surfaces.probe.clear();
    }

    fn is_grab(&self, surface: &WlSurface) -> bool {
        self.surfaces
            .grab
            .iter()
            .any(|c| c.layer.wl_surface() == surface)
    }

    fn key_down(&mut self, event: &XkbKey) {
        if !self.input.focused {
            self.pin_key(event);
            return;
        }
        let at = self.events.now();
        let press = Press {
            code: event.raw_code,
            keysym: event.keysym,
            text: event.utf8.as_deref(),
            mods: self.input.mods,
        };
        if let Some(event) = self.input.keys.event(&press, at) {
            self.post(PlatformEvent::Key(event));
        }
    }
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.input.keyboard.is_none() {
            let keyboard = self.seats.get_keyboard_with_repeat(
                qh,
                &seat,
                None,
                self.loop_handle.clone(),
                Box::new(|state: &mut Self, _, event| state.key_down(&event)),
            );
            match keyboard {
                Ok(keyboard) => self.input.keyboard = Some(keyboard),
                Err(e) => tracing::error!("cannot read the keyboard: {e}"),
            }
        }
        if capability == Capability::Pointer && self.input.pointer.is_none() {
            let cursor = self.compositor.create_surface(qh);
            let pointer = self.seats.get_pointer_with_theme(
                qh,
                &seat,
                self.shm.wl_shm(),
                cursor,
                ThemeSpec::System,
            );
            match pointer {
                Ok(pointer) => {
                    // Without it the menu's pointer stops at the edge of the screen.
                    match self.relative.get_relative_pointer(pointer.pointer(), qh) {
                        Ok(relative) => self.input.relative = Some(relative),
                        Err(e) => tracing::debug!("no movement past the screen's edge: {e}"),
                    }
                    self.input.pointer = Some(pointer);
                }
                Err(e) => tracing::error!("cannot read the mouse: {e}"),
            }
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard
            && let Some(keyboard) = self.input.keyboard.take()
        {
            keyboard.release();
        }
        if capability == Capability::Pointer {
            self.end_hub_press();
            if let Some(relative) = self.input.relative.take() {
                relative.destroy();
            }
            self.input.pointer = None;
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
}

impl KeyboardHandler for State {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        surface: &WlSurface,
        _: u32,
        raw: &[u32],
        _: &[Keysym],
    ) {
        if self.is_grab(surface) {
            self.input.focused = true;
            self.input.keys.enter(raw);
        } else {
            self.pin_keyboard_enter(surface);
        }
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        surface: &WlSurface,
        _: u32,
    ) {
        // A surface haven has destroyed is in no list any more: that loss is its own doing.
        if !self.is_grab(surface) {
            self.pin_keyboard_leave(surface);
            return;
        }
        self.input.focused = false;
        self.input.keys.leave();
        self.after(FOCUS_SETTLE, |state| {
            if !state.input.focused && !state.surfaces.grab.is_empty() {
                let at = state.events.now();
                state.post(PlatformEvent::FocusLost(at));
            }
        });
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: u32,
        event: XkbKey,
    ) {
        self.key_down(&event);
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: u32,
        event: XkbKey,
    ) {
        self.key_down(&event);
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: u32,
        event: XkbKey,
    ) {
        if self.input.focused {
            let key = self.input.keys.up(event.raw_code, event.keysym);
            self.post_key(key);
        } else {
            self.pin_key_up(event.raw_code);
        }
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.input.mods = Mods {
            shift: modifiers.shift,
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            win: modifiers.logo,
        };
    }
}

impl RelativePointerHandler for State {
    fn relative_pointer_motion(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &ZwpRelativePointerV1,
        _: &WlPointer,
        event: RelativeMotionEvent,
    ) {
        let Some(position) = self.shared.pointer().position else {
            return;
        };
        if !self.input.claims.pointer {
            return;
        }
        let scale = self.shared.layout().at_point(position).map_or(1.0, |m| m.dpi_scale.0);
        let by = Vector::new(event.delta.0 as f32 * scale, event.delta.1 as f32 * scale);
        self.input.pushed = self.input.pushed + by;
        self.flush_soon();
    }
}

delegate_seat!(State);
delegate_relative_pointer!(State);
delegate_keyboard!(State);

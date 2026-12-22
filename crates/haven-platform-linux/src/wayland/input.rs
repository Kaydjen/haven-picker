//! The grab: when it exists, what its keyboard and mouse events become, and the order of the
//! events haven posts.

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
use smithay_client_toolkit::seat::pointer::{
    CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::KeyboardInteractivity;
use smithay_client_toolkit::{delegate_keyboard, delegate_pointer, delegate_seat};

use super::State;
use crate::claims::{Claims, Edge, MouseMode};
use crate::keys::{Keyboard, Press};

/// The left button (`BTN_LEFT`).
const LEFT: u32 = 0x110;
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
    mods: Mods,
    keyboard: Option<WlKeyboard>,
    pointer: Option<ThemedPointer>,
    /// The grab has the keyboard, on one of its covers.
    focused: bool,
    /// Where movement is counted from while the feed is on.
    base: Option<Point>,
    moved: Vector,
    flushing: bool,
    cursor_hidden: bool,
    queries: Vec<mpsc::Sender<Option<Point>>>,
    /// Outdates the timers of earlier presses and queries.
    presses: u64,
    queried: u64,
}

impl State {
    fn post(&mut self, event: PlatformEvent) {
        self.flush_movement();
        self.events.post(event);
    }

    fn post_edges(&mut self, edges: impl IntoIterator<Item = Edge>) {
        for (menu, edge, at) in edges {
            self.post(PlatformEvent::Hotkey(HotkeyEvent { menu, edge, at }));
        }
    }

    fn post_key(&mut self, key: Option<Key>) {
        if let Some(key) = key {
            let at = self.events.now();
            self.post(PlatformEvent::Key(KeyEvent { key, at }));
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
        if wanted && self.surfaces.grab.is_empty() {
            // Before the window in front learns that it lost the focus.
            self.shared
                .front
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .grab();
            self.surfaces.grab = self.covers(KeyboardInteractivity::Exclusive);
        } else if !wanted && !self.surfaces.grab.is_empty() {
            self.drop_grab();
        }
    }

    fn drop_grab(&mut self) {
        self.flush_movement();
        self.surfaces.grab.clear();
        self.input.focused = false;
        self.input.keys.leave();
        self.input.mods = Mods::default();
        self.shared.pointer().position = None;
        self.shared
            .front
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .release(Instant::now());
    }

    /// The monitors changed: the grab has to cover the new ones.
    pub(super) fn rebuild_grab(&mut self) {
        self.drop_picture();
        if !self.surfaces.grab.is_empty() {
            self.surfaces.grab = self.covers(KeyboardInteractivity::Exclusive);
        }
        self.draw();
    }

    /// The compositor took the grab away.
    pub(super) fn grab_closed(&mut self) {
        self.drop_grab();
        self.input.claims = Claims::default();
        let at = self.events.now();
        self.post(PlatformEvent::FocusLost(at));
    }

    pub(super) fn press(&mut self, menu: MenuId, at: Stamp) {
        let chord = self
            .input
            .chords
            .iter()
            .find(|b| b.menu == menu)
            .map(|b| b.hotkey.clone());
        self.input.keys.set_chord(chord);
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

    fn deliver_press(&mut self) {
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

    fn moved_to(&mut self, position: Point) {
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
            if !self.input.flushing && self.input.moved != Vector::default() {
                self.input.flushing = true;
                self.after(COALESCE, |state| {
                    state.input.flushing = false;
                    state.flush_movement();
                });
            }
        }
    }

    fn flush_movement(&mut self) {
        let delta = std::mem::take(&mut self.input.moved);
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

    fn answer(&mut self, position: Option<Point>) {
        for query in self.input.queries.drain(..) {
            let _ = query.send(position);
        }
        self.surfaces.probe.clear();
    }

    pub(super) fn hide_cursor(&mut self, hidden: bool) {
        self.input.cursor_hidden = hidden;
        self.apply_cursor();
    }

    /// Only works while the pointer is over a surface of haven's, which is the only time it
    /// matters; the compositor forgets it with the surface.
    fn apply_cursor(&self) {
        let Some(pointer) = &self.input.pointer else {
            return;
        };
        let result = if self.input.cursor_hidden {
            pointer.hide_cursor()
        } else {
            pointer.set_cursor(&self.conn, CursorIcon::Default)
        };
        if let Err(e) = result {
            tracing::debug!("cursor: {e}");
        }
    }

    fn cover_under(&self, surface: &WlSurface) -> Option<(haven_api::MonitorId, bool)> {
        let is = |c: &&super::surfaces::Cover| c.layer.wl_surface() == surface;
        self.surfaces
            .grab
            .iter()
            .find(is)
            .map(|c| (c.monitor, true))
            .or_else(|| {
                self.surfaces
                    .probe
                    .iter()
                    .find(is)
                    .map(|c| (c.monitor, false))
            })
    }

    fn is_grab(&self, surface: &WlSurface) -> bool {
        self.cover_under(surface).is_some_and(|(_, grab)| grab)
    }

    fn key_down(&mut self, event: &XkbKey) {
        if !self.input.focused {
            return;
        }
        let key = self.input.keys.down(&Press {
            code: event.raw_code,
            keysym: event.keysym,
            text: event.utf8.as_deref(),
            mods: self.input.mods,
        });
        self.post_key(key);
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
                Ok(pointer) => self.input.pointer = Some(pointer),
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

impl PointerHandler for State {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            let Some((monitor, grab)) = self.cover_under(&event.surface) else {
                continue;
            };
            let (x, y) = event.position;
            let position = self.shared.layout().to_physical(monitor, x, y);
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    let Some(position) = position else { continue };
                    self.apply_cursor();
                    if grab {
                        self.moved_to(position);
                        self.deliver_press();
                    } else {
                        self.shared.pointer().last = Some(position);
                    }
                    self.answer(Some(position));
                }
                PointerEventKind::Motion { .. } if grab => {
                    if let Some(position) = position {
                        self.moved_to(position);
                    }
                }
                PointerEventKind::Press { button: LEFT, .. } if grab => {
                    let on_panel = position.is_some_and(|p| self.surfaces.scene.panel_contains(p));
                    // Clicks on the panel and outside of it get their events here.
                    if self.input.claims.mouse == MouseMode::Armed && !on_panel {
                        let at = self.events.now();
                        self.post(PlatformEvent::MouseClick(at));
                    }
                }
                _ => {}
            }
        }
    }
}

delegate_seat!(State);
delegate_keyboard!(State);
delegate_pointer!(State);

//! The mouse on haven's surfaces: the grab, the probe and, without a grab, the panel alone.

use std::sync::PoisonError;
use std::time::Instant;

use haven_api::{HubMouse, MonitorId, PlatformEvent, Point, UiEvent};
use smithay_client_toolkit::delegate_pointer;
use smithay_client_toolkit::reexports::client::protocol::wl_pointer::WlPointer;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::seat::pointer::{
    CursorIcon, PointerEvent, PointerEventKind, PointerHandler,
};
use smithay_client_toolkit::shell::WaylandSurface;

use super::State;
use crate::claims::MouseMode;
use crate::hubmouse::{HubButtons, LEFT, Report};
use crate::panel::{At, EDGE_SCROLL, HitRegion, Modifiers, Out, Panel, Shape, keep_inside};
use crate::scene::PANEL;

#[derive(Default)]
pub(super) struct Mouse {
    pub panel: Panel,
    pub hub: HubButtons,
    /// The cursor last asked for; unknown after the pointer enters a surface.
    pub shape: Option<Shape>,
    /// The scrolling of a held text selection is running.
    scrolling: bool,
}

/// What a surface under the pointer is for.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Grab,
    Probe,
    Picture,
}

impl State {
    pub(super) fn regions(&mut self, regions: Vec<HitRegion>) {
        self.mouse.panel.set_regions(regions);
        self.update_panel_input();
    }

    /// The scene changed: a panel that is gone forgets the mouse.
    pub(super) fn panel_scene_changed(&mut self) {
        if !self.surfaces.scene.slots[PANEL].visible {
            self.mouse.panel.reset();
        }
    }

    pub(super) fn hide_cursor(&mut self, hidden: bool) {
        self.input.cursor_hidden = hidden;
        self.mouse.shape = None;
        self.apply_cursor(Shape::Arrow);
    }

    /// Only works while the pointer is over a surface of haven's, which is the only time it
    /// matters; the compositor forgets it with the surface.
    pub(super) fn apply_cursor(&mut self, shape: Shape) {
        let Some(pointer) = &self.input.pointer else {
            return;
        };
        if self.mouse.shape == Some(shape) {
            return;
        }
        let result = if self.input.cursor_hidden {
            pointer.hide_cursor()
        } else {
            let icon = match shape {
                Shape::Arrow => CursorIcon::Default,
                Shape::Text => CursorIcon::Text,
            };
            pointer.set_cursor(&self.conn, icon)
        };
        match result {
            Ok(()) => self.mouse.shape = Some(shape),
            Err(e) => tracing::debug!("cursor: {e}"),
        }
    }

    fn role(&self, surface: &WlSurface) -> Option<(MonitorId, Role)> {
        let is = |c: &&super::surfaces::Cover| c.layer.wl_surface() == surface;
        let surfaces = &self.surfaces;
        let find = |covers: &[super::surfaces::Cover], role| {
            covers.iter().find(is).map(|c| (c.monitor, role))
        };
        find(&surfaces.grab, Role::Grab)
            .or_else(|| find(&surfaces.probe, Role::Probe))
            .or_else(|| {
                surfaces
                    .picture_cover()
                    .filter(is)
                    .map(|c| (c.monitor, Role::Picture))
            })
    }

    fn at(&self, cursor: Point) -> At {
        let panel = self.surfaces.scene.panel_rect();
        At {
            cursor,
            origin: Point::new(panel.x, panel.y),
        }
    }

    fn over_panel(&self, p: Point) -> bool {
        self.mouse.panel.takes_mouse() && self.surfaces.scene.panel_contains(p)
    }

    fn modifiers(&self) -> Modifiers {
        let mods = self.input.mods;
        Modifiers {
            shift: mods.shift,
            ctrl: mods.ctrl,
            alt: mods.alt,
        }
    }

    fn act(&mut self, out: Option<Out>) {
        match out {
            Some(Out::Ui(event)) => self.post_ui(event),
            Some(Out::Scroll(lines)) => {
                let at = self.events.now();
                self.post(PlatformEvent::ListScroll { lines, at });
            }
            Some(Out::Move(to)) => self.drag_panel(to),
            None => {}
        }
    }

    fn post_hub(&mut self, input: HubMouse) {
        let at = self.events.now();
        self.post(PlatformEvent::HubMouse { input, at });
    }

    /// Ends a press on the player, if one is owed its release.
    pub(super) fn end_hub_press(&mut self) {
        if let Some(input) = self.mouse.hub.end() {
            self.post_hub(input);
        }
    }

    fn post_ui(&mut self, event: UiEvent) {
        let at = self.events.now();
        self.post(PlatformEvent::Ui { event, at });
    }

    /// Moves the panel to `to`, held inside the monitor the mouse is on.
    fn drag_panel(&mut self, to: Point) {
        let layout = self.shared.layout();
        let cursor = self.shared.pointer().last.unwrap_or(to);
        let Some(monitor) = layout
            .to_local(cursor)
            .and_then(|(id, ..)| layout.monitors().into_iter().find(|m| m.id == id))
        else {
            return;
        };
        let panel = self.surfaces.scene.panel_rect();
        let pos = keep_inside(to, (panel.w, panel.h), monitor.work_area);
        if (pos.x, pos.y) == (panel.x, panel.y) {
            return;
        }
        let (x, y) = (pos.x as i32, pos.y as i32);
        self.shared.scene().drag_to(x, y);
        self.surfaces.scene.drag_to(x, y);
        self.move_panel();
        self.post_ui(UiEvent::PanelMoved { pos });
    }

    /// A drag ended: a panel that is alone moves to the surfaces of the monitor it is on.
    fn drag_ended(&mut self) {
        let scene = &self.surfaces.scene;
        if scene.slots[..PANEL].iter().any(|s| s.visible) {
            return;
        }
        let panel = scene.panel_rect();
        let centre = Point::new(panel.x + panel.w / 2.0, panel.y + panel.h / 2.0);
        let Some((monitor, ..)) = self.shared.layout().to_local(centre) else {
            return;
        };
        if scene.monitor == Some(monitor) {
            return;
        }
        self.shared.scene().monitor = Some(monitor);
        self.surfaces.scene.monitor = Some(monitor);
        self.draw();
    }

    /// Scrolls a text selection held beside the field on for as long as it stays there.
    fn scroll_selection(&mut self) {
        if self.mouse.scrolling || !self.mouse.panel.at_text_edge() {
            return;
        }
        self.mouse.scrolling = true;
        self.after(EDGE_SCROLL, |state| {
            state.mouse.scrolling = false;
            let out = state.mouse.panel.edge_step();
            state.act(out);
            state.scroll_selection();
        });
    }

    /// The pointer is at `position` over a grab or over the panel's own surface.
    fn pointed(&mut self, position: Point) {
        let out = self.mouse.panel.motion(self.at(position));
        self.act(out);
        self.scroll_selection();
        let over = self.over_panel(position);
        let out = self.mouse.panel.hover(over);
        self.act(out);
        let shape = if over {
            self.mouse.panel.shape(self.at(position))
        } else {
            Shape::Arrow
        };
        self.apply_cursor(shape);
    }

    fn button_down(&mut self, button: u32, position: Point) {
        if self.over_panel(position) {
            if button == LEFT {
                let scale = self
                    .shared
                    .layout()
                    .at_point(position)
                    .map_or(1.0, |m| m.dpi_scale.0);
                let (at, mods) = (self.at(position), self.modifiers());
                let out = self.mouse.panel.down(at, mods, Instant::now(), scale);
                self.act(out);
            }
            return;
        }
        if button == LEFT
            && self.surfaces.scene.slots[PANEL].visible
            && let Some(card) = self.mouse.panel.dismissed_by_outside_click()
        {
            self.post_ui(UiEvent::CardDismissed { card });
        }
        let at = self.events.now();
        match self.mouse.hub.press(self.input.claims.mouse, button) {
            Some(Report::Click) => self.post(PlatformEvent::MouseClick(at)),
            Some(Report::Outside) => self.post(PlatformEvent::OutsideClick(at)),
            Some(Report::Hub(input)) => self.post(PlatformEvent::HubMouse { input, at }),
            Some(Report::Side { forward }) => {
                self.post(PlatformEvent::SideButton { forward, at });
            }
            None => {}
        }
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
            // Before anything looks at the surface: the release of a press on the player counts
            // wherever it comes, and after a leave with the button held none comes.
            // A new left press also ends an earlier one whose release never came.
            if matches!(
                event.kind,
                PointerEventKind::Press { button: LEFT, .. }
                    | PointerEventKind::Release { button: LEFT, .. }
                    | PointerEventKind::Leave { .. }
            ) {
                self.end_hub_press();
            }
            if self.pin_pointer(event) {
                continue;
            }
            let Some((monitor, role)) = self.role(&event.surface) else {
                continue;
            };
            let (x, y) = event.position;
            let Some(position) = self.shared.layout().to_physical(monitor, x, y) else {
                continue;
            };
            if role == Role::Probe {
                if matches!(event.kind, PointerEventKind::Enter { .. }) {
                    self.mouse.shape = None;
                    self.apply_cursor(Shape::Arrow);
                    self.shared.pointer().last = Some(position);
                    self.answer(Some(position));
                }
                continue;
            }
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    self.mouse.shape = None;
                    self.moved_to(position);
                    self.deliver_press();
                    self.answer(Some(position));
                    self.pointed(position);
                }
                PointerEventKind::Motion { .. } => {
                    self.moved_to(position);
                    self.pointed(position);
                }
                // Also when a grab takes the pointer over: its enter tells the truth again.
                PointerEventKind::Leave { .. }
                    if role == Role::Picture && self.surfaces.grab.is_empty() =>
                {
                    self.shared
                        .pointer
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .position = None;
                    let out = self.mouse.panel.hover(false);
                    self.act(out);
                }
                PointerEventKind::Press { button, .. } => {
                    self.moved_to(position);
                    self.button_down(button, position);
                }
                PointerEventKind::Release { button: LEFT, .. } => {
                    let dragged = self.mouse.panel.dragging();
                    let (at, mods) = (self.at(position), self.modifiers());
                    let out = self.mouse.panel.up(at, mods);
                    self.act(out);
                    if dragged {
                        self.drag_ended();
                    }
                }
                PointerEventKind::Axis { vertical, .. } if self.over_panel(position) => {
                    let out = self.mouse.panel.wheel(
                        vertical.value120,
                        vertical.discrete,
                        vertical.absolute,
                    );
                    self.act(out);
                }
                PointerEventKind::Axis { vertical, .. }
                    if self.input.claims.mouse == MouseMode::Hub =>
                {
                    let input = self.mouse.hub.wheel(
                        vertical.value120,
                        vertical.discrete,
                        vertical.absolute,
                    );
                    if let Some(input) = input {
                        self.post_hub(input);
                    }
                    if vertical.stop {
                        self.mouse.hub.drop_wheel();
                    }
                }
                _ => {}
            }
        }
    }
}

delegate_pointer!(State);

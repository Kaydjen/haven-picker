//! The menu state machine (design 3.5): open, pointer, release, keys, nested levels, select,
//! close. Everything is an `impl State` block; effects go to `State::out`.

use std::sync::Arc;

use haven_api::config::{MAX_SUBMENU_DEPTH, PointerMode, Position};
use haven_api::{
    Builtin, ExclusiveMode, FilterMode, ForegroundInfo, FullscreenKind, HookCmd, HotkeyEdge,
    HotkeyEvent, Inject, InjectRequest, Key, KeyEvent, KeyName, LogLevel, MenuId, MonitorInfo,
    OverlayCmd, Placement, Point, PointerCmd, PointerDelta, SameHotkey, Stamp, ToastKind,
    ToastView, TypingMode, Vector,
};

use crate::geom::{choose_pointer_mode, pick_monitor};
use crate::msg::{Effect, SelectionDone};
use crate::resolve::{ResolvedAction, Wheel};
use crate::state::{MenuMode, State, TimerKind};

/// Text of the refusal for `keys` and `text` over an elevated window (design critic UIPI).
pub const ELEVATED_REFUSAL: &str = "cannot act on admin window";

/// One open wheel of the nested stack.
#[derive(Debug, Clone)]
pub(crate) struct Level {
    pub wheel: Arc<Wheel>,
    /// Point from which direction is measured (marking: reset at every push).
    pub origin: Point,
    pub centre: Point,
    /// Slot of this wheel that opened the next level.
    pub chosen: Option<usize>,
}

#[derive(Debug)]
pub(crate) struct Machine {
    pub mode: MenuMode,
    pub menu: Option<MenuId>,
    pub levels: Vec<Level>,
    /// The virtual pointer, integrated from deltas, starting at the anchor.
    pub p: Point,
    pub pressed_at: Stamp,
    pub moved: bool,
    pub hot: Option<usize>,
    /// A select was refused: nothing launches until the pointer re-enters the dead zone.
    pub latch: bool,
    /// After a push or pop, launch and push are blocked until this stamp.
    pub settle_until: Stamp,
    pub flash: Option<usize>,
    pub last_input: Stamp,
    pub blind: bool,
    pub elevated: bool,
    /// The hook may be armed here (not blind, not elevated, not over fullscreen without opt-in).
    pub typing_ok: bool,
    pub hook: Option<FilterMode>,
    pub pointer_mode: PointerMode,
    pub monitor: Option<MonitorInfo>,
    pub dpi: f32,
    pub fg: ForegroundInfo,
    pub toast: Option<ToastView>,
    pub shown_toasts: Vec<String>,
}

impl Default for Machine {
    fn default() -> Self {
        Self {
            mode: MenuMode::Closed,
            menu: None,
            levels: Vec::new(),
            p: Point::default(),
            pressed_at: Stamp(0),
            moved: false,
            hot: None,
            latch: false,
            settle_until: Stamp(0),
            flash: None,
            last_input: Stamp(0),
            blind: false,
            elevated: false,
            typing_ok: false,
            hook: None,
            pointer_mode: PointerMode::Cursor,
            monitor: None,
            dpi: 1.0,
            fg: ForegroundInfo::default(),
            toast: None,
            shown_toasts: Vec::new(),
        }
    }
}

impl State {
    pub(crate) fn active_wheel(&self) -> Option<Arc<Wheel>> {
        self.m.levels.last().map(|l| l.wheel.clone())
    }

    // ---- hotkeys ----

    pub(crate) fn on_hotkey(&mut self, e: &HotkeyEvent) {
        match e.edge {
            HotkeyEdge::Pressed => self.hotkey_pressed(&e.menu, e.at),
            HotkeyEdge::Released => self.hotkey_released(&e.menu, e.at),
        }
    }

    fn hotkey_pressed(&mut self, menu: &MenuId, at: Stamp) {
        match self.m.mode {
            MenuMode::Closed => self.open_menu(menu, at, true),
            // A hotkey during the flash is ignored (design 3.5).
            MenuMode::Closing => {}
            mode => {
                self.m.last_input = at;
                if self.m.menu.as_ref() == Some(menu) {
                    // Same menu: "press again closes", except while the key is still held.
                    if mode != MenuMode::Hold && self.config.tuning.same_hotkey == SameHotkey::Close
                    {
                        self.cancel_menu();
                    }
                } else {
                    self.cancel_menu();
                    self.open_menu(menu, at, true);
                }
            }
        }
    }

    fn hotkey_released(&mut self, menu: &MenuId, at: Stamp) {
        if self.m.mode != MenuMode::Hold || self.m.menu.as_ref() != Some(menu) {
            return;
        }
        self.m.last_input = at;
        let hot = self.m.hot;
        let wheel = self.active_wheel();
        let (Some(wheel), Some(i)) = (wheel, hot) else {
            // No slot under the pointer: a short press without movement is a tap.
            let tap =
                !self.m.moved && at.since(self.m.pressed_at) < u64::from(self.config.tuning.tap_ms);
            if tap {
                self.go_sticky();
            } else {
                self.cancel_menu();
            }
            return;
        };
        if wheel.slots[i].is_submenu() && wheel.slots[i].disabled.is_none() {
            // Release on a submenu: the child opens at the pointer and the gesture goes sticky.
            if self.push_level(i, at) {
                self.go_sticky();
            } else {
                self.cancel_menu();
            }
            return;
        }
        if self.select_slot(i, at) {
            // `back` and `search` do not close: the released gesture goes on as a tap menu.
            if self.m.mode == MenuMode::Hold {
                self.go_sticky();
            }
        } else {
            // Refused (dim slot, elevated, no selection): the menu stays as a tap menu.
            self.go_sticky();
        }
    }

    /// Hold turns into Sticky; in blind mode a tap menu would be an invisible trap, so cancel.
    fn go_sticky(&mut self) {
        if self.m.blind {
            self.cancel_menu();
        } else {
            self.m.mode = MenuMode::Sticky;
        }
    }

    // ---- open ----

    pub(crate) fn open_menu(&mut self, id: &MenuId, at: Stamp, via_hotkey: bool) {
        let Some(menu) = self.menus.get(id).cloned() else {
            self.log(LogLevel::Warn, "menu", format!("no such menu `{id}`"));
            return;
        };
        if let Some(reason) = &menu.disabled {
            self.toast(
                &format!("menu:{id}"),
                ToastKind::Warning,
                format!("menu `{id}` is disabled: {reason}"),
            );
            return;
        }
        let fg = self.context.foreground.clone().unwrap_or_default();
        let rule = self.app_rule(&fg.exe).cloned();
        let blind = fg.fullscreen == FullscreenKind::Exclusive
            && rule.as_ref().and_then(|r| r.exclusive) != Some(ExclusiveMode::Show);
        let elevated = fg.elevated;
        let hold = self.caps.hotkey_release && via_hotkey && !elevated;
        if blind && !hold {
            self.log(
                LogLevel::Info,
                "menu",
                "blind mode needs hotkey release; not opened",
            );
            return;
        }
        let typing_ok = !blind
            && !elevated
            && (fg.fullscreen == FullscreenKind::None
                || rule.as_ref().and_then(|r| r.typing) == Some(TypingMode::On))
            && rule.as_ref().and_then(|r| r.typing) != Some(TypingMode::Off);
        let cursor = if self.caps.cursor_position {
            self.context.cursor.take()
        } else {
            self.context.cursor = None;
            None
        };
        let monitor = pick_monitor(&self.monitors, cursor);
        let dpi = if monitor.dpi_scale.0 > 0.0 {
            monitor.dpi_scale.0
        } else {
            1.0
        };
        let want = match menu.position {
            Position::Cursor => cursor.unwrap_or_else(|| monitor.rect.centre()),
            Position::Centre => monitor.rect.centre(),
            Position::Fixed => {
                let f = menu
                    .fixed
                    .unwrap_or(haven_api::FixedPosition { x: 50.0, y: 50.0 });
                Point::new(
                    monitor.rect.x + monitor.rect.w * f.x / 100.0,
                    monitor.rect.y + monitor.rect.h * f.y / 100.0,
                )
            }
        };
        let radius = menu.wheel.radius() * dpi;
        let centre = monitor.work_area.clamp_centre(want, radius);
        let pointer_mode =
            choose_pointer_mode(&self.config.tuning, &self.caps, &fg, rule.as_ref(), blind);

        self.m = Machine {
            mode: if hold {
                MenuMode::Hold
            } else {
                MenuMode::Sticky
            },
            menu: Some(id.clone()),
            levels: vec![Level {
                wheel: menu.wheel.clone(),
                origin: centre,
                centre,
                chosen: None,
            }],
            p: centre,
            pressed_at: at,
            last_input: at,
            blind,
            elevated,
            typing_ok,
            pointer_mode,
            monitor: Some(monitor.clone()),
            dpi,
            fg,
            ..Machine::default()
        };
        if !blind {
            self.emit(Effect::Overlay(OverlayCmd::Show(Placement {
                monitor,
                centre,
                radius,
                level: 0,
            })));
        }
        self.emit(Effect::Pointer(PointerCmd::Start(pointer_mode)));
        self.set_timer(TimerKind::MaxOpen, self.config.tuning.max_open_ms);
    }

    // ---- pointer ----

    pub(crate) fn on_pointer(&mut self, d: &PointerDelta) {
        if self.m.mode == MenuMode::Closed {
            return;
        }
        self.m.last_input = d.at;
        if !matches!(self.m.mode, MenuMode::Hold | MenuMode::Sticky) {
            return;
        }
        let k = if self.m.pointer_mode == PointerMode::Raw {
            self.raw_scale
        } else {
            1.0
        };
        // The speed applies to every source (cursor, raw and edge-rule deltas alike).
        let k = k * self.config.tuning.pointer_speed;
        self.m.p = self.m.p + Vector::new(d.delta.dx * k, d.delta.dy * k);
        self.process_pointer(d.at);
    }

    fn process_pointer(&mut self, at: Stamp) {
        let t = &self.config.tuning;
        let dpi = self.m.dpi;
        let (dead, thresh) = (t.dead_zone * dpi, t.move_threshold * dpi);
        let launch_at = t.launch_at;
        let Some(wheel) = self.active_wheel() else {
            return;
        };
        // The dead zone wins when it reaches past the launch point.
        let launch = (wheel.launch_radius(launch_at) * dpi).max(dead);
        let v = self.m.p - self.origin();
        let dist = v.len();
        if dist > thresh {
            self.m.moved = true;
        }
        if dist < dead {
            self.m.latch = false;
            self.m.hot = None;
            return;
        }
        let hot = wheel.hit(v.angle_deg());
        self.m.hot = hot;
        let Some(i) = hot else { return };
        if dist < launch || self.m.latch || at < self.m.settle_until {
            return;
        }
        let slot = &wheel.slots[i];
        if slot.is_submenu() && slot.disabled.is_none() {
            // Marking: crossing the launch distance on a submenu opens it, in Hold too.
            self.push_level(i, at);
        } else if self.m.mode == MenuMode::Sticky {
            self.select_slot(i, at);
        }
    }

    // ---- levels ----

    /// Opens the child wheel of slot `idx` centred at the pointer. False when it cannot.
    fn push_level(&mut self, idx: usize, at: Stamp) -> bool {
        let Some(wheel) = self.active_wheel() else {
            return false;
        };
        let Some(ResolvedAction::Submenu(child)) = wheel.slots[idx].action.clone() else {
            return false;
        };
        if self.m.levels.len() >= MAX_SUBMENU_DEPTH {
            return false;
        }
        let monitor = self
            .m
            .monitor
            .clone()
            .unwrap_or_else(|| pick_monitor(&self.monitors, None));
        let radius = child.radius() * self.m.dpi;
        let centre = monitor.work_area.clamp_centre(self.m.p, radius);
        if let Some(l) = self.m.levels.last_mut() {
            l.chosen = Some(idx);
        }
        self.m.p = centre;
        self.m.levels.push(Level {
            wheel: child,
            origin: centre,
            centre,
            chosen: None,
        });
        self.m.hot = None;
        self.m.latch = false;
        self.m.settle_until = at.plus_ms(u64::from(self.config.tuning.settle_ms));
        let level = (self.m.levels.len() - 1) as u8;
        if !self.m.blind {
            self.emit(Effect::Overlay(OverlayCmd::Show(Placement {
                monitor,
                centre,
                radius,
                level,
            })));
        }
        true
    }

    /// Back one level; the pointer returns to where the parent wheel measures from.
    pub(crate) fn pop_level(&mut self, at: Stamp) {
        if self.m.levels.len() < 2 {
            return;
        }
        self.m.levels.pop();
        if let Some(l) = self.m.levels.last_mut() {
            l.chosen = None;
            self.m.p = l.origin;
        }
        self.m.hot = None;
        self.m.latch = false;
        self.m.settle_until = at.plus_ms(u64::from(self.config.tuning.settle_ms));
    }

    // ---- select ----

    fn refuse(&mut self, slot: &haven_api::SlotId, reason: String) {
        self.m.latch = true;
        self.toast(&format!("slot:{slot}"), ToastKind::Warning, reason);
    }

    fn needs_selection(&self, action: &ResolvedAction) -> bool {
        match action {
            ResolvedAction::Plugin { plugin, action, .. } => {
                self.plugin_needs_selection(plugin, action)
            }
            ResolvedAction::Chain(steps) => steps.iter().any(|s| self.needs_selection(s)),
            other => other.uses_selection_placeholder(),
        }
    }

    /// Activates slot `idx` of the active wheel: opens a submenu or selects a leaf.
    /// Returns false when the select was refused.
    pub(crate) fn activate_slot(&mut self, idx: usize, at: Stamp) -> bool {
        let Some(wheel) = self.active_wheel() else {
            return false;
        };
        let slot = &wheel.slots[idx];
        if slot.is_submenu() && slot.disabled.is_none() {
            return self.push_level(idx, at);
        }
        self.select_slot(idx, at)
    }

    /// Select (design 3.5): refuse dim or unusable slots with a toast, else run the action and
    /// close. Returns false when refused (the menu stays open).
    pub(crate) fn select_slot(&mut self, idx: usize, at: Stamp) -> bool {
        let Some(wheel) = self.active_wheel() else {
            return false;
        };
        let slot = wheel.slots[idx].clone();
        if let Some(reason) = slot.disabled {
            self.refuse(&slot.id, reason);
            return false;
        }
        let Some(action) = slot.action.clone() else {
            self.refuse(&slot.id, "no action".to_owned());
            return false;
        };
        if self.m.elevated && action.injects() {
            self.refuse(&slot.id, ELEVATED_REFUSAL.to_owned());
            return false;
        }
        for plugin in action.plugins() {
            if let Some((haven_api::DimKind::Failed, text)) = self.plugin_dim_info(plugin) {
                self.refuse(&slot.id, text);
                return false;
            }
        }
        if self.needs_selection(&action) && !self.caps.selection {
            self.refuse(
                &slot.id,
                "reading the selection is not supported here".to_owned(),
            );
            return false;
        }
        match &action {
            ResolvedAction::Builtin(Builtin::Back, _) => {
                self.pop_level(at);
                return true;
            }
            ResolvedAction::Builtin(Builtin::Search, scope) => {
                if !self.m.typing_ok {
                    self.refuse(&slot.id, "typing is not available here".to_owned());
                    return false;
                }
                if self.m.mode == MenuMode::Hold {
                    self.m.mode = MenuMode::Sticky;
                }
                self.enter_search(scope.clone(), None);
                return true;
            }
            _ => {}
        }
        self.last_origin = Some(self.origin_of(idx, &slot));
        self.commit(idx, &action);
        true
    }

    /// Where the slot `idx` of the active wheel is: its wheel position and its place in the file.
    fn origin_of(&self, idx: usize, slot: &crate::resolve::ResolvedSlot) -> haven_api::Origin {
        let label = self
            .active_wheel()
            .and_then(|w| w.view.slots.get(idx).map(|v| v.label.clone()))
            .unwrap_or_else(|| slot.id.to_string());
        haven_api::Origin {
            menu: self
                .m
                .menu
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            slot: slot.id.to_string(),
            label,
            line: slot.line,
            monitor: self.m.monitor.clone(),
            centre: self.m.levels.last().map_or(self.m.p, |l| l.centre),
        }
    }

    /// A choice was made: disarm, flash (or hide at once), then the action's effects.
    fn commit(&mut self, idx: usize, action: &ResolvedAction) {
        self.m.hot = Some(idx);
        self.m.flash = Some(idx);
        self.m.mode = MenuMode::Closing;
        self.cancel_timer(&TimerKind::MaxOpen);
        self.search_reset();
        if self.m.hook.take().is_some() {
            self.emit(Effect::Hook(HookCmd::Disarm));
        }
        let flash = if self.config.tuning.reduce_motion {
            0
        } else {
            self.config.tuning.flash_ms
        };
        let instant = self.m.blind || flash == 0;
        if instant {
            self.finish_close();
        } else {
            self.set_timer(TimerKind::Flash, flash);
        }
        if self.needs_selection(action) {
            let req = self.new_req();
            self.pending_selection.insert(req, action.clone());
            self.emit(Effect::ReadSelection(req));
        } else {
            self.dispatch_action(action, None);
        }
    }

    pub(crate) fn dispatch_action(&mut self, action: &ResolvedAction, selection: Option<&str>) {
        match action {
            ResolvedAction::Run(r) => {
                let mut r = r.clone();
                if let Some(sel) = selection {
                    for a in &mut r.args {
                        *a = a.replace("{selection}", sel);
                    }
                    r.env.insert("HAVEN_SELECTION".to_owned(), sel.to_owned());
                }
                self.emit(Effect::Run(r));
            }
            ResolvedAction::Open(t) => self.emit(Effect::Open(t.clone())),
            ResolvedAction::Keys(k) => {
                let request = self.new_req();
                self.emit(Effect::Inject(InjectRequest {
                    request,
                    payload: Inject::Keys(k.clone()),
                }));
            }
            ResolvedAction::Text(t) => {
                let request = self.new_req();
                self.emit(Effect::Inject(InjectRequest {
                    request,
                    payload: Inject::Text(t.clone()),
                }));
            }
            ResolvedAction::Chain(steps) => {
                for s in steps {
                    self.dispatch_action(s, selection);
                }
            }
            ResolvedAction::Builtin(
                b @ (Builtin::Settings
                | Builtin::ConfigReference
                | Builtin::ShowLog
                | Builtin::Reload
                | Builtin::Quit),
                _,
            ) => {
                self.emit(Effect::Builtin(*b));
            }
            ResolvedAction::Builtin(..) | ResolvedAction::Submenu(_) => {}
            ResolvedAction::Plugin {
                plugin,
                action,
                params,
            } => {
                self.cur_origin = self.last_origin.clone();
                self.invoke_plugin(plugin, action, params, selection.map(str::to_owned));
                self.cur_origin = None;
            }
        }
    }

    pub(crate) fn on_selection(&mut self, s: SelectionDone) {
        let Some(action) = self.pending_selection.remove(&s.request) else {
            return;
        };
        match s.result {
            Ok(text) => self.dispatch_action(&action, Some(&text)),
            Err(e) => self.toast(
                "selection",
                ToastKind::Warning,
                format!("cannot read the selection: {e}"),
            ),
        }
    }

    // ---- keys ----

    pub(crate) fn on_key(&mut self, ev: &KeyEvent) {
        if self.m.mode == MenuMode::Closed {
            return;
        }
        self.m.last_input = ev.at;
        if !self.m.typing_ok {
            return;
        }
        match self.m.mode {
            MenuMode::Sticky => self.sticky_key(ev),
            MenuMode::Search => self.search_key(ev),
            _ => {}
        }
    }

    fn sticky_key(&mut self, ev: &KeyEvent) {
        match &ev.key {
            Key::Text(t) => {
                let quick = self.active_wheel().and_then(|w| {
                    let t = t.to_lowercase();
                    w.slots
                        .iter()
                        .position(|s| s.quick_key.as_deref() == Some(t.as_str()))
                });
                match quick {
                    Some(i) => {
                        self.activate_slot(i, ev.at);
                    }
                    None => self.enter_search(None, Some(t.clone())),
                }
            }
            Key::Code(c) => match c.name {
                KeyName::Esc => self.cancel_menu(),
                KeyName::Backspace if self.depth() > 0 => self.pop_level(ev.at),
                _ => {}
            },
        }
    }

    // ---- close ----

    /// Closes everything now (cancel, Esc, hotkey again, environment change).
    pub(crate) fn cancel_menu(&mut self) {
        if self.m.hook.take().is_some() {
            self.emit(Effect::Hook(HookCmd::Disarm));
        }
        self.finish_close();
    }

    /// The end of every path: hide, stop the pointer, forget the machine, apply a deferred
    /// config.
    pub(crate) fn finish_close(&mut self) {
        let was_open = self.m.mode != MenuMode::Closed;
        let blind = self.m.blind;
        self.search_reset();
        self.cancel_timers_where(|k| {
            matches!(
                k,
                TimerKind::Flash | TimerKind::MaxOpen | TimerKind::ToastHide | TimerKind::EnterWait
            )
        });
        if self.m.hook.take().is_some() {
            self.emit(Effect::Hook(HookCmd::Disarm));
        }
        if was_open {
            if !blind {
                self.emit(Effect::Overlay(OverlayCmd::Hide));
            }
            self.emit(Effect::Pointer(PointerCmd::Stop));
        }
        self.m = Machine::default();
        if let Some(cfg) = self.pending_config.take() {
            self.apply_config(cfg);
        }
    }

    pub(crate) fn on_max_open(&mut self, at: Stamp) {
        let max = u64::from(self.config.tuning.max_open_ms);
        let idle = at.since(self.m.last_input);
        if idle >= max {
            self.log(LogLevel::Warn, "menu", "closed by the max_open_ms failsafe");
            self.cancel_menu();
        } else {
            self.set_timer(TimerKind::MaxOpen, (max - idle) as u32);
        }
    }

    // ---- hook ----

    /// Keeps the keyboard hook in step with the state: armed at Sticky and Search (when typing is
    /// allowed), never in Hold, Closing or Closed.
    pub(crate) fn sync_hook(&mut self) {
        let want = if self.m.typing_ok {
            match self.m.mode {
                MenuMode::Sticky => Some(FilterMode::Sticky {
                    can_pop: self.m.levels.len() > 1,
                }),
                MenuMode::Search => Some(FilterMode::Search),
                _ => None,
            }
        } else {
            None
        };
        match (self.m.hook, want) {
            (None, Some(w)) => self.emit(Effect::Hook(HookCmd::Arm(w))),
            (Some(a), Some(w)) if a != w => self.emit(Effect::Hook(HookCmd::SetMode(w))),
            (Some(_), None) => self.emit(Effect::Hook(HookCmd::Disarm)),
            _ => {}
        }
        self.m.hook = want;
    }
}

//! The menu state machine (design 3.5): open, pointer, release, keys, nested levels, select,
//! close. Everything is an `impl State` block; effects go to `State::out`.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

use haven_api::config::{MAX_SUBMENU_DEPTH, PointerMode, Position};
use haven_api::{
    Builtin, ExclusiveMode, FilterMode, ForegroundInfo, FullscreenKind, HookCmd, HotkeyEdge,
    HotkeyEvent, Inject, InjectRequest, Key, KeyCode, KeyEvent, KeyName, LogLevel, MenuId, MonitorInfo,
    MouseHookCmd, OverlayCmd, Placement, Point, PointerCmd, PointerDelta, Rect, RunAction, SameHotkey, Stamp,
    ToastKind, ToastView, TypingMode, Vector,
};

use crate::geom::{choose_pointer_mode, pick_monitor};
use crate::msg::{Effect, RunEnded, SelectionDone, WaitedRun};
use crate::resolve::{ResolvedAction, Wheel};
use crate::search::Owner;
use crate::state::{MenuMode, PendingSteps, State, TimerKind};

/// Alt or Win with any key, Ctrl+Esc and Ctrl+Shift+Esc bring another window forward.
/// Win+Space only changes the keyboard layout.
fn switches_windows(c: &KeyCode) -> bool {
    const VK_SPACE: u32 = 0x20;
    let mods = c.mods;
    if c.vk == VK_SPACE && mods.win && !mods.alt && !mods.ctrl {
        return false;
    }
    mods.alt || mods.win || (mods.ctrl && c.name == KeyName::Esc)
}

/// What opened the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A wheel menu; the field is an add-on.
    Wheel,
    /// The direct search: the field alone.
    Direct,
}

/// The reserved menu id of the direct search.
fn id_direct() -> MenuId {
    MenuId::new(haven_api::DIRECT_SEARCH_MENU)
}

/// Typing in the menu works everywhere, full-screen windows included, except in blind mode,
/// over an elevated window (the hook cannot see its keys) and where the app rule turns it off.
fn typing_allowed(blind: bool, elevated: bool, rule: Option<&haven_api::config::AppRule>) -> bool {
    !blind && !elevated && rule.and_then(|r| r.typing) != Some(TypingMode::Off)
}

/// A semicircle closes when the hand is this far inside the start line of what is before it
/// (logical px), if that is nearer to the centre than its inner edge.
const CLOSE_SLIP: f32 = 6.0;
/// The least room between a semicircle and the edge of the screen (logical px).
const SCREEN_MARGIN: f32 = 14.0;
/// How far past the cells the hand can go (logical px).
const ROOM_OUTSIDE: f32 = 10.0;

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
    /// Where the hand is put on this level, from the centre: the centre itself on a wheel,
    /// the point where it opened on a semicircle.
    pub rest: Vector,
}

impl Level {
    fn rest_point(&self) -> Point {
        self.centre + self.rest
    }
}

#[derive(Debug)]
pub(crate) struct Machine {
    pub mode: MenuMode,
    pub menu: Option<MenuId>,
    /// The menu whose hotkey or command opened it: a switch leaves it as it is.
    pub opened_by: Option<MenuId>,
    /// Where the first wheel was wanted, before it was kept on the screen.
    pub want: Point,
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
    /// Typing works here (not blind, not elevated, not turned off by the app rule).
    pub typing_ok: bool,
    pub hook: Option<FilterMode>,
    pub kind: Kind,
    /// The menu field is on screen in the wheel phase (saved text, or the field phase before).
    pub field_shown: bool,
    /// The field came up with the wheel (saved text): it stays below the wheel's place.
    pub field_below: bool,
    /// Where the direct field sits (centre of the top third of the monitor).
    pub field_at: Point,
    /// Actual rendered or dragged top-left of the unpinned menu field (physical screen pixels).
    pub field_pos: Option<Point>,
    /// A `search` slot scoped to a plugin without a keyword.
    pub forced_scope: Option<haven_api::PluginId>,
    /// The search field currently holds focus (false when blurred in keep-open mode).
    pub field_focused: bool,
    /// Current state of the low-level mouse hook.
    pub mouse: MouseHookCmd,
    /// The real cursor was asked to be shown.
    pub cursor_shown: bool,
    /// `PointerCmd::Start` was sent.
    pub pointer_on: bool,
    pub pointer_mode: PointerMode,
    pub monitor: Option<MonitorInfo>,
    pub dpi: f32,
    /// The window the menu was opened over: the target of typed keys and text. The last
    /// front window is `Context::foreground`.
    pub fg: ForegroundInfo,
    /// Keys that switch windows were pressed: the next foreground event counts.
    pub switch_keys: bool,
    pub toast: Option<ToastView>,
    pub shown_toasts: Vec<String>,
    /// The menu has `centre = "music"`.
    pub music: bool,
    /// The left button is held on the record.
    pub press: Option<crate::player::Press>,
    /// The press was dropped while the button is still down: no item reacts until it
    /// lets go.
    pub let_go: bool,
    /// The button went up with the pointer outside the hole: the mouse stays the record's and
    /// no item reacts until the pointer has been back in the hole.
    pub astray: bool,
}

/// Why an open menu or wheel was closed; written to the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseReason {
    SecondPress,
    OtherHotkey,
    OutsideClick,
    FocusLost,
    Esc,
    PanelClose,
    FrontExclusive,
    FrontElevated,
    SwitchKeys,
    WheelFront,
    Display,
    SessionLock,
    DesktopSwitch,
    ThreadDied,
    MaxOpen,
    Release { press_ms: u64, moved: bool },
    Submenu,
    Blind,
    Cli,
    Action,
    Pinned,
    /// The player's plugin asked for it after an input.
    Player,
}

impl fmt::Display for CloseReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::SecondPress => "second press",
            Self::OtherHotkey => "another hotkey",
            Self::OutsideClick => "outside click",
            Self::FocusLost => "focus lost",
            Self::Esc => "Esc",
            Self::PanelClose => "panel close button",
            Self::FrontExclusive => "front window changed (exclusive fullscreen)",
            Self::FrontElevated => "front window changed (elevated)",
            Self::SwitchKeys => "front window changed (switch keys)",
            Self::WheelFront => "front window changed (wheel)",
            Self::Display => "display changed",
            Self::SessionLock => "session lock",
            Self::DesktopSwitch => "desktop switch",
            Self::ThreadDied => "thread died",
            Self::MaxOpen => "max_open",
            Self::Release { press_ms, moved } => {
                let moved = if *moved { "moved" } else { "not moved" };
                return write!(f, "wheel release in the centre (held {press_ms} ms, {moved})");
            }
            Self::Submenu => "submenu could not open",
            Self::Blind => "blind",
            Self::Cli => "CLI",
            Self::Action => "action",
            Self::Pinned => "pinned",
            Self::Player => "player",
        };
        f.write_str(text)
    }
}

/// Text of the refusal to type when another window came forward.
pub const FRONT_REFUSAL: &str = "Another window came to the front. Nothing was typed.";

/// A foreground change this soon after a wheel opened is taken for a late notice.
pub(crate) const WHEEL_SETTLE_FRONT_MS: u64 = 500;

impl Default for Machine {
    fn default() -> Self {
        Self {
            mode: MenuMode::Closed,
            menu: None,
            opened_by: None,
            want: Point::default(),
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
            kind: Kind::Wheel,
            field_shown: false,
            field_below: false,
            field_at: Point::default(),
            field_pos: None,
            forced_scope: None,
            field_focused: true,
            mouse: MouseHookCmd::Disarm,
            cursor_shown: false,
            pointer_on: false,
            pointer_mode: PointerMode::Cursor,
            monitor: None,
            dpi: 1.0,
            fg: ForegroundInfo::default(),
            switch_keys: false,
            toast: None,
            shown_toasts: Vec::new(),
            music: false,
            press: None,
            let_go: false,
            astray: false,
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
        // Both the hotkey that opened the wheel and that of the wheel on screen are "again".
        let same =
            self.m.opened_by.as_ref() == Some(menu) || self.m.menu.as_ref() == Some(menu);
        match self.m.mode {
            MenuMode::Closed => self.open_menu(menu, at, true),
            // A hotkey during the flash is ignored (design 3.5).
            MenuMode::Closing => {}
            MenuMode::Search if !self.m.field_focused => {
                let reason = if same {
                    CloseReason::SecondPress
                } else {
                    CloseReason::OtherHotkey
                };
                self.cancel_menu(reason);
            }
            mode => {
                self.m.last_input = at;
                if same {
                    // "Press again", except while the key is still held.
                    match self.config.tuning.same_hotkey {
                        SameHotkey::Ignore => {}
                        _ if mode == MenuMode::Hold => {}
                        SameHotkey::Next if mode == MenuMode::Sticky => self.switch_menu(1, at),
                        // In a search there is no wheel to go on to.
                        SameHotkey::Close | SameHotkey::Next => {
                            self.cancel_menu(CloseReason::SecondPress);
                            self.refocus_pinned();
                        }
                    }
                } else {
                    self.cancel_menu(CloseReason::OtherHotkey);
                    self.open_menu(menu, at, true);
                }
            }
        }
    }

    fn hotkey_released(&mut self, menu: &MenuId, at: Stamp) {
        if self.m.mode != MenuMode::Hold || self.m.opened_by.as_ref() != Some(menu) {
            return;
        }
        self.m.last_input = at;
        // Short of a semicircle no item is started, and the folder stays open.
        let short = self.short_of_band();
        let hot = self.m.hot.filter(|_| !short);
        let wheel = self.active_wheel();
        let (Some(wheel), Some(i)) = (wheel, hot) else {
            // No slot under the pointer: a short press is a tap, even if the pointer moved.
            let press_ms = at.since(self.m.pressed_at);
            let tuning = &self.config.tuning;
            let stays = tuning.keep_open_on_release && !self.band_open();
            if press_ms < u64::from(tuning.tap_ms) || stays {
                self.recentre(at);
                self.go_sticky();
            } else if self.band_open() {
                self.go_sticky();
            } else {
                let moved = self.m.moved;
                self.cancel_menu(CloseReason::Release { press_ms, moved });
            }
            return;
        };
        if wheel.slots[i].is_submenu() && wheel.slots[i].disabled.is_none() {
            // Release on a submenu: the child opens at the pointer and the gesture goes sticky.
            if self.push_level(i, at) {
                self.go_sticky();
            } else {
                self.cancel_menu(CloseReason::Submenu);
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
            self.cancel_menu(CloseReason::Blind);
        } else {
            self.become_sticky();
        }
    }

    /// The pointer goes back to the wheel centre; leftover motion does not launch.
    pub(crate) fn recentre(&mut self, at: Stamp) {
        if !self.m.moved {
            return;
        }
        if let Some(level) = self.m.levels.last() {
            self.m.p = level.rest_point();
        }
        self.m.moved = false;
        self.m.hot = None;
        self.m.settle_until = at.plus_ms(u64::from(self.config.tuning.settle_ms));
    }

    /// Hold to the tap-menu (wheel phase).
    fn become_sticky(&mut self) {
        if self.m.mode == MenuMode::Hold {
            self.m.mode = MenuMode::Sticky;
            self.init_field();
        }
    }

    // ---- switch ----

    pub(crate) fn on_side_button(&mut self, forward: bool, at: Stamp) {
        if self.m.mode == MenuMode::Closed || !self.config.tuning.side_buttons {
            return;
        }
        self.m.last_input = at;
        self.switch_menu(if forward { 1 } else { -1 }, at);
    }

    /// The wheel of the menu `step` places further replaces the open one, at the same place.
    /// Only in a tapped wheel, and not with the hand on the record.
    pub(crate) fn switch_menu(&mut self, step: i32, at: Stamp) {
        let count = self.cycle.len();
        if self.m.mode != MenuMode::Sticky
            || self.m.kind != Kind::Wheel
            || self.m.press.is_some()
            || count < 2
        {
            return;
        }
        let shown = self.cycle.iter().position(|id| Some(id) == self.m.menu.as_ref());
        // Going back is going forward by the rest of the round.
        let by = step.unsigned_abs() as usize % count;
        let by = if step < 0 { count - by } else { by };
        let next = shown.map_or(0, |i| (i + by) % count);
        let id = self.cycle[next].clone();
        let (Some(menu), Some(monitor)) = (self.menus.get(&id), self.m.monitor.clone()) else {
            return;
        };
        let wheel = menu.wheel.clone();
        let music = menu.centre == haven_api::MenuCentre::Music;
        let radius = wheel.radius() * self.m.dpi;
        let centre = monitor.work_area.clamp_centre(self.m.want, radius);
        self.m.menu = Some(id.clone());
        self.m.music = music;
        self.m.levels = vec![Level {
            wheel,
            origin: centre,
            centre,
            chosen: None,
            rest: Vector::default(),
        }];
        self.m.p = centre;
        self.m.hot = None;
        self.m.latch = false;
        self.m.moved = false;
        self.m.astray = false;
        self.m.let_go = false;
        self.m.settle_until = at.plus_ms(u64::from(self.config.tuning.settle_ms));
        self.m.last_input = at;
        // A late answer of the player must not close the wheel that replaced its own.
        self.player.opening += 1;
        if !self.m.blind {
            self.emit(Effect::Overlay(OverlayCmd::Show(Placement {
                monitor,
                centre,
                radius,
                level: 0,
            })));
        }
        // The name comes at every switch, and slots of two menus may share an id.
        self.m
            .shown_toasts
            .retain(|k| k != "menu-name" && !k.starts_with("slot:"));
        self.toast(
            "menu-name",
            ToastKind::Info,
            format!("{id} ({} of {count})", next + 1),
        );
    }

    // ---- open ----

    pub(crate) fn open_menu(&mut self, id: &MenuId, at: Stamp, via_hotkey: bool) {
        if id.to_string() == haven_api::DIRECT_SEARCH_MENU {
            self.open_direct(at);
            return;
        }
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
        let rule = self.config.app_rule(&fg);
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
        let typing_ok = typing_allowed(blind, elevated, rule.as_ref());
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

        // The menu has the keys now: a pinned field's search waits until it closes.
        self.search_reset();
        self.player.opening += 1;
        self.m = Machine {
            music: menu.centre == haven_api::MenuCentre::Music,
            mode: if hold {
                MenuMode::Hold
            } else {
                MenuMode::Sticky
            },
            menu: Some(id.clone()),
            opened_by: Some(id.clone()),
            want,
            levels: vec![Level {
                wheel: menu.wheel.clone(),
                origin: centre,
                centre,
                chosen: None,
                rest: Vector::default(),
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
            pointer_on: true,
            ..Machine::default()
        };
        // The saved text comes up together with the wheel, also while the hotkey is held.
        self.init_field();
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

    /// The direct search: the field alone at the centre of the top third of the pointer's
    /// monitor. The same field text as the wheel menu's field.
    fn open_direct(&mut self, at: Stamp) {
        let fg = self.context.foreground.clone().unwrap_or_default();
        let rule = self.config.app_rule(&fg);
        let blind = fg.fullscreen == FullscreenKind::Exclusive
            && rule.as_ref().and_then(|r| r.exclusive) != Some(ExclusiveMode::Show);
        let typing_ok = typing_allowed(blind, fg.elevated, rule.as_ref());
        if !typing_ok {
            self.toast(
                "direct",
                ToastKind::Warning,
                "typing is not available here".to_owned(),
            );
            return;
        }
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
        let field_at = Point::new(
            monitor.rect.x + monitor.rect.w / 2.0,
            monitor.rect.y
                + monitor.rect.h
                    * match self.config.search.direct_position {
                        haven_api::config::DirectPosition::Top => 1.0 / 6.0,
                        haven_api::config::DirectPosition::Centre => 0.5,
                    },
        );
        self.search_reset();
        self.m = Machine {
            mode: MenuMode::Search,
            menu: Some(id_direct()),
            opened_by: Some(id_direct()),
            kind: Kind::Direct,
            field_shown: true,
            field_at,
            p: field_at,
            pressed_at: at,
            last_input: at,
            typing_ok,
            monitor: Some(monitor.clone()),
            dpi,
            fg,
            cursor_shown: true,
            ..Machine::default()
        };
        self.fields.menu.select_all();
        self.emit(Effect::Overlay(OverlayCmd::Show(Placement {
            monitor,
            centre: field_at,
            radius: 0.0,
            level: 0,
        })));
        self.emit(Effect::Cursor(haven_api::CursorCmd::Show));
        self.set_timer(TimerKind::MaxOpen, self.config.tuning.max_open_ms);
        self.start_search(Owner::Menu);
    }

    /// Plugin keyword for the search scope of a `search` slot.
    fn keyword_of(&self, plugin: &haven_api::PluginId) -> Option<String> {
        self.plugins
            .map
            .get(plugin)
            .and_then(|p| p.keyword.clone())
            .filter(|k| !k.is_empty())
    }

    /// Puts `kw ` at the start of the menu field text unless a keyword is already there.
    fn scope_text_to(&mut self, kw: &str) {
        let text = self.fields.menu.text().to_owned();
        if self.keyword_scope(&text).is_none() {
            self.fields.menu.replace_front(0, &format!("{kw} "));
        }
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
        let was = self.m.p;
        self.m.p = was + Vector::new(d.delta.dx * k, d.delta.dy * k);
        if self.m.press.is_some() {
            // The hand is on the record: no item gets hot, wherever it goes.
            self.turn_moved();
            return;
        }
        if self.m.let_go || self.m.astray {
            self.stray(d.at);
            return;
        }
        self.keep_near();
        self.process_pointer(d.at, was);
    }

    /// With semicircle folders the hand stays at the wheel: however far the mouse ran past it,
    /// the way back starts at once. Not with the mouse pointer in view, which would be elsewhere.
    fn keep_near(&mut self) {
        let t = &self.config.tuning;
        if !t.semicircle_folders || !t.hide_cursor {
            return;
        }
        let Some(level) = self.m.levels.last() else {
            return;
        };
        let wheel = &level.wheel;
        // Never short of the point where an item starts.
        let start = (wheel.launch_radius(t.launch_at) * self.m.dpi).max(t.dead_zone * self.m.dpi);
        let far = (wheel.reach * wheel.scale * self.m.dpi).max(start) + ROOM_OUTSIDE * self.m.dpi;
        let v = self.m.p - level.origin;
        if v.len() > far {
            let k = far / v.len();
            self.m.p = level.origin + Vector::new(v.dx * k, v.dy * k);
        }
    }

    /// `was`: where the hand was before this movement.
    fn process_pointer(&mut self, at: Stamp, was: Point) {
        if at < self.m.settle_until && self.band_open() {
            self.hold_back(was);
        }
        // Before anything else: the hand that went back over the inner edge closes the folder.
        while self.over_inner_edge() {
            self.drop_level(at);
        }
        let t = &self.config.tuning;
        let dpi = self.m.dpi;
        let (dead, thresh) = (t.dead_zone * dpi, t.move_threshold * dpi);
        let launch_at = t.launch_at;
        let Some(wheel) = self.active_wheel() else {
            return;
        };
        let band = wheel.view.band;
        // The dead zone wins when it reaches past the launch point; a semicircle has none.
        let launch = wheel.launch_radius(launch_at) * dpi;
        let launch = if band { launch } else { launch.max(dead) };
        let v = self.m.p - self.origin();
        let dist = v.len();
        if dist > thresh {
            self.m.moved = true;
        }
        if band {
            if dist < wheel.ring.0 * wheel.scale * dpi {
                self.m.latch = false;
            }
        } else if dist < dead {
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
        let Some(ResolvedAction::Submenu(mut child)) = wheel.slots[idx].action.clone() else {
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
        // Nothing is drawn in blind mode: the hand needs the whole circle of a new wheel.
        if self.m.blind
            && let Some(full) = child.full.clone()
        {
            child = full;
        }
        let band = child.view.band;
        let dpi = self.m.dpi;
        let radius = child.radius() * dpi;
        let (centre, rest) = if band {
            // The wheel stays where it is; the hand is pulled back towards its centre.
            let origin = self.origin();
            let v = self.m.p - origin;
            let line = wheel.launch_radius(self.config.tuning.launch_at);
            let far = line.min(child.ring.0 * child.scale) * dpi;
            let k = if v.len() > f32::EPSILON {
                far / v.len()
            } else {
                0.0
            };
            (origin, Vector::new(v.dx * k, v.dy * k))
        } else {
            let centre = monitor.work_area.clamp_centre(self.m.p, radius);
            (centre, Vector::default())
        };
        if let Some(l) = self.m.levels.last_mut() {
            l.chosen = Some(idx);
        }
        self.m.p = centre + rest;
        self.m.levels.push(Level {
            wheel: child,
            origin: centre,
            centre,
            chosen: None,
            rest,
        });
        self.m.hot = None;
        self.m.latch = false;
        self.m.settle_until = at.plus_ms(u64::from(self.config.tuning.settle_ms));
        let level = (self.m.levels.len() - 1) as u8;
        // A semicircle may reach over the screen's edge: the wheel moves in before it shows.
        let shift = if band {
            self.shift_inside(monitor.work_area)
        } else {
            Vector::default()
        };
        if shift != Vector::default() {
            for l in &mut self.m.levels {
                l.origin = l.origin + shift;
                l.centre = l.centre + shift;
            }
            self.m.p = self.m.p + shift;
            let placed: Vec<Placement> = self.m.levels[..usize::from(level)]
                .iter()
                .zip(0..)
                .map(|(l, level)| Placement {
                    monitor: monitor.clone(),
                    centre: l.centre,
                    radius: l.wheel.radius() * dpi,
                    level,
                })
                .collect();
            for p in placed {
                self.emit(Effect::Overlay(OverlayCmd::Place(p)));
            }
        }
        if !self.m.blind {
            self.emit(Effect::Overlay(OverlayCmd::Show(Placement {
                monitor,
                centre: centre + shift,
                radius,
                level,
            })));
        }
        true
    }

    /// How far the open wheel has to move so that everything drawn is inside `work`; a side
    /// with too little room gets the whole of it in its middle.
    fn shift_inside(&self, work: Rect) -> Vector {
        let Some(root) = self.m.levels.first() else {
            return Vector::default();
        };
        let dpi = self.m.dpi;
        let (mut min, mut max) = (Vector::default(), Vector::default());
        for level in &self.m.levels {
            let wheel = &level.wheel;
            let r = wheel.reach * wheel.scale * dpi;
            let (from, sweep) = match (wheel.view.band, wheel.spans.first(), wheel.spans.last()) {
                (true, Some(a), Some(b)) => (a.start, b.end - a.start),
                _ => (0.0, 360.0),
            };
            // An arc reaches furthest at its ends or where it passes straight up, right,
            // down or left.
            let straight = (0..8_u8)
                .map(|k| f32::from(k) * 90.0)
                .filter(|a| (a - from).rem_euclid(360.0) < sweep);
            for angle in straight.chain([from, from + sweep]) {
                let a = angle.to_radians();
                let (x, y) = (r * a.sin(), -r * a.cos());
                min = Vector::new(min.dx.min(x), min.dy.min(y));
                max = Vector::new(max.dx.max(x), max.dy.max(y));
            }
        }
        let margin = SCREEN_MARGIN * dpi;
        let axis = |at: f32, lo: f32, hi: f32, start: f32, size: f32| {
            if hi - lo + 2.0 * margin > size {
                start + size / 2.0 - f32::midpoint(lo, hi)
            } else {
                at.clamp(start + margin - lo, start + size - margin - hi)
            }
        };
        let c = root.centre;
        Vector::new(
            axis(c.x, min.dx, max.dx, work.x, work.w) - c.x,
            axis(c.y, min.dy, max.dy, work.y, work.h) - c.y,
        )
    }

    // ---- semicircles ----

    /// The newest level is a semicircle around the wheel.
    pub(crate) fn band_open(&self) -> bool {
        self.m.levels.last().is_some_and(|l| l.wheel.view.band)
    }

    /// The hand is nearer to the centre than the open semicircle.
    fn short_of_band(&self) -> bool {
        let Some(level) = self.m.levels.last() else {
            return false;
        };
        let wheel = &level.wheel;
        wheel.view.band && (self.m.p - level.origin).len() < wheel.ring.0 * wheel.scale * self.m.dpi
    }

    /// The hand went back far enough to close the open semicircle.
    fn over_inner_edge(&self) -> bool {
        let [.., before, top] = self.m.levels.as_slice() else {
            return false;
        };
        if !top.wheel.view.band {
            return false;
        }
        let wheel = &before.wheel;
        let line = wheel.launch_radius(self.config.tuning.launch_at) - CLOSE_SLIP * wheel.scale;
        let edge = line.min(wheel.ring.0 * wheel.scale) * self.m.dpi;
        (self.m.p - top.origin).len() < edge
    }

    /// Just after a semicircle opened the hand can turn and go back, not further out: a
    /// movement that runs on does not start an item.
    fn hold_back(&mut self, was: Point) {
        let Some(level) = self.m.levels.last() else {
            return;
        };
        let limit = level.rest.len().max((was - level.origin).len());
        let v = self.m.p - level.origin;
        if v.len() > limit {
            let k = limit / v.len();
            self.m.p = level.origin + Vector::new(v.dx * k, v.dy * k);
        }
    }

    /// Back one level by a key or a button; the pointer returns to the parent's rest point.
    pub(crate) fn pop_level(&mut self, at: Stamp) {
        if self.m.levels.len() < 2 {
            return;
        }
        self.drop_level(at);
        if let Some(l) = self.m.levels.last() {
            self.m.p = l.rest_point();
        }
    }

    /// Closes the newest level and leaves the pointer where it is.
    fn drop_level(&mut self, at: Stamp) {
        self.m.levels.pop();
        if let Some(l) = self.m.levels.last_mut() {
            l.chosen = None;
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
                self.become_sticky();
                self.m.forced_scope = None;
                if let Some(plugin) = scope.clone().map(haven_api::PluginId::new) {
                    let kw = self.keyword_of(&plugin);
                    match kw {
                        Some(kw) => self.scope_text_to(&kw),
                        None => self.m.forced_scope = Some(plugin),
                    }
                }
                self.enter_field_phase();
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
        // The machine may be reset before the action runs.
        let target = Some(self.m.fg.window);
        self.log_close(CloseReason::Action);
        self.m.hot = Some(idx);
        self.m.flash = Some(idx);
        self.m.mode = MenuMode::Closing;
        self.cancel_timer(&TimerKind::MaxOpen);
        self.search_reset();
        self.disarm_input();
        self.let_go_of_focus();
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
            // Reading the selection sends keys too.
            if self.refuse_other_front(target) {
                return;
            }
            let req = self.new_req();
            self.pending_selection.insert(req, (action.clone(), target));
            self.emit(Effect::ReadSelection(req));
        } else {
            self.dispatch_action(action, None, target);
        }
    }

    pub(crate) fn dispatch_action(
        &mut self,
        action: &ResolvedAction,
        selection: Option<&str>,
        target: Option<u64>,
    ) {
        match action {
            ResolvedAction::Run(r) => {
                self.emit(Effect::Run(with_selection(r, selection)));
            }
            ResolvedAction::Open(t) => self.emit(Effect::Open(t.clone())),
            ResolvedAction::Keys(k) => {
                if self.refuse_other_front(target) {
                    return;
                }
                let request = self.new_req();
                self.emit(Effect::Inject(InjectRequest {
                    request,
                    payload: Inject::Keys(k.clone()),
                }));
            }
            ResolvedAction::Text(t) => {
                if self.refuse_other_front(target) {
                    return;
                }
                let request = self.new_req();
                self.emit(Effect::Inject(InjectRequest {
                    request,
                    payload: Inject::Text(t.clone()),
                }));
            }
            ResolvedAction::Chain(steps) => {
                self.run_steps(steps.iter().cloned().collect(), selection, target);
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
                self.cur_target = target;
                self.invoke_plugin(plugin, action, params, selection.map(str::to_owned));
                self.cur_origin = None;
                self.cur_target = None;
            }
        }
    }

    /// Runs the steps of a chain in order. After a program with `wait` the rest is kept until
    /// it has ended (`on_run_ended`).
    fn run_steps(
        &mut self,
        mut steps: VecDeque<ResolvedAction>,
        selection: Option<&str>,
        target: Option<u64>,
    ) {
        while let Some(step) = steps.pop_front() {
            match step {
                // Laid out flat, so a wait inside holds the steps after it outside too.
                ResolvedAction::Chain(inner) => {
                    for s in inner.into_iter().rev() {
                        steps.push_front(s);
                    }
                }
                ResolvedAction::Run(r) if r.is_waited_for() && !steps.is_empty() => {
                    let request = self.new_req();
                    let rest = PendingSteps {
                        steps,
                        selection: selection.map(str::to_owned),
                        target,
                        origin: self.last_origin.clone(),
                    };
                    self.pending_steps.insert(request, rest);
                    self.emit(Effect::RunAndWait(WaitedRun {
                        action: with_selection(&r, selection),
                        request,
                        target,
                    }));
                    return;
                }
                other => self.dispatch_action(&other, selection, target),
            }
        }
    }

    /// Goes on with the chain that waited for this program; a program that did not start ends
    /// the chain.
    pub(crate) fn on_run_ended(&mut self, r: &RunEnded) {
        let Some(rest) = self.pending_steps.remove(&r.request) else {
            return;
        };
        if r.started {
            // A step that fails is reported for the slot of its own chain.
            self.last_origin = rest.origin;
            self.run_steps(rest.steps, rest.selection.as_deref(), rest.target);
        }
    }

    pub(crate) fn on_selection(&mut self, s: SelectionDone) {
        let Some((action, target)) = self.pending_selection.remove(&s.request) else {
            return;
        };
        match s.result {
            Ok(text) => self.dispatch_action(&action, Some(&text), target),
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
        if self.m.mode == MenuMode::Search && !self.m.field_focused {
            return;
        }
        self.m.last_input = ev.at;
        match &ev.key {
            Key::Code(c) if switches_windows(c) => self.m.switch_keys = true,
            Key::WinTap => self.m.switch_keys = true,
            Key::Text(_) => self.m.switch_keys = false,
            _ => {}
        }
        // The first Esc with the hand on the record only lets go of it.
        if self.m.press.is_some()
            && matches!(&ev.key, Key::Code(c) if c.name == KeyName::Esc && !c.mods.is_combo())
        {
            self.drop_press();
            return;
        }
        if !self.m.typing_ok {
            // Typing is off here, yet Esc still closes the wheel.
            if self.m.mode == MenuMode::Sticky
                && matches!(&ev.key, Key::Code(c) if c.name == KeyName::Esc && !c.mods.is_combo())
            {
                self.cancel_menu(CloseReason::Esc);
                self.refocus_pinned();
            }
            return;
        }
        match self.m.mode {
            MenuMode::Sticky => self.wheel_phase_key(ev),
            MenuMode::Search => self.field_phase_key(&ev.key, ev.at),
            _ => {}
        }
    }

    /// Disarms the keyboard and the mouse hook.
    pub(crate) fn disarm_input(&mut self) {
        if self.m.hook.take().is_some() {
            self.emit(Effect::Hook(HookCmd::Disarm));
        }
        if self.m.mouse != MouseHookCmd::Disarm {
            self.m.mouse = MouseHookCmd::Disarm;
            self.emit(Effect::MouseHook(MouseHookCmd::Disarm));
        }
    }

    /// Where haven takes the focus to read input, a choice gives it back before the action
    /// runs, not after the flash.
    pub(crate) fn let_go_of_focus(&mut self) {
        if self.caps.key_capture == haven_api::KeyCaptureMode::TakesFocus && self.m.pointer_on {
            self.emit(Effect::Pointer(PointerCmd::Stop));
        }
    }

    // ---- close ----

    /// Closes everything now (cancel, Esc, hotkey again, environment change).
    pub(crate) fn cancel_menu(&mut self, reason: CloseReason) {
        self.log_close(reason);
        self.disarm_input();
        self.finish_close();
    }

    /// One line for each close; a menu already closing was logged when it was chosen.
    /// Never the typed text, parameters or window titles.
    pub(crate) fn log_close(&mut self, reason: CloseReason) {
        if matches!(self.m.mode, MenuMode::Closed | MenuMode::Closing) {
            return;
        }
        let ms = self.now.since(self.m.pressed_at);
        let exe = match &self.context.foreground {
            Some(fg) if !fg.exe.is_empty() => fg.exe.clone(),
            _ => "unknown".to_owned(),
        };
        self.log(
            LogLevel::Info,
            "menu",
            format!("closed: {reason}; {ms} ms after opening; front {exe}"),
        );
    }

    /// Keys and text go only to the window the menu was opened over. `None` (pinned fields)
    /// and unknown window ids never refuse. Says so to the user when it refuses.
    fn refuse_other_front(&mut self, target: Option<u64>) -> bool {
        let front = self.context.foreground.as_ref().map_or(0, |f| f.window);
        let other = target.is_some_and(|t| t != 0 && front != 0 && t != front);
        if other {
            self.toast(
                "front-changed",
                ToastKind::Warning,
                FRONT_REFUSAL,
            );
        }
        other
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
        self.disarm_input();
        if was_open {
            if !blind {
                self.emit(Effect::Overlay(OverlayCmd::Hide));
            }
            if self.m.pointer_on {
                self.emit(Effect::Pointer(PointerCmd::Stop));
            }
        }
        self.m = Machine::default();
        if was_open {
            // The keyboard is the pinned field's again.
            self.start_pinned_search();
        }
        if let Some(cfg) = self.pending_config.take() {
            self.apply_config(cfg);
        }
    }

    pub(crate) fn on_max_open(&mut self, at: Stamp) {
        if self.m.mode == MenuMode::Search && !self.m.field_focused {
            return;
        }
        let max = u64::from(self.config.tuning.max_open_ms);
        let idle = at.since(self.m.last_input);
        if idle >= max {
            self.cancel_menu(CloseReason::MaxOpen);
        } else {
            self.set_timer(TimerKind::MaxOpen, (max - idle) as u32);
        }
    }

    // ---- hook ----

    /// Keeps the keyboard hook in step with the state: armed at Sticky and Search (only for Esc
    /// at Sticky when typing is off), never in Hold, Closing or Closed.
    pub(crate) fn sync_hook(&mut self) {
        let want = if self.m.typing_ok {
            match self.m.mode {
                MenuMode::Sticky if self.m.field_shown => Some(FilterMode::Search),
                MenuMode::Sticky => Some(FilterMode::Sticky {
                    can_pop: self.m.levels.len() > 1,
                }),
                MenuMode::Search if self.m.field_focused => Some(FilterMode::Search),
                _ => None,
            }
        } else if self.m.mode == MenuMode::Sticky && !self.m.blind && !self.m.elevated {
            Some(FilterMode::EscOnly)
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
        self.sync_mouse();
    }
}

/// The program with the selected text filled in.
fn with_selection(r: &RunAction, selection: Option<&str>) -> RunAction {
    let mut r = r.clone();
    if let Some(sel) = selection {
        for a in &mut r.args {
            *a = a.replace("{selection}", sel);
        }
        r.env.insert("HAVEN_SELECTION".to_owned(), sel.to_owned());
    }
    r
}

#[cfg(test)]
mod tests {
    use haven_api::config::Menu;
    use haven_api::{Capabilities, Config, PlatformEvent};

    use super::*;
    use crate::msg::Msg;
    use crate::update;

    fn hotkey(state: &mut State, menu: &str, edge: HotkeyEdge) {
        let event = HotkeyEvent {
            menu: menu.into(),
            edge,
            at: Stamp(1000),
        };
        update(state, Msg::Platform(PlatformEvent::Hotkey(event)));
    }

    /// A switch can come with any choice of the second press, not only with `next`.
    #[test]
    fn the_hotkey_that_opened_it_still_counts_after_a_switch() {
        for (choice, shown) in [
            (SameHotkey::Close, None),
            (SameHotkey::Ignore, Some("b")),
            (SameHotkey::Next, Some("c")),
        ] {
            let mut config = Config::default();
            config.tuning.same_hotkey = choice;
            for name in ["a", "b", "c"] {
                config.menus.insert(name.to_owned(), Menu::default());
            }
            let mut state = State::new(Capabilities::default());
            update(&mut state, Msg::Config(Ok(Arc::new(config))));
            hotkey(&mut state, "a", HotkeyEdge::Pressed);
            hotkey(&mut state, "a", HotkeyEdge::Released);
            assert_eq!(state.m.mode, MenuMode::Sticky);
            state.switch_menu(1, Stamp(1000));
            hotkey(&mut state, "a", HotkeyEdge::Pressed);
            assert_eq!(state.m.menu, shown.map(MenuId::new), "{choice:?}");
        }
    }
}

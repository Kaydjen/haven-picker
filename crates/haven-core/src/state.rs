//! `State` and `update`: the owner thread's whole world. Sub-machines (menu, plugin supervisor,
//! search) are `impl State` blocks in their own modules; this file holds the data, the timer
//! table, toasts, the environment handling, config swaps and the view builder.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use haven_api::{Origin, 
    Capabilities, CliCommand, Config, Dim, DynView, FilterMode, ForegroundInfo, FullscreenKind,
    HotkeyBinding, Issue, LogEntry,
    LogLevel, MenuId, MenuView, MonitorInfo, PlatformEvent, PluginId, RequestId, SearchId, Stamp,
    TimerFired, TimerId, TimerSpec, Toast, ToastKind, ToastView, TrailLevel, TrayCommand,
    TrayLevel, TrayStatus, View, ViewMode,
};

use crate::field::Fields;
use crate::menu::{CloseReason, Machine, WHEEL_SETTLE_FRONT_MS};
use crate::msg::{Context, Effect, Msg};
use crate::player::Player;
use crate::plugins::{PluginState, Plugins};
use crate::resolve::{ResolvedAction, ResolvedMenu, Wheel, mix_rev, resolve_config};
use crate::search::SearchSession;

/// How long a toast stays in the view.
pub const TOAST_MS: u32 = 1400;

/// State of the menu machine (design 3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuMode {
    Closed,
    Hold,
    Sticky,
    Search,
    Closing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TimerKind {
    Flash,
    MaxOpen,
    ToastHide,
    SearchDebounce,
    SearchRows(SearchId),
    EnterWait,
    PluginBackoff(PluginId),
    PluginInit(PluginId),
    PluginStable(PluginId),
    PluginGrace(PluginId),
    InvokeWait(PluginId, RequestId),
    RequestDeadline(RequestId),
    RequestGrace(RequestId),
    SearchSoft(RequestId),
    /// Content of the player that came too soon after the last one.
    HubUpdate,
}

/// The owner thread's state. No clock, no IO: everything arrives as a `Msg`.
pub struct State {
    pub(crate) caps: Capabilities,
    pub(crate) config: Arc<Config>,
    pub(crate) config_rev: u64,
    pub(crate) pending_config: Option<Arc<Config>>,
    pub(crate) menus: BTreeMap<MenuId, ResolvedMenu>,
    /// The menus a switch goes through, as the config text lists them.
    pub(crate) cycle: Vec<MenuId>,
    pub(crate) monitors: Vec<MonitorInfo>,
    pub(crate) context: Context,
    /// Pointer-speed factor applied to raw deltas (design 4.3, U2).
    pub(crate) raw_scale: f32,
    pub(crate) m: Machine,
    pub(crate) plugins: Plugins,
    pub(crate) player: Player,
    pub(crate) search: Option<SearchSession>,
    pub(crate) fields: Fields,
    pub(crate) pending_selection: BTreeMap<RequestId, (ResolvedAction, Option<u64>)>,
    /// Chains that wait for a program to end.
    pub(crate) pending_steps: BTreeMap<RequestId, PendingSteps>,
    pub(crate) timers: Vec<(TimerId, TimerKind)>,
    pub(crate) next_timer: u64,
    pub(crate) next_req: u64,
    pub(crate) next_search: u64,
    pub(crate) now: Stamp,
    pub(crate) last_view: Option<View>,
    pub(crate) last_tray: Option<TrayStatus>,
    pub(crate) degraded: Vec<String>,
    /// The slot chosen last (what a failed action is about).
    pub(crate) last_origin: Option<Origin>,
    /// Set while the action of a slot is dispatched, so plugin requests remember their slot.
    pub(crate) cur_origin: Option<Origin>,
    /// The target window of the action being dispatched, and of the requests waiting to be sent.
    pub(crate) cur_target: Option<u64>,
    pub(crate) req_targets: BTreeMap<RequestId, u64>,
    pub(crate) req_origins: BTreeMap<RequestId, Origin>,
    pub(crate) out: Vec<Effect>,
}

/// The steps of a chain that are still to do, with what they were chosen with.
#[derive(Debug, Clone)]
pub(crate) struct PendingSteps {
    pub steps: VecDeque<ResolvedAction>,
    pub selection: Option<String>,
    pub target: Option<u64>,
    pub origin: Option<Origin>,
}

impl State {
    pub fn new(caps: Capabilities) -> Self {
        Self {
            caps,
            config: Arc::new(Config::default()),
            config_rev: 0,
            pending_config: None,
            menus: BTreeMap::new(),
            cycle: Vec::new(),
            monitors: Vec::new(),
            context: Context::default(),
            raw_scale: 1.0,
            m: Machine::default(),
            plugins: Plugins::default(),
            player: Player::default(),
            search: None,
            fields: Fields::default(),
            pending_selection: BTreeMap::new(),
            pending_steps: BTreeMap::new(),
            timers: Vec::new(),
            next_timer: 1,
            next_req: 1,
            next_search: 1,
            now: Stamp(0),
            last_view: None,
            last_tray: None,
            degraded: Vec::new(),
            last_origin: None,
            cur_origin: None,
            cur_target: None,
            req_targets: BTreeMap::new(),
            req_origins: BTreeMap::new(),
            out: Vec::new(),
        }
    }

    /// Sets the pointer-speed factor for raw deltas.
    pub fn set_raw_scale(&mut self, factor: f32) {
        self.raw_scale = factor;
    }

    pub fn mode(&self) -> MenuMode {
        self.m.mode
    }

    pub fn open_menu_id(&self) -> Option<&MenuId> {
        self.m.menu.as_ref()
    }

    /// Nesting depth of the open menu (0 = root wheel; 0 when closed).
    pub fn depth(&self) -> usize {
        self.m.levels.len().saturating_sub(1)
    }

    pub fn hot(&self) -> Option<usize> {
        self.m.hot
    }

    /// The virtual pointer (physical pixels).
    pub fn pointer(&self) -> haven_api::Point {
        self.m.p
    }

    /// The point direction is measured from (the newest level's origin).
    pub fn origin(&self) -> haven_api::Point {
        self.m.levels.last().map_or(self.m.p, |l| l.origin)
    }

    pub fn is_blind(&self) -> bool {
        self.m.mode != MenuMode::Closed && self.m.blind
    }

    /// The hook mode the machine wants now (`None` = hook not armed).
    pub fn hook_mode(&self) -> Option<FilterMode> {
        self.m.hook
    }

    /// A config swap is waiting for the menu to close.
    pub fn reload_pending(&self) -> bool {
        self.pending_config.is_some()
    }

    pub fn config(&self) -> &Arc<Config> {
        &self.config
    }

    /// The static view of every wheel of every menu, submenus of all levels included, plugin
    /// state laid over it (the renderer builds its caches from these ahead of the first open).
    pub fn all_views(&self) -> Vec<Arc<MenuView>> {
        fn walk(state: &State, wheel: &Wheel, out: &mut Vec<Arc<MenuView>>) {
            out.push(state.wheel_view(wheel));
            for slot in &wheel.slots {
                if let Some(ResolvedAction::Submenu(child)) = &slot.action {
                    walk(state, child, out);
                }
            }
        }
        let mut out = Vec::new();
        for m in self.menus.values() {
            walk(self, &m.wheel, &mut out);
        }
        out
    }

    /// Changes whenever a plugin's state (and so a slot's look) changes.
    pub fn plugin_rev(&self) -> u64 {
        self.plugins.rev
    }

    /// Plugin ids the supervisor knows with their state, for diagnostics.
    pub fn plugin_states(&self) -> Vec<(PluginId, PluginState, Option<String>)> {
        self.plugins
            .map
            .iter()
            .filter(|(_, s)| s.installed)
            .map(|(id, s)| (id.clone(), s.state, s.last_error.clone()))
            .collect()
    }

    /// The slot chosen last: where the wheel was and where the slot is written in the config.
    pub fn last_origin(&self) -> Option<&Origin> {
        self.last_origin.as_ref()
    }

    pub fn capabilities(&self) -> Capabilities {
        self.caps
    }

    pub(crate) fn emit(&mut self, e: Effect) {
        self.out.push(e);
    }

    pub(crate) fn log(&mut self, level: LogLevel, target: &str, message: impl Into<String>) {
        self.emit(Effect::Log(LogEntry {
            level,
            target: target.to_owned(),
            message: message.into(),
        }));
    }

    pub(crate) fn new_req(&mut self) -> RequestId {
        let r = RequestId(self.next_req);
        self.next_req += 1;
        r
    }

    // ---- timers ----

    pub(crate) fn set_timer(&mut self, kind: TimerKind, after_ms: u32) {
        self.cancel_timer(&kind);
        let id = TimerId(self.next_timer);
        self.next_timer += 1;
        self.timers.push((id, kind));
        self.emit(Effect::SetTimer(TimerSpec { id, after_ms }));
    }

    pub(crate) fn cancel_timer(&mut self, kind: &TimerKind) {
        if let Some(i) = self.timers.iter().position(|(_, k)| k == kind) {
            let (id, _) = self.timers.remove(i);
            self.emit(Effect::CancelTimer(id));
        }
    }

    pub(crate) fn cancel_timers_where(&mut self, pred: impl Fn(&TimerKind) -> bool) {
        let ids: Vec<TimerId> = self
            .timers
            .iter()
            .filter(|(_, k)| pred(k))
            .map(|(id, _)| *id)
            .collect();
        self.timers.retain(|(_, k)| !pred(k));
        for id in ids {
            self.emit(Effect::CancelTimer(id));
        }
    }

    // ---- toasts ----

    /// Shows a toast. While a menu is open the same `key` is shown once per opening. In blind
    /// mode there is no window to show it in: it goes to the log only.
    pub(crate) fn toast(&mut self, key: &str, kind: ToastKind, text: impl Into<String>) {
        self.toast_full(key, kind, text, None, None);
    }

    /// A toast with the full error text and the slot it is about (shown when no menu is open).
    pub(crate) fn toast_full(
        &mut self,
        key: &str,
        kind: ToastKind,
        text: impl Into<String>,
        detail: Option<String>,
        origin: Option<Origin>,
    ) {
        let text = text.into();
        let open = self.m.mode != MenuMode::Closed;
        if open {
            if self.m.shown_toasts.iter().any(|k| k == key) {
                return;
            }
            self.m.shown_toasts.push(key.to_owned());
        }
        if open && self.m.blind {
            self.log(LogLevel::Info, "toast", text);
            return;
        }
        if open {
            self.m.toast = Some(ToastView::plain(kind, text.clone()));
            self.set_timer(TimerKind::ToastHide, TOAST_MS);
        }
        self.emit(Effect::Toast(Toast {
            key: key.to_owned(),
            kind,
            text,
            detail,
            origin,
        }));
    }

    // ---- environment ----

    fn on_env(&mut self, event: haven_api::EnvEvent) {
        use haven_api::EnvEvent;
        let open = self.m.mode != MenuMode::Closed;
        match event {
            EnvEvent::SessionLock => {
                if open {
                    self.cancel_menu(CloseReason::SessionLock);
                }
            }
            EnvEvent::DesktopSwitch => {
                if open {
                    self.cancel_menu(CloseReason::DesktopSwitch);
                }
            }
            EnvEvent::ForegroundChanged(info) => self.on_front_changed(info),
            EnvEvent::DisplayChanged(list) => {
                let changed = self.monitors != list;
                self.monitors = list;
                if open && changed {
                    self.cancel_menu(CloseReason::Display);
                }
            }
        }
    }

    /// The menu never takes the focus, so most front window changes (late notices, windows
    /// that come up by themselves) leave it open.
    fn on_front_changed(&mut self, info: ForegroundInfo) {
        let prev = self.context.foreground.replace(info.clone());
        if self.m.mode == MenuMode::Closed {
            return;
        }
        let new_window = prev.as_ref().is_none_or(|p| p.window != info.window);
        let exclusive = info.fullscreen == FullscreenKind::Exclusive
            && (new_window
                || prev.as_ref().is_some_and(|p| p.fullscreen != FullscreenKind::Exclusive));
        // `elevated` means a window haven cannot control: it is elevated and haven is not.
        let elevated = info.elevated && (new_window || prev.is_some_and(|p| !p.elevated));
        let passive = self.caps.key_capture == haven_api::KeyCaptureMode::Passive;
        if exclusive {
            self.cancel_menu(CloseReason::FrontExclusive);
        } else if elevated {
            self.cancel_menu(CloseReason::FrontElevated);
        } else if self.m.switch_keys && passive {
            self.blur_or_close(self.now, CloseReason::SwitchKeys);
        } else if matches!(self.m.mode, MenuMode::Hold | MenuMode::Sticky) && passive {
            // Compared with the window the wheel was opened over, not with the last one.
            let other = info.window != self.m.fg.window || info.exe != self.m.fg.exe;
            if other && self.now.since(self.m.pressed_at) >= WHEEL_SETTLE_FRONT_MS {
                self.cancel_menu(CloseReason::WheelFront);
            }
        }
    }

    fn on_context(&mut self, ctx: Context) {
        if ctx.cursor.is_some() || self.caps.cursor_position {
            self.context.cursor = ctx.cursor;
        }
        if ctx.foreground.is_some() {
            self.context.foreground = ctx.foreground;
        }
        if let Some(m) = ctx.monitors {
            self.monitors = m;
        }
    }

    fn on_platform(&mut self, event: PlatformEvent) {
        match event {
            PlatformEvent::Hotkey(e) => self.on_hotkey(&e),
            PlatformEvent::Pointer(d) => self.on_pointer(&d),
            PlatformEvent::Key(k) => self.on_key(&k),
            PlatformEvent::FocusLost(at) => {
                if self.caps.key_capture == haven_api::KeyCaptureMode::TakesFocus
                    && self.m.mode != MenuMode::Closed
                {
                    if self.m.mode == MenuMode::Search && self.m.field_focused {
                        self.blur_or_close(at, CloseReason::FocusLost);
                    } else {
                        self.cancel_menu(CloseReason::FocusLost);
                    }
                }
            }
            PlatformEvent::Env { event, .. } => self.on_env(event),
            PlatformEvent::Tray { command, .. } => match command {
                TrayCommand::OpenConfig => self.emit(Effect::Builtin(haven_api::Builtin::Settings)),
                TrayCommand::ConfigReference => {
                    self.emit(Effect::Builtin(haven_api::Builtin::ConfigReference));
                }
                TrayCommand::Reload => self.emit(Effect::Builtin(haven_api::Builtin::Reload)),
                TrayCommand::ShowLog => self.emit(Effect::Builtin(haven_api::Builtin::ShowLog)),
                TrayCommand::Quit => self.emit(Effect::Builtin(haven_api::Builtin::Quit)),
                TrayCommand::RestartPlugin(p) => self.restart_plugin(&p),
                // the app pauses and resumes by itself
                TrayCommand::Pause | TrayCommand::Resume => {}
            },
            PlatformEvent::MouseClick(_) => self.on_mouse_click(),
            PlatformEvent::HubMouse { input, at } => self.on_hub_mouse(input, at),
            PlatformEvent::SideButton { forward, at } => self.on_side_button(forward, at),
            PlatformEvent::OutsideClick(at) => self.on_outside_click(at),
            PlatformEvent::ListScroll { lines, .. } => self.search_scroll(lines),
            PlatformEvent::Pinned { id, event, at } => self.on_pinned(id, event, at),
            PlatformEvent::Ui { event, at } => self.on_ui(event, at),
            PlatformEvent::Done(c) => {
                self.log(
                    LogLevel::Debug,
                    "done",
                    format!("{:?} {}", c.source, c.kind),
                );
            }
            PlatformEvent::Failed(f) => {
                self.log(
                    LogLevel::Error,
                    "failed",
                    format!("{:?} {}: {}", f.source, f.kind, f.detail),
                );
                let short = short_failure(&f.kind);
                let text = match &f.origin {
                    Some(o) => format!("{}: {short}", o.label),
                    None => capitalise(&short),
                };
                let key = f.key();
                self.toast_full(&key, ToastKind::Error, text, Some(f.detail), f.origin);
            }
            PlatformEvent::ThreadDied { name, .. } => {
                self.log(LogLevel::Error, "thread", format!("{name} died"));
                if self.m.mode != MenuMode::Closed {
                    self.cancel_menu(CloseReason::ThreadDied);
                }
                if !self.degraded.contains(&name) {
                    self.degraded.push(name);
                }
            }
        }
    }

    fn on_ui(&mut self, event: haven_api::UiEvent, at: Stamp) {
        use haven_api::UiEvent;
        match event {
            UiEvent::PinButton => self.pin_menu_field(),
            UiEvent::PanelFocus => self.focus_field(at),
            UiEvent::PanelClose => {
                if self.m.mode != MenuMode::Closed {
                    self.cancel_menu(CloseReason::PanelClose);
                }
            }
            UiEvent::FieldSelect { anchor, caret } => {
                // A click in the field while the wheel is up (the mouse hook lets it through)
                // is the switch to the field, as a click anywhere else is.
                self.on_mouse_click();
                if self.m.mode == MenuMode::Search {
                    self.focus_field(at);
                    self.fields.menu.set_selection(anchor, caret);
                }
            }
            UiEvent::ListSide { above } => self.fields.list_above = above,
            UiEvent::RowClick { index, action } => {
                if self.m.mode == MenuMode::Search && !self.m.field_focused {
                    self.focus_field(at);
                }
                self.search_click(index, action);
            }
            UiEvent::FieldPos { pos } => self.m.field_pos = Some(pos),
            UiEvent::PanelMoved { .. }
            | UiEvent::CardButton { .. }
            | UiEvent::CardDismissed { .. }
            | UiEvent::PanelHover { .. }
            | UiEvent::FieldMouse { .. }
            | UiEvent::PinnedMouse { .. } => {}
        }
    }

    fn on_command(&mut self, command: CliCommand, at: Stamp) {
        match command {
            CliCommand::Open { menu } => {
                let same = self.m.menu.as_ref() == Some(&menu);
                match self.m.mode {
                    MenuMode::Closed => self.open_menu(&menu, at, false),
                    MenuMode::Closing => {}
                    _ if same => self.cancel_menu(CloseReason::Cli),
                    _ => {
                        self.cancel_menu(CloseReason::Cli);
                        self.open_menu(&menu, at, false);
                    }
                }
            }
            CliCommand::Close => {
                if self.m.mode != MenuMode::Closed {
                    self.cancel_menu(CloseReason::Cli);
                }
            }
            CliCommand::Reload => self.emit(Effect::Builtin(haven_api::Builtin::Reload)),
            CliCommand::Quit => self.emit(Effect::Builtin(haven_api::Builtin::Quit)),
            CliCommand::ResetFailedPlugins => self.reset_failed_plugins(),
            CliCommand::State => {}
        }
    }

    fn on_timer(&mut self, fired: TimerFired) {
        let Some(i) = self.timers.iter().position(|(id, _)| *id == fired.id) else {
            return;
        };
        let (_, kind) = self.timers.remove(i);
        let at = fired.at;
        match kind {
            TimerKind::Flash => self.finish_close(),
            TimerKind::MaxOpen => self.on_max_open(at),
            TimerKind::ToastHide => self.m.toast = None,
            TimerKind::SearchDebounce => self.search_issue(at),
            TimerKind::SearchRows(id) => self.search_rows_due(id),
            TimerKind::EnterWait => self.search_enter_expired(),
            TimerKind::HubUpdate => self.apply_hub(at),
            other => self.plugin_timer(other, at),
        }
    }

    // ---- config ----

    fn on_config(&mut self, result: Result<Arc<Config>, Vec<Issue>>) {
        match result {
            Err(issues) => {
                let first = issues
                    .iter()
                    .find(|i| i.severity == haven_api::Severity::Error)
                    .or(issues.first());
                let text = first.map_or_else(
                    || "configuration rejected".to_owned(),
                    |i| format!("configuration rejected, last good kept: {i}"),
                );
                self.log(LogLevel::Warn, "config", text.clone());
                self.toast("config_rejected", ToastKind::Warning, text);
            }
            Ok(cfg) => {
                if self.m.mode == MenuMode::Closed {
                    self.apply_config(cfg);
                } else {
                    // A reload while a menu is open waits until it closes (design 7).
                    self.pending_config = Some(cfg);
                }
            }
        }
    }

    pub(crate) fn apply_config(&mut self, cfg: Arc<Config>) {
        self.config_rev += 1;
        let (menus, problems) = resolve_config(&cfg, self.config_rev);
        for p in problems {
            self.log(LogLevel::Warn, "config", p);
        }
        let mut set = Vec::new();
        for m in menus.values() {
            if let (Some(h), None) = (&m.hotkey, &m.disabled) {
                set.push(HotkeyBinding {
                    menu: m.id.clone(),
                    hotkey: h.clone(),
                });
            }
        }
        match cfg.search.direct_hotkey.trim() {
            "" => {}
            text => match text.parse::<haven_api::Hotkey>() {
                Ok(hotkey) => set.push(HotkeyBinding {
                    menu: MenuId::new(haven_api::DIRECT_SEARCH_MENU),
                    hotkey,
                }),
                Err(e) => self.log(
                    LogLevel::Warn,
                    "config",
                    format!("search.direct_hotkey `{text}`: {e}"),
                ),
            },
        }
        // The map is by name, and the sort keeps that for the menus the text does not place.
        self.cycle = menus
            .values()
            .filter(|m| m.disabled.is_none())
            .map(|m| m.id.clone())
            .collect();
        self.cycle.sort_by_key(|id| {
            let menu = cfg.menus.get(&id.to_string());
            menu.and_then(|m| m.place).unwrap_or(usize::MAX)
        });
        self.menus = menus;
        self.config = cfg;
        self.pending_config = None;
        self.plugins_config_changed();
        self.read_music_settings();
        self.sync_music_plugin();
        self.emit(Effect::SetHotkeys(set));
    }

    // ---- view ----

    /// The wheel's static view with plugin state laid over its slots.
    fn wheel_view(&self, wheel: &Wheel) -> Arc<MenuView> {
        if !wheel.has_plugin_slots {
            return wheel.view.clone();
        }
        let mut view = (*wheel.view).clone();
        for (sv, slot) in view.slots.iter_mut().zip(&wheel.slots) {
            if sv.dim.is_some() {
                continue;
            }
            if let Some(plugin) = slot.plugin() {
                sv.dim = self.plugin_dim(&plugin);
            }
        }
        // the layers depend on the dim looks only, not on every plugin state change
        let dims: Vec<u64> = view
            .slots
            .iter()
            .map(|s| s.dim.as_ref().map_or(0, |d| mix_rev(&[d.kind as u64 + 1])))
            .collect();
        view.slot_rev = (view.slot_rev & !0xFFFF_FFFF) | (mix_rev(&dims) & 0xFFFF_FFFF);
        Arc::new(view)
    }

    /// The frame the renderer should show now. Targets only: no animation state.
    pub fn view(&self) -> View {
        let m = &self.m;
        let closed = || {
            let mut v = View::closed();
            v.dynamic.pinned = self.pinned_views();
            // The result list of a pinned field is drawn while no menu is open.
            v.dynamic.search = self.search_view().filter(|s| s.pinned.is_some());
            v
        };
        if m.mode == MenuMode::Closed {
            return closed();
        }
        if m.kind == crate::menu::Kind::Direct {
            return View {
                menu: None,
                dynamic: DynView {
                    mode: ViewMode::Search,
                    monitor: m.monitor.clone(),
                    centre: m.field_at,
                    dot: m.p,
                    search: self.search_view(),
                    field: self.field_view(),
                    wheel_visible: false,
                    pinned: self.pinned_views(),
                    toast: m.toast.clone(),
                    ..DynView::default()
                },
            };
        }
        let Some(level) = m.levels.last() else {
            return closed();
        };
        let mode = match m.mode {
            MenuMode::Closed => return closed(),
            MenuMode::Hold => ViewMode::Hold,
            MenuMode::Sticky => ViewMode::Sticky,
            MenuMode::Search => ViewMode::Search,
            MenuMode::Closing => ViewMode::Closing,
        };
        let trail = m.levels[..m.levels.len() - 1]
            .iter()
            .map(|l| TrailLevel {
                menu: self.wheel_view(&l.wheel),
                centre: l.centre,
                chosen: l.chosen.unwrap_or(0),
            })
            .collect();
        View {
            menu: Some(self.wheel_view(&level.wheel)),
            dynamic: DynView {
                mode,
                monitor: m.monitor.clone(),
                centre: level.centre,
                trail,
                hot: m.hot,
                flash: m.flash,
                hot_progress: self.hot_progress(),
                dot: self.dot(),
                search: self.search_view(),
                field: self.field_view(),
                wheel_visible: m.mode != MenuMode::Search,
                pinned: self.pinned_views(),
                toast: m.toast.clone(),
                card: None,
                anchor: None,
                player: self.player_view(),
            },
        }
    }

    /// Pointer progress toward the launch distance for the hot slot; 1 while a slot flashes.
    fn hot_progress(&self) -> f32 {
        if self.m.flash.is_some() {
            return 1.0;
        }
        if self.m.hot.is_none() || !matches!(self.m.mode, MenuMode::Hold | MenuMode::Sticky) {
            return 0.0;
        }
        let Some(wheel) = self.active_wheel() else {
            return 0.0;
        };
        let t = &self.config.tuning;
        let dpi = self.m.dpi;
        let dead = t.dead_zone * dpi;
        let launch = wheel.launch_radius(t.launch_at) * dpi;
        // On a semicircle the red line grows from the rest point.
        let (from, launch) = match self.m.levels.last() {
            Some(l) if wheel.view.band => (l.rest.len(), launch),
            _ => (dead, launch.max(dead)),
        };
        crate::geom::launch_progress((self.m.p - self.origin()).len(), from, launch)
    }

    fn search_view(&self) -> Option<haven_api::SearchView> {
        let max = self.max_rows();
        self.search.as_ref().map(|s| s.view(max))
    }

    fn present(&mut self) {
        if self.m.blind && self.m.mode != MenuMode::Closed {
            return;
        }
        let v = self.view();
        if self.last_view.as_ref() == Some(&v) {
            return;
        }
        if self.last_view.is_none() && v == View::closed() {
            return;
        }
        self.last_view = Some(v.clone());
        self.emit(Effect::Present(Box::new(v)));
    }

    // ---- tray ----

    fn sync_tray(&mut self) {
        let mut level = TrayLevel::Ok;
        let mut tip = Vec::new();
        let mut restartable = Vec::new();
        for (id, text, lvl, can_restart) in self.plugin_health() {
            if lvl == TrayLevel::Failed || (lvl == TrayLevel::Degraded && level == TrayLevel::Ok) {
                level = lvl;
            }
            tip.push(format!("{id}: {text}"));
            if can_restart {
                restartable.push(id);
            }
        }
        for name in &self.degraded {
            if level == TrayLevel::Ok {
                level = TrayLevel::Degraded;
            }
            tip.push(format!("{name} stopped"));
        }
        let status = TrayStatus {
            level,
            tooltip: tip.join("; "),
            restartable,
            paused_by_hand: false,
        };
        let baseline = TrayStatus {
            level: TrayLevel::Ok,
            tooltip: String::new(),
            restartable: Vec::new(),
            paused_by_hand: false,
        };
        if self.last_tray.as_ref().unwrap_or(&baseline) != &status {
            self.last_tray = Some(status.clone());
            self.emit(Effect::Tray(status));
        }
    }

    pub(crate) fn plugin_dim(&self, plugin: &PluginId) -> Option<Dim> {
        let (kind, text) = self.plugin_dim_info(plugin)?;
        Some(Dim { kind, text })
    }

    fn finish(&mut self) -> Vec<Effect> {
        self.sync_player();
        self.sync_hook();
        self.sync_fields();
        self.present();
        self.sync_tray();
        std::mem::take(&mut self.out)
    }
}

/// What went wrong, in a few plain words, from the failure code.
fn short_failure(kind: &str) -> String {
    match kind {
        "launch" => "could not start the program".to_owned(),
        "open" => "could not open the target".to_owned(),
        "inject" => "could not send the keys".to_owned(),
        "plugin_spawn" => "a plugin did not start".to_owned(),
        other => other.replace('_', " "),
    }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// Applies one message and returns what the outside must do. Pure: no clock, no IO.
pub fn update(state: &mut State, msg: Msg) -> Vec<Effect> {
    if let Some(at) = msg.at() {
        state.now = state.now.max(at);
    }
    match msg {
        Msg::Platform(e) => state.on_platform(e),
        Msg::Timer(t) => state.on_timer(t),
        Msg::Plugin(p) => state.on_plugin(p),
        Msg::Config(r) => state.on_config(r),
        Msg::Command { command, at } => state.on_command(command, at),
        Msg::Selection(s) => state.on_selection(s),
        Msg::RunEnded(r) => state.on_run_ended(&r),
        Msg::Context(c) => state.on_context(c),
        Msg::Foreground(fg) => state.context.foreground = fg,
        Msg::InputLost { .. } => {
            if state.m.mode != MenuMode::Closed {
                state.cancel_menu(CloseReason::ThreadDied);
            }
        }
        Msg::Clipboard(c) => state.on_clipboard(c),
        Msg::RestoreFields(s) => state.restore_fields(s),
    }
    state.finish()
}

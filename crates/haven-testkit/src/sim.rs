//! A scripted clock around `State`: feeds `Msg`s with stamps, fires the timers the core asked
//! for when the clock passes them, and keeps every effect for assertions.

use haven_api::{
    Builtin, Capabilities, CliCommand, Config, EnvEvent, ForegroundInfo, HookCmd, HotkeyEdge,
    HotkeyEvent, Key, KeyCode, KeyEvent, KeyName, Mods, OverlayCmd, PlatformEvent, PluginId, Point,
    PointerCmd, PointerDelta, RequestId, SearchId, SearchRow, Stamp, TimerFired, TimerId, Toast,
    Vector, View, ViewMode,
};
use haven_api::{FieldId, PinnedEvent, UiEvent};
use haven_core::{
    ClipboardDone, Context, Effect, Msg, PluginCall, PluginEffectPlaceholder, PluginFact, PluginMsgPlaceholder,
    State, WaitedRun, update,
};

use crate::fixtures::{arc, std_config, std_monitor};

/// Where the cursor is at open: the middle of the standard monitor, so every capability
/// profile (with or without cursor position) anchors at the same point.
pub const CURSOR: Point = Point { x: 960.0, y: 540.0 };

/// Ctrl held.
pub const CTRL: Mods = Mods {
    shift: false,
    ctrl: true,
    alt: false,
    win: false,
};
/// Ctrl and Shift held.
pub const CTRL_SHIFT: Mods = Mods {
    shift: true,
    ctrl: true,
    alt: false,
    win: false,
};

pub struct Sim {
    pub state: State,
    pub caps: Capabilities,
    /// Scripted clock, milliseconds.
    pub now: u64,
    /// Foreground handed over with the next open.
    pub foreground: ForegroundInfo,
    pub dpi: f32,
    /// Cursor position handed over with the next open.
    pub cursor: Point,
    timers: Vec<(TimerId, u64)>,
    /// Every effect since the start, in order.
    pub all: Vec<Effect>,
    /// Effects of the last `send` (or of the last `advance`, all steps).
    pub last: Vec<Effect>,
    mark: usize,
}

impl Sim {
    /// A sim with the standard config loaded.
    pub fn new(caps: Capabilities) -> Self {
        Self::with_config(caps, std_config(), 1.0)
    }

    pub fn with_config(caps: Capabilities, cfg: Config, dpi: f32) -> Self {
        let mut sim = Self {
            state: State::new(caps),
            caps,
            now: 1000,
            foreground: ForegroundInfo {
                exe: "notepad.exe".to_owned(),
                title: "t".to_owned(),
                window: 1,
                ..ForegroundInfo::default()
            },
            dpi,
            cursor: CURSOR,
            timers: Vec::new(),
            all: Vec::new(),
            last: Vec::new(),
            mark: 0,
        };
        sim.send(Msg::Context(Context {
            cursor: None,
            foreground: Some(sim.foreground.clone()),
            monitors: Some(vec![std_monitor(dpi)]),
        }));
        sim.send(Msg::Config(Ok(arc(cfg))));
        sim
    }

    pub fn stamp(&self) -> Stamp {
        Stamp(self.now)
    }

    /// Feeds one message at the current time; returns its effects.
    pub fn send(&mut self, msg: Msg) -> Vec<Effect> {
        let fx = update(&mut self.state, msg);
        for e in &fx {
            match e {
                Effect::SetTimer(t) => {
                    self.timers.push((t.id, self.now + u64::from(t.after_ms)));
                }
                Effect::CancelTimer(id) => self.timers.retain(|(i, _)| i != id),
                _ => {}
            }
        }
        self.all.extend(fx.iter().cloned());
        self.last.clone_from(&fx);
        fx
    }

    /// Moves the clock forward, firing due timers in order (each at its own due time).
    pub fn advance(&mut self, ms: u64) -> Vec<Effect> {
        let target = self.now + ms;
        let mut collected = Vec::new();
        loop {
            let next = self
                .timers
                .iter()
                .filter(|(_, due)| *due <= target)
                .min_by_key(|(_, due)| *due)
                .copied();
            let Some((id, due)) = next else { break };
            self.timers.retain(|(i, _)| *i != id);
            self.now = self.now.max(due);
            let at = Stamp(self.now);
            collected.extend(self.send(Msg::Timer(TimerFired { id, at })));
        }
        self.now = target;
        self.last.clone_from(&collected);
        collected
    }

    /// Sets the absolute clock (must not go back).
    pub fn at(&mut self, ms: u64) -> Vec<Effect> {
        assert!(ms >= self.now, "clock goes back: {} -> {ms}", self.now);
        self.advance(ms - self.now)
    }

    /// Effects since the last call to this function (for step-by-step assertions).
    pub fn take(&mut self) -> Vec<Effect> {
        let out = self.all[self.mark..].to_vec();
        self.mark = self.all.len();
        out
    }

    pub fn pending_timers(&self) -> usize {
        self.timers.len()
    }

    // ---- input helpers ----

    fn context(&mut self) {
        self.send(Msg::Context(Context {
            cursor: Some(self.cursor),
            foreground: Some(self.foreground.clone()),
            monitors: None,
        }));
    }

    pub fn press(&mut self, menu: &str) -> Vec<Effect> {
        self.context();
        self.hotkey(menu, HotkeyEdge::Pressed)
    }

    pub fn release(&mut self, menu: &str) -> Vec<Effect> {
        self.hotkey(menu, HotkeyEdge::Released)
    }

    fn hotkey(&mut self, menu: &str, edge: HotkeyEdge) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::Hotkey(HotkeyEvent {
            menu: menu.into(),
            edge,
            at,
        })))
    }

    /// A tap of the hotkey: press, 50 ms, release. Without release support the press alone is
    /// the tap (the menu opens Sticky).
    pub fn tap(&mut self, menu: &str) {
        self.press(menu);
        if self.caps.hotkey_release {
            self.advance(50);
            self.release(menu);
        }
    }

    pub fn command(&mut self, command: CliCommand) -> Vec<Effect> {
        self.context();
        let at = self.stamp();
        self.send(Msg::Command { command, at })
    }

    pub fn pointer(&mut self, dx: f32, dy: f32) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::Pointer(PointerDelta {
            delta: Vector::new(dx, dy),
            at,
        })))
    }

    /// Moves the virtual pointer to `dist` physical pixels from the current origin, in direction
    /// `angle` (degrees clockwise from up).
    pub fn aim(&mut self, angle: f32, dist: f32) -> Vec<Effect> {
        let o = self.state.origin();
        let target = Point::new(
            o.x + dist * angle.to_radians().sin(),
            o.y - dist * angle.to_radians().cos(),
        );
        let p = self.state.pointer();
        self.pointer(target.x - p.x, target.y - p.y)
    }

    pub fn key(&mut self, name: KeyName) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::Key(KeyEvent {
            key: Key::Code(KeyCode {
                name,
                vk: 0,
                scan: 0,
                mods: Mods::default(),
                repeat: false,
            }),
            at,
            repeat: false,
            shift: false,
        })))
    }

    /// A named key with modifiers held.
    pub fn key_with(&mut self, name: KeyName, mods: Mods) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::Key(KeyEvent {
            key: Key::Code(KeyCode {
                name,
                vk: 0,
                scan: 0,
                mods,
                repeat: false,
            }),
            at,
            repeat: false,
            shift: false,
        })))
    }

    /// Ctrl+`letter` (lowercase).
    pub fn ctrl(&mut self, letter: char) -> Vec<Effect> {
        self.key_with(KeyName::Letter(letter), CTRL)
    }

    /// Ctrl+Shift+`letter`.
    pub fn ctrl_shift(&mut self, letter: char) -> Vec<Effect> {
        self.key_with(KeyName::Letter(letter), CTRL_SHIFT)
    }

    /// A bare Ctrl tap (Ctrl down and up with no key between).
    pub fn ctrl_tap(&mut self) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::Key(KeyEvent {
            key: Key::CtrlTap,
            at,
            repeat: false,
            shift: false,
        })))
    }

    /// A Win key pressed and released on its own.
    pub fn win_tap(&mut self) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::Key(KeyEvent {
            key: Key::WinTap,
            at,
            repeat: false,
            shift: false,
        })))
    }

    /// A named key with its virtual key code and modifiers.
    pub fn key_vk(&mut self, name: KeyName, vk: u32, mods: Mods) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::Key(KeyEvent {
            key: Key::Code(KeyCode {
                name,
                vk,
                scan: 0,
                mods,
                repeat: false,
            }),
            at,
            repeat: false,
            shift: false,
        })))
    }

    /// A left click while the mouse hook is armed.
    pub fn click(&mut self) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::MouseClick(at)))
    }

    /// A left or right click outside the panel while observing outside clicks.
    pub fn outside_click(&mut self) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::OutsideClick(at)))
    }

    /// The mouse wheel over the list.
    pub fn scroll(&mut self, lines: i32) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::ListScroll { lines, at }))
    }

    /// The answer to a clipboard read.
    pub fn clipboard(&mut self, request: RequestId, text: Option<&str>) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Clipboard(ClipboardDone {
            request,
            result: Ok(text.map(str::to_owned)),
            at,
        }))
    }

    /// An event of a pinned field's window.
    pub fn pinned(&mut self, id: FieldId, event: PinnedEvent) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::Pinned { id, event, at }))
    }

    /// A UI event (pin button and so on).
    pub fn ui(&mut self, event: UiEvent) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::Ui { event, at }))
    }

    /// The request id of the last clipboard read in the effects.
    pub fn clipboard_request(fx: &[Effect]) -> Option<RequestId> {
        fx.iter().find_map(|e| match e {
            Effect::ReadClipboard(r) => Some(*r),
            _ => None,
        })
    }

    pub fn text(&mut self, t: &str) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::Key(KeyEvent {
            key: Key::Text(t.to_owned()),
            at,
            repeat: false,
            shift: false,
        })))
    }

    pub fn type_str(&mut self, s: &str) {
        for ch in s.chars() {
            self.text(&ch.to_string());
        }
    }

    pub fn env(&mut self, event: EnvEvent) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::Env { event, at }))
    }

    pub fn focus_lost(&mut self) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Platform(PlatformEvent::FocusLost(at)))
    }

    pub fn set_foreground(&mut self, fg: ForegroundInfo) {
        self.foreground = fg;
        self.send(Msg::Context(Context {
            cursor: None,
            foreground: Some(self.foreground.clone()),
            monitors: None,
        }));
    }

    // ---- plugin helpers ----

    pub fn discover(
        &mut self,
        plugin: &str,
        prestart: bool,
        searchable: bool,
        keyword: Option<&str>,
    ) {
        self.discover_keep_open(plugin, prestart, searchable, keyword, false);
    }

    pub fn discover_keep_open(
        &mut self,
        plugin: &str,
        prestart: bool,
        searchable: bool,
        keyword: Option<&str>,
        keep_open_on_blur: bool,
    ) {
        self.plugin_fact(
            plugin,
            PluginFact::Discovered {
                prestart,
                searchable,
                keyword: keyword.map(str::to_owned),
                selection_actions: Vec::new(),
                deadlines: haven_protocol::DeadlineOverrides::default(),
                keep_open_on_blur,
            },
        );
    }

    pub fn plugin_fact(&mut self, plugin: &str, fact: PluginFact) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Plugin(PluginMsgPlaceholder {
            plugin: PluginId::new(plugin),
            at,
            fact,
        }))
    }

    pub fn plugin_ready(&mut self, plugin: &str) -> Vec<Effect> {
        self.plugin_fact(plugin, PluginFact::Ready)
    }

    pub fn plugin_exit(&mut self, plugin: &str) -> Vec<Effect> {
        self.plugin_fact(plugin, PluginFact::Exited { code: Some(1) })
    }

    /// The whole answer of a plugin in one batch (the last one).
    pub fn search_items(&mut self, plugin: &str, search: SearchId, titles: &[&str]) -> Vec<Effect> {
        self.search_batch(plugin, search, titles, true)
    }

    /// One batch of an answer; `done` marks the plugin's last.
    pub fn search_batch(
        &mut self,
        plugin: &str,
        search: SearchId,
        titles: &[&str],
        done: bool,
    ) -> Vec<Effect> {
        let items = titles
            .iter()
            .map(|t| haven_core::PluginSearchItem {
                row: SearchRow {
                    new: false,
                    title: (*t).to_owned(),
                    subtitle: None,
                    plugin: plugin.to_owned(),
                    icon: None,
                    dim: false,
                    id: String::new(),
                    loading: false,
                },
                copy_text: None,
                fill_text: None,
                replaces: None,
            })
            .collect();
        self.search_batch_items(plugin, search, items, done)
    }

    /// One batch of rich rows (with optional `copy_text` / `fill_text`); `done` marks the
    /// plugin's last.
    pub fn search_batch_items(
        &mut self,
        plugin: &str,
        search: SearchId,
        items: Vec<haven_core::PluginSearchItem>,
        done: bool,
    ) -> Vec<Effect> {
        self.plugin_fact(
            plugin,
            PluginFact::SearchItems {
                search,
                items,
                done,
            },
        )
    }

    pub fn selection_done(&mut self, request: RequestId, text: &str) -> Vec<Effect> {
        let at = self.stamp();
        self.send(Msg::Selection(haven_core::SelectionDone {
            request,
            result: Ok(text.to_owned()),
            at,
        }))
    }

    // ---- queries over the effect log ----

    pub fn view(&self) -> View {
        self.state.view()
    }

    pub fn view_mode(&self) -> ViewMode {
        self.state.view().dynamic.mode
    }

    /// The newest `Present` in `fx`.
    pub fn last_present(fx: &[Effect]) -> Option<View> {
        fx.iter().rev().find_map(|e| match e {
            Effect::Present(v) => Some((**v).clone()),
            _ => None,
        })
    }

    pub fn toasts(fx: &[Effect]) -> Vec<Toast> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Toast(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn runs(fx: &[Effect]) -> Vec<String> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Run(r) | Effect::RunAndWait(WaitedRun { action: r, .. }) => Some(r.exe.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn has_show(fx: &[Effect]) -> bool {
        fx.iter()
            .any(|e| matches!(e, Effect::Overlay(OverlayCmd::Show(_))))
    }

    pub fn has_hide(fx: &[Effect]) -> bool {
        fx.iter()
            .any(|e| matches!(e, Effect::Overlay(OverlayCmd::Hide)))
    }

    pub fn hook_cmds(fx: &[Effect]) -> Vec<HookCmd> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Hook(h) => Some(*h),
                _ => None,
            })
            .collect()
    }

    pub fn pointer_cmds(fx: &[Effect]) -> Vec<PointerCmd> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Pointer(p) => Some(*p),
                _ => None,
            })
            .collect()
    }

    pub fn plugin_effects(fx: &[Effect]) -> Vec<PluginEffectPlaceholder> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Plugin(p) => Some(p.clone()),
                _ => None,
            })
            .collect()
    }

    /// `Call` effects to `plugin` in `fx`.
    pub fn calls(fx: &[Effect], plugin: &str) -> Vec<(RequestId, PluginCall)> {
        Self::plugin_effects(fx)
            .into_iter()
            .filter_map(|p| match p {
                PluginEffectPlaceholder::Call {
                    plugin: id,
                    req,
                    call,
                    ..
                } if id.as_str() == plugin => Some((req, call)),
                _ => None,
            })
            .collect()
    }

    pub fn builtins(fx: &[Effect]) -> Vec<Builtin> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Builtin(b) => Some(*b),
                _ => None,
            })
            .collect()
    }
}

//! The owner thread: the one inbox, the core's `State`, and the executor of every effect.
//! Nothing else touches the state. It never blocks on the OS: launching, injecting, reading the
//! selection and the clipboard go to the worker pool, drawing goes to the render thread.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel as xb;
use haven_api::{
    ActionSpec, Builtin, CardButton, CardView, Clock, CliCommand, Completion, Component, Config,
    Failure, ForegroundInfo, FullscreenKind, Inject, InjectRequest, Issue, LogLevel, Origin, Os,
    PlatformEvent, PluginId, RequestId, Severity, Sink, Stamp, ToastKind, ToastView, UiEvent, View,
    TrayCommand, TrayLevel, TrayStatus, ViewMode, filter_key, CLOSE_BUTTON, OPEN_BUTTON,
};
use haven_config::io::{ConfigDirs, Loaded, Source, load_with};
use haven_core::{
    Context, Effect, MenuMode, Msg, PluginCall, PluginEffectPlaceholder, PluginFact, State,
    WaitedRun, menu::FRONT_REFUSAL, update,
};
use haven_host::Host;
use haven_protocol::host_api::{HostRequest, MenuItem};
use haven_protocol::rpc::{Id, RpcError};
use haven_protocol::PluginId as HostId;
use serde_json::{Value, json};

use crate::app::{Fault, Supervision};
use crate::backend::{Backend, SharedBackend};
use crate::editor;
use crate::inbox::{AppSink, AppTimer, ContextSource, Inbound, Inbox, Trace};
use crate::ipc::{Request, Response};
use crate::pause::{Pause, SendGate, front_verdict, uses_setting};
use crate::plugins::{Bridge, CallOut, Out, api_id, host_id, ok};
use crate::render::{RenderCmd, RenderHandle};
use crate::scheduler::Scheduler;
use crate::settings::WindowCommand;
use crate::state::{Snapshot, to_json};
use crate::workers::{Job, Reply, Workers};

/// How long a card nobody answers stays.
/// How often the owner tells the guard process it is alive.
const HEARTBEAT: Duration = Duration::from_secs(1);
/// The longest one request may keep the hotkeys away.
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// How long no window must be in front before a pause for a full-screen program ends.
const NOBODY_IN_FRONT: Duration = Duration::from_millis(300);
/// Fields are written this long after the last change.
const FIELDS_SAVE_DELAY: Duration = Duration::from_millis(500);
const CARD_MS: u64 = 30_000;
/// How long a plugin's toast stays over an open menu.
const TOAST_MS: u64 = 1400;
/// Ids the app makes up for its own requests start here, far from the core's counter.
const OWN_IDS: u64 = 1 << 48;
/// How long `quit` waits for the plugins to end by themselves.
const QUIT_WAIT: Duration = Duration::from_millis(1200);
/// Actions that start actions stop here.
const MAX_DEPTH: u8 = 4;

/// Steps of a chain that are still to do, each with its depth.
type Steps = VecDeque<(ActionSpec, u8)>;

/// Everything `Owner::new` needs from the outside.
pub struct OwnerInit {
    pub backend: Backend,
    pub inbox: Inbox,
    pub rx: xb::Receiver<Inbound>,
    pub dirs: ConfigDirs,
    pub os: Os,
    pub trace: Arc<Trace>,
    /// Wait before plugins that want it are started in the background.
    pub prestart_delay: Duration,
    pub note_time: Duration,
    pub cursor_refresh: Duration,
    pub supervision: Option<Arc<dyn Supervision>>,
    pub window: Option<WindowCommand>,
}

/// A message about a failed action, drawn alone where the wheel was.
struct Note {
    id: u64,
    kind: ToastKind,
    text: String,
    detail: Option<String>,
    origin: Option<Origin>,
    hovered: bool,
    /// Generation of the running timer; a restart on leave makes a new one.
    generation: u64,
    timer: u64,
}

/// What a details card is about: which slot, for "Edit slot".
struct ErrorCard {
    origin: Option<Origin>,
}

struct Card {
    id: RequestId,
    plugin: Option<HostId>,
    call_id: Option<Id>,
    title: String,
    body: String,
    buttons: Vec<CardButton>,
    /// `Some` for `host.menu.show`: the rows, to run the action of the chosen one.
    items: Option<Vec<MenuItem>>,
    timer: u64,
    error: Option<ErrorCard>,
}

pub struct Owner {
    state: State,
    backend: SharedBackend,
    rx: xb::Receiver<Inbound>,
    clock: Arc<dyn Clock>,
    scheduler: Scheduler,
    workers: Workers,
    render: RenderHandle,
    bridge: Bridge,
    context: Arc<ContextSource>,
    sink: Arc<dyn Sink>,
    dirs: ConfigDirs,
    os: Os,
    source: Source,
    issues: Vec<Issue>,
    queue: VecDeque<Msg>,
    last_view: View,
    foreground: Option<ForegroundInfo>,
    hotkeys: Vec<haven_api::HotkeyBinding>,
    /// What the last registration was refused, with the hotkey it was about.
    refused: Vec<(Option<haven_api::HotkeyBinding>, String)>,
    /// Why haven is paused.
    pause: Pause,
    /// What the workers ask before they send keys.
    gate: SendGate,
    /// The hotkeys are not registered because of the pause.
    keys_let_go: bool,
    /// Number of the latest pause to record a hotkey; the end of an older one is ignored.
    pause_gen: u64,
    /// The number of the running wait for a window to come in front.
    front_wait: Option<u64>,
    front_gen: u64,
    inbox: Inbox,
    window: Option<WindowCommand>,
    restarts: HashMap<String, u32>,
    card: Option<Card>,
    /// The key hook is armed in card mode by the app (not by the core).
    card_hook: bool,
    /// Plugin revision the last prewarm was made for.
    prewarm_rev: u64,
    toast: Option<(u64, ToastView)>,
    note: Option<Note>,
    pending_note: Option<(ToastKind, String, Option<String>, Option<Origin>)>,
    /// Monitor and point of the wheel a message or its card belongs to.
    place: Option<(Option<haven_api::MonitorInfo>, haven_api::Point)>,
    /// The mouse cursor is hidden by us right now.
    cursor_hidden: bool,
    /// The latest fields to write, and the number of the change that scheduled the write.
    fields_pending: Option<haven_api::FieldsSnapshot>,
    fields_gen: u64,
    /// The core showed the cursor for typing: the first wheel frame must not hide it again.
    cursor_by_core: bool,
    next_id: u64,
    /// Chains of plugins that wait for a program to end: the other steps and their target.
    held_steps: HashMap<RequestId, (Steps, Option<u64>)>,
    was_open: bool,
    prestart_delay: Duration,
    note_time: Duration,
    cursor_refresh: Duration,
    supervision: Option<Arc<dyn Supervision>>,
    /// Number of the last hide; a refresh timer of an older one is ignored.
    cursor_gen: u64,
    stopping: bool,
    /// The tray as the core sees it, without the pause.
    core_tray: TrayStatus,
    /// What the tray was last told.
    last_tray: Option<TrayStatus>,
    /// The pinned windows are hidden because the foreground app is in exclusive fullscreen.
    pinned_hidden: bool,
    /// Fallback hotkey hook is suspended for the active foreground app (`hook_hotkeys = "off"`).
    hook_suspended: bool,
    trace: Arc<Trace>,
}

fn level(l: LogLevel) -> tracing::Level {
    match l {
        LogLevel::Debug => tracing::Level::DEBUG,
        LogLevel::Info => tracing::Level::INFO,
        LogLevel::Warn => tracing::Level::WARN,
        LogLevel::Error => tracing::Level::ERROR,
    }
}

impl Owner {
    pub fn new(init: OwnerInit) -> Result<Self, String> {
        let OwnerInit {
            backend,
            inbox,
            rx,
            dirs,
            os,
            trace,
            prestart_delay,
            note_time,
            cursor_refresh,
            supervision,
            window,
        } = init;
        let clock = backend.info.clock();
        let caps = backend.info.capabilities();
        let shared = SharedBackend::new(backend);
        let context = ContextSource::new(shared.clone());
        let sink: Arc<dyn Sink> = Arc::new(AppSink {
            inbox: inbox.clone(),
            context: Arc::clone(&context),
            trace: Arc::clone(&trace),
        });
        let host_inbox = inbox.clone();
        let host = Arc::new(
            Host::new(move |id, ev| host_inbox.post(Inbound::Host(id, ev)))
                .map_err(|e| format!("cannot start the plugin host: {e}"))?,
        );
        let scheduler = Scheduler::start(inbox.clone(), Arc::clone(&clock));
        let gate = SendGate::default();
        let workers = Workers::start(
            shared.clone(),
            Arc::clone(&host),
            inbox.clone(),
            Arc::clone(&clock),
            gate.clone(),
        );
        let render = RenderHandle::start(
            shared.clone(),
            inbox.clone(),
            Arc::clone(&clock),
            Arc::clone(&trace),
            dirs.config_dir.clone(),
        );
        Ok(Self {
            state: State::new(caps),
            backend: shared,
            rx,
            clock,
            scheduler,
            workers,
            render,
            bridge: Bridge::new(host),
            context,
            sink,
            dirs,
            os,
            source: Source::BuiltIn,
            issues: Vec::new(),
            queue: VecDeque::new(),
            last_view: View::closed(),
            foreground: None,
            hotkeys: Vec::new(),
            refused: Vec::new(),
            pause: Pause::default(),
            gate,
            keys_let_go: false,
            pause_gen: 0,
            front_wait: None,
            front_gen: 0,
            inbox,
            window,
            restarts: HashMap::new(),
            card: None,
            card_hook: false,
            prewarm_rev: 0,
            toast: None,
            note: None,
            pending_note: None,
            place: None,
            cursor_hidden: false,
            fields_pending: None,
            fields_gen: 0,
            cursor_by_core: false,
            next_id: OWN_IDS,
            held_steps: HashMap::new(),
            was_open: false,
            prestart_delay,
            note_time,
            cursor_refresh,
            supervision,
            cursor_gen: 0,
            stopping: false,
            core_tray: TrayStatus {
                level: TrayLevel::Ok,
                tooltip: String::new(),
                restartable: Vec::new(),
                paused_by_hand: false,
            },
            last_tray: None,
            pinned_hidden: false,
            hook_suspended: false,
            trace,
        })
    }

    fn now(&self) -> Stamp {
        self.clock.now()
    }

    fn new_id(&mut self) -> RequestId {
        self.next_id += 1;
        RequestId(self.next_id)
    }

    // ---- start and stop ----

    /// Attaches the adapters, applies the first configuration, finds the plugins.
    pub fn boot(&mut self, mut loaded: Loaded) {
        let b = self.backend.get();
        follow_system_motion(&mut loaded.config, &b);
        b.attach_all(&self.sink);
        // whatever a run that died left behind
        b.cursor.show_now();
        if let Some(s) = &self.supervision {
            s.beat();
            self.scheduler.after(AppTimer::Heartbeat, HEARTBEAT);
        }
        if let Err(e) = b.env.start() {
            tracing::warn!(target: "effect", "environment watch not started: {e}");
        }
        self.queue.push_back(Msg::Context(Context {
            cursor: None,
            foreground: None,
            monitors: Some(b.displays.monitors()),
        }));
        self.source = loaded.source;
        self.issues = loaded.issues;
        self.queue
            .push_back(Msg::Config(Ok(Arc::new(loaded.config))));
        if let Some(saved) = haven_config::load_fields(&self.dirs) {
            let monitors = b.displays.monitors();
            self.queue.push_back(Msg::RestoreFields(crate::fieldstore::fit_to_monitors(
                saved, &monitors,
            )));
        }
        self.drain();
        self.rescan_plugins();
    }

    /// Looks in the plugin directories (at start and after every reload). Plugins that were
    /// not known yet are announced to the core; the ones that start early are scheduled.
    fn rescan_plugins(&mut self) {
        let dir_cfg = self.state.config().plugins.dir.clone();
        let dirs = Bridge::plugin_dirs(&self.dirs.config_dir, dir_cfg.as_deref());
        let before = self.bridge.known();
        let (facts, problems) = self.bridge.discover(&dirs);
        for p in problems {
            tracing::warn!(target: "plugin", "{p}");
        }
        let mut added = Vec::new();
        for (id, fact) in facts {
            if before.contains(&id) {
                continue;
            }
            tracing::info!(target: "plugin", "found plugin {id}");
            added.push(id.clone());
            self.plugin_fact(&id, fact);
        }
        self.drain();
        let early = self.bridge.prestart_ids();
        for (i, id) in early.into_iter().filter(|id| added.contains(id)).enumerate() {
            let after = self.prestart_delay + Duration::from_millis(400 * i as u64);
            self.scheduler.after(AppTimer::Prestart(id), after);
        }
        if !added.is_empty() {
            self.refresh_prewarm();
        }
    }

    pub fn run(mut self) {
        while !self.stopping {
            let Ok(item) = self.rx.recv() else { break };
            let outcome = catch_unwind(AssertUnwindSafe(|| self.handle(item)));
            if outcome.is_err() {
                tracing::error!(target: "owner", "a message made the owner thread panic; carrying on");
                self.show_cursor();
                self.queue.clear();
            }
        }
        self.shutdown();
    }

    /// Writes the fields that wait for it.
    fn flush_fields(&mut self) {
        if let Some(snap) = self.fields_pending.take()
            && let Err(e) = haven_config::save_fields(&self.dirs, &snap)
        {
            tracing::warn!("cannot save the fields: {e}");
        }
    }

    fn shutdown(&mut self) {
        tracing::info!("haven stopping");
        self.flush_fields();
        let b = self.backend.get();
        self.show_cursor();
        // the process is about to end: wait until the cursor thread has put it back
        b.cursor.show_now();
        b.keys.disarm();
        b.pointer.stop();
        let _ = b.hotkeys.set(&[]);
        self.render.send(RenderCmd::Overlay(haven_api::OverlayCmd::Hide));
        self.render.stop();
        let host = Arc::clone(self.bridge.host());
        host.quit_all();
        let ids = self.bridge.known();
        let end = Instant::now() + QUIT_WAIT;
        while Instant::now() < end && ids.iter().any(|i| host.is_running(&host_id(i))) {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.scheduler.stop();
        self.workers.shutdown();
        b.env.stop();
    }

    // ---- inbox ----

    fn handle(&mut self, item: Inbound) {
        match item {
            Inbound::Msg(m) => self.queue.push_back(m),
            Inbound::Timer(t) => self.queue.push_back(Msg::Timer(t)),
            Inbound::Host(id, ev) => self.host_event(&id, ev),
            Inbound::Cli { request, reply } => {
                let r = self.cli(request);
                let _ = reply.send(r);
            }
            Inbound::Config(loaded) => {
                self.apply_loaded(*loaded);
            }
            Inbound::App(t, at) => self.app_timer(t, at),
            Inbound::FirstFrame => self.first_frame(),
            Inbound::WindowFailed(reason) => {
                tracing::warn!("the settings window did not start, opening the file: {reason}");
                self.open_config_file();
            }
            Inbound::Stop => self.stopping = true,
            Inbound::Fault(f) => fail_on_purpose(f),
        }
        self.drain();
    }

    /// Runs the queued messages through the core, and what their effects queue in turn.
    fn drain(&mut self) {
        while let Some(m) = self.queue.pop_front() {
            if self.intercept(&m) {
                continue;
            }
            let fx = update(&mut self.state, m);
            for e in fx {
                self.effect(e);
            }
        }
        self.sync_card_hook();
        self.sync_cursor();
        if self.state.mode() == MenuMode::Closed
            && let Some((kind, text, detail, origin)) = self.pending_note.take()
        {
            self.show_note(kind, text, detail, origin);
        }
        if self.prewarm_rev != self.state.plugin_rev() && self.state.mode() == MenuMode::Closed {
            // a plugin changed state: its slots look different now
            self.refresh_prewarm();
        }
    }

    /// What the app handles itself; `true` = the core does not see the message.
    fn intercept(&mut self, m: &Msg) -> bool {
        match m {
            Msg::Platform(PlatformEvent::Hotkey(h)) if h.edge == haven_api::HotkeyEdge::Pressed => {
                self.foreground = self.backend.get().foreground.current();
                self.sync_hook_suspended();
                for e in update(&mut self.state, Msg::Foreground(self.foreground.clone())) {
                    self.effect(e);
                }
                self.sync_fullscreen();
                // A press that was already on its way when the pause began opens nothing.
                self.pause.holds_sending()
            }
            Msg::Command {
                command: CliCommand::Open { .. },
                ..
            } => self.pause.holds_sending(),
            Msg::Platform(PlatformEvent::Tray {
                command: command @ (TrayCommand::Pause | TrayCommand::Resume),
                ..
            }) => {
                let hand = *command == TrayCommand::Pause;
                self.update_pause(|p| p.hand = hand);
                true
            }
            Msg::Context(c) => {
                if c.foreground.is_some() {
                    self.foreground.clone_from(&c.foreground);
                    self.sync_hook_suspended();
                    self.sync_fullscreen();
                }
                if c.monitors.is_some() {
                    // a display changed: other DPIs may be needed
                    self.prewarm_rev = u64::MAX;
                }
                false
            }
            Msg::RunEnded(r) => {
                // The program may have had the front until now: look before anything is typed.
                let front = Msg::Context(Context {
                    foreground: self.backend.get().foreground.current(),
                    ..Context::default()
                });
                self.intercept(&front);
                for e in update(&mut self.state, front) {
                    self.effect(e);
                }
                let Some((steps, target)) = self.held_steps.remove(&r.request) else {
                    return false;
                };
                if r.started {
                    self.perform_steps(steps, target);
                }
                true
            }
            Msg::Platform(PlatformEvent::Key(k))
                if self.card.is_some() && self.state.mode() == MenuMode::Closed =>
            {
                self.card_key(k);
                true
            }
            Msg::Platform(PlatformEvent::Env {
                event: haven_api::EnvEvent::ForegroundChanged(info),
                ..
            }) => {
                let blind = info.fullscreen == haven_api::FullscreenKind::Exclusive;
                if blind != self.pinned_hidden {
                    self.pinned_hidden = blind;
                    self.render.send(RenderCmd::PinnedHidden(blind));
                }
                self.foreground = Some(info.clone());
                self.sync_hook_suspended();
                self.sync_fullscreen();
                false
            }
            Msg::Platform(PlatformEvent::Env {
                event: haven_api::EnvEvent::DesktopSwitch,
                ..
            }) => {
                (self.backend.get().refresh_hotkey_hook)();
                false
            }
            Msg::Platform(PlatformEvent::Ui { event, at }) => self.ui_event(event, *at),
            Msg::Platform(PlatformEvent::ThreadDied { name, at }) => {
                !self.thread_died(name, *at)
            }
            _ => false,
        }
    }

    // ---- effects ----

    fn effect_failed(&mut self, source: Component, kind: &str, detail: impl std::fmt::Display) {
        let detail = detail.to_string();
        tracing::warn!(target: "effect", "{source:?} {kind}: {detail}");
        let at = self.now();
        self.queue.push_back(Msg::Platform(PlatformEvent::Failed(Failure {
            source,
            kind: kind.to_owned(),
            detail,
            at,
            origin: None,
        })));
    }

    fn effect(&mut self, e: Effect) {
        let b = self.backend.get();
        match e {
            Effect::Present(v) => self.present(*v),
            Effect::Overlay(cmd) => {
                let hide = matches!(cmd, haven_api::OverlayCmd::Hide);
                self.render.send(RenderCmd::Overlay(cmd));
                if hide && (self.card.is_some() || self.toast.is_some() || self.note.is_some()) {
                    self.push_view();
                }
            }
            Effect::Hook(cmd) => {
                let r = match cmd {
                    haven_api::HookCmd::Arm(mode) => b.keys.arm(filter_key, mode),
                    haven_api::HookCmd::SetMode(mode) => {
                        b.keys.set_mode(mode);
                        Ok(())
                    }
                    haven_api::HookCmd::Disarm => {
                        b.keys.disarm();
                        Ok(())
                    }
                };
                if let Err(err) = r {
                    self.effect_failed(Component::KeyCapture, "key_capture", err);
                }
                // the core owns the hook now; a card still waiting takes it back when it can
                self.card_hook = false;
                self.sync_card_hook();
            }
            Effect::Pointer(cmd) => match cmd {
                haven_api::PointerCmd::Start(mode) => {
                    if let Err(err) = b.pointer.start(mode) {
                        self.effect_failed(Component::Pointer, "pointer", err);
                    }
                }
                haven_api::PointerCmd::Stop => b.pointer.stop(),
            },
            // The platform side of the typing field is not built yet: these only leave a trace.
            Effect::ReadClipboard(request) => self.workers.submit(Job::ReadClipboard(request)),
            Effect::WriteClipboard(text) => self.workers.submit(Job::WriteClipboard(text)),
            Effect::Cursor(haven_api::CursorCmd::Show) => {
                self.cursor_by_core = true;
                self.show_cursor();
            }
            Effect::Cursor(haven_api::CursorCmd::Hide) => {
                self.cursor_by_core = false;
                self.hide_cursor();
            }
            Effect::MouseHook(cmd) => match cmd {
                haven_api::MouseHookCmd::Arm { side } => {
                    if let Err(err) = b.mouse.arm(side) {
                        self.effect_failed(Component::Pointer, "mouse_hook", err);
                    }
                }
                haven_api::MouseHookCmd::ObserveOutside => {
                    if let Err(err) = b.mouse.observe_outside() {
                        self.effect_failed(Component::Pointer, "mouse_hook", err);
                    }
                }
                haven_api::MouseHookCmd::Hub { armed, side } => {
                    if let Err(err) = b.mouse.arm_hub(armed, side) {
                        self.effect_failed(Component::Pointer, "mouse_hook", err);
                    }
                }
                haven_api::MouseHookCmd::Disarm => b.mouse.disarm(),
            },
            Effect::SaveFields(snap) => {
                self.fields_pending = Some(snap);
                self.fields_gen += 1;
                self.scheduler
                    .after(AppTimer::SaveFields(self.fields_gen), FIELDS_SAVE_DELAY);
            }
            Effect::Pinned(cmd) => self.render.send(RenderCmd::Pinned(cmd)),
            Effect::SetHotkeys(set) => self.set_hotkeys(&b, set),
            Effect::SetTimer(t) => self.scheduler.set(t.id, t.after_ms),
            Effect::CancelTimer(id) => self.scheduler.cancel(id),
            Effect::Plugin(p) => {
                if matches!(p, PluginEffectPlaceholder::Call { .. }) {
                    // an action of a plugin may show a window of its own
                    self.show_cursor();
                }
                self.plugin_effect(p);
            }
            Effect::Run(a) => {
                self.show_cursor();
                self.workers.submit_for(Job::Run(a), self.state.last_origin().cloned());
            }
            Effect::RunAndWait(run) => {
                self.show_cursor();
                let origin = self.state.last_origin().cloned();
                self.workers.submit_for(Job::RunAndWait(run), origin);
            }
            Effect::Open(t) => {
                self.show_cursor();
                self.workers.submit_for(Job::Open(t), self.state.last_origin().cloned());
            }
            Effect::Inject(r) => {
                self.show_cursor();
                self.workers.submit_for(Job::Inject(r), self.state.last_origin().cloned());
            }
            Effect::ReadSelection(r) => {
                self.show_cursor();
                self.workers.submit(Job::ReadSelection(r));
            }
            Effect::Builtin(name) => {
                self.show_cursor();
                self.builtin(name);
            }
            Effect::Toast(t) => {
                // An open menu shows the toast itself; otherwise the app draws it alone.
                match self.state.mode() {
                    MenuMode::Closed if t.kind == ToastKind::Info => self.app_toast(t.kind, t.text),
                    MenuMode::Closed => self.show_note(t.kind, t.text, t.detail, t.origin),
                    // a failure that comes while the chosen slot still flashes waits for the close
                    MenuMode::Closing if t.kind != ToastKind::Info => {
                        self.pending_note = Some((t.kind, t.text, t.detail, t.origin));
                    }
                    _ => {}
                }
            }
            Effect::Tray(s) => {
                self.core_tray = s;
                self.push_tray();
            }
            Effect::Log(entry) => match level(entry.level) {
                tracing::Level::DEBUG => {
                    tracing::debug!(target: "core", "{}: {}", entry.target, entry.message);
                }
                tracing::Level::INFO => {
                    tracing::info!(target: "core", "{}: {}", entry.target, entry.message);
                }
                tracing::Level::WARN => {
                    tracing::warn!(target: "core", "{}: {}", entry.target, entry.message);
                }
                _ => tracing::error!(target: "core", "{}: {}", entry.target, entry.message),
            },
        }
    }

    /// Registers the hotkeys. A combination that cannot be had keeps the menu's old one (the
    /// adapter does that) and is reported as a failure, which the core turns into a toast.
    fn set_hotkeys(&mut self, b: &Backend, set: Vec<haven_api::HotkeyBinding>) {
        self.hotkeys = set;
        let uses = uses_setting(self.state.config());
        b.env.watch_front_fullscreen(uses);
        if uses {
            self.foreground = b.foreground.current();
        }
        // A pause this configuration begins or ends takes care of the hotkeys itself.
        let held = self.keys_let_go;
        self.sync_fullscreen();
        if !held && !self.keys_let_go {
            self.refused.clear();
            self.register_hotkeys(b);
        }
        self.config_applied(b);
    }

    /// Registers the hotkeys and reports what is refused, but not what was already reported
    /// before a pause and has not changed since.
    fn register_hotkeys(&mut self, b: &Backend) {
        let failures: Vec<(Option<haven_api::HotkeyBinding>, String)> = match b.hotkeys.set(&self.hotkeys) {
            Ok(failures) => failures
                .into_iter()
                .map(|f| {
                    let binding = self.hotkeys.iter().find(|h| h.menu == f.menu).cloned();
                    (binding, format!("{}: {}", f.menu, f.reason))
                })
                .collect(),
            Err(e) => vec![(None, e.to_string())],
        };
        let before = std::mem::replace(&mut self.refused, failures.clone());
        for failure in failures {
            if before.contains(&failure) {
                tracing::debug!(target: "effect", "still refused: {}", failure.1);
            } else {
                self.effect_failed(Component::Hotkeys, "hotkey_registration", failure.1);
            }
        }
    }

    /// Lets go of the hotkeys for `seconds` (0: takes them back now). Never longer than
    /// [`LONGEST_PAUSE`], so a window that is gone cannot keep them.
    fn pause_hotkeys(&mut self, seconds: u64) {
        self.pause_gen += 1;
        self.update_pause(|p| p.recorder = seconds != 0);
        if seconds != 0 {
            self.scheduler.after(
                AppTimer::ResumeHotkeys(self.pause_gen),
                Duration::from_secs(seconds).min(LONGEST_PAUSE),
            );
        }
    }

    // ---- the pause ----

    /// Adds or removes a reason and does what follows from it.
    fn update_pause(&mut self, change: impl FnOnce(&mut Pause)) {
        let before = self.pause;
        change(&mut self.pause);
        let now = self.pause;
        if before == now {
            return;
        }
        self.gate.set(now);
        if before.why() != now.why() {
            tracing::info!("pause: {}", now.why().unwrap_or("ended"));
        }
        if now.holds_sending() && !before.holds_sending() && self.state.mode() != MenuMode::Closed {
            // Before the hotkeys go: nothing of the menu is launched or sent.
            let at = self.now();
            let close = Msg::Command {
                command: CliCommand::Close,
                at,
            };
            for e in update(&mut self.state, close) {
                self.effect(e);
            }
        }
        if now.holds_sending() && !before.holds_sending() && self.card.is_some() {
            // An unanswered card would stay over the program and take its keys.
            self.resolve_card(None);
        }
        if now.any() && !self.keys_let_go {
            self.keys_let_go = true;
            if let Err(e) = self.backend.get().hotkeys.set(&[]) {
                tracing::warn!(target: "effect", "hotkeys not paused: {e}");
            }
        } else if !now.any() && self.keys_let_go {
            self.keys_let_go = false;
            let backend = self.backend.get();
            self.register_hotkeys(&backend);
        }
        if before.why() != now.why() {
            self.push_tray();
        }
    }

    /// Sets or lifts the full-screen reason from the window known to be in front.
    fn sync_fullscreen(&mut self) {
        match front_verdict(self.state.config(), self.foreground.as_ref()) {
            Some(pauses) => {
                self.front_wait = None;
                self.update_pause(|p| p.fullscreen = pauses);
            }
            None if self.pause.fullscreen && self.front_wait.is_none() => {
                self.front_gen += 1;
                self.front_wait = Some(self.front_gen);
                self.scheduler
                    .after(AppTimer::LookAgain(self.front_gen), NOBODY_IN_FRONT);
            }
            None => {}
        }
    }

    /// Asks which window is in front, for the places no event tells of it.
    fn look_at_front(&mut self) {
        self.foreground = self.backend.get().foreground.current();
        self.sync_hook_suspended();
        self.sync_fullscreen();
    }

    /// The tray as the core sees it, with the pause on top.
    fn push_tray(&mut self) {
        let mut status = self.core_tray.clone();
        if let Some(why) = self.pause.why() {
            let paused = format!("paused {why}");
            status.tooltip = if status.tooltip.is_empty() {
                paused
            } else {
                format!("{paused}; {}", status.tooltip)
            };
        }
        status.paused_by_hand = self.pause.hand;
        self.backend.get().tray.set_status(&status);
        self.last_tray = Some(status);
    }

    /// Runs once for every applied configuration (the core emits `SetHotkeys` for each).
    fn config_applied(&mut self, b: &Backend) {
        let cfg = Arc::clone(self.state.config());
        self.state.set_raw_scale(cfg.tuning.raw_scale);
        (b.set_raw_factor)(cfg.tuning.raw_scale);
        self.sync_hook_suspended();
        self.render.send(RenderCmd::Settings {
            reduce_motion: cfg.tuning.reduce_motion,
            flash_ms: cfg.tuning.flash_ms,
        });
        self.refresh_prewarm();
        for id in self.bridge.known() {
            self.tell_settings(&id);
        }
    }

    /// Tells a running plugin its settings if they are not the ones it has.
    fn tell_settings(&mut self, id: &PluginId) {
        let cfg = Arc::clone(self.state.config());
        let settings = self.bridge.settings(id.as_str(), cfg.plugins.entries.get(id.as_str()));
        self.bridge.settings_changed(id, settings);
    }

    /// Asks the render thread to build the layers of every wheel for every monitor DPI while it
    /// is idle, so the first open finds them.
    fn refresh_prewarm(&mut self) {
        let mut dpis: Vec<f32> = self
            .context
            .monitors()
            .iter()
            .map(|m| m.dpi_scale.0)
            .collect();
        dpis.sort_by(f32::total_cmp);
        dpis.dedup_by(|a, c| (*a - *c).abs() < 1e-3);
        self.prewarm_rev = self.state.plugin_rev();
        self.render.send(RenderCmd::Prewarm {
            menus: self.state.all_views(),
            dpis,
        });
    }

    // ---- cursor ----

    /// The wheel is on screen: hide the cursor (the hub dot shows the direction). Also when the
    /// pointer comes from Raw Input: a fullscreen app like a code editor keeps its cursor
    /// visible, and in a game that hides its own cursor the hide changes nothing.
    fn first_frame(&mut self) {
        if self.cursor_by_core {
            return;
        }
        self.hide_cursor();
    }

    fn hide_cursor(&mut self) {
        if self.cursor_hidden
            || !self.state.config().tuning.hide_cursor
            || !matches!(
                self.state.mode(),
                MenuMode::Hold | MenuMode::Sticky | MenuMode::Search
            )
        {
            return;
        }
        self.backend.get().cursor.hide();
        self.cursor_hidden = true;
        self.cursor_gen += 1;
        self.scheduler
            .after(AppTimer::CursorRefresh(self.cursor_gen), self.cursor_refresh);
    }

    fn show_cursor(&mut self) {
        if self.cursor_hidden {
            self.cursor_hidden = false;
            self.backend.get().cursor.show();
        }
    }

    /// Gives the cursor back as soon as no menu is open any more (every way out of a menu).
    fn sync_cursor(&mut self) {
        if self.cursor_hidden
            && !matches!(
                self.state.mode(),
                MenuMode::Hold | MenuMode::Sticky | MenuMode::Search
            )
        {
            self.show_cursor();
        }
    }

    // ---- views ----

    fn present(&mut self, view: View) {
        let open = view.menu.is_some() && view.dynamic.mode != ViewMode::Closed;
        if open && !self.was_open && self.card.is_some() {
            // A menu opened over a card nobody answered: the card is dropped.
            self.resolve_card(None);
        }
        if open && !self.was_open {
            self.note_clear();
            self.place = None;
            self.cursor_by_core = false;
        }
        self.was_open = open;
        self.last_view = view;
        self.push_view();
    }

    /// Sends the core's last view with the app's own card and toast laid over it.
    fn push_view(&mut self) {
        let mut v = self.last_view.clone();
        if v.dynamic.card.is_none()
            && let Some(c) = &self.card
        {
            v.dynamic.card = Some(CardView {
                card: c.id,
                title: c.title.clone(),
                body: c.body.clone(),
                buttons: c.buttons.clone(),
            });
        }
        if v.dynamic.toast.is_none()
            && let Some((_, t)) = &self.toast
        {
            v.dynamic.toast = Some(t.clone());
        }
        if v.dynamic.toast.is_none()
            && let Some(n) = &self.note
        {
            v.dynamic.toast = Some(ToastView {
                kind: n.kind,
                text: n.text.clone(),
                id: n.id,
                closable: true,
                hovered: n.hovered,
            });
        }
        if v.menu.is_none()
            && let Some((monitor, centre)) = &self.place
            && (v.dynamic.card.is_some() || v.dynamic.toast.is_some())
        {
            v.dynamic.monitor.clone_from(monitor);
            v.dynamic.anchor = Some(*centre);
        }
        if v.dynamic.monitor.is_none() && (v.dynamic.card.is_some() || v.dynamic.toast.is_some()) {
            // Nothing is open: a card or a toast sits on the primary monitor (its DPI and work
            // area decide the size and the place).
            let monitors = self.context.monitors();
            v.dynamic.monitor = monitors
                .iter()
                .find(|m| m.primary)
                .or_else(|| monitors.first())
                .cloned();
        }
        self.render.present(v);
    }

    // ---- cards ----

    fn show_card(
        &mut self,
        plugin: Option<HostId>,
        call_id: Option<Id>,
        title: String,
        body: String,
        buttons: Vec<CardButton>,
        items: Option<Vec<MenuItem>>,
    ) {
        self.resolve_card(None);
        let id = self.new_id();
        let timer = self
            .scheduler
            .after(AppTimer::CardTimeout(id), Duration::from_millis(CARD_MS));
        self.card = Some(Card {
            id,
            plugin,
            call_id,
            title,
            body,
            buttons,
            items,
            timer,
            error: None,
        });
        if self.pause.fullscreen {
            // nothing is asked over a program haven is paused for: the plugin hears "dismissed"
            self.resolve_card(None);
            return;
        }
        self.sync_card_hook();
        self.push_view();
    }

    /// Keys 1-3 press a button, Enter the first one (the default), Esc dismisses.
    fn card_key(&mut self, k: &haven_api::KeyEvent) {
        use haven_api::{Key, KeyName};
        let Some(card) = &self.card else { return };
        let pick = |i: usize| card.buttons.get(i).map(|b| b.id.clone());
        let chosen = match &k.key {
            Key::Text(t) => match t.as_str() {
                "1" => pick(0),
                "2" => pick(1),
                "3" => pick(2),
                _ => return,
            },
            Key::Code(c) if c.name == KeyName::Enter && !c.repeat => pick(0),
            Key::Code(c) if c.name == KeyName::Esc && !c.repeat => None,
            Key::Code(_) | Key::CtrlTap | Key::WinTap => return,
        };
        self.resolve_card(chosen.as_deref());
    }

    /// Arms the key hook in card mode while a card waits, no menu is open and haven is not
    /// paused; releases it after.
    fn sync_card_hook(&mut self) {
        let want = self.card.is_some()
            && self.state.mode() == MenuMode::Closed
            && !self.pause.holds_sending()
            && !self.card.as_ref().is_some_and(|c| c.buttons.is_empty());
        if want == self.card_hook {
            return;
        }
        let b = self.backend.get();
        if want {
            match b.keys.arm(filter_key, haven_api::FilterMode::Card) {
                Ok(()) => self.card_hook = true,
                Err(e) => tracing::warn!(target: "keys", "card keys not armed: {e}"),
            }
        } else {
            b.keys.disarm();
            self.card_hook = false;
        }
    }

    /// Ends the active card and answers the plugin that asked for it.
    fn resolve_card(&mut self, clicked: Option<&str>) {
        let Some(card) = self.card.take() else { return };
        self.scheduler.cancel_app(card.timer);
        let host = Arc::clone(self.bridge.host());
        let reply = match &card.items {
            Some(_) => json!({ "selected": clicked }),
            None => json!({ "clicked": clicked }),
        };
        if let (Some(id), Some(plugin)) = (card.call_id.clone(), &card.plugin)
            && let Err(e) = host.respond(plugin, id, Ok(reply))
        {
            tracing::debug!(target: "plugin", "{plugin}: card answer not delivered: {e}");
        }
        if let Some(err) = &card.error {
            match clicked {
                Some("log") => self.open_log(),
                Some("slot") => self.edit_slot(err.origin.as_ref()),
                _ => {}
            }
            self.place = None;
        }
        self.sync_card_hook();
        if let (Some(items), Some(chosen)) = (&card.items, clicked)
            && let Some(item) = items.iter().find(|i| i.id == chosen)
            && let Some(action) = item.action.clone()
        {
            match serde_json::from_value::<ActionSpec>(action) {
                Ok(spec) => self.perform(spec, 0, None),
                Err(e) => tracing::warn!(target: "plugin", "menu row {chosen}: {e}"),
            }
        }
        self.push_view();
    }

    /// Card and panel events are the app's; the others (pin button, selection) go on to the core.
    fn ui_event(&mut self, event: &UiEvent, at: Stamp) -> bool {
        let (card, button) = match event {
            UiEvent::CardButton { card, button } => (*card, Some(button.as_str())),
            UiEvent::CardDismissed { card } => (*card, None),
            UiEvent::PanelHover { inside } => {
                self.note_hover(*inside);
                return true;
            }
            UiEvent::PinnedMouse { id, mouse } => {
                self.render.send(RenderCmd::PinnedMouse { id: *id, mouse: *mouse });
                return true;
            }
            UiEvent::FieldMouse { mouse } => {
                self.render.send(RenderCmd::FieldMouse(*mouse));
                return true;
            }
            UiEvent::PanelMoved { pos } => {
                self.render.send(RenderCmd::PanelMoved(*pos));
                return true;
            }
            UiEvent::PinButton
            | UiEvent::PanelFocus
            | UiEvent::PanelClose
            | UiEvent::FieldSelect { .. }
            | UiEvent::ListSide { .. }
            | UiEvent::RowClick { .. }
            | UiEvent::FieldPos { .. } => return false,
        };
        // The field's own areas are the core's: a click on them is the pin button, close, a row.
        if let Some(b) = button.filter(|b| b.starts_with("haven:")) {
            let forwarded = if b == "haven:pin" {
                Some(UiEvent::PinButton)
            } else if b == "haven:field_close" {
                Some(UiEvent::PanelClose)
            } else {
                b.strip_prefix("haven:row:")
                    .and_then(|i| i.parse().ok())
                    .map(|index| UiEvent::RowClick { index, action: haven_api::RowAction::Default })
            };
            if let Some(event) = forwarded {
                self.queue.push_front(Msg::Platform(PlatformEvent::Ui { event, at }));
                return true;
            }
        }
        if self.note.as_ref().is_some_and(|n| n.id == card.0) {
            match button {
                Some(OPEN_BUTTON) => self.open_details(),
                Some(CLOSE_BUTTON) | None => self.note_clear_and_show(),
                Some(_) => {}
            }
            return true;
        }
        if self.card.as_ref().is_some_and(|c| c.id == card) {
            self.resolve_card(button.filter(|b| *b != CLOSE_BUTTON));
        }
        true
    }

    // ---- error messages ----

    /// A message about a failure, drawn where the wheel was, for a few seconds.
    fn show_note(
        &mut self,
        kind: ToastKind,
        text: String,
        detail: Option<String>,
        origin: Option<Origin>,
    ) {
        let exclusive = self
            .foreground
            .as_ref()
            .is_some_and(|f| f.fullscreen == FullscreenKind::Exclusive);
        if exclusive || self.pause.fullscreen {
            // a window would take the game out of exclusive full screen, and nothing is drawn
            // over a program haven is paused for
            self.backend.get().tray.balloon(kind, &text);
            return;
        }
        self.note_clear();
        self.next_id += 1;
        let id = self.next_id;
        self.place = origin.as_ref().map(|o| (o.monitor.clone(), o.centre));
        self.note = Some(Note {
            id,
            kind,
            text,
            detail,
            origin,
            hovered: false,
            generation: 0,
            timer: 0,
        });
        self.note_timer();
        self.push_view();
    }

    /// (Re)starts the 5 seconds of the message.
    fn note_timer(&mut self) {
        let Some(n) = self.note.as_mut() else { return };
        if n.timer != 0 {
            self.scheduler.cancel_app(n.timer);
        }
        n.generation += 1;
        n.timer = self
            .scheduler
            .after(AppTimer::NoteHide(n.generation), self.note_time);
    }

    /// The pointer is over the message: the time stands still; it starts again on leave.
    fn note_hover(&mut self, inside: bool) {
        let Some(n) = self.note.as_mut() else { return };
        if n.hovered == inside {
            return;
        }
        n.hovered = inside;
        if inside {
            if n.timer != 0 {
                self.scheduler.cancel_app(n.timer);
                n.timer = 0;
            }
        } else {
            self.note_timer();
        }
        self.push_view();
    }

    fn note_clear(&mut self) {
        if let Some(n) = self.note.take()
            && n.timer != 0
        {
            self.scheduler.cancel_app(n.timer);
        }
    }

    fn note_clear_and_show(&mut self) {
        self.note_clear();
        if self.card.is_none() {
            self.place = None;
        }
        self.push_view();
    }

    /// A click on the message: the details card (short reason, the full text, two buttons).
    fn open_details(&mut self) {
        let Some(n) = self.note.take() else { return };
        if n.timer != 0 {
            self.scheduler.cancel_app(n.timer);
        }
        let mut buttons = vec![CardButton {
            id: "log".to_owned(),
            label: "Open log".to_owned(),
        }];
        if n.origin.is_some() {
            buttons.push(CardButton {
                id: "slot".to_owned(),
                label: "Edit slot".to_owned(),
            });
        }
        let body = n.detail.unwrap_or_else(|| n.text.clone());
        let place = self.place.clone();
        self.show_card(None, None, n.text, body, buttons, None);
        if let Some(c) = &mut self.card {
            c.error = Some(ErrorCard { origin: n.origin });
        }
        self.place = place;
        self.push_view();
    }

    /// The current log file with the default program; the log folder when there is no file yet.
    fn open_log(&mut self) {
        let file = self.dirs.log_file();
        let target = if file.exists() {
            file
        } else {
            self.dirs.state_dir()
        };
        self.workers.submit(Job::OpenFile(target.display().to_string()));
    }

    /// `config.toml` at the line of the slot, in the editor `editor::at_slot` chooses.
    fn edit_slot(&mut self, origin: Option<&Origin>) {
        let file = self.dirs.config_file().display().to_string();
        let line = origin.and_then(|o| o.line);
        let finder = self.backend.get().finder;
        let job = match editor::at_slot(cfg!(windows), &file, line, |name| finder.exists(name)) {
            Some(action) => Job::Run(action),
            None => Job::OpenFile(file),
        };
        self.workers.submit(job);
    }

    fn app_toast(&mut self, kind: ToastKind, text: String) {
        let exclusive = self
            .foreground
            .as_ref()
            .is_some_and(|f| f.fullscreen == FullscreenKind::Exclusive);
        if self.state.mode() == MenuMode::Closed && exclusive {
            // a window would take the game out of exclusive full screen: the tray balloon
            // (the OS may still hide it when the user switched notifications off)
            self.backend.get().tray.balloon(kind, &text);
            return;
        }
        self.next_id += 1;
        let n = self.next_id;
        self.toast = Some((n, ToastView::plain(kind, text)));
        self.scheduler
            .after(AppTimer::ToastHide(n), Duration::from_millis(TOAST_MS));
        self.push_view();
    }

    fn app_timer(&mut self, t: AppTimer, at: Stamp) {
        match t {
            AppTimer::Prestart(id) => self.plugin_fact(&id, PluginFact::Prestart),
            AppTimer::CardTimeout(id) => {
                if self.card.as_ref().is_some_and(|c| c.id == id) {
                    self.resolve_card(None);
                }
            }
            AppTimer::SaveFields(generation) => {
                if generation == self.fields_gen {
                    self.flush_fields();
                }
            }
            AppTimer::ResumeHotkeys(generation) => {
                if generation == self.pause_gen {
                    self.update_pause(|p| p.recorder = false);
                }
            }
            AppTimer::LookAgain(generation) => {
                if self.front_wait == Some(generation) {
                    self.front_wait = None;
                    self.foreground = self.backend.get().foreground.current();
                    self.sync_hook_suspended();
                    // still nobody in front: the program haven paused for is gone
                    let pauses = front_verdict(self.state.config(), self.foreground.as_ref())
                        .unwrap_or(false);
                    self.update_pause(|p| p.fullscreen = pauses);
                }
            }
            AppTimer::Heartbeat => {
                if let Some(s) = &self.supervision {
                    s.beat();
                    self.scheduler.after(AppTimer::Heartbeat, HEARTBEAT);
                }
            }
            AppTimer::CursorRefresh(generation) => {
                if self.cursor_hidden && generation == self.cursor_gen {
                    self.backend.get().cursor.refresh();
                    self.scheduler
                        .after(AppTimer::CursorRefresh(generation), self.cursor_refresh);
                }
            }
            AppTimer::NoteHide(generation) => {
                if self.note.as_ref().is_some_and(|n| n.generation == generation && !n.hovered) {
                    self.note = None;
                    if self.card.is_none() {
                        self.place = None;
                    }
                    self.push_view();
                }
            }
            AppTimer::ToastHide(n) => {
                if self.toast.as_ref().is_some_and(|(k, _)| *k == n) {
                    self.toast = None;
                    self.push_view();
                }
            }
        }
        let _ = at;
    }

    // ---- actions ----

    fn builtin(&mut self, name: Builtin) {
        match name {
            Builtin::Settings => match &self.window {
                Some(window) => window.launch(&self.dirs, self.inbox.clone()),
                None => self.open_config_file(),
            },
            Builtin::ConfigReference => {
                let file = self.dirs.reference_file();
                self.workers.submit(Job::OpenFile(file.display().to_string()));
            }
            Builtin::Reload => {
                self.reload_now();
            }
            Builtin::ShowLog => self.open_log(),
            Builtin::Quit => self.stopping = true,
            Builtin::Search | Builtin::Back => {}
        }
    }

    fn open_config_file(&mut self) {
        let file = self.dirs.config_file();
        self.workers.submit(Job::OpenFile(file.display().to_string()));
    }

    /// Keys and text from a slot or a row go only to `target`, the window its menu was opened
    /// over; says so to the user when another one is in front.
    fn refuse_other_front(&mut self, target: Option<u64>) -> bool {
        let front = self.foreground.as_ref().map_or(0, |f| f.window);
        let other = target.is_some_and(|t| t != 0 && front != 0 && t != front);
        if other {
            let text = FRONT_REFUSAL.to_owned();
            match self.state.mode() {
                MenuMode::Closed => self.show_note(ToastKind::Warning, text, None, None),
                MenuMode::Closing => {
                    self.pending_note = Some((ToastKind::Warning, text, None, None));
                }
                _ => self.app_toast(ToastKind::Warning, text),
            }
        }
        other
    }

    /// Runs an action that does not come from a slot (a plugin's request or a search row).
    fn perform(&mut self, spec: ActionSpec, depth: u8, target: Option<u64>) {
        if depth > MAX_DEPTH {
            tracing::warn!(target: "effect", "actions nest too deep; the rest is dropped");
            return;
        }
        match spec {
            ActionSpec::Run(r) => self.workers.submit(Job::Run(r)),
            ActionSpec::Open { target } => self.workers.submit(Job::Open(target)),
            ActionSpec::Keys { keys } => {
                if self.refuse_other_front(target) {
                    return;
                }
                let request = self.new_id();
                self.workers.submit(Job::Inject(InjectRequest {
                    request,
                    payload: Inject::Keys(keys),
                }));
            }
            ActionSpec::Text { text } => {
                if self.refuse_other_front(target) {
                    return;
                }
                let request = self.new_id();
                self.workers.submit(Job::Inject(InjectRequest {
                    request,
                    payload: Inject::Text(text),
                }));
            }
            ActionSpec::Chain { steps } => {
                self.perform_steps(steps.into_iter().map(|s| (s, depth + 1)).collect(), target);
            }
            ActionSpec::Submenu { .. } => {
                tracing::warn!(target: "effect", "a submenu cannot be opened from a plugin request");
            }
            ActionSpec::Builtin { name, .. } => self.builtin(name),
            ActionSpec::Plugin {
                plugin,
                action,
                params,
            } => self.perform_plugin(&PluginId::new(plugin), action, params, depth, target),
        }
    }

    /// The steps of a chain in order, each with its depth. After a program with `wait` the
    /// rest is kept until it has ended.
    fn perform_steps(&mut self, mut steps: Steps, target: Option<u64>) {
        while let Some((step, depth)) = steps.pop_front() {
            match step {
                ActionSpec::Chain { steps: inner } if depth <= MAX_DEPTH => {
                    for s in inner.into_iter().rev() {
                        steps.push_front((s, depth + 1));
                    }
                }
                ActionSpec::Run(r) if r.is_waited_for() && !steps.is_empty() => {
                    let request = self.new_id();
                    self.held_steps.insert(request, (steps, target));
                    self.workers.submit(Job::RunAndWait(WaitedRun {
                        action: r,
                        request,
                        target,
                    }));
                    return;
                }
                other => self.perform(other, depth, target),
            }
        }
    }

    /// `{type = "plugin"}` outside a slot: the plugin must already run (nothing queues).
    fn perform_plugin(
        &mut self,
        plugin: &PluginId,
        action: String,
        params: std::collections::BTreeMap<String, haven_api::Value>,
        depth: u8,
        target: Option<u64>,
    ) {
        let declarative = self.bridge.is_declarative(plugin);
        if !declarative && !self.bridge.host().is_ready(&host_id(plugin)) {
            self.app_toast(ToastKind::Warning, format!("plugin {plugin} is not running"));
            return;
        }
        let req = self.new_id();
        let call = haven_core::PluginCall::Invoke {
            action,
            params,
            selection: None,
        };
        let fg = self.foreground.as_ref().map(|f| f.exe.clone());
        match self.bridge.call(plugin, req, call, fg) {
            CallOut::Sent => {}
            CallOut::Perform(spec) => self.perform(spec, depth + 1, target),
            CallOut::Failed(msg) => self.app_toast(ToastKind::Warning, format!("{plugin}: {msg}")),
        }
    }

    // ---- plugins ----

    fn plugin_fact(&mut self, plugin: &PluginId, fact: PluginFact) {
        let at = self.now();
        self.queue.push_back(Msg::Plugin(haven_core::PluginMsgPlaceholder {
            plugin: plugin.clone(),
            at,
            fact,
        }));
    }

    fn plugin_effect(&mut self, e: PluginEffectPlaceholder) {
        match e {
            PluginEffectPlaceholder::Spawn { plugin, restart } => {
                let cfg = Arc::clone(self.state.config());
                let settings = self
                    .bridge
                    .settings(plugin.as_str(), cfg.plugins.entries.get(plugin.as_str()));
                match self.bridge.spawn(&plugin, restart, settings, &self.dirs) {
                    Ok(true) => {}
                    // No process to wait for: a declarative plugin is ready at once.
                    Ok(false) => self.plugin_fact(&plugin, PluginFact::Ready),
                    Err(e) => {
                        self.effect_failed(Component::Launcher, "plugin_spawn", format!("{plugin}: {e}"));
                        self.plugin_fact(&plugin, PluginFact::Exited { code: None });
                    }
                }
            }
            PluginEffectPlaceholder::Call {
                plugin,
                req,
                call,
                target,
            } => {
                let fg = self.foreground.as_ref().map(|f| f.exe.clone());
                if let PluginCall::Search { search, .. } = &call {
                    // the rows of the search before the previous one are gone from the screen
                    self.bridge.forget_search(search.0.saturating_sub(1));
                }
                match self.bridge.call(&plugin, req, call, fg) {
                    CallOut::Sent => {}
                    CallOut::Perform(spec) => {
                        self.perform(spec, 0, target);
                        self.plugin_fact(&plugin, PluginFact::Response { req });
                    }
                    CallOut::Failed(msg) => {
                        tracing::warn!(target: "effect", "{plugin}: call not sent: {msg}");
                        self.plugin_fact(&plugin, PluginFact::Error { req, msg });
                    }
                }
            }
            PluginEffectPlaceholder::Cancel { plugin, req } => self.bridge.cancel(&plugin, req),
            PluginEffectPlaceholder::Kill { plugin } => self.bridge.kill(&plugin),
        }
    }

    fn host_event(&mut self, id: &HostId, ev: haven_host::HostEvent) {
        let plugin = api_id(id);
        for out in self.bridge.event(id, ev) {
            match out {
                Out::Fact(f) => {
                    // The settings may have changed while it was starting.
                    if matches!(f, PluginFact::Ready) {
                        self.tell_settings(&plugin);
                    }
                    self.plugin_fact(&plugin, f);
                }
                Out::Call {
                    plugin: p,
                    call_id,
                    call,
                } => self.host_call(&p, call_id, call),
                Out::Protocol(detail) => {
                    tracing::warn!(target: "plugin", "{plugin} broke the protocol: {detail}");
                }
            }
        }
    }

    fn answer(&self, plugin: &HostId, call_id: Option<Id>, outcome: Result<Value, RpcError>) {
        if let Some(id) = call_id
            && let Err(e) = self.bridge.host().respond(plugin, id, outcome)
        {
            tracing::debug!(target: "plugin", "{plugin}: answer not delivered: {e}");
        }
    }

    /// The host API: what a plugin may ask of haven (the host already checked its rights).
    fn host_call(&mut self, plugin: &HostId, call_id: Option<Id>, call: HostRequest) {
        let reply = || Reply {
            plugin: plugin.clone(),
            call_id: call_id.clone(),
        };
        match call {
            HostRequest::Toast { text, kind } => {
                let kind = match kind {
                    haven_protocol::ToastKind::Info => ToastKind::Info,
                    haven_protocol::ToastKind::Warn => ToastKind::Warning,
                    haven_protocol::ToastKind::Error => ToastKind::Error,
                };
                self.app_toast(kind, text);
                self.answer(plugin, call_id, Ok(ok()));
            }
            HostRequest::Open { target } => {
                self.workers.submit(Job::Open(target));
                self.answer(plugin, call_id, Ok(ok()));
            }
            HostRequest::ClipboardGet => self.workers.submit(Job::PluginClipboardGet(reply())),
            HostRequest::ClipboardSet { text } => {
                self.workers.submit(Job::PluginClipboardSet(reply(), text));
            }
            HostRequest::SelectionGet => self.workers.submit(Job::PluginSelection(reply())),
            HostRequest::Paste { text } => self.workers.submit(Job::PluginPaste(reply(), text)),
            HostRequest::Perform { action } => match serde_json::from_value::<ActionSpec>(action) {
                Ok(spec) => {
                    self.perform(spec, 0, None);
                    self.answer(plugin, call_id, Ok(ok()));
                }
                Err(e) => self.answer(
                    plugin,
                    call_id,
                    Err(RpcError::invalid_params(format!("not an action: {e}"))),
                ),
            },
            HostRequest::MenuShow { items } => {
                if items.is_empty() || items.len() > haven_protocol::host_api::MAX_CARD_BUTTONS {
                    self.answer(
                        plugin,
                        call_id,
                        Err(RpcError::invalid_params("a menu has 1 to 3 items")),
                    );
                    return;
                }
                let buttons = items
                    .iter()
                    .map(|i| CardButton {
                        id: i.id.clone(),
                        label: i.label.clone(),
                    })
                    .collect();
                self.show_card(Some(plugin.clone()), call_id, String::new(), String::new(), buttons, Some(items));
            }
            HostRequest::CardShow {
                title,
                body,
                buttons,
            } => {
                let buttons = buttons
                    .into_iter()
                    .map(|b| CardButton {
                        id: b.id,
                        label: b.label,
                    })
                    .collect();
                self.show_card(Some(plugin.clone()), call_id, title, body, buttons, None);
            }
            HostRequest::Log { level, message } => {
                let id = plugin;
                match level {
                    haven_protocol::LogLevel::Debug => tracing::debug!(target: "plugin", "{id}: {message}"),
                    haven_protocol::LogLevel::Info => tracing::info!(target: "plugin", "{id}: {message}"),
                    haven_protocol::LogLevel::Warn => tracing::warn!(target: "plugin", "{id}: {message}"),
                    haven_protocol::LogLevel::Error => tracing::error!(target: "plugin", "{id}: {message}"),
                }
                self.answer(plugin, call_id, Ok(ok()));
            }
        }
    }

    // ---- configuration ----

    /// Loads the file now (the pipe's `reload`, the tray, the `reload` builtin). Returns whether
    /// the new configuration applies at once (a menu that is open defers it).
    fn reload_now(&mut self) -> bool {
        let finder = Arc::clone(&self.backend.get().finder);
        let loaded = load_with(&self.dirs, self.os, &*finder);
        self.apply_loaded(loaded);
        // a reload also gives plugins that gave up a fresh start
        let at = self.now();
        self.queue.push_back(Msg::Command {
            command: CliCommand::ResetFailedPlugins,
            at,
        });
        self.drain();
        !self.state.reload_pending()
    }

    /// A freshly read configuration. Only a clean read of `config.toml` replaces the running
    /// one; a broken file keeps what runs, and the core shows why.
    fn apply_loaded(&mut self, mut loaded: Loaded) {
        follow_system_motion(&mut loaded.config, &self.backend.get());
        for issue in &loaded.issues {
            match issue.severity {
                Severity::Error => tracing::error!("config: {issue}"),
                Severity::Warning => tracing::warn!("config: {issue}"),
            }
        }
        tracing::info!(source = ?loaded.source, menus = loaded.config.menus.len(), "config loaded");
        self.source = loaded.source;
        self.issues.clone_from(&loaded.issues);
        let msg = if loaded.source == Source::ConfigFile {
            if **self.state.config() == loaded.config && !self.state.reload_pending() {
                self.rescan_plugins();
                return;
            }
            Msg::Config(Ok(Arc::new(loaded.config)))
        } else {
            Msg::Config(Err(loaded.issues))
        };
        self.queue.push_back(msg);
        self.drain();
        self.sync_hook_suspended();
        self.rescan_plugins();
    }

    fn sync_hook_suspended(&mut self) {
        let want = should_suspend_hooks(self.state.config(), self.foreground.as_ref());
        if want != self.hook_suspended {
            self.hook_suspended = want;
            (self.backend.get().set_hook_suspended)(want);
        }
    }

    // ---- the pipe ----

    fn cli(&mut self, request: Request) -> Response {
        match request {
            Request::State => Response::ok(self.snapshot()),
            Request::Quit => {
                self.stopping = true;
                Response::ok(json!({ "quitting": true }))
            }
            Request::Reload => {
                let applied = self.reload_now();
                Response::ok(json!({
                    "applied": applied,
                    "deferred": !applied,
                    "source": self.source,
                    "issues": self.issues.len(),
                }))
            }
            Request::Close => {
                self.command(CliCommand::Close);
                Response::ok(json!({ "open_menu": self.state.open_menu_id().map(|m| m.as_str().to_owned()) }))
            }
            Request::Open { menu } => self.open(&menu),
            Request::RestartPlugin { plugin } => self.restart_from_pipe(&plugin),
            Request::PauseHotkeys { seconds } => {
                self.pause_hotkeys(seconds);
                Response::ok(json!({ "paused": self.pause.recorder }))
            }
        }
    }

    /// The same as the tray's "Restart".
    fn restart_from_pipe(&mut self, plugin: &str) -> Response {
        let known = self.state.plugin_states().into_iter().map(|(id, ..)| id);
        let Some(id) = known.into_iter().find(|id| id.as_str() == plugin) else {
            return Response::err(format!("unknown plugin `{plugin}`"));
        };
        let at = self.now();
        self.queue
            .push_back(Msg::Platform(PlatformEvent::Tray {
                command: TrayCommand::RestartPlugin(id),
                at,
            }));
        self.drain();
        Response::ok(json!({ "restarting": plugin }))
    }

    fn command(&mut self, command: CliCommand) {
        self.trace.mark_start();
        self.queue.push_back(Msg::Context(self.context.context()));
        let at = self.now();
        self.queue.push_back(Msg::Command { command, at });
        self.drain();
    }

    fn open(&mut self, menu: &str) -> Response {
        let config: Arc<Config> = Arc::clone(self.state.config());
        let Some(found) = config.menus.get(menu) else {
            return Response::err(format!("unknown menu `{menu}`"));
        };
        if let Some(reason) = &found.disabled {
            return Response::err(format!("menu `{menu}` is disabled: {reason}"));
        }
        if uses_setting(&config) {
            self.look_at_front();
        }
        if let Some(why) = self.pause.why() {
            return Response::err(format!("haven is paused {why}: menu `{menu}` was not opened"));
        }
        let was_open = self.state.open_menu_id().is_some_and(|m| m.as_str() == menu);
        self.command(CliCommand::Open {
            menu: menu.into(),
        });
        let now_open = self.state.open_menu_id().map(|m| m.as_str().to_owned());
        let action = if was_open {
            "closed"
        } else if now_open.as_deref() == Some(menu) {
            "opened"
        } else {
            return Response::err(format!("menu `{menu}` could not be opened"));
        };
        tracing::info!(menu, action, "open command");
        Response::ok(json!({ "action": action, "menu": menu, "open_menu": now_open }))
    }

    fn snapshot(&self) -> Value {
        let plugins: Vec<Value> = self
            .state
            .plugin_states()
            .into_iter()
            .map(|(id, st, err)| json!({ "id": id, "state": format!("{st:?}"), "error": err }))
            .collect();
        let caps = self.state.capabilities();
        to_json(&Snapshot {
            config_dir: &self.dirs.config_dir,
            config: self.state.config(),
            source: self.source,
            issues: &self.issues,
            open_menu: self.state.open_menu_id().map(haven_api::MenuId::as_str),
            reload_pending: self.state.reload_pending(),
            plugins,
            pause_reasons: self.pause.reasons(),
            front: self.backend.get().foreground.current(),
            capabilities: json!({
                "hotkey_release": caps.hotkey_release,
                "cursor_position": caps.cursor_position,
                "raw_input": caps.raw_input,
                "foreground_app": caps.foreground_app,
                "selection": caps.selection,
            }),
        })
    }

    // ---- thread supervision ----

    /// An adapter thread ended. The first time it is built again and the menu closes; the second
    /// time the core hears of it (it marks the tray) and a toast tells the user. Returns
    /// whether the core must see the message.
    fn thread_died(&mut self, name: &str, at: Stamp) -> bool {
        tracing::error!(target: "effect", "thread {name} died");
        if name == "haven-render" {
            return true;
        }
        let n = self.restarts.entry(name.to_owned()).or_insert(0);
        *n += 1;
        if *n > 1 {
            self.effect_failed(
                Component::EnvWatch,
                "thread_died",
                format!("{name} stopped again; restart haven to bring it back"),
            );
            return true;
        }
        let old = self.backend.get();
        let Some(rebuild) = old.rebuild.clone() else {
            return true;
        };
        match rebuild(name, &old) {
            Ok(new) => {
                new.attach_all(&self.sink);
                self.backend.replace(new.clone());
                match name {
                    "haven-hotkeys" | "haven-keys" => {
                        (new.set_hook_suspended)(self.hook_suspended);
                        if !self.keys_let_go
                            && let Err(e) = new.hotkeys.set(&self.hotkeys)
                        {
                            tracing::warn!(target: "effect", "hotkeys not registered again: {e}");
                        }
                    }
                    "haven-env" => {
                        let uses = uses_setting(self.state.config());
                        new.env.watch_front_fullscreen(uses);
                        if let Err(e) = new.env.start() {
                            tracing::warn!(target: "effect", "environment watch not started again: {e}");
                        }
                        if uses {
                            self.look_at_front();
                        }
                    }
                    "haven-tray" => {
                        if let Some(s) = &self.last_tray {
                            new.tray.set_status(s);
                        }
                    }
                    "haven-pinned" => self.render.send(RenderCmd::PinnedRebuild),
                    "haven-pointer" => {
                        let raw = self.state.config().tuning.raw_scale;
                        (new.set_raw_factor)(raw);
                    }
                    _ => {}
                }
                tracing::warn!(target: "effect", "{name} restarted");
                // Whatever was open lost its input: close it.
                self.queue.push_back(Msg::InputLost { at });
                self.queue.push_back(Msg::Platform(PlatformEvent::Done(Completion {
                    source: Component::EnvWatch,
                    kind: "thread_restarted".to_owned(),
                    detail: name.to_owned(),
                    at,
                })));
                false
            }
            Err(e) => {
                self.effect_failed(Component::EnvWatch, "thread_died", format!("{name}: {e}"));
                true
            }
        }
    }
}

/// Where the log of a plugin's stderr is (for the tray and the docs).
pub fn plugin_log(dirs: &ConfigDirs, id: &str) -> PathBuf {
    dirs.state_dir().join("plugins").join(format!("{id}.log"))
}

/// Test faults of the guard: end abnormally, or stop this thread for good.
fn fail_on_purpose(fault: Fault) {
    tracing::warn!("failing on purpose: {fault:?}");
    match fault {
        Fault::Crash => std::process::abort(),
        Fault::Hang => loop {
            std::thread::park();
        },
    }
}

/// `animations = "auto"` with the system animations off: the menus calm down as with
/// `reduce_motion = true`.
fn follow_system_motion(cfg: &mut Config, b: &Backend) {
    if cfg.tuning.animations == haven_api::config::Animations::Auto && !(b.system_animations)() {
        cfg.tuning.reduce_motion = true;
    }
}

fn should_suspend_hooks(cfg: &Config, front: Option<&ForegroundInfo>) -> bool {
    front
        .and_then(|front| cfg.app_rule(front))
        .and_then(|rule| rule.hook_hotkeys)
        == Some(haven_api::HookHotkeysMode::Off)
}

#[cfg(test)]
mod tests {
    use super::*;
    use haven_api::{AppRule, HookHotkeysMode};

    #[test]
    fn should_suspend_hooks_matches_case_insensitively() {
        let mut cfg = Config::default();
        cfg.apps.insert(
            "Valorant.exe".to_owned(),
            AppRule {
                hook_hotkeys: Some(HookHotkeysMode::Off),
                ..AppRule::default()
            },
        );
        cfg.apps.insert(
            "Code.exe".to_owned(),
            AppRule {
                hook_hotkeys: Some(HookHotkeysMode::On),
                ..AppRule::default()
            },
        );

        let suspends = |exe: &str| {
            let front = ForegroundInfo {
                exe: exe.to_owned(),
                ..ForegroundInfo::default()
            };
            should_suspend_hooks(&cfg, Some(&front))
        };
        assert!(!should_suspend_hooks(&cfg, None));
        assert!(suspends("valorant.exe"));
        assert!(suspends("VALORANT.EXE"));
        assert!(!suspends("code.exe"));
        assert!(!suspends("notepad.exe"));
    }
}

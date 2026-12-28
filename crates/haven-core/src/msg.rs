//! The two vocabularies of the core: `Msg` in (everything that can happen) and `Effect` out
//! (everything the core asks the outside to do). No logic lives here.

use std::collections::BTreeMap;
use std::sync::Arc;

use haven_api::action::RunAction;
use haven_protocol::{DeadlineOverrides, UiContent};
use haven_api::{
    Builtin, CliCommand, Config, CursorCmd, FieldsSnapshot, ForegroundInfo, HookCmd, MouseHookCmd, PinnedCmd, RowAction, HotkeySet, InjectRequest, Issue,
    LogEntry, MonitorInfo, OverlayCmd, PlatformEvent, PluginId, Point, PointerCmd, RequestId,
    SearchId, SearchRow, Stamp, TimerFired, TimerId, TimerSpec, Toast, TrayStatus, Value, View,
};

/// A plugin process fact, as the plugin reader thread reports it.
///
/// Stands in for `haven_protocol::HostEvent`: the shape is the minimal one the supervisor and
/// the search session need, so the later mapping from the protocol type is mechanical (one
/// `match` in the app: `HostEvent::Ready -> PluginFact::Ready`, and so on). The facts are what
/// the host observed; every decision (restart, backoff, failed, deadlines) is made here.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginMsgPlaceholder {
    pub plugin: PluginId,
    pub at: Stamp,
    pub fact: PluginFact,
}

/// One search row reported by a plugin, together with optional clipboard/fill payloads
/// handled by the core without exposing them to the renderer view.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginSearchItem {
    pub row: SearchRow,
    pub copy_text: Option<String>,
    pub fill_text: Option<String>,
    /// `Some(item)`: a new version of the row at that place of the plugin's answer to this
    /// search. `None`: a new row, at the next place.
    pub replaces: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PluginFact {
    /// The plugin manifest was read (sent by the app at start and after a plugin rescan).
    Discovered {
        /// Spawn right after login (the app sends `Prestart` after its delay).
        prestart: bool,
        /// The plugin answers `search.query`.
        searchable: bool,
        /// Optional search keyword (`kw ` + text scopes the search).
        keyword: Option<String>,
        /// Names of its actions that need the foreground selection (`needs_selection`).
        selection_actions: Vec<String>,
        /// The manifest's `[deadlines]` (empty means the defaults).
        deadlines: DeadlineOverrides,
        /// Keep the search panel open unfocused on blur instead of closing it.
        keep_open_on_blur: bool,
    },
    /// The prestart delay elapsed: spawn when not running.
    Prestart,
    /// The `initialize` handshake finished.
    Ready,
    /// The process ended (reader EOF or exit status).
    Exited { code: Option<i32> },
    /// A request was accepted or answered.
    Response { req: RequestId },
    /// A request failed.
    Error { req: RequestId, msg: String },
    /// `ui.update` for the `hub` surface.
    HubUpdate(Box<UiContent>),
    /// A `ui.input` was answered with `close = true` (in place of `Response`).
    HubClose { req: RequestId },
    /// The host gave up waiting for a request.
    Timeout { req: RequestId },
    /// One batch of rows of a `search.query` answer. A plugin may send several; `done` marks
    /// its last (possibly empty) one.
    SearchItems {
        search: SearchId,
        items: Vec<PluginSearchItem>,
        done: bool,
    },
}

/// What the core asks the plugin host to do. Stands in for the protocol-side effect type.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginEffectPlaceholder {
    /// Start the process and run the handshake. `restart` is false for the first start.
    Spawn { plugin: PluginId, restart: bool },
    Call {
        plugin: PluginId,
        req: RequestId,
        call: PluginCall,
        /// The window that keys or text produced by this call may go to; `None` is any.
        target: Option<u64>,
    },
    /// `$/cancelRequest`.
    Cancel { plugin: PluginId, req: RequestId },
    /// Kill the process (after the grace period).
    Kill { plugin: PluginId },
}

#[derive(Debug, Clone, PartialEq)]
pub enum PluginCall {
    /// `action.invoke`; `selection` is the text read before the call, when the action needs it.
    Invoke {
        action: String,
        params: BTreeMap<String, Value>,
        selection: Option<String>,
    },
    /// `search.query`.
    Search {
        search: SearchId,
        query: String,
        scope: Option<String>,
    },
    /// Run the row `item` (index inside that plugin's answer) of an earlier search.
    /// `action` says how: Enter (`Default`), Ctrl+Shift+Enter (`Admin`), Shift+Enter (`Folder`).
    Activate {
        search: SearchId,
        item: usize,
        action: RowAction,
    },
    /// `ui.input` for the `hub` surface.
    HubInput { input: HubCommand },
    /// The centre of a music menu came into view (`menu.opened`) or went away
    /// (`menu.closed`). A notification: nothing answers it.
    HubShown(bool),
}

/// What the mouse did to the player in the centre.
#[derive(Debug, Clone, PartialEq)]
pub enum HubCommand {
    Click,
    Right,
    Middle,
    /// Wheel notches, up is positive.
    Wheel { notches: f32 },
    /// The record was turned to a position of `track`.
    Seek { track: String, position_ms: u64 },
    Next,
    Previous,
}

/// Result of `Effect::ReadSelection`, posted by the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionDone {
    pub request: RequestId,
    /// The selected text, or the reason it could not be read.
    pub result: Result<String, String>,
    pub at: Stamp,
}

/// A program that the next steps of a chain wait for.
#[derive(Debug, Clone, PartialEq)]
pub struct WaitedRun {
    pub action: RunAction,
    pub request: RequestId,
    /// The window the next steps are for; it gets a moment to come back to the front.
    pub target: Option<u64>,
}

/// Result of `Effect::RunAndWait`, posted by the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEnded {
    pub request: RequestId,
    /// `false` = the program could not be started (reported apart from this).
    pub started: bool,
    pub at: Stamp,
}

/// The answer to `Effect::ReadClipboard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardDone {
    pub request: RequestId,
    /// The clipboard text (`None` = empty or not text), or the reason it could not be read.
    pub result: Result<Option<String>, String>,
    pub at: Stamp,
}

/// Facts the owner thread queries from the platform and hands over before the hotkey message
/// (the core never calls out). The latest values are used by the next open.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Context {
    /// Cursor position at that moment (`None` when the backend cannot tell).
    pub cursor: Option<Point>,
    pub foreground: Option<ForegroundInfo>,
    /// The full monitor list, when it is known or changed.
    pub monitors: Option<Vec<MonitorInfo>>,
}

/// Everything the owner thread feeds into `update`.
#[derive(Debug, Clone)]
pub enum Msg {
    /// Hotkey, pointer, key, focus, environment, tray, UI clicks, done/failed, thread death.
    Platform(PlatformEvent),
    Timer(TimerFired),
    /// A plugin process fact, from the plugin reader thread.
    Plugin(PluginMsgPlaceholder),
    /// A parsed configuration (or the issues that rejected it).
    Config(Result<Arc<Config>, Vec<Issue>>),
    /// A command from the CLI pipe.
    Command {
        command: CliCommand,
        at: Stamp,
    },
    /// The front window asked for at a hotkey press; `None` when there is none.
    Foreground(Option<ForegroundInfo>),
    /// A restarted thread lost the input of whatever was open: close it.
    InputLost { at: Stamp },
    Selection(SelectionDone),
    /// A program that a chain waits for has ended.
    RunEnded(RunEnded),
    /// The clipboard text asked for by `Effect::ReadClipboard`.
    Clipboard(ClipboardDone),
    /// Saved field data, posted once at start (before the first hotkey).
    RestoreFields(FieldsSnapshot),
    /// Cursor, foreground and monitors, posted right before a hotkey or command that may open.
    Context(Context),
}

impl Msg {
    /// The producer's stamp, when the message has one.
    pub fn at(&self) -> Option<Stamp> {
        match self {
            Self::Platform(e) => Some(e.at()),
            Self::Timer(t) => Some(t.at),
            Self::Command { at, .. } | Self::InputLost { at } => Some(*at),
            Self::Selection(s) => Some(s.at),
            Self::RunEnded(r) => Some(r.at),
            Self::Clipboard(c) => Some(c.at),
            Self::Plugin(p) => Some(p.at),
            Self::Config(_)
            | Self::Context(_)
            | Self::Foreground(_)
            | Self::RestoreFields(_) => None,
        }
    }
}

/// Everything `update` asks the outside to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Latest-wins frame request for the render thread.
    Present(Box<View>),
    Overlay(OverlayCmd),
    Hook(HookCmd),
    Pointer(PointerCmd),
    SetHotkeys(HotkeySet),
    SetTimer(TimerSpec),
    CancelTimer(TimerId),
    Plugin(PluginEffectPlaceholder),
    /// Worker: start a program.
    Run(RunAction),
    /// Worker: start a program and tell when it has ended (the answer is `Msg::RunEnded`).
    RunAndWait(WaitedRun),
    /// Worker: open a file, folder or URL.
    Open(String),
    /// Worker: inject keys or text once the menu chord is up.
    Inject(InjectRequest),
    /// Worker: read the selection (the answer is `Msg::Selection`).
    ReadSelection(RequestId),
    /// Worker: read the clipboard text (the answer is `Msg::Clipboard`).
    ReadClipboard(RequestId),
    /// Worker: put text on the clipboard.
    WriteClipboard(String),
    /// Arm or disarm the low-level mouse hook (armed only while the wheel has the mouse).
    MouseHook(MouseHookCmd),
    /// Show or hide the real cursor (shown while the field has the keyboard).
    Cursor(CursorCmd),
    /// Windows of pinned fields.
    Pinned(PinnedCmd),
    /// The data to keep between runs changed (menu field text, pinned fields).
    SaveFields(FieldsSnapshot),
    /// An app-level action: open settings, reload the config, quit.
    Builtin(Builtin),
    Toast(Toast),
    Tray(TrayStatus),
    Log(LogEntry),
}

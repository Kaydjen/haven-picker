//! Payload structs of core effects, shared by the core (which emits them) and the executors
//! (app, platform, ui).

use serde::{Deserialize, Serialize};

use crate::geom::{MonitorInfo, Point};
use crate::ids::{MenuId, RequestId, TimerId};
use crate::input::HotkeyBinding;
use crate::keyfilter::FilterMode;

/// Where the wheel goes when it opens or moves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub monitor: MonitorInfo,
    /// Centre of the wheel, already clamped to the monitor.
    pub centre: Point,
    /// Outer radius in physical pixels (window size derives from it).
    pub radius: f32,
    /// Nesting level of the wheel (0 = root); one window per level.
    pub level: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum OverlayCmd {
    /// Show the wheel window .
    Show(Placement),
    /// Move or resize an already shown level, e.g. a child wheel.
    Place(Placement),
    Hide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HookCmd {
    /// Install the keyboard hook with this initial mode.
    Arm(FilterMode),
    SetMode(FilterMode),
    Disarm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointerCmd {
    Start(crate::config::PointerMode),
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerSpec {
    pub id: TimerId,
    pub after_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastKind {
    Info,
    Warning,
    Error,
}

/// The slot a message is about: where it was on screen and where it is written in the config.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    pub menu: String,
    pub slot: String,
    /// What the slot is called on the wheel.
    pub label: String,
    /// Line of the slot in `config.toml`, when the parser knew it.
    pub line: Option<u32>,
    /// Monitor and centre of the wheel the slot was chosen on.
    pub monitor: Option<MonitorInfo>,
    pub centre: Point,
}

/// A short message near the wheel (or tray balloon when no overlay is shown).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Toast {
    /// Dedup key: the same key is shown once per menu opening.
    pub key: String,
    pub kind: ToastKind,
    /// The short text.
    pub text: String,
    /// The full error text for the details card, when there is more than `text`.
    pub detail: Option<String>,
    /// The slot whose action failed, if any.
    pub origin: Option<Origin>,
}

/// Keys or text to inject; the executor waits until every key of the menu chord is up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InjectRequest {
    pub request: RequestId,
    pub payload: Inject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Inject {
    /// A key sequence in the config syntax, e.g. `Ctrl+Shift+T`.
    Keys(String),
    Text(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayLevel {
    Ok,
    Degraded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayStatus {
    pub level: TrayLevel,
    /// Tooltip text (e.g. which plugin failed).
    pub tooltip: String,
    /// Plugins that can be restarted from the tray menu.
    pub restartable: Vec<crate::ids::PluginId>,
    /// The person paused the app: the menu offers to resume instead of to pause.
    pub paused_by_hand: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub level: LogLevel,
    pub target: String,
    pub message: String,
}

/// Replaces the registered hotkeys as a whole.
pub type HotkeySet = Vec<HotkeyBinding>;

/// A menu id with its resolved hotkey registration outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingFailure {
    pub menu: MenuId,
    pub reason: String,
}

/// How a search row is activated: Enter, Ctrl+Shift+Enter, Shift+Enter or Ctrl+Enter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowAction {
    #[default]
    Default,
    /// Run elevated.
    Admin,
    /// Open the folder that holds the item.
    Folder,
    /// Fill the active search field with the row's `fill_text` (Ctrl+Enter).
    Fill,
}

impl RowAction {
    /// Ctrl+Shift = admin, Shift = folder, Ctrl = fill, neither = default.
    pub fn from_mods(shift: bool, ctrl: bool) -> Self {
        match (shift, ctrl) {
            (true, true) => Self::Admin,
            (true, false) => Self::Folder,
            (false, true) => Self::Fill,
            (false, false) => Self::Default,
        }
    }

    /// The wire name used in the protocol (`default`, `admin`, `folder`, `fill`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Admin => "admin",
            Self::Folder => "folder",
            Self::Fill => "fill",
        }
    }
}

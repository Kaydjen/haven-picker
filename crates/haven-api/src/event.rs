//! What platform adapters post to the core, plus the other small payloads that cross the thread
//! boundaries. The app wraps `PlatformEvent` into the core's `Msg`; adapters never see `Msg`.

use serde::{Deserialize, Serialize};

use crate::ids::{MenuId, PluginId, RequestId, TimerId};
use crate::input::{EnvEvent, HotkeyEvent, KeyEvent, PointerDelta};
use crate::payload::Origin;
use crate::time::Stamp;

/// The adapter or thread a report comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Component {
    Hotkeys,
    KeyCapture,
    Pointer,
    Overlay,
    Displays,
    Foreground,
    Selection,
    Injector,
    Launcher,
    Tray,
    EnvWatch,
    Render,
    Scheduler,
    Config,
}

/// An adapter could not do what it was asked. The core decides: toast (deduped by `key()`),
/// plugin state change, log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub source: Component,
    /// Short stable code, e.g. `hotkey_registration`, `spawn`.
    pub kind: String,
    pub detail: String,
    pub at: Stamp,
    /// The slot the failed action came from, when it came from one.
    #[serde(default)]
    pub origin: Option<Origin>,
}

impl Failure {
    /// Dedup key for toasts.
    pub fn key(&self) -> String {
        format!("{:?}:{}", self.source, self.kind)
    }
}

/// Something finished that the core waits for (a launch, a hide, an adapter restart).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    pub source: Component,
    pub kind: String,
    pub detail: String,
    pub at: Stamp,
}

/// Tray menu entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrayCommand {
    OpenConfig,
    ConfigReference,
    Reload,
    ShowLog,
    RestartPlugin(PluginId),
    Quit,
}

/// Clicks on the panel (card buttons), reported by the render side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiEvent {
    CardButton { card: RequestId, button: String },
    CardDismissed { card: RequestId },
    /// The pointer entered or left the panel while it takes the mouse (a message or a card).
    PanelHover { inside: bool },
}

/// Commands from the single-instance pipe (`haven open|close|reload|quit|state`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CliCommand {
    /// Toggles the menu (opens it, or closes it when it is the open one).
    Open {
        menu: MenuId,
    },
    Close,
    Reload,
    Quit,
    /// A reload was done: plugins that gave up (`Failed`) are started again.
    ResetFailedPlugins,
    /// Print the diagnostics JSON (answered by the app, ignored by the menu machine).
    State,
}

/// A timer that fired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerFired {
    pub id: TimerId,
    pub at: Stamp,
}

/// Everything platform adapters and UI threads post.
#[derive(Debug, Clone, PartialEq)]
pub enum PlatformEvent {
    Hotkey(HotkeyEvent),
    Pointer(PointerDelta),
    Key(KeyEvent),
    /// The overlay lost focus (only meaningful for `TakesFocus` backends).
    FocusLost(Stamp),
    Env {
        event: EnvEvent,
        at: Stamp,
    },
    Tray {
        command: TrayCommand,
        at: Stamp,
    },
    Ui {
        event: UiEvent,
        at: Stamp,
    },
    Done(Completion),
    Failed(Failure),
    /// A thread of the named adapter panicked or ended.
    ThreadDied {
        name: String,
        at: Stamp,
    },
}

impl PlatformEvent {
    /// The producer's stamp.
    pub fn at(&self) -> Stamp {
        match self {
            Self::Hotkey(e) => e.at,
            Self::Pointer(e) => e.at,
            Self::Key(e) => e.at,
            Self::FocusLost(at)
            | Self::Env { at, .. }
            | Self::Tray { at, .. }
            | Self::Ui { at, .. }
            | Self::ThreadDied { at, .. } => *at,
            Self::Done(c) => c.at,
            Self::Failed(f) => f.at,
        }
    }
}

/// Where adapters post. Implemented by the app (a channel sender that wraps the event into the
/// core's `Msg` and wakes the owner thread). Never blocks.
pub trait Sink: Send + Sync {
    fn post(&self, event: PlatformEvent);
}

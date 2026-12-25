//! What platform adapters post to the core, plus the other small payloads that cross the thread
//! boundaries. The app wraps `PlatformEvent` into the core's `Msg`; adapters never see `Msg`.

use serde::{Deserialize, Serialize};

use crate::field::FieldId;
use crate::geom::Point;
use crate::ids::{MenuId, PluginId, RequestId, TimerId};
use crate::input::{EnvEvent, HotkeyEvent, Key, KeyEvent, PointerDelta};
use crate::payload::{Origin, RowAction};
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
    Pause,
    Resume,
    Quit,
}

/// Clicks on the panel (card buttons), reported by the render side.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum UiEvent {
    CardButton { card: RequestId, button: String },
    CardDismissed { card: RequestId },
    /// The pointer entered or left the panel while it takes the mouse (a message or a card).
    PanelHover { inside: bool },
    /// The pin button of the menu field was clicked.
    PinButton,
    /// The unfocused search panel was clicked on its chrome/rim to regain focus.
    PanelFocus,
    /// The close button of an unfocused search panel was clicked.
    PanelClose,
    /// The menu field's selection was changed with the mouse (byte offsets).
    FieldSelect { anchor: usize, caret: usize },
    /// The result list is drawn above or below the field (decides what Up and Down mean).
    ListSide { above: bool },
    /// A result row was clicked: it is selected and activated like Enter (`index` is the row's
    /// place in the whole result list, not in the visible window); Shift and Ctrl change what
    /// the activation does, as with Enter.
    RowClick {
        index: usize,
        #[serde(default)]
        action: RowAction,
    },
    /// The unpinned panel window was dragged to this top-left position (physical screen pixels).
    PanelMoved { pos: Point },
    /// The rendered/dragged top-left of the unpinned menu field (physical screen pixels).
    FieldPos { pos: Point },
    /// The mouse did something in the menu field's text (panel-window pixels); the render side
    /// turns the points into `FieldSelect` because it knows the text metrics.
    FieldMouse { mouse: PinnedMouse },
    /// The mouse did something in a pinned field's window (window-local pixels); the render
    /// side turns the points into selections because it knows the text metrics.
    PinnedMouse { id: FieldId, mouse: PinnedMouse },
}

fn default_clicks() -> u8 {
    1
}

/// What the mouse did in a pinned field's window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PinnedMouse {
    /// The pointer entered or left the pin button.
    PinHover(bool),
    /// The button went down on the text; the point is window-local pixels.
    TextDown {
        x: i32,
        y: i32,
        #[serde(default = "default_clicks")]
        clicks: u8,
        #[serde(default)]
        shift: bool,
    },
    /// The pointer moved with the button held after a `TextDown`.
    TextDrag { x: i32, y: i32 },
    /// A plain click outside the text: the caret goes to the end.
    EndClick,
    /// A drag of the window started (`true`) or ended (`false`).
    Drag(bool),
}

/// What a pinned field's window reports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PinnedEvent {
    /// A key typed in the focused window (named keys and translated text).
    Key(Key),
    /// Selection changed with the mouse.
    Select { anchor: usize, caret: usize },
    /// The window got or lost the keyboard.
    Focus(bool),
    /// The window was dragged; `monitor` is the name of the monitor it is on.
    Moved { pos: Point, monitor: String },
    /// Its unpin button was clicked.
    Unpin,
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

/// A button or the wheel of the mouse, for the player in the centre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HubMouse {
    LeftDown,
    LeftUp,
    MiddleDown,
    RightDown,
    /// Wheel notches, up is positive.
    Wheel { notches: f32 },
}

/// Everything platform adapters and UI threads post.
#[derive(Debug, Clone, PartialEq)]
pub enum PlatformEvent {
    Hotkey(HotkeyEvent),
    Pointer(PointerDelta),
    Key(KeyEvent),
    /// Left mouse click anywhere while the mouse hook is armed (the click and its button-up are swallowed).
    MouseClick(Stamp),
    /// Left or right mouse button pressed outside the panel while observing outside clicks (never swallowed).
    OutsideClick(Stamp),
    /// The mouse for the player in the centre, while the mouse hook command is
    /// `MouseHookCmd::Hub`.
    HubMouse { input: HubMouse, at: Stamp },
    /// The mouse's forward or back button, while the mouse hook command asks for them.
    SideButton { forward: bool, at: Stamp },
    /// Mouse wheel over the result list, in lines (positive = down).
    ListScroll { lines: i32, at: Stamp },
    /// A pinned field's window.
    Pinned {
        id: FieldId,
        event: PinnedEvent,
        at: Stamp,
    },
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
            | Self::MouseClick(at)
            | Self::OutsideClick(at)
            | Self::ListScroll { at, .. }
            | Self::HubMouse { at, .. }
            | Self::SideButton { at, .. }
            | Self::Pinned { at, .. }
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

//! Input vocabulary: keys, hotkey events, pointer deltas, capabilities and environment events.

use serde::{Deserialize, Serialize};

use crate::geom::{MonitorInfo, Vector};
use crate::ids::MenuId;
use crate::time::Stamp;

/// Platform-neutral name of the keys the menu machine cares about. Everything else is `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyName {
    Esc,
    Backspace,
    Enter,
    Tab,
    Up,
    Down,
    Left,
    Right,
    Delete,
    Home,
    End,
    /// A latin letter key (lowercase), named by the key itself so Ctrl shortcuts work in any
    /// layout. Plain letters are `Printable`; this name is used only when Ctrl is held.
    Letter(char),
    /// Function key `F1`..`F24`.
    F(u8),
    /// Shift, Ctrl, Alt or Win on their own.
    Modifier,
    /// A key that produces text (letters, digits, punctuation, Space).
    Printable,
    Other,
}

/// Modifier state at the moment of a key event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub win: bool,
}

impl Mods {
    /// Ctrl, Alt or Win held (Shift alone does not make a combo).
    pub fn is_combo(self) -> bool {
        self.ctrl || self.alt || self.win
    }
}

/// A physical key press as the hook saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyCode {
    pub name: KeyName,
    /// Platform virtual-key code (opaque to the core).
    pub vk: u32,
    pub scan: u32,
    pub mods: Mods,
    /// Auto-repeat of a key that is already down.
    pub repeat: bool,
}

/// What a key event carries: a named key for navigation, or already translated text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Key {
    Code(KeyCode),
    /// Text typed with the foreground layout (translated by the hook thread).
    Text(String),
    /// Ctrl went down and up with no other key between and not as part of the menu chord.
    CtrlTap,
    /// A Win key pressed and released on its own (the Start menu).
    WinTap,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEvent {
    pub key: Key,
    pub at: Stamp,
    /// Auto-repeat of a key that is already down.
    pub repeat: bool,
    /// Shift was held: translated text does not tell it.
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyEdge {
    Pressed,
    Released,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyEvent {
    pub menu: MenuId,
    pub edge: HotkeyEdge,
    pub at: Stamp,
}

/// Pointer movement summed by the input thread (physical pixels or raw counts, see
/// `PointerMode`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PointerDelta {
    pub delta: Vector,
    pub at: Stamp,
}

/// How the overlay gets keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyCaptureMode {
    /// The overlay never takes focus; keys come from a hook.
    Passive,
    /// The overlay takes focus and gives it back; keys arrive as window input.
    TakesFocus,
}

/// What the running backend can do. The core degrades by these flags (design 3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// A hotkey release can be observed (otherwise every open is a tap).
    pub hotkey_release: bool,
    /// The cursor position can be read (otherwise the anchor waits for the first motion).
    pub cursor_position: bool,
    pub key_capture: KeyCaptureMode,
    /// Raw mouse deltas are available (needed for locked-cursor games).
    pub raw_input: bool,
    /// The foreground application can be queried.
    pub foreground_app: bool,
    /// The selected text of the foreground application can be read.
    pub selection: bool,
}

impl Default for Capabilities {
    /// The Windows desktop profile.
    fn default() -> Self {
        Self {
            hotkey_release: true,
            cursor_position: true,
            key_capture: KeyCaptureMode::Passive,
            raw_input: true,
            foreground_app: true,
            selection: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FullscreenKind {
    #[default]
    None,
    /// Borderless window covering the monitor.
    Borderless,
    /// Exclusive full screen (blind mode by default).
    Exclusive,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForegroundInfo {
    /// Executable file name, e.g. `notepad.exe`.
    pub exe: String,
    /// The window's own name for its program, where the system has one (Linux: the app id).
    /// It tells apart programs that share one `exe`, such as games run through Proton.
    pub app_id: Option<String>,
    pub title: String,
    /// Opaque window handle for `keys` targeting and logs.
    pub window: u64,
    pub fullscreen: FullscreenKind,
    /// The program looks like a game. Only looked at while it is full screen; no system knows
    /// every game, so `false` does not say it is none.
    pub game: bool,
    /// Runs elevated (input to it is blocked by UIPI).
    pub elevated: bool,
}

/// Changes of the environment that cancel an open menu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EnvEvent {
    SessionLock,
    DesktopSwitch,
    ForegroundChanged(ForegroundInfo),
    /// The monitor set or a DPI changed; carries the new full list.
    DisplayChanged(Vec<MonitorInfo>),
}

/// A menu hotkey to register.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyBinding {
    pub menu: MenuId,
    pub hotkey: crate::hotkey::Hotkey,
}

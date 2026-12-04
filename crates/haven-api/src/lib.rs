//! Shared vocabulary of haven: operating system id, hotkeys, issues, actions and the
//! configuration types. Depends on `serde` only.

pub mod action;
pub mod config;
pub mod hotkey;
pub mod issue;
pub mod os;
pub mod theme;
pub mod value;

pub use action::{ActionSpec, Builtin, IfRunning, RunAction, ShellKind, StdoutMode, WindowMode};
pub use config::{
    AppRule, CONFIG_VERSION, Config, ExclusiveMode, FixedPosition, MAX_SLOTS, MAX_SUBMENU_DEPTH,
    MIN_SLOTS, Menu, PluginEntry, PluginsConfig, PointerMode, PointerSource, Position, SameHotkey,
    Slot, Tuning, TypingMode,
};
pub use hotkey::{Hotkey, HotkeyParseError};
pub use issue::{Issue, IssueKind, Scope, Severity};
pub use os::Os;
pub use theme::{THEME_SECTIONS, ThemeConfig};
pub use value::Value;

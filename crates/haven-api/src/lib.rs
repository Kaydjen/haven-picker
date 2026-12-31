//! Shared vocabulary of haven: ids, geometry, input and view types, platform traits, the key
//! filter, plus the OS id, hotkeys, issues, actions and configuration types. Depends on `serde` only.

pub mod action;
pub mod build;
pub mod config;
pub mod event;
pub mod field;
pub mod geom;
pub mod hotkey;
pub mod ids;
pub mod input;
pub mod issue;
pub mod keyfilter;
pub mod os;
pub mod payload;
pub mod platform;
pub mod player;
pub mod theme;
pub mod time;
pub mod value;
pub mod view;

pub use action::{ActionSpec, Builtin, IfRunning, RunAction, ShellKind, StdoutMode, WindowMode};
pub use config::{
    AppRule, CALC_PLUGIN, MUSIC_PLUGIN, CONFIG_VERSION, Config, DEFAULT_DIRECT_HOTKEY, DIRECT_SEARCH_MENU, DEFAULT_LAUNCH_AT, DEFAULT_MAX_ROWS, HookHotkeysMode, LAUNCHER_PLUGIN, SearchConfig, ExclusiveMode, FixedPosition, FullscreenMode, MAX_SLOTS, MAX_SUBMENU_DEPTH,
    MIN_SLOTS, Menu, MenuCentre, PauseIn, PluginEntry, PluginsConfig, PointerMode, PointerSource, Position, SameHotkey,
    Slot, Tuning, TypingMode, plain_name,
};
pub use event::{
    CliCommand, Completion, Component, Failure, PinnedEvent, PinnedMouse, HubMouse, PlatformEvent, Sink, TimerFired, TrayCommand,
    UiEvent,
};
pub use field::{CursorCmd, FieldId, FieldPlace, FieldView, FieldsSnapshot, MouseHookCmd, PinnedCmd, PinnedField, PinnedView, TextView};
pub use geom::{DpiScale, MonitorInfo, Point, Rect, Size, Vector};
pub use hotkey::{Hotkey, HotkeyParseError};
pub use ids::{MenuId, MonitorId, PluginId, RequestId, SearchId, SlotId, TimerId};
pub use input::{
    Capabilities, EnvEvent, ForegroundInfo, FullscreenKind, HotkeyBinding, HotkeyEdge, HotkeyEvent,
    Key, KeyCaptureMode, KeyCode, KeyEvent, KeyName, Mods, PointerDelta,
};
pub use issue::{Issue, IssueKind, Scope, Severity};
pub use keyfilter::{FilterMode, KeyFilter, KeyProbe, SwallowTracker, Verdict, filter_key};
pub use os::Os;
pub use payload::{
    BindingFailure, HookCmd, HotkeySet, Inject, InjectRequest, LogEntry, LogLevel, Origin,
    OverlayCmd, Placement, PointerCmd, RowAction, TimerSpec, Toast, ToastKind, TrayLevel, TrayStatus,
};
pub use player::{PlayerImage, PlayerLook, PlayerTrack, PlayerTurn, PlayerView, RecordLook, TurnAim};
pub use platform::{
    Clipboard, CursorVisibility, MouseHook, Displays, EnvWatch, ExecutableFinder, Foreground, HotkeyHost,
    Injector, KeyCapture, Launcher, Overlay, PinnedRegions, PinnedWindows, PixelBuffer, PlatformError, PlatformInfo,
    PlatformResult, PointerFeed, SelectionReader, Surface, Tray,
};
pub use theme::{
    BAND_APART, DEFAULT_INNER_RADIUS, DEFAULT_RING_RADIUS, THEME_SECTIONS, ThemeConfig,
};
pub use time::{Clock, Stamp};
pub use value::Value;
pub use view::{
    AngleSpan, CLOSE_BUTTON, CardButton, CardView, Dim, DimKind, DynView, MenuView, OPEN_BUTTON,
    SearchRow, SearchView, SlotView, ToastView, TrailLevel, View, ViewMode,
};

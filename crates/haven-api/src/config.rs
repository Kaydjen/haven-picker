//! Configuration model (`config.toml`). Parsing and validation live in `haven-config`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::action::ActionSpec;
use crate::input::ForegroundInfo;
use crate::theme::ThemeConfig;
use crate::value::Value;

pub const CONFIG_VERSION: u32 = 1;
/// Default of `tuning.launch_at`.
pub const DEFAULT_LAUNCH_AT: f32 = 0.15;
pub const MIN_SLOTS: usize = 4;
pub const MAX_SLOTS: usize = 12;
/// Deepest allowed nesting of wheels, the top-level menu counting as 1.
pub const MAX_SUBMENU_DEPTH: usize = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub tuning: Tuning,
    pub theme: ThemeConfig,
    pub menus: BTreeMap<String, Menu>,
    /// Per-app opt-ins keyed by executable name.
    pub apps: BTreeMap<String, AppRule>,
    pub plugins: PluginsConfig,
    pub search: SearchConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            tuning: Tuning::default(),
            theme: ThemeConfig::default(),
            menus: BTreeMap::new(),
            apps: BTreeMap::new(),
            plugins: PluginsConfig::default(),
            search: SearchConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointerSource {
    Auto,
    Cursor,
    Raw,
}

/// Whether the menus animate when the system has animations turned off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Animations {
    /// Follow the system: with its animations off, as `reduce_motion = true`.
    #[default]
    Auto,
    /// Animate whatever the system says.
    On,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SameHotkey {
    Close,
    Ignore,
    /// The next menu's wheel replaces the open one.
    Next,
}

/// Which full-screen programs haven pauses for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PauseIn {
    #[default]
    Off,
    /// Those the system knows as games ([`crate::ForegroundInfo::game`]).
    Games,
    All,
}

/// Menu machine constants. Distances are logical pixels, times are milliseconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tuning {
    pub dead_zone: f32,
    /// Where a slot launches, as a fraction of the ring depth: 0 = at the inner edge, 1 = at the
    /// outer edge of the wheel. Follows the wheel size and the display scale.
    pub launch_at: f32,
    pub tap_ms: u32,
    /// A hotkey let go in the centre after a long press leaves the menu open, as a tap does.
    pub keep_open_on_release: bool,
    pub move_threshold: f32,
    pub settle_ms: u32,
    /// A folder's items appear as a semicircle around the open wheel instead of a new wheel.
    pub semicircle_folders: bool,
    pub flash_ms: u32,
    pub max_open_ms: u32,
    pub pointer_source: PointerSource,
    /// Pixels per raw mouse count when the pointer comes from Raw Input (design U2).
    pub raw_scale: f32,
    /// Multiplies the pointer motion of every source: 2 needs half the hand movement to reach a
    /// slot. The dead zone, the move threshold and the launch point stay in wheel pixels.
    pub pointer_speed: f32,
    pub reduce_motion: bool,
    pub animations: Animations,
    pub same_hotkey: SameHotkey,
    /// The mouse's back and forward buttons go to the previous and the next menu.
    pub side_buttons: bool,
    /// Hide the mouse cursor while a menu is open (the hub dot shows the direction).
    pub hide_cursor: bool,
    /// Pause haven while a full-screen program is in front: hotkeys let go, nothing is sent.
    pub pause_in_fullscreen: PauseIn,
    /// `haven play <program>` closes haven while the program runs.
    pub play_mode: bool,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            dead_zone: 25.0,
            launch_at: DEFAULT_LAUNCH_AT,
            tap_ms: 250,
            keep_open_on_release: false,
            move_threshold: 6.0,
            settle_ms: 80,
            semicircle_folders: false,
            flash_ms: 110,
            max_open_ms: 120_000,
            pointer_source: PointerSource::Auto,
            raw_scale: 1.0,
            pointer_speed: 1.0,
            reduce_motion: false,
            animations: Animations::Auto,
            same_hotkey: SameHotkey::Close,
            side_buttons: true,
            hide_cursor: true,
            pause_in_fullscreen: PauseIn::Off,
            play_mode: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Position {
    #[serde(alias = "center")]
    Centre,
    #[default]
    Cursor,
    Fixed,
}

/// Percent of the monitor.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FixedPosition {
    pub x: f32,
    pub y: f32,
}

/// What the middle of a menu's wheel shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MenuCentre {
    #[default]
    Empty,
    /// The music player.
    Music,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Menu {
    /// Hotkey as written, e.g. `Ctrl+Alt+Space`; parse with `Hotkey::from_str`.
    pub hotkey: Option<String>,
    pub position: Position,
    pub fixed: Option<FixedPosition>,
    pub scale: f32,
    pub start_angle: f32,
    /// Degrees covered by the slots, `(0, 360]`.
    pub sweep: f32,
    pub inner: Option<f32>,
    pub outer: Option<f32>,
    pub theme: ThemeConfig,
    #[serde(alias = "center")]
    pub centre: MenuCentre,
    pub slots: Vec<Slot>,
    /// Set by validation: the menu is shown dimmed with this reason and cannot be opened.
    #[serde(skip_deserializing)]
    pub disabled: Option<String>,
    /// Which menu of the config text it is, counted from 0; set by the parser.
    #[serde(skip)]
    pub place: Option<usize>,
}

impl Default for Menu {
    fn default() -> Self {
        Self {
            hotkey: None,
            position: Position::default(),
            fixed: None,
            scale: 1.0,
            start_angle: 0.0,
            sweep: 360.0,
            inner: None,
            outer: None,
            theme: ThemeConfig::default(),
            centre: MenuCentre::default(),
            slots: Vec::new(),
            disabled: None,
            place: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub quick_key: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    /// Angular weight, relative to the other slots.
    #[serde(default = "one")]
    pub weight: f32,
    /// Radial depth factor (visual only), `0.5..=1.2`.
    #[serde(default = "one")]
    pub height: f32,
    /// `None` only when the slot has no action for this OS (then it is also disabled).
    #[serde(default)]
    pub action: Option<ActionSpec>,
    /// Set by validation: dimmed with this reason, never hidden.
    #[serde(skip_deserializing)]
    pub disabled: Option<String>,
    /// Line of the slot in `config.toml`; set by the parser, `None` for built-in slots.
    #[serde(skip)]
    pub line: Option<u32>,
}

fn one() -> f32 {
    1.0
}

impl Slot {
    pub fn display_label(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExclusiveMode {
    Blind,
    Show,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointerMode {
    Cursor,
    Raw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TypingMode {
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookHotkeysMode {
    On,
    Off,
}

/// Whether haven goes on or pauses while a program is in front and full screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FullscreenMode {
    Work,
    Pause,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppRule {
    pub exclusive: Option<ExclusiveMode>,
    pub pointer: Option<PointerMode>,
    pub typing: Option<TypingMode>,
    pub hook_hotkeys: Option<HookHotkeysMode>,
    /// What haven does while this program is in front and full screen; `None` follows
    /// `tuning.pause_in_fullscreen`.
    pub fullscreen: Option<FullscreenMode>,
}

impl Config {
    /// The `[apps]` settings for the window in front. An entry names a program by its app id,
    /// the last part of it or its file name, in any case; where several have one, they go in
    /// that order and each fills what the ones before leave unset.
    pub fn app_rule(&self, front: &ForegroundInfo) -> Option<AppRule> {
        let id = front.app_id.as_deref().unwrap_or_default();
        [id, plain_name(id).unwrap_or_default(), &front.exe]
            .into_iter()
            .filter(|name| !name.is_empty())
            .filter_map(|name| self.apps.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)))
            .map(|(_, rule)| rule.clone())
            .reduce(|first, next| AppRule {
                exclusive: first.exclusive.or(next.exclusive),
                pointer: first.pointer.or(next.pointer),
                typing: first.typing.or(next.typing),
                hook_hotkeys: first.hook_hotkeys.or(next.hook_hotkeys),
                fullscreen: first.fullscreen.or(next.fullscreen),
            })
    }
}

/// The name people know a program by, out of an app id such as `md.obsidian.Obsidian`; `None`
/// where the id has no such form or its last part would fit any program.
pub fn plain_name(app_id: &str) -> Option<&str> {
    let (front, last) = app_id.rsplit_once('.')?;
    let general = ["desktop", "app", "client", "exe"]
        .iter()
        .any(|g| last.eq_ignore_ascii_case(g));
    (front.contains('.') && !last.is_empty() && !general).then_some(last)
}

/// Hotkey of the direct search (the field without the wheel). KDE has its own use for the Windows default.
pub const DEFAULT_DIRECT_HOTKEY: &str = if cfg!(target_os = "linux") {
    "Win+Shift+Space"
} else {
    "Win+`"
};
/// Id of the reserved menu that stands for the direct search in hotkey events.
pub const DIRECT_SEARCH_MENU: &str = "haven:search";
/// Rows the result list shows at once.
pub const DEFAULT_MAX_ROWS: u32 = 8;
/// Plugin id that sorts ahead of the launcher by default (calculator results).
pub const CALC_PLUGIN: &str = "calc";
/// The bundled plugin of the player in the centre of the wheel (`centre = "music"`).
pub const MUSIC_PLUGIN: &str = "music";
/// Plugin id that sorts first among launchable results by default.
pub const LAUNCHER_PLUGIN: &str = "launcher";

/// Where the field of the direct search opens on the pointer's monitor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DirectPosition {
    /// Centre of the top third.
    #[default]
    Top,
    /// Middle of the screen.
    #[serde(alias = "center")]
    Centre,
}

/// `[search]`: the field and its result list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchConfig {
    /// Order of the plugin groups in the result list (plugin ids). Plugins not listed follow
    /// in config order after the listed ones; `calc` and `launcher` lead unless listed.
    pub plugin_order: Vec<String>,
    /// Rows visible at once (the list scrolls).
    pub max_rows: u32,
    /// Hotkey that opens the field with no wheel; empty turns it off.
    pub direct_hotkey: String,
    /// Where the direct search field opens.
    pub direct_position: DirectPosition,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            plugin_order: Vec::new(),
            max_rows: DEFAULT_MAX_ROWS,
            direct_hotkey: DEFAULT_DIRECT_HOTKEY.to_owned(),
            direct_position: DirectPosition::Top,
        }
    }
}

/// `[plugins]`: the plugin directory plus one table per plugin id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginsConfig {
    pub dir: Option<String>,
    #[serde(flatten)]
    pub entries: BTreeMap<String, PluginEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginEntry {
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub keep_open_on_blur: Option<bool>,
    /// Values for the settings schema of the plugin manifest.
    #[serde(flatten)]
    pub settings: BTreeMap<String, Value>,
}

fn yes() -> bool {
    true
}

impl Default for PluginEntry {
    fn default() -> Self {
        Self {
            enabled: true,
            keep_open_on_blur: None,
            settings: BTreeMap::new(),
        }
    }
}

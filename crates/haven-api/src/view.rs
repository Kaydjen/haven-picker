//! What the renderer needs to draw one frame: built by the core, handed over as
//! `Effect::Present(View)`, read by the render thread. Animation is the renderer's job; the view
//! carries targets only.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::field::{FieldId, FieldView, PinnedView};
use crate::geom::{MonitorInfo, Point};
use crate::ids::{MenuId, RequestId, SlotId};
use crate::payload::ToastKind;
use crate::player::PlayerView;
use crate::theme::ThemeConfig;

/// Menu machine state as the renderer cares about it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    /// Nothing is shown (the renderer may sleep).
    #[default]
    Closed,
    Hold,
    Sticky,
    Search,
    /// A choice was made; the chosen slot flashes, then the overlay hides.
    Closing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DimKind {
    /// Disabled by validation or config (missing variant, bad action).
    Disabled,
    /// Plugin is starting or restarting.
    Pending,
    /// Plugin failed, is missing or disabled.
    Failed,
}

/// Why a slot is drawn dim. Dim slots are never hidden; `text` is the tooltip reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dim {
    pub kind: DimKind,
    pub text: String,
}

/// Angular span of a slot, degrees clockwise from up, `end > start`, may exceed 360.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AngleSpan {
    pub start: f32,
    pub end: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotView {
    pub id: SlotId,
    pub label: String,
    /// Icon key (file path, `builtin:<name>` or a plugin icon id); the renderer resolves it.
    pub icon: Option<String>,
    pub color: Option<String>,
    pub span: AngleSpan,
    /// Radial depth factor, visual only (`0.5..=1.2`).
    pub height: f32,
    pub dim: Option<Dim>,
    /// Selecting it opens a child wheel.
    pub has_children: bool,
}

/// The static part of one wheel: replaced only when config, theme or DPI changes. The renderer
/// caches its bitmaps by `(id, dpi, theme_rev, slot_rev)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MenuView {
    pub id: MenuId,
    pub theme_rev: u64,
    pub slot_rev: u64,
    /// Merged global and per-menu theme tokens; the renderer resolves defaults.
    pub theme: ThemeConfig,
    pub scale: f32,
    pub inner: Option<f32>,
    pub outer: Option<f32>,
    pub slots: Vec<SlotView>,
    /// Menu is dimmed as a whole (it cannot be opened).
    pub dim: Option<Dim>,
    /// The centre may show the music player: the window needs room for its plate.
    #[serde(default)]
    pub player: bool,
    /// A folder shown as a semicircle around the wheel behind it: no disc and no hub. Its
    /// radii are `inner` and `outer`.
    #[serde(default)]
    pub band: bool,
}

/// A parent wheel kept as a faded trail behind the active one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrailLevel {
    pub menu: Arc<MenuView>,
    pub centre: Point,
    /// Index of the slot that was opened.
    pub chosen: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchRow {
    /// The plugin's id of the item; with `plugin` it names a row across keystrokes.
    #[serde(default)]
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub plugin: String,
    pub icon: Option<String>,
    /// Draw the "new" mark on the row.
    #[serde(default)]
    pub new: bool,
    /// The plugin of this row crashed; the row stays but is dimmed.
    pub dim: bool,
    /// The second line is still on its way; `subtitle` is its fallback and is not drawn yet.
    #[serde(default)]
    pub loading: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchView {
    pub query: String,
    /// Scope chip (plugin keyword or name) before the query.
    pub scope: Option<String>,
    pub rows: Vec<SearchRow>,
    pub selected: Option<usize>,
    /// Index of the first row in the visible window (rows scroll, the list shows `max_rows`).
    #[serde(default)]
    pub first: usize,
    /// Rows the list shows at once.
    #[serde(default)]
    pub max_rows: usize,
    /// The list belongs to this pinned field (`None` = the menu field).
    #[serde(default)]
    pub pinned: Option<FieldId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToastView {
    pub kind: ToastKind,
    pub text: String,
    /// Identifies a closable message in `UiEvent`s (0 for a plain toast).
    #[serde(default)]
    pub id: u64,
    /// A message of the app drawn alone: it has a close cross, takes the mouse and says when the
    /// pointer is over it (`UiEvent::PanelHover`).
    #[serde(default)]
    pub closable: bool,
    /// The pointer is over a closable message (its timer is paused).
    #[serde(default)]
    pub hovered: bool,
}

impl ToastView {
    /// A plain toast: text on a pill, no mouse.
    pub fn plain(kind: ToastKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            id: 0,
            closable: false,
            hovered: false,
        }
    }
}

/// Id of the close cross of a card or message among the clickable areas of the panel.
pub const CLOSE_BUTTON: &str = "haven:close";
/// Id of the body of a closable message among the clickable areas of the panel. A panel with
/// this area times out by itself; one without it (a card) is also closed by a click elsewhere.
pub const OPEN_BUTTON: &str = "haven:open";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardButton {
    pub id: String,
    pub label: String,
}

/// Result card with up to three buttons (`host.card.show`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardView {
    pub card: RequestId,
    pub title: String,
    pub body: String,
    pub buttons: Vec<CardButton>,
}

/// The small, frequently replaced part: animation targets only.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DynView {
    pub mode: ViewMode,
    /// Monitor the wheel is on (for DPI and clamping).
    pub monitor: Option<MonitorInfo>,
    /// Centre of the active wheel.
    pub centre: Point,
    /// Parent wheels, outermost first.
    pub trail: Vec<TrailLevel>,
    /// Hot slot index in the active wheel.
    pub hot: Option<usize>,
    /// The slot flashing while `Closing`.
    pub flash: Option<usize>,
    /// How far the pointer went from the dead zone to the launch distance, `0..=1` (0 with no
    /// hot slot, 1 while a slot flashes). Drives the growing accent line of the hot slot.
    #[serde(default)]
    pub hot_progress: f32,
    /// The virtual pointer.
    pub dot: Point,
    pub search: Option<SearchView>,
    /// The menu field (text, caret, selection), when it is shown.
    #[serde(default)]
    pub field: Option<FieldView>,
    /// The wheel is drawn at full strength (false while the field has the keyboard, or when
    /// there is no wheel at all).
    #[serde(default)]
    pub wheel_visible: bool,
    /// Pinned fields (shown even when the menu is closed).
    #[serde(default)]
    pub pinned: Vec<PinnedView>,
    pub toast: Option<ToastView>,
    pub card: Option<CardView>,
    /// Where a message or card shown without a menu goes (centre of the panel, physical px in
    /// virtual-desktop coordinates); `None` = lower middle of `monitor`.
    #[serde(default)]
    pub anchor: Option<Point>,
    /// The music player in the centre of the wheel; `None` = the centre as usual.
    #[serde(default)]
    pub player: Option<PlayerView>,
}

/// One frame request. `menu` is the active wheel's static part (shared, cheap to clone).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub menu: Option<Arc<MenuView>>,
    pub dynamic: DynView,
}

impl View {
    /// The closed view: nothing to draw.
    pub fn closed() -> Self {
        Self {
            menu: None,
            dynamic: DynView::default(),
        }
    }
}

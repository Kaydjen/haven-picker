//! What the renderer needs to draw one frame: built by the core, handed over as
//! `Effect::Present(View)`, read by the render thread. Animation is the renderer's job; the view
//! carries targets only.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::geom::{MonitorInfo, Point};
use crate::ids::{MenuId, RequestId, SlotId};
use crate::payload::ToastKind;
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
    pub quick_key: Option<String>,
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
    pub title: String,
    pub subtitle: Option<String>,
    pub plugin: String,
    pub icon: Option<String>,
    /// The plugin of this row crashed; the row stays but is dimmed.
    pub dim: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchView {
    pub query: String,
    /// Scope chip (plugin keyword or name) before the query.
    pub scope: Option<String>,
    pub rows: Vec<SearchRow>,
    pub selected: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToastView {
    pub kind: ToastKind,
    pub text: String,
}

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
    /// The virtual pointer.
    pub dot: Point,
    pub search: Option<SearchView>,
    pub toast: Option<ToastView>,
    pub card: Option<CardView>,
    pub veil: bool,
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

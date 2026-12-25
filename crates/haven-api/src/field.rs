//! Text fields of the launcher: what the renderer shows, what is saved between runs and what the
//! platform is asked to do with the pinned windows.

use serde::{Deserialize, Serialize};

use crate::geom::Point;

/// Identifier of a pinned field (stable across runs while the field stays pinned).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FieldId(pub u64);

/// Text with caret and selection. Offsets are bytes on char boundaries; `anchor == caret` means
/// no selection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextView {
    pub text: String,
    pub caret: usize,
    pub anchor: usize,
}

/// Where the menu field is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldPlace {
    /// Over the wheel centre (the wheel is faded out).
    OverWheel,
    /// Below the wheel (the wheel is the active surface, the field holds saved text).
    BelowWheel,
    /// Centre of the top third of the pointer's monitor (direct search).
    TopThird,
    /// Middle of the pointer's monitor (direct search, `direct_position = "centre"`).
    Centre,
}

/// The menu field as drawn now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldView {
    pub text: TextView,
    /// The field has the keyboard (field phase); false = shown, wheel has the focus.
    pub active: bool,
    #[serde(default)]
    pub blurred: bool,
    pub place: FieldPlace,
    /// The pin button is offered.
    pub can_pin: bool,
}

/// A pinned field as drawn now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinnedView {
    pub id: FieldId,
    pub text: TextView,
    pub pos: Point,
    pub focused: bool,
}

/// One pinned field as saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinnedField {
    pub id: FieldId,
    pub text: String,
    /// Top-left corner, physical pixels in virtual-desktop coordinates.
    pub pos: Point,
    /// Name of the monitor the field was on (empty when unknown).
    #[serde(default)]
    pub monitor: String,
}

/// Everything about fields that survives a restart. History is not saved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FieldsSnapshot {
    pub menu_text: String,
    pub pinned: Vec<PinnedField>,
    pub next_id: u64,
}

/// What the platform does with the windows of pinned fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PinnedCmd {
    /// Create the window (not focused until `Focus`).
    Create {
        id: FieldId,
        pos: Point,
        monitor: String,
    },
    /// Move it (new position after the monitors changed).
    Move {
        id: FieldId,
        pos: Point,
    },
    Destroy {
        id: FieldId,
    },
    /// Give this window the keyboard.
    Focus {
        id: FieldId,
    },
    /// Give the keyboard back to the window that had it before (after a pinned window took it).
    ReturnFocus,
}

/// Show or hide the real cursor while the menu is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CursorCmd {
    Show,
    Hide,
}

/// Arm or disarm the low-level mouse hook (used for clicks while the menu is open).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseHookCmd {
    /// `side`: the back and forward buttons are caught too, as `PlatformEvent::SideButton`.
    Arm { side: bool },
    ObserveOutside,
    /// A player is shown and takes the mouse: report the left button down and up, the right and
    /// middle buttons down and the wheel notches as `PlatformEvent::HubMouse`, and swallow them.
    /// `armed`: what `Arm` would have been without the player (see `MouseHook::arm_hub`).
    /// A backend swallows the release of a button whose press it swallowed, whatever the
    /// command is by then.
    Hub { armed: bool, side: bool },
    Disarm,
}

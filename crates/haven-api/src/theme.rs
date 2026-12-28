//! Theme tokens as written in `[theme]` and `[menus.<id>.theme]`. Values stay dynamic here; the
//! renderer resolves them against its defaults.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::value::Value;

/// Known sections and tokens. Anything else in a theme table is reported as an unknown key.
pub const THEME_SECTIONS: &[(&str, &[&str])] = &[
    (
        "color",
        &[
            "bg",
            "bg_hover",
            "bg_active",
            "hub",
            "dead",
            "fg",
            "fg_dim",
            "accent",
            "border",
            "shadow",
            "danger",
        ],
    ),
    (
        "ring",
        &[
            "inner_radius",
            "outer_radius",
            "gap",
            "border_width",
            "corner_radius",
            "submenu_scale",
        ],
    ),
    (
        "item",
        &[
            "icon_size",
            "icon_style",
            "label_mode",
            "label_font_size",
            "show_quick_key",
        ],
    ),
    ("center", &["radius", "show_title"]),
    (
        "search",
        &[
            "width",
            "height",
            "radius",
            "padding",
            "font_size",
            "bg",
            "fg",
            "placeholder",
            "caret",
            "row_height",
            "row_selected_bg",
            "highlight",
            "max_rows",
            "placeholder_text",
        ],
    ),
    (
        "pinned",
        &[
            "outline_color",
            "outline_color_unfocused",
            "outline_width",
            "outline_opacity",
            "corner_radius",
            "icon_color",
            "icon_opacity",
        ],
    ),
    ("font", &["family", "size", "weight"]),
    (
        "effect",
        &[
            "shadow_radius",
            "shadow_alpha",
            "fill_alpha",
        ],
    ),
    (
        "motion",
        &[
            "open_ms",
            "close_ms",
            "hover_ms",
            "fade_ms",
            "lift_ms",
            "lift_px",
            "open_scale",
            "field_in_ms",
            "list_in_ms",
            "easing",
            "reduce_motion_scale",
        ],
    ),
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    /// Folder name under `themes/`. Only meaningful in the global `[theme]` table.
    pub name: Option<String>,
    pub color: BTreeMap<String, Value>,
    pub ring: BTreeMap<String, Value>,
    pub item: BTreeMap<String, Value>,
    pub center: BTreeMap<String, Value>,
    pub search: BTreeMap<String, Value>,
    pub pinned: BTreeMap<String, Value>,
    pub font: BTreeMap<String, Value>,
    pub effect: BTreeMap<String, Value>,
    pub motion: BTreeMap<String, Value>,
}

/// Default inner radius of the ring in logical pixels (token `ring.inner_radius`).
pub const DEFAULT_INNER_RADIUS: f32 = 54.0;
/// Default outer radius of the ring in logical pixels (token `ring.outer_radius`).
pub const DEFAULT_RING_RADIUS: f32 = 150.0;
/// Dark line between a semicircle of a folder and the longest cell inside it, logical pixels.
pub const BAND_APART: f32 = 6.0;

impl ThemeConfig {
    /// Inner and outer radius of the ring in logical pixels at wheel scale 1: the menu's own
    /// values win over the `ring` tokens, which win over the defaults. The renderer's theme
    /// resolves the same numbers (a test keeps the two equal).
    pub fn ring_radii(&self, inner: Option<f32>, outer: Option<f32>) -> (f32, f32) {
        let token = |key: &str, lo: f64, hi: f64, default: f32| {
            self.ring
                .get(key)
                .and_then(Value::as_f64)
                .map_or(default, |v| v.clamp(lo, hi) as f32)
        };
        let i = inner
            .unwrap_or_else(|| token("inner_radius", 8.0, 2000.0, DEFAULT_INNER_RADIUS))
            .max(8.0);
        let o = outer
            .unwrap_or_else(|| token("outer_radius", 16.0, 4000.0, DEFAULT_RING_RADIUS))
            .max(i + 8.0);
        (i, o)
    }

    /// Mutable access to a section by name.
    pub fn section_mut(&mut self, name: &str) -> Option<&mut BTreeMap<String, Value>> {
        Some(match name {
            "color" => &mut self.color,
            "ring" => &mut self.ring,
            "item" => &mut self.item,
            "center" => &mut self.center,
            "search" => &mut self.search,
            "pinned" => &mut self.pinned,
            "font" => &mut self.font,
            "effect" => &mut self.effect,
            "motion" => &mut self.motion,
            _ => return None,
        })
    }
}

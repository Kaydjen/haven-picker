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
        ],
    ),
    ("font", &["family", "size", "weight"]),
    (
        "effect",
        &[
            "shadow_radius",
            "shadow_alpha",
            "fill_alpha",
            "veil_opacity",
        ],
    ),
    (
        "motion",
        &[
            "open_ms",
            "close_ms",
            "hover_ms",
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
    pub font: BTreeMap<String, Value>,
    pub effect: BTreeMap<String, Value>,
    pub motion: BTreeMap<String, Value>,
}

impl ThemeConfig {
    /// Mutable access to a section by name.
    pub fn section_mut(&mut self, name: &str) -> Option<&mut BTreeMap<String, Value>> {
        Some(match name {
            "color" => &mut self.color,
            "ring" => &mut self.ring,
            "item" => &mut self.item,
            "center" => &mut self.center,
            "search" => &mut self.search,
            "font" => &mut self.font,
            "effect" => &mut self.effect,
            "motion" => &mut self.motion,
            _ => return None,
        })
    }
}

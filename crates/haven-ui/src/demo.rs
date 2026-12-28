//! Sample menus and views for the shots example, the benchmarks and the tests.

use std::path::PathBuf;
use std::sync::Arc;

use haven_api::{
    AngleSpan, Dim, DimKind, DynView, MenuId, MenuView, Point, SlotId, SlotView, ThemeConfig, View,
    ViewMode,
};

use crate::fonts::{Fonts, system_fonts_dir};

const LABELS: [&str; 12] = [
    "Terminal",
    "Files",
    "Browser",
    "Notes",
    "Search",
    "Media",
    "Mail",
    "Settings",
    "Code",
    "Chat",
    "Clipboard",
    "Tools",
];
const ICONS: [&str; 12] = [
    "terminal",
    "folder",
    "globe",
    "star",
    "search",
    "plus",
    "clipboard",
    "settings",
    "keyboard",
    "reload",
    "clipboard",
    "quit",
];

/// Fonts from `HAVEN_FONT_DIR` or the system fonts directory; `None` when it has none of the
/// families haven draws with.
pub fn load_fonts() -> Option<Fonts> {
    let dir = std::env::var_os("HAVEN_FONT_DIR").map_or_else(system_fonts_dir, PathBuf::from);
    Fonts::load_system(&dir).ok()
}

/// `n` slots with the given angular weights and heights (missing entries are 1.0); slot 0 is
/// centred on "up". Every third slot shows a label only, every fifth an icon only.
pub fn slots(n: usize, weights: &[f32], heights: &[f32]) -> Vec<SlotView> {
    let w: Vec<f32> = (0..n)
        .map(|i| weights.get(i).copied().unwrap_or(1.0))
        .collect();
    let total: f32 = w.iter().sum();
    let mut a = -(360.0 * w[0] / total) / 2.0;
    (0..n)
        .map(|i| {
            let span = 360.0 * w[i] / total;
            let s = SlotView {
                id: SlotId::new(format!("s{i}")),
                label: if i % 5 == 4 && i > 0 {
                    String::new()
                } else {
                    LABELS[i % 12].to_owned()
                },
                icon: (i % 3 != 2).then(|| format!("builtin:{}", ICONS[i % 12])),
                color: None,
                span: AngleSpan {
                    start: a,
                    end: a + span,
                },
                height: heights.get(i).copied().unwrap_or(1.0),
                dim: None,
                has_children: i % 4 == 1,
            };
            a += span;
            s
        })
        .collect()
}

pub fn menu(id: &str, slots: Vec<SlotView>, scale: f32) -> MenuView {
    MenuView {
        band: false,
        id: MenuId::new(id),
        theme_rev: 1,
        slot_rev: 1,
        theme: ThemeConfig::default(),
        scale,
        inner: None,
        outer: None,
        slots,
        dim: None,
        player: false,
    }
}

pub fn dim(kind: DimKind) -> Option<Dim> {
    Some(Dim {
        kind,
        text: String::new(),
    })
}

/// An open wheel at the origin with `hot` lit and the pointer dot at `dot`.
pub fn open_view(menu: &Arc<MenuView>, hot: Option<usize>, dot: Point) -> View {
    View {
        menu: Some(menu.clone()),
        dynamic: DynView {
            mode: ViewMode::Hold,
            wheel_visible: true,
            hot,
            dot,
            ..DynView::default()
        },
    }
}

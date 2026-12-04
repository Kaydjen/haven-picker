//! Sample menus and views for the shots example, the benchmarks and the tests.

use std::sync::Arc;

use haven_api::{
    AngleSpan, Dim, DimKind, DynView, MenuId, MenuView, Point, SlotId, SlotView, ThemeConfig, View,
    ViewMode,
};

use crate::fonts::{DirFontSource, Fonts};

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

/// Fonts from `HAVEN_FONT_DIR` or the Windows fonts directory; `None` when Segoe UI is absent.
pub fn load_fonts() -> Option<Fonts> {
    let dir = std::env::var("HAVEN_FONT_DIR").unwrap_or_else(|_| "C:/Windows/Fonts".to_owned());
    Fonts::load(&DirFontSource::new(dir), "Segoe UI", &["Segoe UI Symbol"]).ok()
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
                quick_key: (i < 9).then(|| (i + 1).to_string()),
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
        id: MenuId::new(id),
        theme_rev: 1,
        slot_rev: 1,
        theme: ThemeConfig::default(),
        scale,
        inner: None,
        outer: None,
        slots,
        dim: None,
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
            hot,
            dot,
            ..DynView::default()
        },
    }
}

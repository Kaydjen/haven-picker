//! Wheel renderer and panels; draws into a buffer and knows no OS.
//!
//! * [`wheel`]: geometry, cached layers (tiny-skia, fontdue, resvg) and the dirty-rect compositor.
//! * [`anim`]: time-based animation, a pure function of the clock value the caller passes in.
//! * [`panel`]: search field, result rows, toast and card through Slint's software renderer.
//! * [`theme`], [`fonts`], [`icons`], [`cache`]: resolved tokens, font sources, icon
//!   rasterising and the LRU layer cache.

// Geometry and pixel code uses short names (x/y/w/h, a0/a1, r) on purpose and converts between
// pixel and index types where the ranges are bounded by buffer sizes.
#![allow(
    clippy::many_single_char_names,
    clippy::too_many_arguments,
    clippy::cast_possible_wrap
)]

pub mod anim;
pub mod cache;
pub mod cover;
pub mod demo;
pub mod fonts;
pub mod icons;
mod loading;
pub mod panel;
pub mod pin;
pub mod placement;
pub mod player;
pub mod rows;
pub mod theme;
pub mod wheel;

pub use fonts::{DirFontSource, FontSource, Fonts, MemFontSource, system_fonts_dir};
pub use icons::{FsIcons, IconSource, NoIcons};
pub use panel::{PanelFrame, PanelRenderer};
pub use theme::Theme;
pub use wheel::{FrameOutput, WheelRenderer};

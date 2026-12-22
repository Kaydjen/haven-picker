//! Shared helpers of the `shots` and `bench` examples.
#![allow(dead_code)]

use std::sync::Arc;

use haven_api::{PixelBuffer, Rect, View};
use haven_ui::demo;
use haven_ui::panel::PanelRenderer;
use haven_ui::{FsIcons, Theme, WheelRenderer};

pub struct Buf {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

impl Buf {
    pub fn new(w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            data: vec![0; (w * h * 4) as usize],
        }
    }

    pub fn pixel_buffer(&mut self) -> PixelBuffer<'_> {
        PixelBuffer {
            width: self.w,
            height: self.h,
            stride: self.w as usize * 4,
            data: &mut self.data,
        }
    }
}

pub fn renderers() -> (WheelRenderer, PanelRenderer) {
    let fonts = Arc::new(demo::load_fonts().expect("no usable font found (set HAVEN_FONT_DIR)"));
    let wheel = WheelRenderer::new(fonts.clone(), Box::new(FsIcons::default()));
    let panel = PanelRenderer::new(fonts, Box::new(FsIcons::default())).expect("panel");
    (wheel, panel)
}

/// Side of the square buffer for a menu.
pub fn wheel_side(view: &View) -> u32 {
    let m = view.menu.as_ref().expect("menu");
    WheelRenderer::extent(m) as u32 * 2
}

pub fn theme_of(view: &View) -> Theme {
    view.menu
        .as_ref()
        .map_or_else(Theme::default, |m| Theme::resolve(&m.theme))
}

pub fn area(r: Option<Rect>) -> f32 {
    r.map_or(0.0, |r| r.w * r.h)
}

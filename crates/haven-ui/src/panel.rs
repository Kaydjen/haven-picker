//! The text panel: search field with result rows, toast and result card, drawn by Slint's
//! software renderer (no Slint event loop, no window system) into the buffer of `Surface::Panel`.
//! Geometry is computed here in logical pixels and handed to the Slint component, so the card
//! button rectangles for hit testing are known without asking Slint.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use haven_api::{CardView, DynView, PixelBuffer, Rect, SearchView, ToastKind, ToastView};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, Image, ModelRc, PhysicalSize, Rgba8Pixel, SharedPixelBuffer, SharedString,
    VecModel,
};

use crate::fonts::Fonts;
use crate::icons::{self, IconSource};
use crate::theme::{Rgba, Theme};

#[allow(clippy::all, clippy::pedantic, clippy::nursery, clippy::unwrap_used)]
mod ui {
    slint::include_modules!();
}
use ui::{BtnData, Panel, RowData};

const GAP: f32 = 8.0;
const TOAST_H: f32 = 36.0;
const CARD_PAD: f32 = 16.0;
const BTN_H: f32 = 36.0;
const MAX_BUTTONS: usize = 3;
/// Side of the close cross of a card or message.
const CLOSE: f32 = 28.0;
/// The longest body of a card, in lines; the rest is cut (the log has it all).
const MAX_BODY_LINES: usize = 8;

thread_local! {
    static NEXT_WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
}

struct Backend {
    start: Instant,
}

impl Platform for Backend {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        NEXT_WINDOW
            .with(|n| n.borrow_mut().take())
            .map(|w| w as Rc<dyn WindowAdapter>)
            .ok_or_else(|| slint::PlatformError::Other("no panel window prepared".into()))
    }

    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

/// Where each block of the panel sits, logical pixels.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PanelLayout {
    pub width: f32,
    pub height: f32,
    pub search: Option<(f32, f32)>,
    pub toast_y: Option<f32>,
    /// Hit areas of a closable message, logical pixels: the whole message and its cross.
    pub toast_hits: Option<(Rect, Rect)>,
    pub card: Option<CardLayout>,
    /// Rows shown (a window of the result list around the selected row).
    pub rows_shown: std::ops::Range<usize>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CardLayout {
    pub y: f32,
    pub h: f32,
    pub body_h: f32,
    /// `(button id, rect)` in panel logical pixels.
    pub buttons: Vec<(String, Rect)>,
    /// The close cross, panel logical pixels.
    pub close: Rect,
}

use haven_api::{CLOSE_BUTTON as CLOSE_ID, OPEN_BUTTON as OPEN_ID};

impl PanelLayout {
    pub fn is_empty(&self) -> bool {
        self.search.is_none() && self.toast_y.is_none() && self.card.is_none()
    }

    /// Buffer size the platform should give the panel, physical pixels.
    pub fn size_px(&self, scale: f32) -> (u32, u32) {
        (
            (self.width * scale).ceil() as u32,
            (self.height * scale).ceil() as u32,
        )
    }
}

/// Result of one panel render.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PanelFrame {
    /// Whole buffer when something was drawn or cleared, `None` when nothing changed.
    pub dirty: Option<Rect>,
    /// Hit rectangles of the card buttons in buffer pixels (empty without a card).
    pub buttons: Vec<(String, Rect)>,
}

/// Number of rows of `search` that fit: the window around the selected row.
fn rows_window(search: &SearchView, max: usize) -> std::ops::Range<usize> {
    let n = search.rows.len();
    if n <= max {
        return 0..n;
    }
    let sel = search.selected.unwrap_or(0).min(n - 1);
    let start = (sel + 1).saturating_sub(max);
    start..start + max
}

fn wrap_lines(fonts: &Fonts, text: &str, px: f32, max_w: f32) -> usize {
    let mut lines = 0;
    for para in text.split('\n') {
        let mut w = 0.0;
        let mut any = false;
        lines += 1;
        for word in para.split_whitespace() {
            let ww = fonts.measure(word, px, false);
            let sp = fonts.advance(' ', px, false);
            if any && w + sp + ww > max_w {
                lines += 1;
                w = ww;
            } else {
                w += if any { sp + ww } else { ww };
            }
            any = true;
        }
    }
    lines
}

/// Pure layout of the panel for a view (needs only font metrics).
pub fn layout(fonts: &Fonts, dynv: &DynView, theme: &Theme) -> PanelLayout {
    let w = theme.search_width;
    let mut y = 0.0;
    let mut out = PanelLayout {
        width: w,
        ..PanelLayout::default()
    };
    if let Some(s) = &dynv.search {
        let win = rows_window(s, theme.max_rows);
        let n = win.len();
        let h = if n == 0 {
            theme.search_height + 2.0 * theme.search_padding
        } else {
            theme.search_padding + theme.search_height + 6.0 + n as f32 * theme.row_height + 6.0
        };
        out.search = Some((y, h));
        out.rows_shown = win;
        y += h + GAP;
    }
    if dynv.toast.is_some() {
        out.toast_y = Some(y);
        if dynv.toast.as_ref().is_some_and(|t| t.closable) {
            out.toast_hits = Some((
                Rect::new(0.0, y, w, TOAST_H),
                Rect::new(w - CLOSE - 8.0, y, CLOSE + 8.0, TOAST_H),
            ));
        }
        y += TOAST_H + GAP;
    }
    if let Some(c) = &dynv.card {
        let body_px = theme.search_font_size * 0.9;
        let lines = if c.body.is_empty() {
            0
        } else {
            wrap_lines(fonts, &c.body, body_px, w - 2.0 * CARD_PAD)
        };
        let body_h = lines.min(MAX_BODY_LINES) as f32 * body_px * 1.4;
        let btn_y = y + 44.0 + body_h + 14.0;
        let n = c.buttons.len().min(MAX_BUTTONS);
        let mut buttons = Vec::with_capacity(n);
        if n > 0 {
            let bw = (w - 2.0 * CARD_PAD - (n - 1) as f32 * GAP) / n as f32;
            for (i, b) in c.buttons.iter().take(n).enumerate() {
                buttons.push((
                    b.id.clone(),
                    Rect::new(CARD_PAD + i as f32 * (bw + GAP), btn_y, bw, BTN_H),
                ));
            }
        }
        let h = 44.0 + body_h + 14.0 + if n > 0 { BTN_H + CARD_PAD } else { 0.0 };
        out.card = Some(CardLayout {
            y,
            h,
            body_h,
            buttons,
            close: Rect::new(w - CARD_PAD - CLOSE + 8.0, y + 8.0, CLOSE, CLOSE),
        });
        y += h + GAP;
    }
    out.height = (y - GAP).max(0.0);
    out
}

fn colour(c: Rgba) -> slint::Color {
    slint::Color::from_argb_u8(c.a, c.r, c.g, c.b)
}

pub struct PanelRenderer {
    fonts: Arc<Fonts>,
    icons: Box<dyn IconSource>,
    ui: Panel,
    win: Rc<MinimalSoftwareWindow>,
    rows: Rc<VecModel<RowData>>,
    buttons: Rc<VecModel<BtnData>>,
    scratch: Vec<PremultipliedRgbaColor>,
    icon_cache: HashMap<(String, u32), Option<Image>>,
    scale: f32,
    size: (u32, u32),
    shown: bool,
}

impl PanelRenderer {
    pub fn new(
        fonts: Arc<Fonts>,
        icons: Box<dyn IconSource>,
    ) -> Result<Self, slint::PlatformError> {
        // One platform per thread; a second renderer on the same thread reuses it.
        let _ = slint::platform::set_platform(Box::new(Backend {
            start: Instant::now(),
        }));
        let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        NEXT_WINDOW.with(|n| *n.borrow_mut() = Some(win.clone()));
        let ui = Panel::new()?;
        ui.set_font(SharedString::from(fonts.family()));
        let rows = Rc::new(VecModel::default());
        let buttons = Rc::new(VecModel::default());
        ui.set_rows(ModelRc::from(rows.clone()));
        ui.set_buttons(ModelRc::from(buttons.clone()));
        ui.show()?;
        Ok(Self {
            fonts,
            icons,
            ui,
            win,
            rows,
            buttons,
            scratch: Vec::new(),
            icon_cache: HashMap::new(),
            scale: 0.0,
            size: (0, 0),
            shown: false,
        })
    }

    pub fn layout(&self, dynv: &DynView, theme: &Theme) -> PanelLayout {
        layout(&self.fonts, dynv, theme)
    }

    fn row_icon(&mut self, key: &str, px: u32) -> Option<Image> {
        if self.icon_cache.len() > 128 {
            self.icon_cache.clear();
        }
        let icons = &*self.icons;
        self.icon_cache
            .entry((key.to_owned(), px))
            .or_insert_with(|| {
                let pm = icons::rasterize(&icons.load(key)?, px)?;
                let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(pm.width(), pm.height());
                buf.make_mut_bytes().copy_from_slice(pm.data());
                Some(Image::from_rgba8_premultiplied(buf))
            })
            .clone()
    }

    fn set_search(&mut self, s: &SearchView, theme: &Theme, lay: &PanelLayout, scale: f32) {
        self.ui.set_query(SharedString::from(s.query.as_str()));
        let scope = s.scope.clone().unwrap_or_default();
        let scope_px = self
            .fonts
            .measure(&scope, theme.search_font_size * 0.85, false);
        self.ui.set_scope(SharedString::from(scope.as_str()));
        self.ui.set_scope_w(scope_px);
        let icon_px = (20.0 * scale).round() as u32;
        let mut data = Vec::new();
        for i in lay.rows_shown.clone() {
            let r = &s.rows[i];
            let icon = r.icon.as_deref().and_then(|k| self.row_icon(k, icon_px));
            data.push(RowData {
                title: SharedString::from(r.title.as_str()),
                sub: SharedString::from(r.subtitle.as_deref().unwrap_or("")),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                selected: s.selected == Some(i),
                dim: r.dim,
            });
        }
        self.rows.set_vec(data);
    }

    fn set_card(&mut self, c: &CardView, cl: &CardLayout) {
        self.ui.set_card_title(SharedString::from(c.title.as_str()));
        self.ui.set_card_body(SharedString::from(c.body.as_str()));
        self.ui.set_card_y(cl.y);
        self.ui.set_card_h(cl.h);
        self.ui.set_card_body_h(cl.body_h);
        self.ui.set_card_close_x(cl.close.x);
        self.ui.set_card_close_y(cl.close.y);
        self.ui.set_card_close_size(cl.close.w);
        let data: Vec<BtnData> = c
            .buttons
            .iter()
            .zip(&cl.buttons)
            .enumerate()
            .map(|(i, (b, (_, r)))| BtnData {
                label: SharedString::from(b.label.as_str()),
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
                primary: i == 0,
            })
            .collect();
        self.buttons.set_vec(data);
    }

    fn set_toast(&self, t: &ToastView, theme: &Theme, y: f32) {
        self.ui.set_toast_text(SharedString::from(t.text.as_str()));
        self.ui.set_toast_y(y);
        self.ui.set_toast_h(TOAST_H);
        self.ui.set_toast_closable(t.closable);
        self.ui.set_toast_hovered(t.hovered);
        self.ui.set_toast_marker(colour(match t.kind {
            ToastKind::Info => theme.fg_dim,
            ToastKind::Warning => theme.danger,
            ToastKind::Error => theme.accent,
        }));
    }

    fn set_theme(&self, theme: &Theme) {
        let ui = &self.ui;
        ui.set_c_raised(colour(theme.bg));
        ui.set_c_border(colour(theme.border));
        ui.set_c_field(colour(theme.search_bg));
        ui.set_c_fg(colour(theme.search_fg));
        ui.set_c_dim(colour(theme.fg_dim));
        ui.set_c_accent(colour(theme.accent));
        ui.set_c_sel(colour(theme.row_selected_bg));
        ui.set_c_button(colour(theme.bg_active));
        ui.set_c_caret(colour(theme.caret));
        ui.set_radius(theme.search_radius);
        ui.set_pad(theme.search_padding);
        ui.set_font_px(theme.search_font_size);
        ui.set_field_h(theme.search_height);
        ui.set_row_h(theme.row_height);
    }

    /// Draws the panel for `dynv` into `buf` (premultiplied BGRA, sized from [`layout`]).
    pub fn render(
        &mut self,
        dynv: &DynView,
        theme: &Theme,
        scale: f32,
        buf: &mut PixelBuffer<'_>,
    ) -> PanelFrame {
        let lay = layout(&self.fonts, dynv, theme);
        if lay.is_empty() {
            let dirty = self.shown.then(|| {
                for y in 0..buf.height as usize {
                    buf.data[y * buf.stride..][..buf.width as usize * 4].fill(0);
                }
                Rect::new(0.0, 0.0, buf.width as f32, buf.height as f32)
            });
            self.shown = false;
            return PanelFrame {
                dirty,
                buttons: Vec::new(),
            };
        }
        if (self.scale - scale).abs() > f32::EPSILON {
            self.ui
                .window()
                .dispatch_event(WindowEvent::ScaleFactorChanged {
                    scale_factor: scale,
                });
            self.scale = scale;
        }
        if self.size != (buf.width, buf.height) {
            self.win.set_size(PhysicalSize::new(buf.width, buf.height));
            self.size = (buf.width, buf.height);
        }
        self.set_theme(theme);
        self.ui.set_show_search(lay.search.is_some());
        if let (Some((y, h)), Some(s)) = (lay.search, &dynv.search) {
            self.ui.set_search_y(y);
            self.ui.set_search_h(h);
            self.set_search(s, theme, &lay, scale);
        }
        self.ui.set_show_toast(lay.toast_y.is_some());
        if let (Some(y), Some(t)) = (lay.toast_y, &dynv.toast) {
            self.set_toast(t, theme, y);
        }
        self.ui.set_show_card(lay.card.is_some());
        if let (Some(cl), Some(c)) = (&lay.card, &dynv.card) {
            self.set_card(c, cl);
        }

        let (w, h) = (buf.width as usize, buf.height as usize);
        self.scratch.clear();
        self.scratch
            .resize(w * h, PremultipliedRgbaColor::default());
        self.win.request_redraw();
        slint::platform::update_timers_and_animations();
        let scratch = &mut self.scratch;
        self.win.draw_if_needed(|r| {
            r.render(scratch, w);
        });
        for (y, row) in self.scratch.chunks_exact(w).enumerate() {
            let dst = &mut buf.data[y * buf.stride..][..w * 4];
            for (d, s) in dst.chunks_exact_mut(4).zip(row) {
                d[0] = s.blue;
                d[1] = s.green;
                d[2] = s.red;
                d[3] = s.alpha;
            }
        }
        self.shown = true;
        let px = |r: &Rect| Rect::new(r.x * scale, r.y * scale, r.w * scale, r.h * scale);
        let mut buttons: Vec<(String, Rect)> = Vec::new();
        if let Some((all, cross)) = &lay.toast_hits {
            // later entries win: the cross is on top of the message
            buttons.push((OPEN_ID.to_owned(), px(all)));
            buttons.push((CLOSE_ID.to_owned(), px(cross)));
        }
        if let Some(c) = &lay.card {
            buttons.extend(c.buttons.iter().map(|(id, r)| (id.clone(), px(r))));
            buttons.push((CLOSE_ID.to_owned(), px(&c.close)));
        }
        PanelFrame {
            dirty: Some(Rect::new(0.0, 0.0, buf.width as f32, buf.height as f32)),
            buttons,
        }
    }
}

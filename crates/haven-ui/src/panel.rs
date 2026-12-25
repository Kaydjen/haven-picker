//! The text panel: search field with result rows, toast and result card, drawn by Slint's
//! software renderer (no Slint event loop, no window system) into the buffer of `Surface::Panel`.
//! Geometry is computed here in logical pixels and handed to the Slint component, so the hit
//! rectangles (card buttons, pin button, rows) are known without asking Slint.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use haven_api::{
    CardView, DynView, FieldPlace, FieldView, PixelBuffer, Rect, SearchView, TextView, ToastKind,
    ToastView,
};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, Image, ModelRc, PhysicalSize, Rgba8Pixel, SharedPixelBuffer, SharedString,
    VecModel,
};

use crate::fonts::{DEFAULT_FAMILY, Fonts};
use crate::icons::{self, IconSource};
use crate::loading::Loading;
use crate::pin::{self, PinColours, PinState};
use crate::rows::{self, Lru};
use crate::theme::{Rgba, Theme};

#[allow(clippy::all, clippy::pedantic, clippy::nursery, clippy::unwrap_used)]
mod ui {
    slint::include_modules!();
}
use ui::{BtnData, Panel, RowData, SegData};

const GAP: f32 = 8.0;
const TOAST_H: f32 = 36.0;
/// Room left of a message's text (the dot is in it), and its font against the field's.
const TOAST_LEFT: f32 = 32.0;
const TOAST_FONT: f32 = 0.93;
const CARD_PAD: f32 = 16.0;
const BTN_H: f32 = 36.0;
const MAX_BUTTONS: usize = 3;
/// Side of the close cross of a card or message.
const CLOSE: f32 = 28.0;
/// The longest body of a card, in lines; the rest is cut (the log has it all).
const MAX_BODY_LINES: usize = 8;
/// Space between the field and a list below it / above it.
pub const LIST_GAP_BELOW: f32 = 1.0;
pub const LIST_GAP_ABOVE: f32 = 8.0;
/// Padding inside the list, top and bottom each.
pub const LIST_PAD: f32 = 6.0;
/// Pin button: the clickable square and the icon in it.
const PIN_BTN: f32 = 36.0;
const PIN_ICON: f32 = 20.0;
const PIN_RIGHT: f32 = 8.0;
/// Icon tile of a result row.
const ICON_TILE: f32 = 28.0;
/// Caret blink: on for this long, then off for the same.
const BLINK: Duration = Duration::from_millis(530);
/// Icons kept decoded (visible rows only are decoded, the rest is evicted by use).
pub const ICON_CACHE: usize = 64;

pub const PIN_ID: &str = "haven:pin";
pub const FIELD_ID: &str = "haven:field";
pub const FIELD_CLOSE_ID: &str = "haven:field_close";
const FIELD_CLOSE_BTN: f32 = 24.0;
const FIELD_CLOSE_GAP: f32 = 4.0;
/// Prefix of a result row region; the rest is the row index in the whole result list.
pub const ROW_PREFIX: &str = "haven:row:";

const TIP_PIN: &str = "Pin on top (Ctrl+P)";
const TIP_UNPIN: &str = "Unpin";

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

/// Side of the list and rows that fit, as decided by the placement (physical screen maths).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListSlot {
    pub above: bool,
    /// Rows that fit; the list shows at most this many.
    pub rows: usize,
}

/// Text sizes of the field and the rows, logical pixels (the theme's font size is a factor on
/// the default 13).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextSizes {
    pub field: f32,
    pub row: f32,
    pub sub: f32,
}

pub fn text_sizes(theme: &Theme) -> TextSizes {
    let k = (theme.font_size / 13.0).clamp(0.4, 4.0);
    TextSizes {
        field: theme.search_font_size * k,
        row: 14.0 * k,
        sub: 11.0 * k,
    }
}

/// Where each block of the panel sits, logical pixels.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PanelLayout {
    pub width: f32,
    pub height: f32,
    /// Top of the field.
    pub field_y: Option<f32>,
    /// Top and height of the list.
    pub list: Option<(f32, f32)>,
    /// The list is above the field.
    pub above: bool,
    pub toast_y: Option<f32>,
    /// Hit areas of a closable message, logical pixels: the whole message and its cross.
    pub toast_hits: Option<(Rect, Rect)>,
    pub card: Option<CardLayout>,
    /// Rows shown: a window of the result list (indices into `SearchView::rows`).
    pub rows_shown: std::ops::Range<usize>,
    /// Top of the tooltip over the pin button.
    pub tip_y: Option<f32>,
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
        self.field_y.is_none() && self.toast_y.is_none() && self.card.is_none()
    }

    /// Buffer size the platform should give the panel, physical pixels.
    pub fn size_px(&self, scale: f32) -> (u32, u32) {
        (
            (self.width * scale).ceil() as u32,
            (self.height * scale).ceil() as u32,
        )
    }
}

/// Dynamic state of the field that is not in the view: pin hover and the way it is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FieldLook {
    /// Pointer is over the pin button.
    pub pin_hover: bool,
    /// Drawn as a pinned field: the focus (outline colour); the pin is filled.
    pub pinned: Option<bool>,
    /// Only the result list is drawn: its field is a pinned window of its own, the field's
    /// place stays empty and clickable areas of the field are not offered.
    pub list_only: bool,
}

/// Where the text of the field is, for turning a mouse position into a caret offset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldGeom {
    /// Visible text area, buffer pixels.
    pub view: Rect,
    /// How far the text is scrolled left, buffer pixels.
    pub scroll: f32,
}

/// Result of one panel render.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PanelFrame {
    /// Whole buffer when something was drawn or cleared, `None` when nothing changed.
    pub dirty: Option<Rect>,
    /// Hit rectangles in buffer pixels: card buttons, `haven:pin`, `haven:row:<i>`,
    /// `haven:field` (empty when nothing is clickable). Later entries win.
    pub buttons: Vec<(String, Rect)>,
    /// The pin button, buffer pixels.
    pub pin: Option<Rect>,
    pub field: Option<FieldGeom>,
    /// The picture changes by itself after this long (caret blink).
    pub redraw_in: Option<Duration>,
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

/// Rows of `search` shown now: `first..` limited by `max` (the setting / the room), moved so
/// that the selected row is inside.
fn rows_window(search: &SearchView, max: usize) -> std::ops::Range<usize> {
    let n = search.rows.len();
    let max = max.max(1).min(n);
    let mut start = search.first.min(n - max);
    if let Some(sel) = search.selected.filter(|s| *s < n) {
        if sel < start {
            start = sel;
        } else if sel >= start + max {
            start = sel + 1 - max;
        }
    }
    start..start + max
}

/// Room right of a message's text; a closable one has its cross there.
fn toast_right(t: &ToastView) -> f32 {
    if t.closable { 44.0 } else { 16.0 }
}

fn tip_height(sizes: &TextSizes) -> f32 {
    sizes.sub * 2.3
}

/// Pure layout of the panel for a view with the default list slot (below the field, all rows
/// the view allows).
pub fn layout(fonts: &Fonts, dynv: &DynView, theme: &Theme) -> PanelLayout {
    layout_with(fonts, dynv, theme, None, false)
}

/// Pure layout with the list slot the placement decided and the tooltip state.
pub fn layout_with(
    fonts: &Fonts,
    dynv: &DynView,
    theme: &Theme,
    slot: Option<ListSlot>,
    tip: bool,
) -> PanelLayout {
    let mut w = theme.search_width;
    let sizes = text_sizes(theme);
    let mut y = 0.0;
    let mut out = PanelLayout {
        width: w,
        ..PanelLayout::default()
    };
    // The field exists with the menu field and in direct search (a result list alone is not
    // drawn: the list hangs off a field).
    if dynv.field.is_some() || dynv.search.is_some() {
        let mut list_h = None;
        if let Some(s) = dynv.search.as_ref().filter(|s| !s.rows.is_empty()) {
            let wanted = if s.max_rows == 0 {
                theme.max_rows
            } else {
                s.max_rows
            };
            let fit = slot.map_or(wanted, |l| l.rows.min(wanted));
            let win = rows_window(s, fit);
            if fit > 0 && !win.is_empty() {
                list_h = Some(2.0 * LIST_PAD + win.len() as f32 * theme.row_height);
                out.rows_shown = win;
            }
        }
        let above = slot.is_some_and(|l| l.above) && list_h.is_some();
        out.above = above;
        let mut field_y = 0.0;
        if let Some(h) = list_h {
            if above {
                out.list = Some((0.0, h));
                field_y = h + LIST_GAP_ABOVE;
            } else {
                out.list = Some((theme.search_height + LIST_GAP_BELOW, h));
            }
        }
        out.field_y = Some(field_y);
        y = field_y + theme.search_height;
        if let Some((ly, lh)) = out.list.filter(|_| !above) {
            y = ly + lh;
        }
        if tip {
            if out.list.is_none() {
                out.tip_y = Some(field_y + theme.search_height + 4.0);
                y += 4.0 + tip_height(&sizes);
            } else if above {
                out.tip_y = Some(field_y - 4.0 - tip_height(&sizes));
            } else {
                out.tip_y = Some(field_y + theme.search_height + 4.0);
            }
        }
        y += GAP;
    }
    if let Some(t) = &dynv.toast {
        // A message on its own is as wide as its text; a longer one is cut at the full width.
        if out.field_y.is_none() && dynv.card.is_none() {
            let text = fonts.measure(&t.text, theme.search_font_size * TOAST_FONT, false).ceil();
            w = w.min(TOAST_LEFT + text + 2.0 + toast_right(t));
            out.width = w;
        }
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

/// The colour with its alpha scaled by `k` (0..1).
fn faded(c: Rgba, k: f32) -> Rgba {
    Rgba {
        a: (f32::from(c.a) * k.clamp(0.0, 1.0)).round() as u8,
        ..c
    }
}

fn image_of(pm: &tiny_skia::Pixmap) -> Image {
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(pm.width(), pm.height());
    buf.make_mut_bytes().copy_from_slice(pm.data());
    Image::from_rgba8_premultiplied(buf)
}

/// Offsets of the selection `(lo, hi)` and the caret, clamped to valid char boundaries.
fn split_text(t: &TextView) -> (usize, usize, usize) {
    let len = t.text.len();
    let ok = |i: usize| i <= len && t.text.is_char_boundary(i);
    let c = if ok(t.caret) { t.caret } else { len };
    let a = if ok(t.anchor) { t.anchor } else { len };
    (c.min(a), c.max(a), c)
}

/// Fills `rect` with `col`, clipped to `clip`, into a premultiplied BGRA buffer.
fn fill_rect_clipped_bgra(buf: &mut PixelBuffer<'_>, clip: Rect, rect: Rect, col: Rgba) {
    let x0 = rect.x.round().max(clip.x.floor()).max(0.0) as i32;
    let y0 = rect.y.round().max(clip.y.floor()).max(0.0) as i32;
    let x1 = rect.right().round().min(clip.right().ceil()).min(buf.width as f32) as i32;
    let y1 = rect.bottom().round().min(clip.bottom().ceil()).min(buf.height as f32) as i32;
    if x0 >= x1 || y0 >= y1 || col.a == 0 {
        return;
    }
    let a = f32::from(col.a) / 255.0;
    let inv = 1.0 - a;
    for y in y0..y1 {
        let row = &mut buf.data[y as usize * buf.stride..];
        for x in x0..x1 {
            let o = x as usize * 4;
            row[o] = (f32::from(col.b) * a + f32::from(row[o]) * inv).round() as u8;
            row[o + 1] = (f32::from(col.g) * a + f32::from(row[o + 1]) * inv).round() as u8;
            row[o + 2] = (f32::from(col.r) * a + f32::from(row[o + 2]) * inv).round() as u8;
            row[o + 3] = (255.0 * a + f32::from(row[o + 3]) * inv).round() as u8;
        }
    }
}

struct FieldPaint {
    lo: usize,
    hi: usize,
    caret: usize,
    caret_on: bool,
    px: f32,
    bold: bool,
    geom: FieldGeom,
    /// Paint clip rectangle: horizontally `geom.view`, vertically the full field height so
    /// glyphs, descenders, selection highlight, and caret are never clipped by the drag rim.
    clip: Rect,
    /// Logical-pixel hit rectangle of the blurred-state close button, if shown.
    close: Option<Rect>,
}

pub struct PanelRenderer {
    fonts: Arc<Fonts>,
    icons: Box<dyn IconSource>,
    ui: Panel,
    win: Rc<MinimalSoftwareWindow>,
    rows: Rc<VecModel<RowData>>,
    buttons: Rc<VecModel<BtnData>>,
    scratch: Vec<PremultipliedRgbaColor>,
    icon_cache: Lru<(String, u32), Option<Image>>,
    pin_cache: Lru<(PinState, u32, [u8; 4]), Option<Image>>,
    scale: f32,
    size: (u32, u32),
    shown: bool,
    slot: Option<ListSlot>,
    look: FieldLook,
    /// Horizontal scroll of the field text, physical pixels.
    scroll: f32,
    /// Last text of the field and when it changed (the caret stays on while typing).
    last_text: Option<TextView>,
    changed: Instant,
    blink: bool,
    loading: Loading,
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
            icon_cache: Lru::new(ICON_CACHE),
            pin_cache: Lru::new(8),
            scale: 0.0,
            size: (0, 0),
            shown: false,
            slot: None,
            look: FieldLook::default(),
            scroll: 0.0,
            last_text: None,
            changed: Instant::now(),
            blink: true,
            loading: Loading::default(),
        })
    }

    /// Loading rows show static dots.
    pub fn set_reduce_motion(&mut self, on: bool) {
        self.loading.reduce_motion = on;
    }

    /// The list left the screen: loading rows start anew when they are drawn again.
    pub fn forget_loading(&mut self) {
        self.loading.clear();
    }

    /// The dots of the loading rows on screen at `now`: a new frame is due when it differs from
    /// what was drawn.
    pub fn loading_stages(&self, now: Instant) -> Vec<usize> {
        self.loading.stages(now)
    }

    /// Side and size of the list as the placement decided (`None` = below, all rows).
    pub fn set_slot(&mut self, slot: Option<ListSlot>) {
        self.slot = slot;
    }

    pub fn slot(&self) -> Option<ListSlot> {
        self.slot
    }

    pub fn set_pin_hover(&mut self, hover: bool) {
        self.look.pin_hover = hover;
    }

    /// Draws the result list without its field (see [`FieldLook::list_only`]).
    pub fn set_list_only(&mut self, on: bool) {
        self.look.list_only = on;
    }

    pub fn list_only(&self) -> bool {
        self.look.list_only
    }

    pub fn pin_hover(&self) -> bool {
        self.look.pin_hover
    }

    /// Turns the caret blink off (solid caret), for snapshots.
    pub fn set_blink(&mut self, on: bool) {
        self.blink = on;
    }

    pub fn layout(&self, dynv: &DynView, theme: &Theme) -> PanelLayout {
        layout_with(&self.fonts, dynv, theme, self.slot, self.tip_wanted(dynv))
    }

    fn tip_wanted(&self, dynv: &DynView) -> bool {
        self.look.pin_hover && dynv.field.as_ref().is_some_and(|f| f.can_pin)
    }

    /// Icon of a row: the file at `key` (absolute PNG path or a builtin name), the builtin app
    /// icon when it is missing or broken. Decoded for visible rows only; at most
    /// [`ICON_CACHE`] stay in memory.
    fn row_icon(&mut self, key: Option<&str>, px: u32, tint: Rgba) -> Image {
        let key = key.unwrap_or("builtin:app").to_owned();
        let icons = &*self.icons;
        let ck = (key.clone(), px);
        // A file that is not there yet (the plugin is still writing its icons) is not
        // remembered as missing: the next draw looks again.
        let bytes = if self.icon_cache.contains(&ck) {
            None
        } else {
            icons.load(&key)
        };
        let got = if self.icon_cache.contains(&ck) || bytes.is_some() {
            self.icon_cache.get_or_insert_with(&ck, || {
                let pm = icons::rasterize(&bytes?, px)?;
                Some(image_of(&pm))
            })
        } else {
            None
        };
        got.unwrap_or_else(|| {
            self.icon_cache
                .get_or_insert_with(&("builtin:app".to_owned(), px), || {
                    let svg = icons::builtin("app")?;
                    let mut pm = icons::fallback_tile(svg.as_bytes(), px)?;
                    icons::tint(&mut pm, tint);
                    icons::fade(&mut pm, 0.55);
                    Some(image_of(&pm))
                })
                .unwrap_or_default()
        })
    }

    fn pin_image(&mut self, state: PinState, px: u32, theme: &Theme) -> Image {
        let c = PinColours {
            grey: theme.fg_dim,
            pinned: faded(theme.pinned_icon, theme.pinned_icon_opacity),
            cross: theme.accent,
            cut: theme.search_bg,
        };
        let key = (state, px, [c.pinned.r, c.pinned.g, c.pinned.b, c.pinned.a]);
        self.pin_cache
            .get_or_insert_with(&key, || pin::draw(px, state, &c).map(|pm| image_of(&pm)))
            .unwrap_or_default()
    }

    fn set_field(
        &mut self,
        f: &FieldView,
        theme: &Theme,
        sizes: &TextSizes,
        lay: &PanelLayout,
        scale: f32,
    ) -> FieldPaint {
        let y = lay.field_y.unwrap_or(0.0);
        let (outline, outline_w, radius) = match self.look.pinned {
            Some(focused) => (
                faded(
                    if focused {
                        theme.pinned_outline
                    } else {
                        theme.pinned_outline_unfocused
                    },
                    theme.pinned_outline_opacity,
                ),
                theme.pinned_outline_width,
                theme.pinned_radius,
            ),
            None if f.blurred => (theme.border.with_alpha_f(0.45), 1.0, theme.search_radius),
            None => (theme.border, 1.0, theme.search_radius),
        };
        let (lo, hi, caret) = split_text(&f.text);
        let t = &f.text.text;
        let shows_pin = f.can_pin || self.look.pinned.is_some();
        let shows_close = f.blurred && self.look.pinned.is_none() && !self.look.list_only;
        let close_x = if shows_pin {
            lay.width - PIN_RIGHT - PIN_BTN - FIELD_CLOSE_GAP - FIELD_CLOSE_BTN
        } else {
            lay.width - PIN_RIGHT - FIELD_CLOSE_BTN
        };
        let pin_img = shows_pin.then(|| {
            let state = match (self.look.pinned, self.look.pin_hover) {
                (Some(_), true) => PinState::PinnedHover,
                (Some(_), false) => PinState::Pinned,
                (None, _) => PinState::Idle,
            };
            self.pin_image(state, (PIN_ICON * scale).round() as u32, theme)
        });
        // caret
        let now = Instant::now();
        if self.last_text.as_ref() != Some(&f.text) {
            self.last_text = Some(f.text.clone());
            self.changed = now;
        }
        let phase = (now - self.changed).as_millis() / BLINK.as_millis().max(1);
        let caret_on = f.active && (!self.blink || phase % 2 == 0);

        let ui = &self.ui;
        ui.set_field_y(y);
        ui.set_field_h(theme.search_height);
        ui.set_field_r(radius);
        ui.set_field_outline(colour(outline));
        ui.set_field_outline_w(outline_w);
        ui.set_show_pin(shows_pin);
        ui.set_pin_size(PIN_ICON);
        ui.set_field_blurred(f.blurred && self.look.pinned.is_none());
        ui.set_show_field_close(shows_close);
        ui.set_field_close_x(close_x);
        ui.set_field_close_size(FIELD_CLOSE_BTN);
        if let Some(img) = pin_img {
            ui.set_pin_icon(img);
        }
        // Single-engine physical pixel measurement & scroll maintenance.
        let right_w = match (shows_pin, shows_close) {
            (true, true) => PIN_RIGHT + PIN_BTN + FIELD_CLOSE_GAP + FIELD_CLOSE_BTN + 6.0,
            (true, false) => PIN_ICON + 14.0,
            (false, true) => PIN_RIGHT + FIELD_CLOSE_BTN + 6.0,
            (false, false) => 14.0,
        };
        let view_w = (lay.width - theme.search_padding - right_w).max(0.0);
        // Clamp the hit-tested text band vertically so the outer perimeter always keeps a
        // drag rim (>= 8 logical px top/bottom when height allows).
        let band_h = (sizes.field * 1.45)
            .min((theme.search_height - 16.0).max(8.0))
            .min(theme.search_height)
            .max(0.0);
        let band_y = y + (theme.search_height - band_h) / 2.0;
        let view = Rect::new(
            theme.search_padding * scale,
            band_y * scale,
            view_w * scale,
            band_h * scale,
        );
        let clip = Rect::new(
            theme.search_padding * scale,
            y * scale,
            view_w * scale,
            theme.search_height * scale,
        );
        let px = sizes.field * scale;
        let bold = theme.font_weight >= 600;
        let caret_w = (2.0 * scale).round().max(1.0);
        let total_w = self.fonts.measure(t, px, bold);
        let caret_x = self.fonts.measure(&t[..caret], px, bold);
        let max_scroll = (total_w + caret_w - view.w).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max_scroll);
        if caret_x - self.scroll > view.w - caret_w {
            self.scroll = caret_x + caret_w - view.w;
        } else if caret_x - self.scroll < 0.0 {
            self.scroll = caret_x;
        }
        self.scroll = self.scroll.clamp(0.0, max_scroll);
        FieldPaint {
            lo,
            hi,
            caret,
            caret_on,
            px,
            bold,
            geom: FieldGeom {
                view,
                scroll: self.scroll,
            },
            clip,
            close: shows_close.then(|| {
                Rect::new(
                    close_x,
                    y + (theme.search_height - FIELD_CLOSE_BTN) / 2.0,
                    FIELD_CLOSE_BTN,
                    FIELD_CLOSE_BTN,
                )
            }),
        }
    }

    fn paint_field(&self, buf: &mut PixelBuffer<'_>, text: &str, p: &FieldPaint, theme: &Theme, scale: f32) {
        let clip = p.clip;
        let scroll = p.geom.scroll;
        // 1. Selection rectangle (if lo != hi)
        if p.lo != p.hi {
            let x0 = clip.x + self.fonts.measure(&text[..p.lo], p.px, p.bold) - scroll;
            let x1 = clip.x + self.fonts.measure(&text[..p.hi], p.px, p.bold) - scroll;
            let sh = p.px * 1.45;
            let sy = clip.y + (clip.h - sh) / 2.0;
            fill_rect_clipped_bgra(
                buf,
                clip,
                Rect::new(x0, sy, x1 - x0, sh),
                theme.accent.with_alpha_f(0.35),
            );
        }
        let base = clip.y + clip.h / 2.0 + self.fonts.centre_shift(p.px, p.bold);
        // 2. Placeholder (if empty) or 3. Continuous text run (if non-empty)
        if text.is_empty() {
            self.fonts.draw_clipped_bgra(
                buf,
                clip,
                &theme.placeholder_text,
                clip.x + 4.0 * scale,
                base,
                p.px,
                p.bold,
                theme.placeholder,
            );
        } else {
            self.fonts.draw_clipped_bgra(
                buf,
                clip,
                text,
                clip.x - scroll,
                base,
                p.px,
                p.bold,
                theme.search_fg,
            );
        }
        // 4. Caret (if caret_on)
        if p.caret_on {
            let cw = (2.0 * scale).round().max(1.0);
            let ch = p.px * 1.35;
            let cx = clip.x + self.fonts.measure(&text[..p.caret], p.px, p.bold) - scroll;
            let cy = clip.y + (clip.h - ch) / 2.0;
            fill_rect_clipped_bgra(buf, clip, Rect::new(cx, cy, cw, ch), theme.caret);
        }
    }

    fn set_list(
        &mut self,
        s: &SearchView,
        theme: &Theme,
        sizes: &TextSizes,
        lay: &PanelLayout,
        scale: f32,
        now: Instant,
    ) {
        let Some((y, h)) = lay.list else {
            self.loading.update(&[], 0..0, now);
            return;
        };
        self.loading.update(&s.rows, lay.rows_shown.clone(), now);
        self.ui.set_show_list(true);
        self.ui.set_list_y(y);
        self.ui.set_list_h(h);
        self.ui.set_list_pad(LIST_PAD);
        self.ui.set_row_h(theme.row_height);
        self.ui.set_row_px(sizes.row);
        self.ui.set_sub_px(sizes.sub);
        self.ui.set_icon_px(ICON_TILE);
        let px = (ICON_TILE * scale).round() as u32;
        let mut data = Vec::new();
        for i in lay.rows_shown.clone() {
            let r = &s.rows[i];
            let icon = self.row_icon(r.icon.as_deref(), px, theme.fg_dim);
            let segs: Vec<SegData> = rows::segments(&r.title, &s.query)
                .into_iter()
                .map(|(text, hit)| SegData {
                    text: SharedString::from(text),
                    hit,
                })
                .collect();
            data.push(RowData {
                segs: ModelRc::from(Rc::new(VecModel::from(segs))),
                sub: SharedString::from(if r.loading {
                    self.loading.text(r, now)
                } else {
                    r.subtitle.as_deref().unwrap_or("")
                }),
                two: r.loading || r.subtitle.is_some(),
                icon,
                selected: s.selected == Some(i),
                dim: r.dim,
                new: r.new,
            });
        }
        if lay.above {
            // the best row sits next to the field, which is below the list
            data.reverse();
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
        // The default family stands for the font haven found on this system.
        let family = if theme.font_family.is_empty() || theme.font_family == DEFAULT_FAMILY {
            self.fonts.family()
        } else {
            theme.font_family.as_str()
        };
        ui.set_font(SharedString::from(family));
        ui.set_c_raised(colour(theme.bg));
        ui.set_c_border(colour(theme.border));
        ui.set_c_field(colour(theme.search_bg));
        ui.set_c_fg(colour(theme.search_fg));
        ui.set_c_dim(colour(theme.fg_dim));
        ui.set_c_accent(colour(theme.accent));
        ui.set_c_sel(colour(theme.row_selected_bg));
        ui.set_c_button(colour(theme.bg_active));
        ui.set_c_highlight(colour(theme.highlight));
        ui.set_text_weight(i32::from(theme.font_weight));
        ui.set_radius(theme.search_radius);
        ui.set_pad(theme.search_padding);
        ui.set_font_px(theme.search_font_size);
    }

    /// Draws the panel for `dynv` into `buf` (premultiplied BGRA, sized from [`layout`]).
    pub fn render(
        &mut self,
        dynv: &DynView,
        theme: &Theme,
        scale: f32,
        buf: &mut PixelBuffer<'_>,
    ) -> PanelFrame {
        self.render_at(dynv, theme, scale, buf, Instant::now())
    }

    /// [`Self::render`] as of `now` (the dots of loading rows follow it).
    pub fn render_at(
        &mut self,
        dynv: &DynView,
        theme: &Theme,
        scale: f32,
        buf: &mut PixelBuffer<'_>,
        now: Instant,
    ) -> PanelFrame {
        let lay = self.layout(dynv, theme);
        if lay.is_empty() {
            let dirty = self.shown.then(|| {
                for y in 0..buf.height as usize {
                    buf.data[y * buf.stride..][..buf.width as usize * 4].fill(0);
                }
                Rect::new(0.0, 0.0, buf.width as f32, buf.height as f32)
            });
            self.shown = false;
            self.scroll = 0.0;
            self.last_text = None;
            self.loading.clear();
            return PanelFrame {
                dirty,
                ..PanelFrame::default()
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
        let sizes = text_sizes(theme);
        let mut frame = PanelFrame::default();
        // The field: the menu field, or one made from the query for direct search.
        let direct;
        let field = match (&dynv.field, &dynv.search) {
            (Some(f), _) => Some(f),
            (None, Some(s)) => {
                direct = FieldView {
                    text: TextView {
                        text: s.query.clone(),
                        caret: s.query.len(),
                        anchor: s.query.len(),
                    },
                    active: true,
                    blurred: false,
                    place: FieldPlace::TopThird,
                    can_pin: false,
                };
                Some(&direct)
            }
            (None, None) => None,
        };
        self.ui.set_show_field(lay.field_y.is_some() && !self.look.list_only);
        self.ui.set_show_list(false);
        self.ui.set_show_tip(false);
        let mut field_paint = None;
        if let (Some(f), Some(_)) = (field, lay.field_y) {
            let paint = self.set_field(f, theme, &sizes, &lay, scale);
            if !self.look.list_only {
                frame.field = Some(paint.geom);
                field_paint = Some(paint);
            }
            if let Some(s) = &dynv.search {
                self.set_list(s, theme, &sizes, &lay, scale, now);
            }
            if let Some(ty) = lay.tip_y {
                let text = if self.look.pinned.is_some() {
                    TIP_UNPIN
                } else {
                    TIP_PIN
                };
                self.ui.set_show_tip(true);
                self.ui.set_tip_y(ty);
                self.ui.set_tip_text(SharedString::from(text));
                self.ui
                    .set_tip_w(self.fonts.measure(text, sizes.sub * 1.1, false) + 20.0);
                self.ui.set_sub_px(sizes.sub);
            }
        } else {
            self.ui.set_field_blurred(false);
            self.ui.set_show_field_close(false);
            self.scroll = 0.0;
        }
        if dynv.search.is_none() || lay.field_y.is_none() {
            self.loading.update(&[], 0..0, now);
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
        if let (Some(p), Some(f)) = (&field_paint, field) {
            self.paint_field(buf, &f.text.text, p, theme, scale);
        }
        self.shown = true;
        let px = |r: &Rect| Rect::new(r.x * scale, r.y * scale, r.w * scale, r.h * scale);
        let mut buttons: Vec<(String, Rect)> = Vec::new();
        if let (Some(fy), Some(f)) = (lay.field_y, field) {
            if (self.look.pinned.is_some() || f.can_pin) && !self.look.list_only {
                frame.pin = Some(px(&Rect::new(
                    lay.width - PIN_RIGHT - PIN_BTN,
                    fy + (theme.search_height - PIN_BTN) / 2.0,
                    PIN_BTN,
                    PIN_BTN,
                )));
            }
            if let Some(g) = &frame.field {
                buttons.push((FIELD_ID.to_owned(), g.view));
            }
            if let Some(r) = frame.pin {
                buttons.push((PIN_ID.to_owned(), r));
            }
            if let Some(c) = field_paint.as_ref().and_then(|p| p.close) {
                buttons.push((FIELD_CLOSE_ID.to_owned(), px(&c)));
            }
        }
        if let Some((ly, _)) = lay.list {
            let n = lay.rows_shown.len();
            for (k, i) in lay.rows_shown.clone().enumerate() {
                let slot = if lay.above { n - 1 - k } else { k };
                buttons.push((
                    format!("{ROW_PREFIX}{i}"),
                    px(&Rect::new(
                        LIST_PAD,
                        ly + LIST_PAD + slot as f32 * theme.row_height,
                        lay.width - 2.0 * LIST_PAD,
                        theme.row_height,
                    )),
                ));
            }
        }
        if let Some((all, cross)) = &lay.toast_hits {
            // later entries win: the cross is on top of the message
            buttons.push((OPEN_ID.to_owned(), px(all)));
            buttons.push((CLOSE_ID.to_owned(), px(cross)));
        }
        if let Some(c) = &lay.card {
            buttons.extend(c.buttons.iter().map(|(id, r)| (id.clone(), px(r))));
            buttons.push((CLOSE_ID.to_owned(), px(&c.close)));
        }
        frame.dirty = Some(Rect::new(0.0, 0.0, buf.width as f32, buf.height as f32));
        frame.buttons = buttons;
        if self.blink && field.is_some_and(|f| f.active) {
            let t = self.changed.elapsed().as_millis() % BLINK.as_millis().max(1);
            frame.redraw_in = Some(BLINK.saturating_sub(Duration::from_millis(t as u64)));
        }
        frame.redraw_in = frame
            .redraw_in
            .into_iter()
            .chain(self.loading.next_change(now))
            .min();
        frame
    }

    /// Byte offset in `text` under `x` pixels (buffer pixels) from the start of the text, scroll
    /// included; for mouse selection in the field.
    pub fn hit_offset(&self, text: &str, x: f32, theme: &Theme, scale: f32) -> usize {
        let px = text_sizes(theme).field * scale.max(0.01);
        let bold = theme.font_weight >= 600;
        let mut acc = 0.0;
        for (i, c) in text.char_indices() {
            let a = self.fonts.advance(c, px, bold);
            if x < acc + a / 2.0 {
                return i;
            }
            acc += a;
        }
        text.len()
    }

    /// How the field is drawn (pinned look, pin hover); see [`FieldLook`].
    pub fn set_look(&mut self, look: FieldLook) {
        self.look = look;
    }
}

/// Size of a pinned field window, physical pixels.
pub fn field_size_px(theme: &Theme, scale: f32) -> (u32, u32) {
    (
        (theme.search_width * scale).ceil() as u32,
        (theme.search_height * scale).ceil() as u32,
    )
}

/// One text field drawn alone (for the windows of pinned fields): outline by focus, filled pin
/// button, no list. The window is [`field_size_px`] large.
pub struct FieldRenderer {
    inner: PanelRenderer,
}

/// Result of drawing one pinned field.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FieldFrame {
    /// The buffer was redrawn (whole).
    pub dirty: Option<Rect>,
    /// Hit rectangle of the pin button (click = unpin), buffer pixels.
    pub pin: Option<Rect>,
    pub text: Option<FieldGeom>,
    /// The picture changes by itself after this long (caret blink).
    pub redraw_in: Option<Duration>,
}

impl FieldRenderer {
    pub fn new(
        fonts: Arc<Fonts>,
        icons: Box<dyn IconSource>,
    ) -> Result<Self, slint::PlatformError> {
        Ok(Self {
            inner: PanelRenderer::new(fonts, icons)?,
        })
    }

    /// Turns the caret blink off (solid caret), for snapshots.
    pub fn set_blink(&mut self, on: bool) {
        self.inner.set_blink(on);
    }

    /// Draws `text` into `buf` (size from [`field_size_px`]). `focused` picks the outline and
    /// shows the caret; `pin_hover` draws the crossed pin.
    pub fn render_field(
        &mut self,
        text: &TextView,
        focused: bool,
        pin_hover: bool,
        theme: &Theme,
        scale: f32,
        buf: &mut PixelBuffer<'_>,
    ) -> FieldFrame {
        self.inner.set_look(FieldLook {
            pin_hover,
            pinned: Some(focused),
            list_only: false,
        });
        let dynv = DynView {
            field: Some(FieldView {
                text: text.clone(),
                active: focused,
                blurred: false,
                place: FieldPlace::OverWheel,
                can_pin: false,
            }),
            ..DynView::default()
        };
        let f = self.inner.render(&dynv, theme, scale, buf);
        FieldFrame {
            dirty: f.dirty,
            pin: f.pin,
            text: f.field,
            redraw_in: f.redraw_in,
        }
    }

    /// Caret offset for a click `x` buffer pixels from the start of the text (scroll added).
    pub fn hit_offset(&self, text: &str, x: f32, theme: &Theme, scale: f32) -> usize {
        self.inner.hit_offset(text, x, theme, scale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::FsIcons;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Has no file until `ready` is set, like a plugin still writing its icons.
    struct Late(Arc<AtomicBool>);

    impl IconSource for Late {
        fn load(&self, key: &str) -> Option<Vec<u8>> {
            if key.starts_with("builtin:") {
                return FsIcons::default().load(key);
            }
            self.0
                .load(Ordering::SeqCst)
                .then(|| FsIcons::default().load("builtin:search"))
                .flatten()
        }
    }

    #[test]
    fn an_icon_written_later_is_picked_up() {
        let Some(fonts) = crate::demo::load_fonts() else {
            return;
        };
        let ready = Arc::new(AtomicBool::new(false));
        let mut p = PanelRenderer::new(Arc::new(fonts), Box::new(Late(Arc::clone(&ready))))
            .expect("panel");
        let tint = Rgba::rgb(0xff, 0xff, 0xff);
        let _ = p.row_icon(Some("C:/icons/app.png"), 32, tint);
        assert!(!p.icon_cache.contains(&("C:/icons/app.png".to_owned(), 32)));
        ready.store(true, Ordering::SeqCst);
        let _ = p.row_icon(Some("C:/icons/app.png"), 32, tint);
        assert!(p.icon_cache.contains(&("C:/icons/app.png".to_owned(), 32)));
    }
}

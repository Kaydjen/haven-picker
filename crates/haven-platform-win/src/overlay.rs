//! `Overlay`: pre-created layered windows (wheel per level, panel), all owned by one
//! render-side thread. Pixels live in DIB sections the renderer draws into through
//! `with_buffer`; `commit` hands them to the OS with `UpdateLayeredWindowIndirect`.

use std::ffi::c_void;
use std::ptr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use haven_api::{
    OPEN_BUTTON, Overlay, PixelBuffer, Placement, PlatformError, PlatformEvent, PlatformResult,
    PinnedMouse, Point, Rect, RequestId, RowAction, Sink, Surface, UiEvent,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP,
    HDC, HGDIOBJ, ReleaseDC, ScreenToClient, SelectObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_LBUTTON,
    VK_MENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GWL_EXSTYLE, GetCursorPos, GetForegroundWindow,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, HTCLIENT, HWND_TOPMOST, IDC_ARROW,
    IDC_IBEAM, LoadCursorW, SM_CXDOUBLECLK, SM_CYDOUBLECLK, SWP_HIDEWINDOW, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetCursor, SetWindowLongPtrW,
    SetWindowPos, ULW_ALPHA, UPDATELAYEREDWINDOWINFO, UpdateLayeredWindowIndirect, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_SETCURSOR, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::host::{
    Handler, LoopThread, register_class,
};
use crate::shared::Shared;
use crate::util::{SinkCell, last_error};

/// Nesting levels with their own window (depth cap 3 means levels 0..=3).
pub const MAX_LEVELS: usize = 4;
const SLOT_PANEL: usize = MAX_LEVELS;
const SLOTS: usize = MAX_LEVELS + 1;
/// TOPMOST re-assert period while shown.
const REASSERT_MS: u32 = 4;
/// `WM_MOUSELEAVE` (the binding crate does not export it).
const WM_MOUSELEAVE: u32 = 0x02A3;
/// Period while a window keeps fighting for the top: the game asserts once per frame, so the
/// longer the gap after its assert, the likelier a frame is composed with the menu underneath.
const FIGHT_MS: u32 = 1;
/// Wheel window side relative to the ring diameter (room for the shadow).
const SIDE_FACTOR: f32 = 1.1;
/// Panel height relative to its width (945 x 522 px in the probe).
const PANEL_ASPECT: f32 = 522.0 / 945.0;
const MA_NOACTIVATE: isize = 3;
/// Key flags of a mouse message.
const MK_SHIFT: usize = 0x4;
const MK_CONTROL: usize = 0x8;
const DWMWA_CLOAK: u32 = 13;
/// Edge auto-scroll repeat interval while dragging past the field bounds.
pub(crate) const EDGE_SCROLL_MS: u64 = 30;
/// A rim or Alt+drag press that moves further than this many pixels drags the panel.
const DRAG_PX: i32 = 4;

/// Multi-click counter (cycles 1 -> 2 -> 3 -> 1 within double-click time and distance).
pub(crate) struct ClickTracker {
    last_at: Option<Instant>,
    last_pt: (i32, i32),
    count: u8,
}

impl ClickTracker {
    pub(crate) fn new() -> Self {
        Self {
            last_at: None,
            last_pt: (0, 0),
            count: 0,
        }
    }

    pub(crate) fn click(
        &mut self,
        pt: (i32, i32),
        now: Instant,
        max_ms: u32,
        max_dx: i32,
        max_dy: i32,
    ) -> u8 {
        let within = self.last_at.is_some_and(|t| {
            now.saturating_duration_since(t) <= Duration::from_millis(u64::from(max_ms))
                && (pt.0 - self.last_pt.0).abs() <= max_dx
                && (pt.1 - self.last_pt.1).abs() <= max_dy
        });
        self.count = if within {
            if self.count >= 3 { 1 } else { self.count + 1 }
        } else {
            1
        };
        self.last_at = Some(now);
        self.last_pt = pt;
        self.count
    }
}

/// System double-click time (ms) and distance (x, y pixels).
pub(crate) fn dblclick_metrics() -> (u32, i32, i32) {
    // SAFETY: plain read-only system metric queries.
    unsafe {
        let ms = GetDoubleClickTime().max(100);
        let dx = GetSystemMetrics(SM_CXDOUBLECLK).max(4);
        let dy = GetSystemMetrics(SM_CYDOUBLECLK).max(4);
        (ms, dx, dy)
    }
}

/// Active mouse press in the panel (driven by 4 ms polling in `tick`, because `SetCapture`
/// fails on `WS_EX_NOACTIVATE` windows).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    None,
    Text {
        last_pt: (i32, i32),
        last_edge: Instant,
    },
    PendingDrag {
        start_cursor: (i32, i32),
        start_origin: (i32, i32),
    },
    Dragging {
        start_cursor: (i32, i32),
        start_origin: (i32, i32),
    },
}

fn slot_of(s: Surface) -> PlatformResult<usize> {
    match s {
        Surface::Wheel(l) if usize::from(l) < MAX_LEVELS => Ok(usize::from(l)),
        Surface::Wheel(l) => Err(PlatformError::new(
            "invalid",
            format!("wheel level {l} is deeper than the cap {}", MAX_LEVELS - 1),
        )),
        Surface::Panel => Ok(SLOT_PANEL),
    }
}

/// Side of the wheel window for an outer radius, even and at least 16.
pub fn wheel_side(radius: f32) -> i32 {
    let s = (radius.max(0.0) * 2.0 * SIDE_FACTOR).ceil() as i32;
    ((s + 1) & !1).max(16)
}

/// Panel size derived from the wheel window side.
pub fn panel_size(side: i32) -> (i32, i32) {
    (side, ((side as f32 * PANEL_ASPECT).round() as i32).max(8))
}

/// A window that is topmost and covers the monitor (a game) re-asserts itself over a menu
/// that asserted once, so the menu has to keep asserting.
pub fn is_topmost_fighter(topmost: bool, covers_monitor: bool) -> bool {
    topmost && covers_monitor
}

/// A button area of the card shown in the panel (window coordinates).
#[derive(Debug, Clone, PartialEq)]
pub struct HitRegion {
    pub rect: Rect,
    pub card: RequestId,
    pub button: String,
}

/// A panel that is not a self-closing message (it has no `OPEN_BUTTON` area) is closed by a
/// click anywhere outside of it.
pub fn dismisses_on_outside_click(regions: &[HitRegion]) -> bool {
    let mut cards = regions.iter().filter(|r| !is_field_region(r)).peekable();
    cards.peek().is_some() && cards.all(|r| r.button != OPEN_BUTTON)
}

/// The areas of the search field (field text, pin button, close button, result rows) are not part of a card.
fn is_field_region(r: &HitRegion) -> bool {
    r.button == "haven:pin"
        || r.button == "haven:field"
        || r.button == "haven:field_close"
        || r.button.starts_with("haven:row:")
}

/// Whether the panel currently shows a search field or result list (rim-draggable).
fn has_field_regions(regions: &[HitRegion]) -> bool {
    regions.iter().any(is_field_region)
}

/// Wheel lines for one `WM_MOUSEWHEEL` delta (a notch is 120; positive delta = up).
pub fn wheel_lines(delta: i16) -> i32 {
    let lines = -i32::from(delta) / 120;
    if lines == 0 && delta != 0 {
        if delta > 0 { -1 } else { 1 }
    } else {
        lines
    }
}

/// Client coordinates of a mouse message (signed 16-bit halves).
fn client_point(lp: LPARAM) -> (i32, i32) {
    (i32::from((lp & 0xFFFF) as i16), i32::from(((lp >> 16) & 0xFFFF) as i16))
}

/// The region under a client point, last one wins (drawn on top).
pub fn hit_test(regions: &[HitRegion], x: f32, y: f32) -> Option<&HitRegion> {
    regions
        .iter()
        .rev()
        .find(|r| x >= r.rect.x && x < r.rect.right() && y >= r.rect.y && y < r.rect.bottom())
}

pub(crate) struct Dib {
    pub(crate) dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    pub(crate) bits: *mut u8,
    pub(crate) w: i32,
    pub(crate) h: i32,
}

// SAFETY: a DIB section is process memory plus GDI handles that are valid on any thread; every
// access goes through the `Mutex` that owns the `Dib`.
unsafe impl Send for Dib {}

impl Dib {
    pub(crate) fn new(w: i32, h: i32) -> Option<Self> {
        // SAFETY: the info struct is fully initialised; handles are checked and released on
        // failure.
        unsafe {
            let screen = GetDC(ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            ReleaseDC(ptr::null_mut(), screen);
            if dc.is_null() {
                return None;
            }
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            let mut bits: *mut c_void = ptr::null_mut();
            let bmp = CreateDIBSection(dc, &raw const bmi, DIB_RGB_COLORS, &raw mut bits, ptr::null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp);
            Some(Self {
                dc,
                bmp,
                old,
                bits: bits.cast(),
                w,
                h,
            })
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        // SAFETY: the handles were created by `Dib::new` and are released once.
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

type Bufs = Arc<Mutex<[Option<Dib>; SLOTS]>>;

#[derive(Clone, Copy, Default)]
struct Slot {
    hwnd: usize,
    x: i32,
    y: i32,
    visible: bool,
    /// Cloaked at show, to be uncloaked after the first commit.
    cloaked: bool,
    committed: bool,
}

impl Slot {
    fn hwnd(&self) -> HWND {
        self.hwnd as HWND
    }
}

struct State {
    slots: [Slot; SLOTS],
    /// Sizes the renderer asked for (`Overlay::resize`); wins over the derived defaults.
    sizes: [Option<(i32, i32)>; SLOTS],
    /// Window of wheel level 0 as last shown: left, top, side.
    wheel0: (i32, i32, i32),
    /// Work area of the monitor of the last show.
    work: Rect,
    /// Set while the panel is shown alone: its centre point.
    panel_anchor: Option<(f32, f32)>,
    /// The user dragged the panel: `resize` keeps its position instead of snapping back.
    panel_dragged: bool,
    /// The last tick found a topmost window over the whole monitor.
    fighting: bool,
    monitor: Option<RECT>,
    bufs: Bufs,
    regions: Vec<HitRegion>,
    /// `TrackMouseEvent` is armed: the pointer is over the panel.
    hovering: bool,
    /// The left button was down at the last tick (for the edge).
    button_was_down: bool,
    /// Active mouse press in the panel field (polled at 4 ms in `tick`).
    press: Press,
    /// Multi-click tracker for the panel field.
    clicks: ClickTracker,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
    class: Vec<u16>,
}

fn create_window(class: &[u16], transparent: bool) -> PlatformResult<HWND> {
    let mut ex = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
    if transparent {
        ex |= WS_EX_TRANSPARENT;
    }
    // SAFETY: class is registered and NUL-terminated; no creation parameters.
    let h = unsafe {
        CreateWindowExW(
            ex,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        )
    };
    if h.is_null() {
        Err(last_error("CreateWindowExW (overlay)"))
    } else {
        Ok(h)
    }
}

pub(crate) fn cloak(h: HWND, on: bool) {
    let v: i32 = i32::from(on);
    // SAFETY: the attribute value is a 4-byte BOOL as the call expects.
    unsafe { DwmSetWindowAttribute(h, DWMWA_CLOAK, (&raw const v).cast(), 4) };
}

pub(crate) fn assert_topmost(h: HWND) {
    // SAFETY: re-orders our own window without moving, sizing or activating it.
    unsafe {
        SetWindowPos(
            h,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub(crate) fn hide_window(h: HWND) {
    // SAFETY: hides our own window without activating anything.
    unsafe {
        SetWindowPos(
            h,
            ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
        );
    }
}

fn place_window(h: HWND, x: i32, y: i32, w: i32, hgt: i32, show: bool) {
    let flags = SWP_NOACTIVATE | if show { SWP_SHOWWINDOW } else { 0 };
    // SAFETY: positions our own window topmost without activating it.
    unsafe { SetWindowPos(h, HWND_TOPMOST, x, y, w, hgt, flags) };
}

impl State {
    fn bufs(&self) -> std::sync::MutexGuard<'_, [Option<Dib>; SLOTS]> {
        self.bufs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ensure_dib(&self, slot: usize, w: i32, h: i32) -> PlatformResult<()> {
        let mut b = self.bufs();
        if b[slot].as_ref().is_some_and(|d| d.w == w && d.h == h) {
            return Ok(());
        }
        b[slot] = Some(
            Dib::new(w, h)
                .ok_or_else(|| PlatformError::new("os_error", "cannot create the pixel buffer"))?,
        );
        Ok(())
    }

    fn ensure_window(&mut self, slot: usize) -> PlatformResult<()> {
        if self.slots[slot].hwnd == 0 {
            self.slots[slot].hwnd = create_window(&self.class, true)? as usize;
        }
        Ok(())
    }

    fn show(&mut self, p: &Placement) -> PlatformResult<()> {
        let level = usize::from(p.level);
        if level >= MAX_LEVELS {
            return Err(PlatformError::new("invalid", "wheel level too deep"));
        }
        self.ensure_window(level)?;
        let side = self.sizes[level].map_or_else(|| wheel_side(p.radius), |s| s.0);
        self.ensure_dib(level, side, side)?;
        let x = (p.centre.x - side as f32 / 2.0).round() as i32;
        let y = (p.centre.y - side as f32 / 2.0).round() as i32;
        if level == 0 {
            self.monitor = Some(RECT {
                left: p.monitor.rect.x as i32,
                top: p.monitor.rect.y as i32,
                right: p.monitor.rect.right() as i32,
                bottom: p.monitor.rect.bottom() as i32,
            });
            self.wheel0 = (x, y, side);
            self.work = p.monitor.work_area;
            self.panel_anchor = None;
            self.panel_dragged = false;
            self.prepare_panel(side)?;
        }
        let s = &mut self.slots[level];
        s.x = x;
        s.y = y;
        if s.visible {
            place_window(s.hwnd(), x, y, side, side, false);
        } else {
            cloak(s.hwnd(), true);
            s.cloaked = true;
            s.committed = false;
            place_window(s.hwnd(), x, y, side, side, true);
            s.visible = true;
        }
        // a game that fights for the top must not get a frame in before the first assert
        assert_topmost(self.slots[level].hwnd());
        Ok(())
    }

    /// Sizes the panel buffer (the renderer's size, else the derived default) and places it.
    fn prepare_panel(&mut self, side: i32) -> PlatformResult<()> {
        self.ensure_window(SLOT_PANEL)?;
        let (pw, ph) = self.sizes[SLOT_PANEL].unwrap_or_else(|| panel_size(side));
        self.ensure_dib(SLOT_PANEL, pw, ph)?;
        self.layout_panel();
        Ok(())
    }

    /// Puts the panel in the middle below the wheel (above when there is no room), or around its anchor when
    /// it is shown alone.
    fn layout_panel(&mut self) {
        let Some((pw, ph)) = self.bufs()[SLOT_PANEL].as_ref().map(|d| (d.w, d.h)) else {
            return;
        };
        let work = self.work;
        let (lo_x, hi_x) = (work.x as i32, (work.right() as i32 - pw).max(work.x as i32));
        let (lo_y, hi_y) = (work.y as i32, (work.bottom() as i32 - ph).max(work.y as i32));
        let (px, py) = if let Some((ax, ay)) = self.panel_anchor {
            let raw_x = (ax - pw as f32 / 2.0).round() as i32;
            let raw_y = (ay - ph as f32 / 2.0).round() as i32;
            if work.w > 0.0 && work.h > 0.0 {
                (raw_x.clamp(lo_x, hi_x), raw_y.clamp(lo_y, hi_y))
            } else {
                (raw_x, raw_y)
            }
        } else {
            let (x, y, side) = self.wheel0;
            let below = y + side;
            let py = if below + ph <= work.bottom() as i32 {
                below
            } else {
                (y - ph).max(lo_y)
            };
            ((x + (side - pw) / 2).clamp(lo_x, hi_x), py)
        };
        // A shown panel moves and resizes in its next commit, together with its new content:
        // moving it here would show the old picture at the new place for a frame.
        let s = &mut self.slots[SLOT_PANEL];
        s.x = px;
        s.y = py;
        self.publish_panel();
    }

    /// Tells the mouse hook where the panel takes clicks: its window while it is shown and
    /// hit-testable.
    fn publish_panel(&self) {
        let s = &self.slots[SLOT_PANEL];
        let rect = (s.visible && !self.regions.is_empty())
            .then(|| self.bufs()[SLOT_PANEL].as_ref().map(|d| (s.x, s.y, d.w, d.h)))
            .flatten();
        self.shared.set_panel_rect(rect);
        self.shared.set_panel_window(if rect.is_some() { s.hwnd() } else { ptr::null_mut() });
    }

    fn resize(&mut self, slot: usize, w: i32, h: i32) -> PlatformResult<()> {
        let (w, h) = (w.max(1), h.max(1));
        self.sizes[slot] = Some((w, h));
        self.ensure_window(slot)?;
        self.ensure_dib(slot, w, h)?;
        if slot == SLOT_PANEL {
            // The old frame no longer fits: the next commit is a full one.
            self.slots[slot].committed = false;
            if self.panel_dragged {
                self.publish_panel();
            } else {
                self.layout_panel();
            }
        }
        Ok(())
    }

    fn show_panel(&mut self, work: &Rect, anchor: (f32, f32)) -> PlatformResult<()> {
        self.ensure_window(SLOT_PANEL)?;
        self.work = *work;
        self.panel_anchor = Some(anchor);
        self.layout_panel();
        Ok(())
    }

    fn hide_panel(&mut self) {
        let s = &mut self.slots[SLOT_PANEL];
        if s.hwnd != 0 && s.visible {
            hide_window(s.hwnd());
        }
        s.visible = false;
        s.cloaked = false;
        s.committed = false;
        self.press = Press::None;
        self.panel_dragged = false;
        self.publish_panel();
    }

    fn hide(&mut self) {
        for s in &mut self.slots {
            if s.hwnd != 0 && s.visible {
                hide_window(s.hwnd());
            }
            s.visible = false;
            s.cloaked = false;
            s.committed = false;
        }
        self.fighting = false;
        self.press = Press::None;
        self.panel_dragged = false;
        self.regions.clear();
        self.panel_anchor = None;
        self.set_panel_transparent(true);
        self.publish_panel();
    }

    fn commit(&mut self, slot: usize, dirty: Option<Rect>, alpha: u8) -> PlatformResult<()> {
        if self.slots[slot].hwnd == 0 {
            return Err(PlatformError::new("not_shown", "the surface has no window yet"));
        }
        if slot == SLOT_PANEL && !self.slots[slot].visible {
            let (w, h) = self.bufs().get(slot).and_then(Option::as_ref).map_or((0, 0), |d| (d.w, d.h));
            let s = &mut self.slots[slot];
            cloak(s.hwnd(), true);
            s.cloaked = true;
            s.committed = false;
            place_window(s.hwnd(), s.x, s.y, w, h, true);
            s.visible = true;
            self.publish_panel();
        } else if !self.slots[slot].visible {
            return Err(PlatformError::new("not_shown", "the wheel is not shown"));
        }
        let s = self.slots[slot];
        let bufs = self.bufs();
        let Some(dib) = bufs[slot].as_ref() else {
            return Err(PlatformError::new("no_buffer", "the surface has no buffer yet"));
        };
        let pt = POINT { x: s.x, y: s.y };
        let size = SIZE { cx: dib.w, cy: dib.h };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // A dirty rect is only valid when the window already shows the previous frame.
        let rect = dirty.filter(|_| s.committed).and_then(|d| clamp_dirty(&d, dib.w, dib.h));
        // SAFETY: every pointer in the struct outlives the call; the DC belongs to the DIB
        // that the lock keeps alive.
        let ok = unsafe {
            let screen = GetDC(ptr::null_mut());
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: screen,
                pptDst: &raw const pt,
                psize: &raw const size,
                hdcSrc: dib.dc,
                pptSrc: &raw const src,
                crKey: 0,
                pblend: &raw const blend,
                dwFlags: ULW_ALPHA,
                prcDirty: rect.as_ref().map_or(ptr::null(), ptr::from_ref),
            };
            let r = UpdateLayeredWindowIndirect(s.hwnd(), &raw const info);
            ReleaseDC(ptr::null_mut(), screen);
            r
        };
        drop(bufs);
        if ok == 0 {
            return Err(last_error("UpdateLayeredWindowIndirect"));
        }
        let s = &mut self.slots[slot];
        s.committed = true;
        if s.cloaked {
            cloak(s.hwnd(), false);
            s.cloaked = false;
        }
        Ok(())
    }

    fn set_panel_transparent(&mut self, transparent: bool) {
        let h = self.slots[SLOT_PANEL].hwnd();
        if h.is_null() {
            return;
        }
        // SAFETY: reads and writes the extended style of our own window.
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let flag = WS_EX_TRANSPARENT as isize; // a single style bit, never wraps
            let new = if transparent { ex | flag } else { ex & !flag };
            if new != ex {
                SetWindowLongPtrW(h, GWL_EXSTYLE, new);
            }
        }
    }

    fn post_field_mouse(&self, mouse: PinnedMouse) {
        self.sink.post(PlatformEvent::Ui {
            event: UiEvent::FieldMouse { mouse },
            at: haven_api::Clock::now(&*self.shared.clock),
        });
    }

    fn post_panel_moved(&self, x: i32, y: i32) {
        self.sink.post(PlatformEvent::Ui {
            event: UiEvent::PanelMoved {
                pos: Point::new(x as f32, y as f32),
            },
            at: haven_api::Clock::now(&*self.shared.clock),
        });
    }

    fn post_panel_focus(&self) {
        self.sink.post(PlatformEvent::Ui {
            event: UiEvent::PanelFocus,
            at: haven_api::Clock::now(&*self.shared.clock),
        });
    }

    fn move_panel_to(&mut self, nx: i32, ny: i32) {
        let s = &mut self.slots[SLOT_PANEL];
        if (s.x, s.y) == (nx, ny) {
            return;
        }
        s.x = nx;
        s.y = ny;
        let hwnd = s.hwnd();
        self.panel_dragged = true;
        // SAFETY: moves our own window without resizing, reordering, or activating it.
        unsafe {
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                nx,
                ny,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.publish_panel();
        self.post_panel_moved(nx, ny);
    }

    fn post_hover(&self, inside: bool) {
        self.sink.post(PlatformEvent::Ui {
            event: UiEvent::PanelHover { inside },
            at: haven_api::Clock::now(&*self.shared.clock),
        });
    }

    fn set_panel_cursor(&self, hwnd: HWND) {
        let mut pt = POINT { x: 0, y: 0 };
        // SAFETY: plain cursor query and stock cursor load.
        unsafe {
            GetCursorPos(&raw mut pt);
            ScreenToClient(hwnd, &raw mut pt);
            let id = if !matches!(self.press, Press::Dragging { .. })
                && hit_test(&self.regions, pt.x as f32, pt.y as f32)
                    .is_some_and(|r| r.button == "haven:field")
            {
                IDC_IBEAM
            } else {
                IDC_ARROW
            };
            SetCursor(LoadCursorW(ptr::null_mut(), id));
        }
    }

    /// Polls cursor position and button state while dragging text or moving the NOACTIVATE panel.
    fn poll_press(&mut self) {
        if self.press == Press::None {
            return;
        }
        let s = &self.slots[SLOT_PANEL];
        if !s.visible {
            self.press = Press::None;
            return;
        }
        // SAFETY: plain cursor and key state queries.
        let (down, pt) = unsafe {
            let mut pt: POINT = std::mem::zeroed();
            let ok = GetCursorPos(&raw mut pt) != 0;
            (GetAsyncKeyState(i32::from(VK_LBUTTON)) < 0, ok.then_some(pt))
        };
        match self.press {
            Press::None => {}
            Press::Text { last_pt, last_edge } => {
                if !down {
                    self.press = Press::None;
                    return;
                }
                let Some(pt) = pt else { return };
                let (x, y) = (pt.x - s.x, pt.y - s.y);
                let now = Instant::now();
                let outside = self
                    .regions
                    .iter()
                    .find(|r| r.button == "haven:field")
                    .is_some_and(|r| (x as f32) < r.rect.x || (x as f32) >= r.rect.right());
                if (x, y) != last_pt {
                    self.press = Press::Text {
                        last_pt: (x, y),
                        last_edge: if outside { now } else { last_edge },
                    };
                    self.post_field_mouse(PinnedMouse::TextDrag { x, y });
                } else if outside
                    && now.saturating_duration_since(last_edge) >= Duration::from_millis(EDGE_SCROLL_MS)
                {
                    self.press = Press::Text {
                        last_pt,
                        last_edge: now,
                    };
                    self.post_field_mouse(PinnedMouse::TextDrag { x, y });
                }
            }
            Press::PendingDrag {
                start_cursor,
                start_origin,
            } => {
                if !down {
                    self.press = Press::None;
                    self.post_panel_focus();
                    return;
                }
                let Some(pt) = pt else { return };
                let dx = pt.x - start_cursor.0;
                let dy = pt.y - start_cursor.1;
                if dx.abs() > DRAG_PX || dy.abs() > DRAG_PX {
                    self.press = Press::Dragging {
                        start_cursor,
                        start_origin,
                    };
                    self.move_panel_to(start_origin.0 + dx, start_origin.1 + dy);
                }
            }
            Press::Dragging {
                start_cursor,
                start_origin,
            } => {
                if !down {
                    self.press = Press::None;
                    let (x, y) = (self.slots[SLOT_PANEL].x, self.slots[SLOT_PANEL].y);
                    self.post_panel_moved(x, y);
                    return;
                }
                let Some(pt) = pt else { return };
                let dx = pt.x - start_cursor.0;
                let dy = pt.y - start_cursor.1;
                self.move_panel_to(start_origin.0 + dx, start_origin.1 + dy);
            }
        }
    }

    /// A card closes when the left button goes down outside of it (the click is not swallowed).
    fn poll_outside_click(&mut self) {
        let s = &self.slots[SLOT_PANEL];
        if !s.visible || !dismisses_on_outside_click(&self.regions) {
            self.button_was_down = false;
            return;
        }
        // SAFETY: plain queries; the point is written to a local.
        let (down, pt) = unsafe {
            let mut pt: POINT = std::mem::zeroed();
            let ok = GetCursorPos(&raw mut pt) != 0;
            (GetAsyncKeyState(i32::from(VK_LBUTTON)) < 0, ok.then_some(pt))
        };
        let edge = down && !self.button_was_down;
        self.button_was_down = down;
        let (Some(pt), true) = (pt, edge) else { return };
        let (w, h) = self.bufs()[SLOT_PANEL].as_ref().map_or((0, 0), |d| (d.w, d.h));
        let inside = pt.x >= s.x && pt.x < s.x + w && pt.y >= s.y && pt.y < s.y + h;
        if !inside && let Some(r) = self.regions.first() {
            self.sink.post(PlatformEvent::Ui {
                event: UiEvent::CardDismissed { card: r.card },
                at: haven_api::Clock::now(&*self.shared.clock),
            });
        }
    }

    fn any_visible(&self) -> bool {
        self.slots.iter().any(|s| s.visible)
    }

    fn reassert_all(&self) {
        for s in self.slots[..MAX_LEVELS].iter().chain(&self.slots[SLOT_PANEL..]) {
            if s.visible {
                assert_topmost(s.hwnd());
            }
        }
    }
}

pub(crate) fn clamp_dirty(d: &Rect, w: i32, h: i32) -> Option<RECT> {
    let r = RECT {
        left: (d.x.floor() as i32).clamp(0, w),
        top: (d.y.floor() as i32).clamp(0, h),
        right: (d.right().ceil() as i32).clamp(0, w),
        bottom: (d.bottom().ceil() as i32).clamp(0, h),
    };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

impl Handler for State {
    fn init(&mut self) -> PlatformResult<()> {
        self.class = register_class("HavenOverlay");
        self.ensure_window(0)?;
        self.ensure_window(1)?;
        self.ensure_window(SLOT_PANEL)?;
        Ok(())
    }

    fn message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_MOUSEACTIVATE => Some(MA_NOACTIVATE),
            WM_LBUTTONDOWN if hwnd as usize == self.slots[SLOT_PANEL].hwnd => {
                let (x, y) = client_point(lp);
                // SAFETY: plain key state query.
                let alt = unsafe { GetAsyncKeyState(i32::from(VK_MENU)) } < 0;
                let hit = hit_test(&self.regions, x as f32, y as f32);
                if alt && has_field_regions(&self.regions) {
                    let mut cur: POINT = unsafe { std::mem::zeroed() };
                    // SAFETY: `cur` is a valid out buffer.
                    if unsafe { GetCursorPos(&raw mut cur) } != 0 {
                        let s = &self.slots[SLOT_PANEL];
                        self.press = Press::PendingDrag {
                            start_cursor: (cur.x, cur.y),
                            start_origin: (s.x, s.y),
                        };
                    }
                } else if hit.is_some_and(|r| r.button == "haven:field") {
                    let now = Instant::now();
                    let (ms, dx, dy) = dblclick_metrics();
                    let clicks = self.clicks.click((x, y), now, ms, dx, dy);
                    let shift = wp & MK_SHIFT != 0;
                    self.press = Press::Text {
                        last_pt: (x, y),
                        last_edge: now,
                    };
                    self.post_field_mouse(PinnedMouse::TextDown { x, y, clicks, shift });
                } else if hit.is_none() && has_field_regions(&self.regions) {
                    let mut cur: POINT = unsafe { std::mem::zeroed() };
                    // SAFETY: `cur` is a valid out buffer.
                    if unsafe { GetCursorPos(&raw mut cur) } != 0 {
                        let s = &self.slots[SLOT_PANEL];
                        self.press = Press::PendingDrag {
                            start_cursor: (cur.x, cur.y),
                            start_origin: (s.x, s.y),
                        };
                    }
                }
                Some(0)
            }
            WM_LBUTTONUP if hwnd as usize == self.slots[SLOT_PANEL].hwnd => {
                match self.press {
                    Press::Text { .. } => {
                        self.press = Press::None;
                        return Some(0);
                    }
                    Press::PendingDrag { .. } => {
                        self.press = Press::None;
                        self.post_panel_focus();
                        return Some(0);
                    }
                    Press::Dragging { .. } => {
                        self.press = Press::None;
                        let (x, y) = (self.slots[SLOT_PANEL].x, self.slots[SLOT_PANEL].y);
                        self.post_panel_moved(x, y);
                        return Some(0);
                    }
                    Press::None => {}
                }
                let (x, y) = client_point(lp);
                if let Some(r) = hit_test(&self.regions, x as f32, y as f32) {
                    let event = match r.button.strip_prefix("haven:row:").and_then(|i| i.parse().ok()) {
                        Some(index) => UiEvent::RowClick {
                            index,
                            action: RowAction::from_mods(wp & MK_SHIFT != 0, wp & MK_CONTROL != 0),
                        },
                        None => UiEvent::CardButton {
                            card: r.card,
                            button: r.button.clone(),
                        },
                    };
                    self.sink.post(PlatformEvent::Ui {
                        event,
                        at: haven_api::Clock::now(&*self.shared.clock),
                    });
                }
                Some(0)
            }
            WM_MOUSEWHEEL
                if hwnd as usize == self.slots[SLOT_PANEL].hwnd
                    && self.regions.iter().any(|r| r.button.starts_with("haven:row:")) =>
            {
                let lines = wheel_lines(((wp >> 16) & 0xFFFF) as u16 as i16);
                if lines != 0 {
                    self.sink.post(PlatformEvent::ListScroll {
                        lines,
                        at: haven_api::Clock::now(&*self.shared.clock),
                    });
                }
                Some(0)
            }
            WM_MOUSEMOVE if hwnd as usize == self.slots[SLOT_PANEL].hwnd && !self.hovering => {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: asks for one WM_MOUSELEAVE of our own window.
                unsafe { TrackMouseEvent(&raw mut t) };
                self.hovering = true;
                self.post_hover(true);
                None
            }
            WM_MOUSELEAVE if hwnd as usize == self.slots[SLOT_PANEL].hwnd => {
                self.hovering = false;
                self.post_hover(false);
                Some(0)
            }
            WM_SETCURSOR
                if hwnd as usize == self.slots[SLOT_PANEL].hwnd
                    && (lp & 0xFFFF) as u32 == HTCLIENT =>
            {
                self.set_panel_cursor(hwnd);
                Some(1)
            }
            _ => None,
        }
    }

    fn tick_ms(&self) -> Option<u32> {
        self.any_visible()
            .then_some(if self.fighting { FIGHT_MS } else { REASSERT_MS })
    }

    fn tick(&mut self) {
        self.poll_press();
        self.poll_outside_click();
        let Some(m) = self.monitor else { return };
        // SAFETY: plain queries on the foreground window, rectangle written to a local.
        let (fg, topmost, covers) = unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                return;
            }
            let topmost = GetWindowLongPtrW(fg, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
            let mut r: RECT = std::mem::zeroed();
            let ok = topmost && GetWindowRect(fg, &raw mut r) != 0;
            (
                fg,
                topmost,
                ok && r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom,
            )
        };
        let ours = self.slots.iter().any(|s| s.hwnd == fg as usize);
        self.fighting = !ours && is_topmost_fighter(topmost, covers);
        if self.fighting {
            self.reassert_all();
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        for s in &self.slots {
            if s.hwnd != 0 {
                // SAFETY: the window belongs to this thread.
                unsafe { DestroyWindow(s.hwnd()) };
            }
        }
    }
}

/// The overlay windows of the Windows backend.
pub struct WinOverlay {
    thread: LoopThread<State>,
    bufs: Bufs,
    sink: Arc<SinkCell>,
}

impl WinOverlay {
    /// Starts the overlay thread and pre-creates the hidden windows (levels 0 and 1, panel).
    pub fn new(shared: &Arc<Shared>) -> PlatformResult<Self> {
        let sink = Arc::new(SinkCell::default());
        let bufs: Bufs = Arc::new(Mutex::new(std::array::from_fn(|_| None)));
        let (b, s, sh) = (Arc::clone(&bufs), Arc::clone(&sink), Arc::clone(shared));
        let thread = LoopThread::spawn("haven-overlay", Arc::clone(&sink), shared.clock(), move || {
            State {
                slots: [Slot::default(); SLOTS],
                sizes: [None; SLOTS],
                wheel0: (0, 0, 0),
                work: Rect::default(),
                panel_anchor: None,
                panel_dragged: false,
                fighting: false,
                monitor: None,
                bufs: b,
                regions: Vec::new(),
                hovering: false,
                button_was_down: false,
                press: Press::None,
                clicks: ClickTracker::new(),
                sink: s,
                shared: sh,
                class: Vec::new(),
            }
        })?;
        Ok(Self { thread, bufs, sink })
    }

    /// Makes the panel hit-testable with these button areas (a card is shown), or click-through
    /// again with an empty list.
    pub fn set_panel_regions(&self, regions: Vec<HitRegion>) {
        let _ = self.thread.call(move |s| {
            s.set_panel_transparent(regions.is_empty());
            if regions.is_empty() {
                s.hovering = false;
            }
            s.regions = regions;
            s.publish_panel();
        });
    }
}

impl Overlay for WinOverlay {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.sink.set(sink);
    }

    fn show(&self, placement: &Placement) -> PlatformResult<()> {
        let p = placement.clone();
        self.thread.call(move |s| s.show(&p))?
    }

    fn hide(&self) {
        let _ = self.thread.call(State::hide);
    }

    fn with_buffer(
        &self,
        surface: Surface,
        draw: &mut dyn FnMut(PixelBuffer<'_>),
    ) -> PlatformResult<()> {
        let slot = slot_of(surface)?;
        let guard = self.bufs.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(d) = guard[slot].as_ref() else {
            return Err(PlatformError::new(
                "no_buffer",
                "the surface has no buffer yet (show the wheel first)",
            ));
        };
        let len = d.w as usize * d.h as usize * 4;
        // SAFETY: `bits` points to `w * h * 4` bytes owned by the DIB, which the lock keeps
        // alive and exclusive for the duration of `draw`.
        let data = unsafe { std::slice::from_raw_parts_mut(d.bits, len) };
        draw(PixelBuffer {
            width: d.w as u32,
            height: d.h as u32,
            stride: d.w as usize * 4,
            data,
        });
        Ok(())
    }

    fn commit(&self, surface: Surface, dirty: Option<Rect>, alpha: u8) -> PlatformResult<()> {
        let slot = slot_of(surface)?;
        self.thread.call(move |s| s.commit(slot, dirty, alpha))?
    }

    fn resize(&self, surface: Surface, width: u32, height: u32) -> PlatformResult<()> {
        let slot = slot_of(surface)?;
        let (w, h) = (
            i32::try_from(width).unwrap_or(i32::MAX),
            i32::try_from(height).unwrap_or(i32::MAX),
        );
        self.thread.call(move |s| s.resize(slot, w, h))?
    }

    fn show_panel(&self, work_area: Rect, anchor: Point) -> PlatformResult<()> {
        self.thread
            .call(move |s| s.show_panel(&work_area, (anchor.x, anchor.y)))?
    }

    fn hide_panel(&self) {
        let _ = self.thread.call(State::hide_panel);
    }

    fn set_card_regions(&self, card: RequestId, buttons: &[(String, Rect)]) {
        let regions = buttons
            .iter()
            .map(|(button, rect)| HitRegion {
                rect: *rect,
                card,
                button: button.clone(),
            })
            .collect();
        self.set_panel_regions(regions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_side_is_even_and_scales_with_radius() {
        assert_eq!(wheel_side(190.0 * 2.25) % 2, 0);
        assert!(wheel_side(100.0) >= 220);
        assert_eq!(wheel_side(0.0), 16);
        assert_eq!(wheel_side(-5.0), 16);
    }

    #[test]
    fn panel_keeps_the_probe_proportions() {
        let (w, h) = panel_size(945);
        assert_eq!((w, h), (945, 522));
    }

    #[test]
    fn fighter_needs_topmost_and_cover() {
        assert!(is_topmost_fighter(true, true));
        assert!(!is_topmost_fighter(true, false));
        assert!(!is_topmost_fighter(false, true));
    }

    #[test]
    fn dirty_rect_is_clamped_or_dropped() {
        let r = clamp_dirty(&Rect::new(-5.0, 10.2, 20.0, 5.5), 100, 100).unwrap();
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 10, 15, 16));
        assert!(clamp_dirty(&Rect::new(200.0, 0.0, 10.0, 10.0), 100, 100).is_none());
        assert!(clamp_dirty(&Rect::new(0.0, 0.0, 0.0, 10.0), 100, 100).is_none());
    }

    #[test]
    fn only_cards_close_on_an_outside_click() {
        let region = |button: &str| HitRegion {
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            card: RequestId(1),
            button: button.into(),
        };
        assert!(!dismisses_on_outside_click(&[]));
        assert!(dismisses_on_outside_click(&[region("a"), region("haven:close")]));
        assert!(!dismisses_on_outside_click(&[region("haven:open"), region("haven:close")]));
        // the field and its list never count as a card
        assert!(!dismisses_on_outside_click(&[region("haven:field"), region("haven:row:3")]));
        assert!(dismisses_on_outside_click(&[region("haven:pin"), region("haven:close")]));
    }

    #[test]
    fn wheel_notches_become_lines() {
        assert_eq!(wheel_lines(-120), 1);
        assert_eq!(wheel_lines(120), -1);
        assert_eq!(wheel_lines(-240), 2);
        assert_eq!(wheel_lines(30), -1);
        assert_eq!(wheel_lines(0), 0);
    }

    #[test]
    fn hit_test_prefers_the_topmost_region() {
        let a = HitRegion {
            rect: Rect::new(0.0, 0.0, 100.0, 50.0),
            card: RequestId(1),
            button: "a".into(),
        };
        let b = HitRegion {
            rect: Rect::new(10.0, 10.0, 20.0, 20.0),
            card: RequestId(1),
            button: "b".into(),
        };
        let all = [a, b];
        assert_eq!(hit_test(&all, 15.0, 15.0).unwrap().button, "b");
        assert_eq!(hit_test(&all, 60.0, 15.0).unwrap().button, "a");
        assert!(hit_test(&all, 120.0, 15.0).is_none());
    }

    #[test]
    fn click_tracker_cycles_and_resets_on_time_or_distance() {
        let mut ct = ClickTracker::new();
        let t0 = Instant::now();
        assert_eq!(ct.click((10, 10), t0, 500, 4, 4), 1);
        assert_eq!(ct.click((12, 11), t0 + Duration::from_millis(100), 500, 4, 4), 2);
        assert_eq!(ct.click((11, 10), t0 + Duration::from_millis(200), 500, 4, 4), 3);
        assert_eq!(ct.click((11, 10), t0 + Duration::from_millis(300), 500, 4, 4), 1);
        // Too far resets to 1
        assert_eq!(ct.click((30, 10), t0 + Duration::from_millis(350), 500, 4, 4), 1);
        // Too slow resets to 1
        assert_eq!(ct.click((30, 10), t0 + Duration::from_millis(900), 500, 4, 4), 1);
    }

    #[test]
    fn dragged_panel_keeps_unclamped_position_and_syncs_shared_panel_rect() {
        let shared = Shared::new();
        let sink = Arc::new(SinkCell::default());
        let bufs: Bufs = Arc::new(Mutex::new(std::array::from_fn(|_| None)));
        bufs.lock().unwrap()[SLOT_PANEL] = Dib::new(560, 120);
        let mut st = State {
            slots: [Slot::default(); SLOTS],
            sizes: [None; SLOTS],
            wheel0: (700, 300, 300),
            work: Rect::new(0.0, 0.0, 1920.0, 1040.0),
            panel_anchor: None,
            panel_dragged: false,
            fighting: false,
            monitor: None,
            bufs,
            regions: vec![HitRegion {
                rect: Rect::new(16.0, 14.0, 490.0, 24.0),
                card: RequestId(0),
                button: "haven:field".into(),
            }],
            hovering: false,
            button_was_down: false,
            press: Press::None,
            clicks: ClickTracker::new(),
            sink,
            shared: Arc::clone(&shared),
            class: Vec::new(),
        };
        st.slots[SLOT_PANEL].visible = true;
        assert!(has_field_regions(&st.regions));

        // Simulate a drag onto a second monitor (negative x) and verify shared.panel_rect updates.
        st.slots[SLOT_PANEL].x = -800;
        st.slots[SLOT_PANEL].y = 200;
        st.panel_dragged = true;
        st.publish_panel();
        assert!(shared.panel_has(-800, 200));
        assert!(shared.panel_has(-241, 319));
        assert!(!shared.panel_has(-240, 200));

        // Subsequent buffer resize while dragged keeps (-800, 200) and updates shared.panel_rect.
        st.bufs()[SLOT_PANEL] = Dib::new(560, 300);
        assert!(st.panel_dragged);
        st.publish_panel();
        assert_eq!((st.slots[SLOT_PANEL].x, st.slots[SLOT_PANEL].y), (-800, 200));
        assert!(shared.panel_has(-800, 499));
        assert!(!shared.panel_has(-800, 500));

        // Unclamped show_panel (empty work rect) places at exact coordinates on the second monitor.
        st.work = Rect::default();
        st.panel_anchor = Some((-800.0 + 280.0, 150.0 + 150.0));
        st.layout_panel();
        assert_eq!((st.slots[SLOT_PANEL].x, st.slots[SLOT_PANEL].y), (-800, 150));
        assert!(shared.panel_has(-800, 150));
        assert!(shared.panel_has(-241, 449));
    }
}

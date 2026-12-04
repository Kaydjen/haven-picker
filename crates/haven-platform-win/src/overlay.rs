//! `Overlay`: pre-created layered windows (wheel per level, panel, veil), all owned by one
//! render-side thread. Pixels live in DIB sections the renderer draws into through
//! `with_buffer`; `commit` hands them to the OS with `UpdateLayeredWindowIndirect`.

use std::ffi::c_void;
use std::ptr;
use std::sync::{Arc, Mutex, PoisonError};

use haven_api::{
    OPEN_BUTTON, Overlay, PixelBuffer, Placement, PlatformError, PlatformEvent, PlatformResult,
    Point, Rect, RequestId, Sink, Surface, UiEvent,
};
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP,
    HDC, HGDIOBJ, ReleaseDC, SelectObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_LBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW,
    GetCursorPos, GetWindowRect, HWND_TOPMOST, LWA_ALPHA, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowPos, ULW_ALPHA, UPDATELAYEREDWINDOWINFO, UpdateLayeredWindowIndirect, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::host::{
    Handler, LoopThread, register_class, register_class_with_brush,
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
/// Veil colour `(6, 7, 9)` as a `COLORREF` (0x00BBGGRR).
const VEIL_COLOR: u32 = 0x0009_0706;
const MA_NOACTIVATE: isize = 3;
const DWMWA_CLOAK: u32 = 13;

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
    !regions.is_empty() && regions.iter().all(|r| r.button != OPEN_BUTTON)
}

/// The region under a client point, last one wins (drawn on top).
pub fn hit_test(regions: &[HitRegion], x: f32, y: f32) -> Option<&HitRegion> {
    regions
        .iter()
        .rev()
        .find(|r| x >= r.rect.x && x < r.rect.right() && y >= r.rect.y && y < r.rect.bottom())
}

struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

// SAFETY: a DIB section is process memory plus GDI handles that are valid on any thread; every
// access goes through the `Mutex` that owns the `Dib`.
unsafe impl Send for Dib {}

impl Dib {
    fn new(w: i32, h: i32) -> Option<Self> {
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
    veil: Slot,
    veil_alpha: u8,
    /// The last tick found a topmost window over the whole monitor.
    fighting: bool,
    monitor: Option<RECT>,
    bufs: Bufs,
    regions: Vec<HitRegion>,
    /// `TrackMouseEvent` is armed: the pointer is over the panel.
    hovering: bool,
    /// The left button was down at the last tick (for the edge).
    button_was_down: bool,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
    class: Vec<u16>,
    veil_class: Vec<u16>,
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

fn cloak(h: HWND, on: bool) {
    let v: i32 = i32::from(on);
    // SAFETY: the attribute value is a 4-byte BOOL as the call expects.
    unsafe { DwmSetWindowAttribute(h, DWMWA_CLOAK, (&raw const v).cast(), 4) };
}

fn assert_topmost(h: HWND) {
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

fn hide_window(h: HWND) {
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
            self.prepare_panel(side)?;
        }
        self.apply_veil();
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

    /// Puts the panel below the wheel (above when there is no room), or around its anchor when
    /// it is shown alone.
    fn layout_panel(&mut self) {
        let Some((pw, ph)) = self.bufs()[SLOT_PANEL].as_ref().map(|d| (d.w, d.h)) else {
            return;
        };
        let work = self.work;
        let (lo_x, hi_x) = (work.x as i32, (work.right() as i32 - pw).max(work.x as i32));
        let (lo_y, hi_y) = (work.y as i32, (work.bottom() as i32 - ph).max(work.y as i32));
        let (px, py) = if let Some((ax, ay)) = self.panel_anchor {
            (
                (ax as i32 - pw / 2).clamp(lo_x, hi_x),
                (ay as i32 - ph / 2).clamp(lo_y, hi_y),
            )
        } else {
            let (x, y, side) = self.wheel0;
            let below = y + side;
            let py = if below + ph <= work.bottom() as i32 {
                below
            } else {
                (y - ph).max(lo_y)
            };
            (x.clamp(lo_x, hi_x), py)
        };
        let s = &mut self.slots[SLOT_PANEL];
        s.x = px;
        s.y = py;
        if s.visible {
            place_window(s.hwnd(), px, py, pw, ph, false);
        }
    }

    fn resize(&mut self, slot: usize, w: i32, h: i32) -> PlatformResult<()> {
        let (w, h) = (w.max(1), h.max(1));
        self.sizes[slot] = Some((w, h));
        self.ensure_window(slot)?;
        self.ensure_dib(slot, w, h)?;
        if slot == SLOT_PANEL {
            // The old frame no longer fits: the next commit is a full one.
            self.slots[slot].committed = false;
            self.layout_panel();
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
        if self.veil.hwnd != 0 {
            hide_window(self.veil.hwnd());
        }
        self.veil.visible = false;
        self.veil_alpha = 0;
        self.fighting = false;
        self.regions.clear();
        self.panel_anchor = None;
        self.set_panel_transparent(true);
    }

    fn set_veil(&mut self, alpha: u8) -> PlatformResult<()> {
        if alpha == 0 && self.veil.hwnd == 0 {
            // No veil wanted and none made: nothing to create, show or hide.
            self.veil_alpha = 0;
            return Ok(());
        }
        if self.veil.hwnd == 0 {
            self.veil.hwnd = create_window(&self.veil_class, true)? as usize;
        }
        self.veil_alpha = alpha;
        if alpha == 0 {
            if self.veil.visible {
                hide_window(self.veil.hwnd());
                self.veil.visible = false;
            }
        } else {
            self.apply_veil();
        }
        Ok(())
    }

    /// Shows the veil over the monitor of the wheel when it is wanted and the monitor is known.
    fn apply_veil(&mut self) {
        let (Some(m), true) = (self.monitor, self.veil_alpha > 0) else {
            return;
        };
        if self.veil.hwnd == 0 {
            return;
        }
        let h = self.veil.hwnd();
        // SAFETY: sets the whole-window opacity of our own layered window.
        unsafe { SetLayeredWindowAttributes(h, 0 as COLORREF, self.veil_alpha, LWA_ALPHA) };
        place_window(h, m.left, m.top, m.right - m.left, m.bottom - m.top, !self.veil.visible);
        self.veil.visible = true;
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

    fn post_hover(&self, inside: bool) {
        self.sink.post(PlatformEvent::Ui {
            event: UiEvent::PanelHover { inside },
            at: haven_api::Clock::now(&*self.shared.clock),
        });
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
        if self.veil.visible {
            assert_topmost(self.veil.hwnd());
        }
        for s in self.slots[..MAX_LEVELS].iter().chain(&self.slots[SLOT_PANEL..]) {
            if s.visible {
                assert_topmost(s.hwnd());
            }
        }
    }
}

fn clamp_dirty(d: &Rect, w: i32, h: i32) -> Option<RECT> {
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
        // SAFETY: a plain solid brush that the class keeps for the life of the process.
        let brush = unsafe { CreateSolidBrush(VEIL_COLOR) };
        self.veil_class = register_class_with_brush("HavenVeil", brush);
        self.ensure_window(0)?;
        self.ensure_window(1)?;
        self.ensure_window(SLOT_PANEL)?;
        self.veil.hwnd = create_window(&self.veil_class, true)? as usize;
        Ok(())
    }

    fn message(&mut self, hwnd: HWND, msg: u32, _wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_MOUSEACTIVATE => Some(MA_NOACTIVATE),
            WM_LBUTTONUP if hwnd as usize == self.slots[SLOT_PANEL].hwnd => {
                let x = f32::from((lp & 0xFFFF) as i16);
                let y = f32::from(((lp >> 16) & 0xFFFF) as i16);
                if let Some(r) = hit_test(&self.regions, x, y) {
                    self.sink.post(PlatformEvent::Ui {
                        event: UiEvent::CardButton {
                            card: r.card,
                            button: r.button.clone(),
                        },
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
            _ => None,
        }
    }

    fn tick_ms(&self) -> Option<u32> {
        self.any_visible()
            .then_some(if self.fighting { FIGHT_MS } else { REASSERT_MS })
    }

    fn tick(&mut self) {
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
        for s in self.slots.iter().chain(std::iter::once(&self.veil)) {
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
    /// Starts the overlay thread and pre-creates the hidden windows (levels 0 and 1, panel,
    /// veil).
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
                veil: Slot::default(),
                veil_alpha: 0,
                fighting: false,
                monitor: None,
                bufs: b,
                regions: Vec::new(),
                hovering: false,
                button_was_down: false,
                sink: s,
                shared: sh,
                class: Vec::new(),
                veil_class: Vec::new(),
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

    fn set_veil(&self, alpha: u8) {
        let _ = self.thread.call(move |s| s.set_veil(alpha));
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
}

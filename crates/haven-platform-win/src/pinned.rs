//! `PinnedWindows`: one small topmost layered window per pinned field, all on one thread with
//! its own message loop. The windows take the keyboard when clicked (they are not NOACTIVATE);
//! keys and text typed in them go to the core as `PinnedEvent::Key`, the mouse is handled here
//! (drag, pin button) or reported as raw points for the render side (text selection).

use std::collections::HashMap;
use std::ptr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use haven_api::{
    FieldId, Key, KeyCode, KeyName, Mods, PinnedEvent, PinnedMouse, PinnedRegions, PinnedWindows,
    PixelBuffer, PlatformError, PlatformEvent, PlatformResult, Point, Rect, Sink, UiEvent,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, GetDC, MONITOR_DEFAULTTONEAREST, MonitorFromWindow,
    ReleaseDC, ScreenToClient,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ActivateKeyboardLayout, GetKeyState, GetKeyboardLayout, ReleaseCapture, SetCapture, TME_LEAVE,
    TRACKMOUSEEVENT, TrackMouseEvent, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetCursorPos, GetForegroundWindow, GetWindowRect,
    GetWindowThreadProcessId, HTCLIENT, HWND_TOPMOST, IDC_ARROW, IDC_IBEAM, IsWindow, LoadCursorW,
    SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetCursor,
    SetForegroundWindow, SetWindowPos, ULW_ALPHA, UPDATELAYEREDWINDOWINFO,
    UpdateLayeredWindowIndirect, WA_INACTIVE, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CHAR,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_SETCURSOR, WM_SYSCHAR,
    WM_SYSKEYDOWN, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::displays::monitor_info;
use crate::host::{Handler, LoopThread, register_class};
use crate::keymap::classify_vk;
use crate::overlay::{
    ClickTracker, Dib, EDGE_SCROLL_MS, assert_topmost, clamp_dirty, cloak, dblclick_metrics,
};
use crate::shared::Shared;
use crate::util::{SinkCell, last_error};

/// TOPMOST re-assert period.
const REASSERT_MS: u32 = 250;
/// A press that moves further than this many pixels drags the window.
const DRAG_PX: i32 = 4;
/// `WM_MOUSELEAVE` (the binding crate does not export it).
const WM_MOUSELEAVE: u32 = 0x02A3;
const VK_F4: u32 = 0x73;

/// What the left button is doing now.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    None,
    /// Down on the pin button.
    Pin,
    /// Down on the text: the render side selects.
    Text,
    /// Down elsewhere (or Alt+down): a drag when it moves, a click at the end of the text when
    /// it does not (`click` = false for Alt: no click).
    Pending { click: bool },
    Dragging,
}

struct Win {
    hwnd: usize,
    regions: PinnedRegions,
    press: Press,
    /// Cursor and window position (screen) at the press.
    press_cursor: (i32, i32),
    press_origin: (i32, i32),
    pin_hover: bool,
    tracking: bool,
    /// The first commit uncloaks the window.
    cloaked: bool,
    committed: bool,
    /// A high surrogate waits for its low half.
    high: Option<u16>,
    /// The window has the keyboard (the last `Focus` posted).
    active: bool,
    /// Multi-click tracker for the text area.
    clicks: ClickTracker,
    /// Last edge auto-scroll tick while dragging text outside the view.
    last_edge: Instant,
}

type Bufs = Arc<Mutex<HashMap<u64, Dib>>>;

struct State {
    wins: HashMap<u64, Win>,
    bufs: Bufs,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
    class: Vec<u16>,
    hidden: bool,
    /// The last foreground window that is not one of ours.
    foreign: usize,
}

// SAFETY: the window handles are stored as integers and used on the adapter thread only; the
// DIBs are guarded by their mutex.
unsafe impl Send for State {}

fn create_window(class: &[u16], x: i32, y: i32, w: i32, h: i32) -> PlatformResult<HWND> {
    // SAFETY: class is registered and NUL-terminated; no creation parameters.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            ptr::null_mut(),
            ptr::null_mut(),
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        Err(last_error("CreateWindowExW (pinned field)"))
    } else {
        Ok(hwnd)
    }
}

fn mods_now() -> Mods {
    // SAFETY: plain key state reads of the calling thread's input state.
    let down = |vk: u16| unsafe { GetKeyState(i32::from(vk)) } < 0;
    Mods {
        shift: down(VK_SHIFT),
        ctrl: down(VK_CONTROL),
        alt: down(VK_MENU),
        win: down(VK_LWIN) || down(VK_RWIN),
    }
}

fn lo_i16(v: LPARAM) -> i32 {
    i32::from((v & 0xFFFF) as u16 as i16)
}

fn hi_i16(v: LPARAM) -> i32 {
    i32::from(((v >> 16) & 0xFFFF) as u16 as i16)
}

fn inside(r: &Rect, x: i32, y: i32) -> bool {
    let (x, y) = (x as f32, y as f32);
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

fn cursor_pos() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: `p` is a valid out buffer.
    unsafe { GetCursorPos(&raw mut p) };
    (p.x, p.y)
}

fn window_origin(h: HWND) -> (i32, i32) {
    let mut r = windows_sys::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `r` is a valid out buffer; the handle is our window.
    unsafe { GetWindowRect(h, &raw mut r) };
    (r.left, r.top)
}

impl State {
    fn id_of(&self, hwnd: HWND) -> Option<u64> {
        let h = hwnd as usize;
        self.wins.iter().find(|(_, w)| w.hwnd == h).map(|(k, _)| *k)
    }

    fn is_ours(&self, hwnd: HWND) -> bool {
        self.id_of(hwnd).is_some()
    }

    fn post(&self, event: PlatformEvent) {
        self.sink.post(event);
    }

    fn pinned(&self, id: u64, event: PinnedEvent) {
        self.post(PlatformEvent::Pinned {
            id: FieldId(id),
            event,
            at: self.shared.clock().now(),
        });
    }

    fn mouse(&self, id: u64, mouse: PinnedMouse) {
        self.post(PlatformEvent::Ui {
            event: UiEvent::PinnedMouse {
                id: FieldId(id),
                mouse,
            },
            at: self.shared.clock().now(),
        });
    }

    /// Notes the window that has the keyboard when it is not one of ours.
    fn note_foreign(&mut self) {
        // SAFETY: plain query.
        let fg = unsafe { GetForegroundWindow() };
        if !fg.is_null() && !self.is_ours(fg) {
            self.foreign = fg as usize;
        }
    }

    fn create(&mut self, id: u64, pos: Point, w: i32, h: i32) -> PlatformResult<()> {
        let (x, y) = (pos.x.round() as i32, pos.y.round() as i32);
        if let Some(win) = self.wins.get(&id) {
            let hwnd = win.hwnd as HWND;
            self.resize(id, w, h)?;
            // SAFETY: moves our own window without activating it.
            unsafe { SetWindowPos(hwnd, ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
            return Ok(());
        }
        let dib = Dib::new(w, h)
            .ok_or_else(|| PlatformError::new("os_error", "cannot create the pixel buffer"))?;
        let hwnd = create_window(&self.class, x, y, w, h)?;
        self.bufs.lock().unwrap_or_else(PoisonError::into_inner).insert(id, dib);
        // Hidden from the compositor until the first picture is in.
        cloak(hwnd, true);
        // SAFETY: shows our own window topmost without activating it.
        unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | if self.hidden { SWP_HIDEWINDOW } else { SWP_SHOWWINDOW },
            );
        }
        self.wins.insert(
            id,
            Win {
                hwnd: hwnd as usize,
                regions: PinnedRegions::default(),
                press: Press::None,
                press_cursor: (0, 0),
                press_origin: (0, 0),
                pin_hover: false,
                tracking: false,
                cloaked: true,
                committed: false,
                high: None,
                active: false,
                clicks: ClickTracker::new(),
                last_edge: Instant::now(),
            },
        );
        Ok(())
    }

    fn resize(&mut self, id: u64, w: i32, h: i32) -> PlatformResult<()> {
        let Some(win) = self.wins.get_mut(&id) else {
            return Err(PlatformError::new("no_window", "no such pinned window"));
        };
        {
            let mut bufs = self.bufs.lock().unwrap_or_else(PoisonError::into_inner);
            if bufs.get(&id).is_some_and(|d| d.w == w && d.h == h) {
                return Ok(());
            }
            bufs.insert(
                id,
                Dib::new(w, h)
                    .ok_or_else(|| PlatformError::new("os_error", "cannot create the pixel buffer"))?,
            );
        }
        win.committed = false;
        // SAFETY: resizes our own window without moving or activating it.
        unsafe {
            SetWindowPos(
                win.hwnd as HWND,
                ptr::null_mut(),
                0,
                0,
                w,
                h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        Ok(())
    }

    fn destroy(&mut self, id: u64) {
        if let Some(w) = self.wins.remove(&id) {
            // SAFETY: destroys our own window on its thread.
            unsafe { DestroyWindow(w.hwnd as HWND) };
        }
        self.bufs.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
    }

    fn commit(&mut self, id: u64, dirty: Option<Rect>) -> PlatformResult<()> {
        let Some(win) = self.wins.get_mut(&id) else {
            return Err(PlatformError::new("no_window", "no such pinned window"));
        };
        let hwnd = win.hwnd as HWND;
        let bufs = self.bufs.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(dib) = bufs.get(&id) else {
            return Err(PlatformError::new("no_buffer", "the window has no buffer"));
        };
        let (x, y) = window_origin(hwnd);
        let pt = POINT { x, y };
        let size = SIZE { cx: dib.w, cy: dib.h };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let rect = dirty.filter(|_| win.committed).and_then(|d| clamp_dirty(&d, dib.w, dib.h));
        // SAFETY: every pointer in the struct outlives the call; the DC belongs to the DIB that
        // the lock keeps alive.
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
            let r = UpdateLayeredWindowIndirect(hwnd, &raw const info);
            ReleaseDC(ptr::null_mut(), screen);
            r
        };
        drop(bufs);
        if ok == 0 {
            return Err(last_error("UpdateLayeredWindowIndirect (pinned field)"));
        }
        win.committed = true;
        if win.cloaked {
            cloak(hwnd, false);
            win.cloaked = false;
        }
        Ok(())
    }

    fn focus(&mut self, id: u64) {
        let Some(win) = self.wins.get(&id) else { return };
        let hwnd = win.hwnd as HWND;
        self.note_foreign();
        self.adopt_layout();
        // SAFETY: asks for the foreground for our own window; no key is injected.
        unsafe { SetForegroundWindow(hwnd) };
        self.sync_focus();
    }

    /// Posts `Focus` for the windows whose state differs from the foreground. The activation
    /// messages of a call made from a job arrive while the handler is borrowed and are lost,
    /// so the jobs check by hand.
    fn sync_focus(&mut self) {
        // SAFETY: plain query.
        let fg = unsafe { GetForegroundWindow() } as usize;
        let changes: Vec<(u64, bool)> = self
            .wins
            .iter()
            .filter(|(_, w)| w.active != (w.hwnd == fg))
            .map(|(k, w)| (*k, w.hwnd == fg))
            .collect();
        for (id, on) in changes {
            self.set_active(id, on);
        }
    }

    fn set_active(&mut self, id: u64, on: bool) {
        let Some(w) = self.wins.get_mut(&id) else { return };
        if w.active != on {
            w.active = on;
            self.pinned(id, PinnedEvent::Focus(on));
        }
    }

    /// Types with the layout of the window the user came from.
    fn adopt_layout(&self) {
        if self.foreign == 0 {
            return;
        }
        // SAFETY: queries a window's thread layout and switches this thread's layout.
        unsafe {
            let tid = GetWindowThreadProcessId(self.foreign as HWND, ptr::null_mut());
            let hkl = GetKeyboardLayout(tid);
            if !hkl.is_null() {
                ActivateKeyboardLayout(hkl, 0);
            }
        }
    }

    fn return_focus(&mut self) {
        let h = self.foreign as HWND;
        // SAFETY: plain queries and a foreground request for a window of another program.
        unsafe {
            if self.foreign != 0 && IsWindow(h) != 0 {
                SetForegroundWindow(h);
            }
        }
        self.sync_focus();
    }

    fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
        for w in self.wins.values() {
            // SAFETY: shows or hides our own windows without activating them.
            unsafe {
                SetWindowPos(
                    w.hwnd as HWND,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE
                        | SWP_NOSIZE
                        | SWP_NOMOVE
                        | if hidden { SWP_HIDEWINDOW } else { SWP_SHOWWINDOW },
                );
            }
        }
    }

    fn monitor_name(hwnd: HWND) -> String {
        // SAFETY: plain query of the monitor of our own window.
        let m = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        monitor_info(m).map_or_else(String::new, |i| i.id.0.to_string())
    }

    // ---- window messages ----

    fn key_down(&mut self, id: u64, wp: WPARAM, lp: LPARAM) {
        let vk = wp as u32;
        let mods = mods_now();
        let name = classify_vk(vk);
        let letter = (0x41..=0x5A).contains(&vk) && mods.ctrl && !mods.alt;
        let key = match name {
            KeyName::Printable if letter => KeyName::Letter(char::from(vk as u8).to_ascii_lowercase()),
            // Plain printable keys arrive as text (`WM_CHAR`).
            KeyName::Modifier | KeyName::Other | KeyName::Printable => return,
            n => n,
        };
        self.pinned(
            id,
            PinnedEvent::Key(Key::Code(KeyCode {
                name: key,
                vk,
                scan: ((lp >> 16) & 0xFF) as u32,
                mods,
                repeat: (lp >> 30) & 1 == 1,
            })),
        );
    }

    fn char_in(&mut self, id: u64, wp: WPARAM) {
        let unit = wp as u16;
        let Some(win) = self.wins.get_mut(&id) else { return };
        let text = if (0xD800..0xDC00).contains(&unit) {
            win.high = Some(unit);
            return;
        } else if (0xDC00..0xE000).contains(&unit) {
            let Some(high) = win.high.take() else { return };
            String::from_utf16_lossy(&[high, unit])
        } else {
            win.high = None;
            if unit < 0x20 || unit == 0x7F {
                return;
            }
            String::from_utf16_lossy(&[unit])
        };
        self.pinned(id, PinnedEvent::Key(Key::Text(text)));
    }

    fn button_down(&mut self, id: u64, hwnd: HWND, lp: LPARAM) {
        let (x, y) = (lo_i16(lp), hi_i16(lp));
        let mods = mods_now();
        let alt = mods.alt;
        let shift = mods.shift;
        let origin = window_origin(hwnd);
        let cursor = cursor_pos();
        let Some(win) = self.wins.get_mut(&id) else { return };
        win.press_cursor = cursor;
        win.press_origin = origin;
        win.press = if alt {
            Press::Pending { click: false }
        } else if win.regions.pin.is_some_and(|r| inside(&r, x, y)) {
            Press::Pin
        } else if win.regions.text.is_some_and(|r| inside(&r, x, y)) {
            Press::Text
        } else {
            Press::Pending { click: true }
        };
        let press = win.press;
        let clicks = if press == Press::Text {
            let now = Instant::now();
            let (ms, dx, dy) = dblclick_metrics();
            win.last_edge = now;
            win.clicks.click((x, y), now, ms, dx, dy)
        } else {
            1
        };
        // SAFETY: captures the mouse for our own window until the button goes up.
        unsafe { SetCapture(hwnd) };
        if press == Press::Text {
            self.mouse(id, PinnedMouse::TextDown { x, y, clicks, shift });
        }
    }

    fn mouse_move(&mut self, id: u64, hwnd: HWND, lp: LPARAM) {
        let (x, y) = (lo_i16(lp), hi_i16(lp));
        let cursor = cursor_pos();
        let Some(win) = self.wins.get_mut(&id) else { return };
        if !win.tracking {
            win.tracking = true;
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: asks for a leave message for our own window.
            unsafe { TrackMouseEvent(&raw mut t) };
        }
        let over_pin = win.regions.pin.is_some_and(|r| inside(&r, x, y));
        let hover_changed = over_pin != win.pin_hover;
        win.pin_hover = over_pin;
        let press = win.press;
        let moved = (cursor.0 - win.press_cursor.0, cursor.1 - win.press_cursor.1);
        let origin = win.press_origin;
        let mut event = None;
        match press {
            Press::Text => event = Some(PinnedMouse::TextDrag { x, y }),
            Press::Pending { .. } if moved.0.abs() > DRAG_PX || moved.1.abs() > DRAG_PX => {
                win.press = Press::Dragging;
                event = Some(PinnedMouse::Drag(true));
            }
            _ => {}
        }
        let dragging = win.press == Press::Dragging;
        if dragging {
            // SAFETY: moves our own window without activating it.
            unsafe {
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    origin.0 + moved.0,
                    origin.1 + moved.1,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        if hover_changed {
            self.mouse(id, PinnedMouse::PinHover(over_pin));
        }
        if let Some(e) = event {
            self.mouse(id, e);
        }
    }

    fn button_up(&mut self, id: u64, lp: LPARAM) {
        let (x, y) = (lo_i16(lp), hi_i16(lp));
        let Some(win) = self.wins.get_mut(&id) else { return };
        let press = std::mem::replace(&mut win.press, Press::None);
        let hwnd = win.hwnd as HWND;
        let over_pin = win.regions.pin.is_some_and(|r| inside(&r, x, y));
        // SAFETY: releases our own capture.
        unsafe { ReleaseCapture() };
        match press {
            Press::Pin if over_pin => self.pinned(id, PinnedEvent::Unpin),
            Press::Pending { click: true } => self.mouse(id, PinnedMouse::EndClick),
            Press::Dragging => {
                let (px, py) = window_origin(hwnd);
                self.mouse(id, PinnedMouse::Drag(false));
                self.pinned(
                    id,
                    PinnedEvent::Moved {
                        pos: Point::new(px as f32, py as f32),
                        monitor: Self::monitor_name(hwnd),
                    },
                );
            }
            _ => {}
        }
    }

    fn set_cursor(&self, id: u64, hwnd: HWND) {
        let mut p = POINT { x: 0, y: 0 };
        // SAFETY: plain cursor queries and a stock cursor.
        unsafe {
            GetCursorPos(&raw mut p);
            ScreenToClient(hwnd, &raw mut p);
            let over_text = self
                .wins
                .get(&id)
                .and_then(|w| w.regions.text)
                .is_some_and(|r| inside(&r, p.x, p.y));
            let over_pin = self
                .wins
                .get(&id)
                .and_then(|w| w.regions.pin)
                .is_some_and(|r| inside(&r, p.x, p.y));
            let cur = LoadCursorW(
                ptr::null_mut(),
                if over_text && !over_pin { IDC_IBEAM } else { IDC_ARROW },
            );
            SetCursor(cur);
        }
    }
}

impl Handler for State {
    fn init(&mut self) -> PlatformResult<()> {
        self.class = register_class("HavenPinned");
        Ok(())
    }

    fn message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let id = self.id_of(hwnd)?;
        match msg {
            WM_ACTIVATE => {
                let active = (wp & 0xFFFF) as u32 != WA_INACTIVE;
                if active {
                    self.note_foreign();
                    self.adopt_layout();
                }
                self.set_active(id, active);
                None
            }
            WM_KEYDOWN => {
                self.key_down(id, wp, lp);
                Some(0)
            }
            WM_SYSKEYDOWN => {
                if wp as u32 == VK_F4 {
                    return None;
                }
                self.key_down(id, wp, lp);
                Some(0)
            }
            WM_CHAR => {
                self.char_in(id, wp);
                Some(0)
            }
            WM_SYSCHAR => Some(0),
            WM_LBUTTONDOWN => {
                self.button_down(id, hwnd, lp);
                Some(0)
            }
            WM_MOUSEMOVE => {
                self.mouse_move(id, hwnd, lp);
                Some(0)
            }
            WM_LBUTTONUP => {
                self.button_up(id, lp);
                Some(0)
            }
            WM_CAPTURECHANGED => {
                if let Some(w) = self.wins.get_mut(&id) {
                    if w.press == Press::Dragging {
                        let (px, py) = window_origin(hwnd);
                        w.press = Press::None;
                        self.mouse(id, PinnedMouse::Drag(false));
                        self.pinned(
                            id,
                            PinnedEvent::Moved {
                                pos: Point::new(px as f32, py as f32),
                                monitor: Self::monitor_name(hwnd),
                            },
                        );
                    } else {
                        w.press = Press::None;
                    }
                }
                Some(0)
            }
            WM_MOUSELEAVE => {
                let hover = self.wins.get_mut(&id).map(|w| {
                    w.tracking = false;
                    std::mem::replace(&mut w.pin_hover, false)
                });
                if hover == Some(true) {
                    self.mouse(id, PinnedMouse::PinHover(false));
                }
                Some(0)
            }
            WM_SETCURSOR if (lp & 0xFFFF) as u32 == HTCLIENT => {
                self.set_cursor(id, hwnd);
                Some(1)
            }
            _ => None,
        }
    }

    fn tick_ms(&self) -> Option<u32> {
        if self.wins.is_empty() || self.hidden {
            return None;
        }
        if self.wins.values().any(|w| w.press == Press::Text) {
            Some(EDGE_SCROLL_MS as u32)
        } else {
            Some(REASSERT_MS)
        }
    }

    fn tick(&mut self) {
        self.note_foreign();
        let now = Instant::now();
        let mut edge_drags = Vec::new();
        for (&id, w) in &mut self.wins {
            assert_topmost(w.hwnd as HWND);
            if w.press == Press::Text
                && let Some(r) = w.regions.text
                && now.saturating_duration_since(w.last_edge) >= Duration::from_millis(EDGE_SCROLL_MS)
            {
                let (cx, cy) = cursor_pos();
                let mut pt = POINT { x: cx, y: cy };
                // SAFETY: converts screen coordinates to client coordinates of our window.
                unsafe { ScreenToClient(w.hwnd as HWND, &raw mut pt) };
                if (pt.x as f32) < r.x || (pt.x as f32) >= r.right() {
                    w.last_edge = now;
                    edge_drags.push((id, pt.x, pt.y));
                }
            }
        }
        for (id, x, y) in edge_drags {
            self.mouse(id, PinnedMouse::TextDrag { x, y });
        }
    }
}

/// The pinned field windows of the Windows backend.
pub struct WinPinned {
    thread: LoopThread<State>,
    bufs: Bufs,
    sink: Arc<SinkCell>,
}

impl WinPinned {
    pub fn new(shared: &Arc<Shared>) -> PlatformResult<Self> {
        let sink = Arc::new(SinkCell::default());
        let bufs: Bufs = Arc::new(Mutex::new(HashMap::new()));
        let (b, s, sh) = (Arc::clone(&bufs), Arc::clone(&sink), Arc::clone(shared));
        let thread = LoopThread::spawn("haven-pinned", Arc::clone(&sink), shared.clock(), move || State {
            wins: HashMap::new(),
            bufs: b,
            sink: s,
            shared: sh,
            class: Vec::new(),
            hidden: false,
            foreign: 0,
        })?;
        Ok(Self { thread, bufs, sink })
    }
}

fn px(v: u32) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

impl PinnedWindows for WinPinned {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.sink.set(sink);
    }

    fn create(&self, id: FieldId, pos: Point, width: u32, height: u32) -> PlatformResult<()> {
        self.thread
            .call(move |s| s.create(id.0, pos, px(width), px(height)))?
    }

    fn destroy(&self, id: FieldId) {
        let _ = self.thread.call(move |s| s.destroy(id.0));
    }

    fn move_to(&self, id: FieldId, pos: Point) {
        let (x, y) = (pos.x.round() as i32, pos.y.round() as i32);
        let _ = self.thread.call(move |s| {
            let Some(w) = s.wins.get(&id.0) else { return };
            let h = w.hwnd as HWND;
            if window_origin(h) != (x, y) {
                // SAFETY: moves our own window without activating it.
                unsafe { SetWindowPos(h, ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
            }
        });
    }

    fn resize(&self, id: FieldId, width: u32, height: u32) -> PlatformResult<()> {
        self.thread.call(move |s| s.resize(id.0, px(width), px(height)))?
    }

    fn with_buffer(
        &self,
        id: FieldId,
        draw: &mut dyn FnMut(PixelBuffer<'_>),
    ) -> PlatformResult<()> {
        let guard = self.bufs.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(d) = guard.get(&id.0) else {
            return Err(PlatformError::new("no_window", "no such pinned window"));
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

    fn commit(&self, id: FieldId, dirty: Option<Rect>) -> PlatformResult<()> {
        self.thread.call(move |s| s.commit(id.0, dirty))?
    }

    fn focus(&self, id: FieldId) {
        let _ = self.thread.call(move |s| s.focus(id.0));
    }

    fn return_focus(&self) {
        let _ = self.thread.call(State::return_focus);
    }

    fn set_regions(&self, id: FieldId, regions: PinnedRegions) {
        let _ = self.thread.call(move |s| {
            if let Some(w) = s.wins.get_mut(&id.0) {
                w.regions = regions;
            }
        });
    }

    fn hide_all(&self) {
        let _ = self.thread.call(|s| s.set_hidden(true));
    }

    fn show_all(&self) {
        let _ = self.thread.call(|s| s.set_hidden(false));
    }

    fn rect_of(&self, id: FieldId) -> Option<Rect> {
        let guard = self.bufs.lock().unwrap_or_else(PoisonError::into_inner);
        let (w, h) = guard.get(&id.0).map(|d| (d.w as f32, d.h as f32))?;
        drop(guard);
        self.thread
            .call(move |s| {
                let win = s.wins.get(&id.0)?;
                let (x, y) = window_origin(win.hwnd as HWND);
                Some(Rect::new(x as f32, y as f32, w, h))
            })
            .ok()
            .flatten()
    }
}

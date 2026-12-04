//! `PointerFeed`: cursor polling or Raw Input mouse deltas, only while a menu is open, summed
//! and posted at most every 2 ms.

use std::ptr;
use std::sync::Arc;

use haven_api::{
    Clock, PlatformEvent, PlatformResult, Point, PointerDelta, PointerFeed, PointerMode, Sink,
    Vector,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WM_INPUT,
};

use crate::host::{Handler, LoopThread, create_message_window, register_class};
use crate::shared::Shared;
use crate::util::{SinkCell, last_error};

const COALESCE_MS: u32 = 2;

/// Decides what a cursor-mode tick reports: `(cursor delta, raw delta, cursor pinned at an
/// edge, raw factor) -> delta`. The app passes the core's `edge_rule_delta`.
pub type EdgeRule = fn(Vector, Vector, bool, f32) -> Vector;

struct State {
    hwnd: HWND,
    active: Option<PointerMode>,
    last_pos: (i32, i32),
    acc: (f32, f32),
    /// Raw counts of the current tick while the cursor is the source (edge rule input).
    raw_acc: (f32, f32),
    edge: Option<(EdgeRule, f32)>,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
}

/// The cursor sits on the border of the virtual desktop (it cannot move further).
fn at_desktop_edge(p: (i32, i32)) -> bool {
    // SAFETY: plain metric queries.
    let (x0, y0, w, h) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    p.0 <= x0 || p.1 <= y0 || p.0 >= x0 + w - 1 || p.1 >= y0 + h - 1
}

fn cursor() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: valid out pointer.
    unsafe { GetCursorPos(&raw mut p) };
    (p.x, p.y)
}

fn mouse_device(flags: u32, target: HWND) -> RAWINPUTDEVICE {
    RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: 2,
        dwFlags: flags,
        hwndTarget: target,
    }
}

impl State {
    fn start(&mut self, mode: PointerMode) -> PlatformResult<()> {
        self.stop();
        self.acc = (0.0, 0.0);
        self.raw_acc = (0.0, 0.0);
        if mode == PointerMode::Cursor {
            self.last_pos = cursor();
        }
        // Raw Input is registered in cursor mode too when an edge rule wants the raw deltas.
        if mode == PointerMode::Raw || self.edge.is_some() {
            let dev = mouse_device(RIDEV_INPUTSINK, self.hwnd);
            // SAFETY: one valid device struct and its real size.
            let ok = unsafe {
                RegisterRawInputDevices(&raw const dev, 1, size_of::<RAWINPUTDEVICE>() as u32)
            };
            if ok == 0 && mode == PointerMode::Raw {
                return Err(last_error("RegisterRawInputDevices"));
            }
        }
        self.active = Some(mode);
        Ok(())
    }

    fn stop(&mut self) {
        if self.active == Some(PointerMode::Raw) || (self.active.is_some() && self.edge.is_some()) {
            let dev = mouse_device(RIDEV_REMOVE, ptr::null_mut());
            // SAFETY: one valid device struct and its real size.
            unsafe {
                RegisterRawInputDevices(&raw const dev, 1, size_of::<RAWINPUTDEVICE>() as u32);
            }
        }
        self.active = None;
        self.acc = (0.0, 0.0);
        self.raw_acc = (0.0, 0.0);
    }

    fn flush(&mut self) {
        if self.acc != (0.0, 0.0) {
            let delta = Vector::new(self.acc.0, self.acc.1);
            self.acc = (0.0, 0.0);
            self.sink.post(PlatformEvent::Pointer(PointerDelta {
                delta,
                at: self.shared.clock.now(),
            }));
        }
    }

    fn on_raw(&mut self, lp: LPARAM) {
        // SAFETY: `lp` is the `HRAWINPUT` of a `WM_INPUT`; the buffer is a whole `RAWINPUT`.
        let raw = unsafe {
            let mut raw: RAWINPUT = std::mem::zeroed();
            let mut size = size_of::<RAWINPUT>() as u32;
            let n = GetRawInputData(
                lp as HRAWINPUT,
                RID_INPUT,
                (&raw mut raw).cast(),
                &raw mut size,
                size_of::<RAWINPUTHEADER>() as u32,
            );
            if n == u32::MAX || raw.header.dwType != RIM_TYPEMOUSE {
                return;
            }
            raw
        };
        // SAFETY: the header says this is mouse data, so the `mouse` member is the live one.
        let m = unsafe { raw.data.mouse };
        if m.usFlags & MOUSE_MOVE_ABSOLUTE == 0 {
            let target = if self.active == Some(PointerMode::Raw) {
                &mut self.acc
            } else {
                &mut self.raw_acc
            };
            target.0 += m.lLastX as f32;
            target.1 += m.lLastY as f32;
        }
    }
}

impl Handler for State {
    fn init(&mut self) -> PlatformResult<()> {
        let class = register_class("HavenPointer");
        self.hwnd = create_message_window(&class)?;
        Ok(())
    }

    fn message(&mut self, _h: HWND, msg: u32, _wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if msg == WM_INPUT && self.active.is_some() {
            self.on_raw(lp);
        }
        None
    }

    fn tick_ms(&self) -> Option<u32> {
        self.active.map(|_| COALESCE_MS)
    }

    fn tick(&mut self) {
        if self.active == Some(PointerMode::Cursor) {
            let now = cursor();
            let by_cursor = Vector::new(
                (now.0 - self.last_pos.0) as f32,
                (now.1 - self.last_pos.1) as f32,
            );
            let by_raw = Vector::new(self.raw_acc.0, self.raw_acc.1);
            self.raw_acc = (0.0, 0.0);
            let d = match self.edge {
                Some((rule, factor)) => {
                    let pinned = by_cursor.dx == 0.0
                        && by_cursor.dy == 0.0
                        && (by_raw.dx != 0.0 || by_raw.dy != 0.0)
                        && at_desktop_edge(now);
                    rule(by_cursor, by_raw, pinned, factor)
                }
                None => by_cursor,
            };
            self.acc.0 += d.dx;
            self.acc.1 += d.dy;
            self.last_pos = now;
        }
        self.flush();
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.stop();
        if !self.hwnd.is_null() {
            // SAFETY: the window belongs to this thread.
            unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

pub struct WinPointer {
    thread: LoopThread<State>,
    sink: Arc<SinkCell>,
}

impl WinPointer {
    pub fn new(shared: &Arc<Shared>) -> PlatformResult<Self> {
        let sink = Arc::new(SinkCell::default());
        let (s, sh) = (Arc::clone(&sink), Arc::clone(shared));
        let thread = LoopThread::spawn("haven-pointer", Arc::clone(&sink), shared.clock(), move || {
            State {
                hwnd: ptr::null_mut(),
                active: None,
                last_pos: (0, 0),
                acc: (0.0, 0.0),
                raw_acc: (0.0, 0.0),
                edge: None,
                sink: s,
                shared: sh,
            }
        })?;
        Ok(Self { thread, sink })
    }

    /// Sets the edge rule of cursor mode: when the cursor is pinned at the border of the desktop
    /// while the mouse keeps moving, `rule` picks the raw deltas times `factor`. Takes effect at
    /// the next `start`.
    pub fn set_edge_rule(&self, rule: EdgeRule, factor: f32) {
        let _ = self.thread.call(move |s| s.edge = Some((rule, factor)));
    }
}

impl PointerFeed for WinPointer {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.sink.set(sink);
    }

    fn start(&self, mode: PointerMode) -> PlatformResult<()> {
        self.thread.call(move |s| s.start(mode))?
    }

    fn stop(&self) {
        let _ = self.thread.call(State::stop);
    }

    fn cursor_position(&self) -> Option<Point> {
        let (x, y) = cursor();
        Some(Point::new(x as f32, y as f32))
    }
}

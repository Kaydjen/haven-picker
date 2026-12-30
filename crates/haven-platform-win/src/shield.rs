//! A window over all monitors that takes the mouse while the pointer is hidden. Windows asks
//! the window under the pointer which shape to draw; this one answers "none", so no program
//! below can show its own. It has no picture at all (`WS_EX_NOREDIRECTIONBITMAP`): nothing on
//! the screen changes and it costs no memory. When haven ends, the system removes it.
//!
//! Buttons and the wheel over it reach no program below, as on Linux. haven itself hears them
//! through its mouse hook, which comes first.

use std::ptr;
use std::sync::Arc;
use std::time::Instant;

use haven_api::PlatformResult;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetSystemMetrics, HWND_TOPMOST, IsWindowVisible,
    MA_NOACTIVATE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SetCursor, SetPropW, SetWindowPos, WM_DPICHANGED,
    WM_MOUSEACTIVATE, WM_SETCURSOR, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::cursor::{Cmd, STALE, Watchdog};
use crate::host::{Handler, LoopThread, register_class};
use crate::overlay::hide_window;
use crate::shared::Shared;
use crate::util::{SinkCell, last_error, wide};

/// How often a shown shield looks whether haven still vouches for it.
const CHECK_MS: u32 = 500;

struct State {
    hwnd: HWND,
    dog: Watchdog,
    shared: Arc<Shared>,
}

impl State {
    fn cmd(&mut self, cmd: Cmd) {
        match self.dog.on_cmd(cmd, Instant::now()) {
            Some(false) => self.cover(),
            Some(true) => hide_window(self.hwnd),
            None => {}
        }
    }

    fn cover(&self) {
        // Right below the panel, whose buttons keep the mouse; without one above everything.
        let panel = self.shared.panel_window();
        // SAFETY: plain queries, and a move of our own window that activates nothing. A panel
        // that is gone by now makes the call fail, which leaves the shield hidden.
        unsafe {
            let after = if !panel.is_null() && IsWindowVisible(panel) != 0 {
                panel
            } else {
                HWND_TOPMOST
            };
            SetWindowPos(
                self.hwnd,
                after,
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}

impl Handler for State {
    fn init(&mut self) -> PlatformResult<()> {
        let class = register_class("HavenShield");
        // SAFETY: the class is registered and NUL-terminated; no creation parameters.
        self.hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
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
        if self.hwnd.is_null() {
            return Err(last_error("CreateWindowExW (shield)"));
        }
        // The taskbar does not take it for a full-screen program and stays where it is.
        let name = wide("NonRudeHWND");
        // SAFETY: a NUL-terminated name; the value is a flag, not a pointer.
        unsafe { SetPropW(self.hwnd, name.as_ptr(), 1 as _) };
        Ok(())
    }

    fn message(&mut self, _h: HWND, msg: u32, _wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_SETCURSOR => {
                // SAFETY: a null cursor shows none.
                unsafe { SetCursor(ptr::null_mut()) };
                Some(1)
            }
            WM_MOUSEACTIVATE => Some(MA_NOACTIVATE as LRESULT),
            // It is measured in screen pixels: no resize for the scale of a monitor.
            WM_DPICHANGED => Some(0),
            _ => None,
        }
    }

    fn tick_ms(&self) -> Option<u32> {
        self.dog.watching().then_some(CHECK_MS)
    }

    fn tick(&mut self) {
        if self.dog.on_timeout(Instant::now()) {
            hide_window(self.hwnd);
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if !self.hwnd.is_null() {
            // SAFETY: the window belongs to this thread.
            unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

pub(crate) struct Shield(LoopThread<State>);

impl Shield {
    pub fn new(shared: &Arc<Shared>) -> PlatformResult<Self> {
        let sh = Arc::clone(shared);
        // Without it the pointer is still hidden in the other ways: its end is no alarm.
        let sink = Arc::new(SinkCell::default());
        LoopThread::spawn("haven-shield", sink, shared.clock(), move || State {
            hwnd: ptr::null_mut(),
            dog: Watchdog::new(STALE),
            shared: sh,
        })
        .map(Self)
    }

    /// Does not wait: the wheel is on the screen already.
    pub fn send(&self, cmd: Cmd) {
        self.0.run(move |s| s.cmd(cmd));
    }

    /// Waits until it is done.
    pub fn send_now(&self, cmd: Cmd) {
        let _ = self.0.call(move |s| s.cmd(cmd));
    }
}

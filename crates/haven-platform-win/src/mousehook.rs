//! `MouseHook`: a `WH_MOUSE_LL` hook on its own thread, installed on `arm` and removed on
//! `disarm`. While armed the left button press is swallowed (and its release, so no app sees half
//! a click) and reported as `MouseClick`. A click inside the clickable panel window is let
//! through (it belongs to the panel) and not reported. The callback does nothing else.

use std::cell::{Cell, RefCell};
use std::ptr;
use std::sync::Arc;

use haven_api::{Clock, MouseHook, PlatformError, PlatformEvent, PlatformResult, Sink};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DestroyWindow, HHOOK, MSLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONDOWN,
};

use crate::host::{Handler, LoopThread, create_message_window, register_class};
use crate::shared::Shared;
use crate::util::SinkCell;

struct HookCtx {
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HookMode {
    Swallow,
    ObserveOutside,
}

thread_local! {
    static CTX: RefCell<Option<HookCtx>> = const { RefCell::new(None) };
    static MODE: Cell<HookMode> = const { Cell::new(HookMode::Swallow) };
    /// The press was swallowed, so its release is too.
    static DOWN_SWALLOWED: Cell<bool> = const { Cell::new(false) };
}

fn post_outside(lp: LPARAM, make_event: impl FnOnce(haven_api::Stamp) -> PlatformEvent) -> bool {
    CTX.with(|c| {
        let Ok(guard) = c.try_borrow() else {
            return false;
        };
        let Some(ctx) = guard.as_ref() else {
            return false;
        };
        // SAFETY: for WH_MOUSE_LL `lp` points to an `MSLLHOOKSTRUCT`.
        let pt = unsafe { (*(lp as *const MSLLHOOKSTRUCT)).pt };
        if ctx.shared.panel_has(pt.x, pt.y) {
            return false;
        }
        ctx.sink.post(make_event(ctx.shared.clock.now()));
        true
    })
}

unsafe extern "system" fn ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wp as u32;
        let mode = MODE.with(Cell::get);
        let swallow = match msg {
            WM_LBUTTONDOWN => match mode {
                HookMode::Swallow => post_outside(lp, PlatformEvent::MouseClick),
                HookMode::ObserveOutside => {
                    post_outside(lp, PlatformEvent::OutsideClick);
                    false
                }
            },
            WM_RBUTTONDOWN if mode == HookMode::ObserveOutside => {
                post_outside(lp, PlatformEvent::OutsideClick);
                false
            }
            WM_LBUTTONUP => DOWN_SWALLOWED.with(|d| d.replace(false)),
            _ => false,
        };
        if msg == WM_LBUTTONDOWN && swallow {
            DOWN_SWALLOWED.with(|d| d.set(true));
        }
        if swallow {
            return 1;
        }
    }
    // SAFETY: passes the hook arguments on unchanged.
    unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) }
}

struct State {
    hwnd: HWND,
    hook: HHOOK,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
}

impl State {
    fn install(&mut self) -> PlatformResult<()> {
        if !self.hook.is_null() {
            return Ok(());
        }
        // SAFETY: `ll_proc` has the hook signature; a null thread id with the module handle
        // installs a global low-level hook that runs on this thread.
        let h = unsafe {
            SetWindowsHookExW(WH_MOUSE_LL, Some(ll_proc), GetModuleHandleW(ptr::null()), 0)
        };
        if h.is_null() {
            return Err(crate::util::last_error("SetWindowsHookExW(mouse)"));
        }
        self.hook = h;
        CTX.with(|c| {
            *c.borrow_mut() = Some(HookCtx {
                sink: Arc::clone(&self.sink),
                shared: Arc::clone(&self.shared),
            });
        });
        Ok(())
    }

    fn arm(&mut self) -> PlatformResult<()> {
        MODE.with(|m| m.set(HookMode::Swallow));
        self.install()
    }

    fn observe_outside(&mut self) -> PlatformResult<()> {
        MODE.with(|m| m.set(HookMode::ObserveOutside));
        self.install()
    }

    fn disarm(&mut self) {
        if !self.hook.is_null() {
            // SAFETY: the handle was returned by `SetWindowsHookExW` on this thread.
            unsafe { UnhookWindowsHookEx(self.hook) };
            self.hook = ptr::null_mut();
        }
        CTX.with(|c| *c.borrow_mut() = None);
    }
}

impl Handler for State {
    fn init(&mut self) -> PlatformResult<()> {
        let class = register_class("HavenMouse");
        self.hwnd = create_message_window(&class)?;
        Ok(())
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.disarm();
        if !self.hwnd.is_null() {
            // SAFETY: the window belongs to this thread.
            unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

/// The mouse hook adapter.
pub struct WinMouseHook {
    thread: LoopThread<State>,
    sink: Arc<SinkCell>,
}

impl WinMouseHook {
    pub fn new(shared: &Arc<Shared>) -> PlatformResult<Self> {
        let sink = Arc::new(SinkCell::default());
        let (s, sh) = (Arc::clone(&sink), Arc::clone(shared));
        let thread = LoopThread::spawn("haven-mouse", Arc::clone(&sink), shared.clock(), move || State {
            hwnd: ptr::null_mut(),
            hook: ptr::null_mut(),
            sink: s,
            shared: sh,
        })?;
        Ok(Self { thread, sink })
    }
}

impl MouseHook for WinMouseHook {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.sink.set(sink);
    }

    fn arm(&self) -> PlatformResult<()> {
        self.thread
            .call(State::arm)
            .map_err(|e| PlatformError::new(e.kind, format!("mouse hook: {}", e.detail)))?
    }

    fn observe_outside(&self) -> PlatformResult<()> {
        self.thread
            .call(State::observe_outside)
            .map_err(|e| PlatformError::new(e.kind, format!("mouse hook: {}", e.detail)))?
    }

    fn disarm(&self) {
        let _ = self.thread.call(State::disarm);
    }
}

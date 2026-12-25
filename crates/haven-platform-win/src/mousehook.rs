//! `MouseHook`: a `WH_MOUSE_LL` hook on its own thread, installed on `arm` and removed on
//! `disarm`. While armed the left button press is swallowed (and its release, so no app sees half
//! a click) and reported as `MouseClick`. With `arm_hub` all three buttons and the wheel are
//! swallowed and reported as `HubMouse`. A click inside the clickable panel window is let
//! through (it belongs to the panel) and not reported. A hook that is disarmed while a swallowed
//! button is held stays until that release. What a message means is decided in `mousecore`; the
//! callback does nothing else.

use std::cell::{Cell, RefCell};
use std::ptr;
use std::sync::Arc;

use haven_api::{Clock, MouseHook, PlatformError, PlatformEvent, PlatformResult, Sink};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DestroyWindow, HHOOK, MSLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_MOUSE_LL, WM_MOUSEMOVE,
};

use crate::host::{Handler, LoopThread, create_message_window, register_class};
use crate::mousecore::{Held, HookMode, Report, decide};
use crate::shared::Shared;
use crate::util::SinkCell;

struct HookCtx {
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
}

thread_local! {
    static CTX: RefCell<Option<HookCtx>> = const { RefCell::new(None) };
    static HOOK: Cell<HHOOK> = const { Cell::new(ptr::null_mut()) };
    static MODE: Cell<HookMode> = const { Cell::new(HookMode::Swallow) };
    static HELD: Cell<Held> = Cell::new(Held::default());
}

/// Whether the message belongs to the panel. Without a context nothing is taken.
fn on_panel(data: &MSLLHOOKSTRUCT) -> bool {
    CTX.with(|c| {
        c.try_borrow().map_or(true, |guard| {
            guard
                .as_ref()
                .is_none_or(|ctx| ctx.shared.panel_has(data.pt.x, data.pt.y))
        })
    })
}

fn post(report: Report) {
    CTX.with(|c| {
        let Ok(guard) = c.try_borrow() else {
            return;
        };
        let Some(ctx) = guard.as_ref() else {
            return;
        };
        let at = ctx.shared.clock.now();
        ctx.sink.post(match report {
            Report::Click => PlatformEvent::MouseClick(at),
            Report::Outside => PlatformEvent::OutsideClick(at),
            Report::Hub(input) => PlatformEvent::HubMouse { input, at },
        });
    });
}

fn unhook() {
    let hook = HOOK.with(|h| h.replace(ptr::null_mut()));
    if !hook.is_null() {
        // SAFETY: the handle was returned by `SetWindowsHookExW` on this thread.
        unsafe { UnhookWindowsHookEx(hook) };
    }
    HELD.with(|h| h.set(Held::default()));
    CTX.with(|c| *c.borrow_mut() = None);
}

unsafe extern "system" fn ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp as u32 != WM_MOUSEMOVE {
        // SAFETY: for WH_MOUSE_LL `lp` points to an `MSLLHOOKSTRUCT`.
        let data = unsafe { &*(lp as *const MSLLHOOKSTRUCT) };
        let mode = MODE.with(Cell::get);
        let mut held = HELD.with(Cell::get);
        let verdict = decide(mode, &mut held, wp as u32, data.mouseData, || on_panel(data));
        HELD.with(|h| h.set(held));
        if let Some(report) = verdict.report {
            post(report);
        }
        // The last release owed to a disarmed hook takes it away.
        if mode == HookMode::Off && held.idle() {
            unhook();
        }
        if verdict.swallow {
            return 1;
        }
    }
    // SAFETY: passes the hook arguments on unchanged.
    unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) }
}

struct State {
    hwnd: HWND,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
}

impl State {
    fn install(&mut self, mode: HookMode) -> PlatformResult<()> {
        set_mode(mode);
        if !HOOK.with(Cell::get).is_null() {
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
        HOOK.with(|c| c.set(h));
        CTX.with(|c| {
            *c.borrow_mut() = Some(HookCtx {
                sink: Arc::clone(&self.sink),
                shared: Arc::clone(&self.shared),
            });
        });
        Ok(())
    }

    fn arm(&mut self) -> PlatformResult<()> {
        self.install(HookMode::Swallow)
    }

    fn observe_outside(&mut self) -> PlatformResult<()> {
        self.install(HookMode::ObserveOutside)
    }

    fn arm_hub(&mut self) -> PlatformResult<()> {
        self.install(HookMode::Hub)
    }

    fn disarm(_: &mut Self) {
        set_mode(HookMode::Off);
        if HELD.with(Cell::get).idle() {
            unhook();
        }
    }
}

fn set_mode(mode: HookMode) {
    MODE.with(|m| m.set(mode));
    if mode != HookMode::Hub {
        HELD.with(|h| {
            let mut held = h.get();
            held.drop_wheel();
            h.set(held);
        });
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
        unhook();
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

    fn arm_hub(&self, _armed: bool) -> PlatformResult<()> {
        self.thread
            .call(State::arm_hub)
            .map_err(|e| PlatformError::new(e.kind, format!("mouse hook: {}", e.detail)))?
    }

    fn disarm(&self) {
        let _ = self.thread.call(State::disarm);
    }
}

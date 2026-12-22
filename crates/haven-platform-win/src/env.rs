//! `EnvWatch`: session lock, desktop switch, foreground and display changes. One thread with a
//! hidden window; the `WinEvent` hooks run on it.

use std::ptr;
use std::sync::{Arc, Mutex, PoisonError};

use haven_api::{Clock, EnvEvent, EnvWatch, PlatformEvent, PlatformResult, Sink};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND, GetForegroundWindow,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_DISPLAYCHANGE, WM_DPICHANGED,
};

use crate::displays::list_monitors;
use crate::foreground::info_for;
use crate::host::{
    Handler, LoopThread, create_hidden_window, host_win_event, register_class,
};
use crate::shared::Shared;
use crate::util::{SinkCell, last_error};

const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_LOCK: usize = 7;

struct State {
    hwnd: HWND,
    hooks: Vec<HWINEVENTHOOK>,
    session: bool,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
}

impl State {
    fn emit(&self, event: EnvEvent) {
        self.sink.post(PlatformEvent::Env {
            event,
            at: self.shared.clock.now(),
        });
    }
}

impl Handler for State {
    fn init(&mut self) -> PlatformResult<()> {
        let class = register_class("HavenEnv");
        self.hwnd = create_hidden_window(&class)?;
        // SAFETY: our own window; the callback has the WinEvent signature and runs on this
        // thread while it pumps messages.
        unsafe {
            self.session =
                WTSRegisterSessionNotification(self.hwnd, NOTIFY_FOR_THIS_SESSION) != 0;
            for ev in [EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_DESKTOPSWITCH] {
                let h = SetWinEventHook(
                    ev,
                    ev,
                    ptr::null_mut(),
                    Some(host_win_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                );
                if h.is_null() {
                    return Err(last_error("SetWinEventHook"));
                }
                self.hooks.push(h);
            }
        }
        // SAFETY: plain query.
        let exclusive = info_for(unsafe { GetForegroundWindow() })
            .is_some_and(|info| info.fullscreen == haven_api::FullscreenKind::Exclusive);
        self.shared.set_exclusive_fullscreen(exclusive);
        Ok(())
    }

    fn message(&mut self, _h: HWND, msg: u32, wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_WTSSESSION_CHANGE if wp == WTS_SESSION_LOCK => {
                self.emit(EnvEvent::SessionLock);
                Some(0)
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                self.emit(EnvEvent::DisplayChanged(list_monitors()));
                Some(0)
            }
            _ => None,
        }
    }

    fn win_event(&mut self, event: u32, hwnd: HWND) {
        match event {
            EVENT_SYSTEM_FOREGROUND => {
                // SAFETY: plain query without arguments.
                if !is_current(hwnd, unsafe { GetForegroundWindow() }) {
                    return;
                }
                if let Some(info) = info_for(hwnd) {
                    self.shared.set_exclusive_fullscreen(
                        info.fullscreen == haven_api::FullscreenKind::Exclusive,
                    );
                    self.emit(EnvEvent::ForegroundChanged(info));
                }
            }
            EVENT_SYSTEM_DESKTOPSWITCH => self.emit(EnvEvent::DesktopSwitch),
            _ => {}
        }
    }
}

/// Notices are delivered late: only one about the window that is in front now counts.
fn is_current(notice: HWND, front: HWND) -> bool {
    !notice.is_null() && notice == front
}

impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: undoes what `init` registered, on the same thread.
        unsafe {
            for h in self.hooks.drain(..) {
                UnhookWinEvent(h);
            }
            if !self.hwnd.is_null() {
                if self.session {
                    WTSUnRegisterSessionNotification(self.hwnd);
                }
                DestroyWindow(self.hwnd);
            }
        }
    }
}

pub struct WinEnvWatch {
    shared: Arc<Shared>,
    sink: Arc<SinkCell>,
    thread: Mutex<Option<LoopThread<State>>>,
}

impl WinEnvWatch {
    pub fn new(shared: &Arc<Shared>) -> Self {
        Self {
            shared: Arc::clone(shared),
            sink: Arc::new(SinkCell::default()),
            thread: Mutex::new(None),
        }
    }
}

impl EnvWatch for WinEnvWatch {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.sink.set(sink);
    }

    fn start(&self) -> PlatformResult<()> {
        let mut slot = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.as_ref().is_some_and(LoopThread::is_alive) {
            return Ok(());
        }
        let (s, sh) = (Arc::clone(&self.sink), Arc::clone(&self.shared));
        *slot = Some(LoopThread::spawn(
            "haven-env",
            Arc::clone(&self.sink),
            self.shared.clock(),
            move || State {
                hwnd: ptr::null_mut(),
                hooks: Vec::new(),
                session: false,
                sink: s,
                shared: sh,
            },
        )?);
        Ok(())
    }

    fn stop(&self) {
        self.thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outdated_front_notice_is_dropped() {
        let (a, b) = (8 as HWND, 16 as HWND);
        assert!(is_current(a, a));
        assert!(!is_current(a, b), "another window is in front by now");
        assert!(!is_current(std::ptr::null_mut(), std::ptr::null_mut()));
    }
}

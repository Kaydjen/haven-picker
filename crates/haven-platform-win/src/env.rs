//! `EnvWatch`: session lock, desktop switch, foreground and display changes. One thread with a
//! hidden window; the `WinEvent` hooks run on it.

use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use haven_api::{
    Clock, EnvEvent, EnvWatch, ForegroundInfo, FullscreenKind, PlatformEvent, PlatformResult, Sink,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_DESKTOPSWITCH,
    EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, GetWindowThreadProcessId,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_DISPLAYCHANGE, WM_DPICHANGED,
};

use crate::displays::list_monitors;
use crate::foreground::info_for;
use crate::fullscreen::{about_front_window, is_news};
use crate::host::{
    Handler, LoopThread, create_hidden_window, host_win_event, register_class,
};
use crate::shared::Shared;
use crate::util::{SinkCell, hwnd_id, last_error};

const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_LOCK: usize = 7;

struct State {
    hwnd: HWND,
    hooks: Vec<HWINEVENTHOOK>,
    session: bool,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
    /// The app wants to hear when the front window enters or leaves full screen.
    watch: Arc<AtomicBool>,
    /// The location hook on the thread of the front window; null while there is none.
    location: HWINEVENTHOOK,
    /// The front window and its full screen as last seen.
    last: Option<(u64, FullscreenKind)>,
}

impl State {
    fn emit(&self, event: EnvEvent) {
        self.sink.post(PlatformEvent::Env {
            event,
            at: self.shared.clock.now(),
        });
    }

    fn front_is(&mut self, info: ForegroundInfo) {
        self.last = Some((info.window, info.fullscreen));
        self.shared
            .set_exclusive_fullscreen(info.fullscreen == FullscreenKind::Exclusive);
        self.emit(EnvEvent::ForegroundChanged(info));
    }

    /// Moves the location hook to `front`. No event tells that a window entered or left full
    /// screen; its move or resize does. The hook covers only that window's thread, and there is
    /// none while nobody asks.
    fn watch_window(&mut self, front: HWND) {
        // SAFETY: the hook was made on this thread; the callback has the WinEvent signature
        // and runs here while the thread pumps messages.
        unsafe {
            if !self.location.is_null() {
                UnhookWinEvent(self.location);
                self.location = ptr::null_mut();
            }
            if !self.watch.load(Ordering::SeqCst) || front.is_null() {
                return;
            }
            let mut pid = 0u32;
            let thread = GetWindowThreadProcessId(front, &raw mut pid);
            // zero for either would hook every program
            if thread == 0 || pid == 0 {
                return;
            }
            self.location = SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                ptr::null_mut(),
                Some(host_win_event),
                pid,
                thread,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            if self.location.is_null() {
                tracing::warn!("the front window cannot be watched for full screen");
            }
        }
    }

    /// Starts or ends the watch, from the window in front now.
    fn watch_front(&mut self) {
        // SAFETY: plain query without arguments.
        let front = unsafe { GetForegroundWindow() };
        self.watch_window(front);
        self.last = info_for(front).map(|info| (info.window, info.fullscreen));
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
        self.watch_front();
        let exclusive = self
            .last
            .is_some_and(|(_, kind)| kind == FullscreenKind::Exclusive);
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

    fn win_event(&mut self, event: u32, hwnd: HWND, id_object: i32) {
        match event {
            EVENT_SYSTEM_FOREGROUND => {
                // SAFETY: plain query without arguments.
                if !is_current(hwnd, unsafe { GetForegroundWindow() }) {
                    return;
                }
                self.watch_window(hwnd);
                if let Some(info) = info_for(hwnd) {
                    self.front_is(info);
                }
            }
            EVENT_OBJECT_LOCATIONCHANGE => {
                // SAFETY: plain query without arguments.
                let front = unsafe { GetForegroundWindow() };
                if !about_front_window(id_object, hwnd_id(hwnd), hwnd_id(front)) {
                    return;
                }
                if let Some(info) = info_for(hwnd)
                    && is_news(self.last, (info.window, info.fullscreen))
                {
                    self.front_is(info);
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
            if !self.location.is_null() {
                UnhookWinEvent(self.location);
            }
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
    watch: Arc<AtomicBool>,
    thread: Mutex<Option<LoopThread<State>>>,
}

impl WinEnvWatch {
    pub fn new(shared: &Arc<Shared>) -> Self {
        Self {
            shared: Arc::clone(shared),
            sink: Arc::new(SinkCell::default()),
            watch: Arc::new(AtomicBool::new(false)),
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
        let watch = Arc::clone(&self.watch);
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
                watch,
                location: ptr::null_mut(),
                last: None,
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

    fn watch_front_fullscreen(&self, on: bool) {
        if self.watch.swap(on, Ordering::SeqCst) == on {
            return;
        }
        let slot = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(thread) = slot.as_ref() {
            thread.run(State::watch_front);
        }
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

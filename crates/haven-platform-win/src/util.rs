//! Small helpers shared by the adapters: wide strings, error mapping, the sink holder and the
//! marker that tags our own injected input.

use std::sync::{Arc, Mutex, PoisonError};

use haven_api::{PlatformError, PlatformEvent, Sink};
use windows_sys::Win32::Foundation::{GetLastError, HWND};

/// `dwExtraInfo` of every event we synthesise ("HVNI"); the keyboard hook skips only these.
pub const INJECT_MARKER: usize = 0x4856_4E49;

/// NUL-terminated UTF-16.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 up to the first NUL (or the end of the slice).
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// `os_error` carrying the calling thread's last Windows error.
pub fn last_error(what: &str) -> PlatformError {
    // SAFETY: plain thread-local error read.
    let code = unsafe { GetLastError() };
    PlatformError::new("os_error", format!("{what}: Windows error {code}"))
}

pub fn hwnd_id(h: HWND) -> u64 {
    h as usize as u64
}

/// Holds the sink an adapter posts to; events before `attach` are dropped.
#[derive(Default)]
pub struct SinkCell(Mutex<Option<Arc<dyn Sink>>>);

impl SinkCell {
    pub fn set(&self, sink: Arc<dyn Sink>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(sink);
    }

    pub fn get(&self) -> Option<Arc<dyn Sink>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn post(&self, event: PlatformEvent) {
        if let Some(s) = self.get() {
            s.post(event);
        }
    }
}

/// Windows animations are on (Settings > Accessibility > Visual effects > Animation effects).
pub fn system_animations() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut on: i32 = 1;
    // SAFETY: the call writes one BOOL into `on`.
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut on).cast(), 0)
    };
    ok == 0 || on != 0
}

/// haven is a windowed program (no console of its own). Run from a terminal, its commands print
/// to that terminal: attach to the parent's console when no output was handed over (a pipe or a
/// file stays as it is).
pub fn attach_parent_console() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: plain queries of this process's standard handles.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() || out == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

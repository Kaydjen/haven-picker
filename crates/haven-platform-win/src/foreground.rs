//! `Foreground`: the application that has the focus, its fullscreen kind and elevation.

use std::ptr;
use std::sync::OnceLock;

use haven_api::{Foreground, ForegroundInfo};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Shell::SHQueryUserNotificationState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, WS_CAPTION,
};

use crate::fullscreen::{
    FullscreenFacts, IRect, classify_fullscreen, in_game_library, is_shell_class, looks_like_game,
};
use crate::util::{from_wide, hwnd_id};

fn irect(r: &RECT) -> IRect {
    IRect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn token_elevated(token: HANDLE) -> bool {
    let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut got = 0u32;
    // SAFETY: `e` is a valid buffer of the size passed.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut e).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &raw mut got,
        )
    };
    ok != 0 && e.TokenIsElevated != 0
}

/// This process runs elevated (then nothing is blocked by UIPI).
fn self_elevated() -> bool {
    static CELL: OnceLock<bool> = OnceLock::new();
    *CELL.get_or_init(|| {
        let mut t: HANDLE = ptr::null_mut();
        // SAFETY: the pseudo handle of the current process; `t` is closed below.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut t) == 0 {
                return false;
            }
            let r = token_elevated(t);
            CloseHandle(t);
            r
        }
    })
}

/// Is the process behind `proc` elevated. A token we cannot open means a higher level.
fn process_elevated(proc: HANDLE) -> bool {
    let mut t: HANDLE = ptr::null_mut();
    // SAFETY: `proc` is a valid process handle; `t` is closed below.
    unsafe {
        if OpenProcessToken(proc, TOKEN_QUERY, &raw mut t) == 0 {
            return true;
        }
        let r = token_elevated(t);
        CloseHandle(t);
        r
    }
}

fn class_is_shell(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    // SAFETY: buffer and length match.
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), 64) };
    let name = from_wide(&buf[..n.max(0) as usize]);
    is_shell_class(&name)
}

/// Info for `hwnd` (the foreground window normally).
pub fn info_for(hwnd: HWND) -> Option<ForegroundInfo> {
    if hwnd.is_null() {
        return None;
    }
    // SAFETY: all calls take the window handle by value and write into local buffers of the
    // sizes passed.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &raw mut pid);
        let mut title = [0u16; 256];
        let n = GetWindowTextW(hwnd, title.as_mut_ptr(), 256);
        let title = from_wide(&title[..n.max(0) as usize]);

        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        let mut in_library = false;
        let (exe, elevated) = if proc.is_null() {
            (String::new(), !self_elevated())
        } else {
            let mut buf = [0u16; 520];
            let mut len = buf.len() as u32;
            let exe = if QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &raw mut len) != 0 {
                let full = from_wide(&buf[..len as usize]);
                in_library = in_game_library(&full);
                full.rsplit(['\\', '/']).next().unwrap_or("").to_owned()
            } else {
                String::new()
            };
            let el = !self_elevated() && process_elevated(proc);
            CloseHandle(proc);
            (exe, el)
        };

        let mut wr: RECT = std::mem::zeroed();
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        let have_rects = GetWindowRect(hwnd, &raw mut wr) != 0
            && GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &raw mut mi) != 0;
        let mut state = 0i32;
        let have_state = SHQueryUserNotificationState(&raw mut state) >= 0;
        let fullscreen = if have_rects {
            classify_fullscreen(&FullscreenFacts {
                notification_state: have_state.then_some(state),
                window: irect(&wr),
                monitor: irect(&mi.rcMonitor),
                has_caption: GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION,
                is_shell: class_is_shell(hwnd),
            })
        } else {
            haven_api::FullscreenKind::default()
        };
        Some(ForegroundInfo {
            exe,
            app_id: None,
            title,
            window: hwnd_id(hwnd),
            game: looks_like_game(fullscreen, in_library),
            fullscreen,
            elevated,
        })
    }
}

#[derive(Debug, Default)]
pub struct WinForeground;

impl Foreground for WinForeground {
    fn current(&self) -> Option<ForegroundInfo> {
        // SAFETY: plain query.
        info_for(unsafe { GetForegroundWindow() })
    }
}

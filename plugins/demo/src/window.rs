//! The plugin's own window: a minimal Win32 window that is brought to the front and closes by
//! itself after a moment. The host calls `AllowSetForegroundWindow` for the plugin before every
//! invoke, which is what makes the foreground switch legal.

use haven_plugin_sdk::protocol::rpc::RpcError;

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::sync::mpsc;
    use std::thread;

    use haven_plugin_sdk::protocol::rpc::RpcError;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{COLOR_WINDOW, GetSysColorBrush};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetForegroundWindow, GetMessageW, IDC_ARROW, LoadCursorW, MSG, PostQuitMessage,
        RegisterClassW, SW_SHOW, SetForegroundWindow, SetTimer, ShowWindow, TranslateMessage,
        WM_DESTROY, WM_TIMER, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };

    const CLOSE_AFTER_MS: u32 = 1500;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        // SAFETY: called by the system with the arguments of a message for our window.
        unsafe {
            match msg {
                WM_TIMER => {
                    DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }

    /// Creates the window on its own thread, brings it to the front and returns whether it
    /// became the foreground window.
    pub fn open() -> Result<bool, RpcError> {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("demo-window".to_owned())
            .spawn(move || {
                // SAFETY: plain Win32 calls on this thread; every pointer passed is valid for
                // the duration of its call and the window never leaves the thread.
                unsafe {
                    let instance = GetModuleHandleW(std::ptr::null());
                    let class = wide("HavenDemoWindow");
                    let wc = WNDCLASSW {
                        style: 0,
                        lpfnWndProc: Some(wndproc),
                        cbClsExtra: 0,
                        cbWndExtra: 0,
                        hInstance: instance,
                        hIcon: std::ptr::null_mut(),
                        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                        hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                        lpszMenuName: std::ptr::null(),
                        lpszClassName: class.as_ptr(),
                    };
                    RegisterClassW(&raw const wc);
                    let title = wide("Haven demo window");
                    let hwnd = CreateWindowExW(
                        0,
                        class.as_ptr(),
                        title.as_ptr(),
                        WS_OVERLAPPEDWINDOW,
                        CW_USEDEFAULT,
                        CW_USEDEFAULT,
                        360,
                        160,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        instance,
                        std::ptr::null(),
                    );
                    if hwnd.is_null() {
                        let _ = tx.send(false);
                        return;
                    }
                    ShowWindow(hwnd, SW_SHOW);
                    SetForegroundWindow(hwnd);
                    SetTimer(hwnd, 1, CLOSE_AFTER_MS, None);
                    let _ = tx.send(GetForegroundWindow() == hwnd);
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                        TranslateMessage(&raw const msg);
                        DispatchMessageW(&raw const msg);
                    }
                }
            })
            .map_err(|e| RpcError::internal(e.to_string()))?;
        rx.recv().map_err(|_| RpcError::internal("the window thread ended early"))
    }
}

/// Opens the demo window; `Ok(true)` when it came to the foreground.
#[cfg(windows)]
pub fn open() -> Result<bool, RpcError> {
    imp::open()
}

/// Opens the demo window; not available on this platform.
#[cfg(not(windows))]
pub fn open() -> Result<bool, RpcError> {
    Err(RpcError::method_not_found("the window action is only implemented on Windows"))
}

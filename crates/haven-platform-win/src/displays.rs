//! `Displays`: monitors with their per-monitor DPI.

use std::ptr;

use haven_api::{Displays, DpiScale, MonitorId, MonitorInfo, Point, Rect};
use windows_sys::Win32::Foundation::{LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
    HDC, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFO, MONITORINFOEXW, MonitorFromPoint,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

const MONITORINFOF_PRIMARY: u32 = 1;

pub fn rect_of(r: &RECT) -> Rect {
    Rect::new(
        r.left as f32,
        r.top as f32,
        (r.right - r.left) as f32,
        (r.bottom - r.top) as f32,
    )
}

/// Monitor facts for one handle.
pub fn monitor_info(h: HMONITOR) -> Option<MonitorInfo> {
    // SAFETY: `mi` is a zeroed `MONITORINFOEXW` with its size set; the handle is only read.
    unsafe {
        let mut mi: MONITORINFOEXW = std::mem::zeroed();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(h, (&raw mut mi).cast::<MONITORINFO>()) == 0 {
            return None;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &raw mut dx, &raw mut dy) != 0 {
            dx = 96;
        }
        let mut dm: DEVMODEW = std::mem::zeroed();
        dm.dmSize = size_of::<DEVMODEW>() as u16;
        let hz = if EnumDisplaySettingsW(mi.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &raw mut dm)
            != 0
        {
            dm.dmDisplayFrequency
        } else {
            0
        };
        Some(MonitorInfo {
            id: MonitorId(h as usize as u64),
            rect: rect_of(&mi.monitorInfo.rcMonitor),
            work_area: rect_of(&mi.monitorInfo.rcWork),
            dpi_scale: DpiScale(dx as f32 / 96.0),
            refresh_hz: hz,
            primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        })
    }
}

unsafe extern "system" fn collect(h: HMONITOR, _dc: HDC, _r: *mut RECT, lp: LPARAM) -> i32 {
    // SAFETY: `lp` is the `Vec` passed by `monitors()` below, alive for the whole enumeration.
    let out = unsafe { &mut *(lp as *mut Vec<MonitorInfo>) };
    if let Some(m) = monitor_info(h) {
        out.push(m);
    }
    1
}

/// All monitors, the primary one first.
pub fn list_monitors() -> Vec<MonitorInfo> {
    let mut out: Vec<MonitorInfo> = Vec::new();
    // SAFETY: the callback only touches the `Vec` behind the pointer we pass.
    unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(collect),
            (&raw mut out) as LPARAM,
        );
    }
    out.sort_by_key(|m| !m.primary);
    out
}

#[derive(Debug, Default)]
pub struct WinDisplays;

impl Displays for WinDisplays {
    fn monitors(&self) -> Vec<MonitorInfo> {
        list_monitors()
    }

    fn at_point(&self, p: Point) -> Option<MonitorInfo> {
        // SAFETY: plain query by value.
        let h = unsafe {
            MonitorFromPoint(
                POINT {
                    x: p.x.round() as i32,
                    y: p.y.round() as i32,
                },
                MONITOR_DEFAULTTONULL,
            )
        };
        if h.is_null() { None } else { monitor_info(h) }
    }
}

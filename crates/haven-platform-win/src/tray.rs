//! `Tray`: a notification-area icon with a menu, on its own thread and hidden window. The icon
//! is added again when Explorer restarts (`TaskbarCreated`).

use std::ptr;
use std::sync::Arc;

use haven_api::{
    Clock, PluginId, PlatformEvent, PlatformResult, Sink, ToastKind, Tray, TrayCommand, TrayLevel,
    TrayStatus,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
    GetDC, ReleaseDC,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, DestroyWindow,
    GetCursorPos, HICON, ICONINFO, MF_DISABLED, MF_SEPARATOR, MF_STRING, PostMessageW,
    RegisterWindowMessageW, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, WM_APP, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP,
};

use crate::host::{Handler, LoopThread, create_hidden_window, register_class};
use crate::shared::Shared;
use crate::util::{SinkCell, last_error, wide};

const WM_TRAY: u32 = WM_APP + 1;
const ICON_ID: u32 = 1;
const ICON_SIZE: i32 = 32;
const ID_OPEN_CONFIG: usize = 1;
const ID_RELOAD: usize = 2;
const ID_QUIT: usize = 3;
const ID_SHOW_LOG: usize = 4;
const ID_CONFIG_REFERENCE: usize = 5;
const ID_PAUSE: usize = 6;
const ID_RESUME: usize = 7;
const ID_PLUGIN_BASE: usize = 100;

/// The menu entry that pauses haven, or takes the pause back.
fn pause_item(paused_by_hand: bool) -> (usize, &'static str) {
    if paused_by_hand {
        (ID_RESUME, "Resume haven")
    } else {
        (ID_PAUSE, "Pause haven")
    }
}

/// What the entry `id` of [`pause_item`] asks for. Two ids, so that a click on a menu that has
/// just changed cannot do the opposite of what it said.
fn pause_command(id: usize) -> Option<TrayCommand> {
    match id {
        ID_PAUSE => Some(TrayCommand::Pause),
        ID_RESUME => Some(TrayCommand::Resume),
        _ => None,
    }
}

/// Icon pixels (BGRA, straight alpha, `size` x `size`): a disc in the colour of the level.
pub fn render_icon_bgra(level: TrayLevel, size: i32) -> Vec<u8> {
    let (red, green, blue) = match level {
        TrayLevel::Ok => (60u8, 180u8, 90u8),
        TrayLevel::Degraded => (230, 170, 40),
        TrayLevel::Failed => (220, 60, 60),
    };
    let centre = (size as f32 - 1.0) / 2.0;
    let radius = size as f32 / 2.0 - 1.5;
    let mut px = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 - centre).powi(2) + (y as f32 - centre).powi(2)).sqrt();
            // one pixel wide soft edge
            let cover = (radius + 0.5 - d).clamp(0.0, 1.0);
            let ring = d > radius - 2.0;
            let (pr, pg, pb) = if ring { (red / 2, green / 2, blue / 2) } else { (red, green, blue) };
            px.extend([pb, pg, pr, (cover * 255.0) as u8]);
        }
    }
    px
}

fn make_icon(level: TrayLevel) -> Option<HICON> {
    let px = render_icon_bgra(level, ICON_SIZE);
    // SAFETY: the DIB section is written within its size; the bitmaps are deleted after the
    // icon copied them.
    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: ICON_SIZE,
            biHeight: -ICON_SIZE,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits = ptr::null_mut();
        let screen = GetDC(ptr::null_mut());
        let color = CreateDIBSection(screen, &raw const bmi, DIB_RGB_COLORS, &raw mut bits, ptr::null_mut(), 0);
        ReleaseDC(ptr::null_mut(), screen);
        if color.is_null() || bits.is_null() {
            return None;
        }
        ptr::copy_nonoverlapping(px.as_ptr(), bits.cast::<u8>(), px.len());
        let mask = CreateBitmap(ICON_SIZE, ICON_SIZE, 1, 1, ptr::null());
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&raw const info);
        DeleteObject(color);
        DeleteObject(mask);
        (!icon.is_null()).then_some(icon)
    }
}

struct State {
    hwnd: HWND,
    icons: [HICON; 3],
    status: TrayStatus,
    taskbar_created: u32,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
}

fn level_index(l: TrayLevel) -> usize {
    match l {
        TrayLevel::Ok => 0,
        TrayLevel::Degraded => 1,
        TrayLevel::Failed => 2,
    }
}

impl State {
    fn nid(&self) -> NOTIFYICONDATAW {
        // SAFETY: an all-zero `NOTIFYICONDATAW` is a valid empty value.
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = ICON_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = self.icons[level_index(self.status.level)];
        let tip = if self.status.tooltip.is_empty() {
            "haven".to_owned()
        } else {
            format!("haven: {}", self.status.tooltip)
        };
        for (d, s) in nid.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
            *d = s;
        }
        nid
    }

    fn add(&self) {
        let nid = self.nid();
        // SAFETY: a fully initialised notification struct.
        unsafe { Shell_NotifyIconW(NIM_ADD, &raw const nid) };
    }

    fn modify(&self) {
        let nid = self.nid();
        // SAFETY: a fully initialised notification struct.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &raw const nid) };
    }

    fn balloon(&self, kind: ToastKind, text: &str) {
        let mut nid = self.nid();
        nid.uFlags |= NIF_INFO;
        nid.dwInfoFlags = match kind {
            ToastKind::Info => NIIF_INFO,
            ToastKind::Warning => NIIF_WARNING,
            ToastKind::Error => NIIF_ERROR,
        };
        for (d, s) in nid.szInfoTitle.iter_mut().zip("haven".encode_utf16()) {
            *d = s;
        }
        for (d, s) in nid.szInfo.iter_mut().zip(text.encode_utf16().take(255)) {
            *d = s;
        }
        // SAFETY: a fully initialised notification struct.
        let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &raw const nid) };
        if ok == 0 {
            tracing::warn!(target: "tray", "balloon was refused by the shell: {text}");
        } else {
            tracing::debug!(target: "tray", "balloon sent: {text}");
        }
    }

    fn command(&self, c: TrayCommand) {
        self.sink.post(PlatformEvent::Tray {
            command: c,
            at: self.shared.clock.now(),
        });
    }

    fn show_menu(&self) {
        // SAFETY: the menu is created, shown modally and destroyed here; strings are
        // NUL-terminated and outlive `AppendMenuW`, which copies them.
        let chosen = unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let item = |id: usize, text: &str| {
                AppendMenuW(menu, MF_STRING, id, wide(text).as_ptr());
            };
            if !self.status.tooltip.is_empty() {
                AppendMenuW(menu, MF_STRING | MF_DISABLED, 0, wide(&self.status.tooltip).as_ptr());
                AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            }
            let (id, text) = pause_item(self.status.paused_by_hand);
            item(id, text);
            item(ID_OPEN_CONFIG, "Settings");
            item(ID_CONFIG_REFERENCE, "Config reference");
            item(ID_RELOAD, "Reload");
            item(ID_SHOW_LOG, "Show log");
            for (i, p) in self.status.restartable.iter().enumerate() {
                item(ID_PLUGIN_BASE + i, &format!("Restart plugin {p}"));
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            item(ID_QUIT, "Quit");
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&raw mut pt);
            // required so the menu closes when the user clicks elsewhere
            SetForegroundWindow(self.hwnd);
            let id = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                ptr::null(),
            );
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            id as usize
        };
        match chosen {
            ID_OPEN_CONFIG => self.command(TrayCommand::OpenConfig),
            ID_CONFIG_REFERENCE => self.command(TrayCommand::ConfigReference),
            ID_RELOAD => self.command(TrayCommand::Reload),
            ID_SHOW_LOG => self.command(TrayCommand::ShowLog),
            ID_QUIT => self.command(TrayCommand::Quit),
            ID_PAUSE | ID_RESUME => {
                if let Some(command) = pause_command(chosen) {
                    self.command(command);
                }
            }
            n if n >= ID_PLUGIN_BASE => {
                if let Some(p) = self.status.restartable.get(n - ID_PLUGIN_BASE) {
                    self.command(TrayCommand::RestartPlugin(p.clone()));
                }
            }
            _ => {}
        }
    }
}

impl Handler for State {
    fn init(&mut self) -> PlatformResult<()> {
        let class = register_class("HavenTray");
        self.hwnd = create_hidden_window(&class)?;
        for (i, l) in [TrayLevel::Ok, TrayLevel::Degraded, TrayLevel::Failed].into_iter().enumerate() {
            self.icons[i] = make_icon(l).ok_or_else(|| last_error("CreateIconIndirect"))?;
        }
        // SAFETY: NUL-terminated message name.
        self.taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
        self.add();
        Ok(())
    }

    fn message(&mut self, _h: HWND, msg: u32, _wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if msg == WM_TRAY {
            match lp as u32 {
                WM_RBUTTONUP => self.show_menu(),
                WM_LBUTTONDBLCLK => self.command(TrayCommand::OpenConfig),
                _ => {}
            }
            return Some(0);
        }
        if self.taskbar_created != 0 && msg == self.taskbar_created {
            self.add();
            return Some(0);
        }
        None
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if !self.hwnd.is_null() {
            let nid = self.nid();
            // SAFETY: removes our icon and destroys what this thread created.
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &raw const nid);
                DestroyWindow(self.hwnd);
            }
        }
        for i in self.icons {
            if !i.is_null() {
                // SAFETY: created by `make_icon`, destroyed once.
                unsafe { DestroyIcon(i) };
            }
        }
    }
}

pub struct WinTray {
    thread: LoopThread<State>,
    sink: Arc<SinkCell>,
}

impl WinTray {
    /// Starts the tray thread and adds the icon.
    pub fn new(shared: &Arc<Shared>) -> PlatformResult<Self> {
        let sink = Arc::new(SinkCell::default());
        let (s, sh) = (Arc::clone(&sink), Arc::clone(shared));
        let thread = LoopThread::spawn("haven-tray", Arc::clone(&sink), shared.clock(), move || {
            State {
                hwnd: ptr::null_mut(),
                icons: [ptr::null_mut(); 3],
                status: TrayStatus {
                    level: TrayLevel::Ok,
                    tooltip: String::new(),
                    restartable: Vec::<PluginId>::new(),
                    paused_by_hand: false,
                },
                taskbar_created: 0,
                sink: s,
                shared: sh,
            }
        })?;
        Ok(Self { thread, sink })
    }
}

impl Tray for WinTray {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.sink.set(sink);
    }

    fn set_status(&self, status: &TrayStatus) {
        let st = status.clone();
        self.thread.run(move |s| {
            s.status = st;
            s.modify();
        });
    }

    fn balloon(&self, kind: ToastKind, text: &str) {
        let text = text.to_owned();
        self.thread.run(move |s| s.balloon(kind, &text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(v: &[u8], size: i32, x: i32, y: i32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [v[i], v[i + 1], v[i + 2], v[i + 3]]
    }

    #[test]
    fn icon_is_a_disc_with_transparent_corners() {
        let v = render_icon_bgra(TrayLevel::Failed, 32);
        assert_eq!(v.len(), 32 * 32 * 4);
        assert_eq!(px(&v, 32, 0, 0)[3], 0);
        assert_eq!(px(&v, 32, 31, 31)[3], 0);
        let c = px(&v, 32, 16, 16);
        assert_eq!(c[3], 255);
        // BGRA: red dominates for a failed level
        assert!(c[2] > c[1] && c[2] > c[0]);
    }

    #[test]
    fn a_pause_by_hand_turns_pause_into_resume() {
        for (paused, text, command) in [
            (false, "Pause haven", TrayCommand::Pause),
            (true, "Resume haven", TrayCommand::Resume),
        ] {
            let (id, label) = pause_item(paused);
            assert_eq!(label, text);
            assert_eq!(pause_command(id), Some(command));
        }
        assert_eq!(pause_command(ID_QUIT), None);
    }

    #[test]
    fn levels_have_different_colours() {
        let a = render_icon_bgra(TrayLevel::Ok, 16);
        let b = render_icon_bgra(TrayLevel::Degraded, 16);
        assert_ne!(px(&a, 16, 8, 8), px(&b, 16, 8, 8));
    }
}

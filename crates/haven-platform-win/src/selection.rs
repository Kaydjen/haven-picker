//! `SelectionReader`: copy the selection with Ctrl+C, read it from the clipboard and put the old
//! clipboard back (all formats), tagged so clipboard history and cloud sync skip our writes.

use std::ptr;
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use haven_api::{Clipboard, PlatformError, PlatformResult, SelectionReader};
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

use crate::input::{send_key, WinInjector};
use crate::keymap::VK_CONTROL;
use crate::shared::Shared;
use crate::util::wide;

const CF_UNICODETEXT: u32 = 13;
/// Formats the system derives from Unicode text; not worth saving.
const DERIVED_FROM_TEXT: [u32; 3] = [1, 7, 16];
const MAX_FORMAT_BYTES: usize = 32 << 20;
/// Formats whose handles are not global memory (GDI objects, private ranges).
const HANDLE_FORMATS: [u32; 4] = [2, 3, 9, 14];
const CHORD_WAIT: Duration = Duration::from_millis(500);
const COPY_WAIT: Duration = Duration::from_millis(400);
/// The clipboard counts as settled when its sequence number stayed for this long.
const SETTLE: Duration = Duration::from_millis(6);
/// Markers that keep a write out of Win+V history, cloud sync and clipboard monitors.
const EXCLUDE_FORMATS: [&str; 3] = [
    "ExcludeClipboardContentFromMonitorProcessing",
    "CanIncludeInClipboardHistory",
    "CanUploadToCloudClipboard",
];

/// One saved clipboard format.
pub type Snapshot = Vec<(u32, Vec<u8>)>;

pub fn is_handle_format(f: u32) -> bool {
    HANDLE_FORMATS.contains(&f) || matches!(f, 0x80..=0x8E | 0x200..=0x3FF)
}

/// The clipboard is put back only when nothing else wrote to it since our copy.
pub fn restore_allowed(seq_after_copy: u32, seq_now: u32) -> bool {
    seq_after_copy == seq_now
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Option<Self> {
        for _ in 0..20 {
            // SAFETY: opens the clipboard for the current task; closed in `Drop`.
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Some(Self);
            }
            sleep(Duration::from_millis(5));
        }
        None
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: we hold the clipboard open.
        unsafe { CloseClipboard() };
    }
}

/// Saves every global-memory format of the clipboard.
pub fn snapshot() -> PlatformResult<Snapshot> {
    let _g = ClipboardGuard::open()
        .ok_or_else(|| PlatformError::new("clipboard_busy", "cannot open the clipboard"))?;
    let mut out = Vec::new();
    // SAFETY: the clipboard is open for the whole block; handles from `GetClipboardData` are
    // owned by the system and only read under `GlobalLock`.
    unsafe {
        let has_text = IsClipboardFormatAvailable(CF_UNICODETEXT) != 0;
        let mut f = 0;
        loop {
            f = EnumClipboardFormats(f);
            if f == 0 {
                break;
            }
            if is_handle_format(f) || (has_text && DERIVED_FROM_TEXT.contains(&f)) {
                continue;
            }
            let h = GetClipboardData(f);
            if h.is_null() {
                continue;
            }
            let size = GlobalSize(h);
            if size == 0 || size > MAX_FORMAT_BYTES {
                continue;
            }
            let p = GlobalLock(h).cast::<u8>();
            if !p.is_null() {
                out.push((f, std::slice::from_raw_parts(p, size).to_vec()));
                GlobalUnlock(h);
            }
        }
    }
    Ok(out)
}

fn put(format: u32, bytes: &[u8]) {
    // SAFETY: the clipboard is open (caller); the block is filled before it is handed over and
    // freed if the system refuses it.
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
        if mem.is_null() {
            return;
        }
        let p = GlobalLock(mem).cast::<u8>();
        if p.is_null() {
            GlobalFree(mem);
            return;
        }
        ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        GlobalUnlock(mem);
        if SetClipboardData(format, mem as HANDLE).is_null() {
            GlobalFree(mem);
        }
    }
}

/// Replaces the clipboard with `items` plus the exclusion markers.
pub fn write_tagged(items: &Snapshot) -> PlatformResult<()> {
    let _g = ClipboardGuard::open()
        .ok_or_else(|| PlatformError::new("clipboard_busy", "cannot open the clipboard"))?;
    // SAFETY: the clipboard is open; plain calls.
    unsafe {
        EmptyClipboard();
        for (f, b) in items {
            put(*f, b);
        }
        for name in EXCLUDE_FORMATS {
            let id = RegisterClipboardFormatW(wide(name).as_ptr());
            if id != 0 {
                put(id, &[0, 0, 0, 0]);
            }
        }
    }
    Ok(())
}

fn read_unicode_text() -> Option<String> {
    let _g = ClipboardGuard::open()?;
    // SAFETY: the clipboard is open; the text is read under `GlobalLock` within its size.
    unsafe {
        let h = GetClipboardData(CF_UNICODETEXT);
        if h.is_null() {
            return None;
        }
        let max = GlobalSize(h) / 2;
        let p = GlobalLock(h).cast::<u16>();
        if p.is_null() {
            return None;
        }
        let mut n = 0;
        while n < max && *p.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        GlobalUnlock(h);
        Some(s)
    }
}

fn seq() -> u32 {
    // SAFETY: plain query.
    unsafe { GetClipboardSequenceNumber() }
}

/// Waits until the sequence number differs from `before`; returns it once it stopped changing.
fn wait_for_copy(before: u32) -> Option<u32> {
    let start = Instant::now();
    while seq() == before {
        if start.elapsed() > COPY_WAIT {
            return None;
        }
        sleep(Duration::from_millis(1));
    }
    let mut cur = seq();
    let mut since = Instant::now();
    while since.elapsed() < SETTLE {
        sleep(Duration::from_millis(1));
        let now = seq();
        if now != cur {
            cur = now;
            since = Instant::now();
        }
    }
    Some(cur)
}

pub struct WinSelection {
    injector: WinInjector,
}

impl WinSelection {
    pub fn new(shared: &Arc<Shared>) -> Self {
        Self {
            injector: WinInjector::new(shared),
        }
    }
}

impl SelectionReader for WinSelection {
    fn read(&self) -> PlatformResult<String> {
        if !self.injector.wait_chord_released(CHORD_WAIT) {
            return Err(PlatformError::new(
                "timeout",
                "the menu hotkey is still held, nothing was copied",
            ));
        }
        let saved = snapshot()?;
        let before = seq();
        let copy = (|| {
            send_key(VK_CONTROL, false)?;
            let r = send_key(0x43, false).and_then(|()| {
                sleep(Duration::from_millis(2));
                send_key(0x43, true)
            });
            let _ = send_key(VK_CONTROL, true);
            r
        })();
        copy?;
        let Some(after_copy) = wait_for_copy(before) else {
            // nothing was copied: no selection, or the app does not copy on Ctrl+C
            return Ok(String::new());
        };
        let text = read_unicode_text().unwrap_or_default();
        if restore_allowed(after_copy, seq()) {
            write_tagged(&saved)?;
        }
        Ok(text)
    }
}

/// `Clipboard`: Unicode text only; writes carry the exclusion markers.
#[derive(Debug, Default)]
pub struct WinClipboard;

impl Clipboard for WinClipboard {
    fn get(&self) -> PlatformResult<Option<String>> {
        // `None` for an empty clipboard or one without text; a busy clipboard is `None` too.
        Ok(read_unicode_text())
    }

    fn set(&self, text: &str) -> PlatformResult<()> {
        let mut bytes: Vec<u8> = text
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        bytes.extend([0, 0]);
        write_tagged(&vec![(CF_UNICODETEXT, bytes)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_only_when_nobody_wrote_meanwhile() {
        assert!(restore_allowed(10, 10));
        assert!(!restore_allowed(10, 11));
    }

    #[test]
    fn gdi_and_private_formats_are_not_saved() {
        for f in [2, 3, 9, 14, 0x80, 0x8E, 0x200, 0x3FF] {
            assert!(is_handle_format(f), "{f}");
        }
        for f in [1, 8, 13, 15, 17, 0xC000] {
            assert!(!is_handle_format(f), "{f}");
        }
    }
}

//! Win32 pieces of the guard process: the heartbeat counter in shared memory, a handle on the
//! watched process, and the few calls around them. Nothing here decides anything.

use std::io;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, SetProcessShutdownParameters, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
    SM_SHUTTINGDOWN,
};

use crate::util::wide;

/// Size of the shared block; only the first eight bytes (the counter) are used.
const BLOCK: u32 = 64;

/// The exit code of a process that the guard ended because it hung.
pub const HUNG_EXIT_CODE: u32 = 0xDEAD;

fn vitals_name(pid: u32) -> String {
    format!("Local\\haven-vitals-{pid}")
}

/// A counter in named shared memory: the watched process raises it, the guard reads it.
#[derive(Debug)]
pub struct Vitals {
    mapping: HANDLE,
    view: *mut AtomicU64,
}

// SAFETY: the view is shared memory touched only through atomic operations; the handle is a
// plain kernel reference closed once on drop.
unsafe impl Send for Vitals {}
unsafe impl Sync for Vitals {}

impl Vitals {
    /// Creates the block of process `pid` (the calling process).
    pub fn create(pid: u32) -> io::Result<Self> {
        let name = wide(&vitals_name(pid));
        // SAFETY: valid NUL-terminated name; a pagefile-backed mapping of `BLOCK` bytes.
        let mapping = unsafe {
            CreateFileMappingW(INVALID_HANDLE_VALUE, ptr::null(), PAGE_READWRITE, 0, BLOCK, name.as_ptr())
        };
        Self::map(mapping)
    }

    /// Opens the block of process `pid`; `None` while it does not exist yet.
    pub fn open(pid: u32) -> Option<Self> {
        let name = wide(&vitals_name(pid));
        // SAFETY: valid NUL-terminated name.
        let mapping = unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr()) };
        Self::map(mapping).ok()
    }

    fn map(mapping: HANDLE) -> io::Result<Self> {
        if mapping.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `mapping` is a live mapping of at least `BLOCK` bytes.
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, BLOCK as usize) };
        if view.Value.is_null() {
            let e = io::Error::last_os_error();
            // SAFETY: closing the handle just obtained.
            unsafe { CloseHandle(mapping) };
            return Err(e);
        }
        Ok(Self { mapping, view: view.Value.cast::<AtomicU64>() })
    }

    /// "I am alive": raises the counter.
    pub fn beat(&self) {
        // SAFETY: `view` points to at least eight aligned bytes that live as long as `self`.
        unsafe { &*self.view }.fetch_add(1, Ordering::Relaxed);
    }

    pub fn read(&self) -> u64 {
        // SAFETY: as in `beat`.
        unsafe { &*self.view }.load(Ordering::Relaxed)
    }
}

impl Drop for Vitals {
    fn drop(&mut self) {
        // SAFETY: the view and the handle belong to `self` and are released once.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view.cast() });
            CloseHandle(self.mapping);
        }
    }
}

/// A handle on another process: wait for it, end it.
#[derive(Debug)]
pub struct ProcessHandle(HANDLE);

// SAFETY: a process handle is a kernel reference closed once on drop.
unsafe impl Send for ProcessHandle {}

impl ProcessHandle {
    /// `None` when the process does not exist (any more) or cannot be opened.
    pub fn open(pid: u32) -> Option<Self> {
        // SAFETY: plain call; the result is checked.
        let h = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                0,
                pid,
            )
        };
        (!h.is_null()).then_some(Self(h))
    }

    /// Waits up to `ms`; the exit code once the process has ended, `None` while it runs.
    pub fn wait(&self, ms: u32) -> Option<u32> {
        // SAFETY: the handle is valid for the life of `self`.
        if unsafe { WaitForSingleObject(self.0, ms) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0u32;
        // SAFETY: as above; `code` is a valid out pointer.
        if unsafe { GetExitCodeProcess(self.0, &raw mut code) } == 0 {
            return Some(1);
        }
        Some(code)
    }

    /// Ends the process at once, with [`HUNG_EXIT_CODE`].
    pub fn terminate(&self) {
        // SAFETY: the handle is valid for the life of `self`.
        unsafe { TerminateProcess(self.0, HUNG_EXIT_CODE) };
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        // SAFETY: the handle belongs to `self` and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Windows is logging off or shutting down: processes are about to be ended on purpose.
pub fn session_ending() -> bool {
    // SAFETY: plain query.
    unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}

/// Asks to be ended after the ordinary programs at logoff and shutdown.
pub fn end_last_at_shutdown() {
    // SAFETY: plain call; 0x100 is the lowest level, ended last.
    unsafe { SetProcessShutdownParameters(0x100, 0) };
}

/// A plain message box (Windows toasts may be off); returns when it is closed.
pub fn message_box(title: &str, text: &str) {
    let (title, text) = (wide(title), wide(text));
    // SAFETY: valid NUL-terminated strings; no owner window.
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_counter_is_shared_between_two_views() {
        let pid = std::process::id() ^ 0x5A5A_0000;
        let a = Vitals::create(pid).unwrap();
        let b = Vitals::open(pid).expect("opens");
        assert_eq!(b.read(), 0);
        a.beat();
        a.beat();
        assert_eq!(b.read(), 2);
        drop(a);
        assert_eq!(b.read(), 2, "the block outlives its creator while a view is open");
        assert!(Vitals::open(pid ^ 1).is_none());
    }

    #[test]
    fn a_missing_process_cannot_be_opened() {
        assert!(ProcessHandle::open(u32::MAX - 3).is_none());
    }
}

//! The "Open" dialog of Windows, to choose a program.

use std::path::PathBuf;
use std::ptr;

use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
    OFN_NOCHANGEDIR, OFN_NODEREFERENCELINKS, OPENFILENAMEW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::util::wide;

/// Room for the longest path Windows knows.
const LONGEST: usize = 32_768;

/// Shows the dialog over the window in front, if it is ours, and waits for the answer; `None`
/// when it was cancelled. A shortcut is taken as it is, because it may start its program with
/// options.
pub fn choose_program() -> Result<Option<PathBuf>, String> {
    // Pairs of words and patterns, each ended by a NUL; `wide` adds the one that ends the list.
    let filter = wide("Programs and shortcuts\0*.exe;*.lnk;*.bat;*.cmd;*.com\0All files\0*.*\0");
    let title = wide("Choose a program");
    let mut file = vec![0u16; LONGEST];
    // SAFETY: an all-zero struct is valid; every pointer put into it outlives the call.
    unsafe {
        let front = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(front, &raw mut pid);
        let mut dialog: OPENFILENAMEW = std::mem::zeroed();
        dialog.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        dialog.hwndOwner = if pid == GetCurrentProcessId() { front } else { ptr::null_mut() };
        dialog.lpstrFilter = filter.as_ptr();
        dialog.nFilterIndex = 1;
        dialog.lpstrFile = file.as_mut_ptr();
        dialog.nMaxFile = LONGEST as u32;
        dialog.lpstrTitle = title.as_ptr();
        dialog.Flags = OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_HIDEREADONLY
            | OFN_NOCHANGEDIR
            | OFN_NODEREFERENCELINKS;
        if GetOpenFileNameW(&raw mut dialog) == 0 {
            return match CommDlgExtendedError() {
                0 => Ok(None),
                code => Err(format!("the file dialog failed with error {code:#x}")),
            };
        }
    }
    let end = file.iter().position(|c| *c == 0).unwrap_or(file.len());
    Ok(Some(PathBuf::from(String::from_utf16_lossy(&file[..end]))))
}

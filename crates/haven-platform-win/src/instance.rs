//! Named mutex used to detect a running instance.

use std::iter;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows_sys::Win32::System::Threading::CreateMutexW;

#[derive(Debug, thiserror::Error)]
pub enum MutexError {
    #[error("cannot create mutex `{name}`: Windows error {code}")]
    Create { name: String, code: u32 },
}

/// Holds a named mutex for as long as it lives.
#[derive(Debug)]
pub struct NamedMutex(HANDLE);

// SAFETY: a mutex handle is just a kernel object reference; it is only closed on drop.
unsafe impl Send for NamedMutex {}

impl NamedMutex {
    /// Create the mutex. `Ok(None)` means another process already holds a mutex of that name.
    pub fn acquire(name: &str) -> Result<Option<Self>, MutexError> {
        let wide: Vec<u16> = name.encode_utf16().chain(iter::once(0)).collect();
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 string that outlives the call; a null
        // security descriptor and `FALSE` for initial ownership are valid arguments.
        let (handle, code) = unsafe {
            let handle = CreateMutexW(ptr::null(), 0, wide.as_ptr());
            (handle, GetLastError())
        };
        if handle.is_null() {
            return Err(MutexError::Create {
                name: name.to_owned(),
                code,
            });
        }
        if code == ERROR_ALREADY_EXISTS {
            // SAFETY: `handle` was just returned by `CreateMutexW` and is not used afterwards.
            unsafe { CloseHandle(handle) };
            return Ok(None);
        }
        Ok(Some(Self(handle)))
    }
}

impl Drop for NamedMutex {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by `self` and closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

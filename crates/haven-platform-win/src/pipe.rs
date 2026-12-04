//! Security descriptor of the single-instance pipe: only the current user may use it.

use std::io;
use std::ptr;

use interprocess::os::windows::security_descriptor::SecurityDescriptor;
use widestring::U16CString;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::util::from_wide;

/// SID of the user running this process, as `S-1-5-21-...`.
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: the token handle is closed on every path; the buffer is 8-byte aligned and sized
    // by the first query; the string returned by `ConvertSidToStringSidW` is freed with
    // `LocalFree`.
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = (|| {
            let mut needed = 0u32;
            GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &raw mut needed);
            if needed == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
            if GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), needed, &raw mut needed)
                == 0
            {
                return Err(io::Error::last_os_error());
            }
            let user = &*buf.as_ptr().cast::<TOKEN_USER>();
            let mut s: *mut u16 = ptr::null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &raw mut s) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut len = 0;
            while *s.add(len) != 0 {
                len += 1;
            }
            let text = from_wide(std::slice::from_raw_parts(s, len));
            LocalFree(s.cast());
            Ok(text)
        })();
        CloseHandle(token);
        result
    }
}

/// SDDL of a protected DACL that gives full access to `sid` and nobody else.
pub fn sddl_for_sid(sid: &str) -> String {
    format!("D:P(A;;GA;;;{sid})")
}

/// SDDL of the single-instance pipe: the current user only.
pub fn pipe_sddl() -> io::Result<String> {
    Ok(sddl_for_sid(&current_user_sid()?))
}

/// The security descriptor to hand to the pipe listener: the current user only.
pub fn pipe_security_descriptor() -> io::Result<SecurityDescriptor> {
    let sddl = U16CString::from_str(pipe_sddl()?)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    SecurityDescriptor::deserialize(&sddl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use interprocess::local_socket::{
        GenericNamespaced, ListenerOptions, Stream, ToNsName, prelude::*,
    };
    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    use interprocess::os::windows::security_descriptor::AsSecurityDescriptorExt;

    const DACL_SECURITY_INFORMATION: u32 = 4;

    #[test]
    fn sid_looks_like_a_sid() {
        let sid = current_user_sid().unwrap();
        assert!(sid.starts_with("S-1-"), "{sid}");
        assert!(sid.len() > 8);
    }

    #[test]
    fn sddl_grants_only_the_user() {
        assert_eq!(sddl_for_sid("S-1-5-21-1"), "D:P(A;;GA;;;S-1-5-21-1)");
    }

    /// Do the two SID strings (either may be a well-known alias like `LA`) name the same SID?
    fn same_sid(a: &str, b: &str) -> bool {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
        use windows_sys::Win32::Security::EqualSid;
        let (wa, wb) = (crate::util::wide(a), crate::util::wide(b));
        let (mut pa, mut pb) = (std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: NUL-terminated inputs; the returned SIDs are freed with `LocalFree`.
        unsafe {
            let ok = ConvertStringSidToSidW(wa.as_ptr(), &raw mut pa) != 0
                && ConvertStringSidToSidW(wb.as_ptr(), &raw mut pb) != 0;
            let eq = ok && EqualSid(pa, pb) != 0;
            LocalFree(pa);
            LocalFree(pb);
            eq
        }
    }

    #[test]
    fn descriptor_holds_one_ace_for_the_current_user() {
        let sd = pipe_security_descriptor().unwrap();
        let text = sd
            .serialize(DACL_SECURITY_INFORMATION, widestring::U16CStr::to_string_lossy)
            .unwrap();
        let sid = current_user_sid().unwrap();
        // protected DACL with exactly one allow entry whose trustee is our SID (Windows may
        // print the SID as an alias such as `LA` for the local administrator)
        assert!(text.starts_with("D:P"), "{text}");
        assert_eq!(text.matches("(A;").count(), 1, "{text}");
        assert_eq!(text.matches("(D;").count(), 0, "{text}");
        let trustee = text
            .trim_end_matches(')')
            .rsplit(';')
            .next()
            .unwrap()
            .to_owned();
        assert!(same_sid(&trustee, &sid), "{text} does not name {sid}");
    }

    #[test]
    fn listener_with_the_descriptor_accepts_its_own_user() {
        let name = format!("haven-acl-test-{}", std::process::id());
        let ns = name.clone().to_ns_name::<GenericNamespaced>().unwrap();
        let listener = ListenerOptions::new()
            .name(ns)
            .security_descriptor(pipe_security_descriptor().unwrap())
            .create_sync()
            .unwrap();
        let ns2 = name.to_ns_name::<GenericNamespaced>().unwrap();
        let client = std::thread::spawn(move || Stream::connect(ns2).is_ok());
        assert!(listener.accept().is_ok());
        assert!(client.join().unwrap());
    }
}

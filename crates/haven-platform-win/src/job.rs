//! A job object that counts a process tree, and whether a process is still there.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JobObjectBasicAccountingInformation, QueryInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

/// A job this process has joined: everything it starts from then on is in the job from its
/// first moment. Nothing is ended when the job is closed.
#[derive(Debug)]
pub struct TreeJob(HANDLE);

impl TreeJob {
    pub fn join() -> io::Result<Self> {
        // SAFETY: an unnamed job with default rights; the result is checked.
        let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Self(job);
        // SAFETY: a live job handle and the pseudo handle of this process.
        if unsafe { AssignProcessToJobObject(job.0, GetCurrentProcess()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// How many processes of the job still run, this one included.
    pub fn running(&self) -> io::Result<u32> {
        // SAFETY: an all-zero value of this plain struct is valid; the size passed is its own.
        unsafe {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            let size = u32::try_from(size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>())
                .unwrap_or_default();
            let ok = QueryInformationJobObject(
                self.0,
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size,
                ptr::null_mut(),
            );
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(info.ActiveProcesses)
        }
    }
}

impl Drop for TreeJob {
    fn drop(&mut self) {
        // SAFETY: the handle belongs to `self` and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// `false` only when it is certain that no process of this id runs; a process that may not be
/// looked at (one with more rights) counts as running.
pub fn process_alive(pid: u32) -> bool {
    // SAFETY: the handle, when there is one, is waited on without blocking and closed.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return GetLastError() != ERROR_INVALID_PARAMETER;
        }
        let ended = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
        CloseHandle(process);
        !ended
    }
}

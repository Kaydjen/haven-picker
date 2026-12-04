//! The only place in the host with operating system specific code: process containment (a Job
//! Object on Windows, a process group on Linux), killing, and the foreground permission.

use std::io;
use std::process::Child;

#[cfg(windows)]
mod imp {
    use std::io;
    use std::mem;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// A job object that kills every assigned process when the last handle closes.
    #[derive(Debug)]
    pub struct Job(HANDLE);

    // SAFETY: a job handle is a kernel object reference; it is only closed on drop.
    unsafe impl Send for Job {}
    // SAFETY: the kernel serialises calls on the same handle.
    unsafe impl Sync for Job {}

    impl Job {
        pub fn new() -> io::Result<Job> {
            // SAFETY: null attributes and name are valid; the result is checked.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the struct is plain data for which all-zero is a valid value.
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `handle` is a live job handle; `info` outlives the call and the size
            // passed is the size of that struct.
            let ok = unsafe {
                SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                let err = io::Error::last_os_error();
                // SAFETY: the handle was created above and is not used afterwards.
                unsafe { CloseHandle(handle) };
                return Err(err);
            }
            Ok(Job(handle))
        }

        /// Called on the command before spawn.
        pub fn prepare(&self, cmd: &mut Command) {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        /// Called right after spawn.
        pub fn adopt(&self, child: &Child) -> io::Result<()> {
            // SAFETY: both handles are valid for the duration of the call.
            let ok = unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) };
            if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
        }

        /// Called when the process has been reaped.
        pub fn forget(&self, _pid: u32) {}
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle is owned by `self` and closed exactly once; closing the last
            // handle kills the assigned processes.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub fn kill(child: &mut Child) -> io::Result<()> {
        child.kill()
    }

    pub fn allow_set_foreground(pid: u32) {
        // SAFETY: plain call with a process id; failure is harmless and ignored.
        unsafe { AllowSetForegroundWindow(pid) };
    }
}

#[cfg(unix)]
mod imp {
    use std::io;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};
    use std::sync::Mutex;

    /// Process groups of the live plugins; all are killed when the job is dropped.
    #[derive(Debug, Default)]
    pub struct Job(Mutex<Vec<u32>>);

    fn kill_group(pid: u32) {
        if let Ok(pid) = i32::try_from(pid) {
            // SAFETY: plain signal call; a missing group only gives an error that is ignored.
            unsafe { libc::killpg(pid, libc::SIGKILL) };
        }
    }

    impl Job {
        pub fn new() -> io::Result<Job> {
            Ok(Job::default())
        }

        pub fn prepare(&self, cmd: &mut Command) {
            cmd.process_group(0);
        }

        pub fn adopt(&self, child: &Child) -> io::Result<()> {
            if let Ok(mut pids) = self.0.lock() {
                pids.push(child.id());
            }
            Ok(())
        }

        pub fn forget(&self, pid: u32) {
            if let Ok(mut pids) = self.0.lock() {
                pids.retain(|p| *p != pid);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            if let Ok(pids) = self.0.lock() {
                for pid in pids.iter() {
                    kill_group(*pid);
                }
            }
        }
    }

    pub fn kill(child: &mut Child) -> io::Result<()> {
        kill_group(child.id());
        child.kill()
    }

    pub fn allow_set_foreground(_pid: u32) {}
}

pub use imp::Job;

/// Kills the process (and on Linux its group).
pub fn kill(child: &mut Child) -> io::Result<()> {
    imp::kill(child)
}

/// Lets the process bring a window to the front (Windows only; no-op elsewhere).
pub fn allow_set_foreground(pid: u32) {
    imp::allow_set_foreground(pid);
}

/// Name of the per-OS table in `[rpc.<os>]`.
pub const OS_NAME: &str = if cfg!(windows) { "windows" } else { "linux" };


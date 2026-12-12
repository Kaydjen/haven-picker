use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    OpenProcess, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_CREATE_PROCESS,
    PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOEXW, UpdateProcThreadAttribute,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_MOUSE, MOUSEEVENTF_MOVE, SendInput,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, GetShellWindow, GetWindowThreadProcessId, SW_HIDE,
};

/// First argument of the helper process that opens a shell target (see [`open`]).
const HELPER_FLAG: &str = "--shell-open";

/// How long [`open`] waits for the helper (an administrator prompt may be waiting for the user).
const HELPER_WAIT_MS: u32 = 30_000;

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// Lets the program about to be started open in front of other windows. Windows only allows that
/// after the calling process was the last one to send input, so send a mouse move of zero first.
pub fn pass_foreground() {
    // SAFETY: an all-zero INPUT is valid; the fields that matter are set below.
    let mut nudge: INPUT = unsafe { std::mem::zeroed() };
    nudge.r#type = INPUT_MOUSE;
    nudge.Anonymous.mi.dwFlags = MOUSEEVENTF_MOVE;
    // SAFETY: one initialised event with its real size; failure is harmless.
    unsafe {
        SendInput(1, &raw const nudge, i32::try_from(size_of::<INPUT>()).unwrap_or_default());
        AllowSetForegroundWindow(ASFW_ANY);
    }
}

/// A process started by [`spawn`].
#[derive(Debug)]
pub struct Spawned {
    process: HANDLE,
    pub pid: u32,
}

impl Spawned {
    /// The exit code once the process has ended; `None` if it still runs after `ms`.
    pub fn wait(&self, ms: u32) -> Option<u32> {
        // SAFETY: the handle is valid for the life of `self`; `code` is a valid out pointer.
        unsafe {
            if WaitForSingleObject(self.process, ms) != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0;
            (GetExitCodeProcess(self.process, &raw mut code) != 0).then_some(code)
        }
    }

    pub fn wait_forever(&self) {
        let _ = self.wait(INFINITE);
    }
}

impl Drop for Spawned {
    fn drop(&mut self) {
        // SAFETY: the handle belongs to `self` and is closed once; the process keeps running.
        unsafe { CloseHandle(self.process) };
    }
}

/// How long [`spawn`] waits for the shell while Explorer restarts (it takes a second or two).
const SHELL_WAIT_MS: u64 = 5_000;
const SHELL_POLL_MS: u64 = 100;

/// The shell process, opened so that it can be named as a parent.
fn shell_process() -> Option<HANDLE> {
    // SAFETY: plain calls; every result is checked.
    let once = || unsafe {
        let window = GetShellWindow();
        if window.is_null() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, &raw mut pid);
        let h = OpenProcess(PROCESS_CREATE_PROCESS, 0, pid);
        (!h.is_null()).then_some(h)
    };
    for _ in 0..SHELL_WAIT_MS / SHELL_POLL_MS {
        if let Some(h) = once() {
            return Some(h);
        }
        std::thread::sleep(std::time::Duration::from_millis(SHELL_POLL_MS));
    }
    once()
}

/// `CreateProcessW` with the shell as the parent. `env` is a UTF-16 environment block. Fails if
/// there is no shell to hand the program to: it is never started as haven's own child.
pub fn spawn(
    command_line: &str,
    env: Option<&[u16]>,
    cwd: Option<&str>,
    show: u16,
    flags: u32,
) -> Result<Spawned, u32> {
    let Some(mut shell) = shell_process() else {
        return Err(windows_sys::Win32::Foundation::ERROR_NOT_FOUND);
    };
    let mut line = wide(command_line);
    let cwd = cwd.map(wide);
    let mut flags = flags | EXTENDED_STARTUPINFO_PRESENT;
    if env.is_some() {
        flags |= CREATE_UNICODE_ENVIRONMENT;
    }
    // SAFETY: the attribute list is sized by the first call, initialised in a buffer aligned for
    // pointers and deleted after use; `shell` outlives it. All other buffers outlive the call and
    // the command line is a mutable NUL-terminated copy as `CreateProcessW` requires.
    unsafe {
        let mut size = 0;
        InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &raw mut size);
        let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = buffer.as_mut_ptr().cast();
        let mut result = Err(0);
        if InitializeProcThreadAttributeList(list, 1, 0, &raw mut size) != 0 {
            let set = UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                (&raw mut shell).cast(),
                size_of::<HANDLE>(),
                ptr::null_mut(),
                ptr::null(),
            );
            if set != 0 {
                let mut si: STARTUPINFOEXW = std::mem::zeroed();
                si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
                si.StartupInfo.dwFlags = STARTF_USESHOWWINDOW;
                si.StartupInfo.wShowWindow = show;
                si.lpAttributeList = list;
                let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
                let ok = CreateProcessW(
                    ptr::null(),
                    line.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    flags,
                    env.map_or(ptr::null(), |e| e.as_ptr().cast()),
                    cwd.as_ref().map_or(ptr::null(), Vec::as_ptr),
                    (&raw const si).cast(),
                    &raw mut pi,
                );
                if ok != 0 {
                    CloseHandle(pi.hThread);
                    result = Ok(Spawned { process: pi.hProcess, pid: pi.dwProcessId });
                }
            }
            if result.is_err() {
                result = Err(GetLastError());
            }
            DeleteProcThreadAttributeList(list);
        } else {
            result = Err(GetLastError());
        }
        CloseHandle(shell);
        result
    }
}

/// `ShellExecute` (a shortcut, a document, a URL, a packaged app, the `runas` verb), done by a
/// short-lived copy of this executable that runs outside haven. The executable's `main` must call
/// [`helper_main`] first.
pub fn open(
    verb: &str,
    file: &str,
    params: Option<&str>,
    cwd: Option<&str>,
    show: i32,
) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let parts = [
        exe.to_string_lossy().into_owned(),
        HELPER_FLAG.to_owned(),
        verb.to_owned(),
        show.to_string(),
        file.to_owned(),
        params.unwrap_or_default().to_owned(),
        cwd.unwrap_or_default().to_owned(),
    ];
    let line = parts.iter().map(|p| quote(p)).collect::<Vec<_>>().join(" ");
    let helper = spawn(&line, None, None, SW_HIDE as u16, CREATE_NO_WINDOW)
        .map_err(error_text)?;
    match helper.wait(HELPER_WAIT_MS) {
        None | Some(0) => Ok(()),
        Some(code) => Err(error_text(code)),
    }
}

fn error_text(code: u32) -> String {
    io::Error::from_raw_os_error(code as i32).to_string()
}

/// Quotes one argument so `CommandLineToArgvW` reads it back unchanged.
fn quote(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        let n = if c == '"' { backslashes * 2 + 1 } else { backslashes };
        out.extend(std::iter::repeat_n('\\', n));
        out.push(c);
        backslashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// The helper side of [`open`]: the process exit code if the arguments ask for it, else `None`.
pub fn helper_main() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some(HELPER_FLAG) || args.len() != 6 {
        return None;
    }
    let (verb, file, params, cwd) =
        (wide(&args[1]), wide(&args[3]), wide(&args[4]), wide(&args[5]));
    let optional = |s: &Vec<u16>| if s.len() > 1 { s.as_ptr() } else { ptr::null() };
    pass_foreground();
    // SAFETY: a zeroed struct with its size set; every string outlives the call.
    let code = unsafe {
        CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.lpVerb = optional(&verb);
        info.lpFile = file.as_ptr();
        info.lpParameters = optional(&params);
        info.lpDirectory = optional(&cwd);
        info.nShow = args[2].parse().unwrap_or(1);
        if ShellExecuteExW(&raw mut info) == 0 { GetLastError() } else { 0 }
    };
    Some(code as i32)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn parent_of(pid: u32) -> u32 {
        let script =
            format!("(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').ParentProcessId");
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
            .expect("powershell");
        String::from_utf8_lossy(&out.stdout).trim().parse().expect("parent pid")
    }

    /// The guarantee of this crate: a started program is the shell's child, not ours, so ending
    /// our whole process tree cannot reach it.
    #[test]
    fn a_started_program_belongs_to_the_shell() {
        let mut shell = 0;
        // SAFETY: plain calls with a valid out pointer.
        unsafe { GetWindowThreadProcessId(GetShellWindow(), &raw mut shell) };
        if shell == 0 {
            return; // no desktop shell in this session
        }
        let p = spawn("ping.exe -n 30 127.0.0.1", None, None, SW_HIDE as u16, CREATE_NO_WINDOW)
            .expect("spawn");
        let parent = parent_of(p.pid);
        let _ = Command::new("taskkill").args(["/f", "/pid", &p.pid.to_string()]).output();
        assert_eq!(parent, shell);
        assert_ne!(parent, std::process::id());
    }
}

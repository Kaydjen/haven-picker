//! `Launcher`: `CreateProcessW` with an argument list (quoted for the child), `ShellExecuteW`
//! for documents, URLs and elevation.

use std::ptr;

use haven_api::{Launcher, PlatformError, PlatformResult, RunAction, ShellKind, WindowMode};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    DETACHED_PROCESS, INFINITE, PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, SW_HIDE, SW_SHOWMAXIMIZED, SW_SHOWMINNOACTIVE,
    SW_SHOWNORMAL,
};

use crate::cmdline::{build_command_line, build_env_block, quote_arg};
use crate::util::wide;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_BAD_EXE_FORMAT: u32 = 193;
const ERROR_ELEVATION_REQUIRED: u32 = 740;

fn show_cmd(w: Option<WindowMode>) -> i32 {
    match w {
        None | Some(WindowMode::Normal) => SW_SHOWNORMAL,
        Some(WindowMode::Minimized) => SW_SHOWMINNOACTIVE,
        Some(WindowMode::Maximized) => SW_SHOWMAXIMIZED,
        Some(WindowMode::Hidden) => SW_HIDE,
    }
}

/// Program and arguments after the optional shell wrapper.
pub fn effective_command(a: &RunAction) -> (String, Vec<String>) {
    let plain = || (a.exe.clone(), a.args.clone());
    let Some(kind) = a.shell else { return plain() };
    let inner = build_command_line(&a.exe, &a.args);
    match kind {
        ShellKind::Cmd => ("cmd.exe".to_owned(), vec!["/c".to_owned(), inner]),
        ShellKind::Sh => ("sh".to_owned(), vec!["-c".to_owned(), inner]),
        ShellKind::Pwsh => (
            "pwsh.exe".to_owned(),
            vec!["-NoProfile".to_owned(), "-Command".to_owned(), inner],
        ),
    }
}

fn shell_execute(verb: &str, file: &str, params: Option<&str>, cwd: Option<&str>, show: i32) -> PlatformResult<()> {
    let (verb, file) = (wide(verb), wide(file));
    let params = params.map(wide);
    let cwd = cwd.map(wide);
    // SAFETY: every string is NUL-terminated and outlives the call.
    let r = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ref().map_or(ptr::null(), Vec::as_ptr),
            cwd.as_ref().map_or(ptr::null(), Vec::as_ptr),
            show,
        )
    };
    if r as usize > 32 {
        Ok(())
    } else {
        Err(PlatformError::new(
            "spawn",
            format!("ShellExecuteW failed with code {}", r as usize),
        ))
    }
}

#[derive(Debug, Default)]
pub struct WinLauncher;

impl WinLauncher {
    fn create_process(a: &RunAction, exe: &str, args: &[String]) -> Result<(), u32> {
        let mut cmdline = wide(&build_command_line(exe, args));
        let cwd = a.cwd.as_deref().map(wide);
        let env = (!a.env.is_empty()).then(|| build_env_block(std::env::vars(), &a.env));
        let mut flags = 0;
        if env.is_some() {
            flags |= CREATE_UNICODE_ENVIRONMENT;
        }
        if a.window == Some(WindowMode::Hidden) {
            flags |= CREATE_NO_WINDOW;
        }
        if a.detach {
            flags |= DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        }
        // SAFETY: zeroed structs with their size fields set; buffers outlive the call; the
        // command line is a mutable NUL-terminated copy as `CreateProcessW` requires.
        unsafe {
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            si.dwFlags = STARTF_USESHOWWINDOW;
            si.wShowWindow = show_cmd(a.window) as u16;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let ok = CreateProcessW(
                ptr::null(),
                cmdline.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                flags,
                env.as_ref().map_or(ptr::null(), |e| e.as_ptr().cast()),
                cwd.as_ref().map_or(ptr::null(), Vec::as_ptr),
                &raw const si,
                &raw mut pi,
            );
            if ok == 0 {
                return Err(GetLastError());
            }
            if a.wait && !a.detach {
                WaitForSingleObject(pi.hProcess, INFINITE);
            }
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
        Ok(())
    }
}

impl Launcher for WinLauncher {
    /// `if_running`, `stdout` and `wait` together with `elevate` are not honoured here: a new
    /// process is always started and its output is not captured.
    fn run(&self, a: &RunAction) -> PlatformResult<()> {
        // SAFETY: lets the child take the foreground.
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        let (exe, args) = effective_command(a);
        let params = (!args.is_empty())
            .then(|| args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" "));
        if a.elevate {
            return shell_execute("runas", &exe, params.as_deref(), a.cwd.as_deref(), show_cmd(a.window));
        }
        match Self::create_process(a, &exe, &args) {
            Ok(()) => Ok(()),
            Err(ERROR_BAD_EXE_FORMAT | ERROR_ELEVATION_REQUIRED | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => {
                // a document, an app alias or a program that needs elevation: let the shell try
                shell_execute("open", &exe, params.as_deref(), a.cwd.as_deref(), show_cmd(a.window))
            }
            Err(code) => Err(PlatformError::new(
                "spawn",
                format!("CreateProcessW failed for `{}`: Windows error {code}", a.exe),
            )),
        }
    }

    fn open(&self, target: &str) -> PlatformResult<()> {
        // SAFETY: lets the opened program take the foreground.
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        shell_execute("open", target, None, None, SW_SHOWNORMAL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn action(exe: &str, args: &[&str], shell: Option<ShellKind>) -> RunAction {
        RunAction {
            exe: exe.into(),
            args: args.iter().map(|s| (*s).to_owned()).collect(),
            cwd: None,
            env: BTreeMap::new(),
            window: None,
            elevate: false,
            if_running: None,
            wait: false,
            detach: false,
            shell,
            stdout: None,
        }
    }

    #[test]
    fn plain_command_is_unchanged() {
        let (e, a) = effective_command(&action("notepad.exe", &["a b"], None));
        assert_eq!(e, "notepad.exe");
        assert_eq!(a, vec!["a b".to_owned()]);
    }

    #[test]
    fn shell_wraps_the_whole_command() {
        let (e, a) = effective_command(&action("echo", &["hi there"], Some(ShellKind::Cmd)));
        assert_eq!(e, "cmd.exe");
        assert_eq!(a, vec!["/c".to_owned(), "echo \"hi there\"".to_owned()]);
    }
}

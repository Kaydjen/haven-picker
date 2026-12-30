//! `Launcher`: `CreateProcessW` with an argument list (quoted for the child), `ShellExecuteW`
//! for documents, URLs and elevation.

use haven_api::{Launcher, PlatformError, PlatformResult, RunAction, ShellKind, WindowMode};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SW_HIDE, SW_SHOWMAXIMIZED, SW_SHOWMINNOACTIVE, SW_SHOWNORMAL,
};

use crate::cmdline::{build_command_line, build_env_block, quote_arg};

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
    // "Copy as path" puts quotes around a path; no file name has any.
    let exe = a.exe.trim().trim_matches('"');
    let plain = || (exe.to_owned(), a.args.clone());
    let Some(kind) = a.shell else { return plain() };
    let inner = build_command_line(exe, &a.args);
    match kind {
        ShellKind::Cmd => ("cmd.exe".to_owned(), vec!["/c".to_owned(), inner]),
        ShellKind::Sh => ("sh".to_owned(), vec!["-c".to_owned(), inner]),
        ShellKind::Pwsh => (
            "pwsh.exe".to_owned(),
            vec!["-NoProfile".to_owned(), "-Command".to_owned(), inner],
        ),
    }
}

fn shell_open(
    verb: &str,
    file: &str,
    params: Option<&str>,
    cwd: Option<&str>,
    show: i32,
) -> PlatformResult<()> {
    haven_shell::open(verb, file, params, cwd, show)
        .map_err(|e| PlatformError::new("spawn", format!("Could not open `{file}`: {e}")))
}

/// Programs are started through `haven-shell`, so they never depend on haven.
#[derive(Debug, Default)]
pub struct WinLauncher;

impl WinLauncher {
    fn create_process(a: &RunAction, exe: &str, args: &[String]) -> Result<(), u32> {
        let env = (!a.env.is_empty()).then(|| build_env_block(std::env::vars(), &a.env));
        let mut flags = 0;
        if a.window == Some(WindowMode::Hidden) {
            flags |= CREATE_NO_WINDOW;
        }
        if a.detach {
            flags |= DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        }
        let started = haven_shell::spawn(
            &build_command_line(exe, args),
            env.as_deref(),
            a.cwd.as_deref(),
            show_cmd(a.window) as u16,
            flags,
        )?;
        if a.wait && !a.detach {
            started.wait_forever();
        }
        Ok(())
    }
}

impl Launcher for WinLauncher {
    /// `if_running`, `stdout` and `wait` together with `elevate` are not honoured here: a new
    /// process is always started and its output is not captured.
    fn run(&self, a: &RunAction) -> PlatformResult<()> {
        haven_shell::pass_foreground();
        let (exe, args) = effective_command(a);
        let params = (!args.is_empty())
            .then(|| args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" "));
        if a.elevate {
            return shell_open("runas", &exe, params.as_deref(), a.cwd.as_deref(), show_cmd(a.window));
        }
        match Self::create_process(a, &exe, &args) {
            Ok(()) => Ok(()),
            Err(ERROR_BAD_EXE_FORMAT | ERROR_ELEVATION_REQUIRED | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => {
                // a document, an app alias or a program that needs elevation: let the shell try
                shell_open("open", &exe, params.as_deref(), a.cwd.as_deref(), show_cmd(a.window))
            }
            Err(code) => Err(PlatformError::new(
                "spawn",
                format!("Could not start `{}`: Windows error {code}", a.exe),
            )),
        }
    }

    fn open(&self, target: &str) -> PlatformResult<()> {
        haven_shell::pass_foreground();
        shell_open("open", target, None, None, SW_SHOWNORMAL)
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
    fn the_quotes_of_a_copied_path_are_dropped() {
        let (e, _) = effective_command(&action("\"C:\\My Games\\a.exe\"", &[], None));
        assert_eq!(e, "C:\\My Games\\a.exe");
    }

    #[test]
    fn shell_wraps_the_whole_command() {
        let (e, a) = effective_command(&action("echo", &["hi there"], Some(ShellKind::Cmd)));
        assert_eq!(e, "cmd.exe");
        assert_eq!(a, vec!["/c".to_owned(), "echo \"hi there\"".to_owned()]);
    }
}

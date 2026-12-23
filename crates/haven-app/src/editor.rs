//! Which editor shows a file of haven's to the user.

use std::collections::BTreeMap;

use haven_api::{RunAction, ShellKind, WindowMode};

fn run(exe: &str, args: Vec<String>) -> RunAction {
    RunAction {
        exe: exe.to_owned(),
        args,
        cwd: None,
        env: BTreeMap::new(),
        window: None,
        elevate: false,
        if_running: None,
        wait: false,
        detach: true,
        shell: None,
        stdout: None,
    }
}

fn at_line(file: &str, line: Option<u32>) -> String {
    line.map_or_else(|| file.to_owned(), |l| format!("{file}:{l}"))
}

/// The editor that opens `file` at `line`; `None` leaves it to the default program for the file.
/// On Windows `code` is a script and needs `cmd`, and Notepad is always there.
pub fn at_slot(
    windows: bool,
    file: &str,
    line: Option<u32>,
    exists: impl Fn(&str) -> bool,
) -> Option<RunAction> {
    if exists("code") {
        let mut action = run("code", vec!["-g".to_owned(), at_line(file, line)]);
        if windows {
            action.shell = Some(ShellKind::Cmd);
            action.window = Some(WindowMode::Hidden);
        }
        Some(action)
    } else if windows {
        Some(run("notepad.exe", vec![file.to_owned()]))
    } else if exists("kate") {
        let mut args = match line {
            Some(l) => vec!["-l".to_owned(), l.to_string()],
            None => Vec::new(),
        };
        args.push(file.to_owned());
        Some(run("kate", args))
    } else {
        None
    }
}

/// The editor for a file that no program is set for (opening it failed).
pub fn instead_of_default(
    windows: bool,
    file: &str,
    exists: impl Fn(&str) -> bool,
) -> Option<RunAction> {
    if windows {
        Some(run("notepad.exe", vec![file.to_owned()]))
    } else {
        at_slot(false, file, None, exists)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(action: Option<RunAction>) -> Option<String> {
        action.map(|a| format!("{} {}", a.exe, a.args.join(" ")))
    }

    #[test]
    fn on_linux_code_comes_before_kate_and_then_the_default_program() {
        let all = |_: &str| true;
        let kate = |name: &str| name == "kate";
        let none = |_: &str| false;
        assert_eq!(
            line(at_slot(false, "c.toml", Some(7), all)).as_deref(),
            Some("code -g c.toml:7")
        );
        assert_eq!(
            line(at_slot(false, "c.toml", Some(7), kate)).as_deref(),
            Some("kate -l 7 c.toml")
        );
        assert_eq!(
            line(at_slot(false, "c.toml", None, kate)).as_deref(),
            Some("kate c.toml")
        );
        assert_eq!(at_slot(false, "c.toml", Some(7), none), None);
        assert_eq!(instead_of_default(false, "c.toml", none), None);
        assert_eq!(
            line(instead_of_default(false, "c.toml", kate)).as_deref(),
            Some("kate c.toml")
        );
        let code = at_slot(false, "c.toml", None, all).unwrap();
        assert_eq!((code.shell, code.window), (None, None));
    }

    #[test]
    fn on_windows_code_runs_through_cmd_and_notepad_is_the_rest() {
        let code = at_slot(true, "c.toml", Some(7), |_| true).unwrap();
        assert_eq!(
            (code.shell, code.window),
            (Some(ShellKind::Cmd), Some(WindowMode::Hidden))
        );
        assert_eq!(code.args, ["-g", "c.toml:7"]);
        for action in [
            at_slot(true, "c.toml", Some(7), |_| false),
            instead_of_default(true, "c.toml", |_| true),
        ] {
            assert_eq!(line(action).as_deref(), Some("notepad.exe c.toml"));
        }
    }
}

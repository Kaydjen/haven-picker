//! `Launcher`: programs, files and links through `haven-shell`, so nothing that is started
//! depends on haven.

use std::io::ErrorKind;

use haven_api::{Launcher, PlatformError, PlatformResult, RunAction, ShellKind};

/// One word of a `sh` command line.
fn quote(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./=:,+@%".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// Program and arguments after the optional shell wrapper.
fn effective_command(a: &RunAction) -> PlatformResult<(String, Vec<String>)> {
    let line = || {
        let words = std::iter::once(&a.exe).chain(&a.args);
        words.map(|w| quote(w)).collect::<Vec<_>>().join(" ")
    };
    match a.shell {
        None => Ok((a.exe.clone(), a.args.clone())),
        Some(ShellKind::Sh) => Ok(("sh".to_owned(), vec!["-c".to_owned(), line()])),
        Some(ShellKind::Pwsh) => {
            let command = std::iter::once(&a.exe)
                .chain(&a.args)
                .map(|w| format!("'{}'", w.replace('\'', "''")))
                .collect::<Vec<_>>()
                .join(" ");
            let args = ["-NoProfile", "-Command"].map(str::to_owned);
            Ok((
                "pwsh".to_owned(),
                args.into_iter().chain([format!("& {command}")]).collect(),
            ))
        }
        Some(ShellKind::Cmd) => Err(PlatformError::unsupported(
            "shell `cmd` exists on Windows only",
        )),
    }
}

fn failed(what: &str, e: &std::io::Error) -> PlatformError {
    PlatformError::new("spawn", format!("Could not {what}: {e}"))
}

#[derive(Debug, Default)]
pub struct LinuxLauncher;

impl Launcher for LinuxLauncher {
    /// `window`, `if_running` and `stdout` are not honoured: the window manager decides about
    /// windows, a new process is always started and its output is not captured.
    fn run(&self, a: &RunAction) -> PlatformResult<()> {
        if a.elevate {
            return Err(PlatformError::unsupported("running as administrator"));
        }
        let (exe, args) = effective_command(a)?;
        let start = if a.wait && !a.detach {
            haven_shell::spawn_watched(&exe, &args, a.cwd.as_deref(), &a.env)
                .and_then(haven_shell::Spawned::wait_forever)
                .map(drop)
        } else {
            haven_shell::spawn(&exe, &args, a.cwd.as_deref(), &a.env)
        };
        match start {
            // A document or a folder in the place of a program: let the desktop open it.
            Err(e)
                if matches!(e.kind(), ErrorKind::PermissionDenied | ErrorKind::NotFound)
                    && args.is_empty()
                    && exe.contains('/')
                    && std::path::Path::new(&exe).exists() =>
            {
                self.open(&exe)
            }
            other => other.map_err(|e| failed(&format!("start `{}`", a.exe), &e)),
        }
    }

    fn open(&self, target: &str) -> PlatformResult<()> {
        haven_shell::open(target).map_err(|e| failed(&format!("open `{target}`"), &e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(exe: &str, args: &[&str], shell: Option<ShellKind>) -> RunAction {
        RunAction {
            exe: exe.into(),
            args: args.iter().map(|s| (*s).to_owned()).collect(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            window: None,
            elevate: false,
            if_running: None,
            wait: true,
            detach: false,
            shell,
            stdout: None,
        }
    }

    #[test]
    fn the_shell_gets_every_word_as_written() {
        let a = action(
            "echo",
            &["it's", "$HOME", "a b", "x=1"],
            Some(ShellKind::Sh),
        );
        let (exe, args) = effective_command(&a).unwrap();
        assert_eq!(exe, "sh");
        assert_eq!(args, ["-c", r"echo 'it'\''s' '$HOME' 'a b' x=1"]);
        assert!(effective_command(&action("dir", &[], Some(ShellKind::Cmd))).is_err());
    }

    #[test]
    fn a_program_runs_with_its_arguments_environment_and_folder() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = action(
            "sh",
            &["-c", "printf '%s' \"$MARK $1\" > out", "x", "a  b"],
            None,
        );
        a.cwd = Some(dir.path().display().to_string());
        a.env.insert("MARK".into(), "m".into());
        LinuxLauncher.run(&a).unwrap();
        let written = std::fs::read_to_string(dir.path().join("out")).unwrap();
        assert_eq!(written, "m a  b");
    }

    #[test]
    fn what_cannot_be_started_is_named() {
        let e = LinuxLauncher
            .run(&action("no-such-program-9f3a1", &[], None))
            .unwrap_err();
        assert!(e.detail.contains("no-such-program-9f3a1"), "{e}");
        assert!(LinuxLauncher.open("/no/such/file-9f3a1").is_err());
        let mut a = action("sh", &[], None);
        a.elevate = true;
        assert_eq!(LinuxLauncher.run(&a).unwrap_err().kind, "not_supported");
    }
}

//! The settings window: a process of its own (`haven settings`), how the running haven starts
//! it, and what the window asks of haven over the pipe.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

#[cfg(target_os = "linux")]
use haven_api::Os;
use haven_config::io::ConfigDirs;
#[cfg(target_os = "linux")]
use haven_config::io::{Env, resolve_config_dir};
use haven_settings::{FAILURE_FILE, Options, Page};
use serde_json::Value;

use crate::inbox::{Inbound, Inbox};
use crate::instance::InstanceId;
use crate::ipc::{Request, send};

/// A window that ends with a failure within this time never worked: the file is opened instead.
const EARLY: Duration = Duration::from_secs(5);

/// The command that opens the window of this haven.
#[derive(Debug, Clone)]
pub struct WindowCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl WindowCommand {
    /// This program again, for the same config folder and instance.
    pub fn of_this_process(config_dir: &Path, instance: Option<&str>) -> Option<Self> {
        // The file may be replaced while haven runs; `/proc/self/exe` would name whoever
        // starts the window.
        #[cfg(target_os = "linux")]
        let program = match crate::guard_linux::own_exe().ok()? {
            p if p == Path::new("/proc/self/exe") => {
                PathBuf::from(format!("/proc/{}/exe", std::process::id()))
            }
            p => p,
        };
        #[cfg(not(target_os = "linux"))]
        let program = std::env::current_exe().ok()?;
        // The window starts in another folder.
        let dir = std::path::absolute(config_dir).ok()?;
        let mut args = vec![
            "settings".to_owned(),
            "--config-dir".to_owned(),
            dir.to_str()?.to_owned(),
        ];
        if let Some(name) = instance {
            args.extend(["--instance".to_owned(), name.to_owned()]);
        }
        Some(Self { program, args })
    }

    /// Starts the window on a thread of its own; a window that cannot start or ends with a
    /// failure at once is reported to the owner.
    pub(crate) fn launch(&self, dirs: &ConfigDirs, inbox: Inbox) {
        let command = self.clone();
        let failure = dirs.state_dir().join(FAILURE_FILE);
        let thread_inbox = inbox.clone();
        let started = thread::Builder::new()
            .name("haven-window-start".into())
            .spawn(move || {
                if let Err(reason) = command.start(&failure) {
                    thread_inbox.post(Inbound::WindowFailed(reason));
                }
            });
        if let Err(e) = started {
            inbox.post(Inbound::WindowFailed(e.to_string()));
        }
    }

    /// Returns once the window has run for [`EARLY`] or has ended well.
    fn start(&self, failure: &Path) -> Result<(), String> {
        // What an earlier window left says nothing about this one.
        let _ = std::fs::remove_file(failure);
        judge(self.run()?, failure)
    }

    /// The exit code if the window ends within [`EARLY`].
    #[cfg(target_os = "linux")]
    fn run(&self) -> Result<Option<i64>, String> {
        let program = self.program.to_str().ok_or("unreadable program path")?;
        let env = std::collections::BTreeMap::new();
        let mut window = haven_shell::spawn_watched(program, &self.args, None, &env)
            .map_err(|e| e.to_string())?;
        Ok(window.wait(EARLY).map(i64::from))
    }

    #[cfg(windows)]
    fn run(&self) -> Result<Option<i64>, String> {
        const SHOW_NORMAL: u16 = 1;
        let line = std::iter::once(self.program.display().to_string())
            .chain(self.args.iter().cloned())
            .map(|part| quoted(&part))
            .collect::<Vec<_>>()
            .join(" ");
        haven_shell::pass_foreground();
        let window = haven_shell::spawn(&line, None, None, SHOW_NORMAL, 0)
            .map_err(|code| format!("Windows error {code}"))?;
        let early = u32::try_from(EARLY.as_millis()).unwrap_or(u32::MAX);
        Ok(window.wait(early).map(i64::from))
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    fn run(&self) -> Result<Option<i64>, String> {
        Err("there is no settings window on this system".to_owned())
    }
}

/// What the end of a window within [`EARLY`], if any, says; `failure` is where it wrote why.
fn judge(code: Option<i64>, failure: &Path) -> Result<(), String> {
    match code {
        // Still running, or it brought an open window forward and left.
        None | Some(0) => Ok(()),
        Some(code) => Err(std::fs::read_to_string(failure)
            .ok()
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| format!("it ended with code {code}"))),
    }
}

/// One argument of a Windows command line. Paths and instance names hold no quotes, so only the
/// backslashes before the closing quote need care.
#[cfg(windows)]
fn quoted(part: &str) -> String {
    let trailing = part.len() - part.trim_end_matches('\\').len();
    format!("\"{part}{}\"", "\\".repeat(trailing))
}

/// Runs the window in this process until it is closed.
pub fn run_window(
    config_dir: PathBuf,
    instance: Option<&str>,
    page: Option<Page>,
) -> Result<(), String> {
    let id = InstanceId::new(instance);
    let options = Options {
        config_dir: config_dir.clone(),
        instance: id.pipe_name().to_owned(),
        page,
    };
    let host = PipeHost {
        id,
        #[cfg(target_os = "linux")]
        instance: instance.map(str::to_owned),
        #[cfg(target_os = "linux")]
        config_dir,
    };
    haven_settings::run(&options, Box::new(host)).map_err(|e| e.to_string())
}

/// The window's view of haven: the running process over its pipe, and the system.
struct PipeHost {
    id: InstanceId,
    #[cfg(target_os = "linux")]
    instance: Option<String>,
    #[cfg(target_os = "linux")]
    config_dir: PathBuf,
}

impl PipeHost {
    fn ask(&self, request: &Request) -> Result<Option<Value>, String> {
        let response = send(&self.id, request).map_err(|e| e.to_string())?;
        if response.ok {
            Ok(response.data)
        } else {
            Err(response.error.unwrap_or_else(|| "request failed".into()))
        }
    }

    /// The config folder, unless it is the one haven finds by itself.
    #[cfg(target_os = "linux")]
    fn own_config_dir(&self) -> Option<&Path> {
        let usual = resolve_config_dir(None, &Env::from_process(), Os::current()).ok();
        (usual.as_deref() != Some(self.config_dir.as_path())).then_some(self.config_dir.as_path())
    }
}

impl haven_settings::Host for PipeHost {
    fn state(&self) -> Option<Value> {
        self.ask(&Request::State).ok().flatten()
    }

    fn reload(&self) {
        // A haven that does not run reads the file when it starts.
        let _ = self.ask(&Request::Reload);
    }

    fn restart_plugin(&self, id: &str) -> Result<(), String> {
        self.ask(&Request::RestartPlugin { plugin: id.into() })
            .map(|_| ())
    }

    #[cfg(target_os = "linux")]
    fn autostart(&self) -> Option<bool> {
        use crate::autostart::{Status, dir, status};
        let dir = dir().ok()?;
        Some(matches!(status(&dir, self.instance.as_deref()), Status::On))
    }

    #[cfg(target_os = "linux")]
    fn set_autostart(&self, on: bool) -> Result<(), String> {
        use crate::autostart::{Entry, dir, turn_off, turn_on};
        let dir = dir()?;
        if on {
            let entry = Entry::of_this_process(self.instance.as_deref(), self.own_config_dir())?;
            turn_on(&dir, &entry).map(|_| ())
        } else {
            turn_off(&dir, self.instance.as_deref())
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn autostart(&self) -> Option<bool> {
        None
    }

    #[cfg(not(target_os = "linux"))]
    fn set_autostart(&self, _on: bool) -> Result<(), String> {
        Err("autostart is not supported on this system".into())
    }

    #[cfg(target_os = "linux")]
    fn open(&self, path: &Path) -> Result<(), String> {
        haven_shell::open(&path.to_string_lossy()).map_err(|e| e.to_string())
    }

    #[cfg(windows)]
    fn open(&self, path: &Path) -> Result<(), String> {
        haven_shell::pass_foreground();
        haven_shell::open("open", &path.to_string_lossy(), None, None, 1)
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    fn open(&self, _path: &Path) -> Result<(), String> {
        Err("opening files is not supported on this system".into())
    }

    fn programs(&self) -> Vec<String> {
        haven_settings::open_programs()
    }

    fn pause_hotkeys(&self, seconds: u64) {
        // Without a running haven no hotkey is in the way.
        let _ = self.ask(&Request::PauseHotkeys { seconds });
    }

    fn program_picker(&self) -> Option<haven_settings::ProgramPicker> {
        #[cfg(windows)]
        return Some(haven_platform_win::choose_program);
        #[cfg(target_os = "linux")]
        return Some(haven_platform_linux::choose_program);
        #[cfg(not(any(windows, target_os = "linux")))]
        None
    }

    #[cfg(windows)]
    fn program_found(&self, exe: &str) -> bool {
        haven_api::ExecutableFinder::exists(&haven_platform_win::WinExeFinder, exe)
    }

    fn play_line(&self) -> Option<String> {
        #[cfg(target_os = "linux")]
        let exe = crate::guard_linux::own_exe().ok()?;
        #[cfg(not(target_os = "linux"))]
        let exe = std::env::current_exe().ok()?;
        Some(steam_line(&exe))
    }
}

/// The launch options that run a game of Steam through `haven play`.
fn steam_line(exe: &Path) -> String {
    format!("\"{}\" play %command%", exe.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_for_steam_keeps_a_path_with_spaces_in_one_piece() {
        assert_eq!(
            steam_line(Path::new("/opt/my tools/haven")),
            "\"/opt/my tools/haven\" play %command%"
        );
    }

    #[test]
    fn only_an_early_failure_counts_and_the_window_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let failure = dir.path().join(FAILURE_FILE);
        assert_eq!(judge(None, &failure), Ok(()));
        assert_eq!(judge(Some(0), &failure), Ok(()));
        assert_eq!(judge(Some(3), &failure), Err("it ended with code 3".into()));
        std::fs::write(&failure, "no display\n").unwrap();
        assert_eq!(judge(Some(1), &failure), Err("no display".into()));
    }

    #[test]
    fn the_window_command_names_the_folder_in_full_and_the_instance() {
        let command = WindowCommand::of_this_process(Path::new("some/folder"), Some("x")).unwrap();
        assert_eq!(command.args[0], "settings");
        assert!(Path::new(&command.args[2]).is_absolute());
        assert_eq!(command.args[3..], ["--instance".to_owned(), "x".to_owned()]);
    }
}

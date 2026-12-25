//! `haven play` on Windows: locks, processes, haven's scheduled task and the game.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use haven_platform_win::{NamedMutex, TreeJob};

use crate::instance::InstanceId;
use crate::play::{UnitState, Way};

/// `FILE_SHARE_READ`: others may open the file to read it, so to share the lock.
const SHARE_READ: u32 = 1;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SW_SHOWNORMAL: u16 = 1;
const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_ELEVATION_REQUIRED: i32 = 740;
const POLL: Duration = Duration::from_millis(100);
const TREE_POLL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Shared,
    /// Only if nobody else holds it.
    Alone,
    /// Alone, after waiting for the others.
    Wait,
}

/// A file held open with a share mode; the system closes it however the process ends.
pub(crate) struct Lock(#[allow(dead_code)] File);

pub(crate) fn lock_dir() -> PathBuf {
    std::env::temp_dir()
}

pub(crate) fn lock(name: &str, mode: Mode) -> io::Result<Option<Lock>> {
    let path = lock_dir().join(name);
    // It has to exist before it can be opened for reading only.
    let _ = fs::OpenOptions::new().create_new(true).write(true).open(&path);
    let share = if matches!(mode, Mode::Shared) {
        SHARE_READ
    } else {
        0
    };
    loop {
        match fs::OpenOptions::new()
            .read(true)
            .share_mode(share)
            .open(&path)
        {
            Ok(file) => return Ok(Some(Lock(file))),
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
                if !matches!(mode, Mode::Wait) {
                    return Ok(None);
                }
                thread::sleep(POLL);
            }
            Err(e) => return Err(e),
        }
    }
}

pub(crate) fn guard_held(id: &InstanceId) -> bool {
    let name = crate::guard_win::guard_mutex_name(id);
    !matches!(NamedMutex::acquire(&name), Ok(Some(_)))
}

pub(crate) fn alive(pid: u32) -> bool {
    haven_platform_win::process_alive(pid)
}

pub(crate) fn unit_of(_pid: u32) -> Option<String> {
    None
}

pub(crate) fn unit_state(_unit: &str) -> UnitState {
    UnitState::Unknown
}

pub(crate) fn stop_unit(_unit: &str) {}

pub(crate) fn start(way: &Way, args: &[OsString]) -> Result<(), String> {
    match way {
        Way::Task => {
            let done = Command::new("schtasks")
                .args(["/Run", "/TN", "haven"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .map_err(|e| e.to_string())?;
            if done.success() {
                Ok(())
            } else {
                Err("the task did not start".into())
            }
        }
        Way::Run => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let line = std::iter::once(exe.as_os_str())
                .chain(args.iter().map(OsString::as_os_str))
                .map(|a| haven_platform_win::cmdline::quote_arg(&a.to_string_lossy()))
                .collect::<Vec<_>>()
                .join(" ");
            haven_shell::spawn(&line, None, None, SW_SHOWNORMAL, 0)
                .map(drop)
                .map_err(|code| format!("error {code}"))
        }
        Way::Unit(_) => Err("there is no systemd here".into()),
    }
}

pub(crate) fn notify(text: &str) {
    haven_platform_win::message_box("haven", text);
}

/// Runs the program and returns once no process it started is left. The exit code is that of
/// the program itself.
pub(crate) fn run_game(line: &[OsString]) -> Result<i32, String> {
    let (program, args) = line.split_first().ok_or("no program to start")?;
    let name = Path::new(program).display();
    // Joined before the program starts, so that not even its first child is missed.
    let job = TreeJob::join().map_err(|e| format!("`{name}` was not started: {e}"))?;
    let mut child = Command::new(program).args(args).spawn().map_err(|e| {
        if e.raw_os_error() == Some(ERROR_ELEVATION_REQUIRED) {
            format!("`{name}` needs administrator rights, which \"haven play\" cannot give it")
        } else {
            format!("`{name}` could not be started: {e}")
        }
    })?;
    let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(1);
    // One is this process itself. While the count cannot be had, the game may still run.
    while !matches!(job.running(), Ok(0 | 1)) {
        thread::sleep(TREE_POLL);
    }
    Ok(code)
}

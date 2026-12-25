//! `haven play` on Linux: locks, processes, the systemd service of haven and the game.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rustix::fs::{FlockOperation, flock};
use rustix::process::{WaitOptions, getpid, set_child_subreaper, wait};

use crate::instance::{InstanceId, PlatformLock, runtime_dir};
use crate::play::{UnitState, Way};

#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Shared,
    /// Only if nobody else holds it.
    Alone,
    /// Alone, after waiting for the others.
    Wait,
}

/// A lock on a file; the system drops it however the process ends. The game does not inherit it.
pub(crate) struct Lock(#[allow(dead_code)] File);

pub(crate) fn lock_dir() -> PathBuf {
    runtime_dir()
}

pub(crate) fn lock(name: &str, mode: Mode) -> io::Result<Option<Lock>> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_dir().join(name))?;
    let operation = match mode {
        Mode::Shared => FlockOperation::NonBlockingLockShared,
        Mode::Alone => FlockOperation::NonBlockingLockExclusive,
        Mode::Wait => FlockOperation::LockExclusive,
    };
    loop {
        match flock(&file, operation) {
            Ok(()) => return Ok(Some(Lock(file))),
            Err(rustix::io::Errno::INTR) => {}
            Err(rustix::io::Errno::WOULDBLOCK) => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
}

pub(crate) fn guard_held(id: &InstanceId) -> bool {
    let name = format!("{}.guard.lock", id.pipe_name());
    !matches!(PlatformLock::acquire_file(&name), Ok(Some(_)))
}

/// Whether the process still runs; one that has ended and waits to be collected does not.
pub(crate) fn alive(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        // The state follows the name, which is in brackets and may hold anything.
        Ok(stat) => !stat
            .rsplit_once(") ")
            .is_some_and(|(_, rest)| rest.starts_with(['Z', 'X'])),
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

/// The service in the text of `/proc/<pid>/cgroup`.
fn service_in(cgroup: &str) -> Option<&str> {
    let path = cgroup.lines().find_map(|l| l.strip_prefix("0::"))?;
    let last = path.rsplit('/').next()?;
    last.ends_with(".service").then_some(last)
}

fn property<'a>(shown: &'a str, name: &str) -> Option<&'a str> {
    shown
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
}

/// Whether the service is one with a file, whose own process is `pid`: not a terminal's, not one
/// made on the fly, and not one that merely has haven among its processes.
fn is_service_of(shown: &str, pid: u32) -> bool {
    property(shown, "Transient") == Some("no")
        && property(shown, "FragmentPath").is_some_and(|p| !p.is_empty())
        && property(shown, "MainPID") == Some(pid.to_string().as_str())
}

fn state_in(shown: &str) -> UnitState {
    match property(shown, "ActiveState") {
        Some("inactive" | "failed") => UnitState::Inactive,
        Some("activating") => UnitState::Restarting,
        Some("active" | "reloading" | "deactivating" | "refreshing") => UnitState::Active,
        _ => UnitState::Unknown,
    }
}

/// `systemctl --user`, without the loader variables a launcher like Steam sets.
fn systemctl(args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("systemctl");
    command.arg("--user").args(args).stdin(Stdio::null());
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("LD_") {
            command.env_remove(name);
        }
    }
    let out = command.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

pub(crate) fn unit_of(pid: u32) -> Option<String> {
    let cgroup = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let unit = service_in(&cgroup)?;
    let shown = systemctl(&[
        "show",
        "--property=Transient,FragmentPath,MainPID",
        "--",
        unit,
    ])
    .ok()?;
    is_service_of(&shown, pid).then(|| unit.to_owned())
}

pub(crate) fn unit_state(unit: &str) -> UnitState {
    systemctl(&["show", "--property=ActiveState", "--", unit])
        .map_or(UnitState::Unknown, |shown| state_in(&shown))
}

pub(crate) fn stop_unit(unit: &str) {
    let _ = systemctl(&["stop", "--no-block", "--", unit]);
}

/// There is no way without systemd: anything else would stay in the tree of `play`, where
/// Steam counts it as part of the game.
pub(crate) fn start(way: &Way, args: &[OsString]) -> Result<(), String> {
    match way {
        Way::Unit(unit) => systemctl(&["start", "--", unit]).map(drop),
        Way::Run => {
            let exe: PathBuf = crate::guard_linux::own_exe().map_err(|e| e.to_string())?;
            haven_shell::spawn_unit(&exe, args).map_err(|e| e.to_string())
        }
        Way::Task => Err("there is no scheduled task here".into()),
    }
}

pub(crate) fn notify(text: &str) {
    let _ = haven_platform_linux::notify_user(text);
}

/// Runs the program as a child and returns once no process it started is left, also one whose
/// parent has ended. The exit code is that of the program itself.
pub(crate) fn run_game(line: &[OsString]) -> Result<i32, String> {
    let failed = |what: &str, e: io::Error| {
        let name = line.first().map_or(Path::new(""), Path::new);
        format!("`{}` {what}: {e}", name.display())
    };
    // Orphans of the tree become children of this process instead of the system's.
    set_child_subreaper(Some(getpid())).map_err(|e| failed("was not started", e.into()))?;
    let (program, args) = line.split_first().ok_or("no program to start")?;
    let first = Command::new(program)
        .args(args)
        .spawn()
        .map_err(|e| failed("could not be started", e))?
        .id();
    let mut code = 1;
    loop {
        match wait(WaitOptions::empty()) {
            Ok(Some((pid, status))) => {
                if pid.as_raw_nonzero().get().unsigned_abs() == first {
                    code = status
                        .exit_status()
                        .or_else(|| status.terminating_signal().map(|s| 128 + s))
                        .unwrap_or(code);
                }
            }
            Ok(None) | Err(rustix::io::Errno::INTR) => {}
            // No child is left.
            Err(_) => return Ok(code),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_service_counts_as_one() {
        let at = |p: &str| format!("0::/user.slice/user-1000.slice/user@1000.service/{p}\n");
        let found = |p| service_in(&at(p)).map(str::to_owned);
        assert_eq!(found("app.slice/haven.service"), Some("haven.service".into()));
        assert_eq!(found("app.slice/app-konsole.scope"), None);
        assert_eq!(service_in("1:name=x:/a.service\n"), None);
    }

    #[test]
    fn only_havens_own_service_with_a_file_is_used() {
        let shown = |transient, file, pid| {
            format!("MainPID={pid}\nFragmentPath={file}\nTransient={transient}\n")
        };
        assert!(is_service_of(&shown("no", "/u/haven.service", 7), 7));
        assert!(!is_service_of(&shown("yes", "/run/t.service", 7), 7), "transient");
        assert!(!is_service_of(&shown("no", "", 7), 7), "no file");
        assert!(!is_service_of(&shown("no", "/u/tmux.service", 3), 7), "not its own");
    }

    #[test]
    fn a_service_state_that_is_not_known_is_not_inactive() {
        let state = |s: &str| state_in(&format!("ActiveState={s}\n"));
        assert_eq!(state("inactive"), UnitState::Inactive);
        assert_eq!(state("failed"), UnitState::Inactive);
        assert_eq!(state("activating"), UnitState::Restarting);
        assert_eq!(state("active"), UnitState::Active);
        assert_eq!(state("maintenance"), UnitState::Unknown);
        assert_eq!(state_in(""), UnitState::Unknown);
    }

    #[test]
    fn an_ended_process_is_not_alive_even_before_it_is_collected() {
        let mut child = Command::new("true").spawn().unwrap();
        let pid = child.id();
        while alive(pid) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(Path::new(&format!("/proc/{pid}")).exists(), "not collected yet");
        child.wait().unwrap();
        assert!(!alive(pid));
        assert!(alive(std::process::id()));
    }
}

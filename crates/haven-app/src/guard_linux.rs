//! The guard on Linux: the real [`GuardOs`] and the entry of `haven --guard <pid>`.
//!
//! The first haven is not a child of the guard, so how it ended is read from its
//! [vitals file](crate::vitals): marked means it quit, unmarked means it did not (a crash,
//! `kill -9`). Waiting is done on a pidfd, which a reused process id cannot fool.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal, setsid};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

use crate::app::Supervision;
use crate::guard::{
    CLEAN_EXIT, ENDED_EXIT, End, GONE_EXIT, GuardOs, SIGNAL_EXIT, Timings, append_log, watch,
};
use crate::instance::{InstanceId, PlatformLock, runtime_dir};
use crate::vitals::{self, Vitals};

/// How long a compositor that is gone may take to come back (`KWin` restarts after a crash).
const COMPOSITOR_WAIT: Duration = Duration::from_secs(10);
const COMPOSITOR_POLL: Duration = Duration::from_millis(200);

/// What the guard needs to start haven again.
#[derive(Debug, Clone)]
pub struct Launch {
    /// The arguments haven was started with, without one-shot commands and test faults.
    pub args: Vec<OsString>,
    pub log_file: PathBuf,
    pub instance: InstanceId,
    pub timings: Timings,
    /// Haven runs without a desktop, so a missing compositor says nothing.
    pub headless: bool,
}

/// The binary to start haven and its guard from.
pub(crate) fn own_exe() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if exe.exists() {
        return Ok(exe);
    }
    // Replaced while running (an update, a rebuild): the new file, else the one that runs.
    let new = exe
        .to_str()
        .and_then(|p| p.strip_suffix(" (deleted)"))
        .map(Path::new)
        .filter(|p| p.exists());
    Ok(new.map_or_else(|| "/proc/self/exe".into(), Path::to_path_buf))
}

fn detached(args: &[OsString]) -> io::Result<Command> {
    let mut command = Command::new(own_exe()?);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

/// Starts the guard for the running haven (this process). Where one watches this instance
/// already, the new one ends by itself. Never waits for it.
pub fn spawn_guard(launch_args: &[OsString]) -> io::Result<()> {
    let mut args = vec!["--guard".into(), std::process::id().to_string().into()];
    args.extend_from_slice(launch_args);
    let mut guard = detached(&args)?.spawn()?;
    // Collects a guard that ends while haven runs, so it does not stay as a zombie.
    thread::Builder::new()
        .name("haven-guard-wait".into())
        .spawn(move || guard.wait())?;
    Ok(())
}

/// The body of `haven --guard <pid>`: watch until haven quits or the guard gives up.
pub fn run(pid: u32, launch: &Launch) -> End {
    // A session of its own: nothing sent to haven's terminal or process group reaches it.
    let _ = setsid();
    let name = format!("{}.guard.lock", launch.instance.pipe_name());
    // A guard that is just ending may still hold the lock: try for a moment.
    let mut one_guard_per_instance = None;
    for _ in 0..5 {
        match PlatformLock::acquire_file(&name) {
            Ok(Some(lock)) => {
                one_guard_per_instance = Some(lock);
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(200)),
            Err(_) => break,
        }
    }
    let Some(_one_guard_per_instance) = one_guard_per_instance else {
        // Another guard already watches this instance (it started this haven after a restart).
        return End::Quit;
    };
    let mut os = LinuxGuardOs::new(launch);
    os.log(&format!(
        "guard (pid {}) watches haven (pid {pid})",
        std::process::id()
    ));
    os.open(pid);
    watch(&mut os, pid, &launch.timings)
}

/// How a child of the guard ended. Ending by a signal that asks haven to quit is normal too:
/// it may arrive before haven listens for it.
fn code_of_child(status: ExitStatus) -> u32 {
    match (status.code(), status.signal()) {
        (Some(code), _) => u32::try_from(code).unwrap_or(GONE_EXIT),
        (None, Some(SIGTERM | SIGINT | SIGHUP)) => CLEAN_EXIT,
        (None, Some(signal)) => SIGNAL_EXIT + signal.unsigned_abs(),
        (None, None) => GONE_EXIT,
    }
}

/// How a haven that is not a child ended, from what its file says.
fn code_of_stranger(seen: Option<vitals::Seen>) -> u32 {
    match seen {
        Some(seen) if seen.quit => CLEAN_EXIT,
        Some(_) => GONE_EXIT,
        // Nothing is known of it, so it is left alone.
        None => ENDED_EXIT,
    }
}

/// True once the compositor cannot be reached for as long as it gets to come back.
fn compositor_gone(mut reachable: impl FnMut() -> bool, mut sleep: impl FnMut(Duration)) -> bool {
    let tries = COMPOSITOR_WAIT.as_millis() / COMPOSITOR_POLL.as_millis();
    for _ in 0..tries {
        if reachable() {
            return false;
        }
        sleep(COMPOSITOR_POLL);
    }
    !reachable()
}

/// The socket `libwayland` would connect to; `None` when the environment does not tell.
fn wayland_socket(display: Option<OsString>, runtime: Option<OsString>) -> Option<PathBuf> {
    let display = PathBuf::from(display.unwrap_or_else(|| "wayland-0".into()));
    if display.is_absolute() {
        return Some(display);
    }
    Some(PathBuf::from(runtime?).join(display))
}

struct LinuxGuardOs {
    launch: Launch,
    began: Instant,
    dir: PathBuf,
    /// The haven the last start made.
    child: Option<Child>,
    pid: u32,
    /// `None` when the process was gone before it could be opened.
    pidfd: Option<OwnedFd>,
    vitals: Option<File>,
}

impl LinuxGuardOs {
    fn new(launch: &Launch) -> Self {
        Self {
            launch: launch.clone(),
            began: Instant::now(),
            dir: runtime_dir(),
            child: None,
            pid: 0,
            pidfd: None,
            vitals: None,
        }
    }

    fn vitals_path(&self, pid: u32) -> PathBuf {
        vitals::path(&self.dir, &self.launch.instance, pid)
    }

    fn open(&mut self, pid: u32) {
        self.pid = pid;
        self.pidfd = i32::try_from(pid)
            .ok()
            .and_then(Pid::from_raw)
            .and_then(|p| pidfd_open(p, PidfdFlags::empty()).ok());
        self.vitals = File::open(self.vitals_path(pid)).ok();
    }

    /// The exit code of the watched process, which has ended.
    fn ended(&mut self) -> u32 {
        let child = self.child.as_mut().filter(|c| c.id() == self.pid);
        let code = match child {
            Some(child) => child.wait().map_or(GONE_EXIT, code_of_child),
            None => code_of_stranger(self.vitals.as_ref().and_then(vitals::read)),
        };
        let _ = std::fs::remove_file(self.vitals_path(self.pid));
        code
    }
}

/// Whether the process of `fd` ended within `timeout`.
fn ended_within(fd: &OwnedFd, timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let left = Timespec::try_from(left).ok();
        match poll(&mut [PollFd::new(fd, PollFlags::IN)], left.as_ref()) {
            Ok(ready) => return ready > 0,
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => {
                thread::sleep(timeout);
                return false;
            }
        }
    }
}

impl GuardOs for LinuxGuardOs {
    fn now(&mut self) -> Duration {
        self.began.elapsed()
    }

    fn wait(&mut self, pid: u32, timeout: Duration) -> Option<u32> {
        if self.pid != pid {
            self.open(pid);
        }
        if let Some(fd) = &self.pidfd
            && !ended_within(fd, timeout)
        {
            return None;
        }
        Some(self.ended())
    }

    fn heartbeat(&mut self, pid: u32) -> Option<u64> {
        // Opened anew each time: a haven that was just started may only now have made it.
        if let Ok(file) = File::open(self.vitals_path(pid)) {
            self.vitals = Some(file);
        }
        self.vitals
            .as_ref()
            .and_then(vitals::read)
            .map(|seen| seen.beats)
    }

    fn kill(&mut self, _pid: u32) {
        if let Some(fd) = &self.pidfd {
            let _ = pidfd_send_signal(fd, Signal::KILL);
        }
    }

    fn spawn(&mut self) -> Result<u32, String> {
        let child = detached(&self.launch.args)
            .and_then(|mut c| c.spawn())
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        self.child = Some(child);
        self.open(pid);
        Ok(pid)
    }

    fn sleep(&mut self, d: Duration) {
        thread::sleep(d);
    }

    fn session_ending(&mut self) -> bool {
        if self.launch.headless {
            return false;
        }
        let socket = wayland_socket(
            std::env::var_os("WAYLAND_DISPLAY"),
            std::env::var_os("XDG_RUNTIME_DIR"),
        );
        socket.is_some_and(|socket| {
            compositor_gone(|| UnixStream::connect(&socket).is_ok(), thread::sleep)
        })
    }

    fn log(&mut self, line: &str) {
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.launch.log_file)
        {
            append_log(&mut f, line);
        }
    }

    fn tell_user(&mut self, text: &str) {
        if let Err(e) = haven_platform_linux::notify_user(text) {
            self.log(&format!("no notification ({e}): {text}"));
        }
    }

    // haven hides the cursor only on its own surface (`wl_pointer.set_cursor` with none), and
    // the compositor drops that with the client, however it ends: there is nothing to undo.
    fn restore_cursor(&mut self) {}
}

/// haven's side: makes the vitals file and starts the guard once the instance is up.
#[derive(Debug)]
pub struct LinuxSupervision {
    args: Vec<OsString>,
    instance: InstanceId,
    vitals: OnceLock<Vitals>,
}

impl LinuxSupervision {
    /// `args`: the arguments to give the guard (and so a restarted haven).
    pub fn new(args: Vec<OsString>, instance: InstanceId) -> Arc<Self> {
        Arc::new(Self {
            args,
            instance,
            vitals: OnceLock::new(),
        })
    }
}

impl Supervision for LinuxSupervision {
    fn started(&self) {
        let dir = runtime_dir();
        vitals::sweep(&dir, &self.instance, |pid| {
            Path::new(&format!("/proc/{pid}")).exists()
        });
        let path = vitals::path(&dir, &self.instance, std::process::id());
        match Vitals::create(&path) {
            Ok(v) => {
                let _ = self.vitals.set(v);
            }
            Err(e) => {
                tracing::warn!("guard: no vitals file, so no guard: {e}");
                return;
            }
        }
        if let Err(e) = spawn_guard(&self.args) {
            tracing::warn!("guard not started: {e}");
        }
    }

    fn beat(&self) {
        if let Some(v) = self.vitals.get() {
            v.beat();
        }
    }

    fn quitting(&self) {
        if let Some(v) = self.vitals.get() {
            v.quitting();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Exit;
    use crate::vitals::Seen;

    fn restarted(code: u32) -> bool {
        Exit::Code(code).needs_restart()
    }

    /// A wait status as the system gives it: the exit code in the second byte, else a signal.
    fn status(raw: i32) -> ExitStatus {
        ExitStatus::from_raw(raw)
    }

    #[test]
    fn a_child_is_restarted_after_a_crash_or_a_kill_only() {
        assert!(!restarted(code_of_child(status(0))), "quit");
        assert!(!restarted(code_of_child(status(1 << 8))), "failed start");
        for signal in [SIGTERM, SIGINT, SIGHUP] {
            assert!(!restarted(code_of_child(status(signal))), "{signal}");
        }
        assert!(restarted(code_of_child(status(101 << 8))), "panic");
        assert!(restarted(code_of_child(status(70 << 8))), "Wayland gone");
        assert!(restarted(code_of_child(status(9))), "kill -9");
        assert!(restarted(code_of_child(status(6 | 0x80))), "abort, dumped");
        assert_eq!(code_of_child(status(9)), SIGNAL_EXIT + 9);
    }

    #[test]
    fn a_haven_that_is_no_child_is_restarted_without_the_mark() {
        let seen = |quit| Some(Seen { beats: 3, quit });
        assert!(!restarted(code_of_stranger(seen(true))));
        assert!(restarted(code_of_stranger(seen(false))));
        assert!(!restarted(code_of_stranger(None)), "nothing known");
    }

    #[test]
    fn a_compositor_that_comes_back_in_time_does_not_end_the_session() {
        let mut slept = Duration::ZERO;
        let mut tries = 0;
        let gone = compositor_gone(
            || {
                tries += 1;
                tries > 20
            },
            |d| slept += d,
        );
        assert!(!gone);
        assert_eq!(slept, Duration::from_secs(4));
    }

    #[test]
    fn a_compositor_gone_for_ten_seconds_ends_the_session() {
        let mut slept = Duration::ZERO;
        assert!(compositor_gone(|| false, |d| slept += d));
        assert_eq!(slept, COMPOSITOR_WAIT);
        assert!(!compositor_gone(|| true, |_| panic!("no wait needed")));
    }

    #[test]
    fn the_compositor_socket_is_found_as_libwayland_does() {
        let os = |s: &str| Some(OsString::from(s));
        let socket = |d, r| wayland_socket(d, r);
        assert_eq!(socket(os("w-1"), os("/run/u")), Some("/run/u/w-1".into()));
        assert_eq!(socket(None, os("/run/u")), Some("/run/u/wayland-0".into()));
        assert_eq!(socket(os("/s/w"), None), Some("/s/w".into()));
        assert_eq!(socket(os("w-1"), None), None);
    }
}

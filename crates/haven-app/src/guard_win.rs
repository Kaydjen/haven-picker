//! The guard on Windows: the real [`GuardOs`] and the entry of `haven --guard <pid>`.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use haven_platform_win::{NamedMutex, ProcessHandle, Vitals};

use crate::app::Supervision;
use crate::guard::{End, GuardOs, Timings, utc_stamp, watch};
use crate::instance::InstanceId;

/// `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`: no console of its own, no Ctrl+C from ours.
const DETACHED: u32 = 0x0800_0000 | 0x0000_0200;

/// What the guard needs to start haven again.
#[derive(Debug, Clone)]
pub struct Launch {
    /// The arguments haven was started with, without one-shot commands and test faults.
    pub args: Vec<OsString>,
    pub log_file: PathBuf,
    pub instance: InstanceId,
    pub timings: Timings,
}

fn guard_mutex_name(id: &InstanceId) -> String {
    format!("{}-guard", id.lock_name())
}

/// Starts the guard for the running haven (this process) unless one watches this instance
/// already. Never waits for it.
pub fn spawn_guard(launch_args: &[OsString]) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    Command::new(exe)
        .arg("--guard")
        .arg(std::process::id().to_string())
        .args(launch_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED)
        .spawn()
        .map(drop)
}

/// The body of `haven --guard <pid>`: watch until haven quits or the guard gives up.
pub fn run(pid: u32, launch: &Launch) -> End {
    // A guard that is just ending may still hold the name: try for a moment.
    let mut one_guard_per_instance = None;
    for _ in 0..5 {
        match NamedMutex::acquire(&guard_mutex_name(&launch.instance)) {
            Ok(Some(m)) => {
                one_guard_per_instance = Some(m);
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(_) => break,
        }
    }
    let Some(_one_guard_per_instance) = one_guard_per_instance else {
        // Another guard already watches this instance (it started this haven after a restart).
        return End::Quit;
    };
    haven_platform_win::end_last_at_shutdown();
    let mut os = WinGuardOs::new(launch);
    os.log(&format!("guard (pid {}) watches haven (pid {pid})", std::process::id()));
    os.open(pid);
    watch(&mut os, pid, &launch.timings)
}

struct WinGuardOs {
    launch: Launch,
    began: Instant,
    process: Option<ProcessHandle>,
    vitals: Option<Vitals>,
    vitals_pid: u32,
}

impl WinGuardOs {
    fn new(launch: &Launch) -> Self {
        Self {
            launch: launch.clone(),
            began: Instant::now(),
            process: None,
            vitals: None,
            vitals_pid: 0,
        }
    }

    fn open(&mut self, pid: u32) {
        self.process = ProcessHandle::open(pid);
        self.vitals = None;
        self.vitals_pid = pid;
    }
}

impl GuardOs for WinGuardOs {
    fn now(&mut self) -> Duration {
        self.began.elapsed()
    }

    fn wait(&mut self, pid: u32, timeout: Duration) -> Option<u32> {
        if self.vitals_pid != pid {
            self.open(pid);
        }
        match &self.process {
            Some(p) => p.wait(u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX)),
            // Gone before it could be opened: ended, and not by a normal quit we know of.
            None => Some(1),
        }
    }

    fn heartbeat(&mut self, pid: u32) -> Option<u64> {
        if self.vitals.is_none() {
            self.vitals = Vitals::open(pid);
        }
        self.vitals.as_ref().map(Vitals::read)
    }

    fn kill(&mut self, _pid: u32) {
        if let Some(p) = &self.process {
            p.terminate();
        }
    }

    fn spawn(&mut self) -> Result<u32, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let child = Command::new(exe)
            .args(&self.launch.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED)
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        self.open(pid);
        Ok(pid)
    }

    fn sleep(&mut self, d: Duration) {
        std::thread::sleep(d);
    }

    fn session_ending(&mut self) -> bool {
        haven_platform_win::session_ending()
    }

    fn log(&mut self, line: &str) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let text = format!("{}  WARN haven::guard: {line}\n", utc_stamp(secs));
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.launch.log_file)
        {
            let _ = f.write_all(text.as_bytes());
        }
    }

    fn tell_user(&mut self, text: &str) {
        haven_platform_win::message_box("haven", text);
    }

    fn restore_cursor(&mut self) {
        if !haven_platform_win::restore_system_cursors() {
            self.log("the mouse cursors could not be reloaded");
        }
    }
}

/// haven's side: makes the heartbeat block and starts the guard once the instance is up.
#[derive(Debug)]
pub struct WinSupervision {
    args: Vec<OsString>,
    vitals: std::sync::OnceLock<Vitals>,
}

impl WinSupervision {
    /// `args`: the arguments to give the guard (and so a restarted haven).
    pub fn new(args: Vec<OsString>) -> Self {
        Self { args, vitals: std::sync::OnceLock::new() }
    }
}

impl Supervision for WinSupervision {
    fn started(&self) {
        match Vitals::create(std::process::id()) {
            Ok(v) => {
                let _ = self.vitals.set(v);
            }
            Err(e) => {
                tracing::warn!("guard: no heartbeat block, so no guard: {e}");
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
}

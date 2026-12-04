//! The guard process end to end: a real `haven --headless --supervised` that is made to crash
//! or hang on purpose, and a guard that has to start it again. No window, no hook, no hotkey.
#![cfg(windows)]
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;

const HAVEN: &str = env!("CARGO_BIN_EXE_haven");
const LONG: Duration = Duration::from_secs(40);

/// One supervised instance in its own config directory; everything it starts is ended on drop.
struct Run {
    dir: TempDir,
    name: String,
    first: Option<Child>,
}

impl Run {
    fn start(tag: &str, fault: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("guard{tag}{}", std::process::id());
        let mut cmd = Command::new(HAVEN);
        cmd.args(["--headless", "--supervised", "--guard-poll-ms", "300", "--instance", &name])
            .arg("--config-dir")
            .arg(dir.path());
        if let Some(f) = fault {
            cmd.args(["--fault", f]);
        }
        let first = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self { dir, name, first: Some(first) }
    }

    fn haven(&self, command: &str) -> Option<String> {
        let out = Command::new(HAVEN)
            .args(["--instance", &self.name, command])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// The process id the running instance reports, `None` while it does not answer.
    fn pid(&self) -> Option<u64> {
        let text = self.haven("state")?;
        serde_json::from_str::<serde_json::Value>(&text).ok()?["pid"].as_u64()
    }

    fn wait_for<T>(&self, what: &str, mut f: impl FnMut(&Self) -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            if let Some(v) = f(self) {
                return v;
            }
            assert!(start.elapsed() < LONG, "timed out waiting for {what}\n{}", self.log());
            thread::sleep(Duration::from_millis(200));
        }
    }

    fn log_path(&self) -> PathBuf {
        self.dir.path().join("state").join("haven.log")
    }

    fn log(&self) -> String {
        fs::read_to_string(self.log_path()).unwrap_or_default()
    }

    fn guard_pid(&self) -> Option<u32> {
        let log = self.log();
        let line = log.lines().find(|l| l.contains("watches haven"))?;
        let rest = line.split("guard (pid ").nth(1)?;
        rest.split(')').next()?.parse().ok()
    }
}

fn alive(pid: u32) -> bool {
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).contains("haven.exe")
}

fn kill(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

impl Drop for Run {
    fn drop(&mut self) {
        // The guard first: while it lives, an ended haven is started again.
        if let Some(g) = self.guard_pid() {
            kill(g);
        }
        let _ = self.haven("quit");
        thread::sleep(Duration::from_millis(800));
        if let Some(pid) = self.pid() {
            kill(u32::try_from(pid).unwrap());
        }
        if let Some(mut c) = self.first.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[test]
fn a_crashed_haven_is_started_again_and_a_quit_ends_the_guard() {
    let run = Run::start("crash", Some("crash:2500"));
    let first = run.wait_for("the first haven", Run::pid);
    let second = run.wait_for("a new haven after the crash", |r| r.pid().filter(|p| *p != first));
    assert_ne!(first, second);
    let log = run.log();
    assert!(log.contains("crashed"), "the cause is logged:\n{log}");
    assert!(log.contains("started again"), "{log}");

    // The restarted haven has no fault: it stays; a normal quit ends it and the guard.
    thread::sleep(Duration::from_secs(1));
    assert_eq!(run.pid(), Some(second));
    let guard = run.guard_pid().expect("the guard logged itself");
    assert!(alive(guard), "the guard is alive while haven runs");
    run.haven("quit").expect("quit");
    run.wait_for("the guard to end", |_| (!alive(guard)).then_some(()));
    assert!(run.log().contains("quit normally"), "{}", run.log());
    assert!(run.pid().is_none(), "no restart after a quit");
}

#[test]
fn a_hung_haven_is_ended_and_started_again() {
    let run = Run::start("hang", Some("hang:2000"));
    let first = run.wait_for("the first haven", Run::pid);
    let second = run.wait_for("a new haven after the hang", |r| r.pid().filter(|p| *p != first));
    assert_ne!(first, second);
    let log = run.log();
    assert!(log.contains("stopped answering"), "the cause is logged:\n{log}");
    assert!(
        !alive(u32::try_from(first).unwrap()),
        "the hung process was ended, not left behind"
    );
}

#[test]
fn a_normal_quit_is_not_restarted() {
    let run = Run::start("quit", None);
    run.wait_for("haven", Run::pid);
    let guard = run.wait_for("the guard", Run::guard_pid);
    run.haven("quit").expect("quit");
    run.wait_for("the guard to end", |_| (!alive(guard)).then_some(()));
    thread::sleep(Duration::from_secs(1));
    assert!(run.pid().is_none(), "nothing was started again");
    assert!(!run.log().contains("started again"));
}

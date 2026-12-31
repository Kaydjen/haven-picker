//! The guard process end to end: a real `haven --headless --supervised` that is made to crash
//! or hang on purpose, and a guard that has to start it again. No window, no hook, no hotkey.
#![cfg(any(windows, target_os = "linux"))]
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
    /// The runtime folder of the instance, apart from the user's.
    #[cfg(target_os = "linux")]
    runtime: TempDir,
    /// How haven finds its signals, whatever the test itself was started with.
    #[cfg(target_os = "linux")]
    signals: &'static str,
    name: String,
    first: Option<Child>,
}

impl Run {
    fn new(tag: &str) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            #[cfg(target_os = "linux")]
            runtime: tempfile::tempdir().unwrap(),
            #[cfg(target_os = "linux")]
            signals: "--default-signal=TERM,INT,HUP",
            name: format!("guard{tag}{}", std::process::id()),
            first: None,
        }
    }

    fn start(tag: &str, fault: Option<&str>) -> Self {
        let mut run = Self::new(tag);
        let mut cmd = run.supervised();
        if let Some(f) = fault {
            cmd.args(["--fault", f]);
        }
        run.first = Some(cmd.spawn().unwrap());
        run
    }

    /// A supervised haven of this instance, not started yet.
    fn supervised(&self) -> Command {
        let mut cmd = self.command();
        cmd.args(["--headless", "--supervised", "--guard-poll-ms", "300", "--instance", &self.name])
            .arg("--config-dir")
            .arg(self.dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    #[cfg(windows)]
    #[allow(clippy::unused_self)] // the Linux one needs it
    fn command(&self) -> Command {
        Command::new(HAVEN)
    }

    /// Haven without the user's desktop: no notification, no lock or vitals in the session's
    /// runtime folder, and no core dump (nor a crash report on the screen) from a test crash.
    #[cfg(target_os = "linux")]
    fn command(&self) -> Command {
        let mut cmd = Command::new("env");
        cmd.args([self.signals, "prlimit", "--core=1:1", HAVEN])
            .env("XDG_RUNTIME_DIR", self.runtime.path())
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
            .env_remove("WAYLAND_DISPLAY");
        cmd
    }

    fn haven(&self, command: &str) -> Option<String> {
        let out = self
            .command()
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

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).contains("haven.exe")
}

/// Also true of a zombie: an ended process must have been collected.
#[cfg(target_os = "linux")]
fn alive(pid: u32) -> bool {
    PathBuf::from(format!("/proc/{pid}")).exists()
}

#[cfg(windows)]
fn kill(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(target_os = "linux")]
fn kill(pid: u32) {
    signal(pid, "KILL");
}

#[cfg(target_os = "linux")]
fn signal(pid: u32, name: &str) {
    let _ = Command::new("kill")
        .args([&format!("-{name}"), &pid.to_string()])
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
        #[cfg(target_os = "linux")]
        for (pid, _) in self.processes() {
            kill(pid);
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
    // Linux tells the guard nothing about a process it did not start.
    let cause = if cfg!(windows) { "crashed" } else { "ended without quitting" };
    assert!(log.contains(cause), "the cause is logged:\n{log}");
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
    #[cfg_attr(windows, expect(unused_mut))]
    let mut run = Run::start("hang", Some("hang:2000"));
    let first = run.wait_for("the first haven", Run::pid);
    let second = run.wait_for("a new haven after the hang", |r| r.pid().filter(|p| *p != first));
    assert_ne!(first, second);
    let log = run.log();
    assert!(log.contains("stopped answering"), "the cause is logged:\n{log}");
    // The test is the parent of the first one: until it is collected, its id stays taken.
    #[cfg(target_os = "linux")]
    run.ended();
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

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    impl Run {
        /// The running processes of this instance, with their arguments.
        pub fn processes(&self) -> Vec<(u32, Vec<String>)> {
            fs::read_dir("/proc")
                .unwrap()
                .flatten()
                .filter_map(|e| {
                    let pid: u32 = e.file_name().to_str()?.parse().ok()?;
                    let line = fs::read(e.path().join("cmdline")).ok()?;
                    let args: Vec<String> = line
                        .split(|b| *b == 0)
                        .map(|a| String::from_utf8_lossy(a).into_owned())
                        .collect();
                    args.contains(&self.name).then_some((pid, args))
                })
                .collect()
        }

        fn guards(&self) -> usize {
            self.processes()
                .iter()
                .filter(|(_, args)| args.iter().any(|a| a == "--guard"))
                .count()
        }

        /// The first haven is a child of the test: collects it once it ended.
        fn first_ended(&mut self) -> Option<std::process::ExitStatus> {
            self.first.as_mut()?.try_wait().unwrap()
        }

        pub fn ended(&mut self) -> std::process::ExitStatus {
            let start = Instant::now();
            loop {
                if let Some(status) = self.first_ended() {
                    return status;
                }
                assert!(start.elapsed() < LONG, "haven did not end\n{}", self.log());
                thread::sleep(Duration::from_millis(100));
            }
        }

        fn current(&self) -> u32 {
            u32::try_from(self.wait_for("haven", Run::pid)).unwrap()
        }

        fn next_after(&self, pid: u32) -> u32 {
            self.wait_for("a new haven", |r| {
                r.pid().filter(|p| *p != u64::from(pid))?.try_into().ok()
            })
        }

        /// Waits until nothing of the instance runs, then makes sure nothing comes back.
        fn all_gone(&mut self) {
            let start = Instant::now();
            loop {
                let _ = self.first_ended();
                if self.processes().is_empty() {
                    break;
                }
                assert!(start.elapsed() < LONG, "left: {:?}\n{}", self.processes(), self.log());
                thread::sleep(Duration::from_millis(100));
            }
            thread::sleep(Duration::from_millis(800));
            assert!(self.processes().is_empty(), "{}", self.log());
        }
    }

    /// Ended children of `parent` that nobody collected.
    fn zombies(parent: u32) -> Vec<String> {
        fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter_map(|e| fs::read_to_string(e.path().join("stat")).ok())
            .filter(|stat| {
                let mut after = stat.rsplit(')').next().unwrap_or_default().split_whitespace();
                after.next() == Some("Z") && after.next() == Some(parent.to_string().as_str())
            })
            .collect()
    }

    #[test]
    fn kill_9_is_restarted_and_leaves_no_zombie() {
        let mut run = Run::start("kill", None);
        let first = run.current();
        let guard = run.wait_for("the guard", Run::guard_pid);
        assert_eq!(zombies(first), Vec::<String>::new());

        // The first haven is no child of the guard; the one it starts is.
        kill(first);
        let second = run.next_after(first);
        assert!(!run.ended().success(), "the first was killed");
        kill(second);
        let third = run.next_after(second);
        assert!(!alive(second), "the guard collected its child");
        thread::sleep(Duration::from_millis(1500));
        assert_eq!(zombies(guard), Vec::<String>::new());
        assert_eq!(zombies(third), Vec::<String>::new(), "its second guard was collected");
        assert_eq!(run.guards(), 1, "{:?}", run.processes());
        let log = run.log();
        assert!(log.contains("ended without quitting"), "{log}");
        assert!(log.contains("was ended by signal 9"), "{log}");

        run.haven("quit").expect("quit");
        run.all_gone();
        let left: Vec<_> = fs::read_dir(run.runtime.path())
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "vitals"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn a_signal_that_asks_haven_to_end_is_a_quit() {
        for name in ["TERM", "INT", "HUP"] {
            let mut run = Run::start(&format!("sig{name}"), None);
            let pid = run.current();
            run.wait_for("the guard", Run::guard_pid);
            signal(pid, name);
            let status = run.ended();
            assert!(status.success(), "{name}: {status:?}");
            run.all_gone();
            let log = run.log();
            assert!(log.contains("haven stopping"), "the ordinary quit path: {log}");
            assert!(log.contains("quit normally"), "{name}: {log}");
            assert!(!log.contains("started again"), "{name}: {log}");
        }
    }

    #[test]
    fn a_restarted_haven_ends_on_a_signal_too() {
        let mut run = Run::start("sigchild", None);
        let first = run.current();
        run.wait_for("the guard", Run::guard_pid);
        kill(first);
        let second = run.next_after(first);
        signal(second, "TERM");
        run.all_gone();
        assert_eq!(run.log().matches("haven started again").count(), 1, "{}", run.log());
    }

    #[test]
    fn an_ignored_hangup_stays_ignored() {
        let mut run = Run::new("nohup");
        run.signals = "--ignore-signal=HUP";
        run.first = Some(run.supervised().spawn().unwrap());
        let pid = run.current();
        signal(pid, "HUP");
        thread::sleep(Duration::from_secs(1));
        assert_eq!(run.pid(), Some(u64::from(pid)));
        run.haven("quit").expect("quit");
        run.all_gone();
    }

    #[test]
    fn a_failed_start_is_not_tried_again() {
        // A folder where the lock file belongs makes every start fail.
        let lock_of = |run: &Run| {
            let found = fs::read_dir(run.runtime.path())
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| {
                    let name = p.to_string_lossy();
                    name.ends_with(&format!("{}.lock", run.name))
                });
            found.expect("the lock file")
        };
        let mut run = Run::start("fails", None);
        let first = run.current();
        run.wait_for("the guard", Run::guard_pid);
        let lock = lock_of(&run);
        fs::remove_file(&lock).unwrap();
        fs::create_dir(&lock).unwrap();

        let status = run.supervised().status().unwrap();
        assert_eq!(status.code(), Some(1), "a start by hand fails");

        kill(first);
        run.all_gone();
        let log = run.log();
        assert_eq!(log.matches("haven started again").count(), 1, "one try, no loop: {log}");
        assert_eq!(log.matches("watches haven").count(), 1, "{log}");
    }

    #[test]
    fn repeated_crashes_make_the_guard_give_up() {
        let mut run = Run::start("often", None);
        let mut pid = run.current();
        run.wait_for("the guard", Run::guard_pid);
        for _ in 0..5 {
            kill(pid);
            pid = run.next_after(pid);
        }
        kill(pid);
        run.all_gone();
        let log = run.log();
        assert!(log.contains("gives up"), "{log}");
        assert!(log.contains("no notification"), "no bus, so it is in the log: {log}");
        assert_eq!(log.matches("haven started again").count(), 5, "{log}");
    }

    #[test]
    fn a_second_haven_adds_no_guard() {
        let mut run = Run::start("twice", None);
        run.current();
        run.wait_for("the guard", Run::guard_pid);
        let status = run.supervised().status().unwrap();
        assert!(status.success(), "already running: {status:?}");
        thread::sleep(Duration::from_millis(1500));
        assert_eq!(run.guards(), 1, "{:?}", run.processes());
        run.haven("quit").expect("quit");
        run.all_gone();
    }
}

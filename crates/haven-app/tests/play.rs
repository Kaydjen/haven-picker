//! `haven play` end to end: a real `haven --headless`, a real `haven play` and small shell
//! scripts as the games. systemd is replaced by scripts of the same names on `PATH`, so that no
//! unit of the user's is ever asked or made. No window, no hook, no hotkey.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use haven_app::instance::InstanceId;
use haven_settings::single;
use rustix::fs::{FlockOperation, flock};
use tempfile::TempDir;

const HAVEN: &str = env!("CARGO_BIN_EXE_haven");
const LONG: Duration = Duration::from_secs(40);

/// Takes the call, then runs what follows `--` apart from the caller.
const SYSTEMD_RUN: &str = r#"#!/bin/sh
echo "run $*" >> "$FAKES/calls"
env | grep '^LD_' >> "$FAKES/ld"
while [ "$1" != -- ]; do shift; done
shift
setsid "$@" </dev/null >/dev/null 2>&1 &
"#;

/// Answers from the files `mainpid` and `active`; a `stop` makes the service inactive.
const SYSTEMCTL: &str = r#"#!/bin/sh
shift
echo "ctl $*" >> "$FAKES/calls"
case "$*" in
  *Transient*) printf 'MainPID=%s\nFragmentPath=/x/h.service\nTransient=no\n' "$(cat "$FAKES/mainpid" 2>/dev/null || echo 0)" ;;
  *ActiveState*) echo "ActiveState=$(cat "$FAKES/active" 2>/dev/null || echo inactive)" ;;
  stop*) echo inactive > "$FAKES/active" ;;
esac
"#;

struct Run {
    /// The config folder, the runtime folder, the fakes and whatever the games write.
    dir: TempDir,
    name: String,
    children: Vec<Child>,
}

impl Run {
    fn new(tag: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["config", "runtime", "bin"] {
            fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let run = Self {
            name: format!("play{tag}{}", std::process::id()),
            dir,
            children: Vec::new(),
        };
        run.script("bin/systemd-run", SYSTEMD_RUN);
        run.script("bin/systemctl", SYSTEMCTL);
        run
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn script(&self, name: &str, text: &str) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// A game: `body` runs in the run's folder, with `haven` as a command for this instance.
    fn game(&self, name: &str, body: &str) -> PathBuf {
        let text = format!(
            "#!/bin/sh\ncd '{}' || exit 99\nhaven() {{ '{HAVEN}' --instance {} \"$@\"; }}\n{body}\n",
            self.dir.path().display(),
            self.name
        );
        self.script(name, &text)
    }

    /// Haven without the user's desktop, service manager or runtime folder.
    fn command(&self) -> Command {
        let mut path = self.path("bin").into_os_string();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let mut cmd = Command::new("env");
        cmd.args(["--default-signal=TERM,INT,HUP", "prlimit", "--core=1:1", HAVEN])
            .env("PATH", path)
            .env("FAKES", self.dir.path())
            .env("XDG_RUNTIME_DIR", self.path("runtime"))
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null())
            .args(["--instance", &self.name, "--headless", "--guard-poll-ms", "300"])
            .arg("--config-dir")
            .arg(self.path("config"));
        cmd
    }

    fn start(&mut self, extra: &[&str]) -> u64 {
        let child = self
            .command()
            .args(extra)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.children.push(child);
        self.wait_for("haven", Run::pid)
    }

    /// `haven play`, with `short` as the limit of a quick end.
    fn play(&self, short_ms: u64, game: &Path) -> Command {
        let mut cmd = self.command();
        cmd.args(["--play-short-ms", &short_ms.to_string(), "play"])
            .arg(game)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    fn pid(&self) -> Option<u64> {
        let out = self.command().arg("state").output().ok()?;
        serde_json::from_slice::<serde_json::Value>(&out.stdout).ok()?["pid"].as_u64()
    }

    fn wait_for<T>(&self, what: &str, mut f: impl FnMut(&Self) -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            if let Some(v) = f(self) {
                return v;
            }
            assert!(start.elapsed() < LONG, "timed out waiting for {what}\n{}", self.log());
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn wait_file(&self, name: &str) -> String {
        self.wait_for(name, |r| {
            fs::read_to_string(r.path(name))
                .ok()
                .filter(|t| t.ends_with('\n'))
        })
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("config/state/haven.log")).unwrap_or_default()
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.path("calls")).unwrap_or_default()
    }

    fn started_again(&self) -> bool {
        self.calls().lines().any(|l| l.starts_with("run "))
    }

    /// Every process that names this instance or runs a script of this run.
    fn processes(&self) -> Vec<u32> {
        let dir = self.dir.path().to_string_lossy().into_owned();
        let mut found = Vec::new();
        for entry in fs::read_dir("/proc").unwrap().flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let line = fs::read(entry.path().join("cmdline")).unwrap_or_default();
            let line = String::from_utf8_lossy(&line);
            if pid != std::process::id() && (line.contains(&self.name) || line.contains(&dir)) {
                found.push(pid);
            }
        }
        found
    }
}

fn kill(pid: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .stderr(Stdio::null())
        .status();
}

impl Drop for Run {
    fn drop(&mut self) {
        // Games end by themselves once this is there.
        let _ = fs::write(self.path("over"), "");
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
        // More than once: a guard may start a haven while the others are ended.
        for _ in 0..20 {
            let left = self.processes();
            if left.is_empty() {
                return;
            }
            left.into_iter().for_each(kill);
            thread::sleep(Duration::from_millis(100));
        }
        assert!(thread::panicking(), "processes are left: {:?}", self.processes());
    }
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Writes whether haven answers while the game runs.
const LOOK: &str = "if haven state >/dev/null 2>&1; then echo running > seen; else echo gone > seen; fi";

#[test]
fn haven_is_gone_during_the_game_and_back_after_it_with_the_games_exit_code() {
    let mut run = Run::new("back");
    let first = run.start(&[]);
    let game = run.game("game", &format!("{LOOK}\necho \"$LD_LIBRARY_PATH\" > kept\nexit 7"));
    let out = run
        .play(0, &game)
        .env("LD_LIBRARY_PATH", "/nonexistent/lib")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(7), "{}", text(&out));
    assert_eq!(run.wait_file("seen"), "gone\n");
    assert_eq!(run.wait_file("kept"), "/nonexistent/lib\n", "the game keeps its environment");
    assert_ne!(run.pid().expect("haven is back"), first);
    assert!(run.started_again(), "{}", run.calls());
    let ld = fs::read_to_string(run.path("ld")).unwrap_or_default();
    assert_eq!(ld, "", "the loader variables do not reach systemd-run");
}

#[test]
fn arguments_reach_the_game_as_they_are() {
    let run = Run::new("args");
    let game = run.game("game", "printf '%s\\0' \"$@\" > got\npwd > where");
    let odd = OsString::from_vec(vec![b'a', 0xff, b'b']);
    let args: [OsString; 7] = [
        "-x".into(),
        "--config-dir".into(),
        "elsewhere".into(),
        "--instance".into(),
        "--".into(),
        "--help".into(),
        odd,
    ];
    let out = run.play(0, &game).args(&args).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let mut expected = Vec::new();
    for a in &args {
        expected.extend_from_slice(a.clone().into_vec().as_slice());
        expected.push(0);
    }
    assert_eq!(fs::read(run.path("got")).unwrap(), expected);
}

#[test]
fn play_waits_for_everything_the_game_started() {
    let run = Run::new("tree");
    // The child of a shell that has ended, in a session of its own.
    let game = run.game(
        "game",
        "sh -c 'setsid sh -c \"sleep 1.5; echo late > late\" >/dev/null 2>&1 &'\nexit 5",
    );
    let out = run.play(0, &game).output().unwrap();
    assert_eq!(out.status.code(), Some(5), "{}", text(&out));
    assert!(run.path("late").exists(), "it returned before the grandchild ended");
}

#[test]
fn a_game_ended_by_a_signal_and_one_that_does_not_exist() {
    let mut run = Run::new("sig");
    run.start(&[]);
    let game = run.game("game", "kill -TERM $$");
    let out = run.play(0, &game).output().unwrap();
    assert_eq!(out.status.code(), Some(128 + 15), "{}", text(&out));

    run.wait_for("haven", Run::pid);
    let out = run.play(60_000, &run.path("no-such-game")).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out).contains("could not be started"), "{}", text(&out));
    assert!(run.pid().is_some(), "haven is back although it was quick");
}

#[test]
fn a_quick_end_leaves_haven_closed() {
    let mut run = Run::new("quick");
    run.start(&[]);
    let game = run.game("game", "exit 0");
    let out = run.play(60_000, &game).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(text(&out).contains("haven stays closed"), "{}", text(&out));
    assert_eq!(run.pid(), None);
    assert!(!run.started_again());
}

#[test]
fn a_haven_that_was_not_running_is_not_started() {
    let run = Run::new("none");
    let game = run.game("game", "exit 3");
    let out = run.play(0, &game).output().unwrap();
    assert_eq!((out.status.code(), text(&out).as_str()), (Some(3), ""));
    assert_eq!(run.pid(), None);
    assert!(!run.started_again());
}

#[test]
fn play_mode_off_and_a_config_that_cannot_be_read() {
    let mut run = Run::new("mode");
    let first = run.start(&[]);
    let file = run.path("config/config.toml");
    let game = run.game("game", LOOK);

    fs::write(&file, "[tuning]\nplay_mode = false\n").unwrap();
    let out = run.play(0, &game).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(run.wait_file("seen"), "running\n");
    assert_eq!(run.pid(), Some(first));

    let broken = "[tuning\nplay_mode = false\n";
    fs::write(&file, broken).unwrap();
    let out = run.play(0, &game).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(run.wait_file("seen"), "gone\n");
    assert_eq!(fs::read_to_string(&file).unwrap(), broken, "play writes no config");
}

#[test]
fn two_games_at_once_and_the_last_one_starts_haven_again() {
    let mut run = Run::new("two");
    run.start(&[]);
    let body = |n: u8| {
        format!("{LOOK}\necho > up{n}\nwhile [ ! -e end{n} ] && [ ! -e over ] && [ -d . ]; do sleep 0.1; done")
    };
    let one = run.game("one", &body(1));
    let two = run.game("two", &body(2));
    let mut first = run.play(0, &one).spawn().unwrap();
    run.wait_file("up1");
    let mut second = run.play(0, &two).spawn().unwrap();
    run.wait_file("up2");

    fs::write(run.path("end1"), "").unwrap();
    assert!(first.wait().unwrap().success());
    assert_eq!(run.pid(), None, "the other game still runs");
    assert!(!run.started_again());

    fs::write(run.path("end2"), "").unwrap();
    assert!(second.wait().unwrap().success());
    assert!(run.pid().is_some());
}

#[test]
fn a_killed_play_leaves_haven_closed_and_so_does_the_next_one() {
    let mut run = Run::new("kill");
    run.start(&[]);
    let game = run.game(
        "game",
        "echo > up\nwhile [ ! -e over ] && [ -d . ]; do sleep 0.1; done",
    );
    let mut play = run.play(0, &game).spawn().unwrap();
    run.wait_file("up");
    play.kill().unwrap();
    play.wait().unwrap();
    assert_eq!(run.pid(), None);

    let next = run.game("next", "exit 0");
    let out = run.play(0, &next).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(run.pid(), None, "what the killed play had noted is over");
    assert!(!run.started_again());
}

#[test]
fn a_haven_that_hangs_keeps_the_game_from_starting() {
    let mut run = Run::new("hang");
    run.start(&["--fault", "hang:1500"]);
    thread::sleep(Duration::from_secs(2));
    let game = run.game("game", "echo > up");
    let began = Instant::now();
    let out = run.play(0, &game).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out).contains("was not started"), "{}", text(&out));
    assert!(!run.path("up").exists());
    assert!(began.elapsed() < Duration::from_secs(20), "{:?}", began.elapsed());
    assert!(!run.started_again());
}

#[test]
fn a_haven_that_holds_its_lock_but_does_not_answer_yet() {
    let run = Run::new("lock");
    let id = InstanceId::new(Some(&run.name));
    let lock = fs::File::create(run.path(&format!("runtime/{}.lock", id.pipe_name()))).unwrap();
    flock(&lock, FlockOperation::NonBlockingLockExclusive).unwrap();
    let game = run.game("game", "echo > up");

    let held = thread::spawn(move || {
        thread::sleep(Duration::from_secs(2));
        drop(lock);
    });
    let began = Instant::now();
    let mut play = run.play(60_000, &game).spawn().unwrap();
    run.wait_file("up");
    assert!(began.elapsed() >= Duration::from_secs(2), "started while the lock was held");
    held.join().unwrap();
    assert!(play.wait().unwrap().success());
}

#[test]
fn a_guard_in_its_pause_does_not_start_haven_during_the_game() {
    let mut run = Run::new("guard");
    let mut pid = run.start(&["--supervised"]);
    // Three crashes: the guard then waits three seconds before the next start.
    for _ in 0..2 {
        kill(u32::try_from(pid).unwrap());
        for child in &mut run.children {
            let _ = child.try_wait();
        }
        let old = pid;
        pid = run.wait_for("a new haven", |r| r.pid().filter(|p| *p != old));
    }
    kill(u32::try_from(pid).unwrap());
    run.wait_for("the pause", |r| r.pid().is_none().then_some(()));

    let game = run.game(
        "game",
        &format!("sleep 4\n{LOOK}\nexit 0"),
    );
    let out = run
        .command()
        .args(["--supervised", "--play-short-ms", "0", "play"])
        .arg(&game)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}\n{}", text(&out), run.log());
    assert_eq!(run.wait_file("seen"), "gone\n", "{}", run.log());
    assert!(run.log().contains("restart 3 of the last 60 s in 3000 ms"), "{}", run.log());
    assert!(run.pid().is_some_and(|p| p != pid), "haven is back after the game");
}

#[test]
fn an_open_settings_window_is_asked_to_close() {
    let mut run = Run::new("window");
    run.start(&[]);
    let socket = format!("{}-settings", InstanceId::new(Some(&run.name)).pipe_name());
    let single::Claim::Window(Some(guard)) = single::claim(&socket, "") else {
        panic!("no window yet");
    };
    let (asked, asks) = mpsc::channel();
    let window = guard.serve(move |page| asked.send(page.to_owned()).unwrap()).unwrap();
    // The window: it goes away half a second after it was asked to.
    let closing = thread::spawn(move || {
        assert_eq!(asks.recv_timeout(LONG).unwrap(), single::CLOSE);
        thread::sleep(Duration::from_millis(500));
        drop(window);
    });
    let game = run.game("game", "echo > up");
    let out = run.play(0, &game).output().unwrap();
    closing.join().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(run.path("up").exists());
}

#[test]
fn a_settings_window_that_stays_open_keeps_the_game_from_starting() {
    let mut run = Run::new("stays");
    run.start(&[]);
    let socket = format!("{}-settings", InstanceId::new(Some(&run.name)).pipe_name());
    let single::Claim::Window(Some(guard)) = single::claim(&socket, "") else {
        panic!("no window yet");
    };
    let _window = guard.serve(|_| {}).unwrap();
    let game = run.game("game", "echo > up");
    let out = run.play(0, &game).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out).contains("settings window"), "{}", text(&out));
    assert!(!run.path("up").exists());
    assert!(run.pid().is_some(), "haven is back");
}

/// The service is only looked for where haven is in one: its cgroup says so.
fn in_a_service() -> bool {
    let cgroup = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let found = cgroup.lines().any(|l| l.ends_with(".service"));
    if !found {
        eprintln!("skipped: the tests do not run inside a .service cgroup");
    }
    found
}

#[test]
fn a_service_that_would_start_haven_again_is_stopped_and_haven_returns_by_it() {
    if !in_a_service() {
        return;
    }
    let mut run = Run::new("restart");
    let pid = run.start(&[]);
    fs::write(run.path("mainpid"), pid.to_string()).unwrap();
    fs::write(run.path("active"), "activating").unwrap();
    let game = run.game("game", LOOK);
    let out = run.play(0, &game).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(run.wait_file("seen"), "gone\n");
    let calls = run.calls();
    assert!(calls.contains("ctl stop --no-block -- "), "{calls}");
    // The fake starts nothing for a service, so the other way follows.
    assert!(calls.contains("ctl start -- "), "{calls}");
    assert!(run.pid().is_some(), "{calls}");
}

#[test]
fn a_service_still_active_after_the_quit_keeps_the_game_from_starting() {
    if !in_a_service() {
        return;
    }
    let mut run = Run::new("active");
    let pid = run.start(&[]);
    fs::write(run.path("mainpid"), pid.to_string()).unwrap();
    fs::write(run.path("active"), "active").unwrap();
    let game = run.game("game", "echo > up");
    let out = run.play(0, &game).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out).contains("still active"), "{}", text(&out));
    assert!(!run.path("up").exists());
    assert!(run.pid().is_some(), "haven is back");
}

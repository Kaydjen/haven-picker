#![allow(
    clippy::unwrap_used,
    clippy::format_push_string,
    clippy::needless_range_loop
)]

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use haven_app::app::{RunOptions, RunOutcome, run_with};
use haven_app::backend::Backend;
use haven_app::error::AppError;
use haven_app::instance::InstanceId;
use haven_app::ipc::{Request, Response, send};
use serde_json::Value;
use tempfile::TempDir;

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn unique_id() -> InstanceId {
    InstanceId::new(Some(&format!(
        "test{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    )))
}

fn menu_toml(name: &str, hotkey: &str) -> String {
    let mut s = format!("[menus.{name}]\nhotkey = \"{hotkey}\"\n");
    for i in 0..4 {
        s.push_str(&format!("[[menus.{name}.slots]]\nid = \"s{i}\"\naction = {{ type = \"open\", target = \"t\" }}\n"));
    }
    s
}

struct Instance {
    id: InstanceId,
    dir: TempDir,
    thread: Option<JoinHandle<Result<RunOutcome, AppError>>>,
}

impl Instance {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self::start_in(dir)
    }

    fn start_in(dir: TempDir) -> Self {
        let id = unique_id();
        let mut options = RunOptions::new(dir.path().to_owned(), id.clone());
        options.debounce = Duration::from_millis(100);
        let thread = thread::spawn(move || run_with(&options, Backend::headless()));
        wait_ready(&id);
        Self {
            id,
            dir,
            thread: Some(thread),
        }
    }

    fn req(&self, r: &Request) -> Response {
        send(&self.id, r).unwrap()
    }

    fn state(&self) -> Value {
        let r = self.req(&Request::State);
        assert!(r.ok, "{r:?}");
        r.data.unwrap()
    }

    fn open(&self, menu: &str) -> Response {
        self.req(&Request::Open { menu: menu.into() })
    }

    fn config(&self) -> std::path::PathBuf {
        self.dir.path().join("config.toml")
    }

    fn quit(mut self) -> RunOutcome {
        let r = self.req(&Request::Quit);
        assert!(r.ok);
        self.thread.take().unwrap().join().unwrap().unwrap()
    }
}

fn wait_ready(id: &InstanceId) {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if send(id, &Request::State).is_ok_and(|r| r.ok) {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("instance did not come up");
}

fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if cond() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn state_open_toggle_and_quit_round_trip() {
    let inst = Instance::start();

    let state = inst.state();
    assert_eq!(state["config_source"], "config_file");
    assert_eq!(state["open_menu"], Value::Null);
    assert_eq!(state["menus"][0]["id"], "main");
    assert_eq!(state["menus"][0]["slots"], 6);
    assert_eq!(state["menus"][0]["hotkey"], "Ctrl+Alt+Space");
    assert_eq!(state["issues"].as_array().unwrap().len(), 0);

    let r = inst.open("main");
    assert!(r.ok, "{r:?}");
    assert_eq!(r.data.as_ref().unwrap()["action"], "opened");
    assert_eq!(inst.state()["open_menu"], "main");

    let r = inst.open("main");
    assert_eq!(r.data.unwrap()["action"], "closed");
    assert_eq!(inst.state()["open_menu"], Value::Null);

    let r = inst.open("nosuch");
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("unknown menu"));

    let id = inst.id.clone();
    assert_eq!(inst.quit(), RunOutcome::Quit);
    assert!(matches!(
        send(&id, &Request::State),
        Err(AppError::NotRunning(_))
    ));
}

#[test]
fn a_second_start_with_the_same_id_does_nothing() {
    let inst = Instance::start();
    let other_dir = tempfile::tempdir().unwrap();
    let options = RunOptions::new(other_dir.path().to_owned(), inst.id.clone());
    assert_eq!(
        run_with(&options, Backend::headless()).unwrap(),
        RunOutcome::AlreadyRunning
    );
    // The first instance is untouched and nothing was written for the second one.
    assert_eq!(inst.state()["menus"][0]["id"], "main");
    assert!(fs::read_dir(other_dir.path()).unwrap().next().is_none());
    inst.quit();
}

#[test]
fn disabled_menus_cannot_be_opened() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("config.toml"),
        "[menus.tiny]\nhotkey = \"Ctrl+F2\"\n",
    )
    .unwrap();
    let inst = Instance::start_in(dir);
    let state = inst.state();
    assert_eq!(state["menus"][0]["id"], "tiny");
    assert!(state["menus"][0]["disabled"].is_string());
    let r = inst.open("tiny");
    assert!(!r.ok && r.error.unwrap().contains("disabled"));
    inst.quit();
}

#[test]
fn reload_applies_a_new_file_and_keeps_last_good_on_a_broken_one() {
    let inst = Instance::start();
    fs::write(inst.config(), menu_toml("second", "Ctrl+F3")).unwrap();
    let r = inst.req(&Request::Reload);
    assert_eq!(r.data.unwrap()["applied"], true);
    let state = inst.state();
    assert_eq!(state["menus"][0]["id"], "second");

    fs::write(inst.config(), "[menus.second\n").unwrap();
    inst.req(&Request::Reload);
    let state = inst.state();
    assert_eq!(state["config_source"], "last_good");
    assert_eq!(state["menus"][0]["id"], "second");
    assert!(
        state["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["kind"] == "syntax")
    );
    inst.quit();
}

#[test]
fn reload_waits_while_a_menu_is_open() {
    let inst = Instance::start();
    assert!(inst.open("main").ok);
    fs::write(inst.config(), menu_toml("second", "Ctrl+F3")).unwrap();
    let r = inst.req(&Request::Reload);
    assert_eq!(r.data.unwrap()["deferred"], true);
    let state = inst.state();
    assert_eq!(state["reload_pending"], true);
    assert_eq!(state["menus"][0]["id"], "main");

    assert!(inst.open("main").ok); // closes
    let state = inst.state();
    assert_eq!(state["reload_pending"], false);
    assert_eq!(state["menus"][0]["id"], "second");
    inst.quit();
}

#[test]
fn saving_the_file_reloads_it_by_itself() {
    let inst = Instance::start();
    // An editor-style save: temp file, then rename over config.toml.
    let tmp = inst.dir.path().join("config.toml.swp");
    fs::write(&tmp, menu_toml("watched", "Ctrl+F4")).unwrap();
    fs::rename(&tmp, inst.config()).unwrap();
    wait_until("the watcher reload", || {
        inst.state()["menus"][0]["id"] == "watched"
    });
    inst.quit();
}

fn haven(dir: &Path, id: &str, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_haven"));
    c.arg("--config-dir")
        .arg(dir)
        .arg("--instance")
        .arg(id)
        .args(args);
    c.stdin(Stdio::null());
    c
}

fn wait_exit(child: &mut Child) -> std::process::ExitStatus {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if let Some(s) = child.try_wait().unwrap() {
            return s;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    panic!("process did not exit");
}

#[test]
fn the_cli_binary_talks_to_a_running_instance() {
    let dir = tempfile::tempdir().unwrap();
    let id = format!("cli{}", std::process::id());

    // Not running yet: client commands fail.
    let out = haven(dir.path(), &id, &["state"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not running"));

    let mut server = haven(dir.path(), &id, &["--headless"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_ready(&InstanceId::new(Some(&id)));

    let out = haven(dir.path(), &id, &["state"]).output().unwrap();
    assert!(out.status.success());
    let state: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(state["menus"][0]["id"], "main");

    let out = haven(dir.path(), &id, &["open", "main"]).output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("opened"));
    let out = haven(dir.path(), &id, &["open", "main"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("closed"));
    let out = haven(dir.path(), &id, &["open", "nosuch"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        haven(dir.path(), &id, &["reload"])
            .output()
            .unwrap()
            .status
            .success()
    );

    // A second plain start is a no-op: exits 0 at once, leaves a line in the log.
    let mut second = haven(dir.path(), &id, &["--headless"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(wait_exit(&mut second).success());
    assert!(server.try_wait().unwrap().is_none());
    let log = fs::read_to_string(dir.path().join("state").join("haven.log")).unwrap();
    assert!(log.contains("already running"), "{log}");
    assert!(log.contains("haven started"));

    assert!(
        haven(dir.path(), &id, &["quit"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(wait_exit(&mut server).success());
    assert!(
        !haven(dir.path(), &id, &["state"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

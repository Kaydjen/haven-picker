//! A chain with `wait = true`: the next step starts only when the program has ended.

#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use common::{Harness, menu_toml, run_slot};
use haven_api::{
    Foreground, ForegroundInfo, Launcher, PlatformError, PlatformResult, RunAction,
};
use haven_app::ipc::Request;
use haven_testkit::{Call, FakePlatform};

const WAIT: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_millis(300);

const TEXT: &str = "{ type = \"text\", text = \"hello\" }";
const SLOW: &str = "{ type = \"run\", exe = \"slow.exe\", wait = true }";

/// Programs that run until the test ends them; `missing.exe` does not start.
#[derive(Clone, Default)]
struct Programs {
    fake: Arc<Mutex<Option<FakePlatform>>>,
    ended: Arc<AtomicBool>,
    started: Arc<AtomicUsize>,
    front: Arc<AtomicU64>,
}

/// The number of the window in front.
#[derive(Clone)]
struct Front(Arc<AtomicU64>);

impl Foreground for Front {
    fn current(&self) -> Option<ForegroundInfo> {
        Some(ForegroundInfo {
            exe: "any.exe".to_owned(),
            window: self.0.load(Ordering::SeqCst),
            ..ForegroundInfo::default()
        })
    }
}

impl Launcher for Programs {
    fn run(&self, a: &RunAction) -> PlatformResult<()> {
        if a.exe == "missing.exe" {
            return Err(PlatformError::new("spawn", "the program is not there"));
        }
        let fake = self.fake.lock().unwrap_or_else(PoisonError::into_inner).clone();
        fake.unwrap().run(a)?;
        self.started.fetch_add(1, Ordering::SeqCst);
        while a.wait && !self.ended.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    fn open(&self, _: &str) -> PlatformResult<()> {
        Ok(())
    }
}

fn chain(steps: &[&str]) -> String {
    format!("{{ type = \"chain\", steps = [{}] }}", steps.join(", "))
}

/// Starts the app with `first` in the upper slot and a plugin whose action is `of_plugin`.
fn start(first: &str, of_plugin: &str) -> (Harness, Programs) {
    let programs = Programs::default();
    let launcher = programs.clone();
    let other = run_slot("other.exe");
    let config = format!(
        "[tuning]\nflash_ms = 0\n{}",
        menu_toml("main", "Ctrl+Alt+Space", &[first, &other, &other, &other])
    );
    let h = Harness::start_with_backend(&config, |f, b| {
        *launcher.fake.lock().unwrap() = Some(f.clone());
        launcher.front.store(1, Ordering::SeqCst);
        b.foreground = Arc::new(Front(Arc::clone(&launcher.front)));
        b.launcher = Arc::new(launcher);
    });
    if !of_plugin.is_empty() {
        let dir = h.dir.path().join("plugins").join("chains");
        fs::create_dir_all(&dir).unwrap();
        let manifest = format!(
            "id = \"chains\"\nname = \"Chains\"\nversion = \"0.1.0\"\nprotocol_version = 0\n\
             kind = \"declarative\"\n[[actions]]\nid = \"go\"\nlabel = \"Go\"\nglyph = \"G\"\n\
             action = {of_plugin}\n"
        );
        fs::write(dir.join("plugin.toml"), manifest).unwrap();
        assert!(h.req(&Request::Reload).ok);
    }
    (h, programs)
}

fn choose(h: &Harness, dx: f32, dy: f32) {
    h.fake.press("main");
    h.until("the wheel", || h.state()["open_menu"] == "main");
    for _ in 0..3 {
        h.fake.pointer(dx, dy);
    }
    h.fake.release("main");
    h.until("the wheel to close", || h.state()["open_menu"].is_null());
}

fn first(h: &Harness) {
    choose(h, 0.0, -40.0);
}

fn sent(h: &Harness) -> usize {
    h.fake.count(|c| matches!(c, Call::Inject(..)))
}

fn started(programs: &Programs) -> usize {
    programs.started.load(Ordering::SeqCst)
}

/// Chooses the chain; returns how much was typed while the program ran and after it ended.
fn typed(h: &Harness, programs: &Programs) -> (usize, usize) {
    first(h);
    h.until("the program", || started(programs) == 1);
    thread::sleep(SETTLE);
    let during = sent(h);
    programs.ended.store(true, Ordering::SeqCst);
    h.until("the text", || sent(h) > 0);
    thread::sleep(SETTLE);
    (during, sent(h))
}

#[test]
fn the_next_step_waits_until_the_program_has_ended() {
    let (h, programs) = start(&chain(&[SLOW, TEXT]), "");
    assert_eq!(typed(&h, &programs), (0, 1));
    h.quit();
}

#[test]
fn a_chain_of_a_plugin_waits_too() {
    let inner = chain(&[SLOW]);
    let slot = "{ type = \"plugin\", plugin = \"chains\", action = \"go\" }";
    let (h, programs) = start(slot, &chain(&[&inner, TEXT]));
    assert_eq!(typed(&h, &programs), (0, 1));
    h.quit();
}

#[test]
fn programs_that_are_waited_for_do_not_hold_up_other_items() {
    let (h, programs) = start(&chain(&[SLOW, TEXT]), "");
    for n in 1..=3 {
        first(&h);
        h.until("one more program", || started(&programs) == n);
    }
    choose(&h, 40.0, 0.0);
    h.until("another item", || started(&programs) == 4);
    assert_eq!(sent(&h), 0);
    programs.ended.store(true, Ordering::SeqCst);
    h.until("the text of each", || sent(&h) == 3);
    h.quit();
}

#[test]
fn nothing_is_typed_when_another_window_came_in_front_meanwhile() {
    let (h, programs) = start(&chain(&[SLOW, TEXT]), "");
    first(&h);
    h.until("the program", || started(&programs) == 1);
    programs.front.store(99, Ordering::SeqCst);
    programs.ended.store(true, Ordering::SeqCst);
    // longer than the window gets to come back
    thread::sleep(Duration::from_secs(1));
    assert_eq!(sent(&h), 0);
    h.quit();
}

#[test]
fn a_window_that_comes_back_a_moment_later_still_gets_the_text() {
    let (h, programs) = start(&chain(&[SLOW, TEXT]), "");
    first(&h);
    h.until("the program", || started(&programs) == 1);
    programs.front.store(99, Ordering::SeqCst);
    programs.ended.store(true, Ordering::SeqCst);
    thread::sleep(Duration::from_millis(150));
    assert_eq!(sent(&h), 0);
    programs.front.store(1, Ordering::SeqCst);
    h.until("the text", || sent(&h) == 1);
    h.quit();
}

#[test]
fn a_program_that_does_not_start_ends_the_chain() {
    let missing = "{ type = \"run\", exe = \"missing.exe\", wait = true }";
    let (h, _) = start(&chain(&[missing, TEXT]), "");
    first(&h);
    thread::sleep(SETTLE);
    assert_eq!(sent(&h), 0);
    h.quit();
}

#[test]
fn a_running_program_does_not_hold_up_quitting() {
    let (h, programs) = start(&chain(&[SLOW, TEXT]), "");
    first(&h);
    h.until("the program", || started(&programs) == 1);
    let ended = Arc::clone(&programs.ended);
    let late = thread::spawn(move || {
        thread::sleep(WAIT);
        ended.store(true, Ordering::SeqCst);
    });
    let start = std::time::Instant::now();
    h.quit();
    assert!(start.elapsed() < WAIT / 2, "{:?}", start.elapsed());
    drop(late);
}

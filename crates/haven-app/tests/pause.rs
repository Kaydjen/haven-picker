//! The pause: for a full-screen program, by hand from the tray, and with the hotkey recorder.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use common::{Harness, menu_toml, run_slot};
use haven_api::{
    EnvEvent, EnvWatch, Foreground, ForegroundInfo, FullscreenKind, HotkeyEdge, HotkeyEvent,
    Inject, Injector, PlatformEvent, PlatformResult, SelectionReader, Sink, TrayCommand,
    Surface, TrayStatus,
};
use haven_app::ipc::Request;
use haven_testkit::{Call, FakePlatform};
use serde_json::json;

const WAIT: Duration = Duration::from_secs(10);
/// Long enough for something that must not happen to show itself.
const SETTLE: Duration = Duration::from_millis(500);

const ON: &str = "[tuning]\nflash_ms = 0\npause_in_fullscreen = \"all\"\n";
const OFF: &str = "[tuning]\nflash_ms = 0\n";

fn config(head: &str, hotkey: &str, first: &str, rest: &str) -> String {
    let other = run_slot("other.exe");
    let menu = menu_toml("main", hotkey, &[first, &other, &other, &other]);
    format!("{head}{menu}{rest}")
}

fn plain(head: &str) -> String {
    config(head, "Ctrl+Alt+Space", &run_slot("up.exe"), "")
}

/// The window in front, as the test says.
#[derive(Clone)]
struct Front(Arc<Mutex<Option<ForegroundInfo>>>);

impl Foreground for Front {
    fn current(&self) -> Option<ForegroundInfo> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

fn window(exe: &str, id: u64, fullscreen: FullscreenKind) -> ForegroundInfo {
    ForegroundInfo {
        exe: exe.to_owned(),
        window: id,
        fullscreen,
        ..ForegroundInfo::default()
    }
}

fn game() -> ForegroundInfo {
    window("game.exe", 2, FullscreenKind::Borderless)
}

fn desk() -> ForegroundInfo {
    window("notepad.exe", 1, FullscreenKind::None)
}

struct App {
    h: Harness,
    front: Front,
}

impl App {
    fn start(config: &str, front: ForegroundInfo) -> Self {
        let front = Front(Arc::new(Mutex::new(Some(front))));
        let asked = front.clone();
        let h = Harness::start_with_backend(config, |_, b| b.foreground = Arc::new(asked));
        Self { h, front }
    }

    /// `front` comes forward; `None`: no window is in front.
    fn show(&self, front: Option<ForegroundInfo>) {
        self.front.0.lock().unwrap_or_else(PoisonError::into_inner).clone_from(&front);
        self.h.fake.post(PlatformEvent::Env {
            event: EnvEvent::ForegroundChanged(front.unwrap_or_default()),
            at: self.h.fake.now(),
        });
        self.handled();
    }

    /// Returns once what was posted before has been handled: requests go the same way.
    fn handled(&self) {
        self.h.state();
    }

    fn tray(&self, command: TrayCommand) {
        self.h.fake.post(PlatformEvent::Tray {
            command,
            at: self.h.fake.now(),
        });
        self.handled();
    }

    /// A hotkey event that was on its way before the hotkeys were let go.
    fn late_hotkey(&self, edge: HotkeyEdge) {
        self.h.fake.post(PlatformEvent::Hotkey(HotkeyEvent {
            menu: "main".into(),
            edge,
            at: self.h.fake.now(),
        }));
        self.handled();
    }

    fn reload(&self, config: &str) {
        self.h.write_config(config);
        assert!(self.h.req(&Request::Reload).ok);
    }

    fn held(&self) -> usize {
        self.h.fake.registered().len()
    }

    #[track_caller]
    fn paused_for(&self, reasons: &[&str]) {
        let state = self.h.state();
        assert_eq!(state["pause_reasons"], json!(reasons), "{state}");
        assert_eq!(state["paused"], !reasons.is_empty(), "{state}");
    }

    fn tray_status(&self) -> Option<TrayStatus> {
        self.h.fake.calls().into_iter().rev().find_map(|c| match c {
            Call::TrayStatus(s) => Some(s),
            _ => None,
        })
    }

    fn open_wheel(&self) {
        self.h.fake.press("main");
        self.h.until("the wheel", || self.h.state()["open_menu"] == "main");
    }

    /// Opens the wheel and lets go over the upper slot.
    fn launch_first(&self) {
        self.open_wheel();
        for _ in 0..3 {
            self.h.fake.pointer(0.0, -40.0);
        }
        self.h.fake.release("main");
    }

    fn launched(&self) -> usize {
        self.h.fake.count(|c| matches!(c, Call::Run(..) | Call::Inject(..)))
    }
}

#[test]
fn a_full_screen_program_pauses_haven_until_another_window_comes() {
    let app = App::start(&plain(ON), desk());
    let all = app.held();
    assert!(all > 0);
    app.paused_for(&[]);

    app.show(Some(game()));
    app.paused_for(&["full_screen"]);
    assert_eq!(app.held(), 0);
    let status = app.tray_status().unwrap();
    assert_eq!(status.tooltip, "paused for a full-screen program");
    assert!(!status.paused_by_hand);
    let refused = app.h.req(&Request::Open { menu: "main".into() });
    assert!(!refused.ok, "{refused:?}");
    assert!(format!("{refused:?}").contains("full-screen program"), "{refused:?}");
    app.late_hotkey(HotkeyEdge::Pressed);
    assert!(app.h.state()["open_menu"].is_null());

    app.show(Some(desk()));
    app.paused_for(&[]);
    assert_eq!(app.held(), all);
    assert_eq!(app.tray_status().unwrap().tooltip, "");
    app.open_wheel();
    app.h.quit();
}

#[test]
fn an_exclusive_program_pauses_too() {
    let app = App::start(&plain(ON), desk());
    app.show(Some(window("game.exe", 2, FullscreenKind::Exclusive)));
    app.paused_for(&["full_screen"]);
    app.h.quit();
}

#[test]
fn without_the_keys_full_screen_changes_nothing() {
    let app = App::start(&plain(OFF), game());
    let all = app.held();
    assert!(all > 0);
    app.show(Some(game()));
    app.paused_for(&[]);
    assert_eq!(app.held(), all);
    app.open_wheel();
    app.h.quit();
}

#[test]
fn a_program_of_its_own_goes_first() {
    let rules = "[apps.\"editor.exe\"]\nfullscreen = \"work\"\n";
    let app = App::start(&config(ON, "Ctrl+Alt+Space", &run_slot("up.exe"), rules), desk());
    let all = app.held();
    app.show(Some(game()));
    assert_eq!(app.held(), 0);
    // from the paused game straight to a full-screen program set to work
    app.show(Some(window("Editor.exe", 3, FullscreenKind::Borderless)));
    app.paused_for(&[]);
    assert_eq!(app.held(), all);

    // and the other way round: only this program pauses
    let rules = "[apps.\"game.exe\"]\nfullscreen = \"pause\"\n";
    app.reload(&config(OFF, "Ctrl+Alt+Space", &run_slot("up.exe"), rules));
    app.show(Some(window("film.exe", 4, FullscreenKind::Borderless)));
    app.paused_for(&[]);
    app.show(Some(game()));
    app.paused_for(&["full_screen"]);
    app.h.quit();
}

#[test]
fn a_full_screen_program_in_front_at_start_is_seen() {
    let app = App::start(&plain(ON), game());
    app.paused_for(&["full_screen"]);
    assert_eq!(app.held(), 0);
    assert_eq!(
        app.h.fake.count(|c| matches!(c, Call::HotkeysSet(set) if !set.is_empty())),
        0,
        "no hotkey is registered even for a moment"
    );
    app.show(Some(desk()));
    assert!(app.held() > 0);
    app.h.quit();
}

#[test]
fn no_window_in_front_ends_the_pause_only_after_a_while() {
    let app = App::start(&plain(ON), game());

    // An answer that comes later than the pause lasts says nothing: then once more.
    let in_time = (0..30).any(|_| {
        let gone = Instant::now();
        app.show(None);
        let state = app.h.state();
        if gone.elapsed() < Duration::from_millis(300) {
            assert_eq!(state["pause_reasons"], json!(["full_screen"]), "{state}");
            return true;
        }
        app.show(Some(game()));
        false
    });
    assert!(in_time, "no answer within 300 ms in 30 tries");
    thread::sleep(Duration::from_millis(100));
    app.show(Some(game()));
    thread::sleep(SETTLE);
    app.paused_for(&["full_screen"]);

    let gone = Instant::now();
    app.show(None);
    app.h.until("the pause to end", || app.held() > 0);
    assert!(gone.elapsed() >= Duration::from_millis(300), "{:?}", gone.elapsed());
    app.paused_for(&[]);
    app.h.quit();
}

#[test]
fn a_file_read_during_a_pause_registers_nothing_and_is_kept() {
    let app = App::start(&config(ON, "Ctrl+Space", &run_slot("up.exe"), ""), game());
    let new = config(ON, "Alt+Space", &run_slot("up.exe"), "");
    app.reload(&new);
    assert_eq!(app.held(), 0);
    app.paused_for(&["full_screen"]);
    app.show(Some(desk()));
    let back = app.h.fake.registered();
    let main = back.iter().find(|b| b.menu.as_str() == "main").unwrap();
    assert!(main.hotkey.to_string().contains("Alt"), "{back:?}");

    // taking the setting out ends the pause, putting it back begins one
    app.show(Some(game()));
    app.reload(&config(OFF, "Alt+Space", &run_slot("up.exe"), ""));
    app.paused_for(&[]);
    assert!(app.held() > 0);
    app.reload(&new);
    app.paused_for(&["full_screen"]);
    assert_eq!(app.held(), 0);
    app.h.quit();
}

#[test]
fn the_recorder_and_a_pause_wait_for_each_other() {
    let app = App::start(&plain(ON), game());
    assert!(app.h.req(&Request::PauseHotkeys { seconds: 30 }).ok);
    app.paused_for(&["full_screen", "hotkey_recorder"]);
    assert!(app.h.req(&Request::PauseHotkeys { seconds: 0 }).ok);
    app.paused_for(&["full_screen"]);
    assert_eq!(app.held(), 0);

    assert!(app.h.req(&Request::PauseHotkeys { seconds: 30 }).ok);
    app.show(Some(desk()));
    app.paused_for(&["hotkey_recorder"]);
    assert_eq!(app.held(), 0);
    // recording a hotkey does not stop a menu from being opened by name
    assert!(app.h.req(&Request::Open { menu: "main".into() }).ok);
    app.show(Some(game()));
    assert!(app.h.state()["open_menu"].is_null(), "the pause closes it");
    app.show(Some(desk()));
    assert!(app.h.req(&Request::PauseHotkeys { seconds: 0 }).ok);
    app.paused_for(&[]);
    assert!(app.held() > 0);
    app.h.quit();
}

#[test]
fn a_pause_by_hand_lasts_until_resume() {
    let app = App::start(&plain(ON), desk());
    let all = app.held();
    app.tray(TrayCommand::Pause);
    app.paused_for(&["by_hand"]);
    assert_eq!(app.held(), 0);
    let status = app.tray_status().unwrap();
    assert_eq!(status.tooltip, "paused by hand");
    assert!(status.paused_by_hand);
    let refused = app.h.req(&Request::Open { menu: "main".into() });
    assert!(format!("{refused:?}").contains("by hand"), "{refused:?}");

    app.show(Some(game()));
    app.paused_for(&["full_screen", "by_hand"]);
    app.tray(TrayCommand::Resume);
    app.paused_for(&["full_screen"]);
    assert_eq!(app.held(), 0);
    assert!(!app.tray_status().unwrap().paused_by_hand);
    app.show(Some(desk()));
    assert_eq!(app.held(), all);

    app.tray(TrayCommand::Pause);
    app.show(Some(game()));
    app.show(Some(desk()));
    app.paused_for(&["by_hand"]);
    app.tray(TrayCommand::Resume);
    app.paused_for(&[]);
    assert_eq!(app.held(), all);
    app.h.quit();
}

#[test]
fn a_pause_closes_an_open_menu_without_launching() {
    let app = App::start(&plain(ON), desk());
    // a tap leaves the wheel open
    app.open_wheel();
    app.h.fake.release("main");
    app.tray(TrayCommand::Pause);
    assert!(app.h.state()["open_menu"].is_null());
    app.tray(TrayCommand::Resume);

    // held over an item
    app.open_wheel();
    for _ in 0..3 {
        app.h.fake.pointer(0.0, -40.0);
    }
    app.show(Some(game()));
    assert!(app.h.state()["open_menu"].is_null());
    app.late_hotkey(HotkeyEdge::Released);
    thread::sleep(SETTLE);
    assert_eq!(app.launched(), 0);
    app.h.quit();
}

/// Holds the worker where it waits for the chord, so that a pause can come between the choice
/// and the sending.
#[derive(Clone, Default)]
struct Gate {
    shut: Arc<AtomicBool>,
    waiting: Arc<AtomicBool>,
    reads: Arc<AtomicU32>,
    fake: Arc<Mutex<Option<FakePlatform>>>,
}

impl Injector for Gate {
    fn chord_released(&self) -> bool {
        while self.shut.load(Ordering::SeqCst) {
            self.waiting.store(true, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(5));
        }
        true
    }

    fn inject(&self, what: &Inject) -> PlatformResult<()> {
        let fake = self.fake.lock().unwrap_or_else(PoisonError::into_inner);
        Injector::inject(fake.as_ref().unwrap(), what)
    }
}

impl SelectionReader for Gate {
    fn read(&self) -> PlatformResult<String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok("picked".to_owned())
    }
}

/// A pause that begins while `first` is on its way to the worker; returns how much was sent
/// or launched then, and after a second try without the pause.
fn pause_on_the_way(first: &str) -> (usize, usize, u32) {
    let gate = Gate::default();
    let (injector, selection, fake) = (gate.clone(), gate.clone(), gate.clone());
    let h = Harness::start_with_backend(&config(OFF, "Ctrl+Alt+Space", first, ""), |f, b| {
        *fake.fake.lock().unwrap_or_else(PoisonError::into_inner) = Some(f.clone());
        b.injector = Arc::new(injector);
        b.selection = Arc::new(selection);
    });
    let app = App {
        h,
        front: Front(Arc::new(Mutex::new(None))),
    };
    gate.shut.store(true, Ordering::SeqCst);
    app.launch_first();
    app.h.until("the worker to wait", || gate.waiting.load(Ordering::SeqCst));
    app.tray(TrayCommand::Pause);
    app.paused_for(&["by_hand"]);
    gate.shut.store(false, Ordering::SeqCst);
    thread::sleep(SETTLE);
    let during = app.launched();

    app.tray(TrayCommand::Resume);
    app.paused_for(&[]);
    app.launch_first();
    app.h.until("the action after the pause", || app.launched() > during);
    let reads = gate.reads.load(Ordering::SeqCst);
    let after = app.launched();
    app.h.quit();
    (during, after, reads)
}

#[test]
fn text_already_on_its_way_is_not_sent() {
    let (during, after, _) = pause_on_the_way("{ type = \"text\", text = \"hello\" }");
    assert_eq!((during, after), (0, 1));
}

#[test]
fn a_chain_already_on_its_way_sends_nothing() {
    let step = "{ type = \"text\", text = \"hello\" }";
    let chain = format!("{{ type = \"chain\", steps = [{step}, {step}] }}");
    let (during, after, _) = pause_on_the_way(&chain);
    assert_eq!((during, after), (0, 2));
}

#[test]
fn the_selection_is_not_read_during_a_pause() {
    let slot = "{ type = \"run\", exe = \"find.exe\", args = [\"{selection}\"] }";
    let (during, after, reads) = pause_on_the_way(slot);
    assert_eq!((during, after, reads), (0, 1, 1));
}

/// Notes whether the app asks to watch the front window.
#[derive(Clone, Default)]
struct Watch(Arc<AtomicBool>);

impl EnvWatch for Watch {
    fn attach(&self, _sink: Arc<dyn Sink>) {}
    fn start(&self) -> PlatformResult<()> {
        Ok(())
    }
    fn stop(&self) {}
    fn watch_front_fullscreen(&self, on: bool) {
        self.0.store(on, Ordering::SeqCst);
    }
}

#[test]
fn the_front_window_is_watched_only_while_a_setting_asks() {
    let watch = Watch::default();
    let env = watch.clone();
    let h = Harness::start_with_backend(&plain(OFF), |_, b| b.env = Arc::new(env));
    assert!(!watch.0.load(Ordering::SeqCst));
    h.write_config(&plain(ON));
    assert!(h.req(&Request::Reload).ok);
    assert!(watch.0.load(Ordering::SeqCst));
    h.write_config(&plain(OFF));
    assert!(h.req(&Request::Reload).ok);
    assert!(!watch.0.load(Ordering::SeqCst));
    assert!(h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::HotkeysSet(_)))));
    h.quit();
}

/// A Windows game as Linux shows it: every Proton game has the same file name.
fn proton(number: u32, id: u64) -> ForegroundInfo {
    ForegroundInfo {
        app_id: Some(format!("steam_app_{number}")),
        ..window("wine64-preloader", id, FullscreenKind::Borderless)
    }
}

#[test]
fn games_that_share_a_file_name_are_told_apart_by_app_id() {
    let rules = "[apps.\"steam_app_111111\"]\nfullscreen = \"work\"\n\
                 [apps.\"STEAM_APP_222222\"]\nfullscreen = \"pause\"\n";
    let app = App::start(&config(OFF, "Ctrl+Alt+Space", &run_slot("up.exe"), rules), desk());
    app.show(Some(proton(222_222, 3)));
    app.paused_for(&["full_screen"]);
    let front = app.h.state()["front_window"].clone();
    assert_eq!(front, json!({ "app_id": "steam_app_222222", "exe": "wine64-preloader", "game": false }));
    app.show(Some(proton(111_111, 4)));
    app.paused_for(&[]);
    // no app id: only the file name is left, and no entry names it
    app.show(Some(window("wine64-preloader", 5, FullscreenKind::Borderless)));
    app.paused_for(&[]);
    assert_eq!(app.h.state()["front_window"]["app_id"], json!(null));
    app.h.quit();
}

#[test]
fn a_refused_hotkey_is_not_reported_again_after_a_pause() {
    let config = plain(OFF);
    let front = Front(Arc::new(Mutex::new(None)));
    let h = Harness::start_with(&config, |fake| fake.conflict("Ctrl+Alt+Space"));
    let app = App { h, front };
    let drawn = || {
        app.h
            .fake
            .count(|c| matches!(c, Call::ShowPanel(..) | Call::Commit(Surface::Panel, ..)))
    };
    app.h.until("the failure to be shown", || drawn() > 0);
    // longer than a note stays
    thread::sleep(Duration::from_secs(2));
    let before = drawn();
    app.tray(TrayCommand::Pause);
    app.tray(TrayCommand::Resume);
    thread::sleep(SETTLE);
    assert_eq!(drawn(), before);
    // reading the file anew says it again
    app.reload(&plain("[tuning]\nflash_ms = 1\n"));
    app.h.until("the failure to be shown again", || drawn() > before);
    app.h.quit();
}

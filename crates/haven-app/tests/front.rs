//! The window in front: asked for on the owner thread, and checked again before typing.

#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::{Harness, menu_toml, run_slot};
use haven_api::{EnvEvent, Foreground, ForegroundInfo, PlatformEvent, Surface};
use haven_app::ipc::Request;
use haven_testkit::Call;

/// A foreground query that hangs for a while, like one into a busy process.
struct SlowForeground;

impl Foreground for SlowForeground {
    fn current(&self) -> Option<ForegroundInfo> {
        thread::sleep(Duration::from_millis(400));
        Some(ForegroundInfo {
            exe: "slow.exe".to_owned(),
            window: 1,
            ..ForegroundInfo::default()
        })
    }
}

fn config(first: &str) -> String {
    let other = run_slot("other.exe");
    format!(
        "[tuning]\nflash_ms = 0\n{}",
        menu_toml("main", "Ctrl+Alt+Space", &[first, &other, &other, &other])
    )
}

#[test]
fn a_slow_foreground_query_does_not_turn_a_tap_into_a_hold() {
    let h = Harness::start_with_backend(&config(&run_slot("up.exe")), |_, b| {
        b.foreground = Arc::new(SlowForeground);
    });
    let start = Instant::now();
    h.fake.press("main");
    let posted = start.elapsed();
    assert!(
        posted < Duration::from_millis(200),
        "the press held the hotkey thread for {posted:?}"
    );
    thread::sleep(Duration::from_millis(40));
    h.fake.release("main");
    thread::sleep(Duration::from_millis(600));
    assert_eq!(h.state()["open_menu"], "main", "a tap leaves the menu open");
    h.quit();
}

/// Opens a wheel whose upper slot types text, optionally lets window `front` come forward, and
/// launches that slot. Returns the app for the checks.
fn type_after(front: Option<u64>) -> Harness {
    let slot = "{ type = \"plugin\", plugin = \"typer\", action = \"say\" }";
    let h = Harness::start(&config(slot));
    let dir = h.dir.path().join("plugins").join("typer");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        concat!(
            "id = \"typer\"\nname = \"Typer\"\nversion = \"0.1.0\"\n",
            "protocol_version = 0\nkind = \"declarative\"\n",
            "[[actions]]\nid = \"say\"\nlabel = \"Say\"\nglyph = \"S\"\n",
            "action = { type = \"text\", text = \"hello\" }\n",
        ),
    )
    .unwrap();
    assert!(h.req(&Request::Reload).ok);

    h.fake.press("main");
    h.until("the wheel", || h.state()["open_menu"] == "main");
    if let Some(window) = front {
        // at once: the wheel takes an early notice for a late one and stays
        h.fake.post(PlatformEvent::Env {
            event: EnvEvent::ForegroundChanged(ForegroundInfo {
                exe: "other.exe".to_owned(),
                window,
                ..ForegroundInfo::default()
            }),
            at: h.fake.now(),
        });
    }
    for _ in 0..3 {
        h.fake.pointer(0.0, -40.0);
    }
    h.fake.release("main");
    h.until("the wheel to close", || h.state()["open_menu"].is_null());
    h
}

fn injected(calls: &[Call]) -> bool {
    calls.iter().any(|c| matches!(c, Call::Inject(..)))
}

fn note_drawn(calls: &[Call]) -> bool {
    calls
        .iter()
        .any(|c| matches!(c, Call::ShowPanel(..) | Call::Commit(Surface::Panel, ..)))
}

#[test]
fn plugin_text_is_typed_into_the_window_the_menu_was_opened_over() {
    let h = type_after(None);
    assert!(h.fake.wait(Duration::from_secs(10), injected));
    h.quit();
}

#[test]
fn plugin_text_is_not_typed_into_another_window() {
    let h = type_after(Some(99));
    assert!(
        h.fake.wait(Duration::from_secs(10), note_drawn),
        "the refusal is shown"
    );
    thread::sleep(Duration::from_millis(300));
    assert!(!h.fake.calls().iter().any(|c| matches!(c, Call::Inject(..))));
    h.quit();
}

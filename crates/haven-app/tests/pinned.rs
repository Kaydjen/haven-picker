//! Pinned fields on the fake platform: their windows are created, drawn, moved and destroyed as
//! the core asks, and survive a restart.

#![allow(clippy::unwrap_used, clippy::float_cmp)]

mod common;

use std::thread;
use std::time::Duration;

use common::{Harness, menu_toml, run_slot};
use haven_api::{
    EnvEvent, FieldId, ForegroundInfo, FullscreenKind, PinnedEvent, PlatformEvent, Point, UiEvent,
};
use haven_testkit::Call;

const WAIT: Duration = Duration::from_secs(15);

fn plain() -> String {
    let slots = [run_slot("a.exe"), run_slot("b.exe"), run_slot("c.exe"), run_slot("d.exe")];
    let refs: Vec<&str> = slots.iter().map(String::as_str).collect();
    format!("[tuning]\nflash_ms = 0\n{}", menu_toml("main", "Ctrl+Alt+Space", &refs))
}

/// Opens the menu, types `text` and clicks the pin button.
fn pin_text(h: &Harness, text: &str) {
    h.fake.press("main");
    thread::sleep(Duration::from_millis(40));
    h.fake.release("main");
    h.until("the menu is open", || h.state()["open_menu"] == "main");
    h.fake.text(text);
    thread::sleep(Duration::from_millis(100));
    h.fake.ui(UiEvent::PinButton);
}

fn created(calls: &[Call], n: usize) -> bool {
    calls.iter().filter(|c| matches!(c, Call::PinnedCreate(..))).count() >= n
}

#[test]
fn pinning_creates_a_window_and_unpinning_destroys_it() {
    let h = Harness::start(&plain());
    pin_text(&h, "abc");
    assert!(h.fake.wait(WAIT, |c| created(c, 1)), "the window is created");
    let (id, _) = h.fake.pinned_windows()[0];
    assert!(
        h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::PinnedCommit(i) if *i == id))),
        "the field is drawn into its window"
    );

    h.fake.pinned_event(id, PinnedEvent::Unpin);
    assert!(
        h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::PinnedDestroy(i) if *i == id))),
        "the window is destroyed"
    );
    assert_eq!(h.fake.pinned_windows().len(), 0);
    h.until("the menu field holds the text again", || {
        h.fields_file().is_some_and(|t| t.contains("menu_text = \"abc\""))
    });
    h.quit();
}

#[test]
fn dragging_a_window_updates_the_saved_position() {
    let h = Harness::start(&plain());
    pin_text(&h, "moved");
    assert!(h.fake.wait(WAIT, |c| created(c, 1)));
    let (id, _) = h.fake.pinned_windows()[0];
    h.fake.pinned_event(
        id,
        PinnedEvent::Moved {
            pos: Point::new(321.0, 123.0),
            monitor: String::new(),
        },
    );
    h.until("the new place is saved", || {
        h.fields_file().is_some_and(|t| t.contains("321") && t.contains("123"))
    });
    h.quit();
}

#[test]
fn saved_fields_come_back_as_windows_with_their_texts() {
    let saved = "menu_text = \"\"\nnext_id = 9\n\n\
        [[pinned]]\nid = 3\ntext = \"first\"\nmonitor = \"\"\n[pinned.pos]\nx = 100.0\ny = 200.0\n\n\
        [[pinned]]\nid = 4\ntext = \"second\"\nmonitor = \"\"\n[pinned.pos]\nx = 400.0\ny = 250.0\n";
    let h = Harness::start_saved(&plain(), Some(saved), |_| {});
    assert!(h.fake.wait(WAIT, |c| created(c, 2)), "two windows are created");
    let at: Vec<_> = h
        .fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::PinnedCreate(id, p, ..) => Some((id, p)),
            _ => None,
        })
        .collect();
    assert!(at.iter().any(|(id, p)| *id == FieldId(3) && (p.x, p.y) == (100.0, 200.0)), "{at:?}");
    assert!(at.iter().any(|(id, p)| *id == FieldId(4) && (p.x, p.y) == (400.0, 250.0)), "{at:?}");
    assert!(
        h.fake.wait(WAIT, |c| {
            c.iter().filter(|c| matches!(c, Call::PinnedCommit(_))).count() >= 2
        }),
        "both are drawn"
    );
    h.quit();
}

#[test]
fn exclusive_fullscreen_hides_the_windows_and_the_end_shows_them() {
    let h = Harness::start(&plain());
    pin_text(&h, "x");
    assert!(h.fake.wait(WAIT, |c| created(c, 1)));
    let fg = |fullscreen| {
        let at = h.fake.now();
        h.fake.post(PlatformEvent::Env {
            event: EnvEvent::ForegroundChanged(ForegroundInfo {
                exe: "game.exe".into(),
                fullscreen,
                ..ForegroundInfo::default()
            }),
            at,
        });
    };
    fg(FullscreenKind::Exclusive);
    assert!(h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::PinnedHideAll))));
    fg(FullscreenKind::None);
    assert!(h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::PinnedShowAll))));
    h.quit();
}

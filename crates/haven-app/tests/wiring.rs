//! The whole app on the fake platform: the owner loop with the real core, the real plugin host
//! with the real demo plugin, and the real renderers drawing into the fake overlay's buffers.

#![allow(clippy::unwrap_used)]

mod common;

use std::thread;
use std::time::Duration;

use common::{Harness, demo_slot, menu_toml, run_slot};
use haven_api::Surface;
use haven_app::ipc::Request;
use haven_testkit::Call;
use serde_json::Value;

const WAIT: Duration = Duration::from_secs(15);

/// A menu of four slots: up, right, down, left; and a quick flash so a launch ends at once.
fn config(slots: &[String]) -> String {
    let refs: Vec<&str> = slots.iter().map(String::as_str).collect();
    format!(
        "[tuning]\nflash_ms = 0\n{}",
        menu_toml("main", "Ctrl+Alt+Space", &refs)
    )
}

fn plain() -> String {
    config(&[
        run_slot("up.exe"),
        run_slot("right.exe"),
        run_slot("down.exe"),
        run_slot("left.exe"),
    ])
}

fn launched(calls: &[Call], exe: &str) -> bool {
    calls
        .iter()
        .any(|c| matches!(c, Call::Run(r) if r.exe == exe))
}

/// A toast was drawn in the panel window (alone when no menu is open, else with the wheel).
/// The panel's text is not visible to the fake platform, so the tests that care about the words
/// look at the log or the state instead.
fn toast_drawn(calls: &[Call]) -> bool {
    calls
        .iter()
        .any(|c| matches!(c, Call::ShowPanel(..) | Call::Commit(Surface::Panel, ..)))
}

#[test]
fn the_hotkey_opens_the_wheel_and_draws_it() {
    let h = Harness::start(&plain());
    assert_eq!(h.fake.registered().len(), 2, "the menu hotkey and the direct search");

    // A tap makes the menu sticky: the keyboard is captured from then on.
    h.fake.press("main");
    thread::sleep(Duration::from_millis(40));
    h.fake.release("main");
    assert!(
        h.fake.wait(WAIT, |c| c
            .iter()
            .any(|c| matches!(c, Call::Show(p) if p.level == 0))),
        "the wheel window is shown"
    );
    assert!(
        h.fake.wait(WAIT, |c| c
            .iter()
            .any(|c| matches!(c, Call::Commit(Surface::Wheel(0), _, _)))),
        "the first frame is handed to the OS"
    );
    assert!(h.fake.has_pixels(Surface::Wheel(0)), "the wheel was drawn");
    assert!(h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::PointerStart(_)))));
    assert!(h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::Arm(_)))));
    assert_eq!(h.state()["open_menu"], "main");
    h.quit();
}

#[test]
fn tap_then_move_launches_a_plugin_action() {
    let h = Harness::start(&config(&[
        demo_slot("toast", "hello from the wheel"),
        run_slot("right.exe"),
        run_slot("down.exe"),
        run_slot("left.exe"),
    ]));
    h.fake.press("main");
    thread::sleep(Duration::from_millis(40));
    h.fake.release("main");
    h.until("the menu stays open", || h.state()["open_menu"] == "main");
    // Up, past the launch distance.
    for _ in 0..4 {
        h.fake.pointer(0.0, -40.0);
        thread::sleep(Duration::from_millis(20));
    }
    // The demo plugin got the invoke: it asked the host for a toast with our text.
    assert!(
        h.fake.wait(WAIT, toast_drawn),
        "calls: {:?}",
        h.fake.calls()
    );
    let st = h.state();
    assert!(st["plugins"].as_array().unwrap().iter().any(|p| p["id"] == "demo"));
    h.quit();
}

#[test]
fn hold_then_release_launches_the_hot_slot() {
    let h = Harness::start(&plain());
    h.fake.press("main");
    h.until("the menu is open", || h.state()["open_menu"] == "main");
    // Right.
    for _ in 0..4 {
        h.fake.pointer(40.0, 0.0);
        thread::sleep(Duration::from_millis(20));
    }
    thread::sleep(Duration::from_millis(350));
    h.fake.release("main");
    assert!(
        h.fake.wait(WAIT, |c| launched(c, "right.exe")),
        "calls: {:?}",
        h.fake.calls()
    );
    h.until("the menu is closed", || h.state()["open_menu"] == Value::Null);
    assert!(h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::Hide))));
    h.quit();
}

#[test]
fn releasing_in_the_centre_cancels() {
    let h = Harness::start(&plain());
    h.fake.press("main");
    h.until("the menu is open", || h.state()["open_menu"] == "main");
    // Longer than a tap, no movement.
    thread::sleep(Duration::from_millis(450));
    h.fake.release("main");
    h.until("the menu is closed", || h.state()["open_menu"] == Value::Null);
    assert!(h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::Hide))));
    assert_eq!(h.fake.count(|c| matches!(c, Call::Run(_))), 0);
    h.quit();
}

#[test]
fn typing_searches_the_plugins() {
    let h = Harness::start(&plain());
    h.fake.press("main");
    thread::sleep(Duration::from_millis(40));
    h.fake.release("main");
    h.until("the menu stays open", || h.state()["open_menu"] == "main");
    // The first keystroke starts the plugin (nothing prestarted it); the next query finds it
    // ready.
    h.fake.text("a");
    h.until("the demo plugin is ready", || {
        h.state()["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "demo" && p["state"] == "Ready")
    });
    h.fake.text("b");
    // The search field alone makes the panel 68 px high; the 6 rows of the demo plugin (3
    // batches of 2) make it much taller. Frames of a slow start may be skipped (the newest wins),
    // so only the tall one is waited for.
    assert!(
        h.fake.wait(WAIT, |c| c
            .iter()
            .any(|c| matches!(c, Call::Resize(Surface::Panel, _, hgt) if *hgt > 150))),
        "the rows are drawn"
    );
    let st = h.state();
    let demo = st["plugins"].as_array().unwrap().iter().find(|p| p["id"] == "demo").unwrap().clone();
    assert_eq!(demo["state"], "Ready");
    h.quit();
}

#[test]
fn a_plugin_crash_is_reported_and_the_next_invoke_works() {
    let h = Harness::start(&config(&[
        demo_slot("crash", "x"),
        demo_slot("toast", "after the crash"),
        run_slot("down.exe"),
        run_slot("left.exe"),
    ]));
    // Slot 0 (up): crash.
    let open_and_go = |dx: f32, dy: f32| {
        h.fake.press("main");
        thread::sleep(Duration::from_millis(40));
        h.fake.release("main");
        h.until("open", || h.state()["open_menu"] == "main");
        for _ in 0..4 {
            h.fake.pointer(dx, dy);
            thread::sleep(Duration::from_millis(20));
        }
        h.until("closed", || h.state()["open_menu"] == Value::Null);
    };
    open_and_go(0.0, -40.0);
    assert!(
        h.fake.wait(WAIT, toast_drawn),
        "calls: {:?}",
        h.fake.calls()
    );
    // The core is alive and answers.
    assert!(h.req(&Request::State).ok);
    // Slot 1 (right): a working action; the plugin starts again for it.
    open_and_go(40.0, 0.0);
    assert!(
        h.fake.wait(WAIT, toast_drawn),
        "calls: {:?}",
        h.fake.calls()
    );
    h.quit();
}

#[test]
fn an_edited_config_is_applied_after_the_menu_closes() {
    let h = Harness::start(&plain());
    h.fake.press("main");
    h.until("open", || h.state()["open_menu"] == "main");
    h.write_config(&config_with_second());
    let r = h.req(&Request::Reload);
    assert_eq!(r.data.unwrap()["deferred"], true);
    assert_eq!(h.state()["reload_pending"], true);
    assert!(h.state()["menus"].as_array().unwrap().iter().all(|m| m["id"] != "second"));

    let r = h.req(&Request::Close);
    assert!(r.ok);
    h.until("the new config", || {
        h.state()["menus"].as_array().unwrap().iter().any(|m| m["id"] == "second")
    });
    assert_eq!(h.state()["reload_pending"], false);
    assert!(
        h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c,
            Call::HotkeysSet(set) if set.iter().any(|b| b.menu.as_str() == "second")))),
        "the new hotkey is registered"
    );
    h.quit();
}

fn config_with_second() -> String {
    format!(
        "[tuning]\nflash_ms = 0\n{}{}",
        menu_toml(
            "main",
            "Ctrl+Alt+Space",
            &[&run_slot("a.exe"), &run_slot("b.exe"), &run_slot("c.exe"), &run_slot("d.exe")]
        ),
        menu_toml(
            "second",
            "Ctrl+Alt+F8",
            &[&run_slot("a.exe"), &run_slot("b.exe"), &run_slot("c.exe"), &run_slot("d.exe")]
        ),
    )
}

#[test]
fn a_broken_config_keeps_the_last_good_one_and_says_so() {
    let h = Harness::start(&plain());
    h.write_config("[menus.main\n");
    let r = h.req(&Request::Reload);
    assert!(r.ok);
    assert!(
        h.fake.wait(WAIT, toast_drawn),
        "calls: {:?}",
        h.fake.calls()
    );
    let st = h.state();
    assert_eq!(st["config_source"], "last_good");
    assert_eq!(st["menus"][0]["id"], "main");
    assert_eq!(h.fake.registered().len(), 2, "the hotkey stays");
    h.quit();
}

#[test]
fn a_hotkey_that_cannot_be_registered_keeps_the_old_one() {
    let h = Harness::start(&plain());
    h.fake.conflict("Ctrl+Alt+F9");
    h.write_config(&format!(
        "[tuning]\nflash_ms = 0\n{}",
        menu_toml(
            "main",
            "Ctrl+Alt+F9",
            &[&run_slot("a.exe"), &run_slot("b.exe"), &run_slot("c.exe"), &run_slot("d.exe")]
        )
    ));
    let r = h.req(&Request::Reload);
    assert_eq!(r.data.unwrap()["applied"], true);
    assert!(
        h.fake.wait(WAIT, toast_drawn),
        "calls: {:?}",
        h.fake.calls()
    );
    let reg = h.fake.registered();
    assert_eq!(reg.len(), 2, "the menu and the direct search");
    assert_eq!(reg[0].hotkey.to_string(), "Ctrl+Alt+Space");
    // The old combination still opens the menu.
    h.fake.press("main");
    h.until("open", || h.state()["open_menu"] == "main");
    h.quit();
}

fn cursor_calls(calls: &[Call]) -> Vec<&Call> {
    calls
        .iter()
        .filter(|c| matches!(c, Call::CursorHide | Call::CursorShow))
        .collect()
}

#[test]
fn a_hidden_cursor_is_refreshed_until_the_menu_closes() {
    let h = Harness::start(&plain());
    h.fake.press("main");
    h.until("the menu is open", || h.state()["open_menu"] == "main");
    assert!(
        h.fake.wait(WAIT, |c| c.iter().filter(|c| matches!(c, Call::CursorRefresh)).count() >= 3),
        "calls: {:?}",
        h.fake.calls()
    );
    h.fake.release("main");
    h.until("the menu is closed", || h.state()["open_menu"] == Value::Null);
    thread::sleep(Duration::from_millis(150));
    let after = h.fake.count(|c| matches!(c, Call::CursorRefresh));
    thread::sleep(Duration::from_millis(250));
    assert_eq!(h.fake.count(|c| matches!(c, Call::CursorRefresh)), after, "no refresh once shown");
    h.quit();
}

#[test]
fn the_cursor_hides_with_the_first_frame_and_returns_before_the_action_runs() {
    let h = Harness::start(&plain());
    h.fake.press("main");
    h.until("the menu is open", || h.state()["open_menu"] == "main");
    assert!(
        h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::CursorHide))),
        "calls: {:?}",
        h.fake.calls()
    );
    let calls = h.fake.calls();
    let frame = calls
        .iter()
        .position(|c| matches!(c, Call::Commit(Surface::Wheel(0), ..)))
        .unwrap();
    let hide = calls.iter().position(|c| matches!(c, Call::CursorHide)).unwrap();
    assert!(frame < hide, "hidden only after the first frame: {calls:?}");

    for _ in 0..4 {
        h.fake.pointer(40.0, 0.0);
        thread::sleep(Duration::from_millis(20));
    }
    thread::sleep(Duration::from_millis(350));
    h.fake.release("main");
    assert!(h.fake.wait(WAIT, |c| launched(c, "right.exe")));
    let calls = h.fake.calls();
    let show = calls.iter().rposition(|c| matches!(c, Call::CursorShow)).unwrap();
    let run = calls.iter().position(|c| matches!(c, Call::Run(_))).unwrap();
    assert!(show < run, "shown before the launch: {calls:?}");
    h.quit();
}

#[test]
fn the_cursor_returns_when_the_menu_is_cancelled_or_the_app_quits() {
    let h = Harness::start(&plain());
    h.fake.press("main");
    h.until("the menu is open", || h.state()["open_menu"] == "main");
    assert!(h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::CursorHide))));
    thread::sleep(Duration::from_millis(450));
    h.fake.release("main");
    h.until("closed", || h.state()["open_menu"] == Value::Null);
    assert!(h.fake.wait(WAIT, |c| matches!(cursor_calls(c).last(), Some(Call::CursorShow))));
    // Quit with a menu open: shown again on the way out.
    h.fake.press("main");
    h.until("open again", || h.state()["open_menu"] == "main");
    assert!(h.fake.wait(WAIT, |c| cursor_calls(c).len() >= 4 && matches!(cursor_calls(c).last(), Some(Call::CursorHide))));
    let fake = h.fake.clone();
    h.quit();
    let calls = fake.calls();
    assert!(
        matches!(cursor_calls(&calls).last(), Some(Call::CursorShow)),
        "calls: {calls:?}"
    );
}

#[test]
fn the_cursor_stays_only_when_the_option_is_off() {
    // (setting, cursor hidden): a raw pointer (a fullscreen app) still hides it.
    for (tuning, hidden) in [("hide_cursor = false", false), ("pointer_source = \"raw\"", true)] {
        let cfg = format!("[tuning]
flash_ms = 0
{tuning}
{}", menu_toml(
            "main",
            "Ctrl+Alt+Space",
            &[&run_slot("up.exe"), &run_slot("right.exe"), &run_slot("down.exe"), &run_slot("left.exe")],
        ));
        let h = Harness::start(&cfg);
        h.fake.press("main");
        h.until("the menu is open", || h.state()["open_menu"] == "main");
        assert!(h.fake.wait(WAIT, |c| c
            .iter()
            .any(|c| matches!(c, Call::Commit(Surface::Wheel(0), ..)))));
        thread::sleep(Duration::from_millis(200));
        assert_eq!(
            h.fake.count(|c| matches!(c, Call::CursorHide)),
            usize::from(hidden),
            "{tuning}: {:?}",
            h.fake.calls()
        );
        h.quit();
    }
}

fn dim_reasons(state: &Value) -> Vec<(String, String)> {
    state["menus"][0]["disabled_slots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["id"].as_str().unwrap().to_owned(),
                s["reason"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn a_slot_whose_program_is_missing_is_dim_after_load_and_reload() {
    let h = Harness::start_with(&plain(), |f| f.set_missing_programs(&["left.exe"]));
    assert_eq!(
        dim_reasons(&h.state()),
        vec![("s3".to_owned(), "not found: left.exe".to_owned())]
    );
    assert!(
        h.state()["issues"].as_array().unwrap().iter().any(|i| i["kind"] == "missing_program"),
        "{}",
        h.state()["issues"]
    );
    // The program gets installed; the next reload undims the slot.
    h.fake.set_missing_programs(&[]);
    assert!(h.req(&Request::Reload).ok);
    h.until("the slot is usable again", || dim_reasons(&h.state()).is_empty());
    // And one that is removed dims it on reload.
    h.fake.set_missing_programs(&["up.exe"]);
    assert!(h.req(&Request::Reload).ok);
    h.until("the slot is dim", || dim_reasons(&h.state()).len() == 1);
    assert_eq!(dim_reasons(&h.state())[0].1, "not found: up.exe");
    h.quit();
}

// ---- error messages ----

/// Opens the menu by a tap and goes up into slot 0 (`up.exe`), whose launch fails.
fn fail_the_up_slot(h: &Harness) {
    h.fake.set_launch_fails(true);
    h.fake.press("main");
    thread::sleep(Duration::from_millis(40));
    h.fake.release("main");
    h.until("open", || h.state()["open_menu"] == "main");
    for _ in 0..4 {
        h.fake.pointer(0.0, -40.0);
        thread::sleep(Duration::from_millis(20));
    }
    h.until("closed", || h.state()["open_menu"] == Value::Null);
}

/// The ids of the clickable areas of the last `CardRegions` call, with the id of what shows them.
fn last_regions(calls: &[Call]) -> Option<(u64, Vec<String>)> {
    calls.iter().rev().find_map(|c| match c {
        Call::CardRegions(id, b) if !b.is_empty() => {
            Some((id.0, b.iter().map(|(n, _)| n.clone()).collect()))
        }
        _ => None,
    })
}

fn hides(calls: &[Call]) -> usize {
    calls.iter().filter(|c| matches!(c, Call::Hide)).count()
}

fn wait_regions(h: &Harness) -> (u64, Vec<String>) {
    assert!(
        h.fake.wait(WAIT, |c| last_regions(c).is_some()),
        "calls: {:?}",
        h.fake.calls()
    );
    last_regions(&h.fake.calls()).unwrap()
}

#[test]
fn a_failed_launch_shows_a_message_where_the_wheel_was_and_it_times_out() {
    let h = Harness::start(&plain());
    fail_the_up_slot(&h);
    let (_, ids) = wait_regions(&h);
    assert_eq!(ids, ["haven:open", "haven:close"], "the message takes the mouse");
    let calls = h.fake.calls();
    let anchor = calls
        .iter()
        .rev()
        .find_map(|c| match c {
            Call::ShowPanel(_, a) => Some(*a),
            _ => None,
        })
        .expect("the panel is shown alone");
    assert_eq!(anchor, haven_api::Point::new(960.0, 540.0), "at the wheel, not the lower middle");
    let before = hides(&calls);
    assert!(h.fake.wait(WAIT, |c| hides(c) > before), "the message goes away by itself");
    h.quit();
}

#[test]
fn hovering_the_message_keeps_it_and_leaving_restarts_the_time() {
    let h = Harness::start(&plain());
    fail_the_up_slot(&h);
    let _ = wait_regions(&h);
    h.fake.ui(haven_api::UiEvent::PanelHover { inside: true });
    let before = hides(&h.fake.calls());
    thread::sleep(Duration::from_millis(1800)); // longer than the time
    assert_eq!(hides(&h.fake.calls()), before, "still there while hovered");
    h.fake.ui(haven_api::UiEvent::PanelHover { inside: false });
    thread::sleep(Duration::from_millis(400));
    assert_eq!(hides(&h.fake.calls()), before, "the time starts again on leave");
    assert!(h.fake.wait(WAIT, |c| hides(c) > before));
    h.quit();
}

#[test]
fn the_tray_show_log_item_opens_the_log_or_its_folder() {
    let h = Harness::start(&plain());
    h.fake.post(haven_api::PlatformEvent::Tray {
        command: haven_api::TrayCommand::ShowLog,
        at: haven_api::Stamp::from_ms(1),
    });
    assert!(h.fake.wait(WAIT, |c| c
        .iter()
        .any(|c| matches!(c, Call::Open(t) if t.contains("state")))));
    h.quit();
}

#[test]
fn the_reference_is_written_at_start_and_the_config_is_left_alone() {
    let h = Harness::start(&plain());
    let reference = h.dir.path().join("config-reference.toml");
    assert_eq!(
        std::fs::read_to_string(&reference).unwrap(),
        haven_config::CONFIG_REFERENCE_TOML
    );
    assert_eq!(std::fs::read_to_string(h.dir.path().join("config.toml")).unwrap(), plain());
    h.quit();
}

#[test]
fn the_tray_config_items_open_the_files() {
    let h = Harness::start(&plain());
    for command in [
        haven_api::TrayCommand::OpenConfig,
        haven_api::TrayCommand::ConfigReference,
    ] {
        h.fake.post(haven_api::PlatformEvent::Tray {
            command,
            at: haven_api::Stamp::from_ms(1),
        });
    }
    for name in ["config.toml", "config-reference.toml"] {
        assert!(h.fake.wait(WAIT, |c| c
            .iter()
            .any(|c| matches!(c, Call::Open(t) if t.ends_with(name)))));
    }
    h.quit();
}

#[test]
fn a_config_file_nothing_opens_goes_to_an_editor() {
    // Notepad on Windows, which has it always; elsewhere the editor that is installed.
    let editor = if cfg!(windows) { "notepad.exe" } else { "kate" };
    let h = Harness::start_with(&plain(), |f| {
        if !cfg!(windows) {
            f.set_missing_programs(&["code"]);
        }
    });
    h.fake.set_launch_fails(true);
    h.fake.post(haven_api::PlatformEvent::Tray {
        command: haven_api::TrayCommand::ConfigReference,
        at: haven_api::Stamp::from_ms(1),
    });
    assert!(h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(
        c,
        Call::Run(r) if r.exe == editor
            && r.args.iter().any(|a| a.ends_with("config-reference.toml"))
    ))));
    h.quit();
}

#[test]
fn the_cross_closes_the_message_at_once() {
    let h = Harness::start(&plain());
    fail_the_up_slot(&h);
    let (id, _) = wait_regions(&h);
    let before = hides(&h.fake.calls());
    h.fake.ui(haven_api::UiEvent::CardButton {
        card: haven_api::RequestId(id),
        button: "haven:close".into(),
    });
    assert!(h.fake.wait(Duration::from_millis(400), |c| hides(c) > before));
    h.quit();
}

#[test]
fn clicking_the_message_opens_the_details_with_log_and_edit_buttons() {
    let h = Harness::start_with(&plain(), |f| f.set_missing_programs(&["code"]));
    fail_the_up_slot(&h);
    let (id, _) = wait_regions(&h);
    h.fake.ui(haven_api::UiEvent::CardButton {
        card: haven_api::RequestId(id),
        button: "haven:open".into(),
    });
    // the card: its two buttons and the cross
    assert!(
        h.fake.wait(WAIT, |c| last_regions(c)
            .is_some_and(|(_, ids)| ids == ["log", "slot", "haven:close"])),
        "calls: {:?}",
        h.fake.calls()
    );
    let (card, _) = last_regions(&h.fake.calls()).unwrap();
    // Open log: the log file (or the folder before it exists) goes to the default program.
    h.fake.ui(haven_api::UiEvent::CardButton {
        card: haven_api::RequestId(card),
        button: "log".into(),
    });
    assert!(h.fake.wait(WAIT, |c| c
        .iter()
        .any(|c| matches!(c, Call::Open(t) if t.contains("state")))));
    h.quit();
}

#[test]
fn a_pause_closes_an_unanswered_card_and_gives_its_keys_back() {
    let h = Harness::start(&plain());
    fail_the_up_slot(&h);
    let (id, _) = wait_regions(&h);
    h.fake.ui(haven_api::UiEvent::CardButton {
        card: haven_api::RequestId(id),
        button: "haven:open".into(),
    });
    let armed = |c: &[Call]| {
        c.iter().rev().find_map(|c| match c {
            Call::Arm(haven_api::FilterMode::Card) => Some(true),
            Call::Disarm => Some(false),
            _ => None,
        })
    };
    assert!(h.fake.wait(WAIT, |c| armed(c) == Some(true)));
    let before = hides(&h.fake.calls());
    h.fake.post(haven_api::PlatformEvent::Tray {
        command: haven_api::TrayCommand::Pause,
        at: haven_api::Stamp::from_ms(1),
    });
    assert!(h.fake.wait(WAIT, |c| armed(c) == Some(false) && hides(c) > before));
    h.quit();
}

#[test]
fn edit_slot_opens_the_config_at_the_line_in_code_or_in_another_editor() {
    let other = if cfg!(windows) { "notepad.exe" } else { "kate" };
    for (code, want_exe) in [(false, other), (true, "code")] {
        let h = Harness::start_with(&plain(), |f| {
            f.set_missing_programs(if code { &[] } else { &["code"] });
        });
        fail_the_up_slot(&h);
        let (id, _) = wait_regions(&h);
        h.fake.ui(haven_api::UiEvent::CardButton {
            card: haven_api::RequestId(id),
            button: "haven:open".into(),
        });
        assert!(h.fake.wait(WAIT, |c| last_regions(c).is_some_and(|(_, ids)| ids.len() == 3)));
        let (card, _) = last_regions(&h.fake.calls()).unwrap();
        h.fake.ui(haven_api::UiEvent::CardButton {
            card: haven_api::RequestId(card),
            button: "slot".into(),
        });
        assert!(h.fake.wait(WAIT, |c| c
            .iter()
            .any(|c| matches!(c, Call::Run(r) if r.exe == want_exe))));
        let calls = h.fake.calls();
        let run = calls
            .iter()
            .find_map(|c| match c {
                Call::Run(r) if r.exe == want_exe => Some(r.clone()),
                _ => None,
            })
            .unwrap();
        let path = h.config_path().display().to_string();
        if code {
            // slot `s0` is written at the 4th line or so of the generated file
            assert_eq!(run.args[0], "-g");
            let (file, line) = run.args[1].rsplit_once(':').unwrap();
            assert_eq!(file, path);
            assert!(line.parse::<u32>().unwrap() >= 3, "{line}");
        } else if cfg!(windows) {
            assert_eq!(run.args, [path]);
        } else {
            assert_eq!([&run.args[0], &run.args[2]], ["-l", path.as_str()]);
            assert!(run.args[1].parse::<u32>().unwrap() >= 3, "{}", run.args[1]);
        }
        h.quit();
    }
}

#[test]
fn a_menu_that_opens_drops_the_message() {
    let h = Harness::start(&plain());
    fail_the_up_slot(&h);
    let _ = wait_regions(&h);
    h.fake.set_launch_fails(false);
    h.fake.press("main");
    h.until("open", || h.state()["open_menu"] == "main");
    h.fake.release("main");
    thread::sleep(Duration::from_millis(1800));
    // nothing re-shows it later
    let n = h.fake.calls().len();
    thread::sleep(Duration::from_millis(900));
    assert_eq!(h.fake.calls().iter().skip(n).filter(|c| matches!(c, Call::ShowPanel(..))).count(), 0);
    h.quit();
}

#[test]
fn the_mouse_hook_follows_the_sticky_wheel() {
    let h = Harness::start(&plain());
    h.fake.press("main");
    thread::sleep(Duration::from_millis(40));
    h.fake.release("main");
    h.until("the menu stays open", || h.state()["open_menu"] == "main");
    assert!(
        h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::MouseHookArm { .. }))),
        "the hook was not armed"
    );
    // Closing the menu takes the hook away.
    h.fake.key(haven_api::KeyName::Esc);
    assert!(
        h.fake.wait(WAIT, |c| c.iter().any(|c| matches!(c, Call::MouseHookDisarm))),
        "the hook stayed armed"
    );
    h.quit();
}

#[test]
fn foreground_app_rule_suspends_and_resumes_fallback_hooks() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use haven_api::{EnvEvent, ForegroundInfo, PlatformEvent};

    let suspended_calls = Arc::new(Mutex::new(Vec::<bool>::new()));
    let refreshed = Arc::new(AtomicUsize::new(0));
    let sc = Arc::clone(&suspended_calls);
    let rf = Arc::clone(&refreshed);

    let cfg = format!(
        "{}\n[apps.\"game.exe\"]\nhook_hotkeys = \"off\"\n",
        plain()
    );
    let h = Harness::start_with_backend(&cfg, |_, b| {
        b.set_hook_suspended = Arc::new(move |v| sc.lock().unwrap().push(v));
        b.refresh_hotkey_hook = Arc::new(move || {
            rf.fetch_add(1, Ordering::SeqCst);
        });
    });

    let post_fg = |exe: &str| {
        let at = h.fake.now();
        h.fake.post(PlatformEvent::Env {
            event: EnvEvent::ForegroundChanged(ForegroundInfo {
                exe: exe.to_owned(),
                ..ForegroundInfo::default()
            }),
            at,
        });
    };

    post_fg("GAME.EXE");
    h.until("hook suspended", || *suspended_calls.lock().unwrap() == vec![true]);

    // Same app again does not re-trigger.
    post_fg("game.exe");
    post_fg("notepad.exe");
    h.until("hook resumed", || {
        *suspended_calls.lock().unwrap() == vec![true, false]
    });

    let at = h.fake.now();
    h.fake.post(PlatformEvent::Env {
        event: EnvEvent::DesktopSwitch,
        at,
    });
    h.until("hook refreshed on desktop switch", || {
        refreshed.load(Ordering::SeqCst) == 1
    });

    h.quit();
}

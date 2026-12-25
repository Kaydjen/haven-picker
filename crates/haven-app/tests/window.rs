//! What haven does for its settings window: the pipe requests and the way it is opened.

#![allow(clippy::unwrap_used)]

mod common;

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use common::{Harness, menu_toml, run_slot};
use haven_api::{PlatformEvent, Stamp, TrayCommand};
use haven_app::ipc::Request;
use haven_app::settings::WindowCommand;
use haven_testkit::Call;

const WAIT: Duration = Duration::from_secs(10);

fn config(hotkey: &str) -> String {
    let slot = run_slot("app");
    menu_toml("main", hotkey, &[&slot, &slot, &slot, &slot])
}

#[test]
fn a_pause_lets_the_hotkeys_go_until_it_is_ended() {
    let h = Harness::start(&config("Ctrl+Space"));
    let all = h.fake.registered().len();
    assert!(all > 0);
    assert!(h.req(&Request::PauseHotkeys { seconds: 30 }).ok);
    assert_eq!(h.fake.registered().len(), 0);

    // A file read during the pause registers nothing, and its keys come at the end.
    h.write_config(&config("Alt+Space"));
    assert!(h.req(&Request::Reload).ok);
    assert_eq!(h.fake.registered().len(), 0);

    assert!(h.req(&Request::PauseHotkeys { seconds: 0 }).ok);
    let back = h.fake.registered();
    assert_eq!(back.len(), all);
    let main = back.iter().find(|b| b.menu.as_str() == "main").unwrap();
    assert!(main.hotkey.to_string().contains("Alt"), "{back:?}");
    h.quit();
}

#[test]
fn a_pause_runs_out_by_itself_and_asking_again_renews_it() {
    let h = Harness::start(&config("Ctrl+Space"));
    let all = h.fake.registered().len();
    assert!(h.req(&Request::PauseHotkeys { seconds: 1 }).ok);
    thread::sleep(Duration::from_millis(600));
    assert!(h.req(&Request::PauseHotkeys { seconds: 1 }).ok);
    thread::sleep(Duration::from_millis(600));
    assert!(
        h.fake.registered().is_empty(),
        "the first pause must not end the second"
    );
    h.until("the hotkeys to come back", || {
        h.fake.registered().len() == all
    });
    h.quit();
}

#[test]
fn a_restart_is_refused_for_a_plugin_that_is_not_there() {
    let h = Harness::start(&config("Ctrl+Space"));
    let unknown = h.req(&Request::RestartPlugin {
        plugin: "nothing".into(),
    });
    assert!(!unknown.ok, "{unknown:?}");
    let known = h.req(&Request::RestartPlugin {
        plugin: "demo".into(),
    });
    assert!(known.ok, "{known:?}");
    h.quit();
}

#[test]
fn a_window_that_cannot_start_leaves_the_file_to_be_opened() {
    let window = WindowCommand {
        program: PathBuf::from("/no/such/program/haven"),
        args: vec!["settings".to_owned()],
    };
    let h = Harness::start_with_window(&config("Ctrl+Space"), window);
    h.fake.post(PlatformEvent::Tray {
        command: TrayCommand::OpenConfig,
        at: Stamp::from_ms(1),
    });
    assert!(
        h.fake.wait(WAIT, |c| c
            .iter()
            .any(|c| matches!(c, Call::Open(t) if t.ends_with("config.toml"))))
    );
    h.quit();
}

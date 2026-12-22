//! When an open menu closes by itself, what it may type into, and the log line of each close.

use haven_api::{
    Capabilities, CliCommand, DIRECT_SEARCH_MENU, EnvEvent, ForegroundInfo, FullscreenKind, Inject, KeyName,
    LogLevel, Mods, PinnedEvent, PlatformEvent, Stamp, UiEvent,
};
use haven_core::menu::FRONT_REFUSAL;
use haven_core::{Effect, MenuMode, Msg, PluginCall, PluginEffectPlaceholder as Fx, PluginFact};
use haven_testkit::fixtures::std_monitor;
use haven_testkit::{Sim, std_config};

const ALT: Mods = Mods {
    shift: false,
    ctrl: false,
    alt: true,
    win: false,
};
const WIN: Mods = Mods {
    shift: false,
    ctrl: false,
    alt: false,
    win: true,
};
const CTRL: Mods = Mods {
    shift: false,
    ctrl: true,
    alt: false,
    win: false,
};
const VK_SPACE: u32 = 0x20;
const SECRET: &str = "swordfish";

fn window(id: u64) -> ForegroundInfo {
    ForegroundInfo {
        exe: format!("app{id}.exe"),
        title: "private title".into(),
        window: id,
        ..ForegroundInfo::default()
    }
}

/// The window `Sim` starts with.
fn first() -> ForegroundInfo {
    ForegroundInfo {
        exe: "notepad.exe".into(),
        window: 1,
        ..ForegroundInfo::default()
    }
}

fn sim() -> Sim {
    Sim::with_config(Capabilities::default(), std_config(), 1.0)
}

fn direct() -> Sim {
    let mut s = sim();
    s.tap(DIRECT_SEARCH_MENU);
    assert_eq!(s.state.mode(), MenuMode::Search);
    s
}

fn wheel() -> Sim {
    let mut s = sim();
    s.tap("main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    s
}

fn front(s: &mut Sim, fg: ForegroundInfo) -> Vec<Effect> {
    s.env(EnvEvent::ForegroundChanged(fg))
}

fn closes(fx: &[Effect]) -> Vec<String> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Log(l) if l.level == LogLevel::Info && l.message.starts_with("closed: ") => {
                Some(l.message.clone())
            }
            _ => None,
        })
        .collect()
}

#[track_caller]
fn one_close(fx: &[Effect], reason: &str) {
    let lines = closes(fx);
    assert_eq!(lines.len(), 1, "{reason}: {lines:?}");
    let line = &lines[0];
    assert!(line.starts_with(&format!("closed: {reason}")), "{line}");
    assert!(line.contains("ms after opening; front "), "{line}");
    assert!(!line.contains(SECRET), "{line}");
    assert!(!line.contains("private title"), "{line}");
}

fn injects(fx: &[Effect]) -> Vec<Inject> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Inject(r) => Some(r.payload.clone()),
            _ => None,
        })
        .collect()
}

fn refused(fx: &[Effect]) -> bool {
    Sim::toasts(fx).iter().any(|t| t.text == FRONT_REFUSAL)
}

// ---- front window changes ----

#[test]
fn a_window_that_comes_forward_later_leaves_the_search_open() {
    let mut s = direct();
    s.advance(2000);
    let fx = front(&mut s, window(2));
    assert_eq!(s.state.mode(), MenuMode::Search);
    assert_eq!(closes(&fx), Vec::<String>::new());
    s.type_str("abc");
    assert_eq!(s.state.menu_text(), "abc");
}

#[test]
fn only_exclusive_or_elevated_windows_close_the_search() {
    let cases = [
        (FullscreenKind::Borderless, false, None),
        (
            FullscreenKind::Exclusive,
            false,
            Some("front window changed (exclusive fullscreen)"),
        ),
        (
            FullscreenKind::None,
            true,
            Some("front window changed (elevated)"),
        ),
    ];
    for (fullscreen, elevated, reason) in cases {
        let mut s = direct();
        let fx = front(
            &mut s,
            ForegroundInfo {
                fullscreen,
                elevated,
                ..window(2)
            },
        );
        match reason {
            Some(r) => one_close(&fx, r),
            None => assert_eq!(s.state.mode(), MenuMode::Search),
        }
    }
}

#[test]
fn the_same_window_turning_exclusive_closes() {
    let mut s = direct();
    let fx = front(
        &mut s,
        ForegroundInfo {
            fullscreen: FullscreenKind::Exclusive,
            ..first()
        },
    );
    one_close(&fx, "front window changed (exclusive fullscreen)");
}

#[test]
fn alt_tab_back_to_the_first_window_closes() {
    let mut s = direct();
    front(&mut s, window(2));
    s.key_with(KeyName::Tab, ALT);
    let fx = front(&mut s, first());
    one_close(&fx, "front window changed (switch keys)");
}

type Press = fn(&mut Sim);

#[test]
fn keys_that_switch_windows_make_the_next_change_close() {
    let switching: [(&str, Press); 4] = [
        ("Win tap", |s| {
            s.win_tap();
        }),
        ("Win+Tab", |s| {
            s.key_with(KeyName::Tab, WIN);
        }),
        ("Ctrl+Esc", |s| {
            s.key_with(KeyName::Esc, CTRL);
        }),
        ("Alt+Tab", |s| {
            s.key_with(KeyName::Tab, ALT);
        }),
    ];
    for (name, press) in switching {
        let mut s = direct();
        press(&mut s);
        front(&mut s, window(2));
        assert_eq!(s.state.mode(), MenuMode::Closed, "{name}");
    }
}

#[test]
fn win_space_and_typing_after_a_switch_key_do_not_count() {
    let mut s = direct();
    s.key_vk(KeyName::Printable, VK_SPACE, WIN);
    front(&mut s, window(2));
    assert_eq!(s.state.mode(), MenuMode::Search, "Win+Space");

    let mut s = direct();
    s.key_with(KeyName::Tab, ALT);
    s.type_str("a");
    front(&mut s, window(2));
    assert_eq!(s.state.mode(), MenuMode::Search, "text typed after Alt+Tab");
}

#[test]
fn a_wheel_takes_an_early_change_for_a_late_notice() {
    let mut s = sim();
    s.press("main");
    s.release("main");
    s.advance(300);
    front(&mut s, window(2));
    assert_eq!(s.state.mode(), MenuMode::Sticky, "300 ms");
    s.advance(300);
    let fx = front(&mut s, window(2));
    one_close(&fx, "front window changed (wheel)");

    let mut s = wheel();
    s.advance(800);
    front(&mut s, window(2));
    assert_eq!(s.state.mode(), MenuMode::Closed, "800 ms");
}

#[test]
fn a_display_message_with_the_same_monitors_changes_nothing() {
    let mut s = direct();
    let same = vec![std_monitor(1.0)];
    s.env(EnvEvent::DisplayChanged(same));
    assert_eq!(s.state.mode(), MenuMode::Search);
    let fx = s.env(EnvEvent::DisplayChanged(vec![std_monitor(1.5)]));
    one_close(&fx, "display changed");
}

// ---- hold release ----

#[test]
fn a_short_moved_press_is_a_tap_with_the_pointer_back_at_the_centre() {
    let mut s = sim();
    s.press("main");
    s.aim(0.0, 10.0);
    s.advance(50);
    s.release("main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    assert_eq!(s.state.pointer(), s.state.origin());
    // leftover motion past the launch point does nothing within settle_ms
    let fx = s.aim(0.0, 150.0);
    assert_eq!(Sim::runs(&fx).len(), 0);
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    s.advance(1000);
    let fx = s.aim(0.0, 150.0);
    assert_eq!(Sim::runs(&fx).len(), 1);
}

// ---- where keys and text may go ----

/// Aims at slot 5 (keys) or 6 (text) of a wheel while `now` is in front.
fn launch(slot: u8, now: ForegroundInfo) -> Vec<Effect> {
    let mut s = wheel();
    front(&mut s, now);
    s.advance(200);
    s.aim(45.0 * f32::from(slot), 150.0)
}

#[test]
fn a_slot_types_only_into_the_window_the_menu_was_opened_over() {
    for slot in [5, 6] {
        let fx = launch(slot, window(2));
        assert!(injects(&fx).is_empty(), "slot {slot}");
        assert!(refused(&fx), "slot {slot}");
        one_close(&fx, "action");

        let fx = launch(slot, first());
        assert_eq!(injects(&fx).len(), 1, "slot {slot}");
        assert!(!refused(&fx));
    }
}

#[test]
fn an_unknown_window_never_refuses() {
    let fx = launch(6, ForegroundInfo::default());
    assert_eq!(injects(&fx).len(), 1);
}

fn activation_targets(fx: &[Effect]) -> Vec<Option<u64>> {
    Sim::plugin_effects(fx)
        .into_iter()
        .filter_map(|e| match e {
            Fx::Call {
                call: PluginCall::Activate { .. },
                target,
                ..
            } => Some(target),
            _ => None,
        })
        .collect()
}

fn with_calc() -> Sim {
    let mut s = sim();
    s.discover_keep_open("calc", true, true, Some("="), true);
    s.plugin_fact("calc", PluginFact::Prestart);
    s.plugin_ready("calc");
    s
}

/// Types into the menu field and lets the calculator answer.
fn rows(s: &mut Sim) {
    s.type_str("2+2");
    let fx = s.advance(30);
    let search = Sim::plugin_effects(&fx)
        .into_iter()
        .find_map(|e| match e {
            Fx::Call {
                call: PluginCall::Search { search, .. },
                ..
            } => Some(search),
            _ => None,
        })
        .expect("a search");
    s.search_items("calc", search, &["4"]);
}

#[test]
fn a_row_carries_its_target_and_a_pinned_row_has_none() {
    let mut s = with_calc();
    s.tap("main");
    rows(&mut s);
    let fx = s.key(KeyName::Enter);
    assert_eq!(activation_targets(&fx), vec![Some(1)]);
    one_close(&fx, "action");

    let mut s = with_calc();
    s.tap("main");
    s.type_str("x");
    s.ui(UiEvent::PinButton);
    let id = s.view().dynamic.pinned[0].id;
    s.pinned(id, PinnedEvent::Focus(true));
    s.pinned(id, PinnedEvent::Key(haven_api::Key::Text("+1".into())));
    let fx = s.advance(30);
    let search = Sim::plugin_effects(&fx)
        .into_iter()
        .find_map(|e| match e {
            Fx::Call {
                call: PluginCall::Search { search, .. },
                ..
            } => Some(search),
            _ => None,
        })
        .expect("a search of the pinned field");
    s.search_items("calc", search, &["4"]);
    front(&mut s, window(2));
    let fx = s.pinned(
        id,
        PinnedEvent::Key(haven_api::Key::Code(haven_api::KeyCode {
            name: KeyName::Enter,
            vk: 0,
            scan: 0,
            mods: Mods::default(),
            repeat: false,
        })),
    );
    assert_eq!(activation_targets(&fx), vec![None]);
}

#[test]
fn a_popup_after_a_refocus_leaves_the_calculator_focused() {
    let mut s = with_calc();
    s.tap("main");
    rows(&mut s);
    s.outside_click();
    assert!(s.view().dynamic.field.expect("field").blurred);
    front(&mut s, window(2));
    s.ui(UiEvent::PanelFocus);
    front(&mut s, window(3));
    let f = s.view().dynamic.field.expect("field");
    assert!(!f.blurred);
    assert_eq!(s.state.mode(), MenuMode::Search);
    // the window in front at the refocus is the new target
    front(&mut s, window(2));
    let fx = s.key(KeyName::Enter);
    assert_eq!(activation_targets(&fx), vec![Some(2)]);
}

#[test]
fn alt_tab_leaves_the_calculator_open_without_focus() {
    let mut s = with_calc();
    s.tap("main");
    rows(&mut s);
    s.key_with(KeyName::Tab, ALT);
    let fx = front(&mut s, window(2));
    assert!(closes(&fx).is_empty(), "a blur is not a close");
    assert_eq!(s.state.mode(), MenuMode::Search);
    assert!(s.view().dynamic.field.expect("field").blurred);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Log(l) if l.level == LogLevel::Debug && l.message.contains("unfocused")
    )));
}

// ---- one log line for each close ----

#[test]
fn every_way_of_closing_logs_one_line_with_its_reason() {
    type Way = (&'static str, fn(&mut Sim) -> Vec<Effect>);
    let ways: [Way; 12] = [
        ("second press", |s| s.press(DIRECT_SEARCH_MENU)),
        ("another hotkey", |s| s.press("main")),
        ("outside click", |s| s.outside_click()),
        ("Esc", |s| s.key(KeyName::Esc)),
        ("panel close button", |s| s.ui(UiEvent::PanelClose)),
        ("session lock", |s| s.env(EnvEvent::SessionLock)),
        ("desktop switch", |s| s.env(EnvEvent::DesktopSwitch)),
        ("thread died", |s| {
            let at = Stamp(s.now);
            s.send(Msg::Platform(PlatformEvent::ThreadDied {
                name: "haven-keys".into(),
                at,
            }))
        }),
        ("thread died", |s| {
            let at = Stamp(s.now);
            s.send(Msg::InputLost { at })
        }),
        ("max_open", |s| s.advance(120_000)),
        ("CLI", |s| s.command(CliCommand::Close)),
        ("pinned", |s| s.ui(UiEvent::PinButton)),
    ];
    for (reason, way) in ways {
        let mut s = direct();
        s.type_str(SECRET);
        let fx = way(&mut s);
        one_close(&fx, reason);
    }
}

#[test]
fn a_long_release_in_the_centre_says_how_long_and_whether_it_moved() {
    let mut s = sim();
    s.press("main");
    s.advance(600);
    let fx = s.release("main");
    one_close(&fx, "wheel release in the centre (held 600 ms, not moved)");
}

#![allow(clippy::assert_is_empty, clippy::redundant_closure_for_method_calls)]

//! Going from one menu to the next inside the open wheel.

use haven_api::config::Menu;
use haven_api::{
    Capabilities, CliCommand, Config, HubMouse, Key, KeyEvent, MenuCentre, MenuId, PlatformEvent,
    MouseHookCmd, Point, SameHotkey, ViewMode,
};
use haven_core::{Effect, MenuMode, Msg, PluginCall, PluginFact};
use haven_protocol::UiContent;
use haven_testkit::fixtures::{run, slot};
use haven_testkit::sim::CURSOR;
use haven_testkit::{Sim, std_config};

fn small(hotkey: Option<&str>) -> Menu {
    Menu {
        hotkey: hotkey.map(str::to_owned),
        slots: (0..4)
            .map(|i| slot(&format!("s{i}"), run(&format!("z{i}.exe"))))
            .collect(),
        ..Menu::default()
    }
}

/// `main`, `other` and `zed` in this order, `next` as the second press.
fn config() -> Config {
    let mut c = std_config();
    c.tuning.same_hotkey = SameHotkey::Next;
    c.menus.insert("zed".to_owned(), small(None));
    c
}

fn open_with(cfg: Config) -> Sim {
    let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    s.tap("main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    s
}

fn open() -> Sim {
    open_with(config())
}

fn space_as(s: &mut Sim, repeat: bool, shift: bool) -> Vec<Effect> {
    let at = s.stamp();
    s.send(Msg::Platform(PlatformEvent::Key(KeyEvent {
        key: Key::Text(" ".to_owned()),
        at,
        repeat,
        shift,
    })))
}

fn space(s: &mut Sim) -> Vec<Effect> {
    space_as(s, false, false)
}

fn back(s: &mut Sim) -> Vec<Effect> {
    space_as(s, false, true)
}

fn shown(s: &Sim) -> String {
    s.view().menu.map(|m| m.id.to_string()).unwrap_or_default()
}

fn names(fx: &[Effect]) -> Vec<String> {
    Sim::toasts(fx).into_iter().map(|t| t.text).collect()
}

fn centre(s: &Sim) -> Point {
    s.view().dynamic.centre
}

#[test]
fn menus_follow_the_order_of_the_text_and_start_over_after_the_last() {
    let mut cfg = config();
    for (name, place) in [("zed", 0), ("main", 1), ("other", 2)] {
        cfg.menus.get_mut(name).expect(name).place = Some(place);
    }
    let mut s = open_with(cfg);
    let mut seen = Vec::new();
    for _ in 0..3 {
        space(&mut s);
        seen.push(shown(&s));
    }
    assert_eq!(seen, ["other", "zed", "main"]);
    back(&mut s);
    assert_eq!(shown(&s), "zed");
}

#[test]
fn menus_without_a_place_come_after_the_others_by_name() {
    let mut cfg = config();
    cfg.menus.get_mut("zed").expect("zed").place = Some(0);
    let mut s = open_with(cfg);
    space(&mut s);
    assert_eq!(shown(&s), "other");
    space(&mut s);
    assert_eq!(shown(&s), "zed");
}

#[test]
fn a_disabled_menu_is_skipped() {
    let mut cfg = config();
    cfg.menus.get_mut("other").expect("other").disabled = Some("broken".to_owned());
    let mut s = open_with(cfg);
    assert_eq!(names(&space(&mut s)), ["zed (2 of 2)"]);
    space(&mut s);
    assert_eq!(shown(&s), "main");
}

#[test]
fn with_one_usable_menu_space_types_and_the_hotkey_does_nothing() {
    let mut cfg = config();
    cfg.menus.retain(|name, _| name == "main");
    let mut s = open_with(cfg);
    s.press("main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    space(&mut s);
    assert_eq!(s.state.mode(), MenuMode::Search);
}

#[test]
fn without_next_space_types() {
    for choice in [SameHotkey::Close, SameHotkey::Ignore] {
        let mut cfg = config();
        cfg.tuning.same_hotkey = choice;
        let mut s = open_with(cfg);
        space(&mut s);
        assert_eq!(s.state.mode(), MenuMode::Search, "{choice:?}");
        assert_eq!(shown(&s), "main");
    }
}

#[test]
fn a_held_space_moves_one_wheel() {
    let mut s = open();
    space(&mut s);
    for _ in 0..5 {
        space_as(&mut s, true, false);
        space_as(&mut s, true, true);
    }
    assert_eq!(shown(&s), "other");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
}

#[test]
fn from_a_submenu_it_goes_to_the_next_menu() {
    let mut s = open();
    s.advance(500);
    s.aim(90.0, 110.0);
    assert_eq!(s.view().dynamic.trail.len(), 1);
    space(&mut s);
    assert_eq!(shown(&s), "other");
    assert!(s.view().dynamic.trail.is_empty());
    assert_eq!(s.state.pointer(), centre(&s));
}

#[test]
fn saved_text_under_the_wheel_does_not_stop_it() {
    let mut s = open();
    s.text("a");
    s.ctrl_tap();
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    assert!(s.view().dynamic.field.is_some());
    space(&mut s);
    assert_eq!(shown(&s), "other");
    assert_eq!(s.view().dynamic.field.expect("field").text.text, "a");
}

#[test]
fn the_hotkey_of_the_wheel_on_screen_counts_too() {
    let mut s = open();
    space(&mut s);
    s.press("other");
    assert_eq!(shown(&s), "zed");
}

#[test]
fn another_hotkey_opens_its_menu_and_becomes_the_opener() {
    let mut s = open();
    s.tap("other");
    assert_eq!(shown(&s), "other");
    s.press("other");
    assert_eq!(shown(&s), "zed");
    // The last wheel is not remembered.
    s.command(CliCommand::Close);
    s.tap("main");
    assert_eq!(shown(&s), "main");
}

#[test]
fn open_by_name_compares_the_wheel_on_screen() {
    let mut s = open();
    space(&mut s);
    s.command(CliCommand::Open { menu: MenuId::new("other") });
    assert_eq!(s.state.mode(), MenuMode::Closed);
    s.tap("main");
    space(&mut s);
    s.command(CliCommand::Open { menu: MenuId::new("main") });
    assert_eq!(shown(&s), "main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
}

#[test]
fn in_a_search_the_hotkey_closes_as_before() {
    let mut s = open();
    s.text("a");
    assert_eq!(s.state.mode(), MenuMode::Search);
    s.press("main");
    assert_eq!(s.state.mode(), MenuMode::Closed);

    let mut cfg = config();
    cfg.search.direct_hotkey = "Ctrl+Alt+S".to_owned();
    let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    s.press(haven_api::DIRECT_SEARCH_MENU);
    assert_eq!(s.state.mode(), MenuMode::Search);
    s.press(haven_api::DIRECT_SEARCH_MENU);
    assert_eq!(s.state.mode(), MenuMode::Closed);
}

#[test]
fn the_name_comes_at_every_switch() {
    let mut s = open();
    let mut seen = Vec::new();
    for _ in 0..6 {
        seen.extend(names(&space(&mut s)));
        s.advance(100);
    }
    let lap = ["other (2 of 3)", "zed (3 of 3)", "main (1 of 3)"];
    assert_eq!(seen, [lap, lap].concat());
}

#[test]
fn each_switch_starts_the_time_of_the_name_anew() {
    let mut s = open();
    space(&mut s);
    s.advance(1000);
    space(&mut s);
    s.advance(1000);
    let toast = s.view().dynamic.toast.expect("still shown");
    assert!(toast.text.contains("zed"), "{}", toast.text);
}

#[test]
fn nothing_starts_until_the_new_wheel_has_settled() {
    let mut s = open();
    s.advance(500);
    space(&mut s);
    let fx = s.aim(0.0, 80.0);
    assert!(Sim::runs(&fx).is_empty());
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    s.advance(500);
    s.aim(0.0, 90.0);
    let fx = s.advance(500);
    assert_eq!(s.state.mode(), MenuMode::Closed);
    assert_eq!(Sim::runs(&s.all).len(), 1, "{fx:?}");
}

#[test]
fn a_bigger_wheel_at_the_edge_does_not_move_the_next_one() {
    let mut cfg = config();
    cfg.menus.get_mut("other").expect("other").scale = 2.0;
    let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    s.cursor = Point::new(5.0, 5.0);
    s.tap("main");
    let first = centre(&s);
    let fx = space(&mut s);
    let big = centre(&s);
    assert!(big.x > first.x && big.y > first.y, "{first:?} {big:?}");
    assert!(Sim::has_show(&fx));
    assert_eq!(s.state.pointer(), big);
    space(&mut s);
    assert_eq!(centre(&s), first);
    assert_ne!(first, CURSOR);
}

// ---- the music player ----

fn music_open() -> Sim {
    let mut cfg = config();
    cfg.menus.get_mut("main").expect("main").centre = MenuCentre::Music;
    let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    s.discover("music", false, false, None);
    s.plugin_ready("music");
    s.tap("main");
    s.advance(60);
    s.plugin_fact(
        "music",
        PluginFact::HubUpdate(Box::new(UiContent {
            track: Some("a".to_owned()),
            state: Some("paused".to_owned()),
            position_ms: Some(10_000.0),
            length_ms: Some(180_000.0),
            can_seek: Some(true),
            ..UiContent::default()
        })),
    );
    assert!(s.view().dynamic.player.is_some());
    s
}

fn mouse(s: &mut Sim, input: HubMouse) -> Vec<Effect> {
    let at = s.stamp();
    s.send(Msg::Platform(PlatformEvent::HubMouse { input, at }))
}

fn told_visible(fx: &[Effect]) -> Vec<bool> {
    Sim::calls(fx, "music")
        .into_iter()
        .filter_map(|(_, c)| match c {
            PluginCall::HubShown(v) => Some(v),
            _ => None,
        })
        .collect()
}

#[test]
fn the_player_goes_and_comes_back_with_its_menu() {
    let mut s = music_open();
    assert_eq!(told_visible(&space(&mut s)), [false]);
    assert!(s.view().dynamic.player.is_none());
    assert_eq!(told_visible(&back(&mut s)), [true]);
    assert!(s.view().dynamic.player.is_some());
}

#[test]
fn with_the_hand_on_the_record_the_wheel_stays() {
    let mut s = music_open();
    s.aim(0.0, 30.0);
    mouse(&mut s, HubMouse::LeftDown);
    space(&mut s);
    s.press("main");
    assert_eq!(shown(&s), "main");
    assert_eq!(s.view().dynamic.mode, ViewMode::Sticky);
}

#[test]
fn a_late_close_from_the_player_leaves_the_next_wheel_open() {
    let mut s = music_open();
    s.aim(0.0, 30.0);
    mouse(&mut s, HubMouse::LeftDown);
    let fx = mouse(&mut s, HubMouse::LeftUp);
    let (req, _) = Sim::calls(&fx, "music")
        .into_iter()
        .find(|(_, c)| matches!(c, PluginCall::HubInput { .. }))
        .expect("a command");
    space(&mut s);
    s.plugin_fact("music", PluginFact::HubClose { req });
    assert_eq!(shown(&s), "other");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
}

fn side(s: &mut Sim, forward: bool) -> Vec<Effect> {
    let at = s.stamp();
    s.send(Msg::Platform(PlatformEvent::SideButton { forward, at }))
}

/// What the mouse hook was last told.
fn mouse_told(s: &Sim) -> Option<MouseHookCmd> {
    s.all.iter().rev().find_map(|e| match e {
        Effect::MouseHook(c) => Some(*c),
        _ => None,
    })
}

fn asks_for_sides(s: &Sim) -> bool {
    matches!(
        mouse_told(s),
        Some(MouseHookCmd::Arm { side: true } | MouseHookCmd::Hub { side: true, .. })
    )
}

#[test]
fn the_side_buttons_go_forward_and_back() {
    // Whatever the second press is.
    for choice in [SameHotkey::Close, SameHotkey::Ignore, SameHotkey::Next] {
        let mut cfg = config();
        cfg.tuning.same_hotkey = choice;
        let mut s = open_with(cfg);
        assert_eq!(mouse_told(&s), Some(MouseHookCmd::Arm { side: true }));
        assert_eq!(names(&side(&mut s, true)), ["other (2 of 3)"], "{choice:?}");
        side(&mut s, false);
        assert_eq!(shown(&s), "main");
        side(&mut s, false);
        assert_eq!(shown(&s), "zed");
        assert!(asks_for_sides(&s));
    }
}

#[test]
fn the_side_buttons_are_not_asked_for_when_off_or_with_one_menu() {
    let mut off = config();
    off.tuning.side_buttons = false;
    let mut one = config();
    one.menus.retain(|name, _| name == "main");
    for cfg in [off, one] {
        let mut s = open_with(cfg);
        assert_eq!(mouse_told(&s), Some(MouseHookCmd::Arm { side: false }));
        // One that was on its way changes nothing.
        side(&mut s, true);
        assert_eq!(shown(&s), "main");
    }
}

#[test]
fn a_search_does_not_take_the_side_buttons() {
    let mut s = open();
    s.text("a");
    assert_eq!(s.state.mode(), MenuMode::Search);
    assert!(!asks_for_sides(&s), "{:?}", mouse_told(&s));
    side(&mut s, true);
    assert_eq!(s.state.mode(), MenuMode::Search);
    assert_eq!(shown(&s), "main");
}

#[test]
fn a_held_hotkey_does_not_take_the_side_buttons() {
    let mut s = Sim::with_config(Capabilities::default(), config(), 1.0);
    s.press("main");
    assert_eq!(s.state.mode(), MenuMode::Hold);
    assert!(!asks_for_sides(&s), "{:?}", mouse_told(&s));
    side(&mut s, true);
    assert_eq!(shown(&s), "main");
}

#[test]
fn with_the_hand_on_the_record_the_side_buttons_do_nothing() {
    let mut s = music_open();
    s.aim(0.0, 30.0);
    mouse(&mut s, HubMouse::LeftDown);
    side(&mut s, true);
    assert_eq!(shown(&s), "main");
    // Still caught: a press must not reach the program underneath.
    assert!(asks_for_sides(&s), "{:?}", mouse_told(&s));
    mouse(&mut s, HubMouse::LeftUp);
    side(&mut s, true);
    assert_eq!(shown(&s), "other");
}

#![allow(clippy::assert_is_empty)]

//! Folders as semicircles: how the hand opens them, moves over them and closes them.

use haven_api::config::{Menu, Slot};
use haven_api::{
    ActionSpec, Builtin, Capabilities, Config, ForegroundInfo, FullscreenKind, HubMouse, KeyName,
    MouseHookCmd, OverlayCmd, Placement, PlatformEvent, Point, ViewMode,
};
use haven_core::{Effect, MenuMode, Msg};
use haven_testkit::Sim;
use haven_testkit::fixtures::{builtin, plugin_action, run, slot};

/// The root ring: 54 to 150, items start at 0.15 of its depth.
const LINE: f32 = 68.4;
/// The first semicircle: 156 to 232. Its item `b0` is at 18 degrees, `b2` at 90, the folder
/// `deeper` at 126.
const BAND_LINE: f32 = 167.4;

fn items(n: usize, prefix: &str) -> Vec<Slot> {
    (0..n)
        .map(|i| slot(&format!("{prefix}{i}"), run(&format!("{prefix}{i}.exe"))))
        .collect()
}

/// Eight cells: the third (90 degrees) is a folder of five, whose fourth is a folder of four.
fn config() -> Config {
    let mut sub = items(5, "b");
    sub[3] = slot("deeper", ActionSpec::Submenu { items: items(4, "c") });
    sub[4] = slot("back", builtin(Builtin::Back, None));
    let mut slots = items(8, "a");
    slots[2] = slot("folder", ActionSpec::Submenu { items: sub });
    let mut c = Config::default();
    c.tuning.semicircle_folders = true;
    c.menus.insert("main".to_owned(), Menu { slots, ..Menu::default() });
    c.menus.insert(
        "other".to_owned(),
        Menu {
            slots: items(8, "o"),
            ..Menu::default()
        },
    );
    c
}

fn sim(cfg: Config) -> Sim {
    Sim::with_config(Capabilities::default(), cfg, 1.0)
}

fn tapped(cfg: Config) -> Sim {
    let mut s = sim(cfg);
    s.tap("main");
    s
}

/// A tapped wheel with the folder open and the pause over.
fn one_deep(cfg: Config) -> Sim {
    let mut s = tapped(cfg);
    s.aim(90.0, 160.0);
    s.advance(100);
    s
}

fn two_deep() -> Sim {
    let mut s = one_deep(config());
    s.aim(126.0, 180.0);
    s.advance(100);
    s
}

fn hand(s: &Sim) -> f32 {
    (s.state.pointer() - s.state.origin()).len()
}

fn direction(s: &Sim) -> f32 {
    (s.state.pointer() - s.state.origin()).angle_deg()
}

fn near(a: f32, b: f32) {
    assert!((a - b).abs() < 0.05, "{a} != {b}");
}

fn placed(fx: &[Effect]) -> Vec<Placement> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Overlay(OverlayCmd::Show(p) | OverlayCmd::Place(p)) => Some(p.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_wheel_stays_and_the_hand_is_pulled_back_to_the_start_line() {
    let mut s = tapped(config());
    let centre = s.state.origin();
    let fx = s.aim(90.0, 80.0);
    assert_eq!(s.state.depth(), 1);
    assert_eq!(s.state.origin(), centre);
    near(hand(&s), LINE);
    near(direction(&s), 90.0);
    let shown = placed(&fx);
    assert_eq!(shown.len(), 1);
    assert_eq!((shown[0].level, shown[0].centre), (1, centre));
    assert!(s.view().menu.expect("menu").band);
    assert_eq!(s.view().dynamic.trail.len(), 1);
}

#[test]
fn the_rest_point_follows_launch_at_and_not_the_dead_zone() {
    for (launch_at, dead_zone, out, rest) in [
        (0.0, 25.0, 80.0, 54.0),
        (1.0, 25.0, 155.0, 150.0),
        (0.15, 200.0, 210.0, LINE),
    ] {
        for settle_ms in [80, 0] {
            let mut c = config();
            (c.tuning.launch_at, c.tuning.dead_zone) = (launch_at, dead_zone);
            c.tuning.settle_ms = settle_ms;
            let mut s = tapped(c);
            s.aim(90.0, out);
            assert_eq!(s.state.depth(), 1, "launch_at {launch_at}");
            near(hand(&s), rest);
        }
    }
}

#[test]
fn a_flick_starts_nothing() {
    for settle_ms in [80, 0] {
        let mut c = config();
        c.tuning.settle_ms = settle_ms;
        let mut s = tapped(c);
        let fx = s.aim(90.0, 300.0);
        assert!(Sim::runs(&fx).is_empty());
        assert_eq!(s.state.depth(), 1);
        near(hand(&s), LINE);
    }
    // the rest of the same movement, still inside the pause
    let mut s = tapped(config());
    s.aim(90.0, 80.0);
    let fx = s.aim(90.0, 300.0);
    assert!(Sim::runs(&fx).is_empty());
    near(hand(&s), LINE);
    // held, with the key let go right after it
    let mut s = sim(config());
    s.press("main");
    s.advance(400);
    s.aim(90.0, 300.0);
    let fx = s.release("main");
    assert!(Sim::runs(&fx).is_empty());
    assert_eq!((s.state.mode(), s.state.depth()), (MenuMode::Sticky, 1));
}

#[test]
fn in_the_pause_the_hand_turns_and_goes_back_but_not_further_out() {
    let mut s = tapped(config());
    s.aim(90.0, 80.0);
    s.aim(45.0, 300.0);
    near(hand(&s), LINE);
    near(direction(&s), 45.0);
    s.aim(45.0, 60.0);
    near(hand(&s), 60.0);
    s.aim(45.0, 300.0);
    near(hand(&s), LINE);
    s.advance(100);
    s.aim(45.0, 100.0);
    near(hand(&s), 100.0);
}

#[test]
fn an_item_starts_at_the_start_line_of_the_semicircle() {
    for (launch_at, line) in [(0.0, 156.0), (0.15, BAND_LINE), (1.0, 232.0)] {
        let mut c = config();
        c.tuning.launch_at = launch_at;
        let mut s = one_deep(c);
        assert!(Sim::runs(&s.aim(90.0, line - 1.0)).is_empty(), "{launch_at}");
        let fx = s.aim(90.0, line + 1.0);
        assert_eq!(Sim::runs(&fx), ["b2.exe"], "{launch_at}");
    }
}

#[test]
fn the_red_line_grows_from_the_rest_point() {
    let mut s = one_deep(config());
    assert!(s.view().dynamic.hot_progress.abs() < 1e-3);
    s.aim(90.0, f32::midpoint(LINE, BAND_LINE));
    near(s.view().dynamic.hot_progress, 0.5);
}

#[test]
fn going_back_over_the_inner_edge_closes_the_folder() {
    for (launch_at, edge) in [(0.15, 54.0), (0.0, 48.0)] {
        for dead_zone in [25.0, 200.0] {
            let mut c = config();
            (c.tuning.launch_at, c.tuning.dead_zone) = (launch_at, dead_zone);
            let mut s = tapped(c);
            s.aim(90.0, 210.0);
            s.advance(100);
            assert_eq!(s.state.depth(), 1);
            s.aim(90.0, edge + 1.0);
            assert_eq!(s.state.depth(), 1, "{launch_at} {dead_zone}");
            s.aim(90.0, edge - 1.0);
            assert_eq!(s.state.depth(), 0, "{launch_at} {dead_zone}");
            near(hand(&s), edge - 1.0);
        }
    }
}

#[test]
fn closing_by_hand_goes_one_folder_at_a_time_and_on_at_once() {
    let mut s = two_deep();
    assert_eq!(s.state.depth(), 2);
    s.aim(126.0, 157.0);
    assert_eq!(s.state.depth(), 2);
    s.aim(126.0, 155.0);
    assert_eq!(s.state.depth(), 1);
    near(hand(&s), 155.0);
    let mut s = two_deep();
    s.aim(126.0, 30.0);
    assert_eq!(s.state.depth(), 0);
    near(hand(&s), 30.0);
}

#[test]
fn a_folder_in_a_folder_rests_at_the_start_line_of_the_first_semicircle() {
    let s = two_deep();
    assert_eq!(s.state.depth(), 2);
    near(hand(&s), BAND_LINE);
    assert_eq!(s.view().dynamic.trail.len(), 2);
    assert_eq!(s.view().menu.expect("menu").inner, Some(238.0));
}

#[test]
fn a_key_back_returns_to_the_rest_point() {
    let mut s = two_deep();
    s.aim(100.0, 200.0);
    s.key(KeyName::Backspace);
    assert_eq!(s.state.depth(), 1);
    near(hand(&s), LINE);
    near(direction(&s), 90.0);
    s.key(KeyName::Backspace);
    assert_eq!(s.state.depth(), 0);
    assert_eq!(s.state.pointer(), s.state.origin());
    // the item "back" of a folder does the same
    let mut s = one_deep(config());
    s.aim(162.0, 180.0);
    assert_eq!(s.state.depth(), 0);
    assert_eq!(s.state.pointer(), s.state.origin());
}

#[test]
fn a_quick_tap_puts_the_hand_at_the_rest_point() {
    let mut s = sim(config());
    s.press("main");
    s.advance(20);
    s.aim(90.0, 80.0);
    s.advance(100);
    s.aim(60.0, 140.0);
    s.release("main");
    assert_eq!((s.state.mode(), s.state.depth()), (MenuMode::Sticky, 1));
    near(hand(&s), LINE);
    near(direction(&s), 90.0);
}

#[test]
fn a_held_key_let_go_short_of_the_semicircle_keeps_the_folder_open() {
    for dist in [20.0_f32, LINE, 155.0] {
        let mut s = sim(config());
        s.press("main");
        s.advance(400);
        s.aim(90.0, 80.0);
        s.advance(400);
        s.aim(90.0, dist.max(55.0));
        let fx = s.release("main");
        assert!(Sim::runs(&fx).is_empty(), "{dist}");
        assert_eq!((s.state.mode(), s.state.depth()), (MenuMode::Sticky, 1));
    }
}

#[test]
fn a_held_key_let_go_on_the_semicircle_starts_the_item() {
    for dist in [158.0, 200.0] {
        let mut s = sim(config());
        s.press("main");
        s.advance(400);
        s.aim(90.0, 80.0);
        s.advance(100);
        // short of the start line nothing has started yet
        s.aim(90.0, 158.0);
        let mut fx = if dist > BAND_LINE {
            s.aim(90.0, dist)
        } else {
            Vec::new()
        };
        fx.extend(s.release("main"));
        assert_eq!(Sim::runs(&fx), ["b2.exe"], "{dist}");
    }
    // a folder on the semicircle opens and the menu stays
    let mut s = sim(config());
    s.press("main");
    s.advance(400);
    s.aim(90.0, 80.0);
    s.advance(100);
    s.aim(126.0, 160.0);
    s.release("main");
    assert_eq!((s.state.mode(), s.state.depth()), (MenuMode::Sticky, 2));
}

#[test]
fn a_held_key_let_go_opposite_the_semicircle_keeps_the_menu_open() {
    let mut s = sim(config());
    s.press("main");
    s.advance(400);
    s.aim(90.0, 80.0);
    s.advance(100);
    s.aim(270.0, 200.0);
    let fx = s.release("main");
    assert!(Sim::runs(&fx).is_empty());
    assert_eq!((s.state.mode(), s.state.depth()), (MenuMode::Sticky, 1));
}

#[test]
fn after_a_search_the_folder_is_still_open() {
    let mut s = one_deep(config());
    s.aim(60.0, 120.0);
    s.text("x");
    assert_eq!(s.view_mode(), ViewMode::Search);
    s.ctrl_tap();
    assert_eq!((s.state.mode(), s.state.depth()), (MenuMode::Sticky, 1));
    near(hand(&s), LINE);
    near(direction(&s), 90.0);
}

#[test]
fn a_greyed_item_refuses_once() {
    let mut c = config();
    let ActionSpec::Submenu { items } = c.menus.get_mut("main").expect("main").slots[2]
        .action
        .as_mut()
        .expect("action")
    else {
        panic!("a folder");
    };
    items[0] = slot("grey", plugin_action("nobody", "nothing"));
    let mut s = one_deep(c);
    let fx = s.aim(18.0, 180.0);
    assert_eq!(Sim::toasts(&fx).len(), 1);
    // the other items wait until the hand has been back inside the inner edge
    assert!(Sim::runs(&s.aim(90.0, 180.0)).is_empty());
    assert!(Sim::runs(&s.aim(90.0, 157.0)).is_empty());
    assert!(Sim::runs(&s.aim(90.0, 180.0)).is_empty());
    s.aim(90.0, 150.0);
    assert_eq!(Sim::runs(&s.aim(90.0, 180.0)), ["b2.exe"]);
}

fn right(s: &mut Sim) -> Vec<Effect> {
    let at = s.stamp();
    s.send(Msg::Platform(PlatformEvent::HubMouse {
        input: HubMouse::RightDown,
        at,
    }))
}

fn mouse_hook(fx: &[Effect]) -> Vec<MouseHookCmd> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::MouseHook(c) => Some(*c),
            _ => None,
        })
        .collect()
}

#[test]
fn the_right_button_goes_one_folder_back_in_a_tapped_wheel() {
    let mut s = tapped(config());
    let fx = s.aim(90.0, 80.0);
    assert_eq!(mouse_hook(&fx), [MouseHookCmd::Hub { armed: true, side: true }]);
    // not before the pause is over
    right(&mut s);
    assert_eq!(s.state.depth(), 1);
    s.advance(100);
    s.aim(126.0, 180.0);
    s.advance(100);
    right(&mut s);
    assert_eq!(s.state.depth(), 1);
    near(hand(&s), LINE);
    s.advance(100);
    let fx = right(&mut s);
    assert_eq!(s.state.depth(), 0);
    assert_eq!(s.state.pointer(), s.state.origin());
    assert_eq!(mouse_hook(&fx), [MouseHookCmd::Arm { side: true }]);
    // the left click does what it did: with no saved text, nothing
    let mut s = one_deep(config());
    s.click();
    assert_eq!((s.state.mode(), s.state.depth()), (MenuMode::Sticky, 1));
}

#[test]
fn the_right_button_is_not_taken_while_held_or_with_the_switch_off() {
    let mut s = sim(config());
    s.press("main");
    s.advance(400);
    let fx = s.aim(90.0, 80.0);
    assert!(mouse_hook(&fx).is_empty());
    s.advance(100);
    right(&mut s);
    assert_eq!(s.state.depth(), 1);

    let mut c = config();
    c.tuning.semicircle_folders = false;
    let mut s = tapped(c);
    let fx = s.aim(90.0, 80.0);
    assert!(mouse_hook(&fx).is_empty());
    s.advance(100);
    right(&mut s);
    assert_eq!(s.state.depth(), 1);
}

#[test]
fn at_the_edge_of_the_screen_the_wheel_moves_in_and_stays() {
    let mut s = sim(config());
    s.cursor = Point::new(1900.0, 540.0);
    s.tap("main");
    // the wheel alone: its own radius of 170 from the edge
    assert_eq!(s.state.origin(), Point::new(1750.0, 540.0));
    let fx = s.aim(90.0, 80.0);
    // 232 of the semicircle and 14 of room
    let moved = Point::new(1674.0, 540.0);
    assert_eq!(s.state.origin(), moved);
    near(hand(&s), LINE);
    let shown = placed(&fx);
    assert_eq!(
        shown.iter().map(|p| (p.level, p.centre)).collect::<Vec<_>>(),
        [(0, moved), (1, moved)]
    );
    s.advance(100);
    let fx = s.aim(126.0, 180.0);
    let moved = Point::new(1592.0, 540.0);
    assert_eq!(s.state.origin(), moved);
    near(hand(&s), BAND_LINE);
    assert_eq!(placed(&fx).len(), 3);
    assert!(placed(&fx).iter().all(|p| p.centre == moved));
    s.advance(100);
    s.key(KeyName::Backspace);
    s.key(KeyName::Backspace);
    assert_eq!(s.state.origin(), moved);
    // the next menu opens at the first place
    let at = s.stamp();
    s.send(Msg::Platform(PlatformEvent::SideButton { forward: true, at }));
    assert_eq!(s.state.depth(), 0);
    assert_eq!(s.state.origin(), Point::new(1750.0, 540.0));
}

#[test]
fn with_too_little_room_the_wheel_is_centred_on_that_side() {
    let mut s = Sim::with_config(Capabilities::default(), config(), 3.0);
    s.cursor = Point::new(600.0, 900.0);
    s.tap("main");
    s.aim(90.0, 240.0);
    assert_eq!(s.state.depth(), 1);
    // up and down 696 each: more than the 1040 of the work area
    assert!((s.state.origin().y - 520.0).abs() < 0.5, "{:?}", s.state.origin());
    assert!((s.state.origin().x - 600.0).abs() < 0.5, "{:?}", s.state.origin());
}

#[test]
fn in_blind_mode_a_folder_is_a_new_wheel() {
    let mut s = sim(config());
    s.foreground = ForegroundInfo {
        fullscreen: FullscreenKind::Exclusive,
        ..s.foreground.clone()
    };
    s.press("main");
    assert!(s.state.is_blind());
    s.advance(400);
    let centre = s.state.origin();
    s.aim(90.0, 80.0);
    assert_eq!(s.state.depth(), 1);
    near((s.state.origin() - centre).len(), 80.0);
    assert_eq!(s.state.pointer(), s.state.origin());
}

// ---- the hand stays at the wheel ----

#[test]
fn a_hand_that_ran_far_past_the_wheel_is_back_at_once() {
    let mut s = one_deep(config());
    // Opposite the semicircle nothing starts, so the mouse can run on.
    s.aim(270.0, 200.0);
    s.pointer(-900.0, 0.0);
    assert!((hand(&s) - 242.0).abs() < 0.1, "{}", hand(&s));
    s.pointer(200.0, 0.0);
    assert_eq!(s.state.depth(), 0, "the folder closed: {}", hand(&s));
}

#[test]
fn a_held_wheel_keeps_the_hand_near_and_still_starts_the_item() {
    let mut s = sim(config());
    s.press("main");
    s.aim(0.0, 900.0);
    assert!((hand(&s) - 160.0).abs() < 0.1, "{}", hand(&s));
    assert_eq!(s.state.hot(), Some(0));
    let fx = s.release("main");
    assert_eq!(Sim::runs(&fx), vec!["a0.exe".to_owned()]);
}

#[test]
fn a_start_line_at_or_past_the_rim_can_be_reached() {
    for (launch_at, dead_zone) in [(1.0, 25.0), (0.15, 400.0)] {
        let mut c = config();
        c.tuning.launch_at = launch_at;
        c.tuning.dead_zone = dead_zone;
        let mut s = tapped(c);
        let fx = s.aim(0.0, 900.0);
        assert_eq!(Sim::runs(&fx), vec!["a0.exe".to_owned()], "{launch_at} {dead_zone}");
    }
}

#[test]
fn the_hand_is_free_with_the_switch_off_or_the_pointer_in_view() {
    for off in [true, false] {
        let mut c = config();
        if off {
            c.tuning.semicircle_folders = false;
        } else {
            c.tuning.hide_cursor = false;
        }
        let mut s = sim(c);
        s.press("main");
        s.aim(0.0, 900.0);
        assert!((hand(&s) - 900.0).abs() < 0.1);
    }
}

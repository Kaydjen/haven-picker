#![allow(clippy::assert_is_empty, clippy::redundant_closure_for_method_calls)]

//! The music player in the centre of the wheel: the core rules, with a fake hub plugin (its
//! facts are fed by hand, its calls are read from the effects).

use std::collections::BTreeMap;

use haven_api::{
    CliCommand, Capabilities, Config, DEFAULT_INNER_RADIUS, FullscreenKind, ForegroundInfo, HubMouse,
    KeyName, MenuCentre, MouseHookCmd, PlatformEvent, PlayerImage, PlayerView, PluginEntry,
    RecordLook, TurnAim, Value, ViewMode,
};
use haven_core::{
    Effect, HubCommand, MenuMode, Msg, PluginCall, PluginEffectPlaceholder as Fx, PluginFact,
};
use haven_protocol::{ImageRef, UiContent};
use haven_testkit::{Sim, std_config};

/// A point inside the hole of the standard wheel, away from the very centre.
const IN: f32 = 30.0;
const LENGTH: u64 = 180_000;

fn config() -> Config {
    let mut c = std_config();
    c.menus.get_mut("main").expect("main").centre = MenuCentre::Music;
    c
}

fn entry(settings: &[(&str, Value)]) -> PluginEntry {
    PluginEntry {
        enabled: true,
        keep_open_on_blur: None,
        settings: settings
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn with_settings(settings: &[(&str, Value)]) -> Config {
    let mut c = config();
    c.plugins.entries.insert("music".into(), entry(settings));
    c
}

/// The standard config with a player menu, and the fake plugin installed and ready.
fn sim_with(caps: Capabilities, cfg: Config, dpi: f32) -> Sim {
    let mut s = Sim::with_config(caps, cfg, dpi);
    s.discover("music", false, false, None);
    s.plugin_ready("music");
    s
}

fn content(track: &str) -> UiContent {
    UiContent {
        track: Some(track.to_owned()),
        title: Some("Title".to_owned()),
        subtitle: Some("Artist".to_owned()),
        state: Some("paused".to_owned()),
        position_ms: Some(10_000.0),
        length_ms: Some(LENGTH as f64),
        can_seek: Some(true),
        ..UiContent::default()
    }
}

fn update(s: &mut Sim, c: UiContent) -> Vec<Effect> {
    s.advance(60);
    s.plugin_fact("music", PluginFact::HubUpdate(Box::new(c)))
}

/// The wheel of `main` open with a track shown.
fn open_with(cfg: Config, c: UiContent) -> Sim {
    let mut s = sim_with(Capabilities::default(), cfg, 1.0);
    s.tap("main");
    update(&mut s, c);
    s
}

fn open() -> Sim {
    open_with(config(), content("a"))
}

fn player(s: &Sim) -> Option<PlayerView> {
    s.view().dynamic.player
}

fn mouse(s: &mut Sim, input: HubMouse) -> Vec<Effect> {
    let at = s.stamp();
    s.send(Msg::Platform(PlatformEvent::HubMouse { input, at }))
}

fn sent(fx: &[Effect]) -> Vec<HubCommand> {
    Sim::calls(fx, "music")
        .into_iter()
        .filter_map(|(_, c)| match c {
            PluginCall::HubInput { input } => Some(input),
            _ => None,
        })
        .collect()
}

fn shown(fx: &[Effect]) -> Vec<bool> {
    Sim::calls(fx, "music")
        .into_iter()
        .filter_map(|(_, c)| match c {
            PluginCall::HubShown(v) => Some(v),
            _ => None,
        })
        .collect()
}

fn mouse_hook(fx: &[Effect]) -> Vec<MouseHookCmd> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::MouseHook(c) => Some(*c),
            _ => None,
        })
        .collect()
}

fn spawns(fx: &[Effect]) -> usize {
    Sim::plugin_effects(fx)
        .iter()
        .filter(|p| matches!(p, Fx::Spawn { plugin, .. } if plugin.as_str() == "music"))
        .count()
}

fn kills(fx: &[Effect]) -> usize {
    Sim::plugin_effects(fx)
        .iter()
        .filter(|p| matches!(p, Fx::Kill { plugin } if plugin.as_str() == "music"))
        .count()
}

/// Takes the record at `from` degrees and moves it `by` degrees; the button stays down.
fn grab(s: &mut Sim, from: f32, by: f32) {
    s.aim(from, IN);
    mouse(s, HubMouse::LeftDown);
    drag(s, from, by, IN);
}

fn drag(s: &mut Sim, from: f32, by: f32, radius: f32) {
    let steps = (by.abs() / 15.0).ceil().max(1.0);
    for i in 1..=steps as u32 {
        s.aim(from + by * i as f32 / steps, radius);
    }
}

fn release(s: &mut Sim) -> Vec<HubCommand> {
    sent(&mouse(s, HubMouse::LeftUp))
}

fn turn(s: &mut Sim, by: f32) -> Vec<HubCommand> {
    grab(s, 0.0, by);
    release(s)
}

/// The position a seek asks for, in whole tenths of a second (the angles are sums of floats).
fn seek_tenths(commands: &[HubCommand]) -> u64 {
    match commands {
        [HubCommand::Seek { track, position_ms }] => {
            assert_eq!(track, "a");
            (position_ms + 50) / 100
        }
        other => panic!("not one seek: {other:?}"),
    }
}

fn mode(s: &Sim) -> ViewMode {
    s.view_mode()
}

// ---- rule 1: where the player shows ----

#[test]
fn player_shows_in_the_tapped_top_wheel_of_a_music_menu() {
    let s = open();
    let p = player(&s).expect("player");
    assert_eq!(p.track.id, "a");
    assert_eq!(p.track.title.as_deref(), Some("Title"));
    assert_eq!(p.track.artist.as_deref(), Some("Artist"));
    assert_eq!((p.position_ms, p.length_ms, p.playing), (10_000, Some(LENGTH), false));
    assert!(p.in_hole && p.turn.is_none());
}

#[test]
fn no_player_in_another_menu() {
    let mut s = sim_with(Capabilities::default(), config(), 1.0);
    s.tap("other");
    update(&mut s, content("a"));
    assert!(player(&s).is_none());
}

#[test]
fn while_the_hotkey_is_held_the_player_is_only_seen() {
    let caps = Capabilities { hotkey_release: true, ..Capabilities::default() };
    let mut s = sim_with(caps, config(), 1.0);
    let fx = s.press("main");
    assert_eq!(shown(&fx), [true], "the plugin hears it at once");
    update(&mut s, content("a"));
    assert_eq!(mode(&s), ViewMode::Hold);
    let p = player(&s).expect("player");
    // No words about mouse buttons that do nothing yet.
    assert!(!p.in_hole && !p.can_turn);
    assert!(!mouse_hook(&s.all).iter().any(|c| matches!(c, MouseHookCmd::Hub { .. })));
    mouse(&mut s, HubMouse::LeftDown);
    mouse(&mut s, HubMouse::LeftUp);
    mouse(&mut s, HubMouse::RightDown);
    assert!(sent(&s.all).is_empty());
    // Let go soon: the same player, now in use, and nothing is said twice.
    s.advance(50);
    s.take();
    let fx = s.release("main");
    assert!(shown(&fx).is_empty());
    assert_eq!(mode(&s), ViewMode::Sticky);
    assert!(player(&s).expect("player").in_hole);
}

#[test]
fn letting_go_of_a_long_press_on_the_record_closes_the_menu() {
    let caps = Capabilities { hotkey_release: true, ..Capabilities::default() };
    let mut s = sim_with(caps, config(), 1.0);
    s.press("main");
    update(&mut s, content("a"));
    s.advance(2000);
    let fx = s.release("main");
    assert_eq!(shown(&fx), [false]);
    assert_eq!(mode(&s), ViewMode::Closed);
    assert!(sent(&s.all).is_empty() && Sim::runs(&s.all).is_empty());
}

#[test]
fn no_player_in_a_nested_wheel() {
    let mut s = open();
    s.advance(500);
    s.aim(90.0, 200.0);
    assert_eq!(s.view().dynamic.trail.len(), 1, "the submenu opened");
    assert!(player(&s).is_none());
}

#[test]
fn no_player_in_blind_mode() {
    let caps = Capabilities { hotkey_release: true, ..Capabilities::default() };
    let mut s = sim_with(caps, config(), 1.0);
    s.set_foreground(ForegroundInfo {
        exe: "game.exe".into(),
        fullscreen: FullscreenKind::Exclusive,
        ..ForegroundInfo::default()
    });
    let fx = s.press("main");
    assert!(!Sim::has_show(&fx));
    assert!(shown(&update(&mut s, content("a"))).is_empty());
}

// ---- rule 2: when the plugin runs ----

#[test]
fn plugin_starts_only_for_a_music_menu() {
    let mut s = Sim::with_config(Capabilities::default(), std_config(), 1.0);
    s.take();
    s.discover("music", false, false, None);
    s.plugin_fact("music", PluginFact::Prestart);
    assert_eq!(spawns(&s.take()), 0);

    // A reload adds the first music menu, a later one removes it.
    let fx = s.send(Msg::Config(Ok(config().into())));
    assert_eq!(spawns(&fx), 1);
    s.plugin_ready("music");
    let fx = s.send(Msg::Config(Ok(std_config().into())));
    assert_eq!(kills(&fx), 1);
    assert!(Sim::toasts(&fx).is_empty());
    s.plugin_exit("music");
    let fx = s.send(Msg::Config(Ok(config().into())));
    assert_eq!(spawns(&fx), 1);
}

#[test]
fn plugin_turned_off_or_menu_unusable_does_not_start() {
    let mut off = config();
    off.plugins.entries.insert("music".into(), PluginEntry { enabled: false, ..entry(&[]) });
    let mut unusable = config();
    unusable.menus.get_mut("main").expect("main").disabled = Some("broken".into());
    for cfg in [off, unusable] {
        let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
        s.discover("music", true, false, None);
        s.plugin_fact("music", PluginFact::Prestart);
        assert_eq!(spawns(&s.all), 0);
    }
}

#[test]
fn turning_the_plugin_off_stops_it() {
    let mut s = open();
    let mut off = config();
    off.plugins.entries.insert("music".into(), PluginEntry { enabled: false, ..entry(&[]) });
    s.tap("main");
    let fx = s.send(Msg::Config(Ok(off.into())));
    assert_eq!(kills(&fx), 1);
    s.tap("main");
    assert!(player(&s).is_none());
}

// ---- rule 3: without a player the centre is as before ----

/// Types into the field and goes back to the wheel: a click in the centre now means the field.
fn leave_text(s: &mut Sim) {
    s.text("x");
    s.ctrl_tap();
    assert_eq!(mode(s), ViewMode::Sticky);
}

/// A left press while the field was left in the wheel: it goes to the field, at once.
fn assert_centre_as_before(s: &mut Sim) {
    assert!(player(s).is_none());
    leave_text(s);
    s.take();
    s.aim(0.0, IN);
    assert!(mouse_hook(&s.take()).iter().all(|c| !matches!(c, MouseHookCmd::Hub { .. })));
    s.click();
    assert_eq!(mode(s), ViewMode::Search);
}

#[test]
fn centre_is_as_before_without_content_while_starting_and_after_a_crash() {
    // Nothing to show.
    let mut s = open_with(config(), UiContent::default());
    assert_centre_as_before(&mut s);

    // Starting: an early update is not taken.
    let mut s = Sim::with_config(Capabilities::default(), config(), 1.0);
    s.discover("music", false, false, None);
    s.tap("main");
    update(&mut s, content("a"));
    assert!(player(&s).is_none());
    s.plugin_ready("music");
    assert!(player(&s).is_none());

    // Crashed.
    let mut s = open();
    s.plugin_exit("music");
    assert_centre_as_before(&mut s);

    // Not installed at all.
    let mut s = Sim::with_config(Capabilities::default(), config(), 1.0);
    s.tap("main");
    update(&mut s, content("a"));
    assert_centre_as_before(&mut s);
}

#[test]
fn a_left_down_from_the_platform_without_a_player_is_a_click() {
    let mut s = open_with(config(), UiContent::default());
    leave_text(&mut s);
    mouse(&mut s, HubMouse::LeftDown);
    assert_eq!(mode(&s), ViewMode::Search);
}

// ---- rule 4: the hole belongs to the player ----

#[test]
fn a_click_in_the_hole_does_not_enter_the_field_and_typing_still_does() {
    let mut s = open();
    leave_text(&mut s);
    mouse(&mut s, HubMouse::LeftDown);
    assert_eq!(mode(&s), ViewMode::Sticky);
    release(&mut s);
    assert_eq!(mode(&s), ViewMode::Sticky);
    s.text("y");
    assert_eq!(mode(&s), ViewMode::Search);
    assert!(player(&s).is_none());

    let mut s = open();
    leave_text(&mut s);
    assert!(player(&s).is_some());
    s.ctrl_tap();
    assert_eq!(mode(&s), ViewMode::Search);
}

#[test]
fn a_click_that_beats_the_change_of_the_mouse_hook_is_the_players() {
    let mut s = open();
    leave_text(&mut s);
    let fx = s.click();
    assert_eq!(sent(&fx), [HubCommand::Click]);
    assert_eq!(mode(&s), ViewMode::Sticky);
}

#[test]
fn a_ctrl_tap_opens_an_empty_search_only_where_a_player_is_shown() {
    let mut s = open();
    s.ctrl_tap();
    assert_eq!(mode(&s), ViewMode::Search);
    s.ctrl_tap();
    assert_eq!(mode(&s), ViewMode::Sticky);
    assert!(player(&s).is_some());

    let mut s = open_with(std_config(), content("a"));
    s.ctrl_tap();
    assert_eq!(mode(&s), ViewMode::Sticky);
}

#[test]
fn a_click_outside_the_hole_keeps_todays_behaviour() {
    let mut s = open();
    leave_text(&mut s);
    s.aim(0.0, DEFAULT_INNER_RADIUS + 6.0);
    mouse(&mut s, HubMouse::LeftDown);
    assert_eq!(mode(&s), ViewMode::Search);
}

#[test]
fn the_hole_follows_the_scale_of_the_menu_and_the_monitor() {
    let mut cfg = config();
    cfg.menus.get_mut("main").expect("main").scale = 2.0;
    let mut s = sim_with(Capabilities::default(), cfg, 1.5);
    s.tap("main");
    let fx = update(&mut s, content("a"));
    assert_eq!(mouse_hook(&fx), [MouseHookCmd::Hub { armed: true, side: true }]);
    let edge = DEFAULT_INNER_RADIUS * 3.0;
    let fx = s.aim(0.0, edge + 1.0);
    assert!(!player(&s).expect("player").in_hole);
    assert_eq!(mouse_hook(&fx), [MouseHookCmd::Arm { side: true }]);
    let fx = s.aim(0.0, edge - 1.0);
    assert!(player(&s).expect("player").in_hole);
    assert_eq!(mouse_hook(&fx), [MouseHookCmd::Hub { armed: true, side: true }]);
}

// ---- rule 5: clicks ----

#[test]
fn a_click_acts_on_release() {
    let mut s = open();
    assert!(sent(&mouse(&mut s, HubMouse::LeftDown)).is_empty());
    assert_eq!(release(&mut s), [HubCommand::Click]);
    assert!(release(&mut s).is_empty(), "a release without a press");
}

#[test]
fn under_8_degrees_is_a_click() {
    let mut s = open();
    assert_eq!(turn(&mut s, 7.0), [HubCommand::Click]);
    let mut s = open();
    assert!(matches!(turn(&mut s, -9.0)[..], [HubCommand::Seek { .. }]));
}

#[test]
fn a_trembling_press_near_the_centre_is_a_click() {
    let mut s = open();
    s.aim(0.0, 9.0);
    mouse(&mut s, HubMouse::LeftDown);
    // 20 degrees at this distance are about 3 px.
    s.aim(20.0, 9.0);
    s.aim(0.0, 9.0);
    assert_eq!(release(&mut s), [HubCommand::Click]);

    s.aim(0.0, 9.0);
    mouse(&mut s, HubMouse::LeftDown);
    s.aim(40.0, 9.0);
    assert!(matches!(release(&mut s)[..], [HubCommand::Seek { .. }]));
}

#[test]
fn right_middle_and_wheel_work_in_the_hole_only() {
    let mut s = open();
    assert_eq!(sent(&mouse(&mut s, HubMouse::RightDown)), [HubCommand::Right]);
    assert_eq!(sent(&mouse(&mut s, HubMouse::MiddleDown)), [HubCommand::Middle]);
    assert_eq!(
        sent(&mouse(&mut s, HubMouse::Wheel { notches: -2.0 })),
        [HubCommand::Wheel { notches: -2.0 }]
    );
    assert!(sent(&mouse(&mut s, HubMouse::Wheel { notches: f32::NAN })).is_empty());
    s.aim(0.0, DEFAULT_INNER_RADIUS + 6.0);
    for input in [HubMouse::RightDown, HubMouse::MiddleDown, HubMouse::Wheel { notches: 1.0 }] {
        let fx = mouse(&mut s, input);
        assert!(sent(&fx).is_empty(), "{input:?}");
        assert_eq!(mode(&s), ViewMode::Sticky);
    }
}

// ---- rule 6: turning ----

#[test]
fn a_turn_sends_one_seek_on_release_and_shows_the_preview() {
    let mut s = open();
    s.take();
    grab(&mut s, 0.0, 90.0);
    assert!(sent(&s.take()).is_empty(), "nothing before the release");
    let t = player(&s).and_then(|p| p.turn).expect("preview");
    assert!((t.angle - 90.0).abs() < 0.1);
    assert!(matches!(t.aim, TurnAim::Seek(ms) if ms.abs_diff(17_500) < 50));
    assert_eq!(seek_tenths(&release(&mut s)), 175);
    assert!(player(&s).and_then(|p| p.turn).is_none());

    // Anticlockwise goes back, from where the first turn left the track.
    assert_eq!(seek_tenths(&turn(&mut s, -60.0)), 125);
}

#[test]
fn the_angle_adds_up_across_180_degrees_and_over_turns() {
    let mut s = open();
    grab(&mut s, 170.0, 20.0);
    let t = player(&s).and_then(|p| p.turn).expect("preview");
    assert!((t.angle - 20.0).abs() < 0.1, "{}", t.angle);
    release(&mut s);
    // Two and a quarter turns: 2.25 * 30 s on top of the 11.7 s the first turn left.
    assert_eq!(seek_tenths(&turn(&mut s, 810.0)), 792);
}

#[test]
fn movement_near_the_centre_does_not_turn() {
    let mut s = open();
    s.aim(0.0, 5.0);
    mouse(&mut s, HubMouse::LeftDown);
    drag(&mut s, 0.0, 180.0, 5.0);
    assert_eq!(release(&mut s), [HubCommand::Click]);

    // Through the centre to the other side: the half circle is not counted.
    s.aim(0.0, IN);
    mouse(&mut s, HubMouse::LeftDown);
    s.aim(0.0, 0.0);
    s.aim(180.0, IN);
    assert_eq!(release(&mut s), [HubCommand::Click]);
}

#[test]
fn past_the_end_or_the_start_changes_the_track() {
    let mut c = content("a");
    c.position_ms = Some((LENGTH - 2500) as f64);
    let mut s = open_with(config(), c.clone());
    // 30 degrees to the end, 59 past it: still the end of the track.
    assert_eq!(seek_tenths(&turn(&mut s, 89.0)), LENGTH / 100);
    grab(&mut s, 0.0, 95.0);
    assert_eq!(player(&s).and_then(|p| p.turn).expect("preview").aim, TurnAim::Next);
    assert_eq!(release(&mut s), [HubCommand::Next]);

    c.position_ms = Some(2500.0);
    let mut s = open_with(config(), c);
    assert_eq!(seek_tenths(&turn(&mut s, -89.0)), 0);
    assert_eq!(turn(&mut s, -95.0), [HubCommand::Previous]);
}

#[test]
fn turn_s_sets_the_seconds_of_one_turn() {
    let mut s = open_with(with_settings(&[("turn_s", Value::Int(120))]), content("a"));
    assert_eq!(seek_tenths(&turn(&mut s, 90.0)), 400);
}

#[test]
fn without_seeking_a_moved_press_is_neither_click_nor_turn() {
    let mut no_seek = content("a");
    no_seek.can_seek = Some(false);
    let mut no_length = content("a");
    no_length.length_ms = None;
    for (cfg, c) in [
        (with_settings(&[("turn", Value::Bool(false))]), content("a")),
        (config(), no_seek),
        (config(), no_length),
    ] {
        let mut s = open_with(cfg, c);
        grab(&mut s, 0.0, 90.0);
        assert!(player(&s).expect("player").turn.is_none());
        assert!(release(&mut s).is_empty());
        assert_eq!(turn(&mut s, 5.0), [HubCommand::Click]);
    }
}

#[test]
fn can_turn_says_whether_turning_would_seek() {
    assert!(player(&open()).expect("player").can_turn);
    let mut no_seek = content("a");
    no_seek.can_seek = Some(false);
    let mut no_length = content("a");
    no_length.length_ms = None;
    for (cfg, c) in [
        (with_settings(&[("turn", Value::Bool(false))]), content("a")),
        (config(), no_seek),
        (config(), no_length),
    ] {
        assert!(!player(&open_with(cfg, c)).expect("player").can_turn);
    }
}

#[test]
fn after_a_seek_the_line_stays_until_the_plugin_says_otherwise() {
    let mut s = open();
    s.advance(500);
    grab(&mut s, 0.0, 90.0);
    assert_eq!(player(&s).expect("player").position_ms, 10_000);
    s.advance(500);
    let at = s.stamp();
    let commands = release(&mut s);
    let [HubCommand::Seek { position_ms, .. }] = commands[..] else {
        panic!("not one seek: {commands:?}");
    };
    let p = player(&s).expect("player");
    assert_eq!((p.position_ms, p.at), (position_ms, at));

    let mut c = content("a");
    c.position_ms = Some(17_000.0);
    update(&mut s, c);
    assert_eq!(player(&s).expect("player").position_ms, 17_000);
}

#[test]
fn a_skip_by_turning_leaves_the_content_as_it_is() {
    for (position, by, command) in [
        (LENGTH - 2500, 95.0, HubCommand::Next),
        (2500, -95.0, HubCommand::Previous),
    ] {
        let mut c = content("a");
        c.position_ms = Some(position as f64);
        let mut s = open_with(config(), c);
        let before = player(&s).expect("player");
        s.advance(500);
        assert_eq!(turn(&mut s, by), [command]);
        let after = player(&s).expect("player");
        assert_eq!((after.position_ms, after.at), (before.position_ms, before.at));
    }
}

// ---- rule 7: the hand on the record ----

#[test]
fn nothing_gets_hot_while_the_record_is_held() {
    let mut s = open();
    s.advance(500);
    grab(&mut s, 0.0, 30.0);
    s.take();
    drag(&mut s, 30.0, 60.0, 300.0);
    assert_eq!(s.view().dynamic.hot, None);
    assert!(Sim::runs(&s.all).is_empty());
    assert_eq!(mode(&s), ViewMode::Sticky);
    // The hand is far outside, the mouse is still the player's.
    assert_eq!(mouse_hook(&s.all).last(), Some(&MouseHookCmd::Hub { armed: true, side: true }));
    assert_eq!(release(&mut s).len(), 1);
    // Over an item with the button up: one more pixel starts nothing.
    s.advance(500);
    s.pointer(1.0, 0.0);
    assert!(Sim::runs(&s.all).is_empty());
    assert_eq!(s.view().dynamic.hot, None);
}

#[test]
fn the_dot_stays_with_the_hand_after_a_turn() {
    // In the hole: it stays where it is, and moving out starts an item as ever.
    let mut s = open();
    s.advance(500);
    grab(&mut s, 0.0, 90.0);
    let before = s.view().dynamic.dot;
    assert_eq!(release(&mut s).len(), 1);
    assert_eq!(s.view().dynamic.dot, before);
    s.pointer(1.0, 0.0);
    assert!((s.view().dynamic.dot.x - before.x - 1.0).abs() < 0.01);
    s.advance(500);
    s.aim(0.0, 300.0);
    assert_eq!(Sim::runs(&s.all), ["s0.exe"]);
}

#[test]
fn let_go_over_an_item_the_mouse_stays_the_records_until_back_in_the_hole() {
    let mut s = open();
    s.advance(500);
    grab(&mut s, 0.0, 30.0);
    drag(&mut s, 30.0, 60.0, 100.0);
    let before = s.view().dynamic.dot;
    assert_eq!(release(&mut s).len(), 1);
    assert_eq!(s.view().dynamic.dot, before, "no jump to the centre");
    s.advance(500);
    // It follows the hand over the items, which stay asleep.
    drag(&mut s, 90.0, 180.0, 100.0);
    assert_ne!(s.view().dynamic.dot, before);
    assert_eq!(s.view().dynamic.hot, None);
    assert!(Sim::runs(&s.all).is_empty());
    // The record can be taken again right there.
    mouse(&mut s, HubMouse::LeftDown);
    drag(&mut s, 270.0, 45.0, 100.0);
    assert!(player(&s).expect("player").turn.is_some());
    assert!(matches!(release(&mut s)[..], [HubCommand::Seek { .. }]));
    // Back in the centre and out again: the wheel is itself.
    s.advance(500);
    s.aim(0.0, IN);
    s.advance(500);
    s.aim(0.0, 300.0);
    assert_eq!(Sim::runs(&s.all), ["s0.exe"]);
}

#[test]
fn a_wide_circle_does_not_take_the_dot_out_of_sight() {
    let mut s = open();
    grab(&mut s, 0.0, 30.0);
    s.pointer(5000.0, 0.0);
    let centre = s.view().dynamic.centre;
    let rim = s.view().dynamic.dot;
    assert!((rim.x - centre.x).hypot(rim.y - centre.y) < 200.0);
    release(&mut s);
    // One way back is enough, however far the hand went.
    s.pointer(-(rim.x - centre.x), -(rim.y - centre.y));
    s.advance(500);
    s.aim(0.0, 300.0);
    assert_eq!(Sim::runs(&s.all), ["s0.exe"]);
}

#[test]
fn without_a_press_the_same_movement_starts_the_item() {
    let mut s = open();
    s.advance(500);
    s.aim(0.0, 300.0);
    assert_eq!(Sim::runs(&s.all), ["s0.exe"]);
}

// ---- rule 8: letting go without a command ----

#[test]
fn the_first_esc_drops_the_turn_only() {
    let mut s = open();
    grab(&mut s, 0.0, 90.0);
    s.key(KeyName::Esc);
    assert_eq!(mode(&s), ViewMode::Sticky);
    assert!(player(&s).expect("player").turn.is_none());
    s.take();
    assert!(release(&mut s).is_empty());
    s.key(KeyName::Esc);
    assert_eq!(mode(&s), ViewMode::Closed);
}

#[test]
fn a_closing_menu_drops_the_turn() {
    let mut cfg = config();
    cfg.tuning.max_open_ms = 2000;
    // The menu timeout.
    let mut s = open_with(cfg, content("a"));
    grab(&mut s, 0.0, 90.0);
    s.advance(5000);
    assert_eq!(mode(&s), ViewMode::Closed);
    assert!(release(&mut s).is_empty());
    // The hotkey again.
    let mut s = open();
    grab(&mut s, 0.0, 90.0);
    s.tap("main");
    assert_eq!(mode(&s), ViewMode::Closed);
    assert!(release(&mut s).is_empty());
    assert!(sent(&s.all).is_empty());
}

#[test]
fn a_gone_player_or_another_track_drops_the_turn() {
    for c in [content("b"), UiContent::default()] {
        let mut s = open();
        grab(&mut s, 0.0, 90.0);
        update(&mut s, c);
        assert!(release(&mut s).is_empty());
        assert_eq!(mode(&s), ViewMode::Sticky);
    }
    let mut s = open();
    grab(&mut s, 0.0, 90.0);
    s.plugin_exit("music");
    assert!(release(&mut s).is_empty());
    assert!(sent(&s.all).is_empty());

    // The same track again keeps the turn.
    let mut s = open();
    grab(&mut s, 0.0, 90.0);
    update(&mut s, content("a"));
    assert_eq!(release(&mut s).len(), 1);
}

#[test]
fn a_dropped_turn_starts_nothing_until_the_button_is_up() {
    let drops: [fn(&mut Sim); 4] = [
        |s| {
            s.key(KeyName::Esc);
        },
        |s| {
            update(s, content("b"));
        },
        |s| {
            update(s, UiContent::default());
        },
        |s| {
            s.plugin_exit("music");
        },
    ];
    for (i, drop_turn) in drops.into_iter().enumerate() {
        let mut s = open();
        s.advance(500);
        grab(&mut s, 0.0, 90.0);
        drop_turn(&mut s);
        s.advance(500);
        // The hand circles on, far into the items.
        drag(&mut s, 90.0, 300.0, 300.0);
        assert!(Sim::runs(&s.all).is_empty(), "case {i}");
        assert_eq!(s.view().dynamic.hot, None, "case {i}");
        assert!(release(&mut s).is_empty(), "case {i}");
        s.advance(500);
        // Let go and back in the centre: the wheel is itself again.
        s.aim(0.0, IN);
        s.advance(500);
        s.aim(0.0, 300.0);
        assert_eq!(Sim::runs(&s.all), ["s0.exe"], "case {i}");
    }
}

// ---- rule 9: the mouse is activity ----

#[test]
fn clicks_notches_and_turning_keep_the_menu_open() {
    let mut cfg = config();
    cfg.tuning.max_open_ms = 2000;
    let mut s = open_with(cfg, content("a"));
    for _ in 0..3 {
        s.advance(1500);
        mouse(&mut s, HubMouse::Wheel { notches: 1.0 });
        s.advance(1500);
        mouse(&mut s, HubMouse::LeftDown);
        s.advance(1500);
        drag(&mut s, 0.0, 30.0, IN);
        s.advance(1500);
        release(&mut s);
    }
    assert_eq!(mode(&s), ViewMode::Sticky);
    s.advance(2100);
    assert_eq!(mode(&s), ViewMode::Closed);
}

// ---- rule 10: commands do not block and fail quietly ----

fn click(s: &mut Sim) -> haven_api::RequestId {
    mouse(s, HubMouse::LeftDown);
    let fx = mouse(s, HubMouse::LeftUp);
    Sim::calls(&fx, "music").first().expect("a call").0
}

#[test]
fn a_failed_command_is_logged_without_a_toast() {
    let mut s = open();
    let req = click(&mut s);
    assert_eq!(mode(&s), ViewMode::Sticky, "the menu does not wait");
    let fx = s.plugin_fact("music", PluginFact::Error { req, msg: "no".into() });
    assert!(Sim::toasts(&fx).is_empty());
    assert!(fx.iter().any(|e| matches!(e, Effect::Log(l) if l.message.contains("ui.input"))));

    let req = click(&mut s);
    let fx = s.plugin_fact("music", PluginFact::Timeout { req });
    assert!(Sim::toasts(&fx).is_empty());
    let fx = s.plugin_fact("music", PluginFact::Response { req });
    assert!(Sim::toasts(&fx).is_empty());

    click(&mut s);
    s.take();
    s.plugin_exit("music");
    assert!(Sim::toasts(&s.take()).is_empty());
}

#[test]
fn a_close_answer_closes_the_opening_it_came_from() {
    let mut s = open();
    let req = click(&mut s);
    let fx = s.plugin_fact("music", PluginFact::HubClose { req });
    assert!(Sim::has_hide(&fx));
    assert_eq!(s.state.mode(), MenuMode::Closed);

    let mut s = open();
    let req = click(&mut s);
    s.key(KeyName::Esc);
    s.tap("main");
    s.plugin_fact("music", PluginFact::HubClose { req });
    assert_eq!(mode(&s), ViewMode::Sticky);
}

#[test]
fn a_command_from_the_command_line_close_drops_the_turn() {
    let mut s = open();
    grab(&mut s, 0.0, 90.0);
    s.command(CliCommand::Close);
    assert_eq!(mode(&s), ViewMode::Closed);
    assert!(release(&mut s).is_empty());
}

// ---- what the plugin is told and what it may send ----

#[test]
fn the_plugin_hears_when_the_centre_shows_and_goes() {
    let mut s = sim_with(Capabilities::default(), config(), 1.0);
    s.take();
    s.tap("other");
    assert!(shown(&s.take()).is_empty());
    s.tap("other");
    s.tap("main");
    assert_eq!(shown(&s.take()), [true]);
    s.text("x");
    assert_eq!(shown(&s.take()), [false]);
    s.ctrl_tap();
    assert_eq!(shown(&s.take()), [true]);
    s.key(KeyName::Esc);
    assert_eq!(shown(&s.take()), [false]);
}

#[test]
fn a_plugin_that_gets_ready_under_an_open_wheel_is_told() {
    let mut s = Sim::with_config(Capabilities::default(), config(), 1.0);
    s.discover("music", false, false, None);
    s.tap("main");
    assert_eq!(shown(&s.plugin_ready("music")), [true]);
}

#[test]
fn only_the_music_plugin_fills_the_centre() {
    let mut s = sim_with(Capabilities::default(), config(), 1.0);
    s.discover("demo", false, false, None);
    s.plugin_fact("demo", PluginFact::Prestart);
    s.plugin_ready("demo");
    s.tap("main");
    s.plugin_fact("demo", PluginFact::HubUpdate(Box::new(content("a"))));
    assert!(player(&s).is_none());
}

#[test]
fn a_chatty_plugin_is_slowed_down_and_the_newest_wins() {
    let mut s = open();
    s.advance(100);
    s.take();
    for i in 0..100 {
        let mut c = content("a");
        c.position_ms = Some(f64::from(i));
        s.plugin_fact("music", PluginFact::HubUpdate(Box::new(c)));
    }
    let presents = s.take().iter().filter(|e| matches!(e, Effect::Present(_))).count();
    assert_eq!(presents, 1);
    s.advance(50);
    assert_eq!(player(&s).expect("player").position_ms, 99);
}

#[test]
fn time_passes_without_messages() {
    let mut c = content("a");
    c.state = Some("playing".into());
    c.rate = Some(2.0);
    let s = open_with(config(), c);
    let p = player(&s).expect("player");
    assert_eq!(p.at, s.stamp());
    assert_eq!(p.position_at(p.at.plus_ms(1000)), 12_000);
    assert_eq!(p.position_at(p.at.plus_ms(10_000_000)), LENGTH);
}

#[test]
fn bad_content_is_clamped_or_refused() {
    let mut c = content("a");
    c.position_ms = Some(f64::INFINITY);
    c.length_ms = Some(-5.0);
    c.rate = Some(f32::NAN);
    c.volume = Some(7.0);
    c.title = Some("t\n".repeat(10_000));
    c.image = Some(ImageRef::Bytes("x".repeat(600 * 1024)));
    let mut s = open_with(config(), c);
    let p = player(&s).expect("player");
    assert_eq!((p.position_ms, p.length_ms, p.volume), (0, None, Some(1.0)));
    assert!((p.rate - 1.0).abs() < f32::EPSILON);
    assert_eq!(p.track.title.as_ref().map(|t| t.chars().count()), Some(200));
    assert!(!p.track.title.as_ref().expect("title").contains('\n'));
    assert!(p.track.image.is_none());

    let mut c = content("a");
    c.position_ms = Some(1e300);
    c.image = Some(ImageRef::File("cover.png".into()));
    update(&mut s, c);
    let p = player(&s).expect("player");
    assert_eq!(p.position_ms, LENGTH);
    assert_eq!(p.track.image, Some(PlayerImage::File("cover.png".into())));

    // A refused update changes nothing; an empty id means nothing to show.
    update(&mut s, content(&"i".repeat(1000)));
    assert_eq!(player(&s).expect("player").track.id, "a");
    update(&mut s, content(""));
    assert!(player(&s).is_none());
}

#[test]
fn look_settings_are_read_and_wrong_values_fall_back() {
    let s = open_with(
        with_settings(&[
            ("look", Value::Str("cover".into())),
            ("spin", Value::Bool(false)),
            ("hints", Value::Bool(false)),
        ]),
        content("a"),
    );
    let look = player(&s).expect("player").look;
    assert_eq!(look.look, RecordLook::Cover);
    assert!(!look.spin && !look.hints && look.progress && look.title);

    let mut s = open_with(
        with_settings(&[
            ("look", Value::Str("cube".into())),
            ("title", Value::Int(3)),
            ("turn_s", Value::Int(1)),
        ]),
        content("a"),
    );
    let look = player(&s).expect("player").look;
    assert!(look.look == RecordLook::Record && look.title);
    let warnings = s
        .all
        .iter()
        .filter(|e| matches!(e, Effect::Log(l) if l.message.starts_with("plugins.music.")))
        .count();
    assert_eq!(warnings, 3);
    assert_eq!(seek_tenths(&turn(&mut s, 90.0)), 175);
}

#[test]
fn a_semicircle_around_the_record_leaves_the_music_alone() {
    let mut c = config();
    c.tuning.semicircle_folders = true;
    let mut s = open_with(c, content("a"));
    let folder = s.aim(90.0, 80.0);
    assert_eq!(s.state.depth(), 1);
    // the record stays in view, and the plugin hears of no change
    assert_eq!(shown(&folder), Vec::<bool>::new());
    let seen = player(&s).expect("player");
    assert!(!seen.in_hole && !seen.can_turn);
    s.advance(100);
    s.aim(90.0, 60.0);
    assert_eq!(s.state.depth(), 1);
    assert!(!player(&s).expect("player").in_hole);
    for input in [HubMouse::Wheel { notches: 1.0 }, HubMouse::MiddleDown, HubMouse::LeftDown] {
        assert_eq!(sent(&mouse(&mut s, input)), Vec::<HubCommand>::new(), "{input:?}");
    }
    assert_eq!(sent(&s.click()), Vec::<HubCommand>::new());
    // the right button is one folder back, and the record's again after that
    assert_eq!(sent(&mouse(&mut s, HubMouse::RightDown)), Vec::<HubCommand>::new());
    assert_eq!(s.state.depth(), 0);
    assert_eq!(sent(&mouse(&mut s, HubMouse::RightDown)), [HubCommand::Right]);
}

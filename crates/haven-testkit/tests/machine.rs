#![allow(clippy::assert_is_empty, clippy::redundant_closure_for_method_calls)]

//! Scenario tests of the menu machine, one or more per row of the design table 3.5. Scenarios
//! run under every capability profile of design section 9 (`each_caps`); the ones that need a
//! hotkey release say what a profile without it does instead.

use haven_api::config::{PointerMode, TypingMode};
use haven_api::{
    AppRule, Capabilities, CliCommand, EnvEvent, FilterMode, ForegroundInfo, FullscreenKind,
    HookCmd, KeyCaptureMode, KeyName, LogLevel, OverlayCmd, Point, PointerCmd, SameHotkey,
    ToastKind, ViewMode,
};
use haven_core::{Effect, MenuMode, Msg};
use haven_testkit::fixtures::{CapsExt, builtin, plugin_action, run, slot};
use haven_testkit::{Sim, each_caps, std_config, std_monitor};

const STICKY: FilterMode = FilterMode::Sticky { can_pop: false };
const STICKY_DEEP: FilterMode = FilterMode::Sticky { can_pop: true };

/// Opens `main` and returns true when it is in Hold; false when the profile has no release
/// (the menu is then a tap menu, asserted here).
fn open_hold(s: &mut Sim) -> bool {
    s.press("main");
    if s.caps.hotkey_release {
        assert_eq!(s.state.mode(), MenuMode::Hold);
        true
    } else {
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        false
    }
}

/// Opens `main` as a tap menu in any profile.
fn open_sticky(s: &mut Sim) {
    s.tap("main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
}

fn logged(fx: &[Effect], part: &str) -> bool {
    fx.iter()
        .any(|e| matches!(e, Effect::Log(l) if l.message.contains(part)))
}

fn index_of(fx: &[Effect], pred: impl Fn(&Effect) -> bool) -> usize {
    fx.iter().position(pred).expect("effect not found")
}

fn toasts_with(fx: &[Effect], text: &str) -> usize {
    Sim::toasts(fx)
        .iter()
        .filter(|t| t.text.contains(text))
        .count()
}

fn fullscreen(kind: FullscreenKind) -> ForegroundInfo {
    ForegroundInfo {
        app_id: None,
        exe: "game.exe".into(),
        title: "g".into(),
        window: 7,
        fullscreen: kind,
        game: false,
        elevated: false,
    }
}

fn selection_discovered(s: &mut Sim) {
    s.plugin_fact(
        "demo",
        haven_core::PluginFact::Discovered {
            prestart: false,
            searchable: false,
            keyword: None,
            selection_actions: vec!["act".into()],
            deadlines: haven_protocol::DeadlineOverrides::default(),
            keep_open_on_blur: false,
        },
    );
}

// ---- Closed -> Hold / Sticky ----

#[test]
fn press_opens_hold_without_hook_or_sticky_without_release() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        let fx = s.press("main");
        assert!(Sim::has_show(&fx));
        assert_eq!(
            Sim::pointer_cmds(&fx),
            vec![PointerCmd::Start(PointerMode::Cursor)]
        );
        let v = Sim::last_present(&fx).expect("present");
        if caps.hotkey_release {
            assert_eq!(s.state.mode(), MenuMode::Hold);
            assert!(Sim::hook_cmds(&fx).is_empty(), "no hook in Hold");
            assert_eq!(v.dynamic.mode, ViewMode::Hold);
        } else {
            assert_eq!(s.state.mode(), MenuMode::Sticky);
            assert_eq!(Sim::hook_cmds(&fx), vec![HookCmd::Arm(STICKY)]);
            assert_eq!(v.dynamic.mode, ViewMode::Sticky);
        }
        assert_eq!(v.dynamic.centre, Point::new(960.0, 540.0));
        assert_eq!(v.dynamic.dot, Point::new(960.0, 540.0));
    });
}

#[test]
fn unknown_and_disabled_menu_do_not_open() {
    each_caps(|caps| {
        let mut cfg = std_config();
        cfg.menus.get_mut("other").unwrap().disabled = Some("bad slot count".into());
        let mut s = Sim::with_config(caps, cfg, 1.0);
        let fx = s.press("nope");
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert!(!Sim::has_show(&fx));
        let fx = s.press("other");
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert_eq!(toasts_with(&fx, "disabled"), 1);
    });
}

#[test]
fn hotkeys_registered_from_config() {
    let s = Sim::new(Capabilities::default());
    let set = s.all.iter().find_map(|e| match e {
        Effect::SetHotkeys(h) => Some(h.clone()),
        _ => None,
    });
    let set = set.expect("SetHotkeys");
    assert_eq!(set.len(), 3, "two menus and the direct search");
    assert!(
        set.iter()
            .any(|b| b.menu.as_str() == "haven:search" && b.hotkey.win)
    );
    assert!(
        set.iter()
            .any(|b| b.menu.as_str() == "main" && b.hotkey.ctrl && b.hotkey.alt)
    );
}

// ---- Hold rows ----

#[test]
fn hold_pointer_dead_zone_then_hot_by_angle() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_hold(&mut s);
        s.aim(0.0, 10.0);
        assert_eq!(s.state.hot(), None, "inside the dead zone");
        s.aim(0.0, 24.0);
        assert_eq!(s.state.hot(), None);
        let fx = s.aim(0.0, 30.0);
        assert_eq!(s.state.hot(), Some(0));
        assert_eq!(Sim::last_present(&fx).unwrap().dynamic.hot, Some(0));
        s.aim(90.0, 30.0);
        assert_eq!(s.state.hot(), Some(2));
        s.aim(200.0, 30.0);
        assert_eq!(s.state.hot(), Some(4));
        s.aim(350.0, 30.0);
        assert_eq!(s.state.hot(), Some(0));
    });
}

#[test]
fn hold_release_on_leaf_selects_and_closes_after_flash() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        if !open_hold(&mut s) {
            // Tap menu: the same slot is chosen by pointer distance.
            s.aim(0.0, 80.0);
            assert_eq!(s.state.mode(), MenuMode::Closing);
            return;
        }
        s.aim(45.0, 40.0);
        s.advance(100);
        let fx = s.release("main");
        assert_eq!(Sim::runs(&fx), vec!["s1.exe".to_owned()]);
        assert_eq!(s.state.mode(), MenuMode::Closing);
        let v = Sim::last_present(&fx).unwrap();
        assert_eq!(v.dynamic.mode, ViewMode::Closing);
        assert_eq!(v.dynamic.flash, Some(1));
        assert!(!Sim::has_hide(&fx), "the overlay stays during the flash");
        s.advance(109);
        assert_eq!(s.state.mode(), MenuMode::Closing);
        let fx = s.advance(1);
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert!(Sim::has_hide(&fx));
        assert_eq!(Sim::pointer_cmds(&fx), vec![PointerCmd::Stop]);
        assert_eq!(
            Sim::last_present(&fx).unwrap().dynamic.mode,
            ViewMode::Closed
        );
    });
}

#[test]
fn a_long_release_in_the_centre_can_leave_the_menu_open() {
    each_caps(|caps| {
        if !caps.hotkey_release {
            return;
        }
        let mut cfg = std_config();
        cfg.tuning.keep_open_on_release = true;
        let held = |fg: Option<ForegroundInfo>| {
            let mut s = Sim::with_config(caps, cfg.clone(), 1.0);
            if let Some(fg) = fg {
                s.set_foreground(fg);
            }
            s.press("main");
            s.aim(0.0, 15.0);
            s.advance(3000);
            s
        };
        let mut s = held(None);
        s.release("main");
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        // It goes on as after a quick press: from the centre, towards an item.
        assert_eq!(s.state.pointer(), s.state.origin());
        s.advance(1000);
        assert_eq!(Sim::runs(&s.aim(45.0, 150.0)), vec!["s1.exe".to_owned()]);

        // Over an item it still starts that item.
        let mut s = held(None);
        s.aim(45.0, 40.0);
        assert_eq!(Sim::runs(&s.release("main")), vec!["s1.exe".to_owned()]);
        assert_eq!(s.state.mode(), MenuMode::Closing);

        // A menu that cannot be seen never stays behind.
        let mut s = held(Some(fullscreen(FullscreenKind::Exclusive)));
        s.release("main");
        assert_eq!(s.state.mode(), MenuMode::Closed);
    });
}

#[test]
fn hold_release_on_dim_slot_toasts_once_and_goes_sticky() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        if !open_hold(&mut s) {
            return;
        }
        s.aim(135.0, 40.0);
        s.advance(400);
        let fx = s.release("main");
        assert_eq!(toasts_with(&fx, "no variant"), 1);
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        assert_eq!(Sim::hook_cmds(&fx), vec![HookCmd::Arm(STICKY)]);
        assert!(Sim::runs(&fx).is_empty());
        // Selecting the same dim slot again in this opening does not repeat the toast.
        s.aim(135.0, 5.0);
        let fx = s.aim(135.0, 80.0);
        assert_eq!(toasts_with(&fx, "no variant"), 0);
        assert_eq!(s.state.mode(), MenuMode::Sticky);
    });
}

#[test]
fn hold_release_on_submenu_opens_child_in_sticky() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        if !open_hold(&mut s) {
            return;
        }
        s.aim(90.0, 40.0);
        s.advance(500);
        let fx = s.release("main");
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        assert_eq!(s.state.depth(), 1);
        assert!(Sim::has_show(&fx));
        assert_eq!(Sim::hook_cmds(&fx), vec![HookCmd::Arm(STICKY_DEEP)]);
        let v = s.view();
        assert_eq!(v.dynamic.trail.len(), 1);
        assert_eq!(v.dynamic.trail[0].chosen, 2);
        assert_eq!(v.menu.unwrap().slots.len(), 4);
    });
}

#[test]
fn tap_detection_boundaries() {
    each_caps(|caps| {
        for (ms, sticky) in [(10_u64, true), (249, true), (250, false), (251, false)] {
            let mut s = Sim::new(caps);
            if !open_hold(&mut s) {
                continue;
            }
            s.advance(ms);
            let fx = s.release("main");
            if sticky {
                assert_eq!(s.state.mode(), MenuMode::Sticky, "{ms} ms");
                assert_eq!(Sim::hook_cmds(&fx), vec![HookCmd::Arm(STICKY)]);
            } else {
                assert_eq!(s.state.mode(), MenuMode::Closed, "{ms} ms");
                assert!(Sim::toasts(&fx).is_empty(), "no toast on cancel");
            }
        }
    });
}

#[test]
fn release_before_any_pointer_message_is_a_tap() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        if !open_hold(&mut s) {
            return;
        }
        s.release("main");
        assert_eq!(s.state.mode(), MenuMode::Sticky);
    });
}

#[test]
fn a_long_press_moved_without_slot_cancels() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        if !open_hold(&mut s) {
            return;
        }
        s.aim(0.0, 10.0); // moved (> 6) but still in the dead zone
        s.advance(600);
        let fx = s.release("main");
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert!(Sim::toasts(&fx).is_empty());
        assert!(Sim::runs(&fx).is_empty());
        assert!(Sim::has_hide(&fx));
    });
}

#[test]
fn move_threshold_is_six() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        if !open_hold(&mut s) {
            return;
        }
        s.aim(0.0, 6.0);
        s.advance(600);
        let fx = s.release("main");
        assert!(logged(&fx, "not moved"), "6 px is not a move");
        let mut s = Sim::new(caps);
        open_hold(&mut s);
        s.aim(0.0, 7.0);
        s.advance(600);
        let fx = s.release("main");
        assert!(logged(&fx, "ms, moved"), "7 px is a move");
    });
}

#[test]
fn long_press_without_move_cancels() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        if !open_hold(&mut s) {
            return;
        }
        s.advance(600);
        s.release("main");
        assert_eq!(s.state.mode(), MenuMode::Closed);
    });
}

#[test]
fn no_keys_in_hold() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        if !open_hold(&mut s) {
            return;
        }
        let fx = s.text("a");
        assert!(Sim::hook_cmds(&fx).is_empty());
        assert_eq!(
            s.state.mode(),
            MenuMode::Hold,
            "typing does not start in Hold"
        );
        assert!(s.state.hook_mode().is_none());
    });
}

// ---- Sticky pointer rows ----

#[test]
fn sticky_launches_at_the_default_launch_point_not_before() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        // Default ring 54..150 and launch_at 0.15: 54 + 0.15 * 96 = 68.4 px.
        let fx = s.aim(0.0, 68.0);
        assert!(Sim::runs(&fx).is_empty());
        assert_eq!(s.state.hot(), Some(0));
        let fx = s.aim(0.0, 69.0);
        assert_eq!(Sim::runs(&fx), vec!["s0.exe".to_owned()]);
        assert_eq!(s.state.mode(), MenuMode::Closing);
    });
}

/// Sticky menu with `pointer_speed`; moves `up` pixels of hand motion straight at slot 0 and
/// checks what launched and which slot is hot.
fn sticky_after_moving_up(speed: f32, up: f32, launched: bool, hot: Option<usize>) {
    each_caps(|caps| {
        let mut cfg = std_config();
        cfg.tuning.pointer_speed = speed;
        let mut s = Sim::with_config(caps, cfg, 1.0);
        open_sticky(&mut s);
        let fx = s.pointer(0.0, -up);
        let runs = Sim::runs(&fx);
        let want = if launched { vec!["s0.exe".to_owned()] } else { Vec::new() };
        assert_eq!(runs, want, "speed {speed}, {up} px");
        if !launched {
            assert_eq!(s.state.hot(), hot, "speed {speed}, {up} px");
        }
    });
}

#[test]
fn pointer_speed_two_reaches_a_slot_with_half_the_motion() {
    // Launch point 68.4 px from the centre.
    sticky_after_moving_up(2.0, 33.0, false, Some(0));
    sticky_after_moving_up(2.0, 35.0, true, None);
    sticky_after_moving_up(1.0, 35.0, false, Some(0));
}

#[test]
fn pointer_speed_half_needs_double_the_motion() {
    sticky_after_moving_up(0.5, 135.0, false, Some(0));
    sticky_after_moving_up(0.5, 138.0, true, None);
}

#[test]
fn pointer_speed_leaves_the_dead_zone_in_wheel_pixels() {
    // Dead zone 25: 20 px of hand motion is 40 px of pointer at speed 2 (past it), 20 at speed 1.
    sticky_after_moving_up(2.0, 20.0, false, Some(0));
    sticky_after_moving_up(1.0, 20.0, false, None);
}

fn with_ring(inner: Option<f32>, outer: Option<f32>, scale: f32, launch_at: f32) -> haven_api::Config {
    let mut cfg = std_config();
    cfg.tuning.launch_at = launch_at;
    cfg.tuning.settle_ms = 0;
    let m = cfg.menus.get_mut("main").expect("main menu");
    m.inner = inner;
    m.outer = outer;
    m.scale = scale;
    cfg
}

/// Sticky menu of `cfg` at `dpi`: nothing launches at `below`, slot 0 launches at `at`.
fn launch_between(cfg: haven_api::Config, dpi: f32, below: f32, at: f32) {
    each_caps(|caps| {
        let mut s = Sim::with_config(caps, cfg.clone(), dpi);
        open_sticky(&mut s);
        let fx = s.aim(0.0, below);
        assert!(Sim::runs(&fx).is_empty(), "no launch at {below}");
        assert_eq!(s.state.hot(), Some(0));
        let fx = s.aim(0.0, at);
        assert_eq!(Sim::runs(&fx), vec!["s0.exe".to_owned()], "launch at {at}");
    });
}

#[test]
fn launch_point_follows_a_small_wheel() {
    // ring 30..90 (depth 60): 30 + 0.15 * 60 = 39
    launch_between(with_ring(Some(30.0), Some(90.0), 1.0, 0.15), 1.0, 38.0, 40.0);
}

#[test]
fn launch_point_follows_a_large_wheel() {
    // ring 54..150 at wheel scale 2.5: 68.4 * 2.5 = 171
    launch_between(with_ring(None, None, 2.5, 0.15), 1.0, 170.0, 172.0);
    // ring 100..400 (depth 300): 100 + 0.15 * 300 = 145
    launch_between(with_ring(Some(100.0), Some(400.0), 1.0, 0.15), 1.0, 144.0, 146.0);
}

#[test]
fn launch_point_follows_the_display_scale() {
    // 68.4 logical px at 2x = 136.8 physical px
    launch_between(with_ring(None, None, 1.0, 0.15), 2.0, 136.0, 137.5);
    // wheel scale and display scale multiply: 68.4 * 1.5 * 1.5 = 153.9
    launch_between(with_ring(None, None, 1.5, 0.15), 1.5, 153.0, 154.5);
}

#[test]
fn launch_at_moves_the_point_across_the_ring() {
    // 0.5: 54 + 48 = 102
    launch_between(with_ring(None, None, 1.0, 0.5), 1.0, 101.0, 103.0);
    // 1.0: the outer edge, 150
    launch_between(with_ring(None, None, 1.0, 1.0), 1.0, 149.0, 151.0);
}

#[test]
fn the_dead_zone_wins_when_it_reaches_past_the_launch_point() {
    let mut cfg = with_ring(None, None, 1.0, 0.0); // launch point = inner edge, 54
    cfg.tuning.dead_zone = 100.0;
    each_caps(|caps| {
        let mut s = Sim::with_config(caps, cfg.clone(), 1.0);
        open_sticky(&mut s);
        let fx = s.aim(0.0, 90.0);
        assert!(Sim::runs(&fx).is_empty());
        assert_eq!(s.state.hot(), None, "inside the dead zone nothing is hot");
        let fx = s.aim(0.0, 101.0);
        assert_eq!(Sim::runs(&fx), vec!["s0.exe".to_owned()]);
    });
}

#[test]
fn in_hold_the_launch_point_opens_a_submenu_and_a_leaf_waits_for_release() {
    // ring 30..90, launch_at 0.5: the point is 60 px
    let cfg = with_ring(Some(30.0), Some(90.0), 1.0, 0.5);
    each_caps(|caps| {
        let mut s = Sim::with_config(caps, cfg.clone(), 1.0);
        if !open_hold(&mut s) {
            return;
        }
        s.aim(90.0, 70.0); // slot 2 is the submenu `more`; 70 px is beyond 60
        assert_eq!(s.state.depth(), 1);
    });
    each_caps(|caps| {
        let mut s = Sim::with_config(caps, cfg.clone(), 1.0);
        if !open_hold(&mut s) {
            return;
        }
        s.aim(90.0, 55.0);
        assert_eq!(s.state.depth(), 0, "not yet at the launch point");
        let fx = s.aim(0.0, 100.0); // a leaf far past the point: only release launches
        assert!(Sim::runs(&fx).is_empty());
        let fx = s.release("main");
        assert_eq!(Sim::runs(&fx), vec!["s0.exe".to_owned()]);
    });
}

#[test]
fn select_effect_order_disarm_then_timer_then_action() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let fx = s.aim(0.0, 80.0);
        let disarm = index_of(&fx, |e| matches!(e, Effect::Hook(HookCmd::Disarm)));
        let timer = index_of(&fx, |e| matches!(e, Effect::SetTimer(_)));
        let run = index_of(&fx, |e| matches!(e, Effect::Run(_)));
        assert!(disarm < timer && timer < run);
        assert!(s.state.hook_mode().is_none());
    });
}

#[test]
fn refused_select_waits_for_dead_zone_reentry() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let fx = s.aim(135.0, 80.0);
        assert_eq!(toasts_with(&fx, "no variant"), 1);
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        // A different slot, but the pointer never went back to the dead zone: nothing fires.
        let fx = s.aim(0.0, 90.0);
        assert!(Sim::runs(&fx).is_empty());
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        s.aim(0.0, 5.0);
        let fx = s.aim(0.0, 90.0);
        assert_eq!(Sim::runs(&fx), vec!["s0.exe".to_owned()]);
    });
}

#[test]
fn direction_is_measured_from_origin_not_screen() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        s.cursor = Point::new(400.0, 300.0);
        s.tap("main");
        // The same relative movement gives the same slot wherever the menu opened.
        s.aim(180.0, 40.0);
        assert_eq!(s.state.hot(), Some(4));
        let o = s.state.origin();
        if caps.cursor_position {
            assert!((o.x - 400.0).abs() < 0.01 && (o.y - 300.0).abs() < 0.01);
        }
    });
}

#[test]
fn placement_clamped_to_work_area_and_scaled_by_dpi() {
    each_caps(|caps| {
        let mut s = Sim::with_config(caps, std_config(), 2.0);
        s.cursor = Point::new(5.0, 5.0);
        let fx = s.press("main");
        let Some(Effect::Overlay(OverlayCmd::Show(p))) = fx
            .iter()
            .find(|e| matches!(e, Effect::Overlay(OverlayCmd::Show(_))))
        else {
            panic!("no show")
        };
        assert!((p.radius - 340.0).abs() < 0.01, "170 logical x 2.0");
        if caps.cursor_position {
            assert_eq!(p.centre, Point::new(340.0, 340.0));
        } else {
            assert_eq!(
                p.centre,
                Point::new(960.0, 540.0),
                "monitor centre without cursor"
            );
        }
        assert_eq!(s.state.pointer(), p.centre);
    });
}

#[test]
fn distances_scale_with_dpi() {
    each_caps(|caps| {
        let mut s = Sim::with_config(caps, std_config(), 2.0);
        s.tap("main");
        s.aim(0.0, 49.0);
        assert_eq!(s.state.hot(), None, "dead zone is 25 logical = 50 physical");
        s.aim(0.0, 51.0);
        assert_eq!(s.state.hot(), Some(0));
        // launch point 68.4 logical = 136.8 physical
        let fx = s.aim(0.0, 135.0);
        assert!(Sim::runs(&fx).is_empty());
        let fx = s.aim(0.0, 138.0);
        assert_eq!(Sim::runs(&fx).len(), 1);
    });
}

#[test]
fn weights_and_start_angle_decide_the_slot() {
    each_caps(|caps| {
        let mut cfg = std_config();
        let m = cfg.menus.get_mut("main").unwrap();
        m.start_angle = 90.0;
        m.slots[0].weight = 2.0; // first slot is twice as wide
        let mut s = Sim::with_config(caps, cfg, 1.0);
        s.tap("main");
        // 9 weight units over 360 degrees: slot 0 is 80 degrees wide, centred on 90.
        s.aim(90.0, 40.0);
        assert_eq!(s.state.hot(), Some(0));
        s.aim(125.0, 40.0);
        assert_eq!(s.state.hot(), Some(0));
        s.aim(135.0, 40.0);
        assert_eq!(s.state.hot(), Some(1));
        s.aim(0.0, 40.0);
        assert_ne!(s.state.hot(), Some(0));
    });
}

#[test]
fn present_only_when_the_view_changes() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let fx = s.aim(0.0, 40.0);
        assert_eq!(
            fx.iter()
                .filter(|e| matches!(e, Effect::Present(_)))
                .count(),
            1
        );
        let fx = s.pointer(0.0, 0.0);
        assert!(Sim::last_present(&fx).is_none(), "no change, no frame");
    });
}

// ---- nested levels ----

#[test]
fn marking_push_resets_origin_and_blocks_for_settle() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let fx = s.aim(90.0, 70.0);
        assert_eq!(s.state.depth(), 1);
        assert!(Sim::has_show(&fx));
        let v = Sim::last_present(&fx).unwrap();
        assert_eq!(v.dynamic.trail.len(), 1);
        assert_eq!(
            s.state.origin(),
            s.state.pointer(),
            "origin = pointer after the push"
        );
        assert_eq!(s.state.hook_mode(), Some(STICKY_DEEP));
        // Settle: the quick continuation is ignored ...
        let fx = s.aim(0.0, 80.0);
        assert!(Sim::runs(&fx).is_empty());
        // ... and after settle_ms the next movement launches.
        s.advance(80);
        let fx = s.aim(0.0, 85.0);
        assert_eq!(Sim::runs(&fx), vec!["sub0.exe".to_owned()]);
    });
}

#[test]
fn settle_zero_lets_experts_go_deep_at_once() {
    each_caps(|caps| {
        let mut cfg = std_config();
        cfg.tuning.settle_ms = 0;
        let mut s = Sim::with_config(caps, cfg, 1.0);
        s.tap("main");
        s.aim(90.0, 70.0);
        assert_eq!(s.state.depth(), 1);
        s.aim(180.0, 80.0); // sub2 is a submenu again
        assert_eq!(s.state.depth(), 2);
    });
}

#[test]
fn hold_crossing_the_launch_point_opens_submenu() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        if !open_hold(&mut s) {
            return;
        }
        s.aim(90.0, 70.0);
        assert_eq!(s.state.depth(), 1);
        assert_eq!(s.state.mode(), MenuMode::Hold, "still held");
        assert!(s.state.hook_mode().is_none());
        // Hold on a leaf past the launch point does not launch: only release does.
        s.advance(100);
        s.aim(0.0, 90.0);
        assert_eq!(s.state.mode(), MenuMode::Hold);
        let fx = s.release("main");
        assert_eq!(Sim::runs(&fx), vec!["sub0.exe".to_owned()]);
    });
}

#[test]
fn depth_is_capped_at_three_levels() {
    each_caps(|caps| {
        let mut cfg = std_config();
        cfg.tuning.settle_ms = 0;
        // Make `deep0` a submenu: that would be the 4th level and must come out dim.
        let m = cfg.menus.get_mut("main").unwrap();
        let haven_api::ActionSpec::Submenu { items } = m.slots[2].action.as_mut().unwrap() else {
            panic!()
        };
        let haven_api::ActionSpec::Submenu { items: deep } = items[2].action.as_mut().unwrap()
        else {
            panic!()
        };
        deep[0] = slot(
            "toodeep",
            haven_api::ActionSpec::Submenu {
                items: (0..4)
                    .map(|i| slot(&format!("x{i}"), run("x.exe")))
                    .collect(),
            },
        );
        let mut s = Sim::with_config(caps, cfg, 1.0);
        s.tap("main");
        s.aim(90.0, 70.0);
        s.aim(180.0, 70.0);
        assert_eq!(s.state.depth(), 2);
        let v = s.view();
        let slot0 = &v.menu.as_ref().unwrap().slots[0];
        assert!(slot0.dim.is_some(), "the 4th level is dim, not hidden");
        let fx = s.aim(0.0, 80.0);
        assert_eq!(s.state.depth(), 2);
        assert_eq!(toasts_with(&fx, "nest"), 1);
    });
}

#[test]
fn backspace_pops_a_level_and_is_ignored_at_depth_zero() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        s.key(KeyName::Backspace);
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        assert_eq!(s.state.depth(), 0);
        s.aim(90.0, 70.0);
        assert_eq!(s.state.depth(), 1);
        let fx = s.key(KeyName::Backspace);
        assert_eq!(s.state.depth(), 0);
        assert_eq!(Sim::hook_cmds(&fx), vec![HookCmd::SetMode(STICKY)]);
        assert_eq!(s.state.pointer(), s.state.origin());
        // After the pop, the settle window protects the parent from an accidental launch.
        let fx = s.aim(0.0, 90.0);
        assert!(Sim::runs(&fx).is_empty());
    });
}

// ---- hotkey while open ----

#[test]
fn hotkey_again_closes_sticky() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let fx = s.press("main");
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert!(Sim::has_hide(&fx));
        assert_eq!(Sim::hook_cmds(&fx), vec![HookCmd::Disarm]);
    });
}

#[test]
fn same_hotkey_ignore_setting() {
    each_caps(|caps| {
        let mut cfg = std_config();
        cfg.tuning.same_hotkey = SameHotkey::Ignore;
        let mut s = Sim::with_config(caps, cfg, 1.0);
        s.tap("main");
        s.press("main");
        assert_eq!(s.state.mode(), MenuMode::Sticky);
    });
}

#[test]
fn hotkey_again_closes_search_too() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        s.text("a");
        assert_eq!(s.state.mode(), MenuMode::Search);
        s.press("main");
        assert_eq!(s.state.mode(), MenuMode::Closed);
    });
}

#[test]
fn closing_ignores_hotkeys() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        s.aim(0.0, 80.0);
        assert_eq!(s.state.mode(), MenuMode::Closing);
        let fx = s.press("main");
        assert!(!Sim::has_show(&fx));
        assert_eq!(s.state.mode(), MenuMode::Closing);
        let fx = s.press("other");
        assert_eq!(s.state.mode(), MenuMode::Closing);
        assert!(!Sim::has_show(&fx));
    });
}

#[test]
fn other_menu_hotkey_switches_menus() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let fx = s.press("other");
        assert!(Sim::has_hide(&fx), "the first menu is closed");
        assert!(Sim::has_show(&fx), "and the other one opens");
        assert_eq!(s.state.open_menu_id().map(|m| m.as_str()), Some("other"));
    });
}

#[test]
fn cli_open_toggles() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        let fx = s.command(CliCommand::Open {
            menu: "main".into(),
        });
        assert!(Sim::has_show(&fx));
        assert_eq!(
            s.state.mode(),
            MenuMode::Sticky,
            "a command has no key to hold"
        );
        s.command(CliCommand::Open {
            menu: "main".into(),
        });
        assert_eq!(s.state.mode(), MenuMode::Closed);
        s.command(CliCommand::Open {
            menu: "main".into(),
        });
        s.command(CliCommand::Close);
        assert_eq!(s.state.mode(), MenuMode::Closed);
    });
}

// ---- keys ----

#[test]
fn esc_closes_everything_in_sticky() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        s.aim(90.0, 70.0);
        assert_eq!(s.state.depth(), 1);
        let fx = s.key(KeyName::Esc);
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert!(Sim::has_hide(&fx));
    });
}

#[test]
fn typing_in_sticky_opens_search_and_keeps_first_letter() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let fx = s.text("v");
        assert_eq!(s.state.mode(), MenuMode::Search);
        assert_eq!(
            Sim::hook_cmds(&fx),
            vec![HookCmd::SetMode(FilterMode::Search)]
        );
        let v = Sim::last_present(&fx).unwrap();
        assert_eq!(v.dynamic.mode, ViewMode::Search);
        assert_eq!(v.dynamic.search.unwrap().query, "v");
        s.text("s");
        assert_eq!(s.view().dynamic.search.unwrap().query, "vs");
        // The pointer is ignored while searching.
        let fx = s.aim(0.0, 90.0);
        assert!(Sim::runs(&fx).is_empty());
        assert_eq!(s.state.mode(), MenuMode::Search);
    });
}

#[test]
fn quick_key_is_gone_a_letter_starts_the_search() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let fx = s.text("Q");
        assert!(Sim::runs(&fx).is_empty(), "no slot is chosen by a letter");
        assert_eq!(s.state.mode(), MenuMode::Search);
    });
}

#[test]
fn keys_in_closed_and_closing_do_nothing() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        assert!(s.text("a").is_empty());
        open_sticky(&mut s);
        s.aim(0.0, 80.0);
        let fx = s.text("a");
        assert!(Sim::runs(&fx).is_empty());
        assert_eq!(s.state.mode(), MenuMode::Closing);
    });
}

// ---- environment ----

#[test]
fn environment_events_cancel_an_open_menu() {
    each_caps(|caps| {
        let other_fg = ForegroundInfo {
            exe: "x.exe".into(),
            window: 99,
            ..ForegroundInfo::default()
        };
        let events: Vec<(&str, EnvEvent)> = vec![
            ("lock", EnvEvent::SessionLock),
            ("desktop", EnvEvent::DesktopSwitch),
            ("display", EnvEvent::DisplayChanged(vec![std_monitor(1.5)])),
            ("foreground", EnvEvent::ForegroundChanged(other_fg)),
        ];
        for (name, ev) in events {
            let mut s = Sim::new(caps);
            open_sticky(&mut s);
            // past the time in which a wheel takes a front window change for a late notice
            s.advance(600);
            let fx = s.env(ev);
            let passive = caps.key_capture == KeyCaptureMode::Passive;
            let expect_closed = name != "foreground" || passive;
            assert_eq!(s.state.mode() == MenuMode::Closed, expect_closed, "{name}");
            if expect_closed {
                assert!(Sim::has_hide(&fx), "{name}");
                assert_eq!(Sim::hook_cmds(&fx), vec![HookCmd::Disarm], "{name}");
            }
        }
    });
}

#[test]
fn environment_event_in_hold_cancels_too() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        if !open_hold(&mut s) {
            return;
        }
        s.env(EnvEvent::SessionLock);
        assert_eq!(s.state.mode(), MenuMode::Closed);
        let fx = s.release("main");
        assert!(fx.is_empty(), "the late release changes nothing");
    });
}

#[test]
fn focus_lost_cancels_only_takes_focus_backends() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        s.focus_lost();
        let closed = s.state.mode() == MenuMode::Closed;
        assert_eq!(closed, caps.key_capture == KeyCaptureMode::TakesFocus);
    });
}

#[test]
fn max_open_failsafe_closes_a_forgotten_menu() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        s.advance(100_000);
        s.pointer(1.0, 0.0); // input resets the idle clock
        s.advance(100_000);
        assert_eq!(s.state.mode(), MenuMode::Sticky, "100 s idle only");
        let fx = s.advance(20_001);
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert!(Sim::has_hide(&fx));
        assert_eq!(s.pending_timers(), 0);
    });
}

#[test]
fn thread_death_cancels_and_marks_tray_degraded() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let at = s.stamp();
        let fx = s.send(Msg::Platform(haven_api::PlatformEvent::ThreadDied {
            name: "hook".into(),
            at,
        }));
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::Tray(t) if t.level == haven_api::TrayLevel::Degraded))
        );
    });
}

// ---- blind, elevated, fullscreen ----

#[test]
fn blind_mode_is_hold_only_with_raw_pointer_and_no_window() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        s.set_foreground(fullscreen(FullscreenKind::Exclusive));
        let fx = s.press("main");
        if !caps.hotkey_release {
            assert_eq!(
                s.state.mode(),
                MenuMode::Closed,
                "blind needs a release to be usable"
            );
            return;
        }
        assert_eq!(s.state.mode(), MenuMode::Hold);
        assert!(s.state.is_blind());
        assert!(!Sim::has_show(&fx), "no overlay window");
        assert!(Sim::last_present(&fx).is_none(), "no frame");
        let raw = if caps.raw_input_available() {
            PointerMode::Raw
        } else {
            PointerMode::Cursor
        };
        assert_eq!(Sim::pointer_cmds(&fx), vec![PointerCmd::Start(raw)]);
        let fx = s.aim(0.0, 40.0);
        assert!(Sim::last_present(&fx).is_none());
        assert_eq!(s.state.hot(), Some(0));
        let fx = s.release("main");
        assert_eq!(Sim::runs(&fx), vec!["s0.exe".to_owned()]);
        assert_eq!(
            s.state.mode(),
            MenuMode::Closed,
            "no flash without a window"
        );
        assert!(!Sim::has_hide(&fx));
        assert!(Sim::hook_cmds(&s.all).is_empty(), "the hook is never armed");
    });
}

#[test]
fn blind_tap_is_cancel_and_nothing_is_toasted() {
    each_caps(|caps| {
        if !caps.hotkey_release {
            return;
        }
        let mut s = Sim::new(caps);
        s.set_foreground(fullscreen(FullscreenKind::Exclusive));
        s.press("main");
        s.advance(50);
        let fx = s.release("main");
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert!(Sim::toasts(&fx).is_empty());
        // A dim slot in blind mode: log only, then cancel.
        s.press("main");
        s.aim(135.0, 40.0);
        s.advance(400);
        let fx = s.release("main");
        assert!(Sim::toasts(&fx).is_empty(), "no toast without a window");
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::Log(l) if l.level == LogLevel::Info))
        );
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert!(Sim::hook_cmds(&s.all).is_empty());
    });
}

#[test]
fn exclusive_show_opt_in_opens_the_normal_menu() {
    each_caps(|caps| {
        let mut cfg = std_config();
        cfg.apps.insert(
            "game.exe".into(),
            AppRule {
                exclusive: Some(haven_api::ExclusiveMode::Show),
                ..AppRule::default()
            },
        );
        let mut s = Sim::with_config(caps, cfg, 1.0);
        s.set_foreground(fullscreen(FullscreenKind::Exclusive));
        let fx = s.press("main");
        assert!(Sim::has_show(&fx));
        assert!(!s.state.is_blind());
    });
}

#[test]
fn fullscreen_window_takes_typing_by_default() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        s.set_foreground(fullscreen(FullscreenKind::Borderless));
        let fx = s.press("main");
        assert!(Sim::has_show(&fx), "borderless shows the menu");
        assert_eq!(Sim::pointer_cmds(&fx).len(), 1);
        if caps.raw_input_available() {
            assert_eq!(
                Sim::pointer_cmds(&fx),
                vec![PointerCmd::Start(PointerMode::Raw)]
            );
        }
        if s.state.mode() == MenuMode::Hold {
            s.release("main");
        }
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        assert_eq!(s.state.hook_mode(), Some(STICKY), "the menu owns the keys");
        s.text("a");
        assert_eq!(s.state.mode(), MenuMode::Search);
        s.key(KeyName::Esc);
        assert_eq!(s.state.mode(), MenuMode::Closed);
    });
}

#[test]
fn typing_off_still_closes_the_wheel_by_esc() {
    each_caps(|caps| {
        let mut cfg = std_config();
        cfg.apps.insert(
            "GAME.exe".into(),
            AppRule {
                typing: Some(TypingMode::Off),
                ..AppRule::default()
            },
        );
        let mut s = Sim::with_config(caps, cfg, 1.0);
        s.set_foreground(fullscreen(FullscreenKind::Borderless));
        s.tap("main");
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        assert_eq!(s.state.hook_mode(), Some(FilterMode::EscOnly));
        s.text("a");
        assert_eq!(s.state.mode(), MenuMode::Sticky, "no type-to-search here");
        s.key(KeyName::Esc);
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert_eq!(s.state.hook_mode(), None);
    });
}

#[test]
fn pointer_rule_per_app_selects_raw() {
    each_caps(|caps| {
        let mut cfg = std_config();
        cfg.apps.insert(
            "notepad.exe".into(),
            AppRule {
                pointer: Some(PointerMode::Raw),
                ..AppRule::default()
            },
        );
        let mut s = Sim::with_config(caps, cfg, 1.0);
        let fx = s.press("main");
        assert_eq!(
            Sim::pointer_cmds(&fx),
            vec![PointerCmd::Start(PointerMode::Raw)]
        );
        s.state.set_raw_scale(2.0);
        s.pointer(10.0, 0.0);
        assert_eq!(s.state.pointer().x, 980.0, "raw counts are scaled");
    });
}

#[test]
fn elevated_foreground_is_tap_mode_and_refuses_keys_and_text() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        s.set_foreground(ForegroundInfo {
            exe: "admin.exe".into(),
            window: 5,
            elevated: true,
            ..ForegroundInfo::default()
        });
        let fx = s.press("main");
        assert_eq!(s.state.mode(), MenuMode::Sticky, "no release is trusted");
        assert!(Sim::hook_cmds(&fx).is_empty(), "no hook, no typing");
        s.text("a");
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        // keys slot at 225 degrees
        let fx = s.aim(225.0, 80.0);
        assert_eq!(toasts_with(&fx, "cannot act on admin window"), 1);
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Inject(_))));
        // text slot at 270 degrees: refused as well (new entry after re-arm)
        s.aim(270.0, 5.0);
        let fx = s.aim(270.0, 80.0);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Inject(_))));
        // A run slot still works.
        s.aim(0.0, 5.0);
        let fx = s.aim(0.0, 80.0);
        assert_eq!(Sim::runs(&fx), vec!["s0.exe".to_owned()]);
    });
}

// ---- actions ----

#[test]
fn keys_and_text_are_injected_after_disarm() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let fx = s.aim(225.0, 80.0);
        let disarm = index_of(&fx, |e| matches!(e, Effect::Hook(HookCmd::Disarm)));
        let inject = index_of(
            &fx,
            |e| matches!(e, Effect::Inject(i) if i.payload == haven_api::Inject::Keys("Ctrl+Shift+T".into())),
        );
        assert!(disarm < inject);
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let fx = s.aim(270.0, 80.0);
        assert!(fx.iter().any(
            |e| matches!(e, Effect::Inject(i) if i.payload == haven_api::Inject::Text("hello".into()))
        ));
    });
}

#[test]
fn plugin_action_needing_selection_reads_it_first() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        selection_discovered(&mut s);
        s.plugin_fact("demo", haven_core::PluginFact::Prestart);
        s.plugin_ready("demo");
        open_sticky(&mut s);
        let fx = s.aim(180.0, 80.0); // slot 4 = plugin
        let disarm = index_of(&fx, |e| matches!(e, Effect::Hook(HookCmd::Disarm)));
        let read = index_of(&fx, |e| matches!(e, Effect::ReadSelection(_)));
        assert!(disarm < read);
        assert!(
            Sim::calls(&fx, "demo").is_empty(),
            "invoke waits for the text"
        );
        let Some(Effect::ReadSelection(req)) =
            fx.iter().find(|e| matches!(e, Effect::ReadSelection(_)))
        else {
            panic!()
        };
        let fx = s.selection_done(*req, "picked text");
        let calls = Sim::calls(&fx, "demo");
        assert_eq!(calls.len(), 1);
        match &calls[0].1 {
            haven_core::PluginCall::Invoke {
                action, selection, ..
            } => {
                assert_eq!(action, "act");
                assert_eq!(selection.as_deref(), Some("picked text"));
            }
            other => panic!("{other:?}"),
        }
    });
}

#[test]
fn run_placeholder_selection_is_expanded_per_argument() {
    each_caps(|caps| {
        let mut cfg = std_config();
        let m = cfg.menus.get_mut("main").unwrap();
        let haven_api::ActionSpec::Run(mut ra) = run("grep.exe") else {
            unreachable!()
        };
        ra.args = vec!["--find".into(), "{selection}".into()];
        m.slots[0].action = Some(haven_api::ActionSpec::Run(ra));
        let mut s = Sim::with_config(caps, cfg, 1.0);
        open_sticky(&mut s);
        let fx = s.aim(0.0, 80.0);
        let Some(Effect::ReadSelection(req)) =
            fx.iter().find(|e| matches!(e, Effect::ReadSelection(_)))
        else {
            panic!()
        };
        let fx = s.selection_done(*req, "a b");
        let run = fx
            .iter()
            .find_map(|e| {
                if let Effect::Run(r) = e {
                    Some(r.clone())
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(run.args, vec!["--find".to_owned(), "a b".to_owned()]);
        assert_eq!(
            run.env.get("HAVEN_SELECTION").map(String::as_str),
            Some("a b")
        );
    });
}

#[test]
fn selection_without_capability_is_refused() {
    let caps = Capabilities {
        selection: false,
        ..Capabilities::default()
    };
    let mut s = Sim::new(caps);
    selection_discovered(&mut s);
    s.tap("main");
    let fx = s.aim(180.0, 80.0);
    assert_eq!(toasts_with(&fx, "selection"), 1);
    assert_eq!(s.state.mode(), MenuMode::Sticky);
}

#[test]
fn builtin_actions_become_effects() {
    each_caps(|caps| {
        use haven_api::Builtin;
        let mut cfg = std_config();
        let m = cfg.menus.get_mut("main").unwrap();
        m.slots[0].action = Some(builtin(Builtin::Reload, None));
        let mut s = Sim::with_config(caps, cfg, 1.0);
        open_sticky(&mut s);
        let fx = s.aim(0.0, 80.0);
        assert_eq!(Sim::builtins(&fx), vec![Builtin::Reload]);
    });
}

#[test]
fn builtin_back_pops_and_builtin_search_opens_scoped_search() {
    each_caps(|caps| {
        use haven_api::Builtin;
        let mut cfg = std_config();
        cfg.tuning.settle_ms = 0;
        let m = cfg.menus.get_mut("main").unwrap();
        let haven_api::ActionSpec::Submenu { items } = m.slots[2].action.as_mut().unwrap() else {
            panic!()
        };
        items[0].action = Some(builtin(Builtin::Back, None));
        m.slots[0].action = Some(builtin(Builtin::Search, Some("demo")));
        let mut s = Sim::with_config(caps, cfg, 1.0);
        s.tap("main");
        s.aim(90.0, 70.0);
        assert_eq!(s.state.depth(), 1);
        s.aim(0.0, 80.0);
        assert_eq!(s.state.depth(), 0);
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        s.aim(0.0, 5.0);
        s.aim(0.0, 80.0);
        assert_eq!(s.state.mode(), MenuMode::Search);
        assert_eq!(
            s.view().dynamic.search.unwrap().scope.as_deref(),
            Some("demo")
        );
    });
}

// ---- config ----

#[test]
fn config_reload_is_deferred_while_open() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let mut next = std_config();
        next.menus.get_mut("main").unwrap().slots.truncate(5);
        let fx = s.send(Msg::Config(Ok(std::sync::Arc::new(next))));
        assert!(!fx.iter().any(|e| matches!(e, Effect::SetHotkeys(_))));
        assert!(s.state.reload_pending());
        assert_eq!(
            s.view().menu.unwrap().slots.len(),
            8,
            "the open menu is unchanged"
        );
        let fx = s.press("main");
        assert_eq!(s.state.mode(), MenuMode::Closed);
        assert!(
            fx.iter().any(|e| matches!(e, Effect::SetHotkeys(_))),
            "applied at close"
        );
        assert!(!s.state.reload_pending());
        s.tap("main");
        assert_eq!(s.view().menu.unwrap().slots.len(), 5);
    });
}

#[test]
fn rejected_config_keeps_the_last_good_one_and_toasts() {
    let mut s = Sim::new(Capabilities::default());
    let issue = haven_api::Issue::error(
        haven_api::IssueKind::Syntax,
        haven_api::Scope::File,
        "",
        "expected `=`",
    );
    let fx = s.send(Msg::Config(Err(vec![issue])));
    assert_eq!(Sim::toasts(&fx).len(), 1);
    assert_eq!(Sim::toasts(&fx)[0].kind, ToastKind::Warning);
    s.tap("main");
    assert_eq!(
        s.state.mode(),
        MenuMode::Sticky,
        "the old config still works"
    );
}

#[test]
fn failures_become_deduped_toasts() {
    let mut s = Sim::new(Capabilities::default());
    s.tap("main");
    let at = s.stamp();
    let f = haven_api::Failure {
        source: haven_api::Component::Launcher,
        kind: "spawn".into(),
        detail: "not found".into(),
        at,
        origin: None,
    };
    let fx = s.send(Msg::Platform(haven_api::PlatformEvent::Failed(f.clone())));
    assert_eq!(Sim::toasts(&fx).len(), 1);
    let fx = s.send(Msg::Platform(haven_api::PlatformEvent::Failed(f)));
    assert!(Sim::toasts(&fx).is_empty());
}

#[test]
fn tray_commands_map_to_builtins() {
    let mut s = Sim::new(Capabilities::default());
    let at = s.stamp();
    let fx = s.send(Msg::Platform(haven_api::PlatformEvent::Tray {
        command: haven_api::TrayCommand::Quit,
        at,
    }));
    assert_eq!(Sim::builtins(&fx), vec![haven_api::Builtin::Quit]);
    let at = s.stamp();
    let fx = s.send(Msg::Platform(haven_api::PlatformEvent::Tray {
        command: haven_api::TrayCommand::ShowLog,
        at,
    }));
    assert_eq!(Sim::builtins(&fx), vec![haven_api::Builtin::ShowLog]);
}

#[test]
fn update_is_deterministic() {
    let run_once = || {
        let mut s = Sim::new(Capabilities::default());
        s.tap("main");
        s.aim(45.0, 40.0);
        (s.view(), s.all.len())
    };
    assert_eq!(run_once(), run_once());
}

#[test]
fn plugin_slot_dim_follows_plugin_state() {
    use haven_api::DimKind;
    let mut s = Sim::new(Capabilities::default());
    let dim_of = |s: &Sim| s.view().menu.map(|m| m.slots[4].dim.clone());
    s.tap("main");
    // Unknown plugin: dim, never hidden.
    assert_eq!(dim_of(&s).flatten().map(|d| d.kind), Some(DimKind::Failed));
    s.discover("demo", false, false, None);
    assert_eq!(dim_of(&s).flatten().map(|d| d.kind), Some(DimKind::Pending));
    s.plugin_fact("demo", haven_core::PluginFact::Prestart);
    s.plugin_ready("demo");
    assert_eq!(dim_of(&s), Some(None));
    let _ = plugin_action("demo", "act");
}

#[test]
fn a_failed_action_says_which_slot_and_keeps_the_full_text_apart() {
    each_caps(|caps| {
        let mut s = Sim::new(caps);
        open_sticky(&mut s);
        let centre = s.state.origin();
        s.aim(0.0, 80.0);
        assert_eq!(s.state.mode(), MenuMode::Closing);
        s.advance(500);
        assert_eq!(s.state.mode(), MenuMode::Closed);
        let origin = s.state.last_origin().cloned().expect("the chosen slot");
        assert_eq!((origin.menu.as_str(), origin.slot.as_str()), ("main", "s0"));
        assert_eq!(origin.centre, centre, "where the wheel was");
        assert!(origin.monitor.is_some());
        let at = s.stamp();
        let f = haven_api::Failure {
            source: haven_api::Component::Launcher,
            kind: "launch".into(),
            detail: "s0.exe: spawn: Windows error 2".into(),
            at,
            origin: Some(origin.clone()),
        };
        let fx = s.send(Msg::Platform(haven_api::PlatformEvent::Failed(f)));
        let t = Sim::toasts(&fx);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].kind, ToastKind::Error);
        assert_eq!(t[0].text, "s0: could not start the program");
        assert_eq!(t[0].detail.as_deref(), Some("s0.exe: spawn: Windows error 2"));
        assert_eq!(t[0].origin.as_ref(), Some(&origin));
    });
}

#[test]
fn a_failure_without_a_slot_has_a_short_capitalised_text_and_no_origin() {
    let mut s = Sim::new(Capabilities::default());
    let at = s.stamp();
    let f = haven_api::Failure {
        source: haven_api::Component::Launcher,
        kind: "plugin_spawn".into(),
        detail: "demo: cannot start".into(),
        at,
        origin: None,
    };
    let fx = s.send(Msg::Platform(haven_api::PlatformEvent::Failed(f)));
    let t = Sim::toasts(&fx);
    assert_eq!(t[0].text, "A plugin did not start");
    assert_eq!(t[0].detail.as_deref(), Some("demo: cannot start"));
    assert!(t[0].origin.is_none());
}

#[test]
fn a_chain_goes_on_after_the_program_it_waits_for() {
    use haven_api::ActionSpec;
    each_caps(|caps| {
        let waited = |exe: &str| {
            let ActionSpec::Run(mut r) = run(exe) else {
                unreachable!()
            };
            r.wait = true;
            r.args = vec!["{selection}".into()];
            ActionSpec::Run(r)
        };
        let mut cfg = std_config();
        let inner = ActionSpec::Chain {
            steps: vec![run("one.exe"), waited("two.exe")],
        };
        let outer = ActionSpec::Chain {
            steps: vec![inner, waited("three.exe"), run("four.exe"), waited("last.exe")],
        };
        cfg.menus.get_mut("main").unwrap().slots[0].action = Some(outer);
        let mut s = Sim::with_config(caps, cfg, 1.0);
        open_sticky(&mut s);
        let fx = s.aim(0.0, 80.0);
        let read = fx.iter().find_map(|e| match e {
            Effect::ReadSelection(r) => Some(*r),
            _ => None,
        });
        let ended = |s: &mut Sim, fx: &[Effect], started: bool| {
            let request = fx.iter().find_map(|e| match e {
                Effect::RunAndWait(w) => {
                    assert_eq!(w.action.args, ["picked"]);
                    Some(w.request)
                }
                _ => None,
            });
            let at = s.stamp();
            s.send(Msg::RunEnded(haven_core::RunEnded {
                request: request.unwrap(),
                started,
                at,
            }))
        };
        let fx = s.selection_done(read.unwrap(), "picked");
        assert_eq!(Sim::runs(&fx), ["one.exe", "two.exe"]);
        let next = ended(&mut s, &fx, true);
        assert_eq!(Sim::runs(&next), ["three.exe"]);
        assert!(ended(&mut s, &fx, true).is_empty(), "an end counts once");
        let after = ended(&mut s, &next, true);
        assert_eq!(Sim::runs(&after), ["four.exe", "last.exe"]);
        assert!(
            !after.iter().any(|e| matches!(e, Effect::RunAndWait(..))),
            "nothing waits for the last step"
        );
    });
}

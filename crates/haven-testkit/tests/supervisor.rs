#![allow(clippy::assert_is_empty, clippy::redundant_closure_for_method_calls)]

//! Plugin supervisor scenarios (design 6.4) on the scripted clock: lazy start, backoff, the
//! crash limit, deadlines, queued invokes, dim slots and the tray.

use haven_api::{
    Capabilities, DimKind, PluginEntry, PluginId, RequestId, ToastKind, TrayCommand, TrayLevel,
};
use haven_core::{
    Effect, MenuMode, Msg, PluginCall, PluginEffectPlaceholder as Fx, PluginDeadlines, PluginFact, PluginState,
};
use haven_protocol::DeadlineOverrides;
use haven_testkit::{Sim, std_config};

fn id() -> PluginId {
    PluginId::new("demo")
}

fn state(s: &Sim) -> PluginState {
    s.state.plugin_state(&id()).expect("plugin known")
}

fn spawns(fx: &[Effect]) -> Vec<bool> {
    Sim::plugin_effects(fx)
        .into_iter()
        .filter_map(|p| match p {
            Fx::Spawn { restart, .. } => Some(restart),
            _ => None,
        })
        .collect()
}

fn has_kill(fx: &[Effect]) -> bool {
    Sim::plugin_effects(fx)
        .iter()
        .any(|p| matches!(p, Fx::Kill { .. }))
}

fn cancels(fx: &[Effect]) -> Vec<RequestId> {
    Sim::plugin_effects(fx)
        .into_iter()
        .filter_map(|p| match p {
            Fx::Cancel { req, .. } => Some(req),
            _ => None,
        })
        .collect()
}

/// A sim with `demo` discovered, started and ready.
fn ready_sim() -> Sim {
    let mut s = Sim::new(Capabilities::default());
    s.discover("demo", true, false, None);
    s.plugin_fact("demo", PluginFact::Prestart);
    s.plugin_ready("demo");
    assert_eq!(state(&s), PluginState::Ready);
    s
}

/// Selects the `plug` slot (index 4, 180 degrees) of a sticky `main`.
fn select_plug(s: &mut Sim) -> Vec<Effect> {
    s.tap("main");
    s.aim(180.0, 80.0)
}

fn plug_dim(s: &Sim) -> Option<DimKind> {
    s.view()
        .menu
        .and_then(|m| m.slots[4].dim.clone())
        .map(|d| d.kind)
}

#[test]
fn lazy_spawn_on_first_invoke_then_call_when_ready() {
    let mut s = Sim::new(Capabilities::default());
    s.discover("demo", false, false, None);
    assert_eq!(state(&s), PluginState::NotSpawned);
    s.tap("main");
    assert_eq!(
        plug_dim(&s),
        Some(DimKind::Pending),
        "slot shows pending, not hidden"
    );
    let fx = s.aim(180.0, 80.0);
    assert_eq!(spawns(&fx), vec![false], "first start");
    assert_eq!(state(&s), PluginState::Starting);
    assert!(
        Sim::calls(&fx, "demo").is_empty(),
        "the call waits for ready"
    );
    s.advance(120);
    let fx = s.plugin_ready("demo");
    let calls = Sim::calls(&fx, "demo");
    assert_eq!(calls.len(), 1);
    assert!(matches!(&calls[0].1, PluginCall::Invoke { action, .. } if action == "act"));
    assert_eq!(state(&s), PluginState::Ready);
}

#[test]
fn prestart_spawns_without_use() {
    let mut s = Sim::new(Capabilities::default());
    s.discover("demo", true, false, None);
    assert_eq!(
        state(&s),
        PluginState::NotSpawned,
        "waits for the app's delay"
    );
    let fx = s.plugin_fact("demo", PluginFact::Prestart);
    assert_eq!(spawns(&fx), vec![false]);
}

#[test]
fn invoke_waits_for_ready_up_to_deadline_then_toast_never_retried() {
    let mut s = Sim::new(Capabilities::default());
    s.discover("demo", false, false, None);
    select_plug(&mut s);
    s.advance(9_999);
    let fx = s.advance(1);
    let toasts = Sim::toasts(&fx);
    assert_eq!(toasts.len(), 1);
    assert!(toasts[0].text.contains("did not become ready"));
    // The plugin comes up late: the dropped invoke is not sent.
    let fx = s.plugin_ready("demo");
    assert!(Sim::calls(&fx, "demo").is_empty());
}

#[test]
fn backoff_is_0_250_1000_3000_then_the_fifth_crash_fails() {
    let mut s = ready_sim();
    // Crash 1: restart at once.
    let fx = s.plugin_exit("demo");
    assert_eq!(state(&s), PluginState::Restarting(1));
    assert_eq!(spawns(&fx), vec![true]);
    // Crash 2 (the restart died during initialize): 250 ms.
    let fx = s.plugin_exit("demo");
    assert_eq!(state(&s), PluginState::Restarting(2));
    assert!(spawns(&fx).is_empty());
    assert!(spawns(&s.advance(249)).is_empty());
    assert_eq!(spawns(&s.advance(1)), vec![true]);
    // Crash 3: 1 s.
    s.plugin_exit("demo");
    assert_eq!(state(&s), PluginState::Restarting(3));
    assert!(spawns(&s.advance(999)).is_empty());
    assert_eq!(spawns(&s.advance(1)), vec![true]);
    // Crash 4: 3 s.
    s.plugin_exit("demo");
    assert!(spawns(&s.advance(2_999)).is_empty());
    assert_eq!(spawns(&s.advance(1)), vec![true]);
    // Crash 5 within 60 s: failed, nothing is started again.
    let fx = s.plugin_exit("demo");
    assert_eq!(state(&s), PluginState::Failed);
    assert!(spawns(&fx).is_empty());
    assert!(spawns(&s.advance(120_000)).is_empty());
    assert_eq!(s.pending_timers(), 0);
}

#[test]
fn failed_plugin_dims_slots_with_reason_refuses_and_shows_in_the_tray() {
    let mut s = ready_sim();
    let mut tray = Vec::new();
    for _ in 0..4 {
        tray.extend(s.plugin_exit("demo"));
        tray.extend(s.advance(3_000));
    }
    tray.extend(s.plugin_exit("demo"));
    assert_eq!(state(&s), PluginState::Failed);
    let status = tray
        .iter()
        .rev()
        .find_map(|e| {
            if let Effect::Tray(t) = e {
                Some(t.clone())
            } else {
                None
            }
        })
        .expect("tray update");
    assert_eq!(status.level, TrayLevel::Failed);
    assert_eq!(status.restartable, vec![id()]);
    assert!(status.tooltip.contains("demo"));
    s.tap("main");
    let dim = s.view().menu.unwrap().slots[4].dim.clone().unwrap();
    assert_eq!(dim.kind, DimKind::Failed);
    assert!(dim.text.contains("failed"));
    let fx = s.aim(180.0, 80.0);
    assert_eq!(Sim::toasts(&fx).len(), 1);
    assert_eq!(s.state.mode(), MenuMode::Sticky, "refused, the menu stays");
    assert!(Sim::plugin_effects(&fx).is_empty());
}

#[test]
fn reload_gives_a_failed_plugin_a_fresh_start() {
    let mut s = ready_sim();
    for _ in 0..4 {
        s.plugin_exit("demo");
        s.advance(3_000);
    }
    s.plugin_exit("demo");
    assert_eq!(state(&s), PluginState::Failed);
    let at = s.stamp();
    let fx = s.send(Msg::Command {
        command: haven_api::CliCommand::ResetFailedPlugins,
        at,
    });
    assert_eq!(spawns(&fx), vec![true]);
    assert_eq!(state(&s), PluginState::Restarting(0));
    s.plugin_ready("demo");
    assert_eq!(state(&s), PluginState::Ready);
}

#[test]
fn manual_restart_resets_the_counter() {
    let mut s = ready_sim();
    for _ in 0..4 {
        s.plugin_exit("demo");
        s.advance(3_000);
    }
    s.plugin_exit("demo");
    assert_eq!(state(&s), PluginState::Failed);
    let at = s.stamp();
    let fx = s.send(Msg::Platform(haven_api::PlatformEvent::Tray {
        command: TrayCommand::RestartPlugin(id()),
        at,
    }));
    assert_eq!(spawns(&fx), vec![true], "full handshake again");
    assert_eq!(state(&s), PluginState::Restarting(0));
    s.plugin_ready("demo");
    assert_eq!(state(&s), PluginState::Ready);
    // The next crash is crash number 1 again: no delay.
    let fx = s.plugin_exit("demo");
    assert_eq!(state(&s), PluginState::Restarting(1));
    assert_eq!(spawns(&fx), vec![true]);
    let tray = fx.iter().find_map(|e| {
        if let Effect::Tray(t) = e {
            Some(t.clone())
        } else {
            None
        }
    });
    assert_eq!(tray.map(|t| t.level), Some(TrayLevel::Degraded));
}

#[test]
fn ready_for_a_minute_resets_the_counter() {
    let mut s = ready_sim();
    s.plugin_exit("demo");
    s.plugin_exit("demo");
    s.advance(250);
    assert_eq!(state(&s), PluginState::Restarting(2));
    s.plugin_ready("demo");
    s.advance(59_999);
    s.plugin_exit("demo");
    assert_eq!(
        state(&s),
        PluginState::Restarting(3),
        "not stable long enough"
    );
    s.advance(1_000);
    s.plugin_ready("demo");
    s.advance(60_000);
    let fx = s.plugin_exit("demo");
    assert_eq!(state(&s), PluginState::Restarting(1));
    assert_eq!(spawns(&fx), vec![true], "back to a zero delay");
}

#[test]
fn crashes_older_than_a_minute_do_not_count_toward_failed() {
    let mut s = ready_sim();
    for _ in 0..4 {
        s.plugin_exit("demo");
        s.advance(3_000);
        s.plugin_ready("demo");
        s.advance(61_000);
    }
    s.plugin_exit("demo");
    assert!(matches!(state(&s), PluginState::Restarting(_)));
}

#[test]
fn first_start_initialize_timeout_is_not_a_crash() {
    let mut s = Sim::new(Capabilities::default());
    s.discover("demo", true, false, None);
    s.plugin_fact("demo", PluginFact::Prestart);
    assert_eq!(state(&s), PluginState::Starting);
    s.advance(14_999);
    assert_eq!(state(&s), PluginState::Starting);
    let fx = s.advance(1);
    assert!(has_kill(&fx));
    assert_eq!(
        state(&s),
        PluginState::Failed,
        "stays down until a manual restart"
    );
    assert!(spawns(&s.advance(60_000)).is_empty(), "no restart loop");
    // Manual restart: first-start rules again, and the counter is untouched.
    s.plugin_exit("demo");
    let at = s.stamp();
    let fx = s.send(Msg::Platform(haven_api::PlatformEvent::Tray {
        command: TrayCommand::RestartPlugin(id()),
        at,
    }));
    assert_eq!(spawns(&fx), vec![false]);
    s.plugin_ready("demo");
    let fx = s.plugin_exit("demo");
    assert_eq!(state(&s), PluginState::Restarting(1));
    assert_eq!(spawns(&fx), vec![true]);
}

#[test]
fn restart_initialize_timeout_is_a_crash() {
    let mut s = ready_sim();
    s.plugin_exit("demo"); // crash 1, respawned at once
    s.advance(4_999);
    assert_eq!(state(&s), PluginState::Restarting(1));
    let fx = s.advance(1);
    assert!(has_kill(&fx));
    assert_eq!(state(&s), PluginState::Restarting(2));
    // The old process must be gone before the next spawn: the 250 ms backoff alone is not enough.
    assert!(spawns(&s.advance(250)).is_empty());
    let fx = s.plugin_exit("demo");
    assert_eq!(
        spawns(&fx),
        vec![true],
        "spawn once the old process is gone"
    );
}

#[test]
fn in_flight_invoke_is_not_retried_after_a_crash() {
    let mut s = ready_sim();
    let fx = select_plug(&mut s);
    let calls = Sim::calls(&fx, "demo");
    assert_eq!(calls.len(), 1);
    s.advance(200);
    let fx = s.plugin_exit("demo");
    let toasts = Sim::toasts(&fx);
    assert_eq!(toasts.len(), 1);
    assert!(toasts[0].text.contains("not retried"));
    let fx = s.plugin_ready("demo");
    assert!(Sim::calls(&fx, "demo").is_empty(), "never auto-retried");
}

#[test]
fn invoke_deadline_cancels_then_kills_and_counts_a_crash() {
    let mut s = ready_sim();
    let fx = select_plug(&mut s);
    let req = Sim::calls(&fx, "demo")[0].0;
    s.advance(9_999);
    let fx = s.advance(1);
    assert_eq!(cancels(&fx), vec![req]);
    assert!(!has_kill(&fx));
    s.advance(499);
    assert_eq!(state(&s), PluginState::Ready);
    let fx = s.advance(1);
    assert!(has_kill(&fx));
    assert_eq!(state(&s), PluginState::Restarting(1));
    // The restart waits for the old process to exit (or the kill grace).
    assert!(spawns(&fx).is_empty());
    let fx = s.plugin_exit("demo");
    assert_eq!(spawns(&fx), vec![true]);
}

#[test]
fn a_response_clears_the_deadline() {
    let mut s = ready_sim();
    let fx = select_plug(&mut s);
    let req = Sim::calls(&fx, "demo")[0].0;
    s.plugin_fact("demo", PluginFact::Response { req });
    let fx = s.advance(30_000);
    assert!(cancels(&fx).is_empty());
    assert_eq!(state(&s), PluginState::Ready);
}

#[test]
fn an_error_answer_becomes_a_toast() {
    let mut s = ready_sim();
    let fx = select_plug(&mut s);
    let req = Sim::calls(&fx, "demo")[0].0;
    let fx = s.plugin_fact(
        "demo",
        PluginFact::Error {
            req,
            msg: "no network".into(),
        },
    );
    let t = Sim::toasts(&fx);
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].kind, ToastKind::Error);
    assert!(!t[0].text.contains("no network"), "the short text stays short");
    assert!(t[0].detail.as_deref().is_some_and(|d| d.contains("no network")));
    let origin = t[0].origin.as_ref().expect("the slot that asked");
    assert_eq!((origin.menu.as_str(), origin.slot.as_str()), ("main", "plug"));
    assert!(t[0].text.contains(&origin.label));
    assert_eq!(state(&s), PluginState::Ready);
}

#[test]
fn host_timeout_fact_is_handled_like_the_deadline() {
    let mut s = ready_sim();
    let fx = select_plug(&mut s);
    let req = Sim::calls(&fx, "demo")[0].0;
    let fx = s.plugin_fact("demo", PluginFact::Timeout { req });
    assert_eq!(cancels(&fx), vec![req]);
}

#[test]
fn disabled_in_config_dims_and_refuses() {
    let mut cfg = std_config();
    cfg.plugins.entries.insert(
        "demo".into(),
        PluginEntry {
            enabled: false,
            ..PluginEntry::default()
        },
    );
    let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    s.discover("demo", true, false, None);
    assert_eq!(state(&s), PluginState::Disabled);
    s.plugin_fact("demo", PluginFact::Prestart);
    assert_eq!(state(&s), PluginState::Disabled, "never started");
    s.tap("main");
    let dim = s.view().menu.unwrap().slots[4].dim.clone().unwrap();
    assert_eq!(dim.kind, DimKind::Failed);
    assert!(dim.text.contains("disabled"));
    let fx = s.aim(180.0, 80.0);
    assert_eq!(Sim::toasts(&fx).len(), 1);
}

#[test]
fn disabling_a_running_plugin_kills_it_and_enabling_brings_it_back() {
    let mut s = ready_sim();
    let mut cfg = std_config();
    cfg.plugins.entries.insert(
        "demo".into(),
        PluginEntry {
            enabled: false,
            ..PluginEntry::default()
        },
    );
    let fx = s.send(Msg::Config(Ok(std::sync::Arc::new(cfg))));
    assert!(has_kill(&fx));
    assert_eq!(state(&s), PluginState::Disabled);
    s.send(Msg::Config(Ok(std::sync::Arc::new(std_config()))));
    assert_eq!(state(&s), PluginState::NotSpawned);
}

#[test]
fn missing_plugin_is_dim_and_refused() {
    let mut s = Sim::new(Capabilities::default());
    s.tap("main");
    let dim = s.view().menu.unwrap().slots[4].dim.clone().unwrap();
    assert_eq!(dim.kind, DimKind::Failed);
    assert!(dim.text.contains("not installed"));
    let fx = s.aim(180.0, 80.0);
    assert_eq!(Sim::toasts(&fx).len(), 1);
    assert_eq!(s.state.mode(), MenuMode::Sticky);
}

#[test]
fn queued_invokes_all_go_out_on_ready_in_order() {
    let mut s = Sim::new(Capabilities::default());
    s.discover("demo", false, false, None);
    select_plug(&mut s);
    s.advance(500);
    s.tap("main");
    s.aim(180.0, 80.0);
    let fx = s.plugin_ready("demo");
    assert_eq!(Sim::calls(&fx, "demo").len(), 2);
    assert_eq!(spawns(&s.all).len(), 1, "one process for both");
}

#[test]
fn stale_exit_after_a_kill_is_not_a_second_crash() {
    let mut s = ready_sim();
    let fx = select_plug(&mut s);
    assert_eq!(Sim::calls(&fx, "demo").len(), 1);
    s.advance(10_500);
    assert_eq!(state(&s), PluginState::Restarting(1));
    s.plugin_exit("demo"); // the killed process ends: consumed, not counted
    assert_eq!(state(&s), PluginState::Restarting(1));
    s.plugin_ready("demo");
    assert_eq!(state(&s), PluginState::Ready);
}

// ---- manifest [deadlines] ----

fn discover_with(s: &mut Sim, prestart: bool, deadlines: DeadlineOverrides) {
    s.plugin_fact(
        "demo",
        PluginFact::Discovered {
            prestart,
            searchable: true,
            keyword: None,
            selection_actions: Vec::new(),
            deadlines,
            keep_open_on_blur: false,
        },
    );
}

#[test]
fn a_manifest_first_initialize_deadline_is_used() {
    let mut s = Sim::new(Capabilities::default());
    discover_with(
        &mut s,
        true,
        DeadlineOverrides { first_initialize_ms: Some(2_000), ..Default::default() },
    );
    s.plugin_fact("demo", PluginFact::Prestart);
    s.advance(1_999);
    assert_eq!(state(&s), PluginState::Starting);
    assert!(has_kill(&s.advance(1)));
    assert_eq!(state(&s), PluginState::Failed);
}

#[test]
fn a_manifest_restart_initialize_deadline_is_used() {
    let mut s = Sim::new(Capabilities::default());
    discover_with(
        &mut s,
        true,
        DeadlineOverrides { initialize_ms: Some(1_000), ..Default::default() },
    );
    s.plugin_fact("demo", PluginFact::Prestart);
    s.plugin_ready("demo");
    s.plugin_exit("demo");
    s.advance(999);
    assert_eq!(state(&s), PluginState::Restarting(1));
    assert!(has_kill(&s.advance(1)));
}

#[test]
fn a_manifest_invoke_deadline_and_kill_grace_are_used() {
    let mut s = Sim::new(Capabilities::default());
    discover_with(
        &mut s,
        true,
        DeadlineOverrides { invoke_ms: Some(2_000), kill_grace_ms: Some(100), ..Default::default() },
    );
    s.plugin_fact("demo", PluginFact::Prestart);
    s.plugin_ready("demo");
    let fx = select_plug(&mut s);
    let req = Sim::calls(&fx, "demo")[0].0;
    s.advance(1_999);
    let fx = s.advance(1);
    assert_eq!(cancels(&fx), vec![req]);
    s.advance(99);
    assert_eq!(state(&s), PluginState::Ready);
    assert!(has_kill(&s.advance(1)));
}

#[test]
fn a_manifest_invoke_deadline_also_bounds_the_wait_for_ready() {
    let mut s = Sim::new(Capabilities::default());
    discover_with(
        &mut s,
        false,
        DeadlineOverrides { invoke_ms: Some(3_000), ..Default::default() },
    );
    select_plug(&mut s);
    assert!(Sim::toasts(&s.advance(2_999)).is_empty());
    assert_eq!(Sim::toasts(&s.advance(1)).len(), 1);
}

#[test]
fn deadlines_outside_the_bounds_are_moved_in() {
    let d = PluginDeadlines::with_overrides(&DeadlineOverrides {
        invoke_ms: Some(1),
        search_ms: Some(10_000_000),
        ..Default::default()
    });
    assert_eq!(d.invoke_ms, 200);
    assert_eq!(d.search_ms, 30_000);
    assert_eq!(d.first_init_ms, 15_000);
    assert_eq!(PluginDeadlines::with_overrides(&DeadlineOverrides::default()), PluginDeadlines::default());
}

#[test]
fn an_answer_within_the_grace_keeps_the_plugin() {
    let mut s = ready_sim();
    let fx = select_plug(&mut s);
    let req = Sim::calls(&fx, "demo")[0].0;
    // Host and core notice the deadline at the same time: it counts once.
    s.advance(9_999);
    let fx = s.plugin_fact("demo", PluginFact::Timeout { req });
    assert_eq!(cancels(&fx), vec![req]);
    assert!(cancels(&s.advance(100)).is_empty());
    s.plugin_fact("demo", PluginFact::Response { req });
    assert!(!has_kill(&s.advance(60_000)));
    assert_eq!(state(&s), PluginState::Ready);
}

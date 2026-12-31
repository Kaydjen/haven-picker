//! Host tests with the real demo plugin executable: real processes, no visible windows
//! (except the `#[ignore]`d window test).

use std::process::Command;
use std::time::{Duration, Instant};

use haven_host::{Deadlines, Error, discover, load_manifest};
use haven_protocol::host_api::{HostRequest, ToastKind};
use haven_protocol::methods::{ActionInvokeParams, InvokeContext, SearchQueryParams};
use haven_protocol::rpc::{Id, RpcError, code};
use haven_protocol::{Capability, ExitCause, HostError, HostEvent, KillReason, RequestKind};
use haven_testkit::fake_plugin::{Rig, declarative_dir, demo_dir};
use serde_json::{Value, json};

fn invoke(action: &str, params: Value) -> ActionInvokeParams {
    ActionInvokeParams { action: action.to_owned(), params, context: InvokeContext::default() }
}

fn query(search_id: u64, text: &str) -> SearchQueryParams {
    SearchQueryParams { search_id, query: text.to_owned(), limit: 20, scope: None }
}

fn short(invoke_ms: u64, grace_ms: u64) -> Deadlines {
    Deadlines {
        invoke: Duration::from_millis(invoke_ms),
        kill_grace: Duration::from_millis(grace_ms),
        ..Deadlines::default()
    }
}

#[test]
fn manifests_of_the_examples_load() {
    let rpc = load_manifest(&demo_dir().join("plugin.toml")).expect("demo");
    assert_eq!(rpc.id, "demo");
    assert_eq!(rpc.actions.len(), 7);
    assert!(rpc.search.is_some());
    let decl = load_manifest(&declarative_dir().join("plugin.toml")).expect("declarative");
    assert_eq!(decl.id, "demo-declarative");
    assert!(decl.rpc.is_none());
    let found = discover(&[demo_dir()]);
    assert_eq!(found.plugins.len(), 1, "{:?}", found.issues);
    assert_eq!(found.plugins[0].manifest.id, "demo-declarative");
}

#[test]
fn handshake_reports_what_the_plugin_offers() {
    let mut rig = Rig::new();
    rig.spawn(true);
    let HostEvent::Ready { name, capabilities, subscriptions, surfaces, .. } =
        rig.wait(|e| matches!(e, HostEvent::Ready { .. }))
    else {
        unreachable!()
    };
    assert_eq!(name, "Demo");
    assert_eq!(capabilities, ["actions", "search"]);
    assert!(subscriptions.is_empty() && surfaces.is_empty());
    assert!(rig.host.is_ready(&rig.id));
    assert!(matches!(rig.try_spawn(), Err(Error::AlreadyRunning(_))));
}

#[test]
fn invoke_round_trip_with_context() {
    let mut rig = Rig::new();
    rig.start();
    let mut req = invoke("echo", json!({"n": 1}));
    req.context.selection = Some("picked".into());
    let handle = rig.host.invoke(&rig.id, &req).expect("invoke");
    let HostEvent::Response { request, kind, result } =
        rig.wait(|e| matches!(e, HostEvent::Response { .. }))
    else {
        unreachable!()
    };
    assert_eq!((request, kind), (handle, RequestKind::Invoke));
    assert_eq!(result["ok"], true);
    assert_eq!(result["echo"]["params"], json!({"n": 1}));
    assert_eq!(result["echo"]["context"]["selection"], "picked");
}

#[test]
fn unknown_action_is_an_rpc_error() {
    let mut rig = Rig::new();
    rig.start();
    rig.host.invoke(&rig.id, &invoke("nope", Value::Null)).expect("invoke");
    let HostEvent::Error { error, .. } = rig.wait(|e| matches!(e, HostEvent::Error { .. })) else {
        unreachable!()
    };
    assert!(matches!(error, HostError::Rpc(e) if e.code == code::INVALID_PARAMS));
}

#[test]
fn host_call_round_trip() {
    let mut rig = Rig::new();
    rig.start();
    rig.host.invoke(&rig.id, &invoke("toast", json!({"text": "hi"}))).expect("invoke");
    let HostEvent::HostCall { call_id, call } =
        rig.wait(|e| matches!(e, HostEvent::HostCall { .. }))
    else {
        unreachable!()
    };
    assert_eq!(call, HostRequest::Toast { text: "hi".into(), kind: ToastKind::Info });
    // The invoke is not answered until the toast call is.
    assert!(rig.next_timeout(Duration::from_millis(100)).is_none());
    rig.host.respond(&rig.id, call_id.expect("request id"), Ok(json!({"ok": true}))).expect("respond");
    let HostEvent::Response { result, .. } = rig.wait(|e| matches!(e, HostEvent::Response { .. }))
    else {
        unreachable!()
    };
    assert_eq!(result["ok"], true);
}

#[test]
fn card_with_three_buttons() {
    let mut rig = Rig::new();
    rig.start();
    rig.host.invoke(&rig.id, &invoke("card", Value::Null)).expect("invoke");
    let HostEvent::HostCall { call_id, call } =
        rig.wait(|e| matches!(e, HostEvent::HostCall { .. }))
    else {
        unreachable!()
    };
    let HostRequest::CardShow { buttons, .. } = call else { panic!("not a card: {call:?}") };
    assert_eq!(buttons.len(), 3);
    rig.host.respond(&rig.id, call_id.expect("id"), Ok(json!({"clicked": "beta"}))).expect("respond");
    let HostEvent::Response { result, .. } = rig.wait(|e| matches!(e, HostEvent::Response { .. }))
    else {
        unreachable!()
    };
    assert_eq!(result["clicked"], "beta");
}

#[test]
fn ungranted_capability_is_refused_by_the_host() {
    let mut rig = Rig::new();
    rig.grant_only(&[Capability::Toast]);
    rig.start();
    rig.host.invoke(&rig.id, &invoke("clipboard", Value::Null)).expect("invoke");
    let events = rig.drain(Duration::from_millis(500));
    assert!(!events.iter().any(|e| matches!(e, HostEvent::HostCall { .. })), "{events:?}");
    let Some(HostEvent::Response { result, .. }) =
        events.into_iter().find(|e| matches!(e, HostEvent::Response { .. }))
    else {
        panic!("no response")
    };
    assert_eq!(result["ok"], false);
    assert_eq!(result["error_code"], code::METHOD_NOT_FOUND);
}

#[test]
fn search_streams_three_batches() {
    let mut rig = Rig::new();
    rig.start();
    rig.host.search(&rig.id, &query(7, "abc")).expect("search");
    let mut batches = 0;
    let mut items = 0;
    loop {
        let HostEvent::SearchItems { search_id, items: got, done } =
            rig.wait(|e| matches!(e, HostEvent::SearchItems { .. }))
        else {
            unreachable!()
        };
        assert_eq!(search_id, 7);
        if done {
            assert_eq!(got.len(), 0);
            break;
        }
        batches += 1;
        items += got.len();
    }
    assert_eq!((batches, items), (3, 6));
}

#[test]
fn search_cancel_stops_results_and_plugin_stays_usable() {
    let mut rig = Rig::new();
    rig.start();
    let handle = rig.host.search(&rig.id, &query(1, "abc")).expect("search");
    rig.wait(|e| matches!(e, HostEvent::SearchItems { done: false, .. }));
    rig.host.cancel(&rig.id, handle);
    // 2 more batches were due within 300 ms; none may arrive.
    let after = rig.drain(Duration::from_millis(600));
    assert!(after.is_empty(), "{after:?}");
    // A new search works and only its rows arrive.
    rig.host.search(&rig.id, &query(2, "xyz")).expect("search");
    let HostEvent::SearchItems { search_id, .. } =
        rig.wait(|e| matches!(e, HostEvent::SearchItems { .. }))
    else {
        unreachable!()
    };
    assert_eq!(search_id, 2);
}

#[test]
fn search_deadline_drops_results_without_killing() {
    let deadlines = Deadlines { search: Duration::from_millis(200), ..Deadlines::default() };
    let mut rig = Rig::with(deadlines, |_| {});
    rig.start();
    let handle = rig.host.search(&rig.id, &query(3, "slowpoke")).expect("search");
    let events = rig.drain(Duration::from_millis(800));
    // One batch arrives at 150 ms; the deadline at 200 ms ends the search.
    let errors: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, HostEvent::Error { request, .. } if *request == handle))
        .collect();
    assert_eq!(errors.len(), 1, "{events:?}");
    let items = events.iter().filter(|e| matches!(e, HostEvent::SearchItems { .. })).count();
    assert_eq!(items, 1, "{events:?}");
    assert!(rig.host.is_ready(&rig.id), "a soft deadline must not kill the plugin");
}

#[test]
fn crash_reports_exit_and_the_host_keeps_working() {
    let mut rig = Rig::new();
    rig.start();
    rig.host.invoke(&rig.id, &invoke("crash", Value::Null)).expect("invoke");
    rig.wait(|e| matches!(e, HostEvent::Exited { .. }));
    // Exited is the last event of a process.
    let events = rig.drain(Duration::from_millis(100));
    assert!(events.is_empty(), "nothing may follow Exited: {events:?}");
    assert!(!rig.host.is_running(&rig.id));
    assert!(matches!(
        rig.host.invoke(&rig.id, &invoke("echo", Value::Null)),
        Err(Error::NotRunning(_))
    ));
    rig.spawn(false);
    rig.wait(|e| matches!(e, HostEvent::Ready { .. }));
    rig.host.invoke(&rig.id, &invoke("echo", Value::Null)).expect("invoke after restart");
    rig.wait(|e| matches!(e, HostEvent::Response { .. }));
}

#[test]
fn crash_event_order_and_exit_code() {
    let mut rig = Rig::new();
    rig.start();
    let handle = rig.host.invoke(&rig.id, &invoke("crash", Value::Null)).expect("invoke");
    let first = rig.next_timeout(Duration::from_secs(10)).expect("event");
    let HostEvent::Error { request, kind, error } = first else { panic!("{first:?}") };
    assert_eq!((request, kind, error), (handle, RequestKind::Invoke, HostError::PluginGone));
    let second = rig.next_timeout(Duration::from_secs(10)).expect("event");
    assert_eq!(second, HostEvent::Exited { code: Some(1), cause: ExitCause::Unexpected });
}

#[test]
fn hang_hits_the_deadline_then_is_killed() {
    let mut rig = Rig::with(short(300, 200), |_| {});
    rig.start();
    let started = Instant::now();
    let handle = rig.host.invoke(&rig.id, &invoke("hang", Value::Null)).expect("invoke");
    let HostEvent::Error { request, error, .. } =
        rig.wait(|e| matches!(e, HostEvent::Error { .. }))
    else {
        unreachable!()
    };
    assert_eq!(request, handle);
    assert_eq!(error, HostError::Deadline { after_ms: 300 });
    assert!(started.elapsed() < Duration::from_secs(2));
    let HostEvent::Exited { cause, .. } = rig.wait(|e| matches!(e, HostEvent::Exited { .. }))
    else {
        unreachable!()
    };
    assert_eq!(cause, ExitCause::Killed(KillReason::InvokeDeadline));
    // The host is fine: the same plugin starts again.
    rig.spawn(false);
    rig.wait(|e| matches!(e, HostEvent::Ready { .. }));
}

#[test]
fn slow_action_within_the_deadline_is_answered() {
    let mut rig = Rig::new();
    rig.start();
    let started = Instant::now();
    rig.host.invoke(&rig.id, &invoke("slow", Value::Null)).expect("invoke");
    rig.wait(|e| matches!(e, HostEvent::Response { .. }));
    assert!(started.elapsed() >= Duration::from_secs(4));
}

#[test]
fn late_answer_after_the_deadline_keeps_the_plugin_alive() {
    // `slow` answers after 5 s; the deadline is 300 ms and the grace 10 s, so no kill.
    let mut rig = Rig::with(short(300, 10_000), |_| {});
    rig.start();
    rig.host.invoke(&rig.id, &invoke("slow", Value::Null)).expect("invoke");
    rig.wait(|e| matches!(e, HostEvent::Error { error: HostError::Deadline { .. }, .. }));
    // The answer itself is dropped, only that it came is told.
    let rest = rig.drain(Duration::from_secs(6));
    assert!(matches!(rest[..], [HostEvent::LateAnswer { .. }]), "{rest:?}");
    assert!(rig.host.is_ready(&rig.id));
}

#[test]
fn initialize_timeout_at_first_start() {
    let deadlines = Deadlines { first_initialize: Duration::from_millis(300), ..Deadlines::default() };
    let mut rig = Rig::with(deadlines, |s| {
        s.env.push(("HAVEN_DEMO_STALL_INIT".into(), "1".into()));
    });
    rig.spawn(true);
    let HostEvent::Error { kind, error, .. } = rig.wait(|e| matches!(e, HostEvent::Error { .. }))
    else {
        unreachable!()
    };
    assert_eq!(kind, RequestKind::Initialize);
    assert_eq!(error, HostError::InitializeTimeout { after_ms: 300, first_start: true });
    let HostEvent::Exited { cause, .. } = rig.wait(|e| matches!(e, HostEvent::Exited { .. }))
    else {
        unreachable!()
    };
    assert_eq!(cause, ExitCause::Killed(KillReason::InitializeDeadline));
}

#[test]
fn restart_uses_the_shorter_initialize_deadline() {
    let deadlines = Deadlines {
        first_initialize: Duration::from_secs(30),
        initialize: Duration::from_millis(300),
        ..Deadlines::default()
    };
    let mut rig = Rig::with(deadlines, |s| {
        s.env.push(("HAVEN_DEMO_STALL_INIT".into(), "1".into()));
    });
    rig.spawn(false);
    let HostEvent::Error { error, .. } = rig.wait(|e| matches!(e, HostEvent::Error { .. })) else {
        unreachable!()
    };
    assert_eq!(error, HostError::InitializeTimeout { after_ms: 300, first_start: false });
}

fn assert_protocol_kill(rig: &Rig) {
    let HostEvent::ProtocolError { detail } =
        rig.wait(|e| matches!(e, HostEvent::ProtocolError { .. }))
    else {
        unreachable!()
    };
    assert!(detail.len() > 3, "{detail}");
    let HostEvent::Exited { cause, .. } = rig.wait(|e| matches!(e, HostEvent::Exited { .. }))
    else {
        unreachable!()
    };
    assert_eq!(cause, ExitCause::Killed(KillReason::ProtocolError));
    assert!(!rig.host.is_running(&rig.id));
}

#[test]
fn garbage_line_is_a_protocol_error_and_the_plugin_is_killed() {
    let mut rig = Rig::new();
    rig.start();
    rig.host.invoke(&rig.id, &invoke("garbage", Value::Null)).expect("invoke");
    assert_protocol_kill(&rig);
}

#[test]
fn line_over_one_mebibyte_is_a_protocol_error_and_the_plugin_is_killed() {
    let mut rig = Rig::new();
    rig.start();
    rig.host.invoke(&rig.id, &invoke("huge", Value::Null)).expect("invoke");
    assert_protocol_kill(&rig);
}

#[test]
fn noisy_stderr_does_not_block_the_plugin_and_is_logged() {
    let mut rig = Rig::new();
    rig.start();
    rig.host.invoke(&rig.id, &invoke("noisy", Value::Null)).expect("invoke");
    rig.wait(|e| matches!(e, HostEvent::Response { .. }));
    // Give the drain thread a moment to read the last bytes.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !rig.host.stderr_tail(&rig.id).contains("noise line 19999") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(rig.host.stderr_tail(&rig.id).contains("noise line 19999"));
    let log = std::fs::metadata(rig.log_path()).expect("log file").len();
    assert!(log > 0 && log <= 1024 * 1024, "log size {log}");
}

#[test]
fn quit_order_is_shutdown_then_exit() {
    let mut rig = Rig::new();
    rig.start();
    let started = Instant::now();
    rig.host.quit(&rig.id);
    let HostEvent::Exited { code, cause } = rig.wait(|e| matches!(e, HostEvent::Exited { .. }))
    else {
        unreachable!()
    };
    // The plugin only leaves on `exit`; `shutdown` alone must not end it.
    assert_eq!((code, cause), (Some(0), ExitCause::Requested));
    assert!(started.elapsed() < Duration::from_millis(400), "{:?}", started.elapsed());
}

#[test]
fn quit_kills_a_plugin_that_ignores_exit() {
    // The plugin ignores stdin EOF and keeps running after its loop ended; `exit` ends the loop,
    // the process stays, so the grace must end in a kill.
    let mut rig = Rig::with(short(10_000, 300), |s| {
        s.env.push(("HAVEN_DEMO_IGNORE_EOF".into(), "1".into()));
    });
    rig.start();
    rig.host.quit(&rig.id);
    let HostEvent::Exited { cause, .. } = rig.wait(|e| matches!(e, HostEvent::Exited { .. }))
    else {
        unreachable!()
    };
    assert_eq!(cause, ExitCause::Killed(KillReason::QuitTimeout));
}

fn process_alive(pid: u32) -> bool {
    if cfg!(windows) {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .expect("tasklist");
        String::from_utf8_lossy(&out.stdout).contains("demo-plugin")
    } else {
        Command::new("kill").args(["-0", &pid.to_string()]).status().is_ok_and(|s| s.success())
    }
}

#[test]
fn dropping_the_host_kills_the_plugin_through_the_job() {
    // The plugin survives stdin EOF on purpose, so only the job / process group can end it.
    let mut rig = Rig::with(Deadlines::default(), |s| {
        s.env.push(("HAVEN_DEMO_IGNORE_EOF".into(), "1".into()));
    });
    rig.start();
    let pid = rig.host.pid(&rig.id).expect("pid");
    assert!(process_alive(pid));
    drop(rig);
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!process_alive(pid), "plugin {pid} survived the host");
}

#[test]
fn cancel_of_an_unknown_request_and_calls_to_a_dead_plugin_are_harmless() {
    let mut rig = Rig::new();
    rig.start();
    rig.host.cancel(&rig.id, 999_999);
    assert!(rig.host.respond(&rig.id, Id::Num(1), Err(RpcError::cancelled())).is_ok());
    rig.host.kill(&rig.id);
    let HostEvent::Exited { cause, .. } = rig.wait(|e| matches!(e, HostEvent::Exited { .. }))
    else {
        unreachable!()
    };
    assert_eq!(cause, ExitCause::Killed(KillReason::Requested));
    rig.host.cancel(&rig.id, 1);
    assert!(rig.host.respond(&rig.id, Id::Num(1), Ok(Value::Null)).is_err());
}

/// Opens a visible window for about 1.5 s: run with `--ignored` on a desktop.
#[test]
#[ignore = "shows a window on the desktop"]
fn own_window_comes_to_the_front() {
    let mut rig = Rig::new();
    rig.start();
    rig.host.invoke(&rig.id, &invoke("window", Value::Null)).expect("invoke");
    let HostEvent::Response { result, .. } = rig.wait(|e| matches!(e, HostEvent::Response { .. }))
    else {
        unreachable!()
    };
    assert_eq!(result["ok"], true);
    assert_eq!(result["foreground"], true, "the window did not become the foreground window");
}

#[test]
fn a_cancelled_action_may_answer_within_the_grace() {
    let mut rig = Rig::with(short(60_000, 10_000), |_| {});
    rig.start();
    let handle = rig.host.invoke(&rig.id, &invoke("slow", Value::Null)).expect("invoke");
    rig.host.cancel(&rig.id, handle);
    let event = rig.wait(|_| true);
    assert_eq!(event, HostEvent::LateAnswer { request: handle });
    assert!(rig.host.is_ready(&rig.id));
}

#[test]
fn a_cancelled_action_that_never_answers_is_killed() {
    let mut rig = Rig::with(short(60_000, 300), |_| {});
    rig.start();
    let handle = rig.host.invoke(&rig.id, &invoke("hang", Value::Null)).expect("invoke");
    rig.host.cancel(&rig.id, handle);
    rig.wait(|e| matches!(e, HostEvent::Exited { .. }));
}

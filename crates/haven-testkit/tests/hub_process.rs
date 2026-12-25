//! `ui.update` and `ui.input` through the host with a real plugin process built on the SDK.

use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use haven_host::{Host, SpawnSpec, load_manifest};
use haven_protocol::{
    HostEvent, HubInput, PluginId, RequestKind, Surface, UiContent, UiInput, UiInputParams,
};
use serde_json::json;

const MANIFEST: &str = r#"
id = "music"
name = "Hub"
version = "0.1.0"
protocol_version = 0
min_host_version = "0.1.0"
kind = "rpc"
capabilities = [CAPABILITIES]

[rpc]
exe = "hub-plugin"
"#;

fn start(dir: &Path, capabilities: &str) -> (Host, Receiver<(PluginId, HostEvent)>, PluginId) {
    let path = dir.join("plugin.toml");
    std::fs::write(&path, MANIFEST.replace("CAPABILITIES", capabilities)).expect("manifest");
    // `from_manifest` wants the executable to exist; the built one replaces it below.
    std::fs::write(dir.join("hub-plugin"), "").expect("placeholder");
    std::fs::write(dir.join("hub-plugin.exe"), "").expect("placeholder");
    let manifest = load_manifest(&path).expect("manifest");
    let mut spec = SpawnSpec::from_manifest(&manifest, dir).expect("spec");
    spec.exe = env!("CARGO_BIN_EXE_hub-plugin").into();
    spec.stderr_log = Some(dir.join("hub.log"));
    let (host, rx) = Host::channel().expect("host");
    let id = spec.id.clone();
    host.spawn(spec).expect("spawn");
    (host, rx, id)
}

fn wait(rx: &Receiver<(PluginId, HostEvent)>, pred: impl Fn(&HostEvent) -> bool) -> HostEvent {
    loop {
        let (_, e) = rx.recv_timeout(Duration::from_secs(20)).expect("host event");
        if pred(&e) {
            return e;
        }
    }
}

fn update(rx: &Receiver<(PluginId, HostEvent)>) -> UiContent {
    match wait(rx, |e| matches!(e, HostEvent::HubUpdate { .. })) {
        HostEvent::HubUpdate { content } => *content,
        _ => unreachable!(),
    }
}

fn input(kind: HubInput) -> UiInputParams {
    UiInputParams {
        input: UiInput { surface: Surface::Hub, kind, delta: None },
        track: None,
        position_ms: None,
    }
}

#[test]
fn update_and_input_round_trip_through_a_real_process() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (host, rx, id) = start(dir.path(), "\"hub\"");
    let ready = wait(&rx, |e| matches!(e, HostEvent::Ready { .. }));
    assert!(matches!(ready, HostEvent::Ready { surfaces, .. } if surfaces == ["hub"]));

    host.hub_visible(&id, true).expect("shown");
    let c = update(&rx);
    assert_eq!((c.track.as_deref(), c.hint.as_deref()), (Some("t1"), Some("shown true")));
    assert_eq!((c.position_ms, c.length_ms, c.can_seek), (Some(1500.0), Some(60_000.0), Some(true)));

    let seek = UiInputParams {
        track: Some("t1".to_owned()),
        position_ms: Some(4200),
        ..input(HubInput::Seek)
    };
    let request = host.hub_input(&id, &seek).expect("input");
    assert_eq!(update(&rx).hint.as_deref(), Some("Seek 4200"));
    let HostEvent::Response { request: r, kind, result } =
        wait(&rx, |e| matches!(e, HostEvent::Response { .. }))
    else {
        unreachable!()
    };
    assert_eq!((r, kind), (request, RequestKind::Invoke));
    assert_eq!(result, json!({"close": false}));

    host.hub_input(&id, &input(HubInput::Middle)).expect("input");
    let HostEvent::Response { result, .. } =
        wait(&rx, |e| matches!(e, HostEvent::Response { .. }))
    else {
        unreachable!()
    };
    assert_eq!(result, json!({"close": true}));

    host.hub_visible(&id, false).expect("hidden");
    assert_eq!(update(&rx).hint.as_deref(), Some("shown false"));
}

#[test]
fn an_update_without_the_capability_is_not_taken() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (host, rx, id) = start(dir.path(), "");
    wait(&rx, |e| matches!(e, HostEvent::Ready { .. }));
    host.hub_visible(&id, true).expect("shown");
    host.hub_input(&id, &input(HubInput::Click)).expect("input");
    // The plugin sends its updates before it answers, and none of them comes through.
    loop {
        match wait(&rx, |_| true) {
            HostEvent::HubUpdate { .. } => panic!("an update without the capability"),
            HostEvent::Response { .. } => break,
            _ => {}
        }
    }
}

//! The real plugin process, started by the host with the shipped manifest, against a fake
//! player on a private bus.
#![cfg(target_os = "linux")]

mod common;

use std::sync::mpsc::Receiver;
use std::time::Duration;

use common::{Bus, Fake, State};
use haven_host::{Host, SpawnSpec, load_manifest};
use haven_protocol::{
    HostEvent, HubInput, ImageRef, PluginId, Surface, UiContent, UiInput, UiInputParams,
};
use serde_json::json;

type Events = Receiver<(PluginId, HostEvent)>;

fn wait<T>(rx: &Events, what: &str, mut take: impl FnMut(HostEvent) -> Option<T>) -> T {
    loop {
        let Ok((_, event)) = rx.recv_timeout(Duration::from_secs(10)) else {
            panic!("no {what} from the plugin");
        };
        if let Some(found) = take(event) {
            return found;
        }
    }
}

fn content(rx: &Events, what: &str, fits: impl Fn(&UiContent) -> bool) -> UiContent {
    wait(rx, what, |e| match e {
        HostEvent::HubUpdate { content } if fits(&content) => Some(*content),
        _ => None,
    })
}

#[test]
fn the_plugin_shows_and_controls_a_player_through_the_host() {
    let Some(bus) = Bus::start() else { return };
    let dir = tempfile::tempdir().expect("tempdir");
    let manifest = dir.path().join("plugin.toml");
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/plugin.toml"), &manifest).expect("copy");
    // `from_manifest` wants the executable to exist; the built one replaces it below.
    std::fs::write(dir.path().join("music-plugin"), "").expect("placeholder");
    let manifest = load_manifest(&manifest).expect("manifest");
    assert_eq!(manifest.id.as_str(), "music");
    let mut spec = SpawnSpec::from_manifest(&manifest, dir.path()).expect("spec");
    spec.exe = env!("CARGO_BIN_EXE_music-plugin").into();
    spec.stderr_log = Some(dir.path().join("music.log"));
    spec.settings = json!({ "click": "open", "right": "play_pause", "volume_step": "much" });
    spec.env = vec![
        ("DBUS_SESSION_BUS_ADDRESS".to_owned(), bus.address.clone()),
        ("XDG_RUNTIME_DIR".to_owned(), dir.path().display().to_string()),
    ];
    let (host, rx) = Host::channel().expect("host");
    let id = spec.id.clone();

    let fake = Fake::start(&bus, "fake", State::default());
    host.spawn(spec).expect("spawn");
    wait(&rx, "ready", |e| match e {
        HostEvent::Ready { surfaces, .. } => {
            assert_eq!(surfaces, ["hub"]);
            Some(())
        }
        _ => None,
    });
    let pid = host.pid(&id).expect("pid");
    let folder = dir.path().join(format!("haven-music-{pid}"));
    let first = content(&rx, "content", |c| c.title.as_deref() == Some("Song"));
    assert_eq!(
        first.hint.as_deref(),
        Some("Click: open player  ·  Wheel: volume  ·  Right: pause  ·  Middle: previous")
    );
    assert!(folder.is_dir());

    let input = |kind, delta| UiInputParams {
        input: UiInput { surface: Surface::Hub, kind, delta },
        track: None,
        position_ms: None,
    };
    let close = |rx: &Events, request: u64| {
        wait(rx, "answer", |e| match e {
            HostEvent::Response { request: r, result, .. } if r == request => {
                Some(result["close"].as_bool())
            }
            _ => None,
        })
    };
    host.hub_visible(&id, true).expect("shown");
    let request = host.hub_input(&id, &input(HubInput::Right, None)).expect("input");
    assert_eq!(close(&rx, request), Some(false));
    content(&rx, "pause", |c| c.state.as_deref() == Some("paused"));
    host.hub_input(&id, &input(HubInput::Wheel, Some(1.0))).expect("input");
    // The wrong `volume_step` gave the default.
    content(&rx, "volume", |c| c.volume.is_some_and(|v| (v - 0.55).abs() < 0.001));
    let request = host.hub_input(&id, &input(HubInput::Click, None)).expect("input");
    assert_eq!(close(&rx, request), Some(true));
    assert_eq!(fake.commands(), ["PlayPause", "Set Volume 0.55", "Raise"]);

    let png = {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(8, 8).write_to(&mut out, image::ImageFormat::Png).expect("png");
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, out.into_inner())
    };
    fake.change(|s| s.art_url = Some(format!("data:image/png;base64,{png}")));
    let c = content(&rx, "cover", |c| c.image.is_some());
    assert!(matches!(&c.image, Some(ImageRef::File(p)) if std::path::Path::new(p).starts_with(&folder)));

    fake.quit();
    content(&rx, "empty centre", |c| c.track.is_none());
    host.quit(&id);
    wait(&rx, "exit", |e| matches!(e, HostEvent::Exited { .. }).then_some(()));
    assert!(!folder.exists(), "the folder of pictures is left behind");
    let log = std::fs::read_to_string(dir.path().join("music.log")).expect("log");
    assert!(log.contains("volume_step"), "{log}");
}

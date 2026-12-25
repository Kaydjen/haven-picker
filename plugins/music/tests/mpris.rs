//! The player against fake MPRIS players on a private bus.
#![cfg(target_os = "linux")]

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use common::{Bus, Fake, State};
use haven_plugin_sdk::protocol::{HubInput, ImageRef, Surface, UiContent, UiInput, UiInputParams};
use music::cover::{Cache, load};
use music::mpris;
use music::player::Art;
use music::runtime::Music;
use music::settings::{Action, Scroll, Settings};

struct Rig {
    music: Music,
    rx: Receiver<UiContent>,
    dir: tempfile::TempDir,
}

impl Rig {
    fn new(bus: &Bus, settings: Settings) -> Rig {
        let dir = tempfile::tempdir().expect("tempdir");
        let (tx, rx) = mpsc::channel();
        let address = bus.address.clone();
        let music = Music::start(
            settings,
            Cache::create(dir.path()),
            |events| Box::new(mpris::start(Some(address), events)),
            move |c| {
                let _ = tx.send(c.clone());
            },
        )
        .expect("start");
        Rig { music, rx, dir }
    }

    /// The first content that fits, from those sent from now on.
    fn until(&self, what: &str, fits: impl Fn(&UiContent) -> bool) -> UiContent {
        let end = Instant::now() + Duration::from_secs(12);
        let mut last = None;
        loop {
            match self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(c) if fits(&c) => return c,
                Ok(c) => last = Some(c),
                Err(e) => panic!("never {what} ({e}); last: {last:?}"),
            }
        }
    }

    fn titled(&self, title: &str) -> UiContent {
        self.until(title, |c| c.title.as_deref() == Some(title))
    }

    fn drain(&self) {
        thread::sleep(Duration::from_millis(700));
        while self.rx.try_recv().is_ok() {}
    }

    fn input(&self, kind: HubInput, delta: Option<f32>) -> bool {
        self.music.input(params(kind, delta))
    }

    fn seek(&self, track: &str, to: u64) {
        self.music.input(UiInputParams {
            track: Some(track.to_owned()),
            position_ms: Some(to),
            ..params(HubInput::Seek, None)
        });
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.music.stop();
    }
}

fn params(kind: HubInput, delta: Option<f32>) -> UiInputParams {
    UiInputParams {
        input: UiInput { surface: Surface::Hub, kind, delta },
        track: None,
        position_ms: None,
    }
}

macro_rules! bus {
    () => {
        match Bus::start() {
            Some(bus) => bus,
            None => return,
        }
    };
}

fn path(c: &UiContent) -> &str {
    match &c.image {
        Some(ImageRef::File(p)) => p,
        other => panic!("no picture file: {other:?}"),
    }
}

#[test]
fn shows_the_player_and_the_buttons_act() {
    let bus = bus!();
    let fake = Fake::start(&bus, "fake", State::default());
    let rig = Rig::new(&bus, Settings::default());
    let c = rig.titled("Song");
    assert_eq!(c.subtitle.as_deref(), Some("Singer"));
    assert_eq!(c.state.as_deref(), Some("playing"));
    assert_eq!((c.length_ms, c.can_seek, c.volume), (Some(200_000.0), Some(true), Some(0.5)));
    assert!(c.position_ms.expect("position") >= 10_000.0, "{c:?}");
    assert_eq!(
        c.hint.as_deref(),
        Some("Click: pause  ·  Wheel: volume  ·  Right: next  ·  Middle: previous")
    );
    assert_eq!(c.image, None);

    assert!(!rig.input(HubInput::Click, None));
    rig.until("paused", |c| c.state.as_deref() == Some("paused"));
    rig.input(HubInput::Click, None);
    rig.until("playing", |c| c.state.as_deref() == Some("playing"));
    rig.input(HubInput::Right, None);
    let next = rig.titled("Following");
    assert_ne!(next.track, c.track);
    rig.input(HubInput::Middle, None);
    rig.titled("Earlier");
    rig.input(HubInput::Next, None);
    rig.input(HubInput::Previous, None);
    rig.titled("Earlier");
    assert_eq!(fake.commands(), ["PlayPause", "PlayPause", "Next", "Previous", "Next", "Previous"]);
}

#[test]
fn nothing_is_asked_at_rest_and_the_position_is_fresh_on_opening() {
    let bus = bus!();
    let fake = Fake::start(&bus, "fake", State::default());
    let rig = Rig::new(&bus, Settings::default());
    rig.titled("Song");
    rig.drain();
    fake.forget_calls();
    // Players do not signal their position.
    fake.quietly(|s| s.position_us = 90_000_000);
    thread::sleep(Duration::from_secs(2));
    assert_eq!(fake.state().calls, Vec::<String>::new());
    assert!(rig.rx.try_recv().is_err());

    rig.music.shown(true);
    rig.until("the fresh position", |c| c.position_ms.is_some_and(|p| p >= 90_000.0));
    rig.music.shown(false);
    fake.seeked(120_000_000);
    rig.until("the jump", |c| c.position_ms.is_some_and(|p| p >= 120_000.0));
}

#[test]
fn a_seek_goes_to_the_track_it_was_meant_for() {
    let bus = bus!();
    let fake = Fake::start(&bus, "fake", State::default());
    let rig = Rig::new(&bus, Settings::default());
    let track = rig.titled("Song").track.expect("track");
    rig.seek(&track, 42_000);
    assert_eq!(fake.wait_for_command("SetPosition"), "SetPosition /track/1 42000000");

    fake.change(|s| s.title = "Other");
    rig.titled("Other");
    fake.forget_calls();
    rig.seek(&track, 5000);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(fake.commands(), Vec::<String>::new());

    // Without an id of the track: by the difference.
    fake.change(|s| {
        s.track_id = None;
        s.title = "Bare";
        s.position_us = 50_000_000;
    });
    let bare = rig.titled("Bare").track.expect("track");
    rig.seek(&bare, 20_000);
    assert_eq!(fake.wait_for_command("Seek"), "Seek -30000000");
}

#[test]
fn the_wheel_sets_the_volume_within_its_limits() {
    let bus = bus!();
    let fake = Fake::start(&bus, "fake", State { volume: Some(0.93), ..State::default() });
    let rig = Rig::new(&bus, Settings { volume_step: 10.0, ..Settings::default() });
    rig.titled("Song");
    rig.input(HubInput::Wheel, Some(1.0));
    rig.until("full", |c| c.volume == Some(1.0));
    assert_eq!(fake.wait_for_command("Set"), "Set Volume 1.00");
    rig.input(HubInput::Wheel, Some(-3.0));
    rig.until("70 %", |c| c.volume.is_some_and(|v| (v - 0.7).abs() < 0.001));
    for _ in 0..3 {
        rig.input(HubInput::Wheel, Some(-5.0));
    }
    rig.until("silent", |c| c.volume == Some(0.0));
    rig.drain();
    assert_eq!(fake.state().volume, Some(0.0));

    fake.change(|s| s.volume = None);
    rig.until("no volume", |c| c.volume.is_none() && c.track.is_some());
    fake.forget_calls();
    rig.input(HubInput::Wheel, Some(1.0));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(fake.commands(), Vec::<String>::new());
}

#[test]
fn the_wheel_can_change_the_track_or_move_in_it() {
    let bus = bus!();
    let fake = Fake::start(&bus, "fake", State::default());
    let rig = Rig::new(&bus, Settings { scroll: Scroll::Seek, ..Settings::default() });
    rig.titled("Song");
    rig.input(HubInput::Wheel, Some(2.0));
    assert_eq!(fake.wait_for_command("Seek"), "Seek 10000000");
    rig.input(HubInput::Wheel, Some(-1.0));
    assert_eq!(fake.wait_for_command("Seek -"), "Seek -5000000");
    rig.music.settings(Settings { scroll: Scroll::Track, ..Settings::default() });
    rig.input(HubInput::Wheel, Some(-1.0));
    rig.titled("Earlier");
    rig.input(HubInput::Wheel, Some(1.0));
    rig.titled("Following");
}

#[test]
fn open_raises_the_player_and_closes_only_when_it_can() {
    let bus = bus!();
    let fake = Fake::start(&bus, "fake", State::default());
    let settings = Settings { click: Action::Open, ..Settings::default() };
    let rig = Rig::new(&bus, settings);
    rig.titled("Song");
    assert!(rig.input(HubInput::Click, None));
    assert_eq!(fake.commands(), ["Raise"]);
    drop(rig);
    fake.quit();

    let _cannot = Fake::start(&bus, "other", State { can_raise: false, ..State::default() });
    let rig = Rig::new(&bus, Settings { click: Action::Open, ..Settings::default() });
    rig.titled("Song");
    assert!(!rig.input(HubInput::Click, None));
}

#[test]
fn a_stream_without_a_length_cannot_be_moved_in() {
    let bus = bus!();
    let fake =
        Fake::start(&bus, "fake", State { length_us: None, track_id: None, ..State::default() });
    let rig = Rig::new(&bus, Settings::default());
    let c = rig.titled("Song");
    assert_eq!((c.length_ms, c.can_seek), (None, Some(false)));
    rig.seek(&c.track.expect("track"), 1000);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(fake.commands(), Vec::<String>::new());
}

#[test]
fn the_one_that_started_last_is_shown() {
    let bus = bus!();
    let first = Fake::start(&bus, "first", State { title: "First", ..State::default() });
    let rig = Rig::new(&bus, Settings::default());
    rig.titled("First");
    let second = Fake::start(&bus, "second", State { title: "Second", ..State::default() });
    rig.titled("Second");
    // News from the older one change nothing.
    first.change(|s| s.artist = "Somebody else");
    rig.drain();
    second.change(|s| s.status = "Paused");
    let c = rig.titled("First");
    assert_eq!(c.subtitle.as_deref(), Some("Somebody else"));
    first.change(|s| s.status = "Paused");
    let c = rig.until("the last paused", |c| c.state.as_deref() == Some("paused"));
    assert_eq!(c.title.as_deref(), Some("First"));
    first.quit();
    rig.titled("Second");
    second.quit();
    rig.until("nothing", |c| c.track.is_none());
}

#[test]
fn a_paused_track_goes_after_its_time() {
    let bus = bus!();
    let fake = Fake::start(&bus, "fake", State::default());
    let rig = Rig::new(&bus, Settings { keep_paused_min: 0.02, ..Settings::default() });
    rig.titled("Song");
    fake.change(|s| s.status = "Paused");
    let paused = Instant::now();
    rig.until("paused", |c| c.state.as_deref() == Some("paused"));
    rig.until("nothing", |c| c.track.is_none());
    assert!(paused.elapsed() >= Duration::from_secs(1), "{:?}", paused.elapsed());
    fake.change(|s| s.status = "Playing");
    rig.titled("Song");
}

#[test]
fn ignored_players_and_the_mirror_never_show() {
    let bus = bus!();
    let mirror = Fake::start(&bus, "playerctld", State { title: "Mirror", ..State::default() });
    let ignored = Fake::start(
        &bus,
        "browser.instance7",
        State { title: "Hidden", identity: "Some Browser", ..State::default() },
    );
    let settings = Settings { ignore: vec!["some browser".to_owned()], ..Settings::default() };
    let rig = Rig::new(&bus, settings);
    thread::sleep(Duration::from_millis(500));
    assert!(rig.rx.try_recv().is_err());
    assert_eq!(mirror.state().calls, Vec::<String>::new());
    rig.music.settings(Settings { ignore: vec!["browser".to_owned()], ..Settings::default() });
    ignored.change(|_| {});
    thread::sleep(Duration::from_millis(300));
    assert!(rig.rx.try_recv().is_err());
    rig.music.settings(Settings::default());
    rig.titled("Hidden");
}

#[test]
fn a_hung_player_holds_up_nobody() {
    let bus = bus!();
    let _hung = Fake::start(&bus, "hung", State { hung: true, ..State::default() });
    let fake = Fake::start(&bus, "fake", State::default());
    let started = Instant::now();
    let rig = Rig::new(&bus, Settings::default());
    rig.titled("Song");
    rig.input(HubInput::Click, None);
    rig.until("paused", |c| c.state.as_deref() == Some("paused"));
    assert!(started.elapsed() < Duration::from_millis(900), "{:?}", started.elapsed());

    // And one that stops answering: the input still returns at once.
    fake.quietly(|s| s.hung = true);
    let asked = Instant::now();
    rig.input(HubInput::Click, None);
    rig.music.shown(true);
    assert!(asked.elapsed() < Duration::from_millis(500), "{:?}", asked.elapsed());
}

#[test]
fn a_player_that_dies_in_a_call_is_dropped() {
    let bus = bus!();
    let _other = Fake::start(&bus, "other", State { title: "Other", ..State::default() });
    let rig = Rig::new(&bus, Settings::default());
    rig.titled("Other");
    let _dying = Fake::start(&bus, "dying", State { dies_on: Some("Next"), ..State::default() });
    rig.titled("Song");
    rig.input(HubInput::Right, None);
    rig.titled("Other");
}

#[test]
fn a_lost_bus_empties_the_centre_and_is_tried_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("bus");
    let Some(mut bus) = Bus::at(&socket) else { return };
    let fake = Fake::start(&bus, "fake", State::default());
    let rig = Rig::new(&bus, Settings::default());
    rig.titled("Song");
    bus.stop();
    rig.until("nothing", |c| c.track.is_none());
    assert!(!rig.input(HubInput::Click, None));
    drop(fake);
    let _ = std::fs::remove_file(&socket);
    let Some(bus) = Bus::at(&socket) else { return };
    let _fake = Fake::start(&bus, "fake", State { title: "Back", ..State::default() });
    rig.titled("Back");
}

/// A PNG of one colour.
fn png(side: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(side, side, image::Rgba([200, 20, 20, 255]))
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("png");
    out.into_inner()
}

/// Shows the track `title` with this picture address and returns what is sent with the picture,
/// or `None` if the track stays without one.
fn with_art(rig: &Rig, fake: &Fake, title: &'static str, url: String) -> Option<UiContent> {
    fake.change(|s| {
        s.title = title;
        s.art_url = Some(url);
    });
    let first = rig.titled(title);
    if first.image.is_some() {
        return Some(first);
    }
    let end = Instant::now() + Duration::from_secs(7);
    while let Ok(c) = rig.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
        if c.image.is_some() {
            return Some(c);
        }
    }
    None
}

#[test]
fn local_and_data_covers() {
    let bus = bus!();
    let fake = Fake::start(&bus, "fake", State::default());
    let rig = Rig::new(&bus, Settings::default());
    rig.titled("Song");
    let folder = rig.dir.path().join("my covers");
    std::fs::create_dir(&folder).expect("folder");
    let small = folder.join("small.png");
    std::fs::write(&small, png(64)).expect("write");

    // As it is, encoded or not.
    let encoded = format!("file://{}", small.display()).replace(' ', "%20");
    let c = with_art(&rig, &fake, "Encoded", encoded).expect("cover");
    assert_eq!(path(&c), small.to_str().expect("utf-8"));
    let c = with_art(&rig, &fake, "Raw", format!("file://{}", small.display())).expect("cover");
    assert_eq!(path(&c), small.to_str().expect("utf-8"));

    // A large one is made small.
    let large = folder.join("large.png");
    std::fs::write(&large, png(1500)).expect("write");
    let c = with_art(&rig, &fake, "Large", format!("file://{}", large.display())).expect("cover");
    assert_ne!(path(&c), large.to_str().expect("utf-8"));
    assert_eq!(image::image_dimensions(path(&c)).expect("png"), (384, 384));

    let data = format!(
        "data:image/png;base64,{}",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png(32))
    );
    let c = with_art(&rig, &fake, "Data", data).expect("cover");
    assert_eq!(image::image_dimensions(path(&c)).expect("png"), (32, 32));

    // Not a regular file, too large, not there, not a picture.
    let huge = folder.join("huge.png");
    std::fs::File::create(&huge).and_then(|f| f.set_len(6 << 20)).expect("huge");
    let text = folder.join("text.png");
    std::fs::write(&text, "not a picture").expect("write");
    for (url, why) in [
        (format!("file://{}", folder.display()), "no such local file"),
        ("file:///dev/zero".to_owned(), "no such local file"),
        ("file://elsewhere/x.png".to_owned(), "no such local file"),
        (format!("file://{}", huge.display()), "fitting size"),
        ("file:///nowhere/x.png".to_owned(), "no such local file"),
        (format!("file://{}", text.display()), "not a picture"),
        ("ftp://example.org/x.png".to_owned(), "unknown kind"),
    ] {
        refused(&url, why);
    }
    // And the track is shown without one.
    fake.change(|s| {
        s.title = "Text";
        s.art_url = Some(format!("file://{}", text.display()));
    });
    rig.titled("Text");
    thread::sleep(Duration::from_millis(500));
    assert!(rig.rx.try_iter().all(|c| c.image.is_none()));
}

fn refused(url: &str, why: &str) {
    match load(&Art::Url(url.into())) {
        Err(e) => assert!(e.contains(why), "{url}: {e}"),
        Ok(cover) => panic!("{url} gave {cover:?}"),
    }
}

/// Answers by the path asked for; keeps the request headers.
fn serve_http(picture: Vec<u8>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let (picture, log) = (picture.clone(), log.clone());
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                log.lock().unwrap_or_else(PoisonError::into_inner).push(head.clone());
                let path = head.split_whitespace().nth(1).unwrap_or_default().to_owned();
                let mut send = |status: &str, headers: &str, body: &[u8]| {
                    let _ = write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n");
                    let _ = stream.write_all(body);
                };
                let image = "Content-Type: image/png\r\n";
                if let Some(n) = path.strip_prefix("/hop/") {
                    let n: u32 = n.parse().expect("number");
                    let to = if n == 0 { "/ok.png".to_owned() } else { format!("/hop/{}", n - 1) };
                    send("302 Found", &format!("Location: {to}\r\nContent-Length: 0\r\n"), b"");
                    return;
                }
                match path.split('?').next().unwrap_or_default() {
                    "/ok.png" => send(
                        "200 OK",
                        &format!("{image}Content-Length: {}\r\n", picture.len()),
                        &picture,
                    ),
                    "/said-large" => {
                        send("200 OK", &format!("{image}Content-Length: 6000000\r\n"), &picture);
                    }
                    // No length said: a picture followed by more than the limit.
                    "/large" => {
                        let mut body = picture.clone();
                        body.resize(6 << 20, 0);
                        send("200 OK", image, &body);
                    }
                    "/slow" => {
                        send("200 OK", image, &picture[..10]);
                        for byte in &picture[10..] {
                            thread::sleep(Duration::from_millis(500));
                            if stream.write_all(&[*byte]).is_err() {
                                break;
                            }
                        }
                    }
                    "/page" => send("200 OK", "Content-Type: text/html\r\n", &picture),
                    "/to-file" => send("302 Found", "Location: file:///etc/hostname\r\n", b""),
                    _ => send("404 Not Found", image, &picture),
                }
            });
        }
    });
    (base, seen)
}

#[test]
fn covers_from_the_web_within_the_limits() {
    let bus = bus!();
    let fake = Fake::start(&bus, "fake", State::default());
    let rig = Rig::new(&bus, Settings::default());
    rig.titled("Song");
    let (base, seen) = serve_http(png(600));

    let c = with_art(&rig, &fake, "Fine", format!("{base}/ok.png")).expect("cover");
    let file = path(&c).to_owned();
    assert!(std::path::Path::new(&file).starts_with(rig.dir.path()), "{file}");
    assert_eq!(image::image_dimensions(&file).expect("png"), (384, 384));
    let head = seen.lock().unwrap_or_else(PoisonError::into_inner)[0].to_lowercase();
    assert!(head.contains("user-agent: mozilla/5.0\r\n"), "{head}");
    assert!(!head.contains("cookie") && !head.contains("referer"), "{head}");

    let c = with_art(&rig, &fake, "Three", format!("{base}/hop/2")).expect("three redirects");
    assert!(c.image.is_some());
    for (rest, why) in [
        ("/hop/3", "too many redirects"),
        ("/said-large", "too large"),
        ("/large", "too large"),
        ("/page", "did not send a picture"),
        ("/nothing", "answered 404"),
        ("/to-file", "only http"),
    ] {
        refused(&format!("{base}{rest}"), why);
    }

    // A download that does not end is given up after its time.
    let asked = Instant::now();
    refused(&format!("{base}/slow"), "");
    let took = asked.elapsed();
    assert!((Duration::from_secs(5)..Duration::from_secs(7)).contains(&took), "{took:?}");
    // The track does not wait for its picture.
    let asked = Instant::now();
    fake.change(|s| {
        s.title = "Slow";
        s.art_url = Some(format!("{base}/slow?again"));
    });
    assert_eq!(rig.titled("Slow").image, None);
    assert!(asked.elapsed() < Duration::from_secs(2));

    let folder = std::path::Path::new(&file).parent().expect("folder").to_owned();
    rig.music.stop();
    assert!(!folder.exists());
}

//! The decisions of the player, without IO: which player is shown, what the centre of the wheel
//! is told, and what the mouse does. Time is passed in.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use haven_plugin_sdk::protocol::{HubInput, ImageRef, UiContent, UiInputParams};

use crate::player::{Art, Command, Snapshot, Status};
use crate::settings::{Action, Scroll, Settings};

/// One notch of the wheel with `scroll = "seek"`.
const SEEK_STEP_MS: f64 = 5000.0;
/// A position this far from where haven counts to by itself is sent again.
const POSITION_DRIFT_MS: u64 = 1100;
const HINT_GAP: &str = "  ·  ";
/// Pictures remembered before the list is started over.
const MAX_COVERS: usize = 64;

/// Which picture: the same address can hold another picture for another track.
pub type ArtId = u64;

#[derive(Debug)]
pub enum Event {
    /// The whole state of a player, new or known.
    Player(String, Box<Snapshot>),
    /// The player jumped to a position.
    Position { player: String, position_ms: u64 },
    Gone(String),
    /// Every player is gone (the connection to them was lost).
    Reset,
    Shown(bool),
    /// The mouse; the answer says whether to close the menu.
    Input(Box<UiInputParams>, Sender<bool>),
    Settings(Box<Settings>),
    /// A picture is ready, or could not be had.
    Cover(ArtId, Option<String>),
    /// Send what is shown once more.
    Republish,
    /// A cover thread is done. The runtime stores the picture and turns this into `Cover`.
    Loaded(ArtId, Option<crate::cover::Cover>),
    /// End the runtime; answered once it has cleaned up.
    Stop(Sender<()>),
}

#[derive(Debug)]
pub enum Effect {
    Publish(Box<UiContent>),
    Send(String, Command),
    /// Get the picture and report it with [`Event::Cover`].
    Fetch(ArtId, Art),
    /// The answer of an input.
    Answer(Sender<bool>, bool),
}

struct Player {
    snap: Snapshot,
    /// Order in which the players began to play.
    started: u64,
    paused: Instant,
}

#[derive(Default)]
pub struct Engine {
    settings: Settings,
    players: BTreeMap<String, Player>,
    started: u64,
    shown: bool,
    /// The last content sent and when.
    sent: Option<(UiContent, Instant)>,
    /// Pictures asked for; `None` inside = on its way or not to be had.
    covers: BTreeMap<ArtId, Option<String>>,
    /// The next state of this player is sent whatever it says (asked for on opening).
    fresh: Option<String>,
    /// Parts of a notch not acted on yet.
    notches: f64,
}

fn hash(parts: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

/// The track id told to haven: short whatever the player's own is.
fn track_id(player: &str, track: &str) -> String {
    format!("{:016x}", hash((player, track)))
}

fn art_id(snap: &Snapshot) -> Option<ArtId> {
    match &snap.art {
        Art::None => None,
        // A local file may be written over for each track.
        Art::Url(u) if u.starts_with("file:") => Some(hash((&**u, &snap.track))),
        Art::Url(u) => Some(hash(&**u)),
        Art::Bytes(b) => Some(hash(&**b)),
    }
}

impl Engine {
    pub fn new(settings: Settings) -> Self {
        Self { settings, ..Self::default() }
    }

    pub fn handle(&mut self, event: Event, now: Instant) -> Vec<Effect> {
        let mut out = Vec::new();
        let mut force = false;
        match event {
            Event::Player(name, snap) => {
                force = self.fresh.as_ref() == Some(&name);
                if force {
                    self.fresh = None;
                }
                self.update(name, *snap, now);
            }
            Event::Position { player, position_ms } => {
                if let Some(p) = self.players.get_mut(&player) {
                    p.snap.position_ms = position_ms;
                    p.snap.at = now;
                }
            }
            Event::Gone(name) => {
                self.players.remove(&name);
            }
            Event::Reset => self.players.clear(),
            Event::Shown(shown) => {
                self.shown = shown;
                self.notches = 0.0;
                self.fresh = None;
                if shown {
                    // At once from what is known, then again with a fresh position.
                    force = true;
                    if let Some(name) = self.current(now) {
                        self.fresh = Some(name.clone());
                        out.push(Effect::Send(name, Command::Refresh));
                    }
                }
            }
            Event::Input(params, answer) => self.input(*params, answer, now, &mut out),
            Event::Settings(settings) => self.settings = *settings,
            Event::Cover(id, path) => {
                if let Some(slot) = self.covers.get_mut(&id) {
                    *slot = path;
                }
            }
            Event::Republish => force = self.sent.is_some(),
            // The runtime's own.
            Event::Loaded(..) | Event::Stop(_) => {}
        }
        self.publish(now, force, &mut out);
        out
    }

    /// The next moment something changes without an event: a paused track is not kept longer.
    pub fn deadline(&self, now: Instant) -> Option<Instant> {
        let name = self.current(now)?;
        let p = self.players.get(&name)?;
        (p.snap.status == Status::Paused).then(|| p.paused + self.keep_paused())
    }

    /// Forgets the pictures that are not on the disk any more.
    pub fn forget_covers(&mut self, gone: &[ArtId]) {
        for id in gone {
            self.covers.remove(id);
        }
    }

    fn keep_paused(&self) -> Duration {
        Duration::from_secs_f64(self.settings.keep_paused_min * 60.0)
    }

    fn update(&mut self, name: String, snap: Snapshot, now: Instant) {
        let before = self.players.get(&name).map(|p| p.snap.status);
        if snap.status == Status::Playing && before != Some(Status::Playing) {
            self.started += 1;
        }
        let started = self.started;
        let player = self.players.entry(name).or_insert_with(|| Player {
            snap: Snapshot::default(),
            started: 0,
            paused: now,
        });
        if snap.status == Status::Playing && before != Some(Status::Playing) {
            player.started = started;
        }
        if snap.status == Status::Paused && before != Some(Status::Paused) {
            player.paused = now;
        }
        player.snap = snap;
    }

    /// The player that began to play last; without one that plays, the one paused last, for a
    /// while.
    pub fn current(&self, now: Instant) -> Option<String> {
        let usable = || {
            self.players
                .iter()
                .filter(|(_, p)| !p.snap.track.is_empty() && !self.settings.ignores(&p.snap.names))
        };
        usable()
            .filter(|(_, p)| p.snap.status == Status::Playing)
            .max_by_key(|(_, p)| p.started)
            .or_else(|| {
                usable()
                    .filter(|(_, p)| p.snap.status == Status::Paused)
                    .max_by_key(|(_, p)| (p.paused, p.started))
                    .filter(|(_, p)| now.saturating_duration_since(p.paused) < self.keep_paused())
            })
            .map(|(name, _)| name.clone())
    }

    fn content(&mut self, now: Instant, out: &mut Vec<Effect>) -> UiContent {
        let Some(name) = self.current(now) else {
            return UiContent::default();
        };
        let Some(snap) = self.players.get(&name).map(|p| p.snap.clone()) else {
            return UiContent::default();
        };
        let image = art_id(&snap).and_then(|id| {
            if self.covers.len() >= MAX_COVERS && !self.covers.contains_key(&id) {
                self.covers.clear();
            }
            let known = self.covers.entry(id).or_insert_with(|| {
                out.push(Effect::Fetch(id, snap.art.clone()));
                None
            });
            known.clone().map(ImageRef::File)
        });
        let title = if snap.title.is_empty() {
            snap.names.first().cloned().unwrap_or_default()
        } else {
            snap.title.clone()
        };
        UiContent {
            track: Some(track_id(&name, &snap.track)),
            title: Some(title),
            subtitle: (!snap.artist.is_empty()).then(|| snap.artist.clone()),
            state: Some(if snap.status == Status::Playing { "playing" } else { "paused" }.to_owned()),
            position_ms: Some(snap.position_at(now) as f64),
            length_ms: snap.length_ms.map(|l| l as f64),
            rate: Some(snap.rate as f32),
            can_seek: Some(snap.can_seek && snap.length_ms.is_some()),
            volume: snap.volume.map(|v| v.clamp(0.0, 1.0) as f32),
            hint: self.hint(&snap),
            image,
            ..UiContent::default()
        }
    }

    /// Words for what the buttons do now.
    fn hint(&self, snap: &Snapshot) -> Option<String> {
        let button = |label: &str, action: Action| {
            let word = match action {
                Action::PlayPause if snap.status == Status::Playing => "pause",
                Action::PlayPause => "play",
                Action::Next if snap.can_next => "next",
                Action::Previous if snap.can_previous => "previous",
                Action::Open if snap.can_raise => "open player",
                _ => return None,
            };
            Some(format!("{label}: {word}"))
        };
        let wheel = match self.settings.scroll {
            Scroll::Volume if snap.volume.is_some() => Some("Wheel: volume"),
            Scroll::Track if snap.can_next || snap.can_previous => Some("Wheel: change track"),
            Scroll::Seek if snap.can_seek => Some("Wheel: move in track"),
            _ => None,
        };
        let parts: Vec<String> = [
            button("Click", self.settings.click),
            wheel.map(str::to_owned),
            button("Right", self.settings.right),
            button("Middle", self.settings.middle),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(HINT_GAP))
    }

    /// Sends the content if it says something new.
    fn publish(&mut self, now: Instant, force: bool, out: &mut Vec<Effect>) {
        let content = self.content(now, out);
        let new = match &self.sent {
            None => content.track.is_some(),
            Some(_) if force => true,
            Some((old, at)) => {
                let counted = old.position_ms.map_or(0.0, |p| {
                    if old.state.as_deref() == Some("playing") {
                        let passed = now.saturating_duration_since(*at).as_secs_f64();
                        p + passed * 1000.0 * f64::from(old.rate.unwrap_or(1.0))
                    } else {
                        p
                    }
                });
                let counted = old.length_ms.map_or(counted, |l| counted.min(l));
                let drift = (content.position_ms.unwrap_or(0.0) - counted).abs();
                let same = UiContent { position_ms: old.position_ms, ..content.clone() } == *old;
                !same || (content.track.is_some() && drift > POSITION_DRIFT_MS as f64)
            }
        };
        if new {
            self.sent = Some((content.clone(), now));
            out.push(Effect::Publish(Box::new(content)));
        }
    }

    fn input(
        &mut self,
        params: UiInputParams,
        answer: Sender<bool>,
        now: Instant,
        out: &mut Vec<Effect>,
    ) {
        let Some(name) = self.current(now) else {
            out.push(Effect::Answer(answer, false));
            return;
        };
        let (click, right, middle) =
            (self.settings.click, self.settings.right, self.settings.middle);
        let action = match params.input.kind {
            HubInput::Click => click,
            HubInput::Right => right,
            HubInput::Middle => middle,
            HubInput::Next => Action::Next,
            HubInput::Previous => Action::Previous,
            HubInput::Wheel => {
                self.wheel(&name, params.input.delta.map_or(0.0, f64::from), now, out);
                Action::None
            }
            HubInput::Seek => {
                if let Some(to) = params.position_ms {
                    self.seek(&name, params.track.as_deref(), to, now, out);
                }
                Action::None
            }
        };
        let command = match action {
            Action::PlayPause => Command::PlayPause,
            Action::Next => Command::Next,
            Action::Previous => Command::Previous,
            Action::Open => {
                // The backend answers, once it knows.
                out.push(Effect::Send(name, Command::Raise(answer)));
                return;
            }
            Action::None => {
                out.push(Effect::Answer(answer, false));
                return;
            }
        };
        out.push(Effect::Send(name, command));
        out.push(Effect::Answer(answer, false));
    }

    /// A finished turn: only for the track the hand was on.
    fn seek(
        &mut self,
        name: &str,
        track: Option<&str>,
        to: u64,
        now: Instant,
        out: &mut Vec<Effect>,
    ) {
        let Some(p) = self.players.get_mut(name) else {
            return;
        };
        let same = track == Some(track_id(name, &p.snap.track).as_str());
        let Some(length) = p.snap.length_ms.filter(|_| same && p.snap.can_seek) else {
            return;
        };
        let to = to.min(length);
        p.snap.position_ms = to;
        p.snap.at = now;
        let track_ref = p.snap.track_ref.clone();
        out.push(Effect::Send(
            name.to_owned(),
            Command::SeekTo { position_ms: to, track_ref },
        ));
    }

    fn wheel(&mut self, name: &str, delta: f64, now: Instant, out: &mut Vec<Effect>) {
        let Some(p) = self.players.get_mut(name) else {
            return;
        };
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        let delta = delta.clamp(-100.0, 100.0);
        // Whole notches; a touchpad sends parts of one.
        let mut whole = || {
            if self.notches * delta < 0.0 {
                self.notches = 0.0;
            }
            self.notches += delta;
            let n = self.notches.trunc();
            self.notches -= n;
            n
        };
        match self.settings.scroll {
            Scroll::Volume => {
                let Some(old) = p.snap.volume else {
                    return;
                };
                // A player louder than 100 % is not turned down by turning up.
                let new = (old + delta * self.settings.volume_step / 100.0)
                    .clamp(0.0, old.max(1.0));
                if (new - old).abs() > f64::EPSILON {
                    p.snap.volume = Some(new);
                    out.push(Effect::Send(name.to_owned(), Command::Volume(new)));
                }
            }
            Scroll::Track => {
                let n = whole();
                if n != 0.0 {
                    let command = if n > 0.0 { Command::Next } else { Command::Previous };
                    out.push(Effect::Send(name.to_owned(), command));
                }
            }
            Scroll::Seek => {
                let n = whole();
                if n != 0.0 && p.snap.can_seek {
                    let by = (n * SEEK_STEP_MS) as i64;
                    let to = p.snap.position_at(now).saturating_add_signed(by);
                    p.snap.position_ms = p.snap.length_ms.map_or(to, |l| to.min(l));
                    p.snap.at = now;
                    out.push(Effect::Send(name.to_owned(), Command::SeekBy(by)));
                }
            }
            Scroll::None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use haven_plugin_sdk::protocol::{Surface, UiInput};

    use super::*;

    fn snap(status: Status, title: &str) -> Snapshot {
        Snapshot {
            names: vec!["p".to_owned()],
            status,
            track: title.to_owned(),
            title: title.to_owned(),
            length_ms: Some(100_000),
            can_seek: true,
            volume: Some(0.5),
            ..Snapshot::default()
        }
    }

    fn put(e: &mut Engine, name: &str, s: Snapshot, now: Instant) -> Vec<Effect> {
        e.handle(Event::Player(name.to_owned(), Box::new(s)), now)
    }

    fn published(effects: &[Effect]) -> Option<&UiContent> {
        effects.iter().find_map(|e| match e {
            Effect::Publish(c) => Some(&**c),
            _ => None,
        })
    }

    fn input(e: &mut Engine, kind: HubInput, delta: Option<f32>, now: Instant) -> Vec<Effect> {
        let (tx, _rx) = mpsc::channel();
        let params = UiInputParams {
            input: UiInput { surface: Surface::Hub, kind, delta },
            track: None,
            position_ms: None,
        };
        e.handle(Event::Input(Box::new(params), tx), now)
    }

    #[test]
    fn the_last_started_wins_then_the_other_then_the_last_paused() {
        let now = Instant::now();
        let mut e = Engine::new(Settings::default());
        put(&mut e, "a", snap(Status::Playing, "a"), now);
        put(&mut e, "b", snap(Status::Playing, "b"), now);
        assert_eq!(e.current(now).as_deref(), Some("b"));
        // News from the older one do not make it the newer.
        put(&mut e, "a", snap(Status::Playing, "a2"), now);
        assert_eq!(e.current(now).as_deref(), Some("b"));
        put(&mut e, "b", snap(Status::Paused, "b"), now + Duration::from_secs(1));
        assert_eq!(e.current(now).as_deref(), Some("a"));
        put(&mut e, "a", snap(Status::Paused, "a"), now + Duration::from_secs(2));
        assert_eq!(e.current(now + Duration::from_secs(2)).as_deref(), Some("a"));
    }

    #[test]
    fn a_paused_track_is_kept_for_the_set_time() {
        let now = Instant::now();
        let mut e = Engine::new(Settings { keep_paused_min: 2.0, ..Settings::default() });
        put(&mut e, "a", snap(Status::Paused, "a"), now);
        assert_eq!(e.deadline(now), Some(now + Duration::from_secs(120)));
        assert!(e.current(now + Duration::from_secs(119)).is_some());
        let out = e.handle(Event::Republish, now + Duration::from_secs(120));
        assert_eq!(published(&out).and_then(|c| c.track.clone()), None);
        assert_eq!(e.deadline(now + Duration::from_secs(120)), None);
        let mut never = Engine::new(Settings { keep_paused_min: 0.0, ..Settings::default() });
        put(&mut never, "a", snap(Status::Paused, "a"), now);
        assert!(never.current(now).is_none());
    }

    #[test]
    fn only_news_are_sent() {
        let now = Instant::now();
        let mut e = Engine::new(Settings::default());
        let mut s = snap(Status::Playing, "a");
        s.at = now;
        assert!(published(&put(&mut e, "a", s.clone(), now)).is_some());
        // Three seconds on, at the position haven has counted to by itself.
        let later = now + Duration::from_secs(3);
        s.at = later;
        s.position_ms = 3000;
        assert!(published(&put(&mut e, "a", s.clone(), later)).is_none());
        s.position_ms = 40_000;
        assert!(published(&put(&mut e, "a", s, later)).is_some());
    }

    #[test]
    fn the_hint_follows_the_settings_and_the_player() {
        let now = Instant::now();
        let hint = |settings: Settings, s: Snapshot| {
            let mut e = Engine::new(settings);
            published(&put(&mut e, "a", s, now)).and_then(|c| c.hint.clone())
        };
        assert_eq!(
            hint(Settings::default(), snap(Status::Playing, "a")).as_deref(),
            Some("Click: pause  ·  Wheel: volume  ·  Right: next  ·  Middle: previous")
        );
        let settings = Settings {
            click: Action::PlayPause,
            right: Action::None,
            middle: Action::Open,
            scroll: Scroll::None,
            ..Settings::default()
        };
        // It cannot be brought to the front, so that is not promised.
        assert_eq!(
            hint(settings.clone(), snap(Status::Paused, "a")).as_deref(),
            Some("Click: play")
        );
        let silent = Settings { click: Action::None, middle: Action::None, ..settings };
        assert_eq!(hint(silent, snap(Status::Paused, "a")), None);
    }

    #[test]
    fn parts_of_a_notch_add_up() {
        let now = Instant::now();
        let mut e = Engine::new(Settings { scroll: Scroll::Track, ..Settings::default() });
        put(&mut e, "a", snap(Status::Playing, "a"), now);
        let sent = |out: Vec<Effect>| {
            out.into_iter().filter(|e| matches!(e, Effect::Send(..))).count()
        };
        assert_eq!(sent(input(&mut e, HubInput::Wheel, Some(0.4), now)), 0);
        assert_eq!(sent(input(&mut e, HubInput::Wheel, Some(0.4), now)), 0);
        assert_eq!(sent(input(&mut e, HubInput::Wheel, Some(0.4), now)), 1);
    }

    #[test]
    fn nothing_to_show_takes_no_input() {
        let mut e = Engine::new(Settings::default());
        let out = input(&mut e, HubInput::Click, None, Instant::now());
        assert!(matches!(out.as_slice(), [Effect::Answer(_, false)]));
    }
}

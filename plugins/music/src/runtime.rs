//! The one thread that runs the engine: it takes the events, carries out what the engine
//! decides and waits for the next one. Nothing is polled; with nothing going on it sleeps.

use std::collections::BTreeSet;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use haven_plugin_sdk::protocol::{UiContent, UiInputParams};

use crate::cover::{self, Cache, Cover};
use crate::engine::{ArtId, Effect, Engine, Event};
use crate::player::{Art, Backend};
use crate::settings::Settings;

/// Longest wait for the answer of an input.
const ANSWER_WAIT: Duration = Duration::from_millis(2500);
/// haven takes no content before the plugin has answered `initialize`: what was found by then
/// is sent once more.
const REPEAT_AFTER: Duration = Duration::from_millis(500);
/// Pictures on their way at the same time.
const MAX_FETCHES: usize = 4;

/// The handle of a running player.
#[derive(Clone)]
pub struct Music(Sender<Event>);

impl Music {
    /// `backend` gets the sender of the events it has to report to; `publish` is called with
    /// each new content.
    pub fn start(
        settings: Settings,
        cache: Cache,
        backend: impl FnOnce(Sender<Event>) -> Box<dyn Backend>,
        publish: impl Fn(&UiContent) + Send + 'static,
    ) -> std::io::Result<Music> {
        let (tx, rx) = mpsc::channel();
        let backend = backend(tx.clone());
        let events = tx.clone();
        thread::Builder::new()
            .name("player".to_owned())
            .spawn(move || run(settings, cache, &*backend, &publish, &events, &rx))?;
        Ok(Music(tx))
    }

    pub fn shown(&self, shown: bool) {
        let _ = self.0.send(Event::Shown(shown));
    }

    pub fn settings(&self, settings: Settings) {
        let _ = self.0.send(Event::Settings(Box::new(settings)));
    }

    /// Returns true if the menu should close.
    pub fn input(&self, params: UiInputParams) -> bool {
        let (tx, rx) = mpsc::channel();
        if self.0.send(Event::Input(Box::new(params), tx)).is_err() {
            return false;
        }
        rx.recv_timeout(ANSWER_WAIT).unwrap_or(false)
    }

    /// Ends the thread and removes the folder of pictures.
    pub fn stop(&self) {
        let (tx, rx) = mpsc::channel();
        if self.0.send(Event::Stop(tx)).is_ok() {
            let _ = rx.recv_timeout(ANSWER_WAIT);
        }
    }
}

fn run(
    settings: Settings,
    mut cache: Cache,
    backend: &dyn Backend,
    publish: &dyn Fn(&UiContent),
    events: &Sender<Event>,
    rx: &Receiver<Event>,
) {
    let mut engine = Engine::new(settings);
    let mut fetching: BTreeSet<ArtId> = BTreeSet::new();
    let mut repeat = Some(Instant::now() + REPEAT_AFTER);
    loop {
        let now = Instant::now();
        let deadline = [engine.deadline(now), repeat].into_iter().flatten().min();
        let event = match deadline {
            None => match rx.recv() {
                Ok(e) => e,
                Err(_) => return,
            },
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(now)) {
                Ok(e) => e,
                Err(RecvTimeoutError::Timeout) => {
                    repeat = repeat.filter(|r| *r > Instant::now());
                    Event::Republish
                }
                Err(RecvTimeoutError::Disconnected) => return,
            },
        };
        let event = match event {
            Event::Stop(done) => {
                drop(cache);
                let _ = done.send(());
                return;
            }
            Event::Cover(id, path) => {
                fetching.remove(&id);
                Event::Cover(id, path)
            }
            // The cover thread's own report: the cache belongs to this thread.
            Event::Loaded(id, cover) => {
                fetching.remove(&id);
                let (path, gone) = match cover {
                    Some(c) => cache.store(id, c),
                    None => (None, Vec::new()),
                };
                engine.forget_covers(&gone);
                Event::Cover(id, path)
            }
            other => other,
        };
        for effect in engine.handle(event, Instant::now()) {
            match effect {
                Effect::Publish(content) => publish(&content),
                Effect::Send(player, command) => backend.send(&player, command),
                Effect::Answer(to, close) => {
                    let _ = to.send(close);
                }
                Effect::Fetch(id, art) => fetch(id, art, &mut fetching, events, &mut engine),
            }
        }
    }
}

fn fetch(
    id: ArtId,
    art: Art,
    fetching: &mut BTreeSet<ArtId>,
    events: &Sender<Event>,
    engine: &mut Engine,
) {
    if fetching.len() >= MAX_FETCHES {
        // Asked for again with the next change.
        engine.forget_covers(&[id]);
        return;
    }
    fetching.insert(id);
    let events = events.clone();
    let spawned = thread::Builder::new().name("cover".to_owned()).spawn(move || {
        let cover: Option<Cover> = match cover::load(&art) {
            Ok(c) => Some(c),
            Err(e) => {
                haven_plugin_sdk::log_stderr(
                    haven_plugin_sdk::protocol::host_api::LogLevel::Info,
                    &format!("no cover: {e}"),
                );
                None
            }
        };
        let _ = events.send(Event::Loaded(id, cover));
    });
    if spawned.is_err() {
        fetching.remove(&id);
    }
}

//! Linux: the players of the session bus (MPRIS). One thread watches the bus, each player has a
//! thread of its own, so that a player that hangs holds up nobody else. Every call has a time
//! limit.
//!
//! <https://specifications.freedesktop.org/mpris/latest/>

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use haven_plugin_sdk::log_stderr;
use haven_plugin_sdk::protocol::host_api::LogLevel;
use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::{DynamicType, ObjectPath, OwnedValue, Value};

use crate::engine::Event;
use crate::player::{Art, Backend, Command, Snapshot, Status, clean};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// Only mirrors the other players.
const MIRROR: &str = "org.mpris.MediaPlayer2.playerctld";
const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const DBUS: &str = "org.freedesktop.DBus";
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

const CALL_TIME: Duration = Duration::from_secs(1);
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(30);
/// Longest address of a picture kept (a `data:` one holds the picture).
const MAX_ART_BYTES: usize = 8 * 1024 * 1024;
const MAX_ID_BYTES: usize = 1024;
const MAX_PLAYERS: usize = 32;

/// A player's thread as the others see it.
struct Handle {
    jobs: Sender<Command>,
    /// Its name on the bus now.
    owner: String,
}

type Players = Arc<Mutex<BTreeMap<String, Handle>>>;

fn lock(players: &Players) -> MutexGuard<'_, BTreeMap<String, Handle>> {
    players.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Mpris(Players);

impl Backend for Mpris {
    fn send(&self, player: &str, command: Command) {
        let jobs = lock(&self.0).get(player).map(|h| h.jobs.clone());
        match jobs {
            Some(jobs) => {
                let _ = jobs.send(command);
            }
            None => {
                if let Command::Raise(answer) = command {
                    let _ = answer.send(false);
                }
            }
        }
    }
}

/// Watches the bus at `address` (`None`: the session bus) for as long as the process runs.
pub fn start(address: Option<String>, events: Sender<Event>) -> Mpris {
    let players = Players::default();
    let shared = players.clone();
    let spawned = thread::Builder::new()
        .name("bus".to_owned())
        .spawn(move || watch(address.as_deref(), &shared, &events));
    if let Err(e) = spawned {
        log_stderr(LogLevel::Error, &format!("cannot start the bus thread: {e}"));
    }
    Mpris(players)
}

fn connect(address: Option<&str>) -> zbus::Result<Connection> {
    match address {
        Some(a) => Builder::address(a)?,
        None => Builder::session()?,
    }
    .method_timeout(CALL_TIME)
    .build()
}

/// Connects, and connects again with a growing pause when the bus is lost.
fn watch(address: Option<&str>, players: &Players, events: &Sender<Event>) {
    let mut pause = FIRST_RETRY;
    let mut said = false;
    loop {
        let served = connect(address).and_then(|bus| {
            pause = FIRST_RETRY;
            said = false;
            serve(&bus, players, events)
        });
        lock(players).clear();
        if events.send(Event::Reset).is_err() {
            return;
        }
        if !said {
            said = true;
            let why = served.err().map_or_else(|| "it ended".to_owned(), |e| e.to_string());
            log_stderr(LogLevel::Warn, &format!("no session bus ({why}); trying again"));
        }
        thread::sleep(pause);
        pause = (pause * 2).min(LAST_RETRY);
    }
}

fn call<B: zbus::export::serde::Serialize + DynamicType>(
    bus: &Connection,
    to: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> zbus::Result<zbus::Message> {
    bus.call_method(Some(to), path, Some(interface), method, body)
}

/// Returns when the connection is gone.
fn serve(bus: &Connection, players: &Players, events: &Sender<Event>) -> zbus::Result<()> {
    // The messages are read on a thread of their own from the start: unread ones would stop the
    // answers of the calls made here.
    let messages = MessageIterator::from(bus);
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("signals".to_owned())
        .spawn(move || {
            for message in messages {
                let Ok(message) = message else { break };
                if message.message_type() == Type::Signal && tx.send(message).is_err() {
                    break;
                }
            }
        })
        .map_err(|e| zbus::Error::Failure(e.to_string()))?;

    for rule in [
        format!("type='signal',interface='{PROPERTIES}',member='PropertiesChanged',path='{PATH}'"),
        format!("type='signal',interface='{PLAYER}',member='Seeked',path='{PATH}'"),
        format!(
            "type='signal',sender='{DBUS}',interface='{DBUS}',member='NameOwnerChanged',\
             arg0namespace='{ROOT}'"
        ),
    ] {
        call(bus, DBUS, "/org/freedesktop/DBus", DBUS, "AddMatch", &(rule,))?;
    }
    let reply = call(bus, DBUS, "/org/freedesktop/DBus", DBUS, "ListNames", &())?;
    let names: Vec<String> = reply.body().deserialize()?;
    for name in names {
        if name.starts_with(PREFIX) {
            let owner = call(bus, DBUS, "/org/freedesktop/DBus", DBUS, "GetNameOwner", &(&name,))
                .and_then(|r| r.body().deserialize::<String>());
            if let Ok(owner) = owner {
                add(bus, players, events, &name, owner);
            }
        }
    }
    for message in rx {
        signal(bus, players, events, &message);
    }
    Ok(())
}

fn signal(bus: &Connection, players: &Players, events: &Sender<Event>, message: &zbus::Message) {
    let header = message.header();
    let member = header.member().map(|m| m.as_str().to_owned()).unwrap_or_default();
    let sender = header.sender().map(|s| s.as_str().to_owned()).unwrap_or_default();
    if member == "NameOwnerChanged" {
        if sender != DBUS {
            return;
        }
        let Ok((name, _, new)) = message.body().deserialize::<(String, String, String)>() else {
            return;
        };
        if !name.starts_with(PREFIX) {
            return;
        }
        if lock(players).remove(&name).is_some() {
            let _ = events.send(Event::Gone(name.clone()));
        }
        if !new.is_empty() {
            add(bus, players, events, &name, new);
        }
        return;
    }
    let of_sender: Vec<(String, Sender<Command>)> = lock(players)
        .iter()
        .filter(|(_, h)| h.owner == sender)
        .map(|(n, h)| (n.clone(), h.jobs.clone()))
        .collect();
    for (name, jobs) in of_sender {
        if member == "Seeked" {
            if let Ok(position) = message.body().deserialize::<i64>() {
                let position_ms = u64::try_from(position / 1000).unwrap_or(0);
                let _ = events.send(Event::Position { player: name, position_ms });
            }
        } else {
            let _ = jobs.send(Command::Refresh);
        }
    }
}

fn add(bus: &Connection, players: &Players, events: &Sender<Event>, name: &str, owner: String) {
    let mut held = lock(players);
    if name == MIRROR
        || name.starts_with(&format!("{MIRROR}."))
        || held.len() >= MAX_PLAYERS
        || held.contains_key(name)
    {
        return;
    }
    let (jobs, queue) = mpsc::channel();
    let _ = jobs.send(Command::Refresh);
    let worker = Worker {
        bus: bus.clone(),
        name: name.to_owned(),
        owner: owner.clone(),
        players: players.clone(),
        events: events.clone(),
        root: None,
    };
    let spawned = thread::Builder::new().name("player-bus".to_owned()).spawn(move || {
        worker.run(&queue);
    });
    match spawned {
        Ok(_) => {
            held.insert(name.to_owned(), Handle { jobs, owner });
        }
        Err(e) => log_stderr(LogLevel::Error, &format!("cannot start a player thread: {e}")),
    }
}

/// What the player says about itself (`org.mpris.MediaPlayer2`), read once.
#[derive(Clone, Default)]
struct Root {
    names: Vec<String>,
    can_raise: bool,
}

struct Worker {
    bus: Connection,
    name: String,
    owner: String,
    players: Players,
    events: Sender<Event>,
    root: Option<Root>,
}

impl Worker {
    /// Ends when the player is taken out of the list (the sender of the queue goes).
    fn run(mut self, queue: &Receiver<Command>) {
        let mut stale = false;
        loop {
            let command = if let Ok(c) = queue.try_recv() {
                c
            } else {
                // Read only with nothing else waiting: a state read between two commands would
                // undo the second one on screen.
                if stale {
                    stale = false;
                    self.refresh();
                    continue;
                }
                let Ok(c) = queue.recv() else { return };
                c
            };
            if lock(&self.players).get(&self.name).is_none_or(|h| h.owner != self.owner) {
                return;
            }
            stale |= !matches!(command, Command::Raise(_));
            self.carry_out(command);
        }
    }

    fn carry_out(&self, command: Command) {
        let result = match command {
            Command::Refresh => return,
            Command::PlayPause => self.player_call("PlayPause", &()),
            Command::Next => self.player_call("Next", &()),
            Command::Previous => self.player_call("Previous", &()),
            Command::SeekBy(ms) => self.player_call("Seek", &(ms.saturating_mul(1000),)),
            Command::SeekTo { position_ms, track_ref } => self.seek_to(position_ms, track_ref),
            Command::Volume(v) => call(
                &self.bus,
                &self.owner,
                PATH,
                PROPERTIES,
                "Set",
                &(PLAYER, "Volume", Value::F64(v)),
            )
            .map(drop),
            Command::Raise(answer) => {
                let raised = call(&self.bus, &self.owner, PATH, ROOT, "Raise", &());
                let done = raised.is_ok() && self.root.as_ref().is_some_and(|r| r.can_raise);
                if !done {
                    let why = raised.err().map_or_else(
                        || "it says it cannot be raised".to_owned(),
                        |e| e.to_string(),
                    );
                    log_stderr(LogLevel::Info, &format!("{}: cannot open: {why}", self.name));
                }
                let _ = answer.send(done);
                Ok(())
            }
        };
        if let Err(e) = result {
            log_stderr(LogLevel::Info, &format!("{}: {e}", self.name));
        }
    }

    fn player_call<B: zbus::export::serde::Serialize + DynamicType>(
        &self,
        method: &str,
        body: &B,
    ) -> zbus::Result<()> {
        call(&self.bus, &self.owner, PATH, PLAYER, method, body).map(drop)
    }

    fn seek_to(&self, position_ms: u64, track_ref: Option<String>) -> zbus::Result<()> {
        let target = i64::try_from(position_ms.saturating_mul(1000)).unwrap_or(i64::MAX);
        if let Some(id) = track_ref.as_deref().and_then(|id| ObjectPath::try_from(id).ok()) {
            return self.player_call("SetPosition", &(id, target));
        }
        // Without an id of the track: by the difference from where it is now.
        let reply = call(
            &self.bus,
            &self.owner,
            PATH,
            PROPERTIES,
            "Get",
            &(PLAYER, "Position"),
        )?;
        let value: OwnedValue = reply.body().deserialize()?;
        let now = number(&value).unwrap_or(0.0) as i64;
        self.player_call("Seek", &(target.saturating_sub(now),))
    }

    fn get_all(&self, interface: &str) -> zbus::Result<HashMap<String, OwnedValue>> {
        call(&self.bus, &self.owner, PATH, PROPERTIES, "GetAll", &(interface,))?
            .body()
            .deserialize()
    }

    fn refresh(&mut self) {
        if self.root.is_none() {
            // A player that does not answer is asked again with its next signal.
            let Ok(root) = self.get_all(ROOT) else { return };
            self.root = Some(read_root(&self.name, &root));
        }
        let asked = Instant::now();
        let properties = match self.get_all(PLAYER) {
            Ok(p) => p,
            Err(e) => {
                log_stderr(LogLevel::Info, &format!("{}: {e}", self.name));
                return;
            }
        };
        let root = self.root.clone().unwrap_or_default();
        let snapshot = read_player(&properties, root.names, root.can_raise, asked);
        // Not after it has left the bus.
        let players = lock(&self.players);
        if players.get(&self.name).is_some_and(|h| h.owner == self.owner) {
            let _ = self.events.send(Event::Player(self.name.clone(), Box::new(snapshot)));
        }
    }
}

/// The value inside any variants.
fn bare<'a>(v: &'a Value<'a>) -> &'a Value<'a> {
    match v {
        Value::Value(inner) => bare(inner),
        other => other,
    }
}

fn text<'a>(v: &'a Value<'a>) -> Option<&'a str> {
    match bare(v) {
        Value::Str(s) => Some(s.as_str()),
        Value::ObjectPath(p) => Some(p.as_str()),
        _ => None,
    }
}

/// Players do not all keep to the number types of the specification.
fn number(v: &Value<'_>) -> Option<f64> {
    match bare(v) {
        Value::F64(n) => Some(*n),
        Value::I64(n) => Some(*n as f64),
        Value::U64(n) => Some(*n as f64),
        Value::I32(n) => Some(f64::from(*n)),
        Value::U32(n) => Some(f64::from(*n)),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

fn flag(properties: &HashMap<String, OwnedValue>, key: &str) -> Option<bool> {
    match properties.get(key).map(|v| bare(v))? {
        Value::Bool(b) => Some(*b),
        _ => None,
    }
}

fn read_root(bus_name: &str, root: &HashMap<String, OwnedValue>) -> Root {
    let suffix = bus_name.strip_prefix(PREFIX).unwrap_or(bus_name);
    let program = suffix.split('.').next().unwrap_or(suffix);
    let said = |key: &str| root.get(key).and_then(|v| text(v)).map(clean);
    let desktop = said("DesktopEntry");
    let mut names: Vec<String> = [
        said("Identity"),
        Some(program.to_owned()),
        Some(suffix.to_owned()),
        desktop.as_deref().and_then(|d| d.rsplit('.').next()).map(str::to_owned),
        desktop.clone(),
    ]
    .into_iter()
    .flatten()
    .map(|n| n.to_lowercase())
    .filter(|n| !n.is_empty())
    .collect();
    names.dedup();
    Root { names, can_raise: flag(root, "CanRaise").unwrap_or(false) }
}

fn read_player(
    p: &HashMap<String, OwnedValue>,
    names: Vec<String>,
    can_raise: bool,
    at: Instant,
) -> Snapshot {
    let status = match p.get("PlaybackStatus").and_then(|v| text(v)) {
        Some("Playing") => Status::Playing,
        Some("Paused") => Status::Paused,
        _ => Status::Stopped,
    };
    let metadata: HashMap<String, OwnedValue> = p
        .get("Metadata")
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| HashMap::try_from(v).ok())
        .unwrap_or_default();
    let said = |key: &str| metadata.get(key).and_then(|v| text(v));
    let title = said("xesam:title").map(clean).unwrap_or_default();
    let artist = match metadata.get("xesam:artist").map(|v| bare(v)) {
        Some(Value::Array(list)) => {
            let artists: Vec<String> = list
                .iter()
                .take(8)
                .filter_map(text)
                .map(clean)
                .filter(|a| !a.is_empty())
                .collect();
            clean(&artists.join(", "))
        }
        Some(one) => text(one).map(clean).unwrap_or_default(),
        None => String::new(),
    };
    let length_ms = metadata
        .get("mpris:length")
        .and_then(|v| number(v))
        .filter(|us| *us >= 1000.0)
        .map(|us| (us / 1000.0) as u64);
    let art = said("mpris:artUrl")
        .filter(|u| !u.is_empty() && u.len() <= MAX_ART_BYTES)
        .map_or(Art::None, |u| Art::Url(u.into()));
    let id = said("mpris:trackid")
        .filter(|i| !i.is_empty() && *i != NO_TRACK && i.len() <= MAX_ID_BYTES);
    let url = said("xesam:url").map(clean).unwrap_or_default();
    let nothing = title.is_empty() && artist.is_empty() && length_ms.is_none() && url.is_empty();
    // Some players keep one id for every track, so the texts belong to it too.
    let track = match id {
        Some(id) => format!("{id}\n{title}\n{artist}\n{url}"),
        None if nothing => String::new(),
        None => format!("\n{title}\n{artist}\n{}", length_ms.unwrap_or(0)),
    };
    Snapshot {
        names,
        status,
        track,
        track_ref: id.map(str::to_owned),
        title,
        artist,
        art,
        length_ms,
        position_ms: p
            .get("Position")
            .and_then(|v| number(v))
            .map_or(0, |us| (us.max(0.0) / 1000.0) as u64),
        at,
        rate: p.get("Rate").and_then(|v| number(v)).map_or(1.0, |r| r.clamp(0.0, 16.0)),
        can_seek: flag(p, "CanSeek").unwrap_or(false),
        can_next: flag(p, "CanGoNext").unwrap_or(true),
        can_previous: flag(p, "CanGoPrevious").unwrap_or(true),
        can_raise,
        volume: p.get("Volume").and_then(|v| number(v)).map(|v| v.max(0.0)),
    }
}

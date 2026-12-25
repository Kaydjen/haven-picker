//! A private session bus and a fake player on it. The user's own session bus is never used.
// Each test binary uses a part of this.
#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::{ObjectPath, Value};

const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// A bus of its own, gone when dropped.
pub struct Bus {
    child: Child,
    pub address: String,
}

/// `None`, with a line saying why, on a machine without `program`.
fn start_bus(program: &str, args: &[&str]) -> Option<Bus> {
    let spawned = Command::new(program)
        .args(args)
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            eprintln!("SKIPPED: {program} cannot be run ({e})");
            return None;
        }
    };
    let out = child.stdout.take().expect("stdout");
    let mut address = String::new();
    BufReader::new(out).read_line(&mut address).expect("the bus address");
    // Without the id of this one daemon, so that a new one at the same place is accepted.
    let address = address.trim().split(",guid=").next().unwrap_or_default().to_owned();
    assert!(!address.is_empty(), "{program} gave no address");
    Some(Bus { child, address })
}

impl Bus {
    /// Ends with the shell inside it, that is when its input is closed.
    pub fn start() -> Option<Bus> {
        let script = "echo \"$DBUS_SESSION_BUS_ADDRESS\"; exec cat >/dev/null";
        start_bus("dbus-run-session", &["--", "sh", "-c", script])
    }

    /// A bus at a chosen place, which can be started again there.
    pub fn at(socket: &std::path::Path) -> Option<Bus> {
        let address = format!("--address=unix:path={}", socket.display());
        start_bus("dbus-daemon", &["--session", "--nofork", "--print-address", &address])
    }

    /// Stops the bus.
    pub fn stop(&mut self) {
        match self.child.stdin.take() {
            // `dbus-run-session` ends with its shell.
            Some(input) if self.child_is_runner() => drop(input),
            _ => {
                let _ = self.child.kill();
            }
        }
        let _ = self.child.wait();
    }

    fn child_is_runner(&self) -> bool {
        std::fs::read_to_string(format!("/proc/{}/comm", self.child.id()))
            .is_ok_and(|c| c.starts_with("dbus-run"))
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        self.stop();
    }
}

/// How the fake player behaves and what it has been asked.
#[derive(Clone)]
pub struct State {
    pub identity: &'static str,
    pub can_raise: bool,
    pub status: &'static str,
    pub track_id: Option<&'static str>,
    pub title: &'static str,
    pub artist: &'static str,
    pub art_url: Option<String>,
    pub length_us: Option<i64>,
    pub position_us: i64,
    pub volume: Option<f64>,
    pub can_seek: bool,
    /// Never answers.
    pub hung: bool,
    /// Leaves the bus when asked for this method.
    pub dies_on: Option<&'static str>,
    pub calls: Vec<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            identity: "Fake",
            can_raise: true,
            status: "Playing",
            track_id: Some("/track/1"),
            title: "Song",
            artist: "Singer",
            art_url: None,
            length_us: Some(200_000_000),
            position_us: 10_000_000,
            volume: Some(0.5),
            can_seek: true,
            hung: false,
            dies_on: None,
            calls: Vec::new(),
        }
    }
}

pub struct Fake {
    bus: Connection,
    state: Arc<Mutex<State>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Fake {
    /// A player named `org.mpris.MediaPlayer2.<name>`.
    pub fn start(bus: &Bus, name: &str, state: State) -> Fake {
        let bus = Builder::address(bus.address.as_str())
            .and_then(Builder::build)
            .expect("connect");
        let state = Arc::new(Mutex::new(state));
        let messages = MessageIterator::from(&bus);
        let (conn, shared) = (bus.clone(), state.clone());
        thread::spawn(move || {
            for message in messages {
                let Ok(message) = message else { break };
                if message.message_type() == Type::MethodCall && !serve(&conn, &shared, &message) {
                    let _ = conn.close();
                    break;
                }
            }
        });
        let full = format!("{ROOT}.{name}");
        bus.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "RequestName",
            &(full.as_str(), 0_u32),
        )
        .expect("name");
        Fake { bus, state }
    }

    /// Leaves the bus.
    pub fn quit(self) {
        let _ = self.bus.close();
    }

    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }

    /// Changes the player without telling anyone.
    pub fn quietly(&self, change: impl FnOnce(&mut State)) {
        change(&mut lock(&self.state));
    }

    /// Changes the player and says so, as players do.
    pub fn change(&self, change: impl FnOnce(&mut State)) {
        self.quietly(change);
        announce(&self.bus);
    }

    pub fn seeked(&self, position_us: i64) {
        self.quietly(|s| s.position_us = position_us);
        let _ = self
            .bus
            .emit_signal(None::<&str>, PATH, PLAYER, "Seeked", &(position_us,));
    }

    /// The calls that change something, in order.
    pub fn commands(&self) -> Vec<String> {
        self.state().calls.into_iter().filter(|c| !c.starts_with("Get")).collect()
    }

    pub fn wait_for_command(&self, start: &str) -> String {
        for _ in 0..500 {
            if let Some(c) = self.commands().into_iter().find(|c| c.starts_with(start)) {
                return c;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("the player was not asked for {start}: {:?}", self.commands());
    }

    pub fn forget_calls(&self) {
        self.quietly(|s| s.calls.clear());
    }
}

fn announce(bus: &Connection) {
    let changed: HashMap<&str, Value<'_>> = HashMap::new();
    let _ = bus.emit_signal(
        None::<&str>,
        PATH,
        PROPERTIES,
        "PropertiesChanged",
        &(PLAYER, changed, vec!["PlaybackStatus"]),
    );
}

fn metadata(s: &State) -> HashMap<&'static str, Value<'static>> {
    let mut m = HashMap::new();
    if let Some(id) = s.track_id {
        m.insert("mpris:trackid", Value::from(ObjectPath::try_from(id).expect("path")));
    }
    if !s.title.is_empty() {
        m.insert("xesam:title", Value::from(s.title));
    }
    if !s.artist.is_empty() {
        m.insert("xesam:artist", Value::from(vec![s.artist]));
    }
    if let Some(url) = &s.art_url {
        m.insert("mpris:artUrl", Value::from(url.clone()));
    }
    if let Some(length) = s.length_us {
        m.insert("mpris:length", Value::from(length));
    }
    m
}

fn properties(s: &State, interface: &str) -> HashMap<&'static str, Value<'static>> {
    let mut p = HashMap::new();
    if interface == ROOT {
        p.insert("Identity", Value::from(s.identity));
        p.insert("CanRaise", Value::from(s.can_raise));
        return p;
    }
    p.insert("PlaybackStatus", Value::from(s.status));
    p.insert("Metadata", Value::from(metadata(s)));
    p.insert("Position", Value::from(s.position_us));
    p.insert("Rate", Value::from(1.0_f64));
    p.insert("CanSeek", Value::from(s.can_seek));
    p.insert("CanGoNext", Value::from(true));
    p.insert("CanGoPrevious", Value::from(true));
    if let Some(v) = s.volume {
        p.insert("Volume", Value::from(v));
    }
    p
}

/// Returns false when the player is to die.
fn serve(bus: &Connection, state: &Mutex<State>, message: &zbus::Message) -> bool {
    let header = message.header();
    let member = header.member().map(|m| m.as_str().to_owned()).unwrap_or_default();
    let mut s = lock(state);
    if s.dies_on == Some(member.as_str()) {
        return false;
    }
    if s.hung {
        s.calls.push(member);
        return true;
    }
    let body = message.body();
    let mut changed = false;
    let answered = match member.as_str() {
        "GetAll" => {
            let interface: String = body.deserialize().expect("interface");
            s.calls.push(format!("GetAll {interface}"));
            bus.reply(&header, &(properties(&s, &interface),))
        }
        "Get" => {
            let (interface, name): (String, String) = body.deserialize().expect("property");
            s.calls.push(format!("Get {name}"));
            match properties(&s, &interface).remove(name.as_str()) {
                Some(v) => bus.reply(&header, &(v,)),
                None => bus.reply_error(&header, "org.freedesktop.DBus.Error.Failed", &("no",)),
            }
        }
        "Set" => {
            let (_, name, value): (String, String, Value<'_>) = body.deserialize().expect("set");
            let number = f64::try_from(value).expect("a number");
            s.calls.push(format!("Set {name} {number:.2}"));
            s.volume = Some(number);
            changed = true;
            bus.reply(&header, &())
        }
        "Seek" => {
            let by: i64 = body.deserialize().expect("offset");
            s.calls.push(format!("Seek {by}"));
            s.position_us += by;
            bus.reply(&header, &())
        }
        "SetPosition" => {
            let (id, to): (ObjectPath<'_>, i64) = body.deserialize().expect("position");
            s.calls.push(format!("SetPosition {} {to}", id.as_str()));
            s.position_us = to;
            bus.reply(&header, &())
        }
        "PlayPause" => {
            s.calls.push(member.clone());
            s.status = if s.status == "Playing" { "Paused" } else { "Playing" };
            changed = true;
            bus.reply(&header, &())
        }
        "Next" | "Previous" => {
            s.calls.push(member.clone());
            s.title = if member == "Next" { "Following" } else { "Earlier" };
            s.position_us = 0;
            changed = true;
            bus.reply(&header, &())
        }
        "Raise" => {
            s.calls.push(member.clone());
            bus.reply(&header, &())
        }
        _ => bus.reply_error(&header, "org.freedesktop.DBus.Error.UnknownMethod", &("no",)),
    };
    drop(s);
    if answered.is_ok() && changed {
        announce(bus);
    }
    true
}

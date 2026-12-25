//! `haven play <program>`: haven is closed while a game runs and started again after it.
//!
//! What to do is decided here, over [`PlayOs`]; the calls to the system are in [`RealOs`] and
//! the file of the platform. The one rule above all: a game is only started once haven is
//! certainly gone, so whatever cannot be told counts as "haven is still there".

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use haven_api::Os;
use haven_config::io::{CONFIG_FILE, ConfigDirs, Env, resolve_config_dir};

use crate::instance::{InstanceId, InstanceLock, PlatformLock};
use crate::ipc::{Request, Response, send};
#[cfg(target_os = "linux")]
use crate::play_linux as sys;
#[cfg(windows)]
use crate::play_win as sys;

pub const HELP: &str = "\
Run a game, or any other program, with haven closed.

haven is closed first, then the program is run, and when it and everything it started has ended, \
haven is started again. While the program runs, haven shows nothing and listens to no key or \
mouse button.

In Steam, open the game's Properties and put this under Launch Options, with the full path of \
haven in the quotes:

    \"/full/path/haven\" play %command%

This works only for games started with such a line. It is no guarantee: a game's protection may \
object to other things on your computer, which haven cannot know.

If haven cannot be closed for certain, the program is not started and a message says so.

haven stays closed, and you have to start it yourself, when:
  - the program ended within a minute (often it only started a launcher, and the game is still \
running),
  - \"haven play\" itself was ended before the program, for example killed,
  - a launcher stays open after you leave the game: haven waits until that is closed too.
To start haven by hand, run the haven program without any words after it.

To have games start as usual with haven left running, set play_mode = false under [tuning] in \
config.toml.";

/// How long haven, its settings window and its service get to be gone.
const CLOSE_LIMIT: Duration = Duration::from_secs(8);
/// An end this soon says little: a launcher may have handed the game over.
const SHORT: Duration = Duration::from_secs(60);
/// How long a haven that was started again gets to answer.
const BACK_LIMIT: Duration = Duration::from_secs(10);
/// How long one request to haven gets.
const ASK: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(100);

const STAYS: &str = "haven stays closed: the game ended within a minute and may still be \
                     running. Start haven yourself when you have finished.";
const NOT_BACK: &str = "haven could not be started again after the game. Start it yourself.";

/// The state of the service haven ran as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitState {
    Inactive,
    /// Started, or about to be started again.
    Restarting,
    Active,
    Unknown,
}

/// A way to start haven again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// The systemd service it ran as.
    Unit(String),
    /// The scheduled task `haven` (Windows).
    Task,
    /// The program itself, outside the tree of `play`.
    Run,
}

/// What the plays that run at the same time know of the haven they closed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Note {
    /// haven was running and was closed.
    pub closed: bool,
    /// One of the games ended at once: haven is not started again.
    pub stays: bool,
    pub unit: Option<String>,
}

impl Note {
    fn to_text(&self) -> String {
        use std::fmt::Write as _;
        let mut text = String::new();
        if self.closed {
            text.push_str("closed\n");
        }
        if self.stays {
            text.push_str("stays\n");
        }
        if let Some(unit) = &self.unit {
            let _ = writeln!(text, "unit={unit}");
        }
        text
    }

    fn from_text(text: &str) -> Self {
        Self {
            closed: text.lines().any(|l| l == "closed"),
            stays: text.lines().any(|l| l == "stays"),
            unit: text
                .lines()
                .find_map(|l| l.strip_prefix("unit="))
                .map(str::to_owned),
        }
    }
}

/// The system as `play` sees it. Every question about haven answers "it is there" when the
/// answer cannot be had.
pub trait PlayOs {
    fn now(&mut self) -> Duration;
    fn sleep(&mut self, d: Duration);
    /// A haven of this instance holds its lock.
    fn instance_held(&mut self) -> bool;
    /// A guard holds its lock: it may start haven at any moment.
    fn guard_held(&mut self) -> bool;
    /// The process id haven answers with, `None` when it does not answer.
    fn ask_pid(&mut self, limit: Duration) -> Option<u32>;
    fn ask_quit(&mut self, limit: Duration);
    fn alive(&mut self, pid: u32) -> bool;
    /// Asks the settings window to close; `true` once there is none.
    fn settings_closed(&mut self) -> bool;
    /// The service that runs haven as this process.
    fn unit_of(&mut self, pid: u32) -> Option<String>;
    fn unit_state(&mut self, unit: &str) -> UnitState;
    fn stop_unit(&mut self, unit: &str);
    fn start(&mut self, way: &Way) -> Result<(), String>;
    /// Joins the plays that run, and returns their note. No other play can join or leave until
    /// [`settle`](Self::settle).
    fn join(&mut self) -> Result<Note, String>;
    fn settle(&mut self, note: &Note);
    /// Leaves the plays that run. The note when this was the last one; then no other play can
    /// join until [`release`](Self::release).
    fn leave(&mut self, stays: bool) -> Option<Note>;
    fn release(&mut self);
    /// Runs the program and returns its exit code once everything it started has ended too.
    fn run_game(&mut self) -> Result<i32, String>;
    fn tell(&mut self, text: &str);
    fn log(&mut self, line: &str);
}

/// What `play` was started with, as far as the decisions need it.
#[derive(Debug, Clone)]
pub struct Setup {
    /// `play_mode` of the config.
    pub enabled: bool,
    pub windows: bool,
    /// Neither an instance nor a config folder was named: the scheduled task is haven's.
    pub default_install: bool,
    pub short: Duration,
}

/// The ways to start haven again, the best first.
pub fn ways(windows: bool, default_install: bool, unit: Option<&str>) -> Vec<Way> {
    let first = if windows {
        default_install.then_some(Way::Task)
    } else {
        unit.map(|u| Way::Unit(u.to_owned()))
    };
    first.into_iter().chain([Way::Run]).collect()
}

/// Why haven does not count as gone.
struct NotClosed {
    why: &'static str,
    unit: Option<String>,
}

/// Quits haven and waits until nothing of it is left; the service it ran as, if one.
fn close_haven(os: &mut impl PlayOs) -> Result<Option<String>, NotClosed> {
    let deadline = os.now() + CLOSE_LIMIT;
    let mut pids: Vec<u32> = Vec::new();
    let mut unit: Option<String> = None;
    loop {
        let left = deadline.saturating_sub(os.now());
        // Asked again and again: a haven that is only starting, or one the guard starts after
        // its pause, is quit as soon as it answers.
        if let Some(pid) = os.ask_pid(left)
            && !pids.contains(&pid)
        {
            pids.push(pid);
            if unit.is_none() {
                unit = os.unit_of(pid);
            }
        }
        let left = deadline.saturating_sub(os.now());
        os.ask_quit(left);
        let held = os.instance_held();
        let running = held || os.guard_held() || pids.iter().any(|p| os.alive(*p));
        let why = if running {
            // Its service started it anew: quitting is not enough then.
            if let Some(unit) = &unit
                && held
                && !pids.is_empty()
                && !pids.iter().any(|p| os.alive(*p))
                && matches!(os.unit_state(unit), UnitState::Active | UnitState::Restarting)
            {
                os.stop_unit(unit);
            }
            "haven is still running"
        } else if !os.settings_closed() {
            "the settings window of haven is still open"
        } else {
            match unit.as_deref().map(|u| (u, os.unit_state(u))) {
                None | Some((_, UnitState::Inactive)) => return Ok(unit),
                Some((u, UnitState::Restarting)) => {
                    os.stop_unit(u);
                    "the service of haven is starting it again"
                }
                Some(_) => "the service of haven is still active",
            }
        };
        if os.now() >= deadline {
            return Err(NotClosed { why, unit });
        }
        os.sleep(POLL);
    }
}

/// Starts haven unless it is there already, and checks that it answers.
fn bring_back(os: &mut impl PlayOs, setup: &Setup, note: &Note) {
    if os.ask_pid(ASK).is_some() {
        return;
    }
    for way in ways(setup.windows, setup.default_install, note.unit.as_deref()) {
        // A haven that holds its lock is on its way: it only has to answer.
        if !os.instance_held()
            && !os.guard_held()
            && let Err(e) = os.start(&way)
        {
            os.log(&format!("haven not started by {way:?}: {e}"));
            continue;
        }
        let deadline = os.now() + BACK_LIMIT;
        while os.now() < deadline {
            if os.ask_pid(ASK).is_some() {
                return;
            }
            os.sleep(POLL);
        }
        os.log(&format!("haven does not answer after {way:?}"));
    }
    os.release();
    os.tell(NOT_BACK);
}

/// The whole of `haven play`; returns its exit code.
pub fn play(os: &mut impl PlayOs, setup: &Setup) -> i32 {
    if !setup.enabled {
        return os.run_game().unwrap_or_else(|e| {
            os.tell(&e);
            1
        });
    }
    let mut note = match os.join() {
        Ok(note) => note,
        Err(e) => {
            os.tell(&format!("The game was not started: {e}."));
            return 1;
        }
    };
    if os.instance_held() || os.guard_held() || os.ask_pid(ASK).is_some() {
        match close_haven(os) {
            Ok(unit) => {
                note.closed = true;
                note.unit = unit.or(note.unit);
            }
            Err(failed) => {
                note.closed = true;
                note.unit = failed.unit.or(note.unit);
                os.settle(&note);
                // Gone after all, or half of it: it comes back.
                if let Some(note) = os.leave(false)
                    && !os.instance_held()
                    && !os.guard_held()
                {
                    bring_back(os, setup, &note);
                }
                os.release();
                os.tell(&format!(
                    "The game was not started, because haven could not be closed for certain: {}.",
                    failed.why
                ));
                return 1;
            }
        }
    }
    os.settle(&note);
    let began = os.now();
    let done = os.run_game();
    // A program that never started has certainly left nothing running.
    let short = done.is_ok() && os.now().saturating_sub(began) < setup.short;
    if let Some(note) = os.leave(short)
        && note.closed
    {
        if !note.stays {
            bring_back(os, setup, &note);
        } else if os.ask_pid(ASK).is_none() {
            os.release();
            os.tell(STAYS);
        }
    }
    os.release();
    done.unwrap_or_else(|e| {
        os.tell(&e);
        1
    })
}

/// `play_mode` of `config.toml`; on when the file cannot be read. Nothing is written.
fn play_mode(dir: Option<&Path>) -> bool {
    dir.and_then(|d| fs::read_to_string(d.join(CONFIG_FILE)).ok())
        .and_then(|text| haven_config::parse(&text, Os::current()).ok())
        .is_none_or(|parsed| parsed.config.tuning.play_mode)
}

/// What the command line said.
#[derive(Debug)]
pub struct Call {
    pub id: InstanceId,
    /// The program and its arguments.
    pub line: Vec<OsString>,
    /// `--config-dir`, if given.
    pub config_dir: Option<PathBuf>,
    /// The arguments to start haven again with.
    pub restart_args: Vec<OsString>,
    /// How soon an end counts as a quick one (tests).
    pub short: Option<Duration>,
}

pub fn run(call: Call) -> i32 {
    let dir = resolve_config_dir(
        call.config_dir.as_deref(),
        &Env::from_process(),
        Os::current(),
    )
    .ok();
    let setup = Setup {
        enabled: play_mode(dir.as_deref()),
        windows: cfg!(windows),
        default_install: call.config_dir.is_none() && call.id == InstanceId::new(None),
        short: call.short.unwrap_or(SHORT),
    };
    // haven is started again from another folder than this one.
    let mut restart_args = call.restart_args;
    if let Some(at) = restart_args.iter().position(|a| a == "--config-dir")
        && let Some(value) = restart_args.get_mut(at + 1)
        && let Ok(full) = std::path::absolute(&*value)
    {
        *value = full.into_os_string();
    }
    let mut os = RealOs {
        id: call.id,
        line: call.line,
        restart_args,
        log_file: dir.map(|d| ConfigDirs::new(d).log_file()),
        began: Instant::now(),
        gate: None,
        share: None,
    };
    play(&mut os, &setup)
}

struct RealOs {
    id: InstanceId,
    line: Vec<OsString>,
    restart_args: Vec<OsString>,
    log_file: Option<PathBuf>,
    began: Instant,
    /// Held while a play joins or leaves.
    gate: Option<sys::Lock>,
    /// Held, shared with other plays, for as long as this one runs.
    share: Option<sys::Lock>,
}

impl RealOs {
    fn file(&self, kind: &str) -> String {
        format!("{}.play.{kind}", self.id.pipe_name())
    }

    fn note_path(&self) -> PathBuf {
        sys::lock_dir().join(self.file("note"))
    }

    fn read_note(&self) -> Note {
        Note::from_text(&fs::read_to_string(self.note_path()).unwrap_or_default())
    }

    fn write_note(&mut self, note: &Note) {
        if let Err(e) = fs::write(self.note_path(), note.to_text()) {
            self.log(&format!("cannot note what was closed: {e}"));
        }
    }

    fn lock_gate(&mut self) -> Result<(), String> {
        if self.gate.is_none() {
            let gate = sys::lock(&self.file("gate"), sys::Mode::Wait);
            self.gate = gate.map_err(|e| format!("cannot lock: {e}"))?;
        }
        Ok(())
    }

    /// One request with a limit of its own: a haven that hangs does not hold `play` up.
    fn ask(&self, request: Request, limit: Duration) -> Option<Response> {
        let (done, answer) = mpsc::channel();
        let id = self.id.clone();
        thread::Builder::new()
            .spawn(move || done.send(send(&id, &request)))
            .ok()?;
        answer.recv_timeout(limit.min(ASK)).ok()?.ok()
    }
}

impl PlayOs for RealOs {
    fn now(&mut self) -> Duration {
        self.began.elapsed()
    }

    fn sleep(&mut self, d: Duration) {
        thread::sleep(d);
    }

    fn instance_held(&mut self) -> bool {
        !matches!(
            <PlatformLock as InstanceLock>::acquire(&self.id),
            Ok(Some(_))
        )
    }

    fn guard_held(&mut self) -> bool {
        sys::guard_held(&self.id)
    }

    fn ask_pid(&mut self, limit: Duration) -> Option<u32> {
        let data = self.ask(Request::State, limit)?.data?;
        u32::try_from(data["pid"].as_u64()?).ok()
    }

    fn ask_quit(&mut self, limit: Duration) {
        let _ = self.ask(Request::Quit, limit);
    }

    fn alive(&mut self, pid: u32) -> bool {
        sys::alive(pid)
    }

    fn settings_closed(&mut self) -> bool {
        haven_settings::single::close(&format!("{}-settings", self.id.pipe_name()))
    }

    fn unit_of(&mut self, pid: u32) -> Option<String> {
        sys::unit_of(pid)
    }

    fn unit_state(&mut self, unit: &str) -> UnitState {
        sys::unit_state(unit)
    }

    fn stop_unit(&mut self, unit: &str) {
        self.log(&format!("stopping {unit}, which would start haven again"));
        sys::stop_unit(unit);
    }

    fn start(&mut self, way: &Way) -> Result<(), String> {
        sys::start(way, &self.restart_args)
    }

    fn join(&mut self) -> Result<Note, String> {
        self.lock_gate()?;
        let name = self.file("lock");
        let failed = |e: std::io::Error| format!("cannot lock: {e}");
        // Nobody else plays: whatever a play that was killed had noted is over.
        if let Some(alone) = sys::lock(&name, sys::Mode::Alone).map_err(failed)? {
            let _ = fs::remove_file(self.note_path());
            drop(alone);
        }
        self.share = sys::lock(&name, sys::Mode::Shared).map_err(failed)?;
        if self.share.is_none() {
            return Err("cannot lock".into());
        }
        Ok(self.read_note())
    }

    fn settle(&mut self, note: &Note) {
        self.write_note(note);
        self.gate = None;
    }

    fn leave(&mut self, stays: bool) -> Option<Note> {
        if let Err(e) = self.lock_gate() {
            self.log(&e);
            return None;
        }
        let mut note = self.read_note();
        if stays {
            note.stays = true;
            self.write_note(&note);
        }
        self.share = None;
        if let Ok(Some(_alone)) = sys::lock(&self.file("lock"), sys::Mode::Alone) {
            let _ = fs::remove_file(self.note_path());
            Some(note)
        } else {
            self.gate = None;
            None
        }
    }

    fn release(&mut self) {
        self.gate = None;
    }

    fn run_game(&mut self) -> Result<i32, String> {
        sys::run_game(&self.line)
    }

    fn tell(&mut self, text: &str) {
        // The console may be closed already, which must not end `play`.
        let _ = writeln!(std::io::stderr(), "haven play: {text}");
        self.log(text);
        sys::notify(text);
    }

    fn log(&mut self, line: &str) {
        let Some(path) = &self.log_file else { return };
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let at = crate::guard::utc_stamp(secs);
            let _ = writeln!(file, "{at}  WARN haven::play: {line}");
        }
    }
}

#[cfg(test)]
mod tests;

//! The decisions of `play`, against a made-up system on a made-up clock.

use super::*;

const PID: u32 = 40;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// A system in which haven is what the fields say until it is asked to quit.
struct Fake {
    now: Duration,
    running: bool,
    /// haven answers on its socket only from this time on.
    socket_from: Duration,
    /// A guard holds its lock until then, and haven starts when it lets go.
    guard_pause: Duration,
    obeys_quit: bool,
    process_alive: bool,
    settings_open: bool,
    unit: Option<&'static str>,
    /// What the unit says, one answer after the other; the last one stays.
    states: Vec<UnitState>,
    stopped: Vec<String>,
    /// The ways that start a haven that answers.
    works: Vec<Way>,
    started: Vec<Way>,
    note: Note,
    others: bool,
    game: Result<i32, String>,
    game_lasts: Duration,
    games: u32,
    quits: u32,
    told: Vec<String>,
}

impl Fake {
    fn new() -> Self {
        Self {
            now: Duration::ZERO,
            running: true,
            socket_from: Duration::ZERO,
            guard_pause: Duration::ZERO,
            obeys_quit: true,
            process_alive: false,
            settings_open: false,
            unit: None,
            states: vec![UnitState::Inactive],
            stopped: Vec::new(),
            works: vec![Way::Run],
            started: Vec::new(),
            note: Note::default(),
            others: false,
            game: Ok(0),
            game_lasts: secs(3600),
            games: 0,
            quits: 0,
            told: Vec::new(),
        }
    }

    fn told(&self) -> &str {
        assert_eq!(self.told.len(), 1, "{:?}", self.told);
        &self.told[0]
    }
}

impl PlayOs for Fake {
    fn now(&mut self) -> Duration {
        self.now
    }
    fn sleep(&mut self, d: Duration) {
        self.now += d;
        if self.guard_pause != Duration::ZERO && self.now >= self.guard_pause {
            self.guard_pause = Duration::ZERO;
            self.running = true;
        }
    }
    fn instance_held(&mut self) -> bool {
        self.running
    }
    fn guard_held(&mut self) -> bool {
        self.now < self.guard_pause
    }
    fn ask_pid(&mut self, _limit: Duration) -> Option<u32> {
        (self.running && self.now >= self.socket_from).then_some(PID)
    }
    fn ask_quit(&mut self, _limit: Duration) {
        if self.running && self.now >= self.socket_from && self.obeys_quit {
            self.quits += 1;
            self.running = false;
        }
    }
    fn alive(&mut self, _pid: u32) -> bool {
        self.running || self.process_alive
    }
    fn settings_closed(&mut self) -> bool {
        !self.settings_open
    }
    fn unit_of(&mut self, _pid: u32) -> Option<String> {
        self.unit.map(str::to_owned)
    }
    fn unit_state(&mut self, _unit: &str) -> UnitState {
        if self.states.len() > 1 {
            self.states.remove(0)
        } else {
            self.states[0]
        }
    }
    fn stop_unit(&mut self, unit: &str) {
        self.stopped.push(unit.to_owned());
    }
    fn start(&mut self, way: &Way) -> Result<(), String> {
        self.started.push(way.clone());
        if !self.works.contains(way) {
            return Err("refused".into());
        }
        self.running = true;
        self.socket_from = self.now;
        Ok(())
    }
    fn join(&mut self) -> Result<Note, String> {
        Ok(self.note.clone())
    }
    fn settle(&mut self, note: &Note) {
        self.note = note.clone();
    }
    fn leave(&mut self, stays: bool) -> Option<Note> {
        self.note.stays |= stays;
        (!self.others).then(|| self.note.clone())
    }
    fn release(&mut self) {}
    fn run_game(&mut self) -> Result<i32, String> {
        assert!(
            !self.note.closed || !self.running,
            "the game runs while haven does"
        );
        self.games += 1;
        self.now += self.game_lasts;
        self.game.clone()
    }
    fn tell(&mut self, text: &str) {
        self.told.push(text.to_owned());
    }
    fn log(&mut self, _line: &str) {}
}

fn setup() -> Setup {
    Setup {
        enabled: true,
        windows: false,
        default_install: true,
        short: secs(60),
    }
}

#[test]
fn haven_is_quit_for_the_game_and_started_again_by_its_service() {
    let mut os = Fake::new();
    os.unit = Some("haven.service");
    os.works = vec![Way::Unit("haven.service".into())];
    os.game = Ok(7);
    assert_eq!(play(&mut os, &setup()), 7);
    assert_eq!((os.quits, os.games), (1, 1));
    assert_eq!(os.started, [Way::Unit("haven.service".into())]);
    assert!(os.running && os.told.is_empty(), "{:?}", os.told);
}

#[test]
fn a_service_that_does_not_start_leaves_the_other_way() {
    let mut os = Fake::new();
    os.unit = Some("haven.service");
    play(&mut os, &setup());
    assert_eq!(os.started, [Way::Unit("haven.service".into()), Way::Run]);
    assert!(os.running && os.told.is_empty());
}

#[test]
fn a_haven_that_cannot_be_started_again_is_reported() {
    let mut os = Fake::new();
    os.works.clear();
    assert_eq!(play(&mut os, &setup()), 0);
    assert_eq!(os.told(), NOT_BACK);
}

#[test]
fn no_haven_before_means_none_after() {
    let mut os = Fake::new();
    os.running = false;
    play(&mut os, &setup());
    assert_eq!((os.games, os.quits), (1, 0));
    assert!(os.started.is_empty() && os.told.is_empty());
}

#[test]
fn play_mode_off_leaves_haven_alone() {
    let mut os = Fake::new();
    os.game = Ok(3);
    let off = Setup {
        enabled: false,
        ..setup()
    };
    assert_eq!(play(&mut os, &off), 3);
    assert_eq!((os.games, os.quits), (1, 0));
    assert!(os.running && os.started.is_empty());
}

#[test]
fn a_haven_that_does_not_quit_stops_the_game_from_starting() {
    let mut os = Fake::new();
    os.obeys_quit = false;
    assert_eq!(play(&mut os, &setup()), 1);
    assert_eq!(os.games, 0);
    assert!(os.now >= CLOSE_LIMIT && os.now < CLOSE_LIMIT + secs(1), "{:?}", os.now);
    assert!(os.told().contains("still running"), "{:?}", os.told);
    assert!(os.started.is_empty(), "it is there already");
}

#[test]
fn a_process_that_outlives_its_locks_stops_the_game_and_haven_returns() {
    let mut os = Fake::new();
    os.process_alive = true;
    assert_eq!(play(&mut os, &setup()), 1);
    assert_eq!(os.games, 0);
    assert_eq!(os.started, [Way::Run]);
}

#[test]
fn a_guard_in_its_pause_is_waited_out_and_the_new_haven_quit() {
    let mut os = Fake::new();
    os.running = false;
    os.guard_pause = secs(3);
    play(&mut os, &setup());
    assert_eq!((os.quits, os.games), (1, 1));
    assert_eq!(os.started, [Way::Run]);
}

#[test]
fn a_haven_that_is_still_starting_is_quit_once_it_answers() {
    let mut os = Fake::new();
    os.socket_from = secs(2);
    play(&mut os, &setup());
    assert_eq!((os.quits, os.games), (1, 1));
}

#[test]
fn a_service_about_to_start_haven_again_is_stopped() {
    let mut os = Fake::new();
    os.unit = Some("haven.service");
    os.states = vec![UnitState::Restarting, UnitState::Inactive];
    play(&mut os, &setup());
    assert_eq!(os.stopped, ["haven.service"]);
    assert_eq!(os.games, 1);
}

#[test]
fn a_service_that_stays_active_or_unknown_stops_the_game_from_starting() {
    for state in [UnitState::Active, UnitState::Unknown] {
        let mut os = Fake::new();
        os.unit = Some("haven.service");
        os.states = vec![state];
        assert_eq!(play(&mut os, &setup()), 1);
        assert_eq!(os.games, 0, "{state:?}");
        assert!(os.told().contains("still active"), "{:?}", os.told);
        assert!(os.running, "it was gone, so it comes back");
    }
}

#[test]
fn an_open_settings_window_stops_the_game_and_haven_returns() {
    let mut os = Fake::new();
    os.settings_open = true;
    assert_eq!(play(&mut os, &setup()), 1);
    assert_eq!(os.games, 0);
    assert_eq!(os.started, [Way::Run]);
    assert!(os.told().contains("settings window"), "{:?}", os.told);
}

#[test]
fn a_quick_end_leaves_haven_closed_and_says_so() {
    let mut os = Fake::new();
    os.game_lasts = secs(59);
    os.game = Ok(2);
    assert_eq!(play(&mut os, &setup()), 2);
    assert!(os.started.is_empty() && !os.running);
    assert_eq!(os.told(), STAYS);
}

#[test]
fn a_game_that_never_started_brings_haven_back_at_once() {
    let mut os = Fake::new();
    os.game_lasts = Duration::ZERO;
    os.game = Err("`x` could not be started".into());
    assert_eq!(play(&mut os, &setup()), 1);
    assert_eq!(os.started, [Way::Run]);
    assert!(os.told().contains("could not be started"));
}

#[test]
fn only_the_last_of_several_games_starts_haven_again() {
    let mut os = Fake::new();
    os.others = true;
    play(&mut os, &setup());
    assert!(os.started.is_empty() && os.told.is_empty());

    // The second play finds no haven and the note of the first.
    let mut os = Fake::new();
    os.running = false;
    os.note.closed = true;
    play(&mut os, &setup());
    assert_eq!(os.started, [Way::Run]);
}

#[test]
fn a_quick_end_among_several_games_is_remembered() {
    let mut os = Fake::new();
    os.others = true;
    os.game_lasts = secs(1);
    play(&mut os, &setup());
    assert!(os.note.stays && os.told.is_empty());

    let mut last = Fake::new();
    last.running = false;
    last.note = os.note.clone();
    play(&mut last, &setup());
    assert_eq!(last.started, []);
    assert_eq!(last.told(), STAYS);
}

#[test]
fn the_limits_are_the_ones_promised() {
    assert_eq!((CLOSE_LIMIT, SHORT), (secs(8), secs(60)));
}

#[test]
fn the_ways_back_depend_on_the_system() {
    let unit = || Way::Unit("h.service".into());
    assert_eq!(ways(false, true, Some("h.service")), [unit(), Way::Run]);
    assert_eq!(ways(false, false, None), [Way::Run]);
    assert_eq!(ways(true, true, None), [Way::Task, Way::Run]);
    assert_eq!(ways(true, false, None), [Way::Run]);
}

#[test]
fn a_note_survives_its_file() {
    let note = Note {
        closed: true,
        stays: false,
        unit: Some("app-haven@autostart.service".into()),
    };
    assert_eq!(Note::from_text(&note.to_text()), note);
    assert_eq!(Note::from_text(""), Note::default());
}

#[test]
fn a_config_that_cannot_be_read_counts_as_on() {
    let dir = tempfile::tempdir().unwrap();
    assert!(play_mode(None));
    assert!(play_mode(Some(dir.path())), "no file");
    let file = dir.path().join(CONFIG_FILE);
    fs::write(&file, "[tuning\nplay_mode = false").unwrap();
    assert!(play_mode(Some(dir.path())), "broken");
    fs::write(&file, "[tuning]\nplay_mode = false\n").unwrap();
    assert!(!play_mode(Some(dir.path())));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "nothing is written");
}

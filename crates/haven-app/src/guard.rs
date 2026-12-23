//! The guard: a tiny second process that restarts haven after a crash or a hang.
//!
//! This file holds the rules and the loop that applies them; every call into the system goes
//! through [`GuardOs`], so the whole thing runs on a fake clock in tests. The system sides are
//! in `guard_win.rs` and `guard_linux.rs`; where the latter differs is said there.
//!
//! A normal end (tray Quit, `haven quit`, a second instance that finds the first one running)
//! exits with code 0 and is never restarted, nor is an end from outside (exit code 1: Task
//! Manager, `taskkill /F`). A panic, an abort or an access violation is a crash. A hang is a heartbeat
//! counter that stopped: the owner thread raises it once a second, the guard looks at it every
//! few seconds, and a process whose counter did not change for several looks in a row is ended
//! and started again. A counter, not a time stamp, so a sleeping computer is not a hang.
//!
//! haven hides the mouse cursor by swapping the system cursors, which nothing undoes when the
//! process dies. So whenever haven ends in any way but a normal quit (also an end from outside,
//! which is not restarted), the guard reloads the cursor scheme before it does anything else.

use std::io::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Exit code of a haven that ended normally.
pub const CLEAN_EXIT: u32 = 0;

/// The timing of the guard; the defaults are the real ones.
#[derive(Debug, Clone)]
pub struct Timings {
    /// How often the heartbeat is looked at (also how long one wait for the process lasts).
    pub poll: Duration,
    /// Looks in a row with the same counter that make a hang.
    pub hang_polls: u32,
    /// Same, while the process has not beaten once yet (it is still starting).
    pub startup_polls: u32,
    /// Pause before restart 1, 2, 3 and every later one.
    pub pauses: [Duration; 4],
    /// This many restarts inside `window` are allowed; one more failure stops the guard.
    pub max_restarts: usize,
    pub window: Duration,
    /// How long to wait for a process that was told to end.
    pub kill_wait: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(2),
            hang_polls: 5,
            startup_polls: 15,
            pauses: [
                Duration::ZERO,
                Duration::from_secs(1),
                Duration::from_secs(3),
                Duration::from_secs(10),
            ],
            max_restarts: 5,
            window: Duration::from_secs(60),
            kill_wait: Duration::from_secs(5),
        }
    }
}

/// How a run of haven ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Code(u32),
    /// The guard ended it because its heartbeat stopped.
    Hung,
}

/// Exit code of a process ended from outside (Task Manager "End task", `taskkill /F`), and of a
/// `main` that returned an error: the user meant it, or a restart would fail the same way.
pub const ENDED_EXIT: u32 = 1;

/// Linux: a process ended by signal `n` counts as exit code `SIGNAL_EXIT + n`.
#[cfg(unix)]
pub const SIGNAL_EXIT: u32 = 0x100;

/// Linux: it ended without saying how (the guard is not its parent).
#[cfg(unix)]
pub const GONE_EXIT: u32 = u32::MAX;

impl Exit {
    /// A normal quit and an end from outside are left alone; a panic (101), an abort or an
    /// access violation (NTSTATUS codes) and a hang are restarted.
    pub fn needs_restart(self) -> bool {
        !matches!(self, Self::Code(CLEAN_EXIT | ENDED_EXIT))
    }

    /// Every end but a normal quit may have left the cursor blank (a crash, an end from
    /// outside, a hang).
    pub fn leaves_cursor_hidden(self) -> bool {
        self != Self::Code(CLEAN_EXIT)
    }

    fn describe(self) -> String {
        match self {
            #[cfg(unix)]
            Self::Code(GONE_EXIT) => "ended without quitting".to_owned(),
            #[cfg(unix)]
            Self::Code(c @ 0x101..=0x140) => format!("was ended by signal {}", c - SIGNAL_EXIT),
            Self::Code(c) => format!("crashed (exit code {c:#x})"),
            Self::Hung => "stopped answering and was ended".to_owned(),
        }
    }
}

/// Looks at the heartbeat counter and says when it has stood still for too long.
#[derive(Debug)]
pub struct HangDetector {
    last: Option<u64>,
    same: u32,
    limit: u32,
    startup_limit: u32,
}

impl HangDetector {
    pub fn new(t: &Timings) -> Self {
        Self { last: None, same: 0, limit: t.hang_polls, startup_limit: t.startup_polls }
    }

    /// One look. `counter` is `None` while the process has not made its block yet. True: hung.
    pub fn look(&mut self, counter: Option<u64>) -> bool {
        let value = counter.unwrap_or(0);
        if self.last == Some(value) {
            self.same += 1;
        } else {
            self.last = Some(value);
            self.same = 0;
        }
        let limit = if value == 0 { self.startup_limit } else { self.limit };
        self.same >= limit
    }
}

/// What to do after a failed run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    RestartAfter(Duration),
    GiveUp,
}

/// Counts the restarts of the last minute.
#[derive(Debug, Default)]
pub struct Restarts {
    at: Vec<Duration>,
}

impl Restarts {
    /// A run failed at `now` (time since the guard began).
    pub fn failed(&mut self, now: Duration, t: &Timings) -> Verdict {
        self.at.retain(|r| now.saturating_sub(*r) < t.window);
        if self.at.len() >= t.max_restarts {
            return Verdict::GiveUp;
        }
        self.at.push(now);
        let n = self.at.len();
        Verdict::RestartAfter(t.pauses[(n - 1).min(t.pauses.len() - 1)])
    }

    /// Restarts made inside the window, counting the one just decided.
    pub fn count(&self) -> usize {
        self.at.len()
    }
}

/// Everything the guard needs from the system.
pub trait GuardOs {
    /// Time since the guard began.
    fn now(&mut self) -> Duration;
    /// Waits up to `timeout` for the process; its exit code once it ended.
    fn wait(&mut self, pid: u32, timeout: Duration) -> Option<u32>;
    /// The heartbeat counter of the process, `None` when it has none (yet).
    fn heartbeat(&mut self, pid: u32) -> Option<u64>;
    /// Ends the process.
    fn kill(&mut self, pid: u32);
    /// Starts haven again as at boot; its process id.
    fn spawn(&mut self) -> Result<u32, String>;
    fn sleep(&mut self, d: Duration);
    /// The session is ending: there is nothing to start haven into.
    fn session_ending(&mut self) -> bool;
    /// One line for the haven log.
    fn log(&mut self, line: &str);
    /// The guard gives up: tell the user.
    fn tell_user(&mut self, text: &str);
    /// Gives the mouse cursor back (haven swaps it for a blank one while a menu is open).
    fn restore_cursor(&mut self);
}

/// Why the guard ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// haven quit normally.
    Quit,
    /// The system is ending the session; nothing is restarted.
    SessionEnding,
    /// Too many failures, or haven could not be started.
    GaveUp,
}

#[cfg(not(target_os = "linux"))]
pub const GIVE_UP_TEXT: &str = "haven stopped several times in a minute and was not started again. \
Start it from the Start menu or the shortcut; see the log file in the haven folder for the cause.";
#[cfg(target_os = "linux")]
pub const GIVE_UP_TEXT: &str = "haven stopped several times in a minute and was not started again. \
Start it again; see the log file in the haven folder for the cause.";

/// Watches haven (process `pid`) and restarts it as the rules say, until it quits normally or
/// the guard gives up.
pub fn watch(os: &mut dyn GuardOs, first_pid: u32, t: &Timings) -> End {
    let mut pid = first_pid;
    let mut restarts = Restarts::default();
    loop {
        let exit = watch_run(os, pid, t);
        if exit.leaves_cursor_hidden() {
            // before anything else: the user must not be left without a cursor
            os.restore_cursor();
        }
        if !exit.needs_restart() {
            os.log(&format!("haven (pid {pid}) quit normally; the guard ends"));
            return End::Quit;
        }
        os.log(&format!("haven (pid {pid}) {}", exit.describe()));
        if os.session_ending() {
            os.log("the session is ending; haven is not restarted");
            return End::SessionEnding;
        }
        let now = os.now();
        let pause = match restarts.failed(now, t) {
            Verdict::GiveUp => {
                os.log(&format!(
                    "haven failed again within {} s of {} restarts; the guard gives up",
                    t.window.as_secs(),
                    t.max_restarts
                ));
                os.tell_user(GIVE_UP_TEXT);
                return End::GaveUp;
            }
            Verdict::RestartAfter(p) => p,
        };
        os.log(&format!(
            "restart {} of the last {} s in {} ms",
            restarts.count(),
            t.window.as_secs(),
            pause.as_millis()
        ));
        os.sleep(pause);
        if os.session_ending() {
            return End::SessionEnding;
        }
        match os.spawn() {
            Ok(new) => {
                os.log(&format!("haven started again (pid {new})"));
                pid = new;
            }
            Err(e) => {
                os.log(&format!("haven could not be started: {e}"));
                os.tell_user(GIVE_UP_TEXT);
                return End::GaveUp;
            }
        }
    }
}

fn watch_run(os: &mut dyn GuardOs, pid: u32, t: &Timings) -> Exit {
    let mut hang = HangDetector::new(t);
    loop {
        if let Some(code) = os.wait(pid, t.poll) {
            return Exit::Code(code);
        }
        let counter = os.heartbeat(pid);
        if hang.look(counter) {
            os.kill(pid);
            // The end must be seen before a new one starts, or two would run at once.
            let _ = os.wait(pid, t.kill_wait);
            return Exit::Hung;
        }
    }
}

/// Writes one line of the guard into haven's log, in the form of haven's own lines.
pub fn append_log(file: &mut dyn Write, line: &str) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let text = format!("{}  WARN haven::guard: {line}\n", utc_stamp(secs));
    let _ = file.write_all(text.as_bytes());
}

/// `2026-12-04T09:30:15Z` from seconds since 1970 (UTC), as the log writes times.
pub fn utc_stamp(unix_secs: u64) -> String {
    let days = i64::try_from(unix_secs / 86_400).unwrap_or(0);
    let rest = unix_secs % 86_400;
    // days since 1970-01-01 to a civil date (proleptic Gregorian, after H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scripted system on a fake clock. `runs[i]` says how the i-th process ends: after how
    /// many seconds with which exit code, or never (hangs) with a counter that stops.
    struct Fake {
        clock: Duration,
        runs: Vec<Run>,
        current: usize,
        started_at: Duration,
        killed: Vec<u32>,
        spawns: usize,
        ending_from: Option<Duration>,
        spawn_fails: bool,
        log: Vec<String>,
        told: Vec<String>,
        cursor_restores: usize,
        sleeps: Vec<Duration>,
    }

    #[derive(Clone, Copy)]
    enum Run {
        /// Ends with this code after this many seconds.
        Dies(u64, u32),
        /// Beats for this many seconds, then stands still for ever.
        Hangs(u64),
    }

    impl Fake {
        fn new(runs: Vec<Run>) -> Self {
            Self {
                clock: Duration::ZERO,
                runs,
                current: 0,
                started_at: Duration::ZERO,
                killed: Vec::new(),
                spawns: 0,
                ending_from: None,
                spawn_fails: false,
                log: Vec::new(),
                told: Vec::new(),
                cursor_restores: 0,
                sleeps: Vec::new(),
            }
        }

        fn run(&self) -> Run {
            self.runs[self.current.min(self.runs.len() - 1)]
        }

        fn age(&self) -> Duration {
            self.clock.saturating_sub(self.started_at)
        }

        fn pid(&self) -> u32 {
            100 + u32::try_from(self.current).unwrap()
        }
    }

    impl GuardOs for Fake {
        fn now(&mut self) -> Duration {
            self.clock
        }

        fn wait(&mut self, _pid: u32, timeout: Duration) -> Option<u32> {
            if let Run::Dies(s, code) = self.run() {
                let end = self.started_at + Duration::from_secs(s);
                if end <= self.clock + timeout {
                    self.clock = self.clock.max(end);
                    return Some(code);
                }
            }
            if self.killed.contains(&self.pid()) {
                return Some(crate::guard::CLEAN_EXIT + 0xDEAD);
            }
            self.clock += timeout;
            None
        }

        fn heartbeat(&mut self, _pid: u32) -> Option<u64> {
            match self.run() {
                Run::Hangs(s) => Some(self.age().as_secs().min(s)),
                Run::Dies(..) => Some(self.age().as_secs()),
            }
        }

        fn kill(&mut self, pid: u32) {
            self.killed.push(pid);
        }

        fn spawn(&mut self) -> Result<u32, String> {
            if self.spawn_fails {
                return Err("no such file".into());
            }
            self.spawns += 1;
            self.current += 1;
            self.started_at = self.clock;
            Ok(self.pid())
        }

        fn sleep(&mut self, d: Duration) {
            self.sleeps.push(d);
            self.clock += d;
        }

        fn session_ending(&mut self) -> bool {
            self.ending_from.is_some_and(|t| self.clock >= t)
        }

        fn log(&mut self, line: &str) {
            self.log.push(line.to_owned());
        }

        fn tell_user(&mut self, text: &str) {
            self.told.push(text.to_owned());
        }

        fn restore_cursor(&mut self) {
            self.cursor_restores += 1;
        }
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn a_normal_quit_and_an_end_from_outside_are_left_alone() {
        assert!(!Exit::Code(0).needs_restart());
        assert!(!Exit::Code(1).needs_restart());
        assert!(Exit::Code(101).needs_restart());
        assert!(Exit::Code(0xC000_0005).needs_restart());
        assert!(Exit::Hung.needs_restart());
    }

    #[cfg(unix)]
    #[test]
    fn the_log_says_how_a_linux_process_ended() {
        assert_eq!(Exit::Code(SIGNAL_EXIT + 9).describe(), "was ended by signal 9");
        assert_eq!(Exit::Code(GONE_EXIT).describe(), "ended without quitting");
        assert!(Exit::Code(101).describe().contains("0x65"));
        assert!(Exit::Code(GONE_EXIT).needs_restart());
    }

    #[test]
    fn a_counter_that_moves_is_no_hang() {
        let mut d = HangDetector::new(&Timings::default());
        for i in 1..=50 {
            assert!(!d.look(Some(i)));
        }
    }

    #[test]
    fn five_looks_at_the_same_counter_make_a_hang() {
        let mut d = HangDetector::new(&Timings::default());
        assert!(!d.look(Some(7)), "the first look only notes the value");
        for _ in 0..4 {
            assert!(!d.look(Some(7)));
        }
        assert!(d.look(Some(7)));
    }

    #[test]
    fn a_move_in_between_starts_the_count_again() {
        let mut d = HangDetector::new(&Timings::default());
        d.look(Some(7));
        for _ in 0..4 {
            d.look(Some(7));
        }
        assert!(!d.look(Some(8)));
        for _ in 0..4 {
            assert!(!d.look(Some(8)));
        }
        assert!(d.look(Some(8)));
    }

    #[test]
    fn a_starting_process_gets_more_time() {
        let mut d = HangDetector::new(&Timings::default());
        for _ in 0..15 {
            assert!(!d.look(None), "no block yet");
        }
        assert!(d.look(None));
    }

    #[test]
    fn pauses_are_0_1_3_10_10_and_the_sixth_failure_in_a_minute_stops() {
        let t = Timings::default();
        let mut r = Restarts::default();
        let mut got = Vec::new();
        for i in 0..6 {
            got.push(r.failed(secs(i * 2), &t));
        }
        assert_eq!(
            got,
            vec![
                Verdict::RestartAfter(secs(0)),
                Verdict::RestartAfter(secs(1)),
                Verdict::RestartAfter(secs(3)),
                Verdict::RestartAfter(secs(10)),
                Verdict::RestartAfter(secs(10)),
                Verdict::GiveUp,
            ]
        );
    }

    #[test]
    fn old_failures_leave_the_window() {
        let t = Timings::default();
        let mut r = Restarts::default();
        for i in 0..5 {
            r.failed(secs(i), &t);
        }
        assert_eq!(r.failed(secs(30), &t), Verdict::GiveUp);
        assert_eq!(r.failed(secs(62), &t), Verdict::RestartAfter(secs(3)), "only 2 are left");
    }

    #[test]
    fn a_quit_ends_the_guard_without_a_restart() {
        let mut os = Fake::new(vec![Run::Dies(30, 0)]);
        assert_eq!(watch(&mut os, 100, &Timings::default()), End::Quit);
        assert_eq!(os.spawns, 0);
    }

    #[test]
    fn a_crash_is_restarted_at_once_and_logged_with_its_cause() {
        let mut os = Fake::new(vec![Run::Dies(10, 0xC000_0005), Run::Dies(100, 0)]);
        assert_eq!(watch(&mut os, 100, &Timings::default()), End::Quit);
        assert_eq!(os.spawns, 1);
        assert_eq!(os.sleeps, vec![secs(0)]);
        assert!(os.log.iter().any(|l| l.contains("crashed") && l.contains("0xc0000005")), "{:?}", os.log);
        assert!(os.log.iter().any(|l| l.contains("started again")));
    }

    #[test]
    fn a_hang_is_ended_within_ten_seconds_of_the_last_beat_and_restarted() {
        let mut os = Fake::new(vec![Run::Hangs(20), Run::Dies(100, 0)]);
        assert_eq!(watch(&mut os, 100, &Timings::default()), End::Quit);
        assert_eq!(os.killed, vec![100]);
        assert_eq!(os.spawns, 1);
        // the beat stopped at 20 s; 5 looks 2 s apart after the first one noting it
        assert!(os.started_at <= secs(20 + 14), "restarted at {:?}", os.started_at);
        assert!(os.log.iter().any(|l| l.contains("stopped answering")), "{:?}", os.log);
    }

    #[test]
    fn six_quick_crashes_end_with_a_message_to_the_user() {
        let mut os = Fake::new(vec![Run::Dies(1, 101)]);
        assert_eq!(watch(&mut os, 100, &Timings::default()), End::GaveUp);
        assert_eq!(os.spawns, 5);
        assert_eq!(os.sleeps, vec![secs(0), secs(1), secs(3), secs(10), secs(10)]);
        assert_eq!(os.told.len(), 1);
        assert!(os.log.iter().any(|l| l.contains("gives up")));
    }

    #[test]
    fn the_cursor_is_restored_after_every_end_but_a_normal_quit() {
        let mut os = Fake::new(vec![Run::Dies(5, 101), Run::Dies(100, 0)]);
        watch(&mut os, 100, &Timings::default());
        assert_eq!(os.cursor_restores, 1, "the crash; the quit needs none");

        let mut os = Fake::new(vec![Run::Dies(5, 0)]);
        watch(&mut os, 100, &Timings::default());
        assert_eq!(os.cursor_restores, 0);

        let mut os = Fake::new(vec![Run::Dies(5, ENDED_EXIT)]);
        assert_eq!(watch(&mut os, 100, &Timings::default()), End::Quit);
        assert_eq!(os.spawns, 0, "an end from outside is not restarted");
        assert_eq!(os.cursor_restores, 1, "but the cursor comes back");

        let mut os = Fake::new(vec![Run::Hangs(20), Run::Dies(100, 0)]);
        watch(&mut os, 100, &Timings::default());
        assert_eq!(os.cursor_restores, 1, "a hang");
    }

    #[test]
    fn a_session_that_is_ending_is_not_restarted() {
        let mut os = Fake::new(vec![Run::Dies(10, 101), Run::Dies(100, 0)]);
        os.ending_from = Some(secs(5));
        assert_eq!(watch(&mut os, 100, &Timings::default()), End::SessionEnding);
        assert_eq!(os.spawns, 0);
        assert_eq!(os.told.len(), 0);
    }

    #[test]
    fn a_haven_that_cannot_be_started_ends_the_guard_with_a_message() {
        let mut os = Fake::new(vec![Run::Dies(10, 101)]);
        os.spawn_fails = true;
        assert_eq!(watch(&mut os, 100, &Timings::default()), End::GaveUp);
        assert_eq!(os.told.len(), 1);
    }

    #[test]
    fn the_log_time_is_utc_iso() {
        assert_eq!(utc_stamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_stamp(1_000_000_000), "2001-09-09T01:46:40Z");
        assert_eq!(utc_stamp(1_796_376_615), "2026-12-04T09:30:15Z");
    }
}

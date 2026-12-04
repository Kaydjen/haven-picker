//! Hides the mouse cursor system-wide with the Magnification API (`MagShowSystemCursor`).
//!
//! The OS gives the cursor back by itself when the process that hid it ends, however it ends
//! (probe: `TerminateProcess` of the hiding process restored it within 300 ms; the
//! `SetSystemCursor` way does not and needs a guard process). The calls run on one thread of
//! their own because the Magnification runtime belongs to the thread that initialised it.
//!
//! A process that hangs does not end, so the OS would never give the cursor back. The owner
//! therefore sends a refresh about once a second while the cursor is hidden; when none arrives
//! for [`STALE`] the cursor thread shows the cursor by itself.

use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, channel, sync_channel};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use haven_api::CursorVisibility;
use windows_sys::Win32::UI::Magnification::{MagInitialize, MagShowSystemCursor, MagUninitialize};

/// How long a caller waits for the cursor thread to finish a call.
const WAIT: Duration = Duration::from_millis(500);

/// A hidden cursor comes back when no refresh arrived for this long.
const STALE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cmd {
    Hide,
    Show,
    /// "Still alive"; sent without waiting for an answer.
    Refresh,
}

type Ack = SyncSender<()>;

/// The rule behind the safety net, free of the OS and of the real clock: when did the last
/// word from the owner arrive, and is the cursor hidden.
#[derive(Debug)]
struct Watchdog {
    /// When the cursor was hidden or last vouched for; `None` while it is shown.
    since: Option<Instant>,
    stale: Duration,
}

impl Watchdog {
    fn new(stale: Duration) -> Self {
        Self { since: None, stale }
    }

    /// Notes a command; returns the visibility to apply, if the command changes it.
    fn on_cmd(&mut self, cmd: Cmd, now: Instant) -> Option<bool> {
        match cmd {
            Cmd::Hide => {
                self.since = Some(now);
                Some(false)
            }
            Cmd::Show => {
                self.since = None;
                Some(true)
            }
            Cmd::Refresh => {
                // A refresh keeps a hidden cursor hidden; with a shown cursor it means nothing.
                if self.since.is_some() {
                    self.since = Some(now);
                }
                None
            }
        }
    }

    /// How long to wait for the next command; `None` waits for ever (the cursor is shown).
    fn wait(&self, now: Instant) -> Option<Duration> {
        self.since
            .map(|s| (s + self.stale).saturating_duration_since(now))
    }

    /// The time ran out with the cursor hidden: show it, once.
    fn on_timeout(&mut self, now: Instant) -> bool {
        match self.since {
            Some(s) if now.saturating_duration_since(s) >= self.stale => {
                self.since = None;
                true
            }
            _ => false,
        }
    }
}

pub struct WinCursor {
    tx: Mutex<std::sync::mpsc::Sender<(Cmd, Option<Ack>)>>,
}

impl WinCursor {
    /// Starts the thread; it shows the cursor once first (whatever a dead run left behind).
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let spawned = thread::Builder::new()
            .name("haven-cursor".into())
            .spawn(move || run(&rx));
        if let Err(e) = spawned {
            tracing::warn!(target: "cursor", "cursor thread not started: {e}");
        }
        let me = Self { tx: Mutex::new(tx) };
        me.send(Cmd::Show);
        me
    }

    fn send(&self, cmd: Cmd) {
        let (ack_tx, ack_rx) = sync_channel(1);
        let sent = self
            .tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send((cmd, Some(ack_tx)));
        if sent.is_ok() {
            let _ = ack_rx.recv_timeout(WAIT);
        }
    }

    /// Sends a command and does not wait for it to be done.
    fn post(&self, cmd: Cmd) {
        let _ = self
            .tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send((cmd, None));
    }
}

impl Default for WinCursor {
    fn default() -> Self {
        Self::new()
    }
}

impl CursorVisibility for WinCursor {
    fn hide(&self) {
        self.send(Cmd::Hide);
    }

    fn show(&self) {
        self.send(Cmd::Show);
    }

    fn refresh(&self) {
        self.post(Cmd::Refresh);
    }
}

fn run(rx: &Receiver<(Cmd, Option<Ack>)>) {
    // SAFETY: plain calls; the runtime is initialised on this thread and used only here.
    let ready = unsafe { MagInitialize() } != 0;
    if !ready {
        tracing::warn!(target: "cursor", "magnification runtime not available; the cursor stays visible");
    }
    let apply = |show: bool| {
        if ready {
            // SAFETY: plain call.
            if unsafe { MagShowSystemCursor(i32::from(show)) } == 0 {
                tracing::debug!(target: "cursor", "MagShowSystemCursor({show}) failed");
            }
        }
    };
    let mut dog = Watchdog::new(STALE);
    loop {
        let got = match dog.wait(Instant::now()) {
            Some(d) => rx.recv_timeout(d),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match got {
            Ok((cmd, ack)) => {
                if let Some(show) = dog.on_cmd(cmd, Instant::now()) {
                    apply(show);
                }
                if let Some(ack) = ack {
                    let _ = ack.send(());
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if dog.on_timeout(Instant::now()) {
                    tracing::warn!(target: "cursor", "no sign of life for {STALE:?}: the cursor is shown again");
                    apply(true);
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    if ready {
        // SAFETY: the matching call of the `MagInitialize` above.
        unsafe {
            MagShowSystemCursor(1);
            MagUninitialize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STALE_FOR_TEST: Duration = Duration::from_secs(3);

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn a_shown_cursor_waits_for_ever() {
        let t0 = Instant::now();
        let dog = Watchdog::new(STALE_FOR_TEST);
        assert_eq!(dog.wait(t0), None);
    }

    #[test]
    fn a_hidden_cursor_comes_back_when_refreshes_stop() {
        let t0 = Instant::now();
        let mut dog = Watchdog::new(STALE_FOR_TEST);
        assert_eq!(dog.on_cmd(Cmd::Hide, t0), Some(false));
        assert_eq!(dog.wait(at(t0, 1000)), Some(Duration::from_millis(2000)));
        assert!(!dog.on_timeout(at(t0, 2999)), "not yet");
        assert!(dog.on_timeout(at(t0, 3000)));
        assert_eq!(dog.wait(at(t0, 3000)), None, "shown now; nothing more to watch");
        assert!(!dog.on_timeout(at(t0, 9000)), "shown only once");
    }

    #[test]
    fn refreshes_keep_it_hidden() {
        let t0 = Instant::now();
        let mut dog = Watchdog::new(STALE_FOR_TEST);
        dog.on_cmd(Cmd::Hide, t0);
        for s in 1..=10 {
            assert_eq!(dog.on_cmd(Cmd::Refresh, at(t0, s * 1000)), None);
            assert!(!dog.on_timeout(at(t0, s * 1000 + 2500)));
        }
        assert!(dog.on_timeout(at(t0, 10_000 + 3000)));
    }

    #[test]
    fn a_hide_again_counts_as_a_refresh() {
        let t0 = Instant::now();
        let mut dog = Watchdog::new(STALE_FOR_TEST);
        dog.on_cmd(Cmd::Hide, t0);
        dog.on_cmd(Cmd::Hide, at(t0, 2500));
        assert!(!dog.on_timeout(at(t0, 5000)));
        assert!(dog.on_timeout(at(t0, 5500)));
    }

    #[test]
    fn show_stops_the_watch_and_a_late_refresh_does_not_restart_it() {
        let t0 = Instant::now();
        let mut dog = Watchdog::new(STALE_FOR_TEST);
        dog.on_cmd(Cmd::Hide, t0);
        assert_eq!(dog.on_cmd(Cmd::Show, at(t0, 100)), Some(true));
        assert_eq!(dog.on_cmd(Cmd::Refresh, at(t0, 200)), None);
        assert_eq!(dog.wait(at(t0, 200)), None);
        assert!(!dog.on_timeout(at(t0, 60_000)));
    }
}

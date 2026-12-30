//! Hides the mouse cursor system-wide in three ways at once:
//!
//! - a window of haven over the whole screen shows no cursor (`shield`), so no program below
//!   can set one, whatever it draws;
//! - the Magnification API (`MagShowSystemCursor`) hides any cursor shape, also the ones an
//!   application draws from its own resources (VS Code's text cursor), and the OS gives the
//!   cursor back by itself when haven ends;
//! - the system cursors are swapped for a blank one (`SetSystemCursor`), which covers the case
//!   where the Magnification hide had no effect (seen once when haven was started from a
//!   console).
//!
//! The Magnification runtime belongs to the thread that initialised it, so these two run on one
//! thread of their own; the window has another, which has to answer its messages. Unlike the Magnification hide, a swapped cursor stays blank when haven
//! dies, so the way back is guarded three times: the guard process restores the cursors when
//! haven ends in any way but a normal quit ([`restore_system_cursors`]), haven restores them
//! once at every start, and a hang is caught here: the owner sends a refresh about once a
//! second while the cursor is hidden, and when none arrives for [`STALE`] the cursor thread
//! shows the cursor by itself (both ways).
//!
//! Hide saves a copy of each of the 16 system cursors and puts a transparent one in their place;
//! show puts the copies back (or, when that fails, reloads the user's cursor scheme). Show is
//! posted and not waited for, so launching an action is not delayed by it.

use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use haven_api::CursorVisibility;
use windows_sys::Win32::UI::Magnification::{MagInitialize, MagShowSystemCursor, MagUninitialize};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CopyIcon, CreateCursor, DestroyCursor, HCURSOR, LoadCursorW, OCR_APPSTARTING, OCR_CROSS,
    OCR_HAND, OCR_IBEAM, OCR_NO, OCR_NORMAL, OCR_SIZEALL, OCR_SIZENESW, OCR_SIZENS, OCR_SIZENWSE,
    OCR_SIZEWE, OCR_UP, OCR_WAIT, SPI_SETCURSORS, SetSystemCursor, SystemParametersInfoW,
};

use crate::shared::Shared;
use crate::shield::Shield;

/// How long a caller waits for the cursor thread to finish a call.
const WAIT: Duration = Duration::from_millis(500);

/// A hidden cursor comes back when no refresh arrived for this long.
pub(crate) const STALE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cmd {
    Hide,
    Show,
    /// "Still alive"; sent without waiting for an answer.
    Refresh,
}

type Ack = SyncSender<()>;

/// The rule behind the safety net, free of the OS and of the real clock: when did the last
/// word from the owner arrive, and is the cursor hidden.
#[derive(Debug)]
pub(crate) struct Watchdog {
    /// When the cursor was hidden or last vouched for; `None` while it is shown.
    since: Option<Instant>,
    stale: Duration,
}

impl Watchdog {
    pub(crate) fn new(stale: Duration) -> Self {
        Self { since: None, stale }
    }

    /// Notes a command; returns the visibility to apply, if the command changes it.
    pub(crate) fn on_cmd(&mut self, cmd: Cmd, now: Instant) -> Option<bool> {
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

    /// The cursor is hidden, so the time runs.
    pub(crate) fn watching(&self) -> bool {
        self.since.is_some()
    }

    /// How long to wait for the next command; `None` waits for ever (the cursor is shown).
    fn wait(&self, now: Instant) -> Option<Duration> {
        self.since
            .map(|s| (s + self.stale).saturating_duration_since(now))
    }

    /// The time ran out with the cursor hidden: show it, once.
    pub(crate) fn on_timeout(&mut self, now: Instant) -> bool {
        match self.since {
            Some(s) if now.saturating_duration_since(s) >= self.stale => {
                self.since = None;
                true
            }
            _ => false,
        }
    }
}

/// The system cursors that are swapped (the `OCR_*` ids; `LoadCursor` takes the same numbers
/// as `IDC_*`).
/// Help, pin and person have no `OCR_*` name in the bindings; Windows 10 and later have them.
const CURSOR_IDS: [u32; 16] = [
    OCR_NORMAL,
    OCR_IBEAM,
    OCR_WAIT,
    OCR_CROSS,
    OCR_UP,
    OCR_SIZENWSE,
    OCR_SIZENESW,
    OCR_SIZEWE,
    OCR_SIZENS,
    OCR_SIZEALL,
    OCR_NO,
    OCR_HAND,
    OCR_APPSTARTING,
    32651, // help
    32671, // pin
    32672, // person
];

/// Reloads the user's cursor scheme from the registry: every swapped cursor is back. Safe to
/// call from any process at any time.
pub fn restore_system_cursors() -> bool {
    // SAFETY: plain call without pointers.
    unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, std::ptr::null_mut(), 0) != 0 }
}

/// What the cursor thread asks of the system; a fake in the tests.
trait Cursors {
    /// Keeps a copy of the system cursor `id`; false when it could not be copied.
    fn save(&mut self, id: u32) -> bool;
    /// Replaces the system cursor `id` with a transparent one.
    fn blank(&mut self, id: u32) -> bool;
    /// Puts the saved copy of `id` back.
    fn put_back(&mut self, id: u32) -> bool;
    /// Throws away a saved copy that was not put back.
    fn forget(&mut self, id: u32);
    /// Reloads the whole user scheme.
    fn reload_scheme(&mut self);
}

/// Knows which cursors are swapped; turns hide and show into calls on [`Cursors`].
#[derive(Debug, Default)]
struct Swapper {
    /// The ids whose cursor is blank right now, with a saved copy.
    swapped: Vec<u32>,
}

impl Swapper {
    fn hide(&mut self, os: &mut dyn Cursors, ids: &[u32]) {
        if !self.swapped.is_empty() {
            // Already blank: the "copies" would be the blank ones.
            return;
        }
        for &id in ids {
            if !os.save(id) {
                continue;
            }
            if os.blank(id) {
                self.swapped.push(id);
            } else {
                os.forget(id);
            }
        }
    }

    fn show(&mut self, os: &mut dyn Cursors) {
        if self.swapped.is_empty() {
            return;
        }
        let mut all_back = true;
        for id in std::mem::take(&mut self.swapped) {
            if !os.put_back(id) {
                os.forget(id);
                all_back = false;
            }
        }
        if !all_back {
            os.reload_scheme();
        }
    }

    /// Start of the run: whatever a dead run left behind.
    fn start(os: &mut dyn Cursors) -> Self {
        os.reload_scheme();
        Self::default()
    }
}

/// The real thing: the copies live here until they are put back.
struct SysCursors {
    saved: Vec<(u32, HCURSOR)>,
}

impl SysCursors {
    fn take(&mut self, id: u32) -> Option<HCURSOR> {
        let at = self.saved.iter().position(|(i, _)| *i == id)?;
        Some(self.saved.swap_remove(at).1)
    }
}

impl Cursors for SysCursors {
    fn save(&mut self, id: u32) -> bool {
        // SAFETY: shared system cursors are loaded by number and copied; the copy is ours.
        let copy = unsafe {
            let shared = LoadCursorW(std::ptr::null_mut(), id as usize as *const u16);
            if shared.is_null() { shared } else { CopyIcon(shared) }
        };
        if copy.is_null() {
            return false;
        }
        self.saved.push((id, copy));
        true
    }

    fn blank(&mut self, id: u32) -> bool {
        // 32x32, AND bits all set and XOR bits clear: the screen shows through.
        let and = [0xFFu8; 128];
        let xor = [0u8; 128];
        // SAFETY: both planes hold the 32x32 bits the call reads.
        let blank = unsafe {
            CreateCursor(
                std::ptr::null_mut(),
                0,
                0,
                32,
                32,
                and.as_ptr().cast(),
                xor.as_ptr().cast(),
            )
        };
        if blank.is_null() {
            return false;
        }
        // SAFETY: the system takes ownership of `blank` on success (it destroys it itself).
        if unsafe { SetSystemCursor(blank, id) } == 0 {
            // SAFETY: still ours after a failure.
            unsafe { DestroyCursor(blank) };
            return false;
        }
        true
    }

    fn put_back(&mut self, id: u32) -> bool {
        let Some(copy) = self.take(id) else { return false };
        // SAFETY: as in `blank`; the copy is consumed by the call on success.
        if unsafe { SetSystemCursor(copy, id) } == 0 {
            // SAFETY: still ours after a failure.
            unsafe { DestroyCursor(copy) };
            return false;
        }
        true
    }

    fn forget(&mut self, id: u32) {
        if let Some(copy) = self.take(id) {
            // SAFETY: a copy of ours that was never handed over.
            unsafe { DestroyCursor(copy) };
        }
    }

    fn reload_scheme(&mut self) {
        if !restore_system_cursors() {
            tracing::debug!(target: "cursor", "SPI_SETCURSORS failed");
        }
    }
}

pub struct WinCursor {
    tx: Mutex<std::sync::mpsc::Sender<(Cmd, Option<Ack>)>>,
    shield: Option<Shield>,
}

impl WinCursor {
    /// Starts the thread; it reloads the cursor scheme once first (whatever a dead run left
    /// behind).
    pub fn new(shared: &Arc<Shared>) -> Self {
        let (tx, rx) = channel();
        let spawned = thread::Builder::new()
            .name("haven-cursor".into())
            .spawn(move || run(&rx));
        if let Err(e) = spawned {
            tracing::warn!(target: "cursor", "cursor thread not started: {e}");
        }
        let shield = Shield::new(shared)
            .inspect_err(|e| tracing::warn!(target: "cursor", "no window to hide the cursor: {e}"))
            .ok();
        Self { tx: Mutex::new(tx), shield }
    }

    /// Sends a command and waits (a little) until it is done.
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

    fn shield(&self, cmd: Cmd) {
        if let Some(shield) = &self.shield {
            shield.send(cmd);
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

impl CursorVisibility for WinCursor {
    fn hide(&self) {
        self.shield(Cmd::Hide);
        self.send(Cmd::Hide);
    }

    fn show(&self) {
        self.shield(Cmd::Show);
        self.post(Cmd::Show);
    }

    fn show_now(&self) {
        if let Some(shield) = &self.shield {
            shield.send_now(Cmd::Show);
        }
        self.send(Cmd::Show);
    }

    fn refresh(&self) {
        self.shield(Cmd::Refresh);
        self.post(Cmd::Refresh);
    }
}

/// The Magnification hide; does nothing when the runtime is not available.
struct Mag {
    ready: bool,
}

impl Mag {
    /// Initialises the runtime on the calling thread and shows the cursor once.
    fn start() -> Self {
        // SAFETY: plain call; the runtime is used only on this thread.
        let ready = unsafe { MagInitialize() } != 0;
        if !ready {
            tracing::warn!(target: "cursor", "magnification runtime not available; only the cursor swap hides the cursor");
        }
        let me = Self { ready };
        me.show(true);
        me
    }

    fn show(&self, show: bool) {
        // SAFETY: plain call on the thread that initialised the runtime.
        if self.ready && unsafe { MagShowSystemCursor(i32::from(show)) } == 0 {
            tracing::warn!(target: "cursor", "MagShowSystemCursor({show}) failed");
        }
    }
}

impl Drop for Mag {
    fn drop(&mut self) {
        if self.ready {
            self.show(true);
            // SAFETY: the matching call of `MagInitialize` in `start`.
            unsafe { MagUninitialize() };
        }
    }
}

fn run(rx: &Receiver<(Cmd, Option<Ack>)>) {
    let mag = Mag::start();
    let mut os = SysCursors { saved: Vec::new() };
    let mut swap = Swapper::start(&mut os);
    let mut dog = Watchdog::new(STALE);
    loop {
        let got = match dog.wait(Instant::now()) {
            Some(d) => rx.recv_timeout(d),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match got {
            Ok((cmd, ack)) => {
                match dog.on_cmd(cmd, Instant::now()) {
                    Some(false) => {
                        mag.show(false);
                        swap.hide(&mut os, &CURSOR_IDS);
                    }
                    Some(true) => {
                        swap.show(&mut os);
                        mag.show(true);
                    }
                    None => {}
                }
                if let Some(ack) = ack {
                    let _ = ack.send(());
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if dog.on_timeout(Instant::now()) {
                    tracing::warn!(target: "cursor", "no sign of life for {STALE:?}: the cursor is shown again");
                    swap.show(&mut os);
                    mag.show(true);
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    swap.show(&mut os);
    // `mag` shows the cursor and closes the runtime when it is dropped here.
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

    #[derive(Default)]
    struct Fake {
        log: Vec<String>,
        fail_save: Vec<u32>,
        fail_put_back: Vec<u32>,
    }

    impl Cursors for Fake {
        fn save(&mut self, id: u32) -> bool {
            self.log.push(format!("save {id}"));
            !self.fail_save.contains(&id)
        }
        fn blank(&mut self, id: u32) -> bool {
            self.log.push(format!("blank {id}"));
            true
        }
        fn put_back(&mut self, id: u32) -> bool {
            self.log.push(format!("back {id}"));
            !self.fail_put_back.contains(&id)
        }
        fn forget(&mut self, id: u32) {
            self.log.push(format!("forget {id}"));
        }
        fn reload_scheme(&mut self) {
            self.log.push("scheme".into());
        }
    }

    #[test]
    fn there_are_16_distinct_cursor_ids() {
        let mut ids = CURSOR_IDS.to_vec();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 16);
    }

    #[test]
    fn start_reloads_the_scheme_once() {
        let mut os = Fake::default();
        Swapper::start(&mut os);
        assert_eq!(os.log, ["scheme"]);
    }

    #[test]
    fn hide_saves_then_blanks_each_cursor_and_show_puts_them_back() {
        let mut os = Fake::default();
        let mut s = Swapper::default();
        s.hide(&mut os, &[1, 2]);
        assert_eq!(os.log, ["save 1", "blank 1", "save 2", "blank 2"]);
        os.log.clear();
        s.show(&mut os);
        assert_eq!(os.log, ["back 1", "back 2"], "no scheme reload when all came back");
        os.log.clear();
        s.show(&mut os);
        assert_eq!(os.log.len(), 0, "a second show does nothing");
    }

    #[test]
    fn a_second_hide_does_not_save_the_blank_cursors() {
        let mut os = Fake::default();
        let mut s = Swapper::default();
        s.hide(&mut os, &[1]);
        os.log.clear();
        s.hide(&mut os, &[1]);
        assert_eq!(os.log.len(), 0);
    }

    #[test]
    fn a_cursor_that_cannot_be_saved_is_left_alone() {
        let mut os = Fake { fail_save: vec![1], ..Fake::default() };
        let mut s = Swapper::default();
        s.hide(&mut os, &[1, 2]);
        assert_eq!(os.log, ["save 1", "save 2", "blank 2"]);
    }

    #[test]
    fn a_failed_put_back_reloads_the_scheme() {
        let mut os = Fake { fail_put_back: vec![2], ..Fake::default() };
        let mut s = Swapper::default();
        s.hide(&mut os, &[1, 2]);
        os.log.clear();
        s.show(&mut os);
        assert_eq!(os.log, ["back 1", "back 2", "forget 2", "scheme"]);
    }
}

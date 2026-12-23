//! Lending the keyboard: whoever wants to send keys waits here until haven's grab is gone and
//! the compositor has seen it go, and no new grab is made before the keys are through. A pinned
//! field that has the keyboard gives it up first.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use haven_api::Hotkey;
use smithay_client_toolkit::reexports::client::protocol::wl_callback::{self, WlCallback};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, QueueHandle};

use super::{Command, State, WaylandThread};

/// How long to wait for haven to let go of the keyboard.
const PATIENCE: Duration = Duration::from_secs(1);
/// A borrower that never returns does not keep haven from its own keyboard for ever.
const LONGEST: Duration = Duration::from_secs(15);

/// A window that has just got the keyboard back needs a moment to act on shortcuts: Qt
/// activates it only after a round trip of its own, which nothing outside it can see.
const SETTLE: Duration = Duration::from_millis(50);

pub(crate) struct Back {
    /// haven's menu chords: pressing one would open haven again.
    chords: Vec<Hotkey>,
    just_returned: bool,
}

pub(super) type Answer = mpsc::Sender<Back>;

/// Tells the borrowers apart.
static NUMBERS: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(super) struct Lending {
    lent: Option<u64>,
    /// The grab has gone and nobody has borrowed the keyboard since.
    pub returned: bool,
    waiting: Vec<(u64, Answer)>,
}

impl Lending {
    pub fn is_lent(&self) -> bool {
        self.lent.is_some()
    }

    /// Someone waits to borrow.
    pub fn is_wanted(&self) -> bool {
        !self.waiting.is_empty()
    }
}

/// The keyboard is not haven's while this lives.
pub(crate) struct Lease<'a> {
    thread: &'a WaylandThread,
    number: u64,
    pub chords: Vec<Hotkey>,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.thread.send(Command::GiveBack(self.number));
    }
}

impl WaylandThread {
    /// Waits for the keyboard to be back with the window in front; `None` while haven keeps it.
    /// One borrower at a time: the caller sees to that.
    pub(crate) fn borrow_keyboard(&self) -> Option<Lease<'_>> {
        let (answer, answered) = mpsc::channel::<Back>();
        let number = NUMBERS.fetch_add(1, Ordering::Relaxed);
        self.send(Command::Borrow(number, answer));
        let mut lease = Lease {
            thread: self,
            number,
            chords: Vec::new(),
        };
        let back = answered.recv_timeout(PATIENCE).ok()?;
        lease.chords = back.chords;
        if back.just_returned {
            thread::sleep(SETTLE);
        }
        Some(lease)
    }
}

pub(super) struct Lent {
    number: u64,
    answer: Answer,
}

impl State {
    pub(super) fn borrow(&mut self, number: u64, answer: Answer) {
        self.lending.waiting.push((number, answer));
        self.lend();
        self.pins_let_go();
    }

    /// Answers the borrower once the grab and the pinned fields have let go.
    pub(super) fn lend(&mut self) {
        if !self.surfaces.grab.is_empty() || self.lending.lent.is_some() || self.pins_hold() {
            return;
        }
        let Some((number, answer)) = self.lending.waiting.pop() else {
            return;
        };
        self.lending.lent = Some(number);
        // Answered when the compositor has handled everything before this, the grab included.
        self.conn.display().sync(&self.qh, Lent { number, answer });
        self.after(LONGEST, move |state| state.give_back(number));
    }

    pub(super) fn give_back(&mut self, number: u64) {
        self.lending.waiting.retain(|(n, _)| *n != number);
        if self.lending.lent == Some(number) {
            self.lending.lent = None;
            self.reconcile();
            self.apply_pin_keyboard();
        }
    }
}

impl Dispatch<WlCallback, Lent> for State {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        _: wl_callback::Event,
        lent: &Lent,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if state.lending.lent == Some(lent.number) {
            // The window list has caught up by now as well.
            let chords = state
                .input
                .chords
                .iter()
                .map(|b| b.hotkey.clone())
                .collect();
            let just_returned = std::mem::take(&mut state.lending.returned);
            let _ = lent.answer.send(Back {
                chords,
                just_returned,
            });
        }
    }
}

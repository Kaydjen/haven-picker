//! The count of the Recycle Bin, shared by all searches. Asking Windows takes a while when the
//! bin holds many files, so one count at a time runs on its own thread and its result is kept
//! for a moment.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::recycle::Contents;

/// What asks Windows; `None` when it did not tell. Tests put a slow fake here.
pub type Counter = Arc<dyn Fn() -> Option<Contents> + Send + Sync>;

/// A count is used again for this long.
const KEEP_FOR: Duration = Duration::from_secs(3);
/// How often a waiting caller looks whether it was cancelled.
const POLL: Duration = Duration::from_millis(10);

#[derive(Default)]
struct State {
    kept: Option<(Contents, Instant)>,
    running: bool,
    /// Grows when the bin was emptied: a count that started before is out of date.
    emptied: u64,
    /// Grows with every failed count, so that who waited for it gives up.
    failed: u64,
}

struct Shared {
    counter: Counter,
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One run of the counter. Reports on drop, so also when the counter panics.
struct Run {
    shared: Arc<Shared>,
    emptied: u64,
    found: Option<Contents>,
}

impl Drop for Run {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        state.running = false;
        if state.emptied == self.emptied {
            match self.found {
                Some(c) => state.kept = Some((c, Instant::now())),
                None => state.failed += 1,
            }
        }
        self.shared.changed.notify_all();
    }
}

/// A count that is not known yet, to wait for with [`BinCount::wait`].
#[derive(Debug)]
pub struct Ticket {
    failed: u64,
}

#[derive(Debug)]
pub enum Lookup {
    Known(Contents),
    Pending(Ticket),
}

pub struct BinCount {
    shared: Arc<Shared>,
    keep_for: Duration,
}

impl BinCount {
    pub fn new(counter: Counter) -> Self {
        let shared =
            Arc::new(Shared { counter, state: Mutex::default(), changed: Condvar::new() });
        Self { shared, keep_for: KEEP_FOR }
    }

    /// The kept count, or else a ticket for the running one (started here if none runs).
    /// Never waits.
    pub fn lookup(&self) -> Lookup {
        let mut state = self.shared.state();
        if let Some(c) = self.fresh(&state) {
            return Lookup::Known(c);
        }
        let ticket = Ticket { failed: state.failed };
        self.start(&mut state);
        Lookup::Pending(ticket)
    }

    /// Waits for the count. `None` when it failed, after `limit`, or once `cancelled` says so.
    pub fn wait(
        &self,
        ticket: &Ticket,
        limit: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<Contents> {
        let deadline = Instant::now() + limit;
        let mut state = self.shared.state();
        loop {
            if cancelled() {
                return None;
            }
            if let Some(c) = self.fresh(&state) {
                return Some(c);
            }
            if state.failed != ticket.failed || Instant::now() >= deadline {
                return None;
            }
            // The count that ran may have been out of date: then a new one is needed.
            self.start(&mut state);
            state = self
                .shared
                .changed
                .wait_timeout(state, POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Drops the kept count, and the running one will not be kept: the bin was emptied.
    pub fn forget(&self) {
        let mut state = self.shared.state();
        state.emptied += 1;
        state.kept = None;
    }

    fn fresh(&self, state: &State) -> Option<Contents> {
        state.kept.filter(|(_, at)| at.elapsed() < self.keep_for).map(|(c, _)| c)
    }

    fn start(&self, state: &mut State) {
        if state.running {
            return;
        }
        state.running = true;
        let shared = Arc::clone(&self.shared);
        let emptied = state.emptied;
        let spawned = thread::Builder::new().name("launcher-bin-count".into()).spawn(move || {
            let mut run = Run { shared, emptied, found: None };
            run.found = (run.shared.counter)();
        });
        if spawned.is_err() {
            state.running = false;
            state.failed += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    const LONG: Duration = Duration::from_secs(5);

    fn never() -> bool {
        false
    }

    /// The n-th count takes `takes` and finds n items; `calls` is n.
    fn slow(takes: Duration) -> (BinCount, Arc<AtomicU64>) {
        let calls = Arc::new(AtomicU64::new(0));
        let seen = Arc::clone(&calls);
        let count = BinCount::new(Arc::new(move || {
            let n = seen.fetch_add(1, Ordering::SeqCst) + 1;
            thread::sleep(takes);
            Some(Contents { items: n, bytes: 0 })
        }));
        (count, calls)
    }

    fn ticket(count: &BinCount) -> Ticket {
        match count.lookup() {
            Lookup::Pending(t) => t,
            Lookup::Known(c) => panic!("already known: {c:?}"),
        }
    }

    fn items(found: Option<Contents>) -> Option<u64> {
        found.map(|c| c.items)
    }

    #[test]
    fn the_wait_ends_at_the_limit_and_the_count_goes_on() {
        let (count, calls) = slow(Duration::from_millis(200));
        let t = ticket(&count);
        let started = Instant::now();
        assert_eq!(count.wait(&t, Duration::from_millis(30), &never), None);
        assert!(started.elapsed() < Duration::from_millis(150));
        assert_eq!(items(count.wait(&t, LONG, &never)), Some(1));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_old_count_is_taken_again() {
        let (mut count, calls) = slow(Duration::ZERO);
        count.keep_for = Duration::from_millis(100);
        assert_eq!(items(count.wait(&ticket(&count), LONG, &never)), Some(1));
        assert!(matches!(count.lookup(), Lookup::Known(Contents { items: 1, .. })));
        thread::sleep(Duration::from_millis(120));
        assert_eq!(items(count.wait(&ticket(&count), LONG, &never)), Some(2));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_count_from_before_the_emptying_is_not_kept() {
        let (count, calls) = slow(Duration::from_millis(80));
        let t = ticket(&count);
        count.forget();
        // The one that waits gets the count that started afterwards, never the old one.
        assert_eq!(items(count.wait(&t, LONG, &never)), Some(2));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_failed_or_dead_count_ends_the_wait_and_is_not_kept() {
        for panics in [false, true] {
            let calls = Arc::new(AtomicU64::new(0));
            let seen = Arc::clone(&calls);
            let count = BinCount::new(Arc::new(move || {
                seen.fetch_add(1, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(20));
                assert!(!panics, "the counter dies (expected by this test)");
                None
            }));
            let started = Instant::now();
            assert_eq!(count.wait(&ticket(&count), LONG, &never), None);
            assert!(started.elapsed() < Duration::from_secs(2), "panics: {panics}");
            assert_eq!(count.wait(&ticket(&count), LONG, &never), None);
            assert_eq!(calls.load(Ordering::SeqCst), 2);
        }
    }
}

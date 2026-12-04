//! The timer thread: a heap of deadlines that posts `Inbound::Timer` / `Inbound::App` when one
//! is due. It sleeps on a condition variable (no polling) and never touches core state.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use haven_api::{Clock, TimerFired, TimerId};

use crate::inbox::{AppTimer, Inbound, Inbox};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Core(TimerId),
    App(u64),
}

enum What {
    Core(TimerId),
    App(AppTimer),
}

#[derive(Default)]
struct Heap {
    /// `(due, seq)` ordered; `seq` makes entries unique.
    queue: BinaryHeap<Reverse<(Instant, u64)>>,
    entries: HashMap<u64, (Key, What)>,
    live: HashMap<Key, u64>,
    next_seq: u64,
    next_app: u64,
    stop: bool,
}

struct Shared {
    heap: Mutex<Heap>,
    cv: Condvar,
}

pub struct Scheduler {
    shared: Arc<Shared>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl Scheduler {
    pub fn start(inbox: Inbox, clock: Arc<dyn Clock>) -> Self {
        let shared = Arc::new(Shared {
            heap: Mutex::new(Heap::default()),
            cv: Condvar::new(),
        });
        let s = Arc::clone(&shared);
        let join = thread::Builder::new()
            .name("haven-scheduler".into())
            .spawn(move || run(&s, &inbox, &*clock))
            .ok();
        Self {
            shared,
            join: Mutex::new(join),
        }
    }

    fn push(&self, key: Key, what: What, after: Duration) {
        let mut h = self.shared.heap.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(old) = h.live.remove(&key) {
            h.entries.remove(&old);
        }
        let seq = h.next_seq;
        h.next_seq += 1;
        h.queue.push(Reverse((Instant::now() + after, seq)));
        h.live.insert(key.clone(), seq);
        h.entries.insert(seq, (key, what));
        drop(h);
        self.shared.cv.notify_one();
    }

    /// Arms (or re-arms) a core timer.
    pub fn set(&self, id: TimerId, after_ms: u32) {
        self.push(
            Key::Core(id),
            What::Core(id),
            Duration::from_millis(u64::from(after_ms)),
        );
    }

    pub fn cancel(&self, id: TimerId) {
        let mut h = self.shared.heap.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(seq) = h.live.remove(&Key::Core(id)) {
            h.entries.remove(&seq);
        }
    }

    /// Posts `timer` after `after`. The returned handle cancels it.
    pub fn after(&self, timer: AppTimer, after: Duration) -> u64 {
        let n = {
            let mut h = self.shared.heap.lock().unwrap_or_else(PoisonError::into_inner);
            h.next_app += 1;
            h.next_app
        };
        self.push(Key::App(n), What::App(timer), after);
        n
    }

    pub fn cancel_app(&self, handle: u64) {
        let mut h = self.shared.heap.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(seq) = h.live.remove(&Key::App(handle)) {
            h.entries.remove(&seq);
        }
    }

    pub fn stop(&self) {
        self.shared
            .heap
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stop = true;
        self.shared.cv.notify_one();
        let join = self
            .join
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(j) = join {
            let _ = j.join();
        }
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(shared: &Shared, inbox: &Inbox, clock: &dyn Clock) {
    let mut h = shared.heap.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        if h.stop {
            return;
        }
        let now = Instant::now();
        match h.queue.peek().copied() {
            None => {
                h = shared.cv.wait(h).unwrap_or_else(PoisonError::into_inner);
            }
            Some(Reverse((due, seq))) if due <= now => {
                h.queue.pop();
                // A cancelled or replaced entry left its heap slot behind: skip it.
                let Some((key, what)) = h.entries.remove(&seq) else {
                    continue;
                };
                h.live.remove(&key);
                let at = clock.now();
                inbox.post(match what {
                    What::Core(id) => Inbound::Timer(TimerFired { id, at }),
                    What::App(t) => Inbound::App(t, at),
                });
            }
            Some(Reverse((due, _))) => {
                let (g, _) = shared
                    .cv
                    .wait_timeout(h, due - now)
                    .unwrap_or_else(PoisonError::into_inner);
                h = g;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::MonoClock;
    use haven_api::TimerId;

    #[test]
    fn timers_fire_in_due_order_and_can_be_cancelled() {
        let (inbox, rx) = Inbox::channel();
        let s = Scheduler::start(inbox, Arc::new(MonoClock::new()));
        s.set(TimerId(1), 60);
        s.set(TimerId(2), 20);
        s.set(TimerId(3), 30);
        s.cancel(TimerId(3));
        let mut got = Vec::new();
        while let Ok(Inbound::Timer(t)) = rx.recv_timeout(Duration::from_millis(500)) {
            got.push(t.id);
        }
        assert_eq!(got, vec![TimerId(2), TimerId(1)]);
        s.stop();
    }

    #[test]
    fn re_arming_replaces_the_old_deadline() {
        let (inbox, rx) = Inbox::channel();
        let s = Scheduler::start(inbox, Arc::new(MonoClock::new()));
        s.set(TimerId(1), 20);
        s.set(TimerId(1), 80);
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(300)),
            Ok(Inbound::Timer(_))
        ));
        s.stop();
    }
}

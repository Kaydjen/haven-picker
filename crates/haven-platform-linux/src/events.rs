//! Where the adapters post. The sink arrives after the threads have started, so a thread that
//! died before that is reported as soon as the sink is there.

use std::sync::{Arc, Mutex, PoisonError};

use haven_api::{Clock, PlatformEvent, Sink, Stamp};

struct Inner {
    sink: Option<Arc<dyn Sink>>,
    dead: Option<PlatformEvent>,
}

pub(crate) struct Events {
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
}

impl Events {
    pub(crate) fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            inner: Mutex::new(Inner {
                sink: None,
                dead: None,
            }),
        }
    }

    pub(crate) fn attach(&self, sink: Arc<dyn Sink>) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(event) = inner.dead.take() {
            sink.post(event);
        }
        inner.sink = Some(sink);
    }

    pub(crate) fn now(&self) -> Stamp {
        self.clock.now()
    }

    /// Posts to the sink, outside of the lock: the sink may call back into an adapter.
    pub(crate) fn post(&self, event: PlatformEvent) {
        let sink = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sink
            .clone();
        if let Some(sink) = sink {
            sink.post(event);
        }
    }

    pub(crate) fn thread_died(&self, name: &str) {
        let event = PlatformEvent::ThreadDied {
            name: name.to_owned(),
            at: self.clock.now(),
        };
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        match &inner.sink {
            Some(sink) => sink.post(event),
            None => inner.dead = Some(event),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::MonotonicClock;

    #[derive(Default)]
    struct Seen(Mutex<Vec<String>>);

    impl Sink for Seen {
        fn post(&self, event: PlatformEvent) {
            if let PlatformEvent::ThreadDied { name, .. } = event {
                self.0
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(name);
            }
        }
    }

    #[test]
    fn a_death_before_the_sink_is_reported_once_it_attaches() {
        let events = Events::new(Arc::new(MonotonicClock));
        events.thread_died("early");
        let seen = Arc::new(Seen::default());
        events.attach(seen.clone());
        events.thread_died("late");
        assert_eq!(
            *seen.0.lock().unwrap_or_else(PoisonError::into_inner),
            ["early", "late"]
        );
    }
}

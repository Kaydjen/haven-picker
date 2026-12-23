//! `EnvWatch`: the Wayland thread tells of the front window and the monitors, a thread of its
//! own hears on the session bus that the screen is locked.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use haven_api::{EnvEvent, EnvWatch, PlatformError, PlatformEvent, PlatformResult, Sink};
use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;

use crate::events::Events;
use crate::wayland::{Command, WaylandThread};

const THREAD_NAME: &str = "haven-env";
const SCREEN_SAVER: &str = "org.freedesktop.ScreenSaver";

/// The connection the lock is heard on, and whether closing it is wanted.
struct Listener {
    bus: Connection,
    stopped: Arc<AtomicBool>,
}

pub struct LinuxEnvWatch {
    wayland: Arc<WaylandThread>,
    listener: Mutex<Option<Listener>>,
}

fn failed(e: impl std::fmt::Display) -> PlatformError {
    PlatformError::new("os_error", format!("screen lock watch: {e}"))
}

fn listen(signals: MessageIterator, events: &Events, stopped: &AtomicBool) {
    for message in signals {
        let Ok(message) = message else { break };
        // Unlocking is of no interest.
        if message
            .body()
            .deserialize::<bool>()
            .is_ok_and(|locked| locked)
        {
            events.post(PlatformEvent::Env {
                event: EnvEvent::SessionLock,
                at: events.now(),
            });
        }
    }
    if !stopped.load(Ordering::SeqCst) {
        tracing::warn!("the session bus is gone: a screen lock no longer closes the menu");
    }
}

impl LinuxEnvWatch {
    pub(crate) fn new(wayland: Arc<WaylandThread>) -> Self {
        Self {
            wayland,
            listener: Mutex::new(None),
        }
    }

    fn connect(&self) -> PlatformResult<Listener> {
        let bus = Connection::session().map_err(failed)?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .interface(SCREEN_SAVER)
            .map_err(failed)?
            .member("ActiveChanged")
            .map_err(failed)?
            .build();
        let signals = MessageIterator::for_match_rule(rule, &bus, Some(16)).map_err(failed)?;
        let stopped = Arc::new(AtomicBool::new(false));
        let (events, flag) = (self.wayland.events(), Arc::clone(&stopped));
        thread::Builder::new()
            .name(THREAD_NAME.into())
            .spawn(move || listen(signals, &events, &flag))
            .map_err(failed)?;
        Ok(Listener { bus, stopped })
    }
}

impl EnvWatch for LinuxEnvWatch {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.wayland.attach(sink);
    }

    fn start(&self) -> PlatformResult<()> {
        let mut listener = self.listener.lock().unwrap_or_else(PoisonError::into_inner);
        if listener.is_none() {
            // The front window and the monitors are watched even without the bus.
            self.wayland.send(Command::Watch(true));
            *listener = Some(self.connect()?);
        }
        Ok(())
    }

    fn stop(&self) {
        self.wayland.send(Command::Watch(false));
        let listener = self
            .listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(listener) = listener {
            listener.stopped.store(true, Ordering::SeqCst);
            let _ = listener.bus.close();
        }
    }
}

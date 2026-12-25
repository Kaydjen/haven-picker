//! The one inbox of the owner thread and everything that posts to it: the sink platform adapters
//! use, the cursor/foreground/monitor facts that go in front of a hotkey, and the latency trace.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Instant;

use crossbeam_channel as xb;
use haven_api::{
    EnvEvent, HotkeyEdge, MonitorInfo, PlatformEvent, PluginId, RequestId, Sink, Stamp, TimerFired,
};
use haven_config::io::Loaded;
use haven_core::{Context, Msg};
use haven_host::HostEvent;

use crate::backend::SharedBackend;
use crate::ipc::{Request, Response};

/// Timers of the app itself (the core's timers are `Inbound::Timer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppTimer {
    /// The prestart delay of a plugin elapsed.
    Prestart(PluginId),
    /// A card nobody answered is dismissed.
    CardTimeout(RequestId),
    /// A toast of a plugin shown over the menu is taken down (the number of the toast).
    ToastHide(u64),
    /// A closable message runs out of time (its generation: a restart makes a new one).
    NoteHide(u64),
    /// While the cursor is hidden: tell the cursor thread the app is alive (the number of the
    /// hide it belongs to).
    CursorRefresh(u64),
    /// Tell the guard process the owner thread is alive.
    Heartbeat,
    /// The fields stayed unchanged long enough to be saved (the number of the change).
    SaveFields(u64),
    /// A pause of the hotkeys runs out (the number of the pause).
    ResumeHotkeys(u64),
    /// No window was in front: look again (the number of the wait).
    LookAgain(u64),
}

/// Everything the owner thread reacts to.
pub enum Inbound {
    Msg(Msg),
    /// An event of a plugin process, in the host's own types.
    Host(haven_protocol::PluginId, HostEvent),
    /// A request from the pipe; the answer goes back through `reply`.
    Cli {
        request: Request,
        reply: Sender<Response>,
    },
    /// The config watcher read and parsed the file.
    Config(Box<Loaded>),
    Timer(TimerFired),
    App(AppTimer, Stamp),
    /// The render thread handed the first frame of a freshly opened wheel to the OS.
    FirstFrame,
    /// The settings window did not start (why); the file is opened instead.
    WindowFailed(String),
    /// Make the owner fail on purpose (tests of the guard).
    Fault(crate::app::Fault),
    /// Ends the loop (quit from the tray, the pipe or a test).
    Stop,
}

/// A cloneable way to post to the owner thread. Never blocks.
#[derive(Clone)]
pub struct Inbox {
    tx: xb::Sender<Inbound>,
}

impl Inbox {
    pub fn channel() -> (Self, xb::Receiver<Inbound>) {
        let (tx, rx) = xb::unbounded();
        (Self { tx }, rx)
    }

    pub fn post(&self, item: Inbound) {
        // A closed inbox means the app is shutting down: nothing to tell.
        let _ = self.tx.send(item);
    }

    pub fn msg(&self, msg: Msg) {
        self.post(Inbound::Msg(msg));
    }
}

/// Microseconds on the process clock (`Instant` is the performance counter on Windows).
pub fn micros() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let origin = *ORIGIN.get_or_init(Instant::now);
    u64::try_from(origin.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// `haven --trace-latency`: the time from the hotkey to the first frame handed to the OS.
#[derive(Debug, Default)]
pub struct Trace {
    enabled: bool,
    /// Process-clock microseconds of the hotkey that is waiting for its first frame; 0 = none.
    start_us: AtomicU64,
}

impl Trace {
    pub fn new(enabled: bool) -> Arc<Self> {
        Arc::new(Self {
            enabled,
            start_us: AtomicU64::new(0),
        })
    }

    pub fn mark_start(&self) {
        if self.enabled {
            // 0 means "none", so a (theoretical) exact zero is bumped.
            self.start_us.store(micros().max(1), Ordering::SeqCst);
        }
    }

    /// Called after the first commit of an open; returns the elapsed microseconds once.
    pub fn finish(&self) -> Option<u64> {
        if !self.enabled {
            return None;
        }
        let start = self.start_us.swap(0, Ordering::SeqCst);
        (start != 0).then(|| micros().saturating_sub(start))
    }
}

/// Facts the core wants right before it may open a menu.
pub struct ContextSource {
    backend: SharedBackend,
    monitors: Mutex<Vec<MonitorInfo>>,
}

impl ContextSource {
    pub fn new(backend: SharedBackend) -> Arc<Self> {
        let monitors = backend.get().displays.monitors();
        Arc::new(Self {
            backend,
            monitors: Mutex::new(monitors),
        })
    }

    pub fn set_monitors(&self, list: Vec<MonitorInfo>) {
        *self.monitors.lock().unwrap_or_else(PoisonError::into_inner) = list;
    }

    pub fn monitors(&self) -> Vec<MonitorInfo> {
        self.monitors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn context(&self) -> Context {
        Context {
            foreground: self.backend.get().foreground.current(),
            ..self.press_context()
        }
    }

    /// What must be read at the press itself, on the hotkey or hook thread. The foreground
    /// query can be slow, so the owner thread asks it when it takes the press.
    pub fn press_context(&self) -> Context {
        Context {
            cursor: self.backend.get().pointer.cursor_position(),
            foreground: None,
            monitors: Some(self.monitors()),
        }
    }
}

/// What platform adapters post to: wraps their events into `Msg`s. A pressed hotkey is preceded
/// by a `Msg::Context` (cursor, monitors) so the core never has to ask.
pub struct AppSink {
    pub inbox: Inbox,
    pub context: Arc<ContextSource>,
    pub trace: Arc<Trace>,
}

impl Sink for AppSink {
    fn post(&self, event: PlatformEvent) {
        match &event {
            PlatformEvent::Hotkey(h) if h.edge == HotkeyEdge::Pressed => {
                self.trace.mark_start();
                self.inbox.msg(Msg::Context(self.context.press_context()));
            }
            PlatformEvent::Env {
                event: EnvEvent::DisplayChanged(list),
                ..
            } => self.context.set_monitors(list.clone()),
            _ => {}
        }
        self.inbox.msg(Msg::Platform(event));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trace_reports_once_per_hotkey() {
        let t = Trace::new(true);
        assert!(t.finish().is_none(), "nothing started");
        t.mark_start();
        assert!(t.finish().is_some());
        assert!(t.finish().is_none(), "reported once");
    }

    #[test]
    fn a_disabled_trace_stays_silent() {
        let t = Trace::new(false);
        t.mark_start();
        assert!(t.finish().is_none());
    }
}

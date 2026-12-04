//! Hides the mouse cursor system-wide with the Magnification API (`MagShowSystemCursor`).
//!
//! The OS gives the cursor back by itself when the process that hid it ends, however it ends
//! (probe: `TerminateProcess` of the hiding process restored it within 300 ms; the
//! `SetSystemCursor` way does not and needs a guard process). The calls run on one thread of
//! their own because the Magnification runtime belongs to the thread that initialised it.

use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use haven_api::CursorVisibility;
use windows_sys::Win32::UI::Magnification::{MagInitialize, MagShowSystemCursor, MagUninitialize};

/// How long a caller waits for the cursor thread to finish a call.
const WAIT: Duration = Duration::from_millis(500);

enum Cmd {
    Hide,
    Show,
}

type Ack = SyncSender<()>;

pub struct WinCursor {
    tx: Mutex<std::sync::mpsc::Sender<(Cmd, Ack)>>,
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
            .send((cmd, ack_tx));
        if sent.is_ok() {
            let _ = ack_rx.recv_timeout(WAIT);
        }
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
}

fn run(rx: &Receiver<(Cmd, Ack)>) {
    // SAFETY: plain calls; the runtime is initialised on this thread and used only here.
    let ready = unsafe { MagInitialize() } != 0;
    if !ready {
        tracing::warn!(target: "cursor", "magnification runtime not available; the cursor stays visible");
    }
    while let Ok((cmd, ack)) = rx.recv() {
        if ready {
            let show = i32::from(matches!(cmd, Cmd::Show));
            // SAFETY: plain call.
            if unsafe { MagShowSystemCursor(show) } == 0 {
                tracing::debug!(target: "cursor", "MagShowSystemCursor({show}) failed");
            }
        }
        let _ = ack.send(());
    }
    if ready {
        // SAFETY: the matching call of the `MagInitialize` above.
        unsafe {
            MagShowSystemCursor(1);
            MagUninitialize();
        }
    }
}

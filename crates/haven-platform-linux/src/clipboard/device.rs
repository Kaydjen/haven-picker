//! haven's own connection for data control. A thread of it follows what is on the clipboard and
//! in the primary selection, and answers programs that paste what haven has put there. Any
//! other thread may read or write through it.

use std::os::fd::AsFd;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use haven_api::{PlatformError, PlatformResult};
use rustix::pipe::{PipeFlags, pipe_with};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::{
    self, ExtDataControlDeviceV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::ExtDataControlManagerV1;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::{
    self, ExtDataControlOfferV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_source_v1::{
    self, ExtDataControlSourceV1,
};

use super::{Content, is_text, pipe};
use crate::wayland::Shared;

/// How long the compositor may take to answer.
const COMPOSITOR: Duration = Duration::from_secs(1);

/// What a program, haven or another, offers.
#[derive(Clone)]
pub(crate) struct Offer {
    proxy: ExtDataControlOfferV1,
    pub types: Vec<String>,
}

#[derive(Default)]
struct Selection {
    offer: Option<Offer>,
    /// Counts every change.
    serial: u64,
    /// The window in front when it was set.
    window: Option<u64>,
}

/// What became of something haven offers.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Served {
    /// How often its text has been asked for, and when last.
    pub text_reads: u64,
    pub last_read: Option<Instant>,
    /// Something else took its place.
    pub replaced: bool,
}

#[derive(Default)]
struct Board {
    clipboard: Selection,
    primary: Selection,
    /// The newest thing haven offers, with its number.
    own: (u64, Served),
    gone: bool,
}

#[derive(Default)]
struct Watched {
    board: Mutex<Board>,
    changed: Condvar,
}

impl Watched {
    fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, edit: impl FnOnce(&mut Board)) {
        edit(&mut self.board());
        self.changed.notify_all();
    }
}

/// Something haven has put on the clipboard.
pub(crate) struct Source(u64);

struct SourceData {
    number: u64,
    content: Content,
}

struct State {
    watched: Arc<Watched>,
    shared: Arc<Shared>,
    /// The first events tell what was there before haven; no window can be named for it.
    started: bool,
}

pub(crate) struct DataControl {
    conn: Connection,
    qh: QueueHandle<State>,
    manager: ExtDataControlManagerV1,
    device: ExtDataControlDeviceV1,
    watched: Arc<Watched>,
}

impl DataControl {
    pub(crate) fn start(shared: Arc<Shared>) -> PlatformResult<Arc<Self>> {
        let failed =
            |e: &dyn std::fmt::Display| PlatformError::new("os_error", format!("clipboard: {e}"));
        let conn = Connection::connect_to_env().map_err(|e| failed(&e))?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| failed(&e))?;
        let qh = queue.handle();
        let manager: ExtDataControlManagerV1 = globals
            .bind(&qh, 1..=1, ())
            .map_err(|_| PlatformError::unsupported("clipboard without focus"))?;
        let seat: WlSeat = globals.bind(&qh, 1..=1, ()).map_err(|e| failed(&e))?;
        let device = manager.get_data_device(&seat, &qh, ());
        let watched = Arc::new(Watched::default());
        let mut state = State {
            watched: Arc::clone(&watched),
            shared,
            started: false,
        };
        queue.roundtrip(&mut state).map_err(|e| failed(&e))?;
        state.started = true;
        let report = Arc::clone(&watched);
        thread::Builder::new()
            .name("haven-clipboard".into())
            .spawn(move || {
                while queue.blocking_dispatch(&mut state).is_ok() {}
                tracing::error!("lost the clipboard connection");
                report.change(|board| board.gone = true);
            })
            .map_err(|e| failed(&e))?;
        Ok(Arc::new(Self {
            conn,
            qh,
            manager,
            device,
            watched,
        }))
    }

    fn flush(&self) -> PlatformResult<()> {
        self.conn
            .flush()
            .map_err(|e| PlatformError::new("os_error", format!("clipboard: {e}")))
    }

    /// Returns once the compositor has done all that was asked and its events are read.
    pub(crate) fn sync(&self) -> PlatformResult<()> {
        let (done, answered) = mpsc::channel::<()>();
        self.conn.display().sync(&self.qh, done);
        self.flush()?;
        answered
            .recv_timeout(COMPOSITOR)
            .map_err(|_| PlatformError::new("timeout", "the clipboard does not answer"))
    }

    pub(crate) fn offer(&self, primary: bool) -> Option<Offer> {
        let board = self.watched.board();
        let selection = if primary {
            &board.primary
        } else {
            &board.clipboard
        };
        selection.offer.clone()
    }

    /// The window that was in front when the primary selection was made.
    pub(crate) fn primary_window(&self) -> Option<u64> {
        self.watched.board().primary.window
    }

    /// Changes with every change of the clipboard.
    pub(crate) fn serial(&self) -> u64 {
        self.watched.board().clipboard.serial
    }

    /// Waits until the clipboard holds something newer than `serial`.
    pub(crate) fn wait_copy(&self, serial: u64, patience: Duration) -> bool {
        let board = self.watched.board();
        let (board, _) = self
            .watched
            .changed
            .wait_timeout_while(board, patience, |b| {
                !b.gone && (b.clipboard.serial == serial || b.clipboard.offer.is_none())
            })
            .unwrap_or_else(PoisonError::into_inner);
        board.clipboard.serial != serial && board.clipboard.offer.is_some()
    }

    pub(super) fn receive(
        &self,
        offer: &Offer,
        mime: &str,
        end: Instant,
        limit: usize,
    ) -> PlatformResult<Vec<u8>> {
        let (from, to) = pipe_with(PipeFlags::CLOEXEC)
            .map_err(|e| PlatformError::new("os_error", format!("clipboard: {e}")))?;
        offer.proxy.receive(mime.to_owned(), to.as_fd());
        self.flush()?;
        drop(to);
        pipe::read_until(from, end, limit)
    }

    /// Puts `content` on the clipboard; an empty one clears it.
    pub(crate) fn set(&self, content: Content) -> PlatformResult<Source> {
        let number = {
            let mut board = self.watched.board();
            if board.gone {
                return Err(PlatformError::new("os_error", "the clipboard is lost"));
            }
            board.own = (board.own.0 + 1, Served::default());
            board.own.0
        };
        if content.is_empty() {
            self.device.set_selection(None);
        } else {
            let types: Vec<String> = content.iter().map(|(mime, _)| mime.clone()).collect();
            let data = SourceData { number, content };
            let source = self.manager.create_data_source(&self.qh, data);
            for mime in types {
                source.offer(mime);
            }
            self.device.set_selection(Some(&source));
        }
        self.flush()?;
        Ok(Source(number))
    }

    pub(crate) fn served(&self, source: &Source) -> Served {
        let board = self.watched.board();
        if board.own.0 == source.0 {
            board.own.1
        } else {
            Served {
                replaced: true,
                ..Served::default()
            }
        }
    }

    /// Waits until the text has been asked for more than `reads` times.
    pub(crate) fn wait_read(&self, source: &Source, reads: u64, patience: Duration) -> bool {
        let board = self.watched.board();
        let waiting = |b: &mut Board| {
            !b.gone && b.own.0 == source.0 && !b.own.1.replaced && b.own.1.text_reads <= reads
        };
        let (board, _) = self
            .watched
            .changed
            .wait_timeout_while(board, patience, waiting)
            .unwrap_or_else(PoisonError::into_inner);
        board.own.0 == source.0 && board.own.1.text_reads > reads
    }

    /// Waits until nobody has asked for the text for `quiet`, at most `patience`.
    pub(crate) fn wait_quiet(&self, source: &Source, quiet: Duration, patience: Duration) {
        let start = Instant::now();
        loop {
            let since = self.served(source).last_read.unwrap_or(start).max(start);
            let calm = since.elapsed();
            if calm >= quiet || start.elapsed() >= patience {
                return;
            }
            thread::sleep(quiet.saturating_sub(calm));
        }
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_data_control_device_v1::Event;
        let (primary, id) = match event {
            Event::Selection { id } => (false, id),
            Event::PrimarySelection { id } => (true, id),
            _ => return,
        };
        let offer = id.map(|proxy| {
            let types = proxy
                .data::<Mutex<Vec<String>>>()
                .map(|t| t.lock().unwrap_or_else(PoisonError::into_inner).clone())
                .unwrap_or_default();
            Offer { proxy, types }
        });
        let window = state.started.then(|| {
            let front = state.shared.front.lock();
            let front = front.unwrap_or_else(PoisonError::into_inner);
            front.current(Instant::now()).map(|w| w.id)
        });
        state.watched.change(|board| {
            let selection = if primary {
                &mut board.primary
            } else {
                &mut board.clipboard
            };
            if let Some(old) = std::mem::replace(&mut selection.offer, offer) {
                old.proxy.destroy();
            }
            selection.serial += 1;
            selection.window = window.flatten();
        });
    }

    event_created_child!(State, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE =>
            (ExtDataControlOfferV1, Mutex::new(Vec::new())),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, Mutex<Vec<String>>> for State {
    fn event(
        _: &mut Self,
        _: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        types: &Mutex<Vec<String>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            types
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, SourceData> for State {
    fn event(
        state: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        data: &SourceData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_data_control_source_v1::Event;
        match event {
            Event::Send { mime_type, fd } => {
                let found = data.content.iter().find(|(mime, _)| *mime == mime_type);
                if let Some((_, bytes)) = found {
                    pipe::write_aside(fd, Arc::clone(bytes));
                }
                if is_text(&mime_type) {
                    state.watched.change(|board| {
                        if board.own.0 == data.number {
                            board.own.1.text_reads += 1;
                            board.own.1.last_read = Some(Instant::now());
                        }
                    });
                }
            }
            Event::Cancelled => {
                source.destroy();
                state.watched.change(|board| {
                    if board.own.0 == data.number {
                        board.own.1.replaced = true;
                    }
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, mpsc::Sender<()>> for State {
    fn event(
        _: &mut Self,
        _: &WlCallback,
        _: wl_callback::Event,
        done: &mpsc::Sender<()>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let _ = done.send(());
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wl_seat::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ExtDataControlManagerV1,
        _: <ExtDataControlManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

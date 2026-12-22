//! The Wayland thread: it owns the connection, the event queue and (with them) every surface.
//! It sleeps until the compositor or a command wakes it, so no call ever waits for a poll.

use std::sync::{Arc, Mutex, PoisonError, RwLock, mpsc};
use std::thread::{self, JoinHandle};

use haven_api::{PlatformError, PlatformResult, Sink};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::channel::{Channel, Event, Sender, channel};
use smithay_client_toolkit::reexports::calloop::{EventLoop, LoopSignal};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::{GlobalList, registry_queue_init};
use smithay_client_toolkit::reexports::client::protocol::wl_output::{self, Transform, WlOutput};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, QueueHandle};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::{delegate_output, delegate_registry, registry_handlers};
use wayland_protocols_plasma::output_order::v1::client::kde_output_order_v1::{
    self, KdeOutputOrderV1,
};

use crate::events::Events;
use crate::layout::{Layout, Output};

/// The name `ThreadDied` carries.
pub const THREAD_NAME: &str = "haven-wayland";

/// What the thread cannot work without.
const REQUIRED: [(&str, &str); 3] = [
    ("wl_compositor", "compositor"),
    ("wl_shm", "shared memory"),
    ("zwlr_layer_shell_v1", "layer shell"),
];

/// What other threads ask the Wayland thread to do.
enum Command {
    Stop,
}

/// The handle of the Wayland thread. Dropping it ends the thread.
pub struct WaylandThread {
    commands: Sender<Command>,
    layout: Arc<RwLock<Layout>>,
    events: Arc<Events>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl WaylandThread {
    /// Connects and returns once the monitors are known.
    pub(crate) fn start(events: Arc<Events>) -> PlatformResult<Self> {
        let (commands, receiver) = channel();
        let (ready, started) = mpsc::channel();
        let layout = Arc::new(RwLock::new(Layout::default()));
        let shared = Arc::clone(&layout);
        let report = Arc::clone(&events);
        let join = thread::Builder::new()
            .name(THREAD_NAME.into())
            .spawn(move || run(receiver, shared, report, &ready))
            .map_err(|e| PlatformError::new("os_error", e.to_string()))?;
        started.recv().map_err(|_| {
            PlatformError::new("os_error", "the Wayland thread ended while starting")
        })??;
        Ok(Self {
            commands,
            layout,
            events,
            join: Mutex::new(Some(join)),
        })
    }

    pub(crate) fn attach(&self, sink: Arc<dyn Sink>) {
        self.events.attach(sink);
    }

    /// The monitors as last announced. Never waits for the thread.
    pub fn layout(&self) -> Layout {
        self.layout
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for WaylandThread {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        let join = self
            .join
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(join) = join {
            let _ = join.join();
        }
    }
}

/// Reports the thread's death however it ends (error or panic), unless it was told to stop.
struct DeathWatch {
    events: Arc<Events>,
    expected: bool,
}

impl Drop for DeathWatch {
    fn drop(&mut self) {
        if !self.expected {
            self.events.thread_died(THREAD_NAME);
        }
    }
}

struct State {
    registry: RegistryState,
    outputs: OutputState,
    /// Connector names in the order of the system settings, the primary one first.
    order: Vec<String>,
    /// Names received since the last `done`.
    next_order: Vec<String>,
    layout: Arc<RwLock<Layout>>,
    signal: Option<LoopSignal>,
    stopping: bool,
}

impl State {
    /// Publishes the monitors; `gone` is an output that is about to be removed.
    fn publish(&self, gone: Option<&WlOutput>) {
        let outputs: Vec<Output> = self
            .outputs
            .outputs()
            .filter(|o| Some(o) != gone)
            .filter_map(|o| self.outputs.info(&o))
            .filter_map(|info| {
                let mode = info.modes.iter().find(|m| m.current)?;
                let rotated = matches!(
                    info.transform,
                    Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
                );
                let (w, h) = if rotated {
                    (mode.dimensions.1, mode.dimensions.0)
                } else {
                    mode.dimensions
                };
                let factor = info.scale_factor.max(1);
                Some(Output {
                    id: info.id,
                    name: info.name.unwrap_or_default(),
                    logical_position: info.logical_position.unwrap_or(info.location),
                    logical_size: info.logical_size.unwrap_or((w / factor, h / factor)),
                    mode: mode.dimensions,
                    rotated,
                    refresh_mhz: mode.refresh_rate,
                })
            })
            .collect();
        *self.layout.write().unwrap_or_else(PoisonError::into_inner) =
            Layout::new(&outputs, &self.order);
    }
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        self.publish(None);
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        self.publish(None);
    }

    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.publish(Some(&output));
    }
}

impl Dispatch<KdeOutputOrderV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &KdeOutputOrderV1,
        event: kde_output_order_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            kde_output_order_v1::Event::Output { output_name } => {
                state.next_order.push(output_name);
            }
            kde_output_order_v1::Event::Done => {
                state.order = std::mem::take(&mut state.next_order);
                state.publish(None);
            }
            _ => {}
        }
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers![OutputState];
}

delegate_output!(State);
delegate_registry!(State);

fn missing_global(globals: &GlobalList) -> Option<&'static str> {
    globals.contents().with_list(|list| {
        REQUIRED
            .iter()
            .find(|(interface, _)| !list.iter().any(|g| g.interface == *interface))
            .map(|(_, what)| *what)
    })
}

/// Connects, learns the monitors and builds the event loop.
fn connect(
    commands: Channel<Command>,
    layout: Arc<RwLock<Layout>>,
) -> PlatformResult<(EventLoop<'static, State>, State)> {
    let failed = |what: &str, e: &dyn std::fmt::Display| {
        PlatformError::new("os_error", format!("{what}: {e}"))
    };
    let conn = Connection::connect_to_env().map_err(|e| {
        PlatformError::new(
            "no_display",
            format!("no Wayland display (haven needs a Wayland session): {e}"),
        )
    })?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&conn).map_err(|e| failed("Wayland registry", &e))?;
    if let Some(what) = missing_global(&globals) {
        return Err(PlatformError::new(
            "not_supported",
            format!("this desktop offers no Wayland {what}; haven cannot show its menu here"),
        ));
    }
    let qh = queue.handle();
    let mut state = State {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        order: Vec::new(),
        next_order: Vec::new(),
        layout,
        signal: None,
        stopping: false,
    };
    // Only KDE has it; without it the first output counts as the primary one.
    let _ = globals.bind::<KdeOutputOrderV1, _, _>(&qh, 1..=1, ());
    // The first round trip brings the outputs, the second what xdg-output says about them.
    for _ in 0..2 {
        queue
            .roundtrip(&mut state)
            .map_err(|e| failed("Wayland connection", &e))?;
    }

    let event_loop: EventLoop<'static, State> =
        EventLoop::try_new().map_err(|e| failed("event loop", &e))?;
    state.signal = Some(event_loop.get_signal());
    WaylandSource::new(conn, queue)
        .insert(event_loop.handle())
        .map_err(|e| failed("event loop", &e))?;
    event_loop
        .handle()
        .insert_source(commands, |event, (), state: &mut State| match event {
            Event::Msg(Command::Stop) | Event::Closed => {
                state.stopping = true;
                if let Some(signal) = &state.signal {
                    signal.stop();
                }
            }
        })
        .map_err(|e| failed("event loop", &e))?;
    Ok((event_loop, state))
}

fn run(
    commands: Channel<Command>,
    layout: Arc<RwLock<Layout>>,
    events: Arc<Events>,
    ready: &mpsc::Sender<PlatformResult<()>>,
) {
    let (mut event_loop, mut state) = match connect(commands, layout) {
        Ok(parts) => parts,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let mut watch = DeathWatch {
        events,
        expected: false,
    };
    let _ = ready.send(Ok(()));
    if let Err(e) = event_loop.run(None, &mut state, |_| {}) {
        tracing::error!("the Wayland thread stopped: {e}");
    }
    watch.expected = state.stopping;
}

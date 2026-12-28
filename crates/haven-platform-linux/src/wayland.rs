//! The Wayland thread: it owns the connection, the event queue and (with them) every surface.
//! It sleeps until the compositor or a command wakes it, so no call ever waits for a poll.
//! `surfaces` holds what is on the screen, `input` what the keyboard does with it, `pointer`
//! the mouse, and `area` finds the part of each monitor that panels leave free.

mod area;
mod env;
mod input;
mod lease;
mod pins;
mod pointer;
mod surfaces;

use std::sync::{Arc, Mutex, PoisonError, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use haven_api::{
    FilterMode, HotkeyBinding, KeyFilter, MenuId, PlatformError, PlatformResult, Point, Rect, Sink,
    Stamp,
};
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::channel::{Channel, Event, Sender, channel};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{EventLoop, LoopHandle, LoopSignal};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::{GlobalList, registry_queue_init};
use smithay_client_toolkit::reexports::client::protocol::wl_output::{self, Transform, WlOutput};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, QueueHandle};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::seat::relative_pointer::RelativePointerState;
use smithay_client_toolkit::shell::wlr_layer::LayerShell;
use smithay_client_toolkit::shm::Shm;
use smithay_client_toolkit::{delegate_output, delegate_registry, registry_handlers};
use wayland_protocols_plasma::output_order::v1::client::kde_output_order_v1::{
    self, KdeOutputOrderV1,
};

pub(crate) use lease::Lease;

use crate::canvas::Canvas;
use crate::claims::{MouseMode, Presses};
use crate::events::Events;
use crate::kde::windows::{Front, WindowList};
use crate::layout::{Layout, Output};
use crate::panel::HitRegion;
use crate::pinned::{PinCommand, Pins};
use crate::scene::{SLOTS, Scene};

/// The name `ThreadDied` carries.
pub const THREAD_NAME: &str = "haven-wayland";

/// What the thread cannot work without.
const REQUIRED: [(&str, &str); 5] = [
    ("wl_compositor", "compositor"),
    ("wl_shm", "shared memory"),
    ("zwlr_layer_shell_v1", "layer shell"),
    ("wl_subcompositor", "subsurfaces"),
    ("wp_viewporter", "surface scaling"),
];

/// How long `cursor_position` waits for an answer; the thread itself gives up sooner.
const QUERY_PATIENCE: Duration = Duration::from_millis(120);

/// The exit status of haven when this thread dies.
const DEATH_STATUS: i32 = 70;

/// What other threads ask the Wayland thread to do.
pub(crate) enum Command {
    Stop,
    /// The hotkeys as configured: the chord of the open menu is not its input.
    Chords(Vec<HotkeyBinding>),
    Press {
        menu: MenuId,
        at: Stamp,
    },
    Release {
        menu: MenuId,
        at: Stamp,
    },
    /// The surfaces changed; `commit` names one whose pixels did (slot, area, opacity).
    Scene {
        scene: Scene,
        commit: Option<(usize, Option<Rect>, u8)>,
    },
    Arm(KeyFilter, FilterMode),
    SetMode(FilterMode),
    Disarm,
    Pointer(bool),
    /// The mode, and whether the side buttons are caught.
    Mouse(MouseMode, bool),
    /// What of the panel takes the mouse.
    Regions(Vec<HitRegion>),
    CursorHidden(bool),
    Query(mpsc::Sender<Option<Point>>),
    Borrow(u64, lease::Answer),
    GiveBack(u64),
    Pins(PinCommand),
    /// Report the front window and the monitors, or stop.
    Watch(bool),
}

/// Where the mouse is, as far as haven's own surfaces have seen it.
#[derive(Debug, Default)]
pub(crate) struct PointerState {
    /// Current while the grab has the pointer.
    pub position: Option<Point>,
    /// The last one ever seen.
    pub last: Option<Point>,
    /// The answer `cursor_position` gave: movement is counted from here.
    pub handed: Option<Point>,
}

/// What the adapters and the thread both look at.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    pub layout: RwLock<Layout>,
    pub canvases: [Mutex<Canvas>; SLOTS],
    /// Written by the overlay, and by this thread while the panel is dragged.
    pub scene: Mutex<Scene>,
    pub pointer: Mutex<PointerState>,
    pub front: Mutex<Front>,
    pub pins: Mutex<Pins>,
}

impl Shared {
    pub fn layout(&self) -> Layout {
        self.layout
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn scene(&self) -> std::sync::MutexGuard<'_, Scene> {
        self.scene.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn pins(&self) -> std::sync::MutexGuard<'_, Pins> {
        self.pins.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn pointer(&self) -> std::sync::MutexGuard<'_, PointerState> {
        self.pointer.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The handle of the Wayland thread. Dropping it ends the thread.
pub struct WaylandThread {
    commands: Sender<Command>,
    pub(crate) shared: Arc<Shared>,
    events: Arc<Events>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl WaylandThread {
    /// Connects and returns once the monitors are known.
    pub(crate) fn start(events: Arc<Events>) -> PlatformResult<Self> {
        let (commands, receiver) = channel();
        let (ready, started) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let thread_shared = Arc::clone(&shared);
        let report = Arc::clone(&events);
        let join = thread::Builder::new()
            .name(THREAD_NAME.into())
            .spawn(move || run(receiver, thread_shared, report, &ready))
            .map_err(|e| PlatformError::new("os_error", e.to_string()))?;
        started.recv().map_err(|_| {
            PlatformError::new("os_error", "the Wayland thread ended while starting")
        })??;
        Ok(Self {
            commands,
            shared,
            events,
            join: Mutex::new(Some(join)),
        })
    }

    /// A handle with no thread behind it: the commands pile up in the returned end.
    #[cfg(test)]
    pub(crate) fn detached() -> (Self, Channel<Command>) {
        let (commands, sent) = channel();
        let handle = Self {
            commands,
            shared: Arc::default(),
            events: Arc::new(Events::new(Arc::new(crate::clock::MonotonicClock))),
            join: Mutex::new(None),
        };
        (handle, sent)
    }

    pub(crate) fn attach(&self, sink: Arc<dyn Sink>) {
        self.events.attach(sink);
    }

    pub(crate) fn events(&self) -> Arc<Events> {
        Arc::clone(&self.events)
    }

    pub(crate) fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// The monitors as last announced. Never waits for the thread.
    pub fn layout(&self) -> Layout {
        self.shared.layout()
    }

    /// Where the mouse is. Without the grab the thread has to look, which takes a moment; the
    /// Wayland thread itself and the render thread only get what is already known.
    pub(crate) fn cursor_position(&self) -> Option<Point> {
        let thread = thread::current();
        {
            let mut pointer = self.shared.pointer();
            match thread.name() {
                Some("haven-render") => return pointer.position.or(pointer.last),
                name => {
                    if pointer.position.is_some() || name == Some(THREAD_NAME) {
                        pointer.handed = pointer.position;
                        return pointer.position;
                    }
                }
            }
        }
        let (answer, answered) = mpsc::channel();
        self.send(Command::Query(answer));
        let position = answered.recv_timeout(QUERY_PATIENCE).ok().flatten();
        self.shared.pointer().handed = position;
        position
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

/// Ends haven when the thread ends without being told to, by error or panic. Without this
/// thread haven can show nothing and hear nothing; ending also closes the connection, which
/// takes the grab away for certain, and the next start begins clean.
struct DeathWatch {
    expected: bool,
}

impl Drop for DeathWatch {
    fn drop(&mut self) {
        if !self.expected {
            tracing::error!("lost the Wayland connection thread; haven ends");
            std::process::exit(DEATH_STATUS);
        }
    }
}

pub(crate) struct State {
    registry: RegistryState,
    outputs: OutputState,
    /// Connector names in the order of the system settings, the primary one first.
    order: Vec<String>,
    /// Names received since the last `done`.
    next_order: Vec<String>,
    pub(crate) shared: Arc<Shared>,
    pub(crate) windows: WindowList,
    events: Arc<Events>,
    qh: QueueHandle<State>,
    conn: Connection,
    loop_handle: LoopHandle<'static, State>,
    seats: SeatState,
    compositor: CompositorState,
    layers: LayerShell,
    shm: Shm,
    surfaces: surfaces::Surfaces,
    input: input::Input,
    relative: RelativePointerState,
    lending: lease::Lending,
    presses: Presses,
    mouse: pointer::Mouse,
    areas: area::Areas,
    pins: pins::Panes,
    /// While the environment is watched.
    env: Option<env::Seen>,
    signal: Option<LoopSignal>,
    stopping: bool,
}

impl State {
    /// Runs `then` once, a while from now.
    fn after(&self, delay: Duration, then: impl FnOnce(&mut Self) + 'static) {
        let mut then = Some(then);
        let inserted = self.loop_handle.insert_source(
            Timer::from_duration(delay),
            move |_, (), state: &mut Self| {
                if let Some(then) = then.take() {
                    then(state);
                }
                TimeoutAction::Drop
            },
        );
        if let Err(e) = inserted {
            tracing::error!("cannot set a timer: {e}");
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Stop => self.stop(),
            Command::Chords(bindings) => self.input.chords = bindings,
            Command::Press { menu, at } => self.press(menu, at),
            Command::Release { menu, at } => self.release(menu, at),
            Command::Scene { scene, commit } => self.scene(scene, commit),
            Command::Arm(filter, mode) => {
                self.input.keys.arm(filter, mode);
                self.input.claims.keys = mode;
                self.reconcile();
            }
            Command::SetMode(mode) => {
                self.input.keys.set_mode(mode);
                self.input.claims.keys = self.input.keys.mode();
                self.reconcile();
            }
            Command::Disarm => {
                self.input.keys.disarm();
                self.input.claims.keys = FilterMode::Off;
                self.reconcile();
            }
            Command::Pointer(on) => self.feed(on),
            Command::Mouse(mode, side) => {
                self.input.claims.mouse = mode;
                self.mouse.hub.side = side;
                if mode != MouseMode::Hub {
                    self.mouse.hub.drop_wheel();
                }
                self.reconcile();
            }
            Command::Regions(regions) => self.regions(regions),
            Command::CursorHidden(hidden) => self.hide_cursor(hidden),
            Command::Query(answer) => self.query(answer),
            Command::Borrow(number, answer) => self.borrow(number, answer),
            Command::GiveBack(number) => self.give_back(number),
            Command::Pins(command) => self.pin_command(command),
            Command::Watch(on) => self.watch_env(on),
        }
    }

    fn stop(&mut self) {
        self.stopping = true;
        if let Some(signal) = &self.signal {
            signal.stop();
        }
    }

    /// Publishes the monitors; `gone` is an output that is about to be removed.
    fn publish(&mut self, gone: Option<&WlOutput>) {
        let outputs: Vec<Output> = self
            .outputs
            .outputs()
            .filter(|o| Some(o) != gone)
            .filter_map(|o| Some((self.outputs.info(&o)?, o)))
            .filter_map(|(info, o)| {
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
                    work: self.areas.work(&o),
                })
            })
            .collect();
        *self
            .shared
            .layout
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Layout::new(&outputs, &self.order);
        self.monitors_moved();
    }
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        self.watch_area(&output);
        self.publish(None);
        self.rebuild_pins();
        self.rebuild_grab();
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        self.publish(None);
        self.sync_pins();
    }

    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.areas.forget(&output);
        self.publish(Some(&output));
        self.rebuild_pins();
        self.rebuild_grab();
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

    registry_handlers![OutputState, SeatState];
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
    shared: Arc<Shared>,
    events: Arc<Events>,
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
    let event_loop: EventLoop<'static, State> =
        EventLoop::try_new().map_err(|e| failed("event loop", &e))?;
    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| failed("compositor", &e))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| failed("shared memory", &e))?;
    let surfaces = surfaces::Surfaces::new(&globals, &qh, &shm)?;
    let mut windows = WindowList::default();
    windows.bind(&globals, &qh);
    let areas = area::Areas::new(&globals, &qh);
    let mut state = State {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        order: Vec::new(),
        next_order: Vec::new(),
        shared,
        windows,
        events,
        qh: qh.clone(),
        conn: conn.clone(),
        loop_handle: event_loop.handle(),
        seats: SeatState::new(&globals, &qh),
        compositor,
        layers: LayerShell::bind(&globals, &qh).map_err(|e| failed("layer shell", &e))?,
        shm,
        surfaces,
        input: input::Input::default(),
        relative: RelativePointerState::bind(&globals, &qh),
        lending: lease::Lending::default(),
        presses: Presses::default(),
        mouse: pointer::Mouse::default(),
        areas,
        pins: pins::Panes::default(),
        env: None,
        signal: Some(event_loop.get_signal()),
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
    // The free areas take two more: the watching layers, then what they ask for.
    for _ in 0..3 {
        if !state.areas.waiting() {
            break;
        }
        queue
            .roundtrip(&mut state)
            .map_err(|e| failed("Wayland connection", &e))?;
    }

    WaylandSource::new(conn, queue)
        .insert(event_loop.handle())
        .map_err(|e| failed("event loop", &e))?;
    event_loop
        .handle()
        .insert_source(commands, |event, (), state: &mut State| match event {
            Event::Msg(command) => state.command(command),
            Event::Closed => state.stop(),
        })
        .map_err(|e| failed("event loop", &e))?;
    Ok((event_loop, state))
}

fn run(
    commands: Channel<Command>,
    shared: Arc<Shared>,
    events: Arc<Events>,
    ready: &mpsc::Sender<PlatformResult<()>>,
) {
    let (mut event_loop, mut state) = match connect(commands, shared, events) {
        Ok(parts) => parts,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let mut watch = DeathWatch { expected: false };
    let _ = ready.send(Ok(()));
    if let Err(e) = event_loop.run(None, &mut state, |_| {}) {
        tracing::error!("the Wayland thread stopped: {e}");
    }
    watch.expected = state.stopping;
}

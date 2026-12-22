//! What sending keys needs, shared by the injector and the selection reader, who take turns.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use haven_api::{PlatformError, PlatformResult};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_plasma::keystate::client::org_kde_kwin_keystate::{self, OrgKdeKwinKeystate};

use super::windows::Window;
use crate::clipboard::DataControl;
use crate::protocol::fake_input::org_kde_kwin_fake_input::{self, OrgKdeKwinFakeInput};
use crate::wayland::WaylandThread;

/// Pause between the down and the up of a chord (some programs poll the key state).
const KEY_HOLD: Duration = Duration::from_millis(2);
/// Keys sent before waiting for the compositor to take them.
const BATCH: usize = 64;
/// As long as the workers wait for the menu chord.
const CHORD_WAIT: Duration = Duration::from_millis(600);

/// Alt, Control, Shift, Meta and `AltGr` among the keys of `org_kde_kwin_keystate`.
const MODIFIERS: std::ops::RangeInclusive<u32> = 3..=7;
const PRESSED: u32 = 3;
const CAPS_LOCK: u32 = 0;
const LOCKED: u32 = 2;

#[derive(Default)]
struct Keys {
    /// One bit for each key of the keystate interface that is held down.
    held: u32,
    caps_locked: bool,
}

/// haven's connection for sending keys and for asking which ones are held.
pub(crate) struct Keyboard {
    queue: EventQueue<Keys>,
    state: Keys,
    fake: OrgKdeKwinFakeInput,
    keystate: Option<OrgKdeKwinKeystate>,
}

fn lost(e: impl std::fmt::Display) -> PlatformError {
    PlatformError::new("os_error", format!("sending keys: {e}"))
}

impl Keyboard {
    fn connect() -> PlatformResult<Self> {
        let conn = Connection::connect_to_env().map_err(lost)?;
        let (globals, queue) = registry_queue_init::<Keys>(&conn).map_err(lost)?;
        let qh = queue.handle();
        let fake: OrgKdeKwinFakeInput = globals.bind(&qh, 4..=6, ()).map_err(|_| {
            PlatformError::new("not_supported", "this desktop lets no program send keys")
        })?;
        fake.authenticate("haven".into(), "keys and text of menu items".into());
        let keystate = globals.bind(&qh, 5..=5, ()).ok();
        if keystate.is_none() {
            tracing::warn!("the held keys are unknown: the menu chord is not waited for");
        }
        let mut keyboard = Self {
            queue,
            state: Keys::default(),
            fake,
            keystate,
        };
        keyboard.sync()?;
        Ok(keyboard)
    }

    /// Returns once the compositor has handled everything sent.
    fn sync(&mut self) -> PlatformResult<()> {
        self.queue.roundtrip(&mut self.state).map_err(lost)?;
        Ok(())
    }

    /// Asks the compositor how the keys stand; nothing is known on one that cannot tell.
    fn fetch(&mut self) -> PlatformResult<()> {
        if let Some(keystate) = &self.keystate {
            keystate.fetchStates();
            self.sync()?;
        }
        Ok(())
    }

    fn modifier_held(&mut self) -> PlatformResult<bool> {
        self.fetch()?;
        Ok(MODIFIERS
            .into_iter()
            .any(|k| self.state.held & (1 << k) != 0))
    }

    /// Presses the keys in order and releases them in reverse, whatever happens.
    pub(crate) fn chord(&mut self, codes: &[u32]) -> PlatformResult<()> {
        for code in codes {
            self.fake.keyboard_key(*code, 1);
        }
        let pressed = self.sync();
        thread::sleep(KEY_HOLD);
        for code in codes.iter().rev() {
            self.fake.keyboard_key(*code, 0);
        }
        pressed.and(self.sync())
    }

    /// Whether text typed now arrives as it is: Caps Lock would swap the case of Latin letters.
    pub(crate) fn types_text(&mut self) -> PlatformResult<bool> {
        if self.fake.version() < org_kde_kwin_fake_input::REQ_KEYBOARD_KEYSYM_SINCE {
            return Ok(false);
        }
        self.fetch()?;
        Ok(!self.state.caps_locked)
    }

    pub(crate) fn type_keysyms(&mut self, keysyms: &[u32]) -> PlatformResult<()> {
        for batch in keysyms.chunks(BATCH) {
            for keysym in batch {
                self.fake.keyboard_keysym(*keysym, 1);
                self.fake.keyboard_keysym(*keysym, 0);
            }
            self.sync()?;
        }
        Ok(())
    }
}

pub(crate) struct Desk {
    pub wayland: Arc<WaylandThread>,
    pub clipboard: Option<Arc<DataControl>>,
    turn: Mutex<()>,
    keyboard: Mutex<Option<Keyboard>>,
    pub bus: Mutex<Option<zbus::blocking::Connection>>,
}

impl Desk {
    pub(crate) fn new(wayland: Arc<WaylandThread>, clipboard: Option<Arc<DataControl>>) -> Self {
        Self {
            wayland,
            clipboard,
            turn: Mutex::new(()),
            keyboard: Mutex::new(None),
            bus: Mutex::new(None),
        }
    }

    /// Only one injection or selection read at a time.
    pub(crate) fn turn(&self) -> MutexGuard<'_, ()> {
        self.turn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `work` with the connection that sends keys; a broken one is made anew next time.
    pub(crate) fn keyboard<T>(
        &self,
        work: impl FnOnce(&mut Keyboard) -> PlatformResult<T>,
    ) -> PlatformResult<T> {
        let mut slot = self.keyboard.lock().unwrap_or_else(PoisonError::into_inner);
        let keyboard = match &mut *slot {
            Some(keyboard) => keyboard,
            none => none.insert(Keyboard::connect()?),
        };
        let done = work(keyboard);
        if done.as_ref().is_err_and(|e| e.kind == "os_error") {
            *slot = None;
        }
        done
    }

    /// Whether no modifier is held down. Without a way to know, keys are not held back.
    pub(crate) fn modifiers_released(&self) -> bool {
        self.keyboard(Keyboard::modifier_held)
            .map_or(true, |held| !held)
    }

    pub(crate) fn wait_modifiers(&self) -> PlatformResult<()> {
        let start = Instant::now();
        while !self.modifiers_released() {
            if start.elapsed() > CHORD_WAIT {
                return Err(PlatformError::new(
                    "timeout",
                    "the menu hotkey is still held, nothing was sent",
                ));
            }
            thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    pub(crate) fn front(&self) -> Option<Window> {
        self.wayland
            .shared
            .front
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .current(Instant::now())
    }
}

impl Dispatch<OrgKdeKwinKeystate, ()> for Keys {
    fn event(
        state: &mut Self,
        _: &OrgKdeKwinKeystate,
        event: org_kde_kwin_keystate::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let org_kde_kwin_keystate::Event::StateChanged { key, state: now } = event {
            if key == CAPS_LOCK {
                state.caps_locked = now == LOCKED;
            } else if key < 32 {
                let bit = 1 << key;
                if now == PRESSED {
                    state.held |= bit;
                } else {
                    state.held &= !bit;
                }
            }
        }
    }
}

impl Dispatch<OrgKdeKwinFakeInput, ()> for Keys {
    fn event(
        _: &mut Self,
        _: &OrgKdeKwinFakeInput,
        _: org_kde_kwin_fake_input::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Keys {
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

//! `HotkeyHost` over `KGlobalAccel`. The shortcuts belong to the component `haven`, one action
//! per menu, so they show up in the system settings.

use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use haven_api::{
    BindingFailure, DIRECT_SEARCH_MENU, HotkeyBinding, HotkeyHost, MenuId, PlatformError,
    PlatformResult, Sink,
};
use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::Type;

use super::qtkeys::qt_key;
use crate::events::Events;
use crate::wayland::{Command, WaylandThread};

const COMPONENT: &str = "haven";
const INTERFACE: &str = "org.kde.kglobalaccel.Component";
const THREAD_NAME: &str = "haven-hotkeys";
/// `SetPresent | NoAutoloading`: the configured key wins over what KDE remembers.
const FLAGS: u32 = 2 | 4;

/// A `QKeySequence` on the bus: up to four keys.
type Sequence = (Vec<i32>,);

fn sequence(key: i32) -> Sequence {
    (vec![key, 0, 0, 0],)
}

/// Component, action and their readable names; a list, not a tuple, on the bus.
fn action_id(action: &str) -> Vec<String> {
    let friendly = if action == DIRECT_SEARCH_MENU {
        "Open the search".to_owned()
    } else {
        format!("Open menu {action}")
    };
    vec![
        COMPONENT.to_owned(),
        action.to_owned(),
        COMPONENT.to_owned(),
        friendly,
    ]
}

pub struct KdeHotkeys {
    events: Arc<Events>,
    wayland: Arc<WaylandThread>,
    bus: Mutex<Option<Connection>>,
}

fn failed(e: impl std::fmt::Display) -> PlatformError {
    PlatformError::new("os_error", format!("KDE global shortcuts: {e}"))
}

/// Passes presses and releases on to the Wayland thread until the bus is gone.
fn listen(signals: MessageIterator, events: &Events, wayland: &WaylandThread) {
    for message in signals {
        let Ok(message) = message else { break };
        let header = message.header();
        let Some(member) = header.member() else {
            continue;
        };
        let Ok((component, action, _)) = message.body().deserialize::<(String, String, i64)>()
        else {
            continue;
        };
        if component != COMPONENT {
            continue;
        }
        let (menu, at) = (MenuId::new(&action), events.now());
        match member.as_str() {
            "globalShortcutPressed" => wayland.send(Command::Press { menu, at }),
            "globalShortcutReleased" => wayland.send(Command::Release { menu, at }),
            _ => {}
        }
    }
    events.thread_died(THREAD_NAME);
}

impl KdeHotkeys {
    pub(crate) fn new(events: Arc<Events>, wayland: Arc<WaylandThread>) -> Self {
        Self {
            events,
            wayland,
            bus: Mutex::new(None),
        }
    }

    /// Connects and listens before anything is registered, so no press is missed.
    fn connect(&self) -> PlatformResult<Connection> {
        let mut bus = self.bus.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(bus) = bus.as_ref() {
            return Ok(bus.clone());
        }
        let connection = Connection::session().map_err(failed)?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .interface(INTERFACE)
            .map_err(failed)?
            .build();
        let signals =
            MessageIterator::for_match_rule(rule, &connection, Some(64)).map_err(failed)?;
        let (events, wayland) = (Arc::clone(&self.events), Arc::clone(&self.wayland));
        thread::Builder::new()
            .name(THREAD_NAME.into())
            .spawn(move || listen(signals, &events, &wayland))
            .map_err(failed)?;
        *bus = Some(connection.clone());
        Ok(connection)
    }
}

/// The `KGlobalAccel` service.
struct Accel<'a>(Proxy<'a>);

impl Accel<'_> {
    fn new(bus: &Connection) -> zbus::Result<Self> {
        Proxy::new(
            bus,
            "org.kde.kglobalaccel",
            "/kglobalaccel",
            "org.kde.KGlobalAccel",
        )
        .map(Self)
    }

    /// The actions haven has registered, by this run or an earlier one.
    fn actions(&self) -> zbus::Result<Vec<String>> {
        let all: Vec<Vec<String>> = self.0.call("allActionsForComponent", &(action_id(""),))?;
        // Each entry is component, action and their two readable names.
        Ok(all
            .into_iter()
            .filter_map(|id| id.into_iter().nth(1))
            .collect())
    }

    fn keys(&self, action: &str) -> zbus::Result<Vec<Sequence>> {
        self.0.call("shortcutKeys", &(action_id(action),))
    }

    fn remove(&self, action: &str) -> zbus::Result<bool> {
        self.0.call("unregister", &(COMPONENT, action))
    }

    /// The names of the action holding `key`, empty when nobody does.
    fn holder(&self, key: i32) -> zbus::Result<Vec<String>> {
        self.0.call("actionList", &(sequence(key),))
    }

    /// Gives `action` the key unless someone else holds it.
    fn bind(&self, action: &str, key: i32) -> zbus::Result<Result<(), String>> {
        // What this action holds already, from this run or an earlier one, stays its own.
        let holder = self.holder(key)?;
        let own = holder.first().is_some_and(|c| c == COMPONENT)
            && holder.get(1).is_some_and(|a| a == action);
        if !own
            && !self
                .0
                .call::<_, _, bool>("globalShortcutAvailable", &(sequence(key), COMPONENT))?
        {
            let owner = owner_name(&holder);
            return Ok(Err(format!("the hotkey is already used by {owner}")));
        }
        let id = action_id(action);
        let _: () = self.0.call("doRegister", &(&id,))?;
        let got: Vec<Sequence> = self
            .0
            .call("setShortcutKeys", &(&id, vec![sequence(key)], FLAGS))?;
        Ok(if got.iter().any(|s| s.0.first() == Some(&key)) {
            Ok(())
        } else {
            Err("KDE did not accept the hotkey".to_owned())
        })
    }

    fn apply(&self, bindings: &[HotkeyBinding]) -> zbus::Result<Vec<BindingFailure>> {
        let wanted: Vec<(&str, Option<i32>)> = bindings
            .iter()
            .map(|b| (b.menu.as_str(), qt_key(&b.hotkey)))
            .collect();
        for action in self.actions()? {
            let own = wanted.iter().find(|(menu, _)| *menu == action);
            // A key that moves to another menu has to be let go first.
            let moved = own.is_some_and(|(_, key)| {
                self.keys(&action).is_ok_and(|held| {
                    held.iter().filter_map(|s| s.0.first()).any(|held| {
                        Some(*held) != *key && wanted.iter().any(|(_, k)| *k == Some(*held))
                    })
                })
            });
            if own.is_none() || moved {
                self.remove(&action)?;
            }
        }
        let mut failures = Vec::new();
        for (i, (binding, (menu, key))) in bindings.iter().zip(&wanted).enumerate() {
            let taken_here = wanted[..i].iter().any(|(_, k)| k == key);
            let result = match key {
                None => Err("this key cannot be used as a hotkey here".to_owned()),
                Some(_) if taken_here => Err("the same hotkey is used by another menu".to_owned()),
                Some(key) => self.bind(menu, *key)?,
            };
            if let Err(reason) = result {
                failures.push(BindingFailure {
                    menu: binding.menu.clone(),
                    reason,
                });
            }
        }
        Ok(failures)
    }
}

/// Who holds a key, for the message to the user.
fn owner_name(holder: &[String]) -> String {
    let readable = |i: usize| holder.get(i).filter(|s| !s.is_empty());
    let Some(component) = readable(2).or_else(|| readable(0)) else {
        return "another program".to_owned();
    };
    match readable(3) {
        Some(action) => format!("{component} ({action})"),
        None => component.clone(),
    }
}

impl HotkeyHost for KdeHotkeys {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.events.attach(sink);
    }

    fn set(&self, bindings: &[HotkeyBinding]) -> PlatformResult<Vec<BindingFailure>> {
        let bus = self.connect()?;
        self.wayland.send(Command::Chords(bindings.to_vec()));
        Accel::new(&bus)
            .and_then(|accel| accel.apply(bindings))
            .map_err(failed)
    }
}

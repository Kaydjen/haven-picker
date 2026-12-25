//! `KWin`'s window list (`org_kde_plasma_window_management`): which window is in front.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use smithay_client_toolkit::reexports::client::globals::GlobalList;
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols_plasma::plasma_window_management::client::org_kde_plasma_window::{
    self, OrgKdePlasmaWindow,
};
use wayland_protocols_plasma::plasma_window_management::client::org_kde_plasma_window_management::{
    self, OrgKdePlasmaWindowManagement,
};

use crate::wayland::State;

const ACTIVE: u32 = 0x1;
const FULLSCREEN: u32 = 0x8;

/// Long enough for `KWin` to say which window is active again after the grab is gone.
pub(crate) const SETTLE: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Window {
    /// Stable while the window lives, never zero.
    pub id: u64,
    /// `KWin`'s own name of the window.
    pub uuid: String,
    pub pid: u32,
    pub title: String,
    pub app_id: String,
    pub fullscreen: bool,
}

/// The front window as haven sees it. haven's grab takes the focus away from it, so while the
/// grab is up (and just after) the answer is the window remembered before.
#[derive(Debug, Default)]
pub(crate) struct Front {
    active: Option<Window>,
    remembered: Option<Window>,
    grabbed: bool,
    /// A pinned field of haven's has, or is getting, the keyboard.
    pinned: bool,
    released: Option<Instant>,
}

impl Front {
    pub fn set_active(&mut self, window: Option<Window>) {
        self.active = window;
    }

    /// The remembered window goes on living behind haven's grab: it may enter full screen.
    fn refresh(&mut self, windows: &HashMap<u64, (Window, bool)>) {
        if let Some(kept) = &mut self.remembered {
            if let Some((now, _)) = windows.get(&kept.id) {
                kept.clone_from(now);
            }
        }
    }

    pub fn grab(&mut self) {
        // Right after a grab the list may not have caught up: keep what was remembered.
        self.remembered = self.current(Instant::now());
        self.grabbed = true;
    }

    pub fn release(&mut self, now: Instant) {
        self.grabbed = false;
        self.released = Some(now);
    }

    /// A pinned field takes the focus away from the window in front.
    pub fn hold(&mut self) {
        self.remembered = self.current(Instant::now());
        self.pinned = true;
    }

    pub fn unhold(&mut self, now: Instant) {
        if std::mem::take(&mut self.pinned) {
            self.released = Some(now);
        }
    }

    pub fn current(&self, now: Instant) -> Option<Window> {
        if self.grabbed {
            return self.remembered.clone();
        }
        let settling = self
            .released
            .is_some_and(|at| now.saturating_duration_since(at) < SETTLE);
        self.active
            .clone()
            .or_else(|| self.remembered.clone().filter(|_| settling || self.pinned))
    }
}

/// The windows the compositor has told about.
#[derive(Default)]
pub(crate) struct WindowList {
    management: Option<OrgKdePlasmaWindowManagement>,
    windows: HashMap<u64, (Window, bool)>,
    handles: HashMap<u64, OrgKdePlasmaWindow>,
    next: u64,
}

impl WindowList {
    pub fn bind(&mut self, globals: &GlobalList, qh: &QueueHandle<State>) {
        self.management = globals.bind(qh, 13..=16, ()).ok();
        if self.management.is_none() {
            tracing::warn!("no KDE window list: the front application stays unknown");
        }
    }

    /// Brings a window to the front; `false` if there is no such one.
    pub fn activate(&self, id: u64) -> bool {
        let Some(handle) = self.handles.get(&id) else {
            return false;
        };
        handle.set_state(ACTIVE, ACTIVE);
        true
    }

    fn publish(&self, front: &Mutex<Front>) {
        let active = self
            .windows
            .values()
            .find(|(w, active)| *active && w.pid != std::process::id())
            .map(|(w, _)| w.clone());
        let mut front = front.lock().unwrap_or_else(PoisonError::into_inner);
        front.set_active(active);
        front.refresh(&self.windows);
    }
}

impl Dispatch<OrgKdePlasmaWindowManagement, ()> for State {
    fn event(
        state: &mut Self,
        management: &OrgKdePlasmaWindowManagement,
        event: org_kde_plasma_window_management::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let org_kde_plasma_window_management::Event::WindowWithUuid { uuid, .. } = event {
            let list = &mut state.windows;
            list.next += 1;
            let id = list.next;
            let window = Window {
                id,
                uuid: uuid.clone(),
                ..Window::default()
            };
            list.windows.insert(id, (window, false));
            let handle = management.get_window_by_uuid(uuid, qh, id);
            list.handles.insert(id, handle);
        }
    }
}

impl Dispatch<OrgKdePlasmaWindow, u64> for State {
    fn event(
        state: &mut Self,
        proxy: &OrgKdePlasmaWindow,
        event: org_kde_plasma_window::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use org_kde_plasma_window::Event;
        let list = &mut state.windows;
        if matches!(event, Event::Unmapped) {
            list.windows.remove(id);
            list.handles.remove(id);
            if proxy.version() >= 4 {
                proxy.destroy();
            }
        } else if let Some((window, active)) = list.windows.get_mut(id) {
            match event {
                Event::TitleChanged { title } => window.title = title,
                Event::AppIdChanged { app_id } => window.app_id = app_id,
                Event::PidChanged { pid } => window.pid = pid,
                Event::StateChanged { flags } => {
                    window.fullscreen = flags & FULLSCREEN != 0;
                    *active = flags & ACTIVE != 0;
                }
                _ => return,
            }
        }
        state.windows.publish(&state.shared.front);
        state.front_moved();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u64) -> Window {
        Window {
            id,
            ..Window::default()
        }
    }

    #[test]
    fn the_window_before_the_grab_is_the_front_one_while_it_is_up() {
        let mut front = Front::default();
        let now = Instant::now();
        front.set_active(Some(window(1)));
        front.grab();
        front.set_active(None);
        assert_eq!(front.current(now), Some(window(1)));
        front.release(now);
        assert_eq!(front.current(now), Some(window(1)));
        assert_eq!(front.current(now + SETTLE), None);
        front.set_active(Some(window(2)));
        assert_eq!(front.current(now), Some(window(2)));
    }

    #[test]
    fn the_window_stays_the_front_one_while_a_pinned_field_has_the_keyboard() {
        let mut front = Front::default();
        let now = Instant::now();
        front.set_active(Some(window(1)));
        front.hold();
        front.set_active(None);
        assert_eq!(front.current(now + SETTLE), Some(window(1)));
        // The menu over it.
        front.grab();
        front.release(now);
        assert_eq!(front.current(now + SETTLE), Some(window(1)));
        front.unhold(now);
        assert_eq!(front.current(now + SETTLE), None);
    }

    #[test]
    fn a_change_of_the_window_behind_the_grab_is_seen() {
        let shared = Mutex::new(Front::default());
        let mut list = WindowList::default();
        list.windows.insert(1, (window(1), true));
        list.windows.insert(2, (window(2), false));
        list.publish(&shared);
        shared.lock().unwrap().grab();

        let full = Window {
            fullscreen: true,
            ..window(1)
        };
        list.windows.insert(1, (full.clone(), false));
        list.publish(&shared);
        assert_eq!(
            shared.lock().unwrap().current(Instant::now()),
            Some(full.clone())
        );

        // Another window coming up, or this one closing, does not change which one it is.
        list.windows.insert(2, (window(2), true));
        list.windows.remove(&1);
        list.publish(&shared);
        assert_eq!(shared.lock().unwrap().current(Instant::now()), Some(full));
    }

    #[test]
    fn a_quick_second_grab_keeps_the_window() {
        let mut front = Front::default();
        front.set_active(Some(window(1)));
        front.grab();
        front.set_active(None);
        front.release(Instant::now());
        front.grab();
        assert_eq!(front.current(Instant::now()), Some(window(1)));
    }
}

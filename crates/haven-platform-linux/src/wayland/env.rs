//! What `EnvWatch` hears from this thread: the front window and the monitors.

use std::sync::PoisonError;
use std::time::{Duration, Instant};

use haven_api::{EnvEvent, MonitorInfo, PlatformEvent};

use super::State;
use crate::kde::front_info;
use crate::kde::windows::{SETTLE, Window};

/// What makes another front window than before; the title does not.
type Identity = Option<(u64, u32, String, bool)>;

fn identity(window: Option<&Window>) -> Identity {
    window.map(|w| (w.id, w.pid, w.app_id.clone(), w.fullscreen))
}

/// What the core was told last.
pub(super) struct Seen {
    front: Identity,
    monitors: Vec<MonitorInfo>,
}

impl Seen {
    fn new(window: Option<&Window>, monitors: Vec<MonitorInfo>) -> Self {
        Self {
            front: identity(window),
            monitors,
        }
    }

    /// Whether `window` is news.
    fn front(&mut self, window: Option<&Window>) -> bool {
        let now = identity(window);
        let news = now != self.front;
        self.front = now;
        news
    }

    fn monitors(&mut self, list: &[MonitorInfo]) -> bool {
        let news = self.monitors != list;
        if news {
            list.clone_into(&mut self.monitors);
        }
        news
    }
}

impl State {
    fn front_window(&self) -> Option<Window> {
        self.shared
            .front
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .current(Instant::now())
    }

    pub(super) fn watch_env(&mut self, on: bool) {
        self.env = on.then(|| {
            Seen::new(
                self.front_window().as_ref(),
                self.shared.layout().monitors(),
            )
        });
    }

    fn post_env(&mut self, event: EnvEvent) {
        let at = self.events.now();
        self.post(PlatformEvent::Env { event, at });
    }

    /// Tells the core if another window counts as the front one now.
    pub(crate) fn front_moved(&mut self) {
        let window = self.front_window();
        if self
            .env
            .as_mut()
            .is_some_and(|seen| seen.front(window.as_ref()))
        {
            // No window in front: what counted for the last one must not stay.
            let info = window.map(front_info).unwrap_or_default();
            self.post_env(EnvEvent::ForegroundChanged(info));
        }
    }

    /// haven gave the keyboard up: the front window may differ now, and again once the
    /// compositor has had time to say which one is active.
    pub(super) fn front_let_go(&mut self) {
        self.front_moved();
        self.after(SETTLE + Duration::from_millis(10), Self::front_moved);
    }

    pub(super) fn monitors_moved(&mut self) {
        let list = self.shared.layout().monitors();
        if self.env.as_mut().is_some_and(|seen| seen.monitors(&list)) {
            self.post_env(EnvEvent::DisplayChanged(list));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u64, title: &str) -> Window {
        Window {
            id,
            pid: 10,
            title: title.into(),
            app_id: "editor".into(),
            ..Window::default()
        }
    }

    #[test]
    fn a_new_title_is_no_news() {
        let mut seen = Seen::new(Some(&window(1, "a")), Vec::new());
        assert!(!seen.front(Some(&window(1, "b"))));
    }

    #[test]
    fn another_window_program_or_full_screen_is_news() {
        let mut seen = Seen::new(Some(&window(1, "a")), Vec::new());
        assert!(seen.front(Some(&window(2, "a"))));
        let mut other = window(2, "a");
        other.fullscreen = true;
        assert!(seen.front(Some(&other)));
        other.pid = 11;
        assert!(seen.front(Some(&other)));
        assert!(!seen.front(Some(&other)));
        assert!(seen.front(None), "an empty desktop");
        assert!(!seen.front(None));
    }
}

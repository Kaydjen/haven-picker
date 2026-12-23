//! All Linux adapters together.

use std::sync::Arc;

use haven_api::{Capabilities, Clock, KeyCaptureMode, PlatformInfo, PlatformResult};

use crate::clipboard::{DataControl, LinuxClipboard};
use crate::clock::MonotonicClock;
use crate::cursor::LinuxCursor;
use crate::displays::LinuxDisplays;
use crate::env::LinuxEnvWatch;
use crate::events::Events;
use crate::finder::LinuxExeFinder;
use crate::kde::{Desk, KdeForeground, KdeHotkeys, KdeInjector, LinuxSelection};
use crate::keyboard::LinuxKeyCapture;
use crate::launcher::LinuxLauncher;
use crate::mouse::LinuxMouseHook;
use crate::overlay::LinuxOverlay;
use crate::pinned::LinuxPinned;
use crate::pointer::LinuxPointer;
use crate::tray::LinuxTray;
use crate::vsync::LinuxVsync;
use crate::wayland::WaylandThread;

/// The desktop's wish for animations.
pub fn system_animations() -> bool {
    crate::kde::animations()
}

/// What the backend can do and its clock.
pub struct LinuxInfo {
    clock: Arc<MonotonicClock>,
}

impl PlatformInfo for LinuxInfo {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            hotkey_release: true,
            cursor_position: true,
            key_capture: KeyCaptureMode::TakesFocus,
            raw_input: false,
            foreground_app: true,
            selection: true,
        }
    }

    fn clock(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }
}

/// The Linux backend: one adapter per platform trait.
pub struct LinuxPlatform {
    pub info: Arc<LinuxInfo>,
    pub hotkeys: Arc<KdeHotkeys>,
    pub keys: Arc<LinuxKeyCapture>,
    pub mouse: Arc<LinuxMouseHook>,
    pub pointer: Arc<LinuxPointer>,
    pub overlay: Arc<LinuxOverlay>,
    pub pinned: Arc<LinuxPinned>,
    pub displays: Arc<LinuxDisplays>,
    pub foreground: Arc<KdeForeground>,
    pub selection: Arc<LinuxSelection>,
    pub clipboard: Arc<LinuxClipboard>,
    pub injector: Arc<KdeInjector>,
    pub launcher: Arc<LinuxLauncher>,
    pub tray: Arc<LinuxTray>,
    pub env: Arc<LinuxEnvWatch>,
    pub cursor: Arc<LinuxCursor>,
    pub finder: Arc<LinuxExeFinder>,
    pub vsync: Arc<LinuxVsync>,
}

impl LinuxPlatform {
    /// Connects to the Wayland display and starts its thread.
    pub fn new() -> PlatformResult<Self> {
        let clock = Arc::new(MonotonicClock);
        let events = Arc::new(Events::new(clock.clone()));
        let wayland = Arc::new(WaylandThread::start(Arc::clone(&events))?);
        for m in wayland.layout().monitors() {
            tracing::debug!(
                target: "displays",
                id = m.id.0,
                rect = ?m.rect,
                scale = m.dpi_scale.0,
                refresh_hz = m.refresh_hz,
                primary = m.primary,
                "monitor"
            );
        }
        let clipboard = DataControl::start(Arc::clone(&wayland.shared))
            .inspect_err(|e| tracing::warn!("{e}"))
            .ok();
        let desk = Arc::new(Desk::new(Arc::clone(&wayland), clipboard.clone()));
        Ok(Self {
            info: Arc::new(LinuxInfo { clock }),
            hotkeys: Arc::new(KdeHotkeys::new(Arc::clone(&events), Arc::clone(&wayland))),
            keys: Arc::new(LinuxKeyCapture::new(Arc::clone(&wayland))),
            mouse: Arc::new(LinuxMouseHook::new(Arc::clone(&wayland))),
            pointer: Arc::new(LinuxPointer::new(Arc::clone(&wayland))),
            overlay: Arc::new(LinuxOverlay::new(Arc::clone(&wayland))),
            pinned: Arc::new(LinuxPinned::new(Arc::clone(&wayland))),
            displays: Arc::new(LinuxDisplays::new(Arc::clone(&wayland))),
            foreground: Arc::new(KdeForeground::new(Arc::clone(&wayland))),
            selection: Arc::new(LinuxSelection::new(Arc::clone(&desk))),
            clipboard: Arc::new(LinuxClipboard::new(clipboard)),
            injector: Arc::new(KdeInjector::new(desk)),
            launcher: Arc::new(LinuxLauncher),
            tray: Arc::new(LinuxTray::new(events)),
            env: Arc::new(LinuxEnvWatch::new(Arc::clone(&wayland))),
            cursor: Arc::new(LinuxCursor::new(Arc::clone(&wayland))),
            finder: Arc::new(LinuxExeFinder),
            vsync: Arc::new(LinuxVsync::new(wayland)),
        })
    }
}

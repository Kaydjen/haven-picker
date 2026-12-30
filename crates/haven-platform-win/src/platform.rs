//! All Windows adapters together.

use std::sync::Arc;

use haven_api::{Capabilities, Clock, PlatformInfo, PlatformResult};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

use crate::cursor::WinCursor;
use crate::displays::WinDisplays;
use crate::env::WinEnvWatch;
use crate::finder::WinExeFinder;
use crate::foreground::WinForeground;
use crate::hotkeys::WinHotkeys;
use crate::input::WinInjector;
use crate::keyboard::WinKeyCapture;
use crate::launcher::WinLauncher;
use crate::mousehook::WinMouseHook;
use crate::overlay::WinOverlay;
use crate::pinned::WinPinned;
use crate::pointer::WinPointer;
use crate::selection::{WinClipboard, WinSelection};
use crate::shared::Shared;
use crate::tray::WinTray;

/// Makes the process per-monitor DPI aware (v2). Call before any window exists; a manifest that
/// says the same makes this a harmless no-op.
pub fn init_process() {
    // SAFETY: plain process-wide setting.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// What the backend can do and its clock.
pub struct WinInfo {
    shared: Arc<Shared>,
}

impl PlatformInfo for WinInfo {
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn clock(&self) -> Arc<dyn Clock> {
        self.shared.clock()
    }
}

/// The Windows backend: one adapter per platform trait, sharing a clock and the registered
/// menu chords.
pub struct WinPlatform {
    /// Clock and menu chords shared by the adapters (for rebuilding one of them).
    pub shared: Arc<Shared>,
    pub info: Arc<WinInfo>,
    pub hotkeys: Arc<WinHotkeys>,
    pub keys: Arc<WinKeyCapture>,
    pub mouse: Arc<WinMouseHook>,
    pub pointer: Arc<WinPointer>,
    pub overlay: Arc<WinOverlay>,
    pub pinned: Arc<WinPinned>,
    pub displays: Arc<WinDisplays>,
    pub foreground: Arc<WinForeground>,
    pub selection: Arc<WinSelection>,
    pub clipboard: Arc<WinClipboard>,
    pub injector: Arc<WinInjector>,
    pub launcher: Arc<WinLauncher>,
    pub tray: Arc<WinTray>,
    pub env: Arc<WinEnvWatch>,
    pub cursor: Arc<WinCursor>,
    pub finder: Arc<WinExeFinder>,
}

impl WinPlatform {
    /// Starts the adapter threads and pre-creates the hidden overlay windows. The tray icon is
    /// added right away.
    pub fn new() -> PlatformResult<Self> {
        let shared = Shared::new();
        let keys = Arc::new(WinKeyCapture::new(&shared)?);
        let hotkeys = Arc::new(WinHotkeys::new(&shared, Arc::clone(&keys))?);
        Ok(Self {
            shared: Arc::clone(&shared),
            info: Arc::new(WinInfo {
                shared: Arc::clone(&shared),
            }),
            hotkeys,
            keys,
            mouse: Arc::new(WinMouseHook::new(&shared)?),
            pointer: Arc::new(WinPointer::new(&shared)?),
            overlay: Arc::new(WinOverlay::new(&shared)?),
            pinned: Arc::new(WinPinned::new(&shared)?),
            displays: Arc::new(WinDisplays),
            foreground: Arc::new(WinForeground),
            selection: Arc::new(WinSelection::new(&shared)),
            clipboard: Arc::new(WinClipboard),
            injector: Arc::new(WinInjector::new(&shared)),
            launcher: Arc::new(WinLauncher),
            tray: Arc::new(WinTray::new(&shared)?),
            env: Arc::new(WinEnvWatch::new(&shared)),
            cursor: Arc::new(WinCursor::new(&shared)),
            finder: Arc::new(WinExeFinder),
        })
    }
}

//! The platform as the app sees it: one handle per platform trait, a few helpers around them,
//! and the ways to get one: the real Windows and Linux backends and a headless one that does
//! nothing.
//! Tests build their own from the fake platform of `haven-testkit`.

use std::path::PathBuf;
#[cfg(windows)]
use std::sync::Mutex;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

use haven_api::{
    Capabilities, Clipboard, Clock, CursorVisibility, Displays, EnvWatch, ExecutableFinder, Foreground, ForegroundInfo, HotkeyBinding,
    HotkeyHost, Injector, KeyCapture, KeyCaptureMode, KeyFilter, Launcher, MonitorInfo, MouseHook, Overlay,
    FieldId, PinnedRegions, PinnedWindows, PixelBuffer, Placement, PlatformError, PlatformInfo, PlatformResult, Point, PointerFeed,
    PointerMode, Rect, RequestId, SelectionReader, Sink, Stamp, Surface, ToastKind, Tray,
    TrayStatus, BindingFailure, FilterMode, Inject, RunAction,
};

/// Called once per displayed frame while an animation runs: blocks until the next vertical blank.
pub type Vsync = Arc<dyn Fn() + Send + Sync>;
/// Builds a fresh adapter of the named thread (`ThreadDied`) and returns the backend with it.
pub type Rebuild = Arc<dyn Fn(&str, &Backend) -> PlatformResult<Backend> + Send + Sync>;

#[derive(Clone)]
pub struct Backend {
    pub info: Arc<dyn PlatformInfo>,
    pub hotkeys: Arc<dyn HotkeyHost>,
    pub keys: Arc<dyn KeyCapture>,
    pub mouse: Arc<dyn MouseHook>,
    pub pointer: Arc<dyn PointerFeed>,
    pub overlay: Arc<dyn Overlay>,
    pub pinned: Arc<dyn PinnedWindows>,
    pub displays: Arc<dyn Displays>,
    pub foreground: Arc<dyn Foreground>,
    pub selection: Arc<dyn SelectionReader>,
    pub injector: Arc<dyn Injector>,
    pub launcher: Arc<dyn Launcher>,
    pub tray: Arc<dyn Tray>,
    pub env: Arc<dyn EnvWatch>,
    pub clipboard: Arc<dyn Clipboard>,
    pub cursor: Arc<dyn CursorVisibility>,
    pub finder: Arc<dyn ExecutableFinder>,
    pub vsync: Vsync,
    /// Sets the pixels-per-raw-count factor of the pointer's edge rule.
    pub set_raw_factor: Arc<dyn Fn(f32) + Send + Sync>,
    /// Suspends or resumes fallback hotkey hook interception (for anti-cheat opt-out apps).
    pub set_hook_suspended: Arc<dyn Fn(bool) + Send + Sync>,
    /// Re-installs the fallback hotkey hook after a desktop switch.
    pub refresh_hotkey_hook: Arc<dyn Fn() + Send + Sync>,
    /// The system wants animations (Windows: Settings > Accessibility > Visual effects).
    pub system_animations: fn() -> bool,
    /// Directory with the system fonts (`Segoe UI` on Windows, `Noto Sans` on Linux).
    pub fonts_dir: PathBuf,
    pub rebuild: Option<Rebuild>,
}

impl Backend {
    /// Every adapter that must be attached to the app's sink.
    pub fn attach_all(&self, sink: &Arc<dyn Sink>) {
        self.hotkeys.attach(Arc::clone(sink));
        self.keys.attach(Arc::clone(sink));
        self.mouse.attach(Arc::clone(sink));
        self.pointer.attach(Arc::clone(sink));
        self.overlay.attach(Arc::clone(sink));
        self.pinned.attach(Arc::clone(sink));
        self.tray.attach(Arc::clone(sink));
        self.env.attach(Arc::clone(sink));
    }

    /// The real Windows backend. Starts the adapter threads, creates the hidden overlay windows
    /// and adds the tray icon.
    #[cfg(windows)]
    pub fn windows() -> PlatformResult<Self> {
        use haven_platform_win::{WinPlatform, init_process};
        init_process();
        let p = WinPlatform::new()?;
        let keys_cell = Arc::new(Mutex::new(p.keys.clone()));
        let b = Self {
            info: p.info.clone(),
            hotkeys: p.hotkeys.clone(),
            keys: p.keys.clone(),
            mouse: p.mouse.clone(),
            pointer: p.pointer.clone(),
            overlay: p.overlay.clone(),
            pinned: p.pinned.clone(),
            displays: p.displays.clone(),
            foreground: p.foreground.clone(),
            selection: p.selection.clone(),
            injector: p.injector.clone(),
            launcher: p.launcher.clone(),
            tray: p.tray.clone(),
            env: p.env.clone(),
            clipboard: p.clipboard.clone(),
            cursor: p.cursor.clone(),
            finder: p.finder.clone(),
            vsync: Arc::new(|| {
                let _ = haven_platform_win::vsync_wait();
            }),
            set_raw_factor: {
                let pointer = p.pointer.clone();
                Arc::new(move |f| {
                    pointer.set_edge_rule(haven_core::geom::edge_rule_delta, f);
                })
            },
            set_hook_suspended: {
                let keys = p.keys.clone();
                Arc::new(move |suspended| keys.set_hook_suspended(suspended))
            },
            refresh_hotkey_hook: {
                let keys = p.keys.clone();
                Arc::new(move || keys.refresh_hook())
            },
            system_animations: haven_platform_win::system_animations,
            fonts_dir: haven_ui::system_fonts_dir(),
            rebuild: Some(windows_rebuild(Arc::clone(&p.shared), keys_cell)),
        };
        b.set_raw_factor.as_ref()(1.0);
        Ok(b)
    }

    /// The real Linux backend: connects to the Wayland display and starts its thread.
    #[cfg(target_os = "linux")]
    pub fn linux() -> PlatformResult<Self> {
        let p = haven_platform_linux::LinuxPlatform::new()?;
        Ok(Self {
            info: p.info,
            hotkeys: p.hotkeys,
            keys: p.keys,
            mouse: p.mouse,
            pointer: p.pointer,
            overlay: p.overlay,
            pinned: p.pinned,
            displays: p.displays,
            foreground: p.foreground,
            selection: p.selection,
            injector: p.injector,
            launcher: p.launcher,
            tray: p.tray,
            env: p.env,
            clipboard: p.clipboard,
            cursor: p.cursor,
            finder: p.finder,
            vsync: {
                let vsync = p.vsync;
                Arc::new(move || vsync.wait())
            },
            // No raw input and no keyboard hook on Wayland.
            set_raw_factor: Arc::new(|_| {}),
            set_hook_suspended: Arc::new(|_| {}),
            refresh_hotkey_hook: Arc::new(|| {}),
            system_animations: haven_platform_linux::system_animations,
            fonts_dir: haven_ui::system_fonts_dir(),
            rebuild: None,
        })
    }

    /// A backend with no windows, no hotkeys and no input: the app runs, answers its pipe and
    /// supervises plugins, nothing shows. Used by `haven --headless` and the pipe tests.
    pub fn headless() -> Self {
        let n = Arc::new(Null::new());
        Self {
            info: n.clone(),
            hotkeys: n.clone(),
            keys: n.clone(),
            mouse: n.clone(),
            pointer: n.clone(),
            overlay: n.clone(),
            pinned: n.clone(),
            displays: n.clone(),
            foreground: n.clone(),
            selection: n.clone(),
            injector: n.clone(),
            launcher: n.clone(),
            tray: n.clone(),
            env: n.clone(),
            clipboard: n.clone(),
            cursor: n.clone(),
            finder: n,
            vsync: Arc::new(|| std::thread::sleep(Duration::from_millis(8))),
            set_raw_factor: Arc::new(|_| {}),
            set_hook_suspended: Arc::new(|_| {}),
            refresh_hotkey_hook: Arc::new(|| {}),
            system_animations: || true,
            fonts_dir: haven_ui::system_fonts_dir(),
            rebuild: None,
        }
    }
}


#[cfg(windows)]
fn windows_rebuild(
    shared: Arc<haven_platform_win::Shared>,
    keys_cell: Arc<Mutex<Arc<haven_platform_win::WinKeyCapture>>>,
) -> Rebuild {
    use haven_platform_win::{WinEnvWatch, WinHotkeys, WinKeyCapture, WinMouseHook, WinOverlay, WinPinned, WinPointer, WinTray};
    Arc::new(move |name, old| {
        let mut b = old.clone();
        match name {
            "haven-hotkeys" => {
                let keys = keys_cell
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                b.hotkeys = Arc::new(WinHotkeys::new(&shared, keys)?);
            }
            "haven-keys" => {
                let new_keys = Arc::new(WinKeyCapture::new(&shared)?);
                *keys_cell.lock().unwrap_or_else(PoisonError::into_inner) = Arc::clone(&new_keys);
                b.keys = new_keys.clone();
                b.hotkeys = Arc::new(WinHotkeys::new(&shared, Arc::clone(&new_keys))?);
                b.set_hook_suspended = {
                    let k = Arc::clone(&new_keys);
                    Arc::new(move |suspended| k.set_hook_suspended(suspended))
                };
                b.refresh_hotkey_hook = Arc::new(move || new_keys.refresh_hook());
            }
            "haven-mouse" => b.mouse = Arc::new(WinMouseHook::new(&shared)?),
            "haven-pointer" => {
                let p = Arc::new(WinPointer::new(&shared)?);
                p.set_edge_rule(haven_core::geom::edge_rule_delta, 1.0);
                let q = Arc::clone(&p);
                b.set_raw_factor = Arc::new(move |f| q.set_edge_rule(haven_core::geom::edge_rule_delta, f));
                b.pointer = p;
            }
            "haven-overlay" => b.overlay = Arc::new(WinOverlay::new(&shared)?),
            "haven-pinned" => b.pinned = Arc::new(WinPinned::new(&shared)?),
            "haven-tray" => b.tray = Arc::new(WinTray::new(&shared)?),
            "haven-env" => b.env = Arc::new(WinEnvWatch::new(&shared)),
            other => {
                return Err(PlatformError::new(
                    "not_supported",
                    format!("no adapter named {other}"),
                ));
            }
        }
        Ok(b)
    })
}

/// The current backend; replaced when an adapter is rebuilt after its thread died.
#[derive(Clone)]
pub struct SharedBackend(Arc<RwLock<Backend>>);

impl SharedBackend {
    pub fn new(b: Backend) -> Self {
        Self(Arc::new(RwLock::new(b)))
    }

    pub fn get(&self) -> Backend {
        self.0.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn replace(&self, b: Backend) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = b;
    }
}

/// Monotonic milliseconds since the first call in this process.
#[derive(Debug)]
pub struct MonoClock {
    start: Instant,
}

impl MonoClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for MonoClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for MonoClock {
    fn now(&self) -> Stamp {
        Stamp(u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX))
    }
}

/// Does nothing: the adapters of the headless backend.
struct Null {
    clock: Arc<MonoClock>,
}

impl Null {
    fn new() -> Self {
        Self {
            clock: Arc::new(MonoClock::new()),
        }
    }
}

impl PlatformInfo for Null {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            hotkey_release: false,
            cursor_position: true,
            key_capture: KeyCaptureMode::Passive,
            raw_input: false,
            foreground_app: false,
            selection: false,
        }
    }

    fn clock(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }
}

impl HotkeyHost for Null {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn set(&self, _: &[HotkeyBinding]) -> PlatformResult<Vec<BindingFailure>> {
        Ok(Vec::new())
    }
}

impl KeyCapture for Null {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn arm(&self, _: KeyFilter, _: FilterMode) -> PlatformResult<()> {
        Ok(())
    }

    fn set_mode(&self, _: FilterMode) {}

    fn disarm(&self) {}
}

impl MouseHook for Null {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn arm(&self, _: bool) -> PlatformResult<()> {
        Ok(())
    }

    fn observe_outside(&self) -> PlatformResult<()> {
        Ok(())
    }

    fn disarm(&self) {}
}

impl PointerFeed for Null {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn start(&self, _: PointerMode) -> PlatformResult<()> {
        Ok(())
    }

    fn stop(&self) {}

    fn cursor_position(&self) -> Option<Point> {
        Some(Point::new(960.0, 540.0))
    }
}

impl Overlay for Null {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn show(&self, _: &Placement) -> PlatformResult<()> {
        Ok(())
    }

    fn hide(&self) {}

    fn with_buffer(&self, _: Surface, _: &mut dyn FnMut(PixelBuffer<'_>)) -> PlatformResult<()> {
        Err(PlatformError::new("no_buffer", "headless"))
    }

    fn commit(&self, _: Surface, _: Option<Rect>, _: u8) -> PlatformResult<()> {
        Ok(())
    }

    fn resize(&self, _: Surface, _: u32, _: u32) -> PlatformResult<()> {
        Ok(())
    }

    fn show_panel(&self, _: Rect, _: Point) -> PlatformResult<()> {
        Ok(())
    }

    fn hide_panel(&self) {}

    fn set_card_regions(&self, _: RequestId, _: &[(String, Rect)]) {}
}

impl PinnedWindows for Null {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn create(&self, _: FieldId, _: Point, _: u32, _: u32) -> PlatformResult<()> {
        Ok(())
    }

    fn destroy(&self, _: FieldId) {}

    fn move_to(&self, _: FieldId, _: Point) {}

    fn resize(&self, _: FieldId, _: u32, _: u32) -> PlatformResult<()> {
        Ok(())
    }

    fn with_buffer(&self, _: FieldId, _: &mut dyn FnMut(PixelBuffer<'_>)) -> PlatformResult<()> {
        Err(PlatformError::new("no_window", "headless"))
    }

    fn commit(&self, _: FieldId, _: Option<Rect>) -> PlatformResult<()> {
        Ok(())
    }

    fn focus(&self, _: FieldId) {}

    fn return_focus(&self) {}

    fn set_regions(&self, _: FieldId, _: PinnedRegions) {}

    fn hide_all(&self) {}

    fn show_all(&self) {}

    fn rect_of(&self, _: FieldId) -> Option<Rect> {
        None
    }
}

/// The one monitor of the headless backend.
fn null_monitor() -> MonitorInfo {
    MonitorInfo {
        id: haven_api::MonitorId(1),
        rect: Rect::new(0.0, 0.0, 1920.0, 1080.0),
        work_area: Rect::new(0.0, 0.0, 1920.0, 1040.0),
        dpi_scale: haven_api::DpiScale(1.0),
        refresh_hz: 60,
        primary: true,
    }
}

impl Displays for Null {
    fn monitors(&self) -> Vec<MonitorInfo> {
        vec![null_monitor()]
    }

    fn at_point(&self, _: Point) -> Option<MonitorInfo> {
        Some(null_monitor())
    }
}

impl Foreground for Null {
    fn current(&self) -> Option<ForegroundInfo> {
        None
    }
}

impl SelectionReader for Null {
    fn read(&self) -> PlatformResult<String> {
        Err(PlatformError::unsupported("selection"))
    }
}

impl Injector for Null {
    fn chord_released(&self) -> bool {
        true
    }

    fn inject(&self, _: &Inject) -> PlatformResult<()> {
        Err(PlatformError::unsupported("inject"))
    }
}

impl Launcher for Null {
    fn run(&self, _: &RunAction) -> PlatformResult<()> {
        Err(PlatformError::unsupported("run"))
    }

    fn open(&self, _: &str) -> PlatformResult<()> {
        Err(PlatformError::unsupported("open"))
    }
}

impl Tray for Null {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn set_status(&self, _: &TrayStatus) {}

    fn balloon(&self, _: ToastKind, _: &str) {}
}

impl EnvWatch for Null {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn start(&self) -> PlatformResult<()> {
        Ok(())
    }

    fn stop(&self) {}
}

impl ExecutableFinder for Null {
    fn exists(&self, _: &str) -> bool {
        true
    }
}

impl CursorVisibility for Null {
    fn hide(&self) {}

    fn show(&self) {}
}

impl Clipboard for Null {
    fn get(&self) -> PlatformResult<Option<String>> {
        Ok(None)
    }

    fn set(&self, _: &str) -> PlatformResult<()> {
        Err(PlatformError::unsupported("clipboard"))
    }
}

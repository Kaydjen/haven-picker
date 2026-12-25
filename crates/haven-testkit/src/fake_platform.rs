//! A platform that does nothing real: records every call the app makes, lets a test post the
//! events adapters would post, and imitates the rules the app depends on (a hotkey that cannot be
//! registered keeps the menu's old one; an overlay surface has a buffer once it was sized).

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use haven_api::{
    BindingFailure, Capabilities, FieldId, Clipboard, Clock, CursorVisibility, ExecutableFinder, Displays, EnvWatch, FilterMode, Foreground,
    ForegroundInfo, HotkeyBinding, HotkeyEdge, HotkeyEvent, HotkeyHost, Inject, Injector,
    Key, KeyCapture, KeyCode, KeyEvent, KeyFilter, KeyName, Launcher, Mods, MonitorInfo, MouseHook, Overlay,
    PinnedRegions, PinnedWindows, PixelBuffer, Placement, PlatformError, PlatformEvent, PlatformInfo, PlatformResult, Point,
    PointerDelta, PointerFeed, PointerMode, Rect, RequestId, RunAction, SelectionReader, Sink,
    Stamp, Surface, ToastKind, Tray, TrayStatus, Vector,
};

use crate::fixtures::std_monitor;

/// One call the app made to the platform.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    HotkeysSet(Vec<HotkeyBinding>),
    Arm(FilterMode),
    SetMode(FilterMode),
    Disarm,
    MouseHookArm { side: bool },
    MouseHookObserveOutside,
    MouseHookHub { armed: bool, side: bool },
    MouseHookDisarm,
    PointerStart(PointerMode),
    PointerStop,
    Show(Placement),
    Hide,
    Resize(Surface, u32, u32),
    Commit(Surface, Option<Rect>, u8),
    ShowPanel(Rect, Point),
    CardRegions(RequestId, Vec<(String, Rect)>),
    HidePanel,
    Run(RunAction),
    Open(String),
    Inject(Inject),
    TrayStatus(TrayStatus),
    Balloon(ToastKind, String),
    ClipboardSet(String),
    CursorHide,
    CursorShow,
    CursorRefresh,
    EnvStart,
    PinnedCreate(FieldId, Point, u32, u32),
    PinnedDestroy(FieldId),
    PinnedMove(FieldId, Point),
    PinnedFocus(FieldId),
    PinnedReturnFocus,
    PinnedRegions(FieldId, PinnedRegions),
    PinnedCommit(FieldId),
    PinnedHideAll,
    PinnedShowAll,
}

struct Clk(Instant);

impl Clock for Clk {
    fn now(&self) -> Stamp {
        Stamp(u64::try_from(self.0.elapsed().as_millis()).unwrap_or(u64::MAX))
    }
}

struct Buf {
    w: u32,
    h: u32,
    data: Vec<u8>,
}

#[derive(Default)]
struct Log {
    calls: Vec<Call>,
}

struct Inner {
    caps: Capabilities,
    clock: Arc<Clk>,
    sink: Mutex<Option<Arc<dyn Sink>>>,
    log: Mutex<Log>,
    changed: Condvar,
    registered: Mutex<Vec<HotkeyBinding>>,
    conflicts: Mutex<Vec<String>>,
    buffers: Mutex<HashMap<String, Buf>>,
    selection: Mutex<String>,
    clipboard: Mutex<Option<String>>,
    monitors: Mutex<Vec<MonitorInfo>>,
    cursor: Mutex<Point>,
    missing_programs: Mutex<Vec<String>>,
    launch_fails: Mutex<bool>,
    /// Pinned windows: where each is and its buffer (keyed `pinned:<id>` in `buffers`).
    pinned: Mutex<HashMap<u64, Rect>>,
}

/// The fake platform. Clones share everything; each clone implements every platform trait.
#[derive(Clone)]
pub struct FakePlatform(Arc<Inner>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn surface_key(s: Surface) -> String {
    format!("{s:?}")
}

impl FakePlatform {
    pub fn new(caps: Capabilities) -> Self {
        Self(Arc::new(Inner {
            caps,
            clock: Arc::new(Clk(Instant::now())),
            sink: Mutex::new(None),
            log: Mutex::new(Log::default()),
            changed: Condvar::new(),
            registered: Mutex::new(Vec::new()),
            conflicts: Mutex::new(Vec::new()),
            buffers: Mutex::new(HashMap::new()),
            selection: Mutex::new(String::new()),
            clipboard: Mutex::new(None),
            monitors: Mutex::new(vec![std_monitor(1.0)]),
            cursor: Mutex::new(Point::new(960.0, 540.0)),
            missing_programs: Mutex::new(Vec::new()),
            launch_fails: Mutex::new(false),
            pinned: Mutex::new(HashMap::new()),
        }))
    }

    /// The Windows desktop profile.
    pub fn windows_like() -> Self {
        Self::new(Capabilities::default())
    }

    fn record(&self, call: Call) {
        lock(&self.0.log).calls.push(call);
        self.0.changed.notify_all();
    }

    // ---- what a test does ----

    /// Programs that "are not installed": the finder says no for these names.
    pub fn set_missing_programs(&self, names: &[&str]) {
        *lock(&self.0.missing_programs) = names.iter().map(|s| (*s).to_owned()).collect();
    }

    /// Every `run` and `open` fails (after it is recorded).
    pub fn set_launch_fails(&self, fails: bool) {
        *lock(&self.0.launch_fails) = fails;
    }

    /// A click or hover of the panel, as the overlay posts it.
    pub fn ui(&self, event: haven_api::UiEvent) {
        let at = self.now();
        self.post(PlatformEvent::Ui { event, at });
    }

    /// Posts an event the way an adapter would.
    pub fn post(&self, event: PlatformEvent) {
        let sink = lock(&self.0.sink).clone();
        if let Some(s) = sink {
            s.post(event);
        }
    }

    /// An event of a pinned field's window, as the adapter posts it.
    pub fn pinned_event(&self, id: FieldId, event: haven_api::PinnedEvent) {
        let at = self.now();
        self.post(PlatformEvent::Pinned { id, event, at });
    }

    /// The pinned windows that exist now.
    pub fn pinned_windows(&self) -> Vec<(FieldId, Rect)> {
        let mut v: Vec<_> = lock(&self.0.pinned)
            .iter()
            .map(|(k, r)| (FieldId(*k), *r))
            .collect();
        v.sort_by_key(|(id, _)| id.0);
        v
    }

    pub fn now(&self) -> Stamp {
        self.0.clock.now()
    }

    /// The hotkey of `menu` goes down. Nothing happens when no such menu is registered.
    pub fn press(&self, menu: &str) {
        self.hotkey(menu, HotkeyEdge::Pressed);
    }

    pub fn release(&self, menu: &str) {
        self.hotkey(menu, HotkeyEdge::Released);
    }

    fn hotkey(&self, menu: &str, edge: HotkeyEdge) {
        if !lock(&self.0.registered).iter().any(|b| b.menu.as_str() == menu) {
            return;
        }
        let at = self.now();
        self.post(PlatformEvent::Hotkey(HotkeyEvent {
            menu: menu.into(),
            edge,
            at,
        }));
    }

    pub fn pointer(&self, dx: f32, dy: f32) {
        let at = self.now();
        self.post(PlatformEvent::Pointer(PointerDelta {
            delta: Vector::new(dx, dy),
            at,
        }));
    }

    pub fn text(&self, t: &str) {
        let at = self.now();
        self.post(PlatformEvent::Key(KeyEvent {
            key: Key::Text(t.to_owned()),
            at,
            repeat: false,
            shift: false,
        }));
    }

    pub fn key(&self, name: KeyName) {
        let at = self.now();
        self.post(PlatformEvent::Key(KeyEvent {
            key: Key::Code(KeyCode {
                name,
                vk: 0,
                scan: 0,
                mods: Mods::default(),
                repeat: false,
            }),
            at,
            repeat: false,
            shift: false,
        }));
    }

    /// This combination (as written in the config, e.g. `Ctrl+F5`) cannot be registered.
    pub fn conflict(&self, hotkey: &str) {
        lock(&self.0.conflicts).push(hotkey.to_owned());
    }

    pub fn set_selection(&self, text: &str) {
        text.clone_into(&mut lock(&self.0.selection));
    }

    pub fn clipboard_text(&self) -> Option<String> {
        lock(&self.0.clipboard).clone()
    }

    pub fn set_monitors(&self, list: Vec<MonitorInfo>) {
        *lock(&self.0.monitors) = list;
    }

    // ---- what a test checks ----

    pub fn calls(&self) -> Vec<Call> {
        lock(&self.0.log).calls.clone()
    }

    pub fn count(&self, pred: impl Fn(&Call) -> bool) -> usize {
        lock(&self.0.log).calls.iter().filter(|c| pred(c)).count()
    }

    /// The hotkeys that are registered now.
    pub fn registered(&self) -> Vec<HotkeyBinding> {
        lock(&self.0.registered).clone()
    }

    /// Waits until `pred` holds for the calls so far.
    pub fn wait(&self, timeout: Duration, pred: impl Fn(&[Call]) -> bool) -> bool {
        let end = Instant::now() + timeout;
        let mut g = lock(&self.0.log);
        loop {
            if pred(&g.calls) {
                return true;
            }
            let now = Instant::now();
            if now >= end {
                return false;
            }
            let (ng, _) = self
                .0
                .changed
                .wait_timeout(g, end - now)
                .unwrap_or_else(PoisonError::into_inner);
            g = ng;
        }
    }

    /// Whether the surface's buffer holds any drawn pixel.
    pub fn has_pixels(&self, surface: Surface) -> bool {
        lock(&self.0.buffers)
            .get(&surface_key(surface))
            .is_some_and(|b| b.data.iter().any(|&x| x != 0))
    }
}

impl PlatformInfo for FakePlatform {
    fn capabilities(&self) -> Capabilities {
        self.0.caps
    }

    fn clock(&self) -> Arc<dyn Clock> {
        self.0.clock.clone()
    }
}

impl HotkeyHost for FakePlatform {
    fn attach(&self, sink: Arc<dyn Sink>) {
        *lock(&self.0.sink) = Some(sink);
    }

    fn set(&self, bindings: &[HotkeyBinding]) -> PlatformResult<Vec<BindingFailure>> {
        let conflicts = lock(&self.0.conflicts).clone();
        let mut reg = lock(&self.0.registered);
        let old = std::mem::take(&mut *reg);
        let mut failures = Vec::new();
        for b in bindings {
            if conflicts.contains(&b.hotkey.to_string()) {
                failures.push(BindingFailure {
                    menu: b.menu.clone(),
                    reason: "already used by another program".to_owned(),
                });
                // The menu keeps the combination it had.
                if let Some(o) = old.iter().find(|o| o.menu == b.menu) {
                    reg.push(o.clone());
                }
            } else {
                reg.push(b.clone());
            }
        }
        let now = reg.clone();
        drop(reg);
        self.record(Call::HotkeysSet(now));
        Ok(failures)
    }
}

impl MouseHook for FakePlatform {
    fn attach(&self, _: Arc<dyn Sink>) {}

    fn arm(&self, side: bool) -> PlatformResult<()> {
        self.record(Call::MouseHookArm { side });
        Ok(())
    }

    fn observe_outside(&self) -> PlatformResult<()> {
        self.record(Call::MouseHookObserveOutside);
        Ok(())
    }

    fn arm_hub(&self, armed: bool, side: bool) -> PlatformResult<()> {
        self.record(Call::MouseHookHub { armed, side });
        Ok(())
    }

    fn disarm(&self) {
        self.record(Call::MouseHookDisarm);
    }
}

impl KeyCapture for FakePlatform {
    fn attach(&self, sink: Arc<dyn Sink>) {
        *lock(&self.0.sink) = Some(sink);
    }

    fn arm(&self, _: KeyFilter, mode: FilterMode) -> PlatformResult<()> {
        self.record(Call::Arm(mode));
        Ok(())
    }

    fn set_mode(&self, mode: FilterMode) {
        self.record(Call::SetMode(mode));
    }

    fn disarm(&self) {
        self.record(Call::Disarm);
    }
}

impl PointerFeed for FakePlatform {
    fn attach(&self, sink: Arc<dyn Sink>) {
        *lock(&self.0.sink) = Some(sink);
    }

    fn start(&self, mode: PointerMode) -> PlatformResult<()> {
        self.record(Call::PointerStart(mode));
        Ok(())
    }

    fn stop(&self) {
        self.record(Call::PointerStop);
    }

    fn cursor_position(&self) -> Option<Point> {
        self.0.caps.cursor_position.then(|| *lock(&self.0.cursor))
    }
}

impl Overlay for FakePlatform {
    fn attach(&self, sink: Arc<dyn Sink>) {
        *lock(&self.0.sink) = Some(sink);
    }

    fn show(&self, placement: &Placement) -> PlatformResult<()> {
        self.record(Call::Show(placement.clone()));
        Ok(())
    }

    fn hide(&self) {
        self.record(Call::Hide);
    }

    fn with_buffer(
        &self,
        surface: Surface,
        draw: &mut dyn FnMut(PixelBuffer<'_>),
    ) -> PlatformResult<()> {
        let mut bufs = lock(&self.0.buffers);
        let Some(b) = bufs.get_mut(&surface_key(surface)) else {
            return Err(PlatformError::new("no_buffer", "surface was never sized"));
        };
        draw(PixelBuffer {
            width: b.w,
            height: b.h,
            stride: b.w as usize * 4,
            data: &mut b.data,
        });
        Ok(())
    }

    fn commit(&self, surface: Surface, dirty: Option<Rect>, alpha: u8) -> PlatformResult<()> {
        self.record(Call::Commit(surface, dirty, alpha));
        Ok(())
    }

    fn resize(&self, surface: Surface, width: u32, height: u32) -> PlatformResult<()> {
        let mut bufs = lock(&self.0.buffers);
        let b = bufs.entry(surface_key(surface)).or_insert(Buf {
            w: 0,
            h: 0,
            data: Vec::new(),
        });
        if (b.w, b.h) != (width, height) {
            *b = Buf {
                w: width,
                h: height,
                data: vec![0; width as usize * height as usize * 4],
            };
        }
        drop(bufs);
        self.record(Call::Resize(surface, width, height));
        Ok(())
    }

    fn show_panel(&self, work_area: Rect, anchor: Point) -> PlatformResult<()> {
        self.record(Call::ShowPanel(work_area, anchor));
        Ok(())
    }

    fn hide_panel(&self) {
        self.record(Call::HidePanel);
    }

    fn set_card_regions(&self, card: RequestId, buttons: &[(String, Rect)]) {
        self.record(Call::CardRegions(card, buttons.to_vec()));
    }
}

impl PinnedWindows for FakePlatform {
    fn attach(&self, sink: Arc<dyn Sink>) {
        *lock(&self.0.sink) = Some(sink);
    }

    fn create(&self, id: FieldId, pos: Point, width: u32, height: u32) -> PlatformResult<()> {
        lock(&self.0.pinned).insert(id.0, Rect::new(pos.x, pos.y, width as f32, height as f32));
        lock(&self.0.buffers).insert(
            format!("pinned:{}", id.0),
            Buf {
                w: width,
                h: height,
                data: vec![0; width as usize * height as usize * 4],
            },
        );
        self.record(Call::PinnedCreate(id, pos, width, height));
        Ok(())
    }

    fn destroy(&self, id: FieldId) {
        lock(&self.0.pinned).remove(&id.0);
        lock(&self.0.buffers).remove(&format!("pinned:{}", id.0));
        self.record(Call::PinnedDestroy(id));
    }

    fn move_to(&self, id: FieldId, pos: Point) {
        if let Some(r) = lock(&self.0.pinned).get_mut(&id.0) {
            r.x = pos.x;
            r.y = pos.y;
        }
        self.record(Call::PinnedMove(id, pos));
    }

    fn resize(&self, id: FieldId, width: u32, height: u32) -> PlatformResult<()> {
        if let Some(r) = lock(&self.0.pinned).get_mut(&id.0) {
            r.w = width as f32;
            r.h = height as f32;
        }
        lock(&self.0.buffers).insert(
            format!("pinned:{}", id.0),
            Buf {
                w: width,
                h: height,
                data: vec![0; width as usize * height as usize * 4],
            },
        );
        Ok(())
    }

    fn with_buffer(
        &self,
        id: FieldId,
        draw: &mut dyn FnMut(PixelBuffer<'_>),
    ) -> PlatformResult<()> {
        let mut bufs = lock(&self.0.buffers);
        let Some(b) = bufs.get_mut(&format!("pinned:{}", id.0)) else {
            return Err(PlatformError::new("no_window", "no such pinned window"));
        };
        draw(PixelBuffer {
            width: b.w,
            height: b.h,
            stride: b.w as usize * 4,
            data: &mut b.data,
        });
        Ok(())
    }

    fn commit(&self, id: FieldId, _: Option<Rect>) -> PlatformResult<()> {
        self.record(Call::PinnedCommit(id));
        Ok(())
    }

    fn focus(&self, id: FieldId) {
        self.record(Call::PinnedFocus(id));
    }

    fn return_focus(&self) {
        self.record(Call::PinnedReturnFocus);
    }

    fn set_regions(&self, id: FieldId, regions: PinnedRegions) {
        self.record(Call::PinnedRegions(id, regions));
    }

    fn hide_all(&self) {
        self.record(Call::PinnedHideAll);
    }

    fn show_all(&self) {
        self.record(Call::PinnedShowAll);
    }

    fn rect_of(&self, id: FieldId) -> Option<Rect> {
        lock(&self.0.pinned).get(&id.0).copied()
    }
}

impl Displays for FakePlatform {
    fn monitors(&self) -> Vec<MonitorInfo> {
        lock(&self.0.monitors).clone()
    }

    fn at_point(&self, _: Point) -> Option<MonitorInfo> {
        lock(&self.0.monitors).first().cloned()
    }
}

impl Foreground for FakePlatform {
    fn current(&self) -> Option<ForegroundInfo> {
        Some(ForegroundInfo {
            exe: "notepad.exe".to_owned(),
            title: "notes".to_owned(),
            window: 1,
            ..ForegroundInfo::default()
        })
    }
}

impl SelectionReader for FakePlatform {
    fn read(&self) -> PlatformResult<String> {
        Ok(lock(&self.0.selection).clone())
    }
}

impl Injector for FakePlatform {
    fn chord_released(&self) -> bool {
        true
    }

    fn inject(&self, what: &Inject) -> PlatformResult<()> {
        self.record(Call::Inject(what.clone()));
        Ok(())
    }
}

impl Launcher for FakePlatform {
    fn run(&self, action: &RunAction) -> PlatformResult<()> {
        self.record(Call::Run(action.clone()));
        if *lock(&self.0.launch_fails) {
            return Err(PlatformError::new("spawn", "the program is not there"));
        }
        Ok(())
    }

    fn open(&self, target: &str) -> PlatformResult<()> {
        self.record(Call::Open(target.to_owned()));
        if *lock(&self.0.launch_fails) {
            return Err(PlatformError::new("spawn", "cannot open it"));
        }
        Ok(())
    }
}

impl Tray for FakePlatform {
    fn attach(&self, sink: Arc<dyn Sink>) {
        *lock(&self.0.sink) = Some(sink);
    }

    fn set_status(&self, status: &TrayStatus) {
        self.record(Call::TrayStatus(status.clone()));
    }

    fn balloon(&self, kind: ToastKind, text: &str) {
        self.record(Call::Balloon(kind, text.to_owned()));
    }
}

impl EnvWatch for FakePlatform {
    fn attach(&self, sink: Arc<dyn Sink>) {
        *lock(&self.0.sink) = Some(sink);
    }

    fn start(&self) -> PlatformResult<()> {
        self.record(Call::EnvStart);
        Ok(())
    }

    fn stop(&self) {}
}

impl ExecutableFinder for FakePlatform {
    fn exists(&self, exe: &str) -> bool {
        !lock(&self.0.missing_programs).iter().any(|m| m.eq_ignore_ascii_case(exe))
    }
}

impl CursorVisibility for FakePlatform {
    fn hide(&self) {
        self.record(Call::CursorHide);
    }

    fn show(&self) {
        self.record(Call::CursorShow);
    }

    fn refresh(&self) {
        self.record(Call::CursorRefresh);
    }
}

impl Clipboard for FakePlatform {
    fn get(&self) -> PlatformResult<Option<String>> {
        Ok(lock(&self.0.clipboard).clone())
    }

    fn set(&self, text: &str) -> PlatformResult<()> {
        *lock(&self.0.clipboard) = Some(text.to_owned());
        self.record(Call::ClipboardSet(text.to_owned()));
        Ok(())
    }
}

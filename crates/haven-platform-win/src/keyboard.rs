//! `KeyCapture`: a single `WH_KEYBOARD_LL` hook on its own thread for both typing capture
//! (armed while a menu is open) and fallback hotkeys (installed whenever a fallback chord is
//! active and not suspended by an app opt-out).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use haven_api::{
    Clock, FilterMode, HotkeyEdge, HotkeyEvent, KeyCapture, KeyFilter, MenuId, Mods,
    PlatformError, PlatformEvent, PlatformResult, Sink, Stamp, Verdict,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    SendInput, ToUnicodeEx, VK_CAPITAL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DestroyWindow, GetForegroundWindow, GetWindowThreadProcessId, HHOOK,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_SYSKEYDOWN,
};

use crate::hookcore::{HookCore, HookEnv, RawKey, hook_seems_dead, is_generic_modifier};
use crate::host::{Handler, LoopThread, create_hidden_window, register_class};
use crate::hotkeyhook::HotkeyMatcher;
use crate::keymap::{Chord, VK_MENU_MASK};
use crate::shared::{Shared, key_down};
use crate::util::{INJECT_MARKER, SinkCell};

/// How often an armed typing hook is checked for silent removal.
const WATCHDOG_MS: u32 = 500;
const WM_HOOK_HOTKEY: u32 = WM_APP + 0x41;
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_LOCK: usize = 7;
const WTS_SESSION_UNLOCK: usize = 8;
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;

struct PendingHotkey {
    menu: MenuId,
    chord: Chord,
    edge: HotkeyEdge,
    at: Stamp,
    mask_menu: bool,
}

struct HookCtx {
    hwnd: HWND,
    typing: Option<HookCore>,
    hotkeys: HotkeyMatcher,
    pending_hotkeys: VecDeque<PendingHotkey>,
    /// Set while a re-installed hook still waits to hear from the keys it swallowed before.
    reinstalled: Option<Instant>,
    mode: Arc<AtomicU8>,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
    last_event: Instant,
}

thread_local! {
    static CTX: RefCell<Option<HookCtx>> = const { RefCell::new(None) };
    static IN_HOOK: Cell<bool> = const { Cell::new(false) };
}

struct WinEnv<'a> {
    shared: &'a Shared,
}

impl HookEnv for WinEnv<'_> {
    fn in_chord(&self, vk: u32, mods: Mods) -> bool {
        self.shared.in_chord(vk, mods)
    }

    fn translate(&self, vk: u32, scan: u32, mods: Mods) -> Option<String> {
        translate_key(vk, scan, mods)
    }

    fn now(&self) -> Stamp {
        self.shared.clock.now()
    }
}

/// Text of a key with the layout of the foreground thread (`ToUnicodeEx`, flag 4 keeps dead-key
/// state untouched).
pub fn translate_key(vk: u32, scan: u32, mods: Mods) -> Option<String> {
    let mut state = [0u8; 256];
    if mods.shift {
        state[0x10] = 0x80;
    }
    // SAFETY: plain queries; the buffers are local and sized as declared.
    let n = unsafe {
        if GetKeyState(i32::from(VK_CAPITAL)) & 1 != 0 {
            state[0x14] = 1;
        }
        let fg = GetForegroundWindow();
        let tid = GetWindowThreadProcessId(fg, ptr::null_mut());
        let hkl = GetKeyboardLayout(tid);
        let mut buf = [0u16; 8];
        let n = ToUnicodeEx(vk, scan, state.as_ptr(), buf.as_mut_ptr(), 8, 4, hkl);
        if n <= 0 {
            return None;
        }
        String::from_utf16_lossy(&buf[..n as usize])
    };
    (!n.chars().any(char::is_control)).then_some(n)
}

unsafe extern "system" fn ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && !IN_HOOK.with(Cell::get) {
        IN_HOOK.with(|f| f.set(true));
        let swallow = CTX.with(|c| {
            let Ok(mut guard) = c.try_borrow_mut() else {
                return false;
            };
            let Some(ctx) = guard.as_mut() else {
                return false;
            };
            // SAFETY: for `WH_KEYBOARD_LL` with `code >= 0`, `lp` points to a valid
            // `KBDLLHOOKSTRUCT` for the duration of the call.
            let kb = unsafe { &*(lp as *const KBDLLHOOKSTRUCT) };
            let key = RawKey {
                vk: kb.vkCode,
                scan: kb.scanCode,
                down: wp as u32 == WM_KEYDOWN || wp as u32 == WM_SYSKEYDOWN,
                own: kb.flags & LLKHF_INJECTED != 0 && kb.dwExtraInfo == INJECT_MARKER,
            };
            ctx.last_event = Instant::now();
            if ctx.reinstalled.is_some_and(|t| t.elapsed() >= REPEAT_WAIT) {
                ctx.reinstalled = None;
                ctx.hotkeys.forget_unconfirmed();
            }
            if !ctx.hotkeys.is_empty() {
                let hm = ctx.hotkeys.process(key);
                if let Some((menu, chord, edge)) = hm.event {
                    ctx.pending_hotkeys.push_back(PendingHotkey {
                        menu,
                        chord,
                        edge,
                        at: ctx.shared.clock.now(),
                        mask_menu: hm.mask_menu,
                    });
                    // SAFETY: posting a custom message to this thread's hidden window.
                    unsafe { PostMessageW(ctx.hwnd, WM_HOOK_HOTKEY, 0, 0) };
                }
                if hm.swallow {
                    return true;
                }
            }
            if let Some(core) = ctx.typing.as_mut() {
                let mode = FilterMode::from_bits(ctx.mode.load(Ordering::Relaxed));
                let env = WinEnv { shared: &ctx.shared };
                let out = core.process(mode, key, &env);
                if let Some(ev) = out.event {
                    ctx.sink.post(PlatformEvent::Key(ev));
                }
                return out.verdict == Verdict::Swallow;
            }
            false
        });
        IN_HOOK.with(|f| f.set(false));
        if swallow {
            return 1;
        }
    }
    // SAFETY: passes the hook arguments on unchanged.
    unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) }
}

/// Sends an unassigned virtual-key tap to mask Start / Alt menu activation after a swallowed
/// hotkey, tagged so our own hook skips it.
fn send_mask_key() {
    for flags in [0u32, KEYEVENTF_KEYUP] {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_MENU_MASK as u16,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: INJECT_MARKER,
                },
            },
        };
        // SAFETY: one fully initialised `INPUT` and its real size.
        unsafe { SendInput(1, &raw const input, size_of::<INPUT>() as i32) };
    }
}

/// Longer than the longest keyboard repeat delay.
const REPEAT_WAIT: Duration = Duration::from_millis(1100);

/// Virtual keys that are physically down now (mouse buttons excluded).
fn keys_down_now() -> Vec<u32> {
    (8u32..255)
        .filter(|vk| !is_generic_modifier(*vk) && key_down(*vk))
        .collect()
}

struct State {
    hwnd: HWND,
    session: bool,
    hook: HHOOK,
    armed_at: Instant,
    mode: Arc<AtomicU8>,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
    filter: Option<KeyFilter>,
    fallback_hotkeys: Vec<(MenuId, Chord)>,
    hook_suspended: bool,
}

impl State {
    fn install(&mut self) -> PlatformResult<()> {
        // SAFETY: `ll_proc` has the hook signature; a null thread id with the module handle
        // installs a global low-level hook that runs on this thread.
        let h = unsafe {
            SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(ll_proc),
                GetModuleHandleW(ptr::null()),
                0,
            )
        };
        if h.is_null() {
            return Err(crate::util::last_error("SetWindowsHookExW"));
        }
        self.hook = h;
        Ok(())
    }

    fn remove(&mut self) {
        if !self.hook.is_null() {
            // SAFETY: the handle was returned by `SetWindowsHookExW` on this thread.
            unsafe { UnhookWindowsHookEx(self.hook) };
            self.hook = ptr::null_mut();
        }
    }

    fn sync_hook(&mut self) -> PlatformResult<()> {
        let want = self.filter.is_some() || (!self.fallback_hotkeys.is_empty() && !self.hook_suspended);
        if want && self.hook.is_null() {
            let held = keys_down_now();
            self.install()?;
            self.armed_at = Instant::now();
            let sampled = held.clone();
            CTX.with(|c| {
                if let Some(ctx) = c.borrow_mut().as_mut() {
                    ctx.hotkeys.seed_modifiers(&held);
                    ctx.typing = self.filter.map(|f| HookCore::new(f, held));
                    ctx.last_event = Instant::now();
                }
            });
            let still_down = keys_down_now();
            if sampled.iter().any(|k| !still_down.contains(k)) {
                CTX.with(|c| {
                    if let Some(ctx) = c.borrow_mut().as_mut() {
                        ctx.hotkeys.seed_modifiers(&still_down);
                        if let Some(core) = ctx.typing.as_mut() {
                            core.forget_released(&still_down);
                        }
                    }
                });
            }
        } else if !want && !self.hook.is_null() {
            self.remove();
            CTX.with(|c| {
                if let Some(ctx) = c.borrow_mut().as_mut() {
                    ctx.hotkeys.reset();
                    ctx.pending_hotkeys.clear();
                }
            });
        }
        Ok(())
    }

    fn arm(&mut self, filter: KeyFilter) -> PlatformResult<()> {
        self.filter = Some(filter);
        self.armed_at = Instant::now();
        if self.hook.is_null() {
            return self.sync_hook();
        }
        // Hook is already installed (for fallback hotkeys): swap typing core without re-hooking.
        let held = keys_down_now();
        let sampled = held.clone();
        CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                ctx.typing = Some(HookCore::new(filter, held));
                ctx.last_event = Instant::now();
            }
        });
        let still_down = keys_down_now();
        if sampled.iter().any(|k| !still_down.contains(k)) {
            CTX.with(|c| {
                if let Some(ctx) = c.borrow_mut().as_mut() {
                    if let Some(core) = ctx.typing.as_mut() {
                        core.forget_released(&still_down);
                    }
                }
            });
        }
        Ok(())
    }

    fn disarm(&mut self) {
        self.filter = None;
        self.shared.set_active_chord(None);
        CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                ctx.typing = None;
            }
        });
        let _ = self.sync_hook();
    }

    fn set_fallback_hotkeys(&mut self, list: Vec<(MenuId, Chord)>) -> PlatformResult<()> {
        self.fallback_hotkeys.clone_from(&list);
        CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                ctx.hotkeys.set_bindings(list);
            }
        });
        self.sync_hook()
    }

    fn set_hook_suspended(&mut self, suspended: bool) {
        if self.hook_suspended == suspended {
            return;
        }
        self.hook_suspended = suspended;
        if let Err(e) = self.sync_hook() {
            tracing::warn!(target: "keyboard", "hook suspend={suspended} failed: {e}");
        }
    }

    fn refresh_hook(&mut self) {
        self.remove();
        CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                ctx.pending_hotkeys.clear();
                ctx.typing = None;
            }
        });
        if let Err(e) = self.sync_hook() {
            tracing::warn!(target: "keyboard", "refresh hook failed: {e}");
        }
        let hooked = !self.hook.is_null();
        CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                // A hotkey still held must neither fire again nor reach Windows.
                if hooked {
                    ctx.hotkeys.reinstalled(&keys_down_now());
                    ctx.reinstalled = Some(Instant::now());
                } else {
                    ctx.hotkeys.reset();
                }
            }
        });
    }
}

impl Handler for State {
    fn init(&mut self) -> PlatformResult<()> {
        let class = register_class("HavenKeys");
        self.hwnd = create_hidden_window(&class)?;
        // SAFETY: `self.hwnd` is a valid hidden window owned by this thread.
        self.session = unsafe {
            WTSRegisterSessionNotification(self.hwnd, NOTIFY_FOR_THIS_SESSION) != 0
        };
        CTX.with(|c| {
            *c.borrow_mut() = Some(HookCtx {
                hwnd: self.hwnd,
                typing: None,
                hotkeys: HotkeyMatcher::new(),
                pending_hotkeys: VecDeque::new(),
                reinstalled: None,
                mode: Arc::clone(&self.mode),
                sink: Arc::clone(&self.sink),
                shared: Arc::clone(&self.shared),
                last_event: Instant::now(),
            });
        });
        Ok(())
    }

    fn message(&mut self, _hwnd: HWND, msg: u32, wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_HOOK_HOTKEY => {
                let pending: Vec<PendingHotkey> = CTX.with(|c| {
                    c.borrow_mut()
                        .as_mut()
                        .map(|ctx| ctx.pending_hotkeys.drain(..).collect())
                        .unwrap_or_default()
                });
                for item in pending {
                    if item.mask_menu && !self.shared.is_exclusive_fullscreen() {
                        send_mask_key();
                    }
                    if item.edge == HotkeyEdge::Pressed {
                        self.shared.set_active_chord(Some(item.chord));
                    }
                    self.sink.post(PlatformEvent::Hotkey(HotkeyEvent {
                        menu: item.menu,
                        edge: item.edge,
                        at: item.at,
                    }));
                }
                Some(0)
            }
            WM_WTSSESSION_CHANGE if wp == WTS_SESSION_LOCK || wp == WTS_SESSION_UNLOCK => {
                self.refresh_hook();
                Some(0)
            }
            WM_POWERBROADCAST
                if wp == PBT_APMRESUMESUSPEND || wp == PBT_APMRESUMEAUTOMATIC =>
            {
                self.refresh_hook();
                Some(1)
            }
            _ => None,
        }
    }

    fn tick_ms(&self) -> Option<u32> {
        self.filter.is_some().then_some(WATCHDOG_MS)
    }

    fn tick(&mut self) {
        if self.filter.is_none() {
            return;
        }
        let since_event = CTX.with(|c| {
            c.borrow()
                .as_ref()
                .map(|x| x.last_event.elapsed().as_millis() as u64)
        });
        let Some(since_event) = since_event else {
            return;
        };
        let any_down = !keys_down_now().is_empty();
        if hook_seems_dead(
            any_down,
            since_event,
            self.armed_at.elapsed().as_millis() as u64,
        ) {
            // Windows removes a hook that timed out without telling us: install it again.
            self.refresh_hook();
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.filter = None;
        self.fallback_hotkeys.clear();
        self.remove();
        self.shared.set_active_chord(None);
        CTX.with(|c| *c.borrow_mut() = None);
        if !self.hwnd.is_null() {
            // SAFETY: undoes what `init` registered, on the same thread.
            unsafe {
                if self.session {
                    WTSUnRegisterSessionNotification(self.hwnd);
                }
                DestroyWindow(self.hwnd);
            }
        }
    }
}

/// Keyboard capture while a menu is open, and fallback hotkey matching.
pub struct WinKeyCapture {
    thread: LoopThread<State>,
    mode: Arc<AtomicU8>,
    sink: Arc<SinkCell>,
}

impl WinKeyCapture {
    pub fn new(shared: &Arc<Shared>) -> PlatformResult<Self> {
        let sink = Arc::new(SinkCell::default());
        let mode = Arc::new(AtomicU8::new(FilterMode::Off.to_bits()));
        let (m, s, sh) = (Arc::clone(&mode), Arc::clone(&sink), Arc::clone(shared));
        let thread = LoopThread::spawn("haven-keys", Arc::clone(&sink), shared.clock(), move || {
            State {
                hwnd: ptr::null_mut(),
                session: false,
                hook: ptr::null_mut(),
                armed_at: Instant::now(),
                mode: m,
                sink: s,
                shared: sh,
                filter: None,
                fallback_hotkeys: Vec::new(),
                hook_suspended: false,
            }
        })?;
        Ok(Self { thread, mode, sink })
    }

    pub fn set_fallback_hotkeys(&self, list: Vec<(MenuId, Chord)>) -> PlatformResult<()> {
        self.thread
            .call(move |s| s.set_fallback_hotkeys(list))
            .map_err(|e| PlatformError::new(e.kind, format!("key capture: {}", e.detail)))?
    }

    pub fn set_hook_suspended(&self, suspended: bool) {
        let _ = self.thread.call(move |s| s.set_hook_suspended(suspended));
    }

    pub fn refresh_hook(&self) {
        let _ = self.thread.call(State::refresh_hook);
    }
}

impl KeyCapture for WinKeyCapture {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.sink.set(sink);
    }

    fn arm(&self, filter: KeyFilter, mode: FilterMode) -> PlatformResult<()> {
        self.mode.store(mode.to_bits(), Ordering::SeqCst);
        self.thread
            .call(move |s| s.arm(filter))
            .map_err(|e| PlatformError::new(e.kind, format!("key capture: {}", e.detail)))?
    }

    fn set_mode(&self, mode: FilterMode) {
        self.mode.store(mode.to_bits(), Ordering::SeqCst);
    }

    fn disarm(&self) {
        self.mode.store(FilterMode::Off.to_bits(), Ordering::SeqCst);
        let _ = self.thread.call(State::disarm);
    }
}

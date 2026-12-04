//! `KeyCapture`: a `WH_KEYBOARD_LL` hook on its own thread, installed on `arm` and removed on
//! `disarm`. The callback only classifies, posts and returns.

use std::cell::{Cell, RefCell};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;

use haven_api::{
    FilterMode, KeyCapture, KeyFilter, Mods, PlatformError, PlatformEvent, PlatformResult, Sink,
    Stamp, Verdict,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, ToUnicodeEx, VK_CAPITAL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DestroyWindow, GetForegroundWindow, GetWindowThreadProcessId, HHOOK,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_SYSKEYDOWN,
};

use crate::hookcore::{HookCore, is_generic_modifier, HookEnv, RawKey, hook_seems_dead};
use crate::host::{Handler, LoopThread, create_message_window, register_class};
use crate::shared::{Shared, key_down};
use crate::util::{INJECT_MARKER, SinkCell};

/// How often an armed hook is checked for silent removal.
const WATCHDOG_MS: u32 = 500;

struct HookCtx {
    core: HookCore,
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
    fn in_chord(&self, vk: u32) -> bool {
        self.shared.in_chord(vk)
    }

    fn translate(&self, vk: u32, scan: u32, mods: Mods) -> Option<String> {
        translate_key(vk, scan, mods)
    }

    fn now(&self) -> Stamp {
        use haven_api::Clock;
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
            let mode = FilterMode::from_bits(ctx.mode.load(Ordering::Relaxed));
            let env = WinEnv { shared: &ctx.shared };
            let out = ctx.core.process(mode, key, &env);
            if let Some(ev) = out.event {
                ctx.sink.post(PlatformEvent::Key(ev));
            }
            out.verdict == Verdict::Swallow
        });
        IN_HOOK.with(|f| f.set(false));
        if swallow {
            return 1;
        }
    }
    // SAFETY: passes the hook arguments on unchanged.
    unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) }
}

/// Virtual keys that are physically down now (mouse buttons excluded).
fn keys_down_now() -> Vec<u32> {
    (8u32..255)
        .filter(|vk| !is_generic_modifier(*vk) && key_down(*vk))
        .collect()
}

struct State {
    hwnd: HWND,
    hook: HHOOK,
    armed_at: Instant,
    mode: Arc<AtomicU8>,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
    filter: Option<KeyFilter>,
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

    fn arm(&mut self, filter: KeyFilter) -> PlatformResult<()> {
        self.remove();
        // The held keys are sampled before the hook exists, so nothing typed after is missed.
        let held = keys_down_now();
        self.install()?;
        self.filter = Some(filter);
        self.armed_at = Instant::now();
        let sampled = held.clone();
        CTX.with(|c| {
            *c.borrow_mut() = Some(HookCtx {
                core: HookCore::new(filter, held),
                mode: Arc::clone(&self.mode),
                sink: Arc::clone(&self.sink),
                shared: Arc::clone(&self.shared),
                last_event: Instant::now(),
            });
        });
        // A key released between the sample and the installation sends no key-up to the hook.
        // The hook cannot run before this call returns, so one more look closes that gap.
        let still_down = keys_down_now();
        if sampled.iter().any(|k| !still_down.contains(k)) {
            CTX.with(|c| {
                if let Some(ctx) = c.borrow_mut().as_mut() {
                    ctx.core.forget_released(&still_down);
                }
            });
        }
        Ok(())
    }

    fn disarm(&mut self) {
        self.remove();
        self.filter = None;
        self.shared.set_active_chord(None);
        CTX.with(|c| *c.borrow_mut() = None);
    }
}

impl Handler for State {
    fn init(&mut self) -> PlatformResult<()> {
        let class = register_class("HavenKeys");
        self.hwnd = create_message_window(&class)?;
        Ok(())
    }

    fn tick_ms(&self) -> Option<u32> {
        (!self.hook.is_null()).then_some(WATCHDOG_MS)
    }

    fn tick(&mut self) {
        let since_event = CTX.with(|c| {
            c.borrow()
                .as_ref()
                .map(|x| x.last_event.elapsed().as_millis() as u64)
        });
        let Some(since_event) = since_event else {
            return;
        };
        let any_down = !keys_down_now().is_empty();
        if hook_seems_dead(any_down, since_event, self.armed_at.elapsed().as_millis() as u64) {
            // Windows removes a hook that timed out without telling us: install it again.
            if let Some(filter) = self.filter {
                let _ = self.arm(filter);
            }
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.disarm();
        if !self.hwnd.is_null() {
            // SAFETY: the window belongs to this thread.
            unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

/// Keyboard capture while a menu is open.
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
                hook: ptr::null_mut(),
                armed_at: Instant::now(),
                mode: m,
                sink: s,
                shared: sh,
                filter: None,
            }
        })?;
        Ok(Self { thread, mode, sink })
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

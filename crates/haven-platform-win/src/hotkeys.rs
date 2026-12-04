//! `HotkeyHost`: `RegisterHotKey` on an input thread, release by polling `GetAsyncKeyState`
//! every 4 ms, only while a hotkey is held.

use std::sync::Arc;

use haven_api::{
    BindingFailure, Clock, HotkeyBinding, HotkeyEdge, HotkeyEvent, HotkeyHost, MenuId,
    PlatformError, PlatformEvent, PlatformResult, Sink,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyWindow, WM_HOTKEY};

use crate::host::{Handler, LoopThread, create_message_window, register_class};
use crate::keymap::{Chord, hotkey_chord};
use crate::shared::{Shared, chord_held};
use crate::util::{SinkCell, last_error};

/// Poll period of the release check.
const POLL_MS: u32 = 4;
const ERROR_HOTKEY_ALREADY_REGISTERED: &str = "1409";

struct Reg {
    id: i32,
    menu: MenuId,
    chord: Chord,
}

struct Held {
    menu: MenuId,
    chord: Chord,
}

struct State {
    hwnd: HWND,
    regs: Vec<Reg>,
    next_id: i32,
    held: Option<Held>,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
}

fn mod_flags(c: Chord) -> u32 {
    let mut m = MOD_NOREPEAT;
    if c.mods.ctrl {
        m |= MOD_CONTROL;
    }
    if c.mods.alt {
        m |= MOD_ALT;
    }
    if c.mods.shift {
        m |= MOD_SHIFT;
    }
    if c.mods.win {
        m |= MOD_WIN;
    }
    m
}

impl State {
    fn emit(&self, menu: MenuId, edge: HotkeyEdge) {
        self.sink.post(PlatformEvent::Hotkey(HotkeyEvent {
            menu,
            edge,
            at: self.shared.clock.now(),
        }));
    }

    fn on_hotkey(&mut self, id: i32) {
        let Some(reg) = self.regs.iter().find(|r| r.id == id) else {
            return;
        };
        let (menu, chord) = (reg.menu.clone(), reg.chord);
        if let Some(old) = self.held.take() {
            self.emit(old.menu, HotkeyEdge::Released);
        }
        self.emit(menu.clone(), HotkeyEdge::Pressed);
        // One check right here covers a tap shorter than any setup.
        if chord_held(chord) {
            self.held = Some(Held { menu, chord });
        } else {
            self.emit(menu, HotkeyEdge::Released);
        }
    }

    fn set(&mut self, bindings: &[HotkeyBinding]) -> Vec<BindingFailure> {
        let mut failures = Vec::new();
        let mut next: Vec<Reg> = Vec::new();
        // new registrations first, a combination we already hold is kept as it is
        for b in bindings {
            let fail = |reason: &str| BindingFailure {
                menu: b.menu.clone(),
                reason: reason.to_owned(),
            };
            let Some(chord) = hotkey_chord(&b.hotkey) else {
                failures.push(fail(&format!("unknown key `{}`", b.hotkey.key)));
                continue;
            };
            if next.iter().any(|r| r.chord == chord) {
                failures.push(fail("the same hotkey is used by another menu"));
                continue;
            }
            if let Some(i) = self.regs.iter().position(|r| r.chord == chord) {
                let mut r = self.regs.swap_remove(i);
                r.menu = b.menu.clone();
                next.push(r);
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;
            // SAFETY: `hwnd` is this thread's window; plain registration call.
            let ok = unsafe { RegisterHotKey(self.hwnd, id, mod_flags(chord), chord.key) } != 0;
            if ok {
                next.push(Reg {
                    id,
                    menu: b.menu.clone(),
                    chord,
                });
            } else {
                let e = last_error("RegisterHotKey");
                let reason = if e.detail.ends_with(ERROR_HOTKEY_ALREADY_REGISTERED) {
                    format!("`{}` is already used by another program", b.hotkey)
                } else {
                    e.detail
                };
                failures.push(fail(&reason));
            }
        }
        for old in self.regs.drain(..) {
            // SAFETY: unregisters an id this thread registered.
            unsafe { UnregisterHotKey(self.hwnd, old.id) };
        }
        self.regs = next;
        if self
            .held
            .as_ref()
            .is_some_and(|h| !self.regs.iter().any(|r| r.chord == h.chord))
        {
            self.held = None;
        }
        self.shared
            .set_chords(self.regs.iter().map(|r| r.chord).collect());
        failures
    }
}

impl Handler for State {
    fn init(&mut self) -> PlatformResult<()> {
        let class = register_class("HavenHotkeys");
        self.hwnd = create_message_window(&class)?;
        Ok(())
    }

    fn message(&mut self, _hwnd: HWND, msg: u32, wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        if msg == WM_HOTKEY {
            self.on_hotkey(wp as i32);
            return Some(0);
        }
        None
    }

    fn tick_ms(&self) -> Option<u32> {
        self.held.is_some().then_some(POLL_MS)
    }

    fn tick(&mut self) {
        if let Some(h) = &self.held {
            if !chord_held(h.chord) {
                let menu = h.menu.clone();
                self.held = None;
                self.emit(menu, HotkeyEdge::Released);
            }
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        for r in self.regs.drain(..) {
            // SAFETY: unregisters an id this thread registered.
            unsafe { UnregisterHotKey(self.hwnd, r.id) };
        }
        if !self.hwnd.is_null() {
            // SAFETY: the window belongs to this thread.
            unsafe { DestroyWindow(self.hwnd) };
        }
        self.shared.set_chords(Vec::new());
    }
}

/// Global menu hotkeys.
pub struct WinHotkeys {
    thread: LoopThread<State>,
    sink: Arc<SinkCell>,
}

impl WinHotkeys {
    pub fn new(shared: &Arc<Shared>) -> PlatformResult<Self> {
        let sink = Arc::new(SinkCell::default());
        let st = Arc::clone(shared);
        let sk = Arc::clone(&sink);
        let thread = LoopThread::spawn("haven-hotkeys", Arc::clone(&sink), shared.clock(), move || {
            State {
                hwnd: std::ptr::null_mut(),
                regs: Vec::new(),
                next_id: 1,
                held: None,
                sink: sk,
                shared: st,
            }
        })?;
        Ok(Self { thread, sink })
    }
}

impl HotkeyHost for WinHotkeys {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.sink.set(sink);
    }

    fn set(&self, bindings: &[HotkeyBinding]) -> PlatformResult<Vec<BindingFailure>> {
        let owned = bindings.to_vec();
        self.thread
            .call(move |s| s.set(&owned))
            .map_err(|e| PlatformError::new(e.kind, format!("hotkeys: {}", e.detail)))
    }
}

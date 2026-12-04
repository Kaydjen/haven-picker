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
        tracing::debug!(target: "hotkey", "WM_HOTKEY id={id} at={:?}", self.shared.clock.now());
        let Some(reg) = self.regs.iter().find(|r| r.id == id) else {
            tracing::debug!(target: "hotkey", "WM_HOTKEY id={id}: no such registration");
            return;
        };
        let (menu, chord) = (reg.menu.clone(), reg.chord);
        if let Some(old) = self.held.take() {
            self.emit(old.menu, HotkeyEdge::Released);
        }
        self.shared.set_active_chord(Some(chord));
        self.emit(menu.clone(), HotkeyEdge::Pressed);
        // One check right here covers a tap shorter than any setup.
        if chord_held(chord) {
            self.held = Some(Held { menu, chord });
        } else {
            self.emit(menu, HotkeyEdge::Released);
        }
    }

    fn set(&mut self, bindings: &[HotkeyBinding]) -> Vec<BindingFailure> {
        let hwnd = self.hwnd;
        let mut next_id = self.next_id;
        let (regs, failures) = rebind(
            std::mem::take(&mut self.regs),
            bindings,
            |chord| {
                let id = next_id;
                next_id += 1;
                // SAFETY: `hwnd` is this thread's window; plain registration call.
                if unsafe { RegisterHotKey(hwnd, id, mod_flags(chord), chord.key) } != 0 {
                    Ok(id)
                } else {
                    let e = last_error("RegisterHotKey");
                    Err(if e.detail.ends_with(ERROR_HOTKEY_ALREADY_REGISTERED) {
                        "already used by another program".to_owned()
                    } else {
                        e.detail
                    })
                }
            },
            |id| {
                // SAFETY: unregisters an id this thread registered.
                unsafe { UnregisterHotKey(hwnd, id) };
            },
        );
        self.next_id = next_id;
        self.regs = regs;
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

/// Computes the new registrations. New combinations are registered first; a combination that is
/// already held is kept as it is. A binding whose new combination cannot be registered keeps the
/// old combination of that menu (and is reported), so a typo in the config never leaves a menu
/// without a hotkey. Pure apart from the two callbacks, so the rule is tested without the OS.
fn rebind(
    old: Vec<Reg>,
    bindings: &[HotkeyBinding],
    mut register: impl FnMut(Chord) -> Result<i32, String>,
    mut unregister: impl FnMut(i32),
) -> (Vec<Reg>, Vec<BindingFailure>) {
    let mut old = old;
    let mut failures = Vec::new();
    let mut failed_menus: Vec<MenuId> = Vec::new();
    let mut next: Vec<Reg> = Vec::new();
    for b in bindings {
        let mut fail = |reason: String| {
            failures.push(BindingFailure {
                menu: b.menu.clone(),
                reason,
            });
            failed_menus.push(b.menu.clone());
        };
        let Some(chord) = hotkey_chord(&b.hotkey) else {
            fail(format!("unknown key `{}`", b.hotkey.key));
            continue;
        };
        if next.iter().any(|r| r.chord == chord) {
            fail("the same hotkey is used by another menu".to_owned());
            continue;
        }
        if let Some(i) = old.iter().position(|r| r.chord == chord) {
            let mut r = old.swap_remove(i);
            r.menu = b.menu.clone();
            next.push(r);
            continue;
        }
        match register(chord) {
            Ok(id) => next.push(Reg {
                id,
                menu: b.menu.clone(),
                chord,
            }),
            Err(why) => fail(format!("`{}` {why}", b.hotkey)),
        }
    }
    for menu in failed_menus {
        let kept = old
            .iter()
            .position(|r| r.menu == menu && !next.iter().any(|n| n.chord == r.chord));
        if let Some(i) = kept {
            next.push(old.swap_remove(i));
        }
    }
    for gone in old {
        unregister(gone.id);
    }
    (next, failures)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::ChordMods;

    fn binding(menu: &str, hotkey: &str) -> HotkeyBinding {
        HotkeyBinding {
            menu: menu.into(),
            hotkey: hotkey.parse().unwrap(),
        }
    }

    fn reg(id: i32, menu: &str, hotkey: &str) -> Reg {
        Reg {
            id,
            menu: menu.into(),
            chord: hotkey_chord(&hotkey.parse().unwrap()).unwrap(),
        }
    }

    #[test]
    fn a_new_combination_replaces_the_old_one() {
        let mut taken = Vec::new();
        let mut freed = Vec::new();
        let (regs, failures) = rebind(
            vec![reg(1, "main", "Ctrl+Alt+Space")],
            &[binding("main", "Ctrl+Alt+F9")],
            |_| {
                taken.push(());
                Ok(2)
            },
            |id| freed.push(id),
        );
        assert_eq!(failures, Vec::new());
        assert_eq!(regs.len(), 1);
        assert_eq!(regs[0].id, 2);
        assert_eq!(freed, vec![1]);
    }

    #[test]
    fn a_failing_new_combination_keeps_the_old_binding() {
        let mut freed = Vec::new();
        let (regs, failures) = rebind(
            vec![reg(1, "main", "Ctrl+Alt+Space")],
            &[binding("main", "Ctrl+Alt+F9")],
            |_| Err("already used by another program".to_owned()),
            |id| freed.push(id),
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].menu, MenuId::from("main"));
        assert!(failures[0].reason.contains("already used"));
        assert_eq!(regs.len(), 1, "the old binding survives");
        assert_eq!(regs[0].id, 1);
        assert_eq!(freed, Vec::new());
    }

    #[test]
    fn a_single_key_registers_without_modifiers() {
        let mut seen = Vec::new();
        let (regs, failures) = rebind(
            Vec::new(),
            &[binding("main", "`"), binding("other", "F13")],
            |chord| {
                seen.push((chord.key, mod_flags(chord)));
                Ok(i32::try_from(seen.len()).unwrap())
            },
            |_| {},
        );
        assert_eq!(failures, Vec::new());
        assert_eq!(regs.len(), 2);
        assert_eq!(seen, vec![(0xC0, MOD_NOREPEAT), (0x7C, MOD_NOREPEAT)]);
    }

    #[test]
    fn an_unchanged_combination_is_not_registered_again() {
        let (regs, failures) = rebind(
            vec![reg(1, "main", "Ctrl+Alt+Space")],
            &[binding("main", "Ctrl+Alt+Space")],
            |_| panic!("must not register"),
            |_| panic!("must not unregister"),
        );
        assert_eq!(failures, Vec::new());
        assert_eq!(regs[0].id, 1);
    }

    #[test]
    fn the_same_combination_for_two_menus_fails_the_second() {
        let mut ids = 10;
        let (regs, failures) = rebind(
            Vec::new(),
            &[binding("a", "Ctrl+F5"), binding("b", "Ctrl+F5")],
            |_| {
                ids += 1;
                Ok(ids)
            },
            |_| {},
        );
        assert_eq!(regs.len(), 1);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].menu, MenuId::from("b"));
        let _ = ChordMods::default();
    }

    #[test]
    fn a_removed_menu_is_unregistered() {
        let mut freed = Vec::new();
        let (regs, _) = rebind(
            vec![reg(1, "a", "Ctrl+F5"), reg(2, "b", "Ctrl+F6")],
            &[binding("a", "Ctrl+F5")],
            |_| Ok(9),
            |id| freed.push(id),
        );
        assert_eq!(regs.len(), 1);
        assert_eq!(freed, vec![2]);
    }
}

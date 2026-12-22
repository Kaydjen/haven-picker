//! `HotkeyHost`: hybrid `RegisterHotKey` on an input thread (release by polling
//! `GetAsyncKeyState` every 4 ms while held) with `WH_KEYBOARD_LL` fallback via `WinKeyCapture`
//! when `RegisterHotKey` returns `ERROR_HOTKEY_ALREADY_REGISTERED` (`1409`).

use std::sync::Arc;

use haven_api::{
    BindingFailure, Clock, HotkeyBinding, HotkeyEdge, HotkeyEvent, HotkeyHost, MenuId,
    PlatformError, PlatformEvent, PlatformResult, Sink, Stamp,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyWindow, WM_HOTKEY};

use crate::host::{Handler, LoopThread, create_message_window, register_class};
use crate::keyboard::WinKeyCapture;
use crate::keymap::{Chord, hotkey_chord, is_os_protected_chord};
use crate::shared::{Shared, chord_held};
use crate::util::{SinkCell, last_error};

/// Poll period of the release check.
const POLL_MS: u32 = 4;
const ERROR_HOTKEY_ALREADY_REGISTERED: &str = "1409";

#[derive(Debug, Clone, PartialEq, Eq)]
enum RegError {
    AlreadyRegistered,
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BindingKind {
    Reg(i32),
    Hook,
}

#[derive(Debug, Clone)]
struct Binding {
    kind: BindingKind,
    menu: MenuId,
    chord: Chord,
}

struct Held {
    menu: MenuId,
    chord: Chord,
    /// The last look that saw the chord down (the press itself until then).
    seen: Stamp,
}

/// One look at a held chord. When it is found up, returns the stamp of the release: the last
/// time it was seen down, not the time of this look (which may come late).
fn look(seen: &mut Stamp, down: bool, now: Stamp) -> Option<Stamp> {
    if down {
        *seen = now;
        None
    } else {
        Some(*seen)
    }
}

struct State {
    hwnd: HWND,
    bindings: Vec<Binding>,
    next_id: i32,
    held: Option<Held>,
    sink: Arc<SinkCell>,
    shared: Arc<Shared>,
    keys: Arc<WinKeyCapture>,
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
    fn emit(&self, menu: MenuId, edge: HotkeyEdge, at: Stamp) {
        self.sink
            .post(PlatformEvent::Hotkey(HotkeyEvent { menu, edge, at }));
    }

    fn on_hotkey(&mut self, id: i32) {
        let at = self.shared.clock.now();
        tracing::debug!(target: "hotkey", "WM_HOTKEY id={id} at={:?}", self.shared.clock.now());
        let Some(reg) = self
            .bindings
            .iter()
            .find(|r| matches!(r.kind, BindingKind::Reg(rid) if rid == id))
        else {
            tracing::debug!(target: "hotkey", "WM_HOTKEY id={id}: no such registration");
            return;
        };
        let (menu, chord) = (reg.menu.clone(), reg.chord);
        if let Some(old) = self.held.take() {
            self.emit(old.menu, HotkeyEdge::Released, old.seen);
        }
        self.shared.set_active_chord(Some(chord));
        self.emit(menu.clone(), HotkeyEdge::Pressed, at);
        // One check right here covers a tap shorter than any setup.
        let mut seen = at;
        match look(&mut seen, chord_held(chord), self.shared.clock.now()) {
            None => self.held = Some(Held { menu, chord, seen }),
            Some(released) => self.emit(menu, HotkeyEdge::Released, released),
        }
    }

    fn set(&mut self, bindings: &[HotkeyBinding]) -> Vec<BindingFailure> {
        let hwnd = self.hwnd;
        let mut next_id = self.next_id;
        let (next, mut failures) = rebind(
            std::mem::take(&mut self.bindings),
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
                        RegError::AlreadyRegistered
                    } else {
                        RegError::Other(e.detail)
                    })
                }
            },
            |id| {
                // SAFETY: unregisters an id this thread registered.
                unsafe { UnregisterHotKey(hwnd, id) };
            },
        );
        self.next_id = next_id;
        self.bindings = next;
        if self.held.as_ref().is_some_and(|h| {
            !self
                .bindings
                .iter()
                .any(|r| matches!(r.kind, BindingKind::Reg(_)) && r.chord == h.chord)
        }) {
            self.held = None;
        }
        let hook_list: Vec<(MenuId, Chord)> = self
            .bindings
            .iter()
            .filter(|b| matches!(b.kind, BindingKind::Hook))
            .map(|b| (b.menu.clone(), b.chord))
            .collect();
        if let Err(e) = self.keys.set_fallback_hotkeys(hook_list) {
            tracing::warn!(target: "hotkey", "fallback hotkeys failed: {e}");
            for b in self
                .bindings
                .iter()
                .filter(|b| matches!(b.kind, BindingKind::Hook))
            {
                failures.push(BindingFailure {
                    menu: b.menu.clone(),
                    reason: format!("fallback keyboard hook failed: {e}"),
                });
            }
        }
        self.shared
            .set_chords(self.bindings.iter().map(|b| b.chord).collect());
        failures
    }
}

/// Computes the new bindings (`RegisterHotKey` or fallback `WH_KEYBOARD_LL` hook).
/// New combinations are registered first; a combination that is already held is kept as it is.
/// `AlreadyRegistered` routes to `BindingKind::Hook` unless it is an OS-protected shortcut.
/// A binding whose new combination fails keeps the old combination of that menu (and is reported),
/// so a typo or OS-protected shortcut never leaves a menu without a hotkey. Pure apart from the
/// two callbacks, so the rule is tested without the OS.
fn rebind(
    old: Vec<Binding>,
    bindings: &[HotkeyBinding],
    mut register: impl FnMut(Chord) -> Result<i32, RegError>,
    mut unregister: impl FnMut(i32),
) -> (Vec<Binding>, Vec<BindingFailure>) {
    let mut old = old;
    let mut failures = Vec::new();
    let mut failed_menus: Vec<MenuId> = Vec::new();
    let mut next: Vec<Binding> = Vec::new();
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
            Ok(id) => next.push(Binding {
                kind: BindingKind::Reg(id),
                menu: b.menu.clone(),
                chord,
            }),
            Err(RegError::AlreadyRegistered) => {
                if is_os_protected_chord(chord) {
                    fail(format!(
                        "`{}` cannot override Windows security shortcut",
                        b.hotkey
                    ));
                } else {
                    next.push(Binding {
                        kind: BindingKind::Hook,
                        menu: b.menu.clone(),
                        chord,
                    });
                }
            }
            Err(RegError::Other(why)) => fail(format!("`{}` {why}", b.hotkey)),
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
        if let BindingKind::Reg(id) = gone.kind {
            unregister(id);
        }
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
        let now = self.shared.clock.now();
        if let Some(h) = &mut self.held
            && let Some(released) = look(&mut h.seen, chord_held(h.chord), now)
        {
            let menu = h.menu.clone();
            self.held = None;
            self.emit(menu, HotkeyEdge::Released, released);
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        for b in self.bindings.drain(..) {
            if let BindingKind::Reg(id) = b.kind {
                // SAFETY: unregisters an id this thread registered.
                unsafe { UnregisterHotKey(self.hwnd, id) };
            }
        }
        let _ = self.keys.set_fallback_hotkeys(Vec::new());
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
    pub fn new(shared: &Arc<Shared>, keys: Arc<WinKeyCapture>) -> PlatformResult<Self> {
        let sink = Arc::new(SinkCell::default());
        let st = Arc::clone(shared);
        let sk = Arc::clone(&sink);
        let thread = LoopThread::spawn("haven-hotkeys", Arc::clone(&sink), shared.clock(), move || {
            State {
                hwnd: std::ptr::null_mut(),
                bindings: Vec::new(),
                next_id: 1,
                held: None,
                sink: sk,
                shared: st,
                keys,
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

    #[test]
    fn the_release_is_dated_to_the_last_look_that_saw_the_chord_held() {
        let mut seen = Stamp(100);
        assert_eq!(look(&mut seen, false, Stamp(900)), Some(Stamp(100)), "never seen held");
        assert_eq!(look(&mut seen, true, Stamp(104)), None);
        assert_eq!(look(&mut seen, true, Stamp(180)), None);
        assert_eq!(look(&mut seen, false, Stamp(700)), Some(Stamp(180)));
    }

    fn binding(menu: &str, hotkey: &str) -> HotkeyBinding {
        HotkeyBinding {
            menu: menu.into(),
            hotkey: hotkey.parse().unwrap(),
        }
    }

    fn reg(id: i32, menu: &str, hotkey: &str) -> Binding {
        Binding {
            kind: BindingKind::Reg(id),
            menu: menu.into(),
            chord: hotkey_chord(&hotkey.parse().unwrap()).unwrap(),
        }
    }

    fn hook_binding(menu: &str, hotkey: &str) -> Binding {
        Binding {
            kind: BindingKind::Hook,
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
        assert_eq!(regs[0].kind, BindingKind::Reg(2));
        assert_eq!(freed, vec![1]);
    }

    #[test]
    fn a_failing_new_combination_keeps_the_old_binding() {
        let mut freed = Vec::new();
        let (regs, failures) = rebind(
            vec![reg(1, "main", "Ctrl+Alt+Space")],
            &[binding("main", "Ctrl+Alt+F9")],
            |_| Err(RegError::Other("failed".to_owned())),
            |id| freed.push(id),
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].menu, MenuId::from("main"));
        assert!(failures[0].reason.contains("failed"));
        assert_eq!(regs.len(), 1, "the old binding survives");
        assert_eq!(regs[0].kind, BindingKind::Reg(1));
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
        assert_eq!(regs[0].kind, BindingKind::Reg(1));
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

    #[test]
    fn error_1409_routes_to_hook_fallback() {
        let (bindings, failures) = rebind(
            Vec::new(),
            &[binding("main", "Win+D")],
            |_| Err(RegError::AlreadyRegistered),
            |_| panic!("must not unregister"),
        );
        assert_eq!(failures, Vec::new());
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].menu, MenuId::from("main"));
        assert_eq!(bindings[0].kind, BindingKind::Hook);
    }

    #[test]
    fn os_protected_shortcuts_fail_on_1409_and_preserve_old_binding() {
        for shortcut in ["Win+L", "Ctrl+Alt+Delete"] {
            let mut freed = Vec::new();
            let (bindings, failures) = rebind(
                vec![reg(5, "main", "Ctrl+Alt+Space")],
                &[binding("main", shortcut)],
                |_| Err(RegError::AlreadyRegistered),
                |id| freed.push(id),
            );
            assert_eq!(failures.len(), 1, "{shortcut}");
            assert!(
                failures[0]
                    .reason
                    .contains("cannot override Windows security shortcut"),
                "{shortcut}: {:?}",
                failures[0]
            );
            assert_eq!(bindings.len(), 1);
            assert_eq!(bindings[0].kind, BindingKind::Reg(5));
            assert_eq!(freed, Vec::new());
        }
    }

    #[test]
    fn other_error_preserves_old_hook_binding_on_reload() {
        let (bindings, failures) = rebind(
            vec![hook_binding("main", "Win+D")],
            &[binding("main", "Ctrl+Alt+F9")],
            |_| Err(RegError::Other("unexpected error".to_owned())),
            |_| panic!("must not unregister hook binding"),
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].kind, BindingKind::Hook);
        assert_eq!(
            bindings[0].chord,
            hotkey_chord(&"Win+D".parse().unwrap()).unwrap()
        );
    }

    #[test]
    fn unchanged_hook_binding_is_not_re_registered() {
        let (bindings, failures) = rebind(
            vec![hook_binding("main", "Win+D")],
            &[binding("main", "Win+D")],
            |_| panic!("must not register"),
            |_| panic!("must not unregister"),
        );
        assert_eq!(failures, Vec::new());
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].kind, BindingKind::Hook);
    }

    #[test]
    fn removing_a_hook_menu_removes_it_from_hook_list() {
        let (bindings, failures) = rebind(
            vec![hook_binding("a", "Win+D"), hook_binding("b", "Win+E")],
            &[binding("a", "Win+D")],
            |_| panic!("must not register"),
            |_| panic!("must not unregister hook binding"),
        );
        assert_eq!(failures, Vec::new());
        let hooks: Vec<_> = bindings
            .iter()
            .filter(|b| b.kind == BindingKind::Hook)
            .map(|b| b.menu.clone())
            .collect();
        assert_eq!(hooks, vec![MenuId::from("a")]);
    }
}

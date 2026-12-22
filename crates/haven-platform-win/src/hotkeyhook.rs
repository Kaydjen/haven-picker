//! Pure OS-free hotkey matcher state machine for `WH_KEYBOARD_LL`.
//!
//! Tracks left/right modifier state, swallowed main virtual keys, and the currently held hotkey
//! without heap allocations, locks, or OS calls on the hot `process` path.

use haven_api::{HotkeyEdge, MenuId};

use crate::hookcore::RawKey;
use crate::keymap::{
    Chord, ChordMods, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
    VK_RWIN, is_modifier_vk,
};

const MOD_LCTRL: u8 = 1 << 0;
const MOD_RCTRL: u8 = 1 << 1;
const MOD_LALT: u8 = 1 << 2;
const MOD_RALT: u8 = 1 << 3;
const MOD_LSHIFT: u8 = 1 << 4;
const MOD_RSHIFT: u8 = 1 << 5;
const MOD_LWIN: u8 = 1 << 6;
const MOD_RWIN: u8 = 1 << 7;

const PASS: MatchOutcome = MatchOutcome {
    swallow: false,
    event: None,
    mask_menu: false,
};

/// Result of feeding one hook key event into [`HotkeyMatcher::process`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchOutcome {
    pub swallow: bool,
    pub event: Option<(MenuId, Chord, HotkeyEdge)>,
    pub mask_menu: bool,
}

#[derive(Debug, Clone)]
struct HeldHotkey {
    menu: MenuId,
    chord: Chord,
}

#[derive(Default)]
struct SwallowedVks {
    slots: [u32; 8],
    len: u8,
}

impl SwallowedVks {
    fn contains(&self, vk: u32) -> bool {
        self.slots[..usize::from(self.len)].contains(&vk)
    }

    fn insert(&mut self, vk: u32) {
        let len = usize::from(self.len);
        if !self.contains(vk) && len < self.slots.len() {
            self.slots[len] = vk;
            self.len += 1;
        }
    }

    fn remove(&mut self, vk: u32) -> bool {
        let len = usize::from(self.len);
        let Some(pos) = self.slots[..len].iter().position(|&k| k == vk) else {
            return false;
        };
        let last = len - 1;
        self.slots[pos] = self.slots[last];
        self.len -= 1;
        true
    }

    fn clear(&mut self) {
        self.len = 0;
    }
}

fn mod_bit(vk: u32) -> u8 {
    match vk {
        VK_LCONTROL => MOD_LCTRL,
        VK_RCONTROL => MOD_RCTRL,
        VK_LMENU => MOD_LALT,
        VK_RMENU => MOD_RALT,
        VK_LSHIFT => MOD_LSHIFT,
        VK_RSHIFT => MOD_RSHIFT,
        VK_LWIN => MOD_LWIN,
        VK_RWIN => MOD_RWIN,
        _ => 0,
    }
}

/// Pure state machine that matches configured hotkey chords against `WH_KEYBOARD_LL` events.
#[derive(Default)]
pub struct HotkeyMatcher {
    bindings: Vec<(MenuId, Chord)>,
    mods: u8,
    swallowed: SwallowedVks,
    held: Option<HeldHotkey>,
    /// Swallowed keys not heard from since the hook was installed again.
    unconfirmed: SwallowedVks,
}

impl HotkeyMatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    /// Replaces active bindings. Clears `held` if its `(menu, chord)` is no longer present while
    /// preserving `swallowed` so held keys still have their key-ups swallowed.
    pub fn set_bindings(&mut self, bindings: Vec<(MenuId, Chord)>) {
        if let Some(held) = &self.held {
            let still_present = bindings
                .iter()
                .any(|(menu, chord)| *menu == held.menu && *chord == held.chord);
            if !still_present {
                self.held = None;
            }
        }
        self.bindings = bindings;
    }

    /// Replaces the tracked modifier bitmask from physically down left/right modifier VKs.
    /// Generic modifier codes (`VK_CONTROL`, `VK_MENU`, `VK_SHIFT`) and non-modifier VKs are ignored.
    pub fn seed_modifiers(&mut self, down_vks: &[u32]) {
        let mut mask = 0u8;
        for &vk in down_vks {
            mask |= mod_bit(vk);
        }
        self.mods = mask;
    }

    /// Clears modifier bitmask, swallowed key set, and held hotkey while keeping bindings.
    pub fn reset(&mut self) {
        self.mods = 0;
        self.swallowed.clear();
        self.unconfirmed.clear();
        self.held = None;
    }

    /// The hook was installed again: the modifiers are what is down now. Swallowed keys stay
    /// swallowed, because Windows does not report a key the hook swallowed as down: only its
    /// next repeat or key-up shows that it is still held.
    pub fn reinstalled(&mut self, down_vks: &[u32]) {
        self.seed_modifiers(down_vks);
        self.unconfirmed.clear();
        for &vk in &self.swallowed.slots[..usize::from(self.swallowed.len)] {
            if !down_vks.contains(&vk) {
                self.unconfirmed.insert(vk);
            }
        }
    }

    /// Called once a held key has had the time to repeat: what stayed silent was released
    /// while there was no hook.
    pub fn forget_unconfirmed(&mut self) {
        for &vk in &self.unconfirmed.slots[..usize::from(self.unconfirmed.len)] {
            self.swallowed.remove(vk);
            if self.held.as_ref().is_some_and(|h| h.chord.key == vk) {
                self.held = None;
            }
        }
        self.unconfirmed.clear();
    }

    /// Processes a single raw keyboard event.
    ///
    /// Performs no heap allocations for non-matching events and only clones `MenuId` when a
    /// hotkey press actually matches. If a second hotkey triggers while another is held, the newer
    /// hotkey replaces `held` while previously swallowed main keys remain tracked until key-up.
    pub fn process(&mut self, key: RawKey) -> MatchOutcome {
        if key.own {
            return PASS;
        }
        self.unconfirmed.remove(key.vk);

        let bit = mod_bit(key.vk);
        if bit != 0 {
            if key.down {
                self.mods |= bit;
            } else {
                self.mods &= !bit;
            }
        }

        if !key.down {
            let was_swallowed = self.swallowed.remove(key.vk);
            let swallow = was_swallowed && !is_modifier_vk(key.vk);
            let released = self.held.as_ref().is_some_and(|h| {
                key.vk == h.chord.key
                    || (h.chord.contains_vk(key.vk) && !self.has_all_required_mods(h.chord))
            });
            let event = if released {
                self.held
                    .take()
                    .map(|h| (h.menu, h.chord, HotkeyEdge::Released))
            } else {
                None
            };
            return MatchOutcome {
                swallow,
                event,
                mask_menu: false,
            };
        }

        if is_modifier_vk(key.vk) {
            return PASS;
        }

        if self.swallowed.contains(key.vk) {
            return MatchOutcome {
                swallow: true,
                event: None,
                mask_menu: false,
            };
        }

        let mods = self.current_mods();
        let Some((menu, chord)) = self
            .bindings
            .iter()
            .find(|(_, chord)| chord.key == key.vk && chord.mods == mods)
        else {
            return PASS;
        };

        let chord = *chord;
        self.swallowed.insert(key.vk);
        self.held = Some(HeldHotkey {
            menu: menu.clone(),
            chord,
        });
        MatchOutcome {
            swallow: true,
            event: Some((menu.clone(), chord, HotkeyEdge::Pressed)),
            mask_menu: chord.mods.win || chord.mods.alt,
        }
    }

    fn current_mods(&self) -> ChordMods {
        ChordMods {
            ctrl: self.mods & (MOD_LCTRL | MOD_RCTRL) != 0,
            alt: self.mods & (MOD_LALT | MOD_RALT) != 0,
            shift: self.mods & (MOD_LSHIFT | MOD_RSHIFT) != 0,
            win: self.mods & (MOD_LWIN | MOD_RWIN) != 0,
        }
    }

    fn has_all_required_mods(&self, chord: Chord) -> bool {
        let cur = self.current_mods();
        (!chord.mods.ctrl || cur.ctrl)
            && (!chord.mods.alt || cur.alt)
            && (!chord.mods.shift || cur.shift)
            && (!chord.mods.win || cur.win)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::{VK_CONTROL, VK_MENU, VK_SHIFT, VK_SPACE, hotkey_chord};

    const VK_D: u32 = 0x44;
    const VK_E: u32 = 0x45;
    const VK_F5: u32 = 0x74;
    const VK_F13: u32 = 0x7C;

    fn down(vk: u32) -> RawKey {
        RawKey {
            vk,
            scan: 0,
            down: true,
            own: false,
        }
    }

    fn up(vk: u32) -> RawKey {
        RawKey {
            down: false,
            ..down(vk)
        }
    }

    fn chord(s: &str) -> Chord {
        hotkey_chord(&s.parse().unwrap()).unwrap()
    }

    fn menu(name: &str) -> MenuId {
        MenuId::from(name)
    }

    #[test]
    fn exact_modifier_match_with_either_win_side_and_passes_mismatches() {
        let win_d = chord("Win+D");
        let mut m = HotkeyMatcher::new();
        assert!(m.is_empty());
        m.set_bindings(vec![(menu("main"), win_d)]);
        assert!(!m.is_empty());

        // Bare D passes.
        assert_eq!(m.process(down(VK_D)), PASS);
        assert_eq!(m.process(up(VK_D)), PASS);

        // LWin + D matches.
        assert_eq!(m.process(down(VK_LWIN)), PASS);
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );
        assert_eq!(
            m.process(up(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Released)),
                mask_menu: false,
            }
        );
        assert_eq!(m.process(up(VK_LWIN)), PASS);

        // RWin + D also matches.
        assert_eq!(m.process(down(VK_RWIN)), PASS);
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );
        assert_eq!(
            m.process(up(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Released)),
                mask_menu: false,
            }
        );
        assert_eq!(m.process(up(VK_RWIN)), PASS);

        // Ctrl+Win+D passes (extra modifier).
        assert_eq!(m.process(down(VK_LCONTROL)), PASS);
        assert_eq!(m.process(down(VK_LWIN)), PASS);
        assert_eq!(m.process(down(VK_D)), PASS);
        assert_eq!(m.process(up(VK_D)), PASS);
        assert_eq!(m.process(up(VK_LWIN)), PASS);
        assert_eq!(m.process(up(VK_LCONTROL)), PASS);

        // Win+Shift+D passes (extra modifier).
        assert_eq!(m.process(down(VK_LWIN)), PASS);
        assert_eq!(m.process(down(VK_LSHIFT)), PASS);
        assert_eq!(m.process(down(VK_D)), PASS);
        assert_eq!(m.process(up(VK_D)), PASS);
        assert_eq!(m.process(up(VK_LSHIFT)), PASS);
        assert_eq!(m.process(up(VK_LWIN)), PASS);
    }

    #[test]
    fn a_held_hotkey_stays_swallowed_when_the_hook_is_installed_again() {
        let win_d = chord("Win+D");
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("main"), win_d)]);
        m.process(down(VK_LWIN));
        assert!(m.process(down(VK_D)).event.is_some());

        // Windows reports Win as down, not the swallowed D.
        m.reinstalled(&[VK_LWIN]);
        let repeat = m.process(down(VK_D));
        assert!(repeat.swallow, "must not leak to Windows");
        assert_eq!(repeat.event, None, "must not fire again");
        m.forget_unconfirmed();
        assert!(m.process(down(VK_D)).event.is_none(), "heard from, so still held");
        let released = m.process(up(VK_D));
        assert!(released.swallow);
        assert!(matches!(released.event, Some((_, _, HotkeyEdge::Released))));
    }

    #[test]
    fn a_hotkey_released_while_there_was_no_hook_is_forgotten() {
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("main"), chord("Win+D"))]);
        m.process(down(VK_LWIN));
        m.process(down(VK_D));

        m.reinstalled(&[]);
        m.forget_unconfirmed();
        m.process(down(VK_LWIN));
        assert!(m.process(down(VK_D)).event.is_some(), "a new press fires");
    }

    #[test]
    fn down_repeat_up_swallowing_and_modifiers_never_swallowed() {
        let win_d = chord("Win+D");
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("main"), win_d)]);

        // Modifier down is never swallowed.
        assert_eq!(m.process(down(VK_LWIN)), PASS);
        assert_eq!(m.process(down(VK_LWIN)), PASS);

        // Matched main key down is swallowed and emits Pressed.
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );

        // Auto-repeat down of matched main key is swallowed with no event or menu mask.
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: None,
                mask_menu: false,
            }
        );

        // Key-up of matched main key is swallowed and emits Released.
        assert_eq!(
            m.process(up(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Released)),
                mask_menu: false,
            }
        );

        // Modifier key-up is never swallowed.
        assert_eq!(m.process(up(VK_LWIN)), PASS);
    }

    #[test]
    fn win_released_before_main_key_keeps_main_repeats_and_up_swallowed() {
        let win_d = chord("Win+D");
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("main"), win_d)]);

        assert_eq!(m.process(down(VK_LWIN)), PASS);
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );

        // Releasing Win emits Released, does not swallow Win, and keeps D swallowed.
        assert_eq!(
            m.process(up(VK_LWIN)),
            MatchOutcome {
                swallow: false,
                event: Some((menu("main"), win_d, HotkeyEdge::Released)),
                mask_menu: false,
            }
        );

        // D auto-repeats after Win release are still swallowed with no event.
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: None,
                mask_menu: false,
            }
        );

        // D up is swallowed with no duplicate Released event.
        assert_eq!(
            m.process(up(VK_D)),
            MatchOutcome {
                swallow: true,
                event: None,
                mask_menu: false,
            }
        );

        // Subsequent bare D press passes normally.
        assert_eq!(m.process(down(VK_D)), PASS);
        assert_eq!(m.process(up(VK_D)), PASS);
    }

    #[test]
    fn main_key_released_before_win_emits_released_and_swallows_up() {
        let win_d = chord("Win+D");
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("main"), win_d)]);

        m.process(down(VK_LWIN));
        m.process(down(VK_D));

        assert_eq!(
            m.process(up(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Released)),
                mask_menu: false,
            }
        );
        assert_eq!(m.process(up(VK_LWIN)), PASS);
    }

    #[test]
    fn both_win_keys_held_delays_release_until_second_is_released() {
        let win_d = chord("Win+D");
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("main"), win_d)]);

        m.process(down(VK_LWIN));
        m.process(down(VK_RWIN));
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );

        // Releasing LWin while RWin is still down keeps hotkey held.
        assert_eq!(m.process(up(VK_LWIN)), PASS);

        // Releasing RWin emits Released.
        assert_eq!(
            m.process(up(VK_RWIN)),
            MatchOutcome {
                swallow: false,
                event: Some((menu("main"), win_d, HotkeyEdge::Released)),
                mask_menu: false,
            }
        );

        // D up still swallowed cleanly.
        assert_eq!(
            m.process(up(VK_D)),
            MatchOutcome {
                swallow: true,
                event: None,
                mask_menu: false,
            }
        );
    }

    #[test]
    fn mask_menu_only_for_win_or_alt_chords() {
        let win_d = chord("Win+D");
        let alt_d = chord("Alt+D");
        let ctrl_space = chord("Ctrl+Space");
        let shift_f5 = chord("Shift+F5");
        let f13 = chord("F13");

        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![
            (menu("m_win"), win_d),
            (menu("m_alt"), alt_d),
            (menu("m_ctrl"), ctrl_space),
            (menu("m_shift"), shift_f5),
            (menu("m_f13"), f13),
        ]);

        // Win+D -> mask_menu: true
        m.process(down(VK_LWIN));
        assert!(m.process(down(VK_D)).mask_menu);
        m.process(up(VK_D));
        m.process(up(VK_LWIN));

        // Alt+D -> mask_menu: true
        m.process(down(VK_LMENU));
        assert!(m.process(down(VK_D)).mask_menu);
        m.process(up(VK_D));
        m.process(up(VK_LMENU));

        // Ctrl+Space -> mask_menu: false
        m.process(down(VK_RCONTROL));
        let o = m.process(down(VK_SPACE));
        assert_eq!(
            o,
            MatchOutcome {
                swallow: true,
                event: Some((menu("m_ctrl"), ctrl_space, HotkeyEdge::Pressed)),
                mask_menu: false,
            }
        );
        m.process(up(VK_SPACE));
        m.process(up(VK_RCONTROL));

        // Shift+F5 -> mask_menu: false
        m.process(down(VK_RSHIFT));
        let o = m.process(down(VK_F5));
        assert_eq!(
            o,
            MatchOutcome {
                swallow: true,
                event: Some((menu("m_shift"), shift_f5, HotkeyEdge::Pressed)),
                mask_menu: false,
            }
        );
        m.process(up(VK_F5));
        m.process(up(VK_RSHIFT));

        // F13 -> mask_menu: false
        let o = m.process(down(VK_F13));
        assert_eq!(
            o,
            MatchOutcome {
                swallow: true,
                event: Some((menu("m_f13"), f13, HotkeyEdge::Pressed)),
                mask_menu: false,
            }
        );
        m.process(up(VK_F13));
    }

    #[test]
    fn seed_modifiers_sets_left_right_bits_and_ignores_generic_and_non_mods() {
        let ctrl_alt_d = chord("Ctrl+Alt+D");
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("main"), ctrl_alt_d)]);

        // Generic modifiers and non-modifiers are ignored.
        m.seed_modifiers(&[VK_CONTROL, VK_MENU, VK_SHIFT, VK_D]);
        assert_eq!(m.process(down(VK_D)), PASS);
        m.process(up(VK_D));

        // Left/right specific modifiers are honored and replace prior mask.
        m.seed_modifiers(&[VK_LCONTROL, VK_RMENU]);
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), ctrl_alt_d, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );
        m.process(up(VK_D));

        // Replacing with empty slice clears modifiers.
        m.seed_modifiers(&[]);
        assert_eq!(m.process(down(VK_D)), PASS);
    }

    #[test]
    fn own_injected_keys_are_ignored_without_mutating_state() {
        let win_d = chord("Win+D");
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("main"), win_d)]);

        let own_win = RawKey {
            own: true,
            ..down(VK_LWIN)
        };
        let own_d = RawKey {
            own: true,
            ..down(VK_D)
        };
        assert_eq!(m.process(own_win), PASS);
        assert_eq!(m.process(own_d), PASS);

        // Modifier bitmask was not mutated by own_win, so bare D passes.
        assert_eq!(m.process(down(VK_D)), PASS);
        assert_eq!(m.process(up(VK_D)), PASS);

        // Real match in progress: own key-up of D does not clear swallowed or emit Released.
        m.process(down(VK_LWIN));
        m.process(down(VK_D));
        let own_d_up = RawKey {
            own: true,
            ..up(VK_D)
        };
        assert_eq!(m.process(own_d_up), PASS);

        // Real D up still swallows and emits Released.
        assert_eq!(
            m.process(up(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Released)),
                mask_menu: false,
            }
        );
        m.process(up(VK_LWIN));
    }

    #[test]
    fn reset_clears_state_while_preserving_bindings() {
        let win_d = chord("Win+D");
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("main"), win_d)]);

        m.process(down(VK_LWIN));
        m.process(down(VK_D));
        m.reset();

        assert!(!m.is_empty());
        // Swallowed set and modifier bitmask were cleared, so D up and bare D down pass.
        assert_eq!(m.process(up(VK_D)), PASS);
        assert_eq!(m.process(down(VK_D)), PASS);
        assert_eq!(m.process(up(VK_D)), PASS);

        // Bindings still work after reset.
        m.process(down(VK_LWIN));
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );
    }

    #[test]
    fn set_bindings_clears_held_when_removed_but_keeps_swallowed_until_up() {
        let win_d = chord("Win+D");
        let win_e = chord("Win+E");
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("main"), win_d)]);

        m.process(down(VK_LWIN));
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("main"), win_d, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );

        // Removing Win+D clears held, keeps D in swallowed.
        m.set_bindings(vec![(menu("other"), win_e)]);

        // Auto-repeat of D is still swallowed.
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: None,
                mask_menu: false,
            }
        );
        // Key-up of D is still swallowed, with no Released event because held was cleared.
        assert_eq!(
            m.process(up(VK_D)),
            MatchOutcome {
                swallow: true,
                event: None,
                mask_menu: false,
            }
        );

        // Win+E matches immediately because LWin is still tracked as down.
        assert_eq!(
            m.process(down(VK_E)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("other"), win_e, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );

        // Updating bindings while keeping Win+E preserves held so release still fires.
        m.set_bindings(vec![(menu("other"), win_e), (menu("main"), win_d)]);
        assert_eq!(
            m.process(up(VK_E)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("other"), win_e, HotkeyEdge::Released)),
                mask_menu: false,
            }
        );
    }

    #[test]
    fn multiple_simultaneous_fallback_bindings_work_independently() {
        let win_d = chord("Win+D");
        let alt_space = chord("Alt+Space");
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("m1"), win_d), (menu("m2"), alt_space)]);

        m.process(down(VK_LWIN));
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("m1"), win_d, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );
        assert_eq!(
            m.process(up(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("m1"), win_d, HotkeyEdge::Released)),
                mask_menu: false,
            }
        );
        m.process(up(VK_LWIN));

        m.process(down(VK_LMENU));
        assert_eq!(
            m.process(down(VK_SPACE)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("m2"), alt_space, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );
        assert_eq!(
            m.process(up(VK_SPACE)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("m2"), alt_space, HotkeyEdge::Released)),
                mask_menu: false,
            }
        );
        m.process(up(VK_LMENU));
    }

    #[test]
    fn overlapping_matched_keys_keep_both_swallowed_until_release() {
        let win_d = chord("Win+D");
        let win_e = chord("Win+E");
        let mut m = HotkeyMatcher::new();
        m.set_bindings(vec![(menu("m1"), win_d), (menu("m2"), win_e)]);

        m.process(down(VK_LWIN));
        assert_eq!(
            m.process(down(VK_D)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("m1"), win_d, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );
        assert_eq!(
            m.process(down(VK_E)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("m2"), win_e, HotkeyEdge::Pressed)),
                mask_menu: true,
            }
        );

        // D up is still swallowed even though held moved to Win+E.
        assert_eq!(
            m.process(up(VK_D)),
            MatchOutcome {
                swallow: true,
                event: None,
                mask_menu: false,
            }
        );
        // E up is swallowed and emits Released for Win+E.
        assert_eq!(
            m.process(up(VK_E)),
            MatchOutcome {
                swallow: true,
                event: Some((menu("m2"), win_e, HotkeyEdge::Released)),
                mask_menu: false,
            }
        );
    }
}

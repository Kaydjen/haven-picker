//! The logic of the keyboard hook without the OS: classify a key event, ask the filter, keep the
//! swallow bookkeeping and build the event for the core. The hook callback feeds it real events;
//! the tests feed it fake ones.

use haven_api::{
    FilterMode, Key, KeyCode, KeyEvent, KeyFilter, KeyName, KeyProbe, Mods, Stamp, SwallowTracker,
    Verdict,
};

use crate::keymap::{
    VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU,
    VK_RSHIFT, VK_RWIN, VK_SHIFT, classify_vk, is_modifier_vk,
};

/// One keyboard event as the hook sees it.
#[derive(Debug, Clone, Copy)]
pub struct RawKey {
    pub vk: u32,
    pub scan: u32,
    pub down: bool,
    /// Injected by us (tagged `dwExtraInfo`): not part of the user's typing.
    pub own: bool,
}

/// What the hook callback needs from the outside world.
pub trait HookEnv {
    fn in_chord(&self, vk: u32, mods: Mods) -> bool;
    /// Text of a key with the foreground layout, `None` for dead keys and control characters.
    fn translate(&self, vk: u32, scan: u32, mods: Mods) -> Option<String>;
    fn now(&self) -> Stamp;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub verdict: Verdict,
    pub event: Option<KeyEvent>,
}

const PASS: Outcome = Outcome {
    verdict: Verdict::Pass,
    event: None,
};

pub struct HookCore {
    filter: KeyFilter,
    tracker: SwallowTracker,
    /// Keys physically down right now, as far as the hook has seen.
    pressed: Vec<u32>,
    /// Keys that were already down when the hook was armed (pass entirely until released).
    down_at_arm: Vec<u32>,
    /// A Ctrl or Win key went down on its own and nothing else was pressed since (a possible
    /// tap).
    tap: Option<u32>,
}

fn mods_of(pressed: &[u32]) -> Mods {
    let any = |set: &[u32]| pressed.iter().any(|k| set.contains(k));
    Mods {
        shift: any(&[VK_SHIFT, VK_LSHIFT, VK_RSHIFT]),
        ctrl: any(&[VK_CONTROL, VK_LCONTROL, VK_RCONTROL]),
        alt: any(&[VK_MENU, VK_LMENU, VK_RMENU]),
        win: any(&[VK_LWIN, VK_RWIN]),
    }
}

/// The generic Shift/Ctrl/Alt codes (0x10-0x12): `GetAsyncKeyState` reports them, the hook never
/// sees their key-ups (it only gets the left/right codes), so they must not be tracked.
pub fn is_generic_modifier(vk: u32) -> bool {
    matches!(vk, VK_SHIFT | VK_CONTROL | VK_MENU)
}

impl HookCore {
    pub fn new(filter: KeyFilter, held_at_arm: Vec<u32>) -> Self {
        let held_at_arm: Vec<u32> = held_at_arm
            .into_iter()
            .filter(|vk| !is_generic_modifier(*vk))
            .collect();
        Self {
            filter,
            tracker: SwallowTracker::new(),
            pressed: held_at_arm.clone(),
            down_at_arm: held_at_arm,
            tap: None,
        }
    }

    pub fn process(&mut self, mode: FilterMode, key: RawKey, env: &dyn HookEnv) -> Outcome {
        if key.own {
            return PASS;
        }
        let vk = key.vk;
        if !key.down {
            let was_tap = self.tap == Some(vk);
            if was_tap {
                self.tap = None;
            }
            self.pressed.retain(|k| *k != vk);
            if let Some(i) = self.down_at_arm.iter().position(|k| *k == vk) {
                self.down_at_arm.swap_remove(i);
                return PASS;
            }
            if was_tap && mode != FilterMode::Off {
                // A Win tap counts also under a Win hotkey: the Win held at arm never gets
                // here. A Ctrl that is part of the menu chord is not a tap.
                let tap = if matches!(vk, VK_LWIN | VK_RWIN) {
                    Some(Key::WinTap)
                } else {
                    (!env.in_chord(vk, Mods::default())).then_some(Key::CtrlTap)
                };
                if let Some(key) = tap {
                    return Outcome {
                        verdict: self.tracker.on_up(vk),
                        event: Some(KeyEvent {
                            key,
                            at: env.now(),
                            repeat: false,
                            shift: false,
                        }),
                    };
                }
            }
            return Outcome {
                verdict: self.tracker.on_up(vk),
                event: None,
            };
        }
        let repeat = self.pressed.contains(&vk);
        let first_key = self.pressed.is_empty();
        if !repeat {
            self.pressed.push(vk);
        }
        // Only a lone Ctrl or Win press can become a tap; any other key down spoils it.
        if matches!(vk, VK_LCONTROL | VK_RCONTROL | VK_LWIN | VK_RWIN)
            && first_key
            && !self.down_at_arm.contains(&vk)
        {
            self.tap = Some(vk);
        } else if !repeat {
            self.tap = None;
        }
        if is_modifier_vk(vk) {
            return PASS;
        }
        let mods = mods_of(&self.pressed);
        let mut name = classify_vk(vk);
        if mods.ctrl && (0x41..=0x5A).contains(&vk) {
            name = KeyName::Letter(char::from(vk as u8).to_ascii_lowercase());
        }
        let in_chord = env.in_chord(vk, mods);
        let down_at_arm = self.down_at_arm.contains(&vk);
        let digit = match vk {
            0x30..=0x39 => Some((vk - 0x30) as u8),
            0x60..=0x69 => Some((vk - 0x60) as u8),
            _ => None,
        };
        let probe = KeyProbe {
            name,
            digit,
            mods,
            in_chord,
            down_at_arm,
        };
        let verdict = self.tracker.on_down(vk, mode, &probe, self.filter);
        if mode == FilterMode::Off || in_chord || down_at_arm {
            return Outcome {
                verdict,
                event: None,
            };
        }
        let text = (name == KeyName::Printable && !mods.is_combo())
            .then(|| env.translate(vk, key.scan, mods))
            .flatten();
        let key = match text {
            Some(t) if verdict == Verdict::Swallow => Key::Text(t),
            _ => Key::Code(KeyCode {
                name,
                vk,
                scan: key.scan,
                mods,
                repeat,
            }),
        };
        Outcome {
            verdict,
            event: Some(KeyEvent {
                key,
                at: env.now(),
                repeat,
                shift: mods.shift,
            }),
        }
    }

    /// Keys sampled at arm that are no longer down: their key-up came between the sample and the
    /// hook's installation, so it will never be seen. Without this such a key (a modifier of the
    /// hotkey chord) would count as held for ever.
    pub fn forget_released(&mut self, still_down: &[u32]) {
        self.pressed.retain(|k| still_down.contains(k));
        self.down_at_arm.retain(|k| still_down.contains(k));
    }

    /// Forgets swallowed keys (after a re-install the old key-ups may never arrive).
    pub fn reset_swallowed(&mut self) {
        self.tracker.clear();
    }

    /// Number of keys believed down.
    pub fn pressed_count(&self) -> usize {
        self.pressed.len()
    }
}

/// The hook is probably gone: keys are physically down, yet it saw nothing for a while.
pub fn hook_seems_dead(any_key_down: bool, ms_since_last_event: u64, ms_since_armed: u64) -> bool {
    any_key_down && ms_since_last_event > 1000 && ms_since_armed > 1000
}

#[cfg(test)]
mod tests {
    use super::*;
    use haven_api::filter_key;

    struct Env {
        chord: crate::keymap::Chord,
        mod_vks: Vec<u32>,
    }

    impl HookEnv for Env {
        fn in_chord(&self, vk: u32, mods: Mods) -> bool {
            if is_modifier_vk(vk) {
                self.mod_vks.contains(&vk)
            } else {
                vk == self.chord.key
                    && mods.ctrl == self.chord.mods.ctrl
                    && mods.alt == self.chord.mods.alt
                    && mods.shift == self.chord.mods.shift
                    && mods.win == self.chord.mods.win
            }
        }
        fn translate(&self, vk: u32, _scan: u32, mods: Mods) -> Option<String> {
            let c = char::from_u32(vk)?.to_ascii_lowercase();
            Some(if mods.shift {
                c.to_ascii_uppercase().to_string()
            } else {
                c.to_string()
            })
        }
        fn now(&self) -> Stamp {
            Stamp(7)
        }
    }

    const STICKY: FilterMode = FilterMode::Sticky { can_pop: false };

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

    fn core(held: Vec<u32>) -> (HookCore, Env) {
        (
            HookCore::new(filter_key, held),
            Env {
                chord: crate::keymap::Chord {
                    key: 0x7A,
                    mods: crate::keymap::ChordMods {
                        ctrl: true,
                        ..crate::keymap::ChordMods::default()
                    },
                },
                mod_vks: vec![VK_LCONTROL],
            },
        )
    }

    #[test]
    fn printable_is_swallowed_as_text_and_its_up_too() {
        let (mut c, e) = core(vec![]);
        let o = c.process(STICKY, down(0x41), &e);
        assert_eq!(o.verdict, Verdict::Swallow);
        assert_eq!(
            o.event,
            Some(KeyEvent {
                key: Key::Text("a".into()),
                at: Stamp(7),
                repeat: false,
                shift: false,
            })
        );
        // the mode went off meanwhile: repeat and up of the swallowed key still swallowed
        let o = c.process(FilterMode::Off, down(0x41), &e);
        assert_eq!(o.verdict, Verdict::Swallow);
        assert_eq!(c.process(FilterMode::Off, up(0x41), &e).verdict, Verdict::Swallow);
        assert_eq!(c.process(FilterMode::Off, up(0x41), &e).verdict, Verdict::Pass);
    }

    #[test]
    fn shift_is_tracked_for_text() {
        let (mut c, e) = core(vec![]);
        assert_eq!(c.process(STICKY, down(VK_LSHIFT), &e), PASS);
        let o = c.process(STICKY, down(0x41), &e);
        assert_eq!(o.event.unwrap().key, Key::Text("A".into()));
    }

    #[test]
    fn text_tells_repeat_and_shift() {
        let (mut c, e) = core(vec![]);
        let flags = |o: Outcome| o.event.map(|ev| (ev.repeat, ev.shift));
        assert_eq!(flags(c.process(STICKY, down(0x20), &e)), Some((false, false)));
        assert_eq!(flags(c.process(STICKY, down(0x20), &e)), Some((true, false)));
        c.process(STICKY, up(0x20), &e);
        c.process(STICKY, down(VK_LSHIFT), &e);
        assert_eq!(flags(c.process(STICKY, down(0x20), &e)), Some((false, true)));
        assert_eq!(flags(c.process(STICKY, down(0x20), &e)), Some((true, true)));
    }

    #[test]
    fn keys_down_at_arm_pass_entirely_including_their_up() {
        let (mut c, e) = core(vec![0x1B]);
        let o = c.process(STICKY, down(0x1B), &e);
        assert_eq!(o, Outcome { verdict: Verdict::Pass, event: None });
        assert_eq!(c.process(STICKY, up(0x1B), &e).verdict, Verdict::Pass);
        // pressed again after the release: Esc is swallowed now
        assert_eq!(c.process(STICKY, down(0x1B), &e).verdict, Verdict::Swallow);
    }

    #[test]
    fn chord_keys_pass_without_an_event() {
        let (mut c, e) = core(vec![]);
        assert_eq!(c.process(STICKY, down(VK_LCONTROL), &e), PASS);
        let o = c.process(STICKY, down(0x7A), &e);
        assert_eq!(o, Outcome { verdict: Verdict::Pass, event: None });
    }

    fn keys(c: &mut HookCore, env: &Env, raw: &[RawKey]) -> Vec<Key> {
        raw.iter()
            .filter_map(|k| {
                let o = c.process(STICKY, *k, env);
                if is_modifier_vk(k.vk) {
                    assert_eq!(o.verdict, Verdict::Pass, "modifiers are never swallowed");
                }
                o.event.map(|e| e.key)
            })
            .collect()
    }

    #[test]
    fn a_lone_win_tap_is_reported_and_passes() {
        let (mut c, env) = core(Vec::new());
        let got = keys(&mut c, &env, &[down(VK_LWIN), down(VK_LWIN), up(VK_LWIN)]);
        assert_eq!(got, vec![Key::WinTap]);
        let got = keys(&mut c, &env, &[down(VK_RWIN), up(VK_RWIN)]);
        assert_eq!(got, vec![Key::WinTap]);
    }

    #[test]
    fn win_held_when_the_menu_opened_is_not_a_tap_but_still_modifies() {
        // Win+D is still down at arm; D repeats are not reported to the hook as held keys.
        let (mut c, env) = core(vec![VK_LWIN]);
        assert_eq!(keys(&mut c, &env, &[up(VK_LWIN)]), Vec::new());

        let (mut c, env) = core(vec![VK_LWIN]);
        let got = keys(&mut c, &env, &[down(0x09), up(0x09), up(VK_LWIN)]);
        assert!(
            matches!(got.as_slice(), [Key::Code(k)] if k.vk == 0x09 && k.mods.win),
            "{got:?}"
        );
    }

    #[test]
    fn win_with_another_key_is_not_a_tap() {
        let (mut c, env) = core(Vec::new());
        let got = keys(
            &mut c,
            &env,
            &[down(VK_LWIN), down(0x20), up(0x20), up(VK_LWIN)],
        );
        assert!(!got.contains(&Key::WinTap), "{got:?}");
        let got = keys(
            &mut c,
            &env,
            &[down(VK_LCONTROL), down(VK_LWIN), up(VK_LWIN), up(VK_LCONTROL)],
        );
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn win_d_active_chord_allows_typing_bare_and_shifted_d_in_search() {
        let mut c = HookCore::new(filter_key, vec![]);
        let e = Env {
            chord: crate::keymap::Chord {
                key: 0x44,
                mods: crate::keymap::ChordMods {
                    win: true,
                    ..crate::keymap::ChordMods::default()
                },
            },
            mod_vks: vec![VK_LWIN, VK_RWIN],
        };
        let bare = c.process(FilterMode::Search, down(0x44), &e);
        assert_eq!(bare.verdict, Verdict::Swallow);
        assert_eq!(bare.event.unwrap().key, Key::Text("d".into()));
        c.process(FilterMode::Search, up(0x44), &e);

        c.process(FilterMode::Search, down(VK_LSHIFT), &e);
        let shifted = c.process(FilterMode::Search, down(0x44), &e);
        assert_eq!(shifted.verdict, Verdict::Swallow);
        assert_eq!(shifted.event.unwrap().key, Key::Text("D".into()));
        c.process(FilterMode::Search, up(0x44), &e);
        c.process(FilterMode::Search, up(VK_LSHIFT), &e);
    }

    #[test]
    fn combos_pass_and_report_the_code() {
        let (mut c, e) = core(vec![]);
        c.process(STICKY, down(VK_LCONTROL), &e);
        let o = c.process(STICKY, down(0x43), &e);
        assert_eq!(o.verdict, Verdict::Pass);
        let Some(KeyEvent { key: Key::Code(code), .. }) = o.event else {
            panic!("no code event");
        };
        assert!(code.mods.ctrl);
        assert_eq!(code.name, KeyName::Letter('c'));
    }

    #[test]
    fn navigation_is_a_code_event_in_search() {
        let (mut c, e) = core(vec![]);
        let o = c.process(FilterMode::Search, down(0x28), &e);
        assert_eq!(o.verdict, Verdict::Swallow);
        let Some(KeyEvent { key: Key::Code(code), .. }) = o.event else {
            panic!("no code event");
        };
        assert_eq!(code.name, KeyName::Down);
        assert!(!code.repeat);
        let o = c.process(FilterMode::Search, down(0x28), &e);
        let Some(KeyEvent { key: Key::Code(code), .. }) = o.event else {
            panic!("no code event");
        };
        assert!(code.repeat);
    }

    #[test]
    fn off_mode_swallows_nothing_and_reports_nothing() {
        let (mut c, e) = core(vec![]);
        let o = c.process(FilterMode::Off, down(0x41), &e);
        assert_eq!(o, Outcome { verdict: Verdict::Pass, event: None });
    }

    #[test]
    fn our_own_injected_input_is_ignored() {
        let (mut c, e) = core(vec![]);
        let k = RawKey {
            own: true,
            ..down(0x41)
        };
        assert_eq!(c.process(STICKY, k, &e), PASS);
        assert_eq!(c.pressed_count(), 0);
    }

    #[test]
    fn generic_modifiers_held_at_arm_do_not_stick() {
        // sampled as generic Ctrl plus the left one; only the left key-up ever arrives
        let (mut c, e) = core(vec![VK_CONTROL, VK_LCONTROL]);
        assert_eq!(c.pressed_count(), 1);
        c.process(STICKY, up(VK_LCONTROL), &e);
        assert_eq!(c.pressed_count(), 0);
        let o = c.process(STICKY, down(0x41), &e);
        assert_eq!(o.verdict, Verdict::Swallow);
        assert_eq!(o.event.unwrap().key, Key::Text("a".into()));
    }

    #[test]
    fn a_key_released_before_the_hook_existed_is_forgotten() {
        // Ctrl was down when the keys were sampled, released before the hook was installed
        let (mut c, e) = core(vec![VK_LCONTROL, 0x7A]);
        c.forget_released(&[0x7A]);
        assert_eq!(c.pressed_count(), 1);
        let o = c.process(STICKY, down(0x41), &e);
        assert_eq!(o.verdict, Verdict::Swallow, "not a combo any more");
        assert_eq!(o.event.unwrap().key, Key::Text("a".into()));
    }

    #[test]
    fn a_lone_ctrl_press_is_a_tap() {
        let (mut c, e) = core(vec![]);
        // the chord is Ctrl+F11, but only while F11 is part of it: here Ctrl is in the chord list
        // so use the right Ctrl, which is not
        assert_eq!(c.process(STICKY, down(VK_RCONTROL), &e), PASS);
        let o = c.process(STICKY, up(VK_RCONTROL), &e);
        assert_eq!(o.event.map(|k| k.key), Some(Key::CtrlTap));
    }

    #[test]
    fn ctrl_with_another_key_is_no_tap() {
        let (mut c, e) = core(vec![]);
        c.process(STICKY, down(VK_RCONTROL), &e);
        c.process(STICKY, down(0x43), &e);
        c.process(STICKY, up(0x43), &e);
        assert_eq!(c.process(STICKY, up(VK_RCONTROL), &e).event, None);
        // another key held first, then Ctrl: no tap either
        c.process(STICKY, down(0x41), &e);
        c.process(STICKY, down(VK_RCONTROL), &e);
        c.process(STICKY, up(VK_RCONTROL), &e);
        assert_eq!(c.process(STICKY, up(0x41), &e).event, None);
    }

    #[test]
    fn a_chord_ctrl_or_a_disarmed_hook_gives_no_tap() {
        let (mut c, e) = core(vec![]);
        c.process(STICKY, down(VK_LCONTROL), &e);
        assert_eq!(c.process(STICKY, up(VK_LCONTROL), &e).event, None);
        c.process(FilterMode::Off, down(VK_RCONTROL), &e);
        assert_eq!(c.process(FilterMode::Off, up(VK_RCONTROL), &e).event, None);
        // Ctrl held from before the arm
        let (mut c, e) = core(vec![VK_RCONTROL]);
        assert_eq!(c.process(STICKY, up(VK_RCONTROL), &e).event, None);
    }

    #[test]
    fn dead_hook_heuristic() {
        assert!(hook_seems_dead(true, 2000, 5000));
        assert!(!hook_seems_dead(false, 2000, 5000));
        assert!(!hook_seems_dead(true, 200, 5000));
        assert!(!hook_seems_dead(true, 2000, 300));
    }
}

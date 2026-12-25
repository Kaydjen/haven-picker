//! What a key press on the grab means: xkb keysym and evdev code in, the core's `Key` out.
//! haven has the keyboard while it listens, so what the filter passes is simply dropped.

use haven_api::{
    FilterMode, Hotkey, Key, KeyCode, KeyEvent, KeyFilter, KeyName, KeyProbe, Mods, Stamp,
    SwallowTracker, Verdict,
};
use smithay_client_toolkit::seat::keyboard::Keysym;

/// Evdev codes of the letter keys by their place on a US keyboard.
const LETTER_ROWS: [(u32, &str); 3] = [(16, "qwertyuiop"), (30, "asdfghjkl"), (44, "zxcvbnm")];
/// Evdev codes of the digit row, `1` to `0`.
const DIGIT_ROW: std::ops::RangeInclusive<u32> = 2..=11;

/// The latin letter of a key: what the active layout puts there if that is latin, else what a
/// US keyboard has in that place, so that Ctrl shortcuts work in any layout.
fn latin_letter(code: u32, keysym: Keysym) -> Option<char> {
    if let Some(c) = keysym.key_char().filter(char::is_ascii_alphabetic) {
        return Some(c.to_ascii_lowercase());
    }
    let non_latin = keysym.key_char().is_some_and(char::is_alphabetic);
    LETTER_ROWS
        .iter()
        .filter(|_| non_latin)
        .find_map(|(first, row)| {
            code.checked_sub(*first)
                .and_then(|i| row.chars().nth(i as usize))
        })
}

fn digit_of(code: u32, keysym: Keysym) -> Option<u8> {
    let raw = keysym.raw();
    if (Keysym::KP_0.raw()..=Keysym::KP_9.raw()).contains(&raw) {
        return Some((raw - Keysym::KP_0.raw()) as u8);
    }
    DIGIT_ROW.contains(&code).then(|| ((code - 1) % 10) as u8)
}

fn function_key(keysym: Keysym) -> Option<u8> {
    let n = keysym.raw().checked_sub(Keysym::F1.raw())?;
    (n < 24).then_some(n as u8 + 1)
}

fn is_ctrl(k: Keysym) -> bool {
    matches!(k, Keysym::Control_L | Keysym::Control_R)
}

fn is_super(k: Keysym) -> bool {
    matches!(k, Keysym::Super_L | Keysym::Super_R)
}

/// The core's name of a key and its Windows virtual-key code, which the core compares.
fn classify(code: u32, keysym: Keysym) -> (KeyName, u32) {
    if keysym.is_modifier_key() {
        return (KeyName::Modifier, 0);
    }
    if let Some(n) = function_key(keysym) {
        return (KeyName::F(n), 0x6F + u32::from(n));
    }
    match keysym {
        Keysym::Escape => (KeyName::Esc, 0x1B),
        Keysym::BackSpace => (KeyName::Backspace, 0x08),
        Keysym::Return | Keysym::KP_Enter => (KeyName::Enter, 0x0D),
        Keysym::Tab | Keysym::ISO_Left_Tab => (KeyName::Tab, 0x09),
        Keysym::Left | Keysym::KP_Left => (KeyName::Left, 0x25),
        Keysym::Up | Keysym::KP_Up => (KeyName::Up, 0x26),
        Keysym::Right | Keysym::KP_Right => (KeyName::Right, 0x27),
        Keysym::Down | Keysym::KP_Down => (KeyName::Down, 0x28),
        Keysym::Delete | Keysym::KP_Delete => (KeyName::Delete, 0x2E),
        Keysym::Home | Keysym::KP_Home => (KeyName::Home, 0x24),
        Keysym::End | Keysym::KP_End => (KeyName::End, 0x23),
        Keysym::Page_Up => (KeyName::Other, 0x21),
        Keysym::Page_Down => (KeyName::Other, 0x22),
        Keysym::Insert => (KeyName::Other, 0x2D),
        Keysym::space => (KeyName::Printable, 0x20),
        _ => {
            if keysym.key_char().is_none_or(char::is_control) {
                (KeyName::Other, 0)
            } else if let Some(c) = latin_letter(code, keysym) {
                (KeyName::Printable, u32::from(c.to_ascii_uppercase()))
            } else if let Some(d) = digit_of(code, keysym) {
                let keypad = !DIGIT_ROW.contains(&code);
                (
                    KeyName::Printable,
                    u32::from(d) + if keypad { 0x60 } else { 0x30 },
                )
            } else {
                (KeyName::Printable, 0)
            }
        }
    }
}

/// Whether a key is the one the hotkey names (the modifiers are compared apart).
fn is_hotkey_key(name: &str, code: u32, keysym: Keysym) -> bool {
    let (key, vk) = classify(code, keysym);
    let named = match name {
        "Esc" => key == KeyName::Esc,
        "Backspace" => key == KeyName::Backspace,
        "Enter" => key == KeyName::Enter,
        "Tab" => key == KeyName::Tab,
        "Up" => key == KeyName::Up,
        "Down" => key == KeyName::Down,
        "Left" => key == KeyName::Left,
        "Right" => key == KeyName::Right,
        "Delete" => key == KeyName::Delete,
        "Home" => key == KeyName::Home,
        "End" => key == KeyName::End,
        "Space" => vk == 0x20,
        "PageUp" => vk == 0x21,
        "PageDown" => vk == 0x22,
        "Insert" => vk == 0x2D,
        "Menu" => keysym == Keysym::Menu,
        "CapsLock" => keysym == Keysym::Caps_Lock,
        "PrintScreen" => keysym == Keysym::Print || keysym == Keysym::Sys_Req,
        "ScrollLock" => keysym == Keysym::Scroll_Lock,
        "Pause" => keysym == Keysym::Pause || keysym == Keysym::Break,
        "NumLock" => keysym == Keysym::Num_Lock,
        "NumpadAdd" => keysym == Keysym::KP_Add,
        "NumpadSub" => keysym == Keysym::KP_Subtract,
        "NumpadMul" => keysym == Keysym::KP_Multiply,
        "NumpadDiv" => keysym == Keysym::KP_Divide,
        "NumpadDecimal" => keysym == Keysym::KP_Decimal,
        _ => false,
    };
    if named {
        return true;
    }
    if let Some(n) = name
        .strip_prefix("Numpad")
        .and_then(|n| n.parse::<u8>().ok())
    {
        return !DIGIT_ROW.contains(&code) && digit_of(code, keysym) == Some(n);
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
        return key == KeyName::F(n);
    }
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_digit() => {
            DIGIT_ROW.contains(&code) && digit_of(code, keysym) == c.to_digit(10).map(|d| d as u8)
        }
        (Some(c), None) if c.is_ascii_alphabetic() => {
            latin_letter(code, keysym) == Some(c.to_ascii_lowercase())
        }
        (Some(c), None) => keysym.key_char() == Some(c),
        _ => false,
    }
}

/// One key going down.
pub(crate) struct Press<'a> {
    pub code: u32,
    pub keysym: Keysym,
    /// What the layout (with compose) makes of it.
    pub text: Option<&'a str>,
    pub mods: Mods,
}

/// What a key means to a pinned field, which has the keyboard as any window does: the rules of
/// the Windows pinned windows.
pub(crate) fn window_key(p: &Press<'_>, repeat: bool) -> Option<Key> {
    let (mut name, vk) = classify(p.code, p.keysym);
    if matches!(name, KeyName::Modifier | KeyName::Other) {
        return None;
    }
    if name == KeyName::Printable {
        match latin_letter(p.code, p.keysym) {
            Some(c) if p.mods.ctrl && !p.mods.alt => name = KeyName::Letter(c),
            _ => {
                if p.mods.win || (p.mods.alt && !p.mods.ctrl) {
                    return None;
                }
                return p
                    .text
                    .filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
                    .map(|t| Key::Text(t.to_owned()));
            }
        }
    }
    Some(Key::Code(KeyCode {
        name,
        vk,
        scan: p.code,
        mods: p.mods,
        repeat,
    }))
}

#[derive(Default)]
pub(crate) struct Keyboard {
    armed: Option<(KeyFilter, FilterMode)>,
    tracker: SwallowTracker,
    /// Keys physically down, by evdev code.
    pressed: Vec<u32>,
    down_at_arm: Vec<u32>,
    /// A Ctrl or Super key went down alone and nothing else since.
    tap: Option<u32>,
    chord: Option<Hotkey>,
}

impl Keyboard {
    pub fn arm(&mut self, filter: KeyFilter, mode: FilterMode) {
        self.armed = Some((filter, mode));
        self.down_at_arm.clone_from(&self.pressed);
        self.tracker.clear();
        self.tap = None;
    }

    pub fn set_mode(&mut self, mode: FilterMode) {
        if let Some(armed) = &mut self.armed {
            armed.1 = mode;
        }
    }

    pub fn disarm(&mut self) {
        self.armed = None;
    }

    pub fn mode(&self) -> FilterMode {
        self.armed.map_or(FilterMode::Off, |a| a.1)
    }

    /// The hotkey that opened the menu: its own keys are no input for it.
    pub fn set_chord(&mut self, chord: Option<Hotkey>) {
        self.chord = chord;
    }

    /// The keyboard came to the grab with these keys already down.
    pub fn enter(&mut self, held: &[u32]) {
        self.pressed = held.to_vec();
        self.down_at_arm = held.to_vec();
        self.tap = None;
    }

    /// The keyboard left: no key-up of what is held will be seen.
    pub fn leave(&mut self) {
        self.pressed.clear();
        self.down_at_arm.clear();
        self.tracker.clear();
        self.tap = None;
    }

    /// A key going down as the core hears of it, with what the key alone does not tell.
    pub fn event(&mut self, p: &Press<'_>, at: Stamp) -> Option<KeyEvent> {
        let repeat = self.pressed.contains(&p.code);
        let shift = p.mods.shift;
        self.down(p).map(|key| KeyEvent {
            key,
            at,
            repeat,
            shift,
        })
    }

    fn down(&mut self, p: &Press<'_>) -> Option<Key> {
        let repeat = self.pressed.contains(&p.code);
        let first = self.pressed.is_empty();
        if !repeat {
            self.pressed.push(p.code);
        }
        if (is_ctrl(p.keysym) || is_super(p.keysym)) && first {
            self.tap = Some(p.code);
        } else if !repeat {
            self.tap = None;
        }
        let (filter, mode) = self.armed?;
        let (mut name, vk) = classify(p.code, p.keysym);
        if name == KeyName::Modifier {
            return None;
        }
        if p.mods.ctrl
            && let Some(c) = latin_letter(p.code, p.keysym)
        {
            name = KeyName::Letter(c);
        }
        let in_chord = self.chord.as_ref().is_some_and(|h| {
            is_hotkey_key(&h.key, p.code, p.keysym)
                && (h.ctrl, h.alt, h.shift, h.win)
                    == (p.mods.ctrl, p.mods.alt, p.mods.shift, p.mods.win)
        });
        let probe = KeyProbe {
            name,
            digit: digit_of(p.code, p.keysym),
            mods: p.mods,
            in_chord,
            down_at_arm: self.down_at_arm.contains(&p.code),
        };
        if self.tracker.on_down(p.code, mode, &probe, filter) == Verdict::Pass {
            return None;
        }
        if name == KeyName::Printable && !p.mods.is_combo() {
            return p
                .text
                .filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
                .map(|t| Key::Text(t.to_owned()));
        }
        Some(Key::Code(KeyCode {
            name,
            vk,
            scan: p.code,
            mods: p.mods,
            repeat,
        }))
    }

    pub fn up(&mut self, code: u32, keysym: Keysym) -> Option<Key> {
        let was_tap = self.tap == Some(code);
        if was_tap {
            self.tap = None;
        }
        self.pressed.retain(|k| *k != code);
        self.tracker.on_up(code);
        if let Some(i) = self.down_at_arm.iter().position(|k| *k == code) {
            self.down_at_arm.swap_remove(i);
            return None;
        }
        if !was_tap || self.mode() == FilterMode::Off {
            return None;
        }
        if is_super(keysym) {
            return Some(Key::WinTap);
        }
        // A Ctrl that is part of the menu's hotkey is not a tap.
        (!self.chord.as_ref().is_some_and(|h| h.ctrl)).then_some(Key::CtrlTap)
    }
}

#[cfg(test)]
mod tests {
    use haven_api::filter_key;

    use super::*;

    const STICKY: FilterMode = FilterMode::Sticky { can_pop: false };
    const CTRL: Mods = Mods {
        shift: false,
        ctrl: true,
        alt: false,
        win: false,
    };

    fn press(code: u32, keysym: Keysym, text: Option<&str>, mods: Mods) -> Press<'_> {
        Press {
            code,
            keysym,
            text,
            mods,
        }
    }

    fn bare(code: u32, keysym: Keysym) -> Press<'static> {
        press(code, keysym, None, Mods::default())
    }

    fn armed(mode: FilterMode) -> Keyboard {
        let mut k = Keyboard::default();
        k.arm(filter_key, mode);
        k
    }

    #[test]
    fn printable_keys_are_text_in_the_active_layout() {
        let mut k = armed(FilterMode::Search);
        let got = k.down(&press(
            33,
            Keysym::Cyrillic_a,
            Some("\u{430}"),
            Mods::default(),
        ));
        assert_eq!(got, Some(Key::Text("\u{430}".into())));
    }

    #[test]
    fn ctrl_letters_are_latin_in_any_layout() {
        for (code, keysym, letter) in [
            (47, Keysym::Cyrillic_em, 'v'),
            (44, Keysym::Cyrillic_ya, 'z'),
            // German: the key with the US `y` says `z`
            (21, Keysym::z, 'z'),
        ] {
            let mut k = armed(FilterMode::Search);
            let got = k.down(&press(code, keysym, Some("\u{16}"), CTRL));
            assert!(
                matches!(&got, Some(Key::Code(c)) if c.name == KeyName::Letter(letter)),
                "{got:?}"
            );
        }
    }

    #[test]
    fn named_keys_carry_the_codes_the_core_knows() {
        let mut k = armed(FilterMode::Search);
        for (keysym, name, vk) in [
            (Keysym::Escape, KeyName::Esc, 0x1B),
            (Keysym::KP_Enter, KeyName::Enter, 0x0D),
            (Keysym::ISO_Left_Tab, KeyName::Tab, 0x09),
        ] {
            let got = k.down(&bare(1, keysym));
            assert!(
                matches!(&got, Some(Key::Code(c)) if (c.name, c.vk) == (name, vk)),
                "{got:?}"
            );
            k.up(1, keysym);
        }
    }

    #[test]
    fn a_pinned_field_reads_keys_as_a_window_does() {
        let text = press(33, Keysym::Cyrillic_a, Some("\u{430}"), Mods::default());
        assert_eq!(window_key(&text, false), Some(Key::Text("\u{430}".into())));
        let paste = press(47, Keysym::Cyrillic_em, Some("\u{16}"), CTRL);
        assert!(matches!(
            window_key(&paste, false),
            Some(Key::Code(c)) if c.name == KeyName::Letter('v')
        ));
        let tab = bare(15, Keysym::Tab);
        assert!(matches!(
            window_key(&tab, true),
            Some(Key::Code(c)) if c.name == KeyName::Tab && c.repeat
        ));
        assert_eq!(window_key(&bare(29, Keysym::Control_L), false), None);
        assert_eq!(window_key(&bare(104, Keysym::Page_Up), false), None);
    }

    #[test]
    fn text_tells_repeat_and_shift() {
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        let mut k = armed(STICKY);
        let mut flags = |mods| {
            let space = press(57, Keysym::space, Some(" "), mods);
            let ev = k.event(&space, Stamp(1)).expect("an event");
            assert_eq!(ev.key, Key::Text(" ".into()));
            (ev.repeat, ev.shift)
        };
        assert_eq!(flags(Mods::default()), (false, false));
        assert_eq!(flags(Mods::default()), (true, false));
        assert_eq!(flags(shift), (true, true));
        k.up(57, Keysym::space);
        let space = press(57, Keysym::space, Some(" "), shift);
        let ev = k.event(&space, Stamp(1)).expect("an event");
        assert_eq!((ev.repeat, ev.shift), (false, true));
    }

    #[test]
    fn what_the_filter_passes_is_dropped() {
        let mut k = armed(STICKY);
        assert_eq!(k.down(&bare(15, Keysym::Tab)), None);
        assert_eq!(k.down(&bare(63, Keysym::F5)), None);
        let mut off = Keyboard::default();
        assert_eq!(off.down(&bare(1, Keysym::Escape)), None);
    }

    #[test]
    fn keys_down_at_arming_are_ignored_until_released() {
        let mut k = Keyboard::default();
        k.enter(&[1]);
        k.arm(filter_key, STICKY);
        assert_eq!(k.down(&bare(1, Keysym::Escape)), None);
        assert_eq!(k.up(1, Keysym::Escape), None);
        assert!(k.down(&bare(1, Keysym::Escape)).is_some());
    }

    #[test]
    fn the_hotkey_chord_is_no_input() {
        let mut k = armed(FilterMode::Search);
        k.set_chord(Some(Hotkey {
            ctrl: true,
            alt: false,
            shift: false,
            win: false,
            key: "V".into(),
        }));
        assert_eq!(k.down(&press(47, Keysym::Cyrillic_em, None, CTRL)), None);
        k.up(47, Keysym::Cyrillic_em);
        assert_eq!(k.down(&bare(29, Keysym::Control_L)), None);
        assert_eq!(k.up(29, Keysym::Control_L), None);
    }

    #[test]
    fn lone_modifier_taps() {
        let mut k = armed(STICKY);
        k.down(&bare(29, Keysym::Control_L));
        assert_eq!(k.up(29, Keysym::Control_L), Some(Key::CtrlTap));
        k.down(&bare(125, Keysym::Super_L));
        assert_eq!(k.up(125, Keysym::Super_L), Some(Key::WinTap));
        k.down(&bare(29, Keysym::Control_L));
        k.down(&press(47, Keysym::v, None, CTRL));
        assert_eq!(k.up(29, Keysym::Control_L), None);
    }

    #[test]
    fn hotkey_names_match_their_keys() {
        for (name, code, keysym) in [
            ("Space", 57, Keysym::space),
            ("F11", 87, Keysym::F11),
            ("5", 6, Keysym::percent),
            ("Numpad5", 76, Keysym::KP_5),
            ("A", 30, Keysym::Cyrillic_ef),
            (";", 39, Keysym::semicolon),
        ] {
            assert!(is_hotkey_key(name, code, keysym), "{name}");
        }
        assert!(!is_hotkey_key("5", 76, Keysym::KP_5));
    }
}

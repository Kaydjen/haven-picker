//! What to press for an item: kernel key codes for chords, keysyms for text.

use haven_api::Hotkey;
use xkbcommon::xkb;

pub(crate) const LEFT_CTRL: u32 = 29;
pub(crate) const LEFT_ALT: u32 = 56;
pub(crate) const LEFT_SHIFT: u32 = 42;
pub(crate) const LEFT_META: u32 = 125;

const RETURN: u32 = 0xff0d;
const TAB: u32 = 0xff09;

/// Keys by their place on a US keyboard: the code of the first one and what they give without
/// and with Shift.
const ROWS: [(u32, &str, &str); 6] = [
    (2, "1234567890-=", "!@#$%^&*()_+"),
    (16, "qwertyuiop[]", "QWERTYUIOP{}"),
    (30, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
    (43, "\\", "|"),
    (44, "zxcvbnm,./", "ZXCVBNM<>?"),
    (57, " ", " "),
];

const NAMED: [(&str, u32); 36] = [
    ("Space", 57),
    ("Enter", 28),
    ("Tab", 15),
    ("Esc", 1),
    ("Backspace", 14),
    ("Delete", 111),
    ("Insert", 110),
    ("Home", 102),
    ("End", 107),
    ("PageUp", 104),
    ("PageDown", 109),
    ("Up", 103),
    ("Down", 108),
    ("Left", 105),
    ("Right", 106),
    ("Menu", 127),
    ("CapsLock", 58),
    ("PrintScreen", 99),
    ("ScrollLock", 70),
    ("Pause", 119),
    ("NumLock", 69),
    ("Numpad0", 82),
    ("Numpad1", 79),
    ("Numpad2", 80),
    ("Numpad3", 81),
    ("Numpad4", 75),
    ("Numpad5", 76),
    ("Numpad6", 77),
    ("Numpad7", 71),
    ("Numpad8", 72),
    ("Numpad9", 73),
    ("NumpadAdd", 78),
    ("NumpadSub", 74),
    ("NumpadMul", 55),
    ("NumpadDiv", 98),
    ("NumpadDecimal", 83),
];

/// The code of a key named as `Hotkey` names it, and whether it needs Shift.
fn code_of(key: &str) -> Option<(u32, bool)> {
    if let Some((_, code)) = NAMED.iter().find(|(name, _)| *name == key) {
        return Some((*code, false));
    }
    if let Some(n) = key.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return match n {
            1..=10 => Some((58 + n, false)),
            11 | 12 => Some((76 + n, false)),
            13..=24 => Some((170 + n, false)),
            _ => None,
        };
    }
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    // `Hotkey` names letters by their capitals.
    let c = c.to_ascii_lowercase();
    ROWS.iter().find_map(|(first, plain, shifted)| {
        let at = |row: &str| row.chars().position(|k| k == c);
        let code = |i: usize| first + u32::try_from(i).unwrap_or(0);
        at(plain)
            .map(|i| (code(i), false))
            .or_else(|| at(shifted).map(|i| (code(i), true)))
    })
}

/// The codes to hold down for a chord, in the order they are pressed.
pub(crate) fn chord(hotkey: &Hotkey) -> Option<Vec<u32>> {
    let (key, needs_shift) = code_of(&hotkey.key)?;
    let modifiers = [
        (hotkey.ctrl, LEFT_CTRL),
        (hotkey.alt, LEFT_ALT),
        (hotkey.shift || needs_shift, LEFT_SHIFT),
        (hotkey.win, LEFT_META),
    ];
    Some(
        modifiers
            .into_iter()
            .filter_map(|(held, code)| held.then_some(code))
            .chain([key])
            .collect(),
    )
}

/// The keysyms that type `text`, or `None` when it holds something no key types.
pub(crate) fn keysyms(text: &str) -> Option<Vec<u32>> {
    text.replace("\r\n", "\n")
        .chars()
        .map(|c| match c {
            '\n' | '\r' => Some(RETURN),
            '\t' => Some(TAB),
            c if c.is_control() => None,
            c => Some(xkb::utf32_to_keysym(u32::from(c)).raw()).filter(|s| *s != 0),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(chord_text: &str) -> Option<Vec<u32>> {
        chord(&chord_text.parse().expect("a chord"))
    }

    #[test]
    fn chords_are_places_on_the_keyboard() {
        assert_eq!(codes("Ctrl+C"), Some(vec![29, 46]));
        assert_eq!(codes("Ctrl+Shift+V"), Some(vec![29, 42, 47]));
        assert_eq!(codes("Win+Alt+Delete"), Some(vec![56, 125, 111]));
        assert_eq!(codes("A"), Some(vec![30]));
        assert_eq!(codes("0"), Some(vec![11]));
        assert_eq!(codes("F1"), Some(vec![59]));
        assert_eq!(codes("F12"), Some(vec![88]));
        assert_eq!(codes("F13"), Some(vec![183]));
        assert_eq!(codes("Ctrl+/"), Some(vec![29, 53]));
        assert_eq!(codes("Ctrl+?"), Some(vec![29, 42, 53]));
    }

    #[test]
    fn every_key_name_has_a_code() {
        for (name, _) in NAMED {
            assert!(codes(name).is_some(), "{name}");
        }
        for c in (b'!'..=b'~').map(char::from) {
            if c != '+' && !c.is_ascii_lowercase() {
                assert!(code_of(&c.to_string()).is_some(), "{c}");
            }
        }
    }

    #[test]
    fn text_becomes_keysyms() {
        assert_eq!(
            keysyms("a\r\n\tb\r"),
            Some(vec![0x61, RETURN, TAB, 0x62, RETURN])
        );
        assert!(keysyms("п€😀中").is_some_and(|s| s.len() == 4));
        assert_eq!(keysyms("a\u{7}"), None);
    }
}

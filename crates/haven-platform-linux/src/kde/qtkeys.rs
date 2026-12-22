//! The key codes of Qt, which `KGlobalAccel` speaks.

use haven_api::Hotkey;

const SHIFT: i32 = 0x0200_0000;
const CTRL: i32 = 0x0400_0000;
const ALT: i32 = 0x0800_0000;
const META: i32 = 0x1000_0000;
const KEYPAD: i32 = 0x2000_0000;
const F1: i32 = 0x0100_0030;

fn key_code(name: &str) -> Option<i32> {
    let code = match name {
        "Space" => 0x20,
        "Esc" => 0x0100_0000,
        "Tab" => 0x0100_0001,
        "Backspace" => 0x0100_0003,
        "Enter" => 0x0100_0004,
        "Insert" => 0x0100_0006,
        "Delete" => 0x0100_0007,
        "Pause" => 0x0100_0008,
        "PrintScreen" => 0x0100_0009,
        "Home" => 0x0100_0010,
        "End" => 0x0100_0011,
        "Left" => 0x0100_0012,
        "Up" => 0x0100_0013,
        "Right" => 0x0100_0014,
        "Down" => 0x0100_0015,
        "PageUp" => 0x0100_0016,
        "PageDown" => 0x0100_0017,
        "CapsLock" => 0x0100_0024,
        "NumLock" => 0x0100_0025,
        "ScrollLock" => 0x0100_0026,
        "Menu" => 0x0100_0055,
        "NumpadAdd" => KEYPAD | i32::from(b'+'),
        "NumpadSub" => KEYPAD | i32::from(b'-'),
        "NumpadMul" => KEYPAD | i32::from(b'*'),
        "NumpadDiv" => KEYPAD | i32::from(b'/'),
        "NumpadDecimal" => KEYPAD | i32::from(b'.'),
        _ => return numbered_or_character(name),
    };
    Some(code)
}

fn numbered_or_character(name: &str) -> Option<i32> {
    if let Some(n) = name.strip_prefix("Numpad") {
        let n = n.parse::<u8>().ok().filter(|n| *n <= 9)?;
        return Some(KEYPAD | i32::from(b'0' + n));
    }
    if let Some(n) = name.strip_prefix('F')
        && !n.is_empty()
    {
        let n = n.parse::<i32>().ok().filter(|n| (1..=24).contains(n))?;
        return Some(F1 + n - 1);
    }
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_graphic() && c != '+' => {
            Some(i32::from(c.to_ascii_uppercase() as u8))
        }
        _ => None,
    }
}

/// The hotkey as one Qt key with its modifiers, `None` for a key Qt cannot be told.
pub(super) fn qt_key(hotkey: &Hotkey) -> Option<i32> {
    let mut code = key_code(&hotkey.key)?;
    for (held, bit) in [
        (hotkey.ctrl, CTRL),
        (hotkey.alt, ALT),
        (hotkey.shift, SHIFT),
        (hotkey.win, META),
    ] {
        if held {
            code |= bit;
        }
    }
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMED: [&str; 37] = [
        "Space",
        "Enter",
        "Tab",
        "Esc",
        "Backspace",
        "Delete",
        "Insert",
        "Home",
        "End",
        "PageUp",
        "PageDown",
        "Up",
        "Down",
        "Left",
        "Right",
        "Menu",
        "CapsLock",
        "PrintScreen",
        "ScrollLock",
        "Pause",
        "NumLock",
        "Numpad0",
        "Numpad1",
        "Numpad2",
        "Numpad3",
        "Numpad4",
        "Numpad5",
        "Numpad6",
        "Numpad7",
        "Numpad8",
        "Numpad9",
        "NumpadAdd",
        "NumpadSub",
        "NumpadMul",
        "NumpadDiv",
        "NumpadDecimal",
        "F1",
    ];

    #[test]
    fn every_key_of_the_configuration_has_its_own_code() {
        let mut names: Vec<String> = NAMED.iter().map(|n| (*n).to_owned()).collect();
        names.extend((2..=24).map(|n| format!("F{n}")));
        names.extend(
            (b'!'..=b'~')
                .map(char::from)
                .filter(|c| *c != '+' && !c.is_ascii_lowercase())
                .map(String::from),
        );
        let mut codes: Vec<i32> = names
            .iter()
            .map(|n| key_code(n).unwrap_or_else(|| panic!("no code for {n}")))
            .collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), names.len());
    }

    #[test]
    fn modifiers_are_added() {
        let hotkey = Hotkey {
            ctrl: true,
            alt: false,
            shift: true,
            win: false,
            key: "F11".into(),
        };
        assert_eq!(qt_key(&hotkey), Some(0x0700_003A));
        assert_eq!(key_code("A"), Some(0x41));
        assert_eq!(key_code("F"), Some(0x46));
        assert_eq!(key_code("F25"), None);
        assert_eq!(key_code("+"), None);
    }
}

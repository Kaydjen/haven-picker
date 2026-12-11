//! Pure key tables: hotkey names to virtual-key codes, key classification for the filter, and
//! the chord of a menu hotkey. No OS calls, so it is unit-tested on any host.

use haven_api::{Hotkey, KeyName};

pub const VK_BACK: u32 = 0x08;
pub const VK_TAB: u32 = 0x09;
pub const VK_RETURN: u32 = 0x0D;
pub const VK_SHIFT: u32 = 0x10;
pub const VK_CONTROL: u32 = 0x11;
pub const VK_MENU: u32 = 0x12;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_SPACE: u32 = 0x20;
pub const VK_LSHIFT: u32 = 0xA0;
pub const VK_RSHIFT: u32 = 0xA1;
pub const VK_LCONTROL: u32 = 0xA2;
pub const VK_RCONTROL: u32 = 0xA3;
pub const VK_LMENU: u32 = 0xA4;
pub const VK_RMENU: u32 = 0xA5;
pub const VK_LWIN: u32 = 0x5B;
pub const VK_RWIN: u32 = 0x5C;

/// Which modifiers a chord needs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChordMods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

/// A registered menu hotkey as virtual keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub key: u32,
    pub mods: ChordMods,
}

impl Chord {
    /// `vk` is the chord's key or one of its modifiers (either side).
    pub fn contains_vk(&self, vk: u32) -> bool {
        vk == self.key
            || (self.mods.ctrl && matches!(vk, VK_CONTROL | VK_LCONTROL | VK_RCONTROL))
            || (self.mods.alt && matches!(vk, VK_MENU | VK_LMENU | VK_RMENU))
            || (self.mods.shift && matches!(vk, VK_SHIFT | VK_LSHIFT | VK_RSHIFT))
            || (self.mods.win && matches!(vk, VK_LWIN | VK_RWIN))
    }

    /// Generic virtual keys whose physical state tells whether the chord is held.
    pub fn probe_vks(&self) -> Vec<u32> {
        let mut v = vec![self.key];
        if self.mods.ctrl {
            v.push(VK_CONTROL);
        }
        if self.mods.alt {
            v.push(VK_MENU);
        }
        if self.mods.shift {
            v.push(VK_SHIFT);
        }
        if self.mods.win {
            v.extend([VK_LWIN, VK_RWIN]);
        }
        v
    }
}

/// Virtual-key code of a canonical hotkey key name (`A`, `5`, `F11`, `Space`, `;`...).
/// Punctuation follows the US layout (the OEM keys), as `RegisterHotKey` works on virtual keys.
pub fn hotkey_vk(key: &str) -> Option<u32> {
    let named = match key {
        "Space" => VK_SPACE,
        "Enter" => VK_RETURN,
        "Tab" => VK_TAB,
        "Esc" => VK_ESCAPE,
        "Backspace" => VK_BACK,
        "Delete" => 0x2E,
        "Insert" => 0x2D,
        "Home" => 0x24,
        "End" => 0x23,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        "Up" => 0x26,
        "Down" => 0x28,
        "Left" => 0x25,
        "Right" => 0x27,
        "Menu" => 0x5D,
        _ => 0,
    };
    if named != 0 {
        return Some(named);
    }
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        let n: u32 = key.strip_prefix('F')?.parse().ok()?;
        return (1..=24).contains(&n).then(|| 0x6F + n);
    };
    match c {
        'A'..='Z' | '0'..='9' => Some(u32::from(c)),
        ';' => Some(0xBA),
        '=' => Some(0xBB),
        ',' => Some(0xBC),
        '-' => Some(0xBD),
        '.' => Some(0xBE),
        '/' => Some(0xBF),
        '`' => Some(0xC0),
        '[' => Some(0xDB),
        '\\' => Some(0xDC),
        ']' => Some(0xDD),
        '\'' => Some(0xDE),
        _ => None,
    }
}

/// The chord of a config hotkey, `None` when its key has no virtual key.
pub fn hotkey_chord(h: &Hotkey) -> Option<Chord> {
    Some(Chord {
        key: hotkey_vk(&h.key)?,
        mods: ChordMods {
            ctrl: h.ctrl,
            alt: h.alt,
            shift: h.shift,
            win: h.win,
        },
    })
}

pub fn is_modifier_vk(vk: u32) -> bool {
    matches!(
        vk,
        VK_SHIFT
            | VK_CONTROL
            | VK_MENU
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_LMENU
            | VK_RMENU
            | VK_LWIN
            | VK_RWIN
    )
}

/// Keys that need `KEYEVENTF_EXTENDEDKEY` when synthesised.
pub fn is_extended_vk(vk: u32) -> bool {
    matches!(
        vk,
        0x21..=0x28 | 0x2D | 0x2E | 0x5B..=0x5D | VK_RCONTROL | VK_RMENU | 0x6F | 0x90
    )
}

/// What the key filter needs to know about a virtual key.
pub fn classify_vk(vk: u32) -> KeyName {
    match vk {
        VK_ESCAPE => KeyName::Esc,
        VK_BACK => KeyName::Backspace,
        VK_RETURN => KeyName::Enter,
        VK_TAB => KeyName::Tab,
        0x26 => KeyName::Up,
        0x28 => KeyName::Down,
        0x25 => KeyName::Left,
        0x27 => KeyName::Right,
        0x2E => KeyName::Delete,
        0x24 => KeyName::Home,
        0x23 => KeyName::End,
        0x70..=0x87 => KeyName::F((vk - 0x6F) as u8),
        v if is_modifier_vk(v) => KeyName::Modifier,
        // space, digits, letters, numpad digits and operators, OEM punctuation
        VK_SPACE | 0x30..=0x39 | 0x41..=0x5A | 0x60..=0x6F | 0xBA..=0xC0 | 0xDB..=0xDF | 0xE2 => {
            KeyName::Printable
        }
        _ => KeyName::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(s: &str) -> Chord {
        hotkey_chord(&s.parse().unwrap()).unwrap()
    }

    #[test]
    fn hotkey_names_map_to_vks() {
        assert_eq!(hotkey_vk("A"), Some(0x41));
        assert_eq!(hotkey_vk("0"), Some(0x30));
        assert_eq!(hotkey_vk("F1"), Some(0x70));
        assert_eq!(hotkey_vk("F11"), Some(0x7A));
        assert_eq!(hotkey_vk("F24"), Some(0x87));
        assert_eq!(hotkey_vk("Space"), Some(0x20));
        assert_eq!(hotkey_vk("PageDown"), Some(0x22));
        assert_eq!(hotkey_vk("`"), Some(0xC0));
        assert_eq!(hotkey_vk("F25"), None);
        assert_eq!(hotkey_vk("Banana"), None);
    }

    #[test]
    fn a_single_key_chord_has_no_modifiers() {
        for (text, vk) in [("`", 0xC0), ("F13", 0x7C), ("Backquote", 0xC0), ("\\", 0xDC)] {
            let c = chord(text);
            assert_eq!(c.key, vk, "{text}");
            assert_eq!(c.mods, ChordMods::default());
            assert_eq!(c.probe_vks(), vec![vk]);
            assert!(c.contains_vk(vk));
            assert!(!c.contains_vk(VK_CONTROL));
        }
    }

    #[test]
    fn chord_contains_its_keys_and_both_modifier_sides() {
        let c = chord("Ctrl+Alt+F11");
        assert!(c.contains_vk(0x7A));
        for vk in [VK_CONTROL, VK_LCONTROL, VK_RCONTROL, VK_MENU, VK_LMENU, VK_RMENU] {
            assert!(c.contains_vk(vk), "{vk:#x}");
        }
        assert!(!c.contains_vk(VK_SHIFT));
        assert!(!c.contains_vk(VK_LWIN));
        assert!(!c.contains_vk(0x41));
        assert!(chord("Win+Space").contains_vk(VK_RWIN));
    }

    #[test]
    fn classification_feeds_the_filter() {
        assert_eq!(classify_vk(0x1B), KeyName::Esc);
        assert_eq!(classify_vk(0x08), KeyName::Backspace);
        assert_eq!(classify_vk(0x41), KeyName::Printable);
        assert_eq!(classify_vk(0x20), KeyName::Printable);
        assert_eq!(classify_vk(0xBE), KeyName::Printable);
        assert_eq!(classify_vk(0x70), KeyName::F(1));
        assert_eq!(classify_vk(0x7B), KeyName::F(12));
        assert_eq!(classify_vk(VK_LCONTROL), KeyName::Modifier);
        assert_eq!(classify_vk(VK_RWIN), KeyName::Modifier);
        assert_eq!(classify_vk(0x14), KeyName::Other); // Caps Lock
        assert_eq!(classify_vk(0x2E), KeyName::Delete);
    }

    #[test]
    fn extended_keys() {
        assert!(is_extended_vk(0x25));
        assert!(is_extended_vk(VK_RWIN));
        assert!(!is_extended_vk(0x41));
    }
}

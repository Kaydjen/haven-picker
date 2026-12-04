//! Hotkey value: modifiers plus one key, parsed from strings like `Ctrl+Alt+Space`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyParseError(pub String);

impl fmt::Display for HotkeyParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HotkeyParseError {}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Canonical key name: `A`..`Z`, `0`..`9`, `F1`..`F24`, a named key (`Space`, `Enter`, ...)
    /// or a single punctuation character.
    pub key: String,
}

const NAMED_KEYS: [&str; 16] = [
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
];

fn canonical_key(token: &str) -> Result<String, HotkeyParseError> {
    let lower = token.to_ascii_lowercase();
    if let Some(name) = NAMED_KEYS.iter().find(|n| n.to_ascii_lowercase() == lower) {
        return Ok((*name).to_owned());
    }
    match lower.as_str() {
        "escape" => return Ok("Esc".to_owned()),
        "return" => return Ok("Enter".to_owned()),
        "del" => return Ok("Delete".to_owned()),
        "ins" => return Ok("Insert".to_owned()),
        "pgup" => return Ok("PageUp".to_owned()),
        "pgdn" | "pagedn" => return Ok("PageDown".to_owned()),
        "backquote" | "grave" | "oemtilde" | "tilde" => return Ok("`".to_owned()),
        "minus" | "oemminus" => return Ok("-".to_owned()),
        "equal" | "equals" | "oemplus" => return Ok("=".to_owned()),
        "leftbracket" | "oemopenbrackets" => return Ok("[".to_owned()),
        "rightbracket" | "oemclosebrackets" => return Ok("]".to_owned()),
        "semicolon" | "oemsemicolon" => return Ok(";".to_owned()),
        "quote" | "apostrophe" | "oemquotes" => return Ok("'".to_owned()),
        "comma" | "oemcomma" => return Ok(",".to_owned()),
        "period" | "oemperiod" => return Ok(".".to_owned()),
        "slash" | "oemquestion" => return Ok("/".to_owned()),
        "backslash" | "oempipe" => return Ok("\\".to_owned()),
        _ => {}
    }
    if let Some(n) = lower.strip_prefix('f').and_then(|d| d.parse::<u8>().ok()) {
        if (1..=24).contains(&n) {
            return Ok(format!("F{n}"));
        }
    }
    let mut chars = token.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphanumeric() {
            return Ok(c.to_ascii_uppercase().to_string());
        }
        if c.is_ascii_punctuation() && c != '+' {
            return Ok(c.to_string());
        }
    }
    Err(HotkeyParseError(format!("unknown key `{token}`")))
}

impl FromStr for Hotkey {
    type Err = HotkeyParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.trim().is_empty() {
            return Err(HotkeyParseError("empty hotkey".to_owned()));
        }
        let mut hk = Self {
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            key: String::new(),
        };
        let mut key: Option<String> = None;
        for raw in s.split('+') {
            let token = raw.trim();
            if token.is_empty() {
                return Err(HotkeyParseError(format!("empty part in `{s}`")));
            }
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => hk.ctrl = true,
                "alt" => hk.alt = true,
                "shift" => hk.shift = true,
                "win" | "super" | "meta" => hk.win = true,
                _ => {
                    if key.is_some() {
                        return Err(HotkeyParseError(format!("more than one key in `{s}`")));
                    }
                    key = Some(canonical_key(token)?);
                }
            }
        }
        hk.key = key.ok_or_else(|| HotkeyParseError(format!("no key in `{s}`")))?;
        Ok(hk)
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.alt {
            f.write_str("Alt+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        if self.win {
            f.write_str("Win+")?;
        }
        f.write_str(&self.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalises() {
        let hk: Hotkey = "ctrl + ALT+space".parse().unwrap();
        assert_eq!(hk.to_string(), "Ctrl+Alt+Space");
        assert_eq!("Win+f5".parse::<Hotkey>().unwrap().to_string(), "Win+F5");
        assert_eq!("Shift+a".parse::<Hotkey>().unwrap().key, "A");
    }

    #[test]
    fn a_single_key_without_modifiers_is_a_hotkey() {
        for (text, key) in [
            ("`", "`"),
            ("-", "-"),
            ("=", "="),
            ("[", "["),
            ("]", "]"),
            (";", ";"),
            ("'", "'"),
            (",", ","),
            (".", "."),
            ("/", "/"),
            ("\\", "\\"),
            ("f13", "F13"),
            ("Space", "Space"),
            ("q", "Q"),
        ] {
            let hk: Hotkey = text.parse().unwrap_or_else(|e| panic!("{text}: {e}"));
            assert_eq!(hk.key, key);
            assert!(!hk.ctrl && !hk.alt && !hk.shift && !hk.win, "{text}");
            assert_eq!(hk.to_string(), key);
        }
    }

    #[test]
    fn punctuation_has_names() {
        for name in ["Backquote", "grave", "OemTilde", "Tilde"] {
            assert_eq!(name.parse::<Hotkey>().unwrap().key, "`", "{name}");
        }
        assert_eq!("Ctrl+Semicolon".parse::<Hotkey>().unwrap().to_string(), "Ctrl+;");
        assert_eq!("oemperiod".parse::<Hotkey>().unwrap().key, ".");
        assert_eq!("Backslash".parse::<Hotkey>().unwrap().key, "\\");
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            "",
            "Ctrl+",
            "Ctrl+Alt",
            "A+B",
            "Ctrl+Banana",
            "F25",
            "Ctrl++",
        ] {
            assert!(bad.parse::<Hotkey>().is_err(), "{bad}");
        }
    }
}

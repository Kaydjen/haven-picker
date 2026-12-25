//! The hotkey recorder: while it listens, haven gives up its hotkeys, so that the keys reach
//! the window.

use haven_api::{DEFAULT_DIRECT_HOTKEY, Hotkey, Os};
use haven_config::edit::Val;

use crate::entries::{self, Entry};
use crate::host::Host;
use crate::state::{App, UiEvent, shown_text};

/// How long haven is asked to be quiet; asked again every few seconds while recording.
const PAUSE_SECONDS: u64 = 10;

const SEARCH_HOTKEY: &str = "search/direct_hotkey";

/// Hotkeys KDE has for itself unless the user freed them, and what it does with them.
const KDE: &[(&str, &str)] = &[
    ("Alt+Space", "KRunner"),
    ("Win+D", "KDE, \"Show Desktop\""),
    ("Win+E", "Dolphin"),
    ("Win+L", "KDE, \"Lock Session\""),
    ("Alt+F4", "KDE, \"Close Window\""),
    ("Alt+Tab", "KDE, \"Switch windows\""),
    ("Ctrl+Alt+T", "Konsole"),
    ("Win+Space", "KDE, \"Switch keyboard layout\""),
];

const UNKNOWN_KEY: &str = "haven cannot record this key. Type it instead.";

/// What a key press means to the recorder.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Pressed {
    /// Only a modifier so far.
    Wait,
    Cancel,
    Off,
    Unknown,
    Keys(String),
}

/// `flags` holds the letters of the modifiers that are down (`C`trl, `A`lt, `S`hift, `M`eta);
/// `text` is what the key is to the toolkit.
pub(crate) fn pressed(flags: &str, text: &str) -> Pressed {
    let Some(c) = text.chars().next() else {
        return Pressed::Unknown;
    };
    let has = |f: char| flags.contains(f);
    let key = match c {
        '\u{10}'..='\u{18}' => return Pressed::Wait,
        '\u{1b}' => return Pressed::Cancel,
        '\u{8}' if !(has('C') || has('A') || has('M')) => return Pressed::Off,
        '\u{8}' => "Backspace".to_owned(),
        '\t' | '\u{19}' => "Tab".to_owned(),
        '\n' | '\r' => "Enter".to_owned(),
        ' ' => "Space".to_owned(),
        '\u{7f}' => "Delete".to_owned(),
        '\u{f700}' => "Up".to_owned(),
        '\u{f701}' => "Down".to_owned(),
        '\u{f702}' => "Left".to_owned(),
        '\u{f703}' => "Right".to_owned(),
        '\u{f704}'..='\u{f71b}' => format!("F{}", u32::from(c) - 0xf703),
        '\u{f727}' => "Insert".to_owned(),
        '\u{f729}' => "Home".to_owned(),
        '\u{f72b}' => "End".to_owned(),
        '\u{f72c}' => "PageUp".to_owned(),
        '\u{f72d}' => "PageDown".to_owned(),
        c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase().to_string(),
        c if c.is_ascii_punctuation() => unshifted(c).to_string(),
        // Ctrl with a letter can arrive as the control character of the letter.
        c @ '\u{1}'..='\u{1a}' if has('C') => char::from(b'A' + (c as u8) - 1).to_string(),
        _ => return Pressed::Unknown,
    };
    let mut out = String::new();
    for (flag, name) in [('C', "Ctrl"), ('A', "Alt"), ('S', "Shift"), ('M', "Win")] {
        if has(flag) {
            out.push_str(name);
            out.push('+');
        }
    }
    out.push_str(&key);
    out.parse::<Hotkey>()
        .map_or(Pressed::Unknown, |h| Pressed::Keys(h.to_string()))
}

/// The key that carries a shifted character on the US layout.
fn unshifted(c: char) -> char {
    const PAIRS: &str = "!1@2#3$4%5^6&7*8(9)0_-+={[}]|\\:;\"'<,>.?/~`";
    let mut chars = PAIRS.chars();
    while let (Some(shifted), Some(plain)) = (chars.next(), chars.next()) {
        if shifted == c {
            return plain;
        }
    }
    c
}

/// Whether the key alone, pressed while typing, would start something.
fn alone(hotkey: &str) -> bool {
    let function = hotkey
        .strip_prefix('F')
        .is_some_and(|n| n.parse::<u8>().is_ok());
    !hotkey.contains("Ctrl+")
        && !hotkey.contains("Alt+")
        && !hotkey.contains("Win+")
        && !function
}

impl<H: Host> App<H> {
    /// Lets haven have its hotkeys again.
    pub(crate) fn stop_recording(&mut self) {
        self.clash = None;
        if self.recording.take().is_some() {
            self.host.pause_hotkeys(0);
        }
    }

    /// Asks again for quiet while the recorder listens.
    pub fn keep_recording(&mut self) {
        if self.recording.is_some() {
            self.host.pause_hotkeys(PAUSE_SECONDS);
        }
    }

    /// Who has `hotkey` already, apart from the row `id`.
    pub(crate) fn clash_of(&self, id: &str, hotkey: &str) -> Option<String> {
        let wanted: Hotkey = hotkey.parse().ok()?;
        let same = |other: &str| other.parse::<Hotkey>().is_ok_and(|h| h == wanted);
        let file = self.parsed();
        for menu in entries::menus(&file) {
            let path = ["menus", menu.as_str(), "hotkey"].map(str::to_owned);
            if path.join("/") != id
                && file.value(&path).is_some_and(|v| same(&shown_text(&v)))
            {
                return Some(format!("the menu \"{menu}\""));
            }
        }
        if id != SEARCH_HOTKEY {
            let path = ["search", "direct_hotkey"].map(str::to_owned);
            let search = file
                .value(&path)
                .map_or_else(|| DEFAULT_DIRECT_HOTKEY.to_owned(), |v| shown_text(&v));
            if same(&search) {
                return Some("the search field".to_owned());
            }
        }
        None
    }

    /// What to know about a hotkey that is fine for haven but usually belongs to KDE. The window
    /// cannot tell whether the user freed it there, so it is not refused.
    fn usually_taken(&self, hotkey: &str) -> Option<String> {
        if self.os != Os::Linux {
            return None;
        }
        let wanted: Hotkey = hotkey.parse().ok()?;
        KDE.iter()
            .find(|(h, _)| h.parse::<Hotkey>().is_ok_and(|h| h == wanted))
            .map(|(_, who)| {
                format!(
                    "{hotkey} usually belongs to {who}. If it does nothing, free it there first."
                )
            })
    }

    pub(crate) fn taken(hotkey: &str, who: &str) -> String {
        format!("{hotkey} already belongs to {who}. Press other keys, or free it there first.")
    }

    /// Writes a hotkey that no one else has; `None` turns it off.
    pub(crate) fn keep_hotkey(&mut self, entry: &Entry, hotkey: Option<&str>) -> Option<String> {
        let said = match hotkey {
            Some(h) => self.put(entry, Val::Str(h.to_owned())),
            // The search field has a hotkey of its own until it is emptied.
            None if !entry.is_menu() => self.put(entry, Val::Str(String::new())),
            None => self.remove(entry),
        };
        let id = entry.id();
        said.or_else(|| {
            let h = hotkey?;
            if self.errors.contains_key(&id) {
                return None;
            }
            if alone(h) {
                return Some(format!("{h} alone will no longer type in any program."));
            }
            self.usually_taken(h)
        })
    }

    /// Actions whose name starts with `rec-`.
    pub(crate) fn record_command(&mut self, c: &UiEvent) -> Option<String> {
        let id = c.id.as_str();
        match c.name.as_str() {
            "rec-start" => {
                self.stop_recording();
                self.typing = None;
                self.errors.remove(id);
                self.recording = Some(id.to_owned());
                self.host.pause_hotkeys(PAUSE_SECONDS);
            }
            "rec-stop" if self.recording.as_deref() == Some(id) => self.stop_recording(),
            "rec-type" => {
                self.stop_recording();
                self.typing = (self.typing.as_deref() != Some(id)).then(|| id.to_owned());
            }
            "rec-clear" => {
                self.stop_recording();
                let entry = self.entry(id)?;
                return self.keep_hotkey(&entry, None);
            }
            "rec-key" if self.recording.as_deref() == Some(id) => {
                let (flags, text) = c.value.split_once('|')?;
                match pressed(flags, text) {
                    Pressed::Wait => {}
                    Pressed::Cancel => self.stop_recording(),
                    Pressed::Unknown => self.clash = Some(UNKNOWN_KEY.to_owned()),
                    Pressed::Off => {
                        self.stop_recording();
                        let entry = self.entry(id)?;
                        return self.keep_hotkey(&entry, None);
                    }
                    Pressed::Keys(keys) => {
                        if let Some(who) = self.clash_of(id, &keys) {
                            self.clash = Some(Self::taken(&keys, &who));
                        } else {
                            self.stop_recording();
                            let entry = self.entry(id)?;
                            return self.keep_hotkey(&entry, Some(&keys));
                        }
                    }
                }
            }
            _ => {}
        }
        None
    }
}

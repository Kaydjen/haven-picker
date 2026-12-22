//! Whether a window is a terminal, where Ctrl+C interrupts and Ctrl+V does not paste.

use std::path::PathBuf;

/// The application ids of common terminals; others are known by their desktop entry.
const KNOWN: [&str; 24] = [
    "alacritty",
    "cool-retro-term",
    "com.gexperts.tilix",
    "com.mitchellh.ghostty",
    "com.raggesilver.blackbox",
    "contour",
    "foot",
    "footclient",
    "io.elementary.terminal",
    "kitty",
    "konsole",
    "org.gnome.console",
    "org.gnome.ptyxis",
    "org.gnome.terminal",
    "org.kde.konsole",
    "org.kde.yakuake",
    "org.wezfurlong.wezterm",
    "st",
    "terminator",
    "urxvt",
    "uxterm",
    "xfce4-terminal",
    "xterm",
    "yakuake",
];

fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    home.into_iter()
        .chain(std::env::split_paths(&system))
        .collect()
}

/// Whether the main section of a desktop entry names it a terminal.
fn entry_says_terminal(entry: &str) -> bool {
    entry
        .lines()
        .skip_while(|l| l.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .filter_map(|l| l.strip_prefix("Categories="))
        .any(|v| v.split(';').any(|c| c == "TerminalEmulator"))
}

pub(crate) fn is_terminal(app_id: &str) -> bool {
    let id = app_id.to_lowercase();
    if KNOWN.contains(&id.as_str()) {
        return true;
    }
    if app_id.is_empty() || app_id.contains('/') {
        return false;
    }
    data_dirs()
        .iter()
        .find_map(|dir| {
            std::fs::read_to_string(dir.join("applications").join(format!("{app_id}.desktop"))).ok()
        })
        .is_some_and(|entry| entry_says_terminal(&entry))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminals_are_known_by_id_or_category() {
        assert!(is_terminal("org.kde.konsole"));
        assert!(is_terminal("Alacritty"));
        assert!(!is_terminal("org.kde.kate"));
        assert!(!is_terminal(""));
        assert!(entry_says_terminal(
            "[Desktop Entry]\nName=x\nCategories=System;TerminalEmulator;\n"
        ));
        assert!(!entry_says_terminal(
            "[Desktop Entry]\nCategories=Utility;\n[Desktop Action a]\nCategories=TerminalEmulator;\n"
        ));
    }
}

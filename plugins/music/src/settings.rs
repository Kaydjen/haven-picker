//! The settings of `[plugins.music]` that the plugin itself reads. haven reads the others
//! (`look`, `spin`, `progress`, `title`, `hints`, `turn`, `turn_s`).

use serde_json::Value;

/// What a mouse button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    PlayPause,
    Next,
    Previous,
    /// Bring the player to the front.
    Open,
    None,
}

/// What the mouse wheel does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scroll {
    Volume,
    Track,
    Seek,
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub click: Action,
    pub right: Action,
    pub middle: Action,
    pub scroll: Scroll,
    /// Percent of the whole volume for one notch.
    pub volume_step: f64,
    pub keep_paused_min: f64,
    /// Names of programs never shown, in lower case.
    pub ignore: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            click: Action::PlayPause,
            right: Action::Next,
            middle: Action::Previous,
            scroll: Scroll::Volume,
            volume_step: 5.0,
            keep_paused_min: 10.0,
            ignore: Vec::new(),
        }
    }
}

/// Reads the settings object. A wrong value gives the default and one line in the second part.
pub fn parse(values: &Value) -> (Settings, Vec<String>) {
    let mut s = Settings::default();
    let mut wrong = Vec::new();
    let get = |key: &str| values.get(key).filter(|v| !v.is_null());
    for (key, slot) in
        [("click", &mut s.click), ("right", &mut s.right), ("middle", &mut s.middle)]
    {
        if let Some(v) = get(key) {
            match v.as_str() {
                Some("play_pause") => *slot = Action::PlayPause,
                Some("next") => *slot = Action::Next,
                Some("previous") => *slot = Action::Previous,
                Some("open") => *slot = Action::Open,
                Some("none") => *slot = Action::None,
                _ => wrong.push(format!(
                    "plugins.music.{key} must be play_pause, next, previous, open or none"
                )),
            }
        }
    }
    if let Some(v) = get("scroll") {
        match v.as_str() {
            Some("volume") => s.scroll = Scroll::Volume,
            Some("track") => s.scroll = Scroll::Track,
            Some("seek") => s.scroll = Scroll::Seek,
            Some("none") => s.scroll = Scroll::None,
            _ => wrong.push("plugins.music.scroll must be volume, track, seek or none".to_owned()),
        }
    }
    for (key, slot, min, max) in [
        ("volume_step", &mut s.volume_step, 1.0, 25.0),
        ("keep_paused_min", &mut s.keep_paused_min, 0.0, 1440.0),
    ] {
        if let Some(v) = get(key) {
            match v.as_f64().filter(|n| (min..=max).contains(n)) {
                Some(n) => *slot = n,
                None => wrong
                    .push(format!("plugins.music.{key} must be a number from {min} to {max}")),
            }
        }
    }
    if let Some(v) = get("ignore") {
        match v.as_str() {
            Some(list) => {
                s.ignore = list
                    .split(';')
                    .map(|n| n.trim().to_lowercase())
                    .filter(|n| !n.is_empty())
                    .collect();
            }
            None => wrong.push("plugins.music.ignore must be text".to_owned()),
        }
    }
    (s, wrong)
}

impl Settings {
    /// `names` are the lower case names a player is known by.
    pub fn ignores(&self, names: &[String]) -> bool {
        self.ignore.iter().any(|entry| {
            let bare = entry.strip_suffix(".exe").unwrap_or(entry);
            names.iter().any(|n| n == entry || n == bare)
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn nothing_set_gives_the_defaults() {
        for v in [Value::Null, json!({}), json!({"click": null, "look": "cover"})] {
            assert_eq!(parse(&v), (Settings::default(), Vec::new()));
        }
    }

    #[test]
    fn values_are_read() {
        let (s, wrong) = parse(&json!({
            "click": "open", "right": "none", "middle": "play_pause", "scroll": "seek",
            "volume_step": 10, "keep_paused_min": 0, "ignore": " Firefox ; vlc.exe;; "
        }));
        assert!(wrong.is_empty(), "{wrong:?}");
        assert_eq!((s.click, s.right, s.middle), (Action::Open, Action::None, Action::PlayPause));
        assert_eq!((s.scroll, s.volume_step, s.keep_paused_min), (Scroll::Seek, 10.0, 0.0));
        assert_eq!(s.ignore, ["firefox", "vlc.exe"]);
        assert!(s.ignores(&["vlc".to_owned()]));
        assert!(s.ignores(&["firefox".to_owned()]));
        assert!(!s.ignores(&["firefoxes".to_owned()]));
    }

    #[test]
    fn each_wrong_value_gives_the_default_and_one_line() {
        let (s, wrong) = parse(&json!({
            "click": "stop", "right": 1, "middle": "", "scroll": "zoom",
            "volume_step": 0, "keep_paused_min": 1441, "ignore": ["vlc"]
        }));
        assert_eq!(s, Settings::default());
        assert_eq!(wrong.len(), 7, "{wrong:?}");
    }
}

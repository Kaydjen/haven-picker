//! The pause: why haven has let go of its hotkeys, whether it may send keys and text, and what
//! the window in front says about it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use haven_api::{Config, ForegroundInfo, FullscreenKind, FullscreenMode, PauseIn};

/// Each reason stands for itself; haven is back to normal when none is left.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pause {
    /// A full-screen program that haven pauses for is in front.
    pub fullscreen: bool,
    /// "Pause haven" in the tray.
    pub hand: bool,
    /// A window is recording a hotkey.
    pub recorder: bool,
}

impl Pause {
    /// The hotkeys are let go.
    pub fn any(self) -> bool {
        self.holds_sending() || self.recorder
    }

    /// No menu opens and no keys or text are sent. Recording a hotkey does not stop that.
    pub fn holds_sending(self) -> bool {
        self.fullscreen || self.hand
    }

    /// Why haven is paused, in words; `None` while only a hotkey is recorded or nothing is.
    pub fn why(self) -> Option<&'static str> {
        match (self.hand, self.fullscreen) {
            (true, true) => Some("by hand and for a full-screen program"),
            (true, false) => Some("by hand"),
            (false, true) => Some("for a full-screen program"),
            (false, false) => None,
        }
    }

    /// The reasons as `haven state` names them.
    pub fn reasons(self) -> Vec<&'static str> {
        [
            (self.fullscreen, "full_screen"),
            (self.hand, "by_hand"),
            (self.recorder, "hotkey_recorder"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect()
    }
}

const FULLSCREEN: u8 = 1;
const HAND: u8 = 2;

/// What the threads that send keys ask right before they do.
#[derive(Debug, Clone, Default)]
pub struct SendGate(Arc<AtomicU8>);

impl SendGate {
    pub fn set(&self, pause: Pause) {
        let bits = if pause.fullscreen { FULLSCREEN } else { 0 } | if pause.hand { HAND } else { 0 };
        self.0.store(bits, Ordering::SeqCst);
    }

    /// Why nothing may be sent now.
    pub fn refusal(&self) -> Option<String> {
        let bits = self.0.load(Ordering::SeqCst);
        let pause = Pause {
            fullscreen: bits & FULLSCREEN != 0,
            hand: bits & HAND != 0,
            recorder: false,
        };
        pause
            .why()
            .map(|why| format!("haven is paused {why}: nothing was sent"))
    }
}

/// Whether any setting can make a full-screen program pause haven.
pub fn uses_setting(config: &Config) -> bool {
    config.tuning.pause_in_fullscreen != PauseIn::Off
        || config
            .apps
            .values()
            .any(|rule| rule.fullscreen == Some(FullscreenMode::Pause))
}

/// Whether haven is to pause for the window in front. `None`: no window is in front, which
/// says nothing until it has lasted.
pub fn front_verdict(config: &Config, front: Option<&ForegroundInfo>) -> Option<bool> {
    if !uses_setting(config) {
        return Some(false);
    }
    let front = front.filter(|f| f.window != 0 || !f.exe.is_empty())?;
    if front.fullscreen == FullscreenKind::None {
        return Some(false);
    }
    let own = config.app_rule(front).and_then(|rule| rule.fullscreen);
    Some(match own {
        Some(mode) => mode == FullscreenMode::Pause,
        None => match config.tuning.pause_in_fullscreen {
            PauseIn::Off => false,
            PauseIn::Games => front.game,
            PauseIn::All => true,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use haven_api::AppRule;

    fn front(exe: &str, fullscreen: FullscreenKind) -> ForegroundInfo {
        ForegroundInfo {
            exe: exe.to_owned(),
            window: 7,
            fullscreen,
            ..ForegroundInfo::default()
        }
    }

    fn config(general: PauseIn, apps: &[(&str, FullscreenMode)]) -> Config {
        let mut config = Config::default();
        config.tuning.pause_in_fullscreen = general;
        for (exe, mode) in apps {
            let rule = AppRule {
                fullscreen: Some(*mode),
                ..AppRule::default()
            };
            config.apps.insert((*exe).to_owned(), rule);
        }
        config
    }

    #[test]
    fn without_the_keys_no_program_pauses() {
        let cfg = config(PauseIn::Off, &[("game.exe", FullscreenMode::Work)]);
        assert!(!uses_setting(&cfg));
        let game = front("game.exe", FullscreenKind::Exclusive);
        assert_eq!(front_verdict(&cfg, Some(&game)), Some(false));
        assert_eq!(front_verdict(&cfg, None), Some(false));
    }

    #[test]
    fn the_general_setting_counts_for_both_kinds_of_full_screen() {
        let cfg = config(PauseIn::All, &[]);
        for (kind, pauses) in [
            (FullscreenKind::None, false),
            (FullscreenKind::Borderless, true),
            (FullscreenKind::Exclusive, true),
        ] {
            let game = front("game.exe", kind);
            assert_eq!(front_verdict(&cfg, Some(&game)), Some(pauses), "{kind:?}");
        }
    }

    #[test]
    fn games_only_leaves_other_programs_alone() {
        let cfg = config(
            PauseIn::Games,
            &[("missed.exe", FullscreenMode::Pause), ("blender", FullscreenMode::Work)],
        );
        let full = |exe: &str, game| ForegroundInfo {
            game,
            ..front(exe, FullscreenKind::Borderless)
        };
        for (exe, game, pauses) in [
            ("game.exe", true, true),
            ("film.exe", false, false),
            ("missed.exe", false, true),
            ("blender", true, false),
        ] {
            assert_eq!(front_verdict(&cfg, Some(&full(exe, game))), Some(pauses), "{exe}");
        }
    }

    #[test]
    fn a_program_of_its_own_goes_first() {
        let cfg = config(PauseIn::All, &[("Player.exe", FullscreenMode::Work)]);
        let player = front("player.exe", FullscreenKind::Borderless);
        assert_eq!(front_verdict(&cfg, Some(&player)), Some(false));

        let cfg = config(PauseIn::Off, &[("game.exe", FullscreenMode::Pause)]);
        let game = front("GAME.EXE", FullscreenKind::Borderless);
        assert_eq!(front_verdict(&cfg, Some(&game)), Some(true));
        let windowed = front("game.exe", FullscreenKind::None);
        assert_eq!(front_verdict(&cfg, Some(&windowed)), Some(false));
        let other = front("other.exe", FullscreenKind::Exclusive);
        assert_eq!(front_verdict(&cfg, Some(&other)), Some(false));
    }

    #[test]
    fn an_app_that_runs_in_a_shared_program_is_found_by_its_plain_name() {
        let cfg = config(PauseIn::All, &[("obsidian", FullscreenMode::Work)]);
        let app = |id: &str| ForegroundInfo {
            app_id: Some(id.to_owned()),
            ..front("electron", FullscreenKind::Borderless)
        };
        assert_eq!(front_verdict(&cfg, Some(&app("md.obsidian.Obsidian"))), Some(false));
        assert_eq!(front_verdict(&cfg, Some(&app("com.other.Notes"))), Some(true));
        // The full app id goes before the plain name.
        let cfg = config(
            PauseIn::Off,
            &[
                ("Obsidian", FullscreenMode::Work),
                ("md.obsidian.obsidian", FullscreenMode::Pause),
            ],
        );
        assert_eq!(front_verdict(&cfg, Some(&app("md.obsidian.Obsidian"))), Some(true));
        for (id, name) in [
            ("com.visualstudio.code", Some("code")),
            ("org.telegram.desktop", None),
            ("steam_app_730", None),
            ("gamea.exe", None),
            ("", None),
        ] {
            assert_eq!(haven_api::plain_name(id), name, "{id}");
        }
    }

    #[test]
    fn the_app_id_entry_wins_and_the_file_name_fills_in() {
        let mut cfg = config(PauseIn::All, &[("wine64-preloader", FullscreenMode::Work)]);
        cfg.apps.insert(
            "steam_app_7".to_owned(),
            AppRule {
                fullscreen: Some(FullscreenMode::Pause),
                ..AppRule::default()
            },
        );
        cfg.apps.insert(
            "steam_app_8".to_owned(),
            AppRule {
                typing: Some(haven_api::TypingMode::Off),
                ..AppRule::default()
            },
        );
        let game = |id: Option<&str>| ForegroundInfo {
            app_id: id.map(str::to_owned),
            ..front("Wine64-Preloader", FullscreenKind::Borderless)
        };
        assert_eq!(front_verdict(&cfg, Some(&game(Some("steam_app_7")))), Some(true));
        // unset in the app id entry: the file name's says it
        assert_eq!(front_verdict(&cfg, Some(&game(Some("steam_app_8")))), Some(false));
        let rule = cfg.app_rule(&game(Some("STEAM_APP_8")));
        assert_eq!(rule.and_then(|r| r.typing), Some(haven_api::TypingMode::Off));
        assert_eq!(front_verdict(&cfg, Some(&game(None))), Some(false));
        assert_eq!(cfg.app_rule(&ForegroundInfo::default()), None);
    }

    #[test]
    fn no_window_in_front_says_nothing_yet() {
        let cfg = config(PauseIn::All, &[]);
        assert_eq!(front_verdict(&cfg, None), None);
        assert_eq!(front_verdict(&cfg, Some(&ForegroundInfo::default())), None);
    }

    #[test]
    fn the_recorder_lets_go_of_the_hotkeys_but_sends_go_on() {
        let pause = Pause {
            recorder: true,
            ..Pause::default()
        };
        assert!(pause.any() && !pause.holds_sending());
        let gate = SendGate::default();
        gate.set(pause);
        assert_eq!(gate.refusal(), None);
        gate.set(Pause { hand: true, ..pause });
        assert!(gate.refusal().is_some_and(|r| r.contains("by hand")));
    }
}

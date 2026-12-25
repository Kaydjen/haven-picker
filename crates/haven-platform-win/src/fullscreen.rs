//! Fullscreen classification of the foreground window from plain numbers.

use haven_api::FullscreenKind;

/// `QUERY_USER_NOTIFICATION_STATE` values the classifier cares about.
pub const QUNS_BUSY: i32 = 2;
pub const QUNS_RUNNING_D3D_FULL_SCREEN: i32 = 3;
pub const QUNS_PRESENTATION_MODE: i32 = 4;

/// Integer rectangle (left, top, right, bottom), as the OS reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl IRect {
    pub fn covers(&self, other: &Self) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }
}

/// Window classes of the shell: the desktop (`Progman`, `WorkerW`, and the desktop window
/// itself, `#32769`) and the taskbars. Their windows cover a monitor but are no fullscreen app.
pub fn is_shell_class(class: &str) -> bool {
    matches!(
        class,
        "Progman" | "WorkerW" | "#32769" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

/// Facts about the foreground window.
#[derive(Debug, Clone, Copy)]
pub struct FullscreenFacts {
    /// `SHQueryUserNotificationState`, `None` when the call failed.
    pub notification_state: Option<i32>,
    pub window: IRect,
    /// Rectangle of the monitor the window is on.
    pub monitor: IRect,
    /// The window has a title bar (`WS_CAPTION`): a maximised normal window does, a game does not.
    pub has_caption: bool,
    /// The desktop or the taskbar (their windows cover the monitor but are not fullscreen apps).
    pub is_shell: bool,
}

/// Exclusive when the shell says a D3D app owns the screen; borderless when a caption-less
/// window covers its whole monitor; otherwise none.
pub fn classify_fullscreen(f: &FullscreenFacts) -> FullscreenKind {
    if f.is_shell {
        return FullscreenKind::None;
    }
    if f.notification_state == Some(QUNS_RUNNING_D3D_FULL_SCREEN) {
        return FullscreenKind::Exclusive;
    }
    let covers = f.window.covers(&f.monitor);
    let shell_says_full = matches!(
        f.notification_state,
        Some(QUNS_BUSY | QUNS_PRESENTATION_MODE)
    );
    if covers && (!f.has_caption || shell_says_full) {
        FullscreenKind::Borderless
    } else {
        FullscreenKind::None
    }
}

/// Whether the program at `path` lies in the folder of a game library, where the shops put
/// nothing but games.
pub fn in_game_library(path: &str) -> bool {
    const FOLDERS: [&str; 6] = [
        r"\steamapps\common\",
        r"\epic games\",
        r"\xboxgames\",
        r"\gog galaxy\games\",
        r"\gog games\",
        r"\riot games\",
    ];
    let path = path.to_lowercase().replace('/', r"\");
    // The shop itself is no game.
    !path.contains(r"\epic games\launcher\") && FOLDERS.iter().any(|f| path.contains(f))
}

/// Windows has no documented way to ask for games. Hardly anything else takes the screen for
/// itself alone.
pub fn looks_like_game(fullscreen: FullscreenKind, in_library: bool) -> bool {
    match fullscreen {
        FullscreenKind::None => false,
        FullscreenKind::Borderless => in_library,
        FullscreenKind::Exclusive => true,
    }
}

/// Whether a location notice (`EVENT_OBJECT_LOCATIONCHANGE`) is about the front window itself,
/// not about its caret, the pointer, one of its controls or another window.
pub fn about_front_window(id_object: i32, notice: u64, front: u64) -> bool {
    id_object == 0 && notice != 0 && notice == front
}

/// Whether the full screen of the front window is news: `last` is what was told before.
pub fn is_news(last: Option<(u64, FullscreenKind)>, now: (u64, FullscreenKind)) -> bool {
    last != Some(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: IRect = IRect {
        left: 0,
        top: 0,
        right: 3840,
        bottom: 2160,
    };

    fn facts(window: IRect, state: Option<i32>, caption: bool, shell: bool) -> FullscreenFacts {
        FullscreenFacts {
            notification_state: state,
            window,
            monitor: MON,
            has_caption: caption,
            is_shell: shell,
        }
    }

    #[test]
    fn only_the_front_window_itself_is_looked_at_again() {
        // OBJID_WINDOW is 0; the caret is -8, the pointer -9, a client area -4
        assert!(about_front_window(0, 8, 8));
        for part in [-4, -8, -9, 1] {
            assert!(!about_front_window(part, 8, 8), "{part}");
        }
        assert!(!about_front_window(0, 8, 16), "another window is in front");
        assert!(!about_front_window(0, 0, 0));
    }

    #[test]
    fn a_front_window_that_only_moves_is_no_news() {
        let windowed = (8, FullscreenKind::None);
        let full = (8, FullscreenKind::Borderless);
        assert!(!is_news(Some(windowed), windowed));
        assert!(is_news(Some(windowed), full), "it entered full screen");
        assert!(is_news(Some(full), windowed), "it left full screen");
        assert!(is_news(Some(full), (8, FullscreenKind::Exclusive)));
        assert!(is_news(None, windowed));
    }

    #[test]
    fn d3d_state_is_exclusive() {
        let f = facts(MON, Some(QUNS_RUNNING_D3D_FULL_SCREEN), false, false);
        assert_eq!(classify_fullscreen(&f), FullscreenKind::Exclusive);
    }

    #[test]
    fn captionless_window_covering_the_monitor_is_borderless() {
        assert_eq!(
            classify_fullscreen(&facts(MON, Some(1), false, false)),
            FullscreenKind::Borderless
        );
        // a game window a few pixels larger than the monitor still covers it
        let big = IRect {
            left: -8,
            top: -8,
            right: 3848,
            bottom: 2168,
        };
        assert_eq!(
            classify_fullscreen(&facts(big, None, false, false)),
            FullscreenKind::Borderless
        );
    }

    #[test]
    fn maximised_normal_window_is_not_fullscreen() {
        let work = IRect {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2120,
        };
        assert_eq!(
            classify_fullscreen(&facts(work, Some(1), true, false)),
            FullscreenKind::None
        );
        // autohide taskbar: covers the monitor but has a caption and the shell is not busy
        assert_eq!(
            classify_fullscreen(&facts(MON, Some(1), true, false)),
            FullscreenKind::None
        );
    }

    #[test]
    fn presentation_mode_with_caption_counts() {
        assert_eq!(
            classify_fullscreen(&facts(MON, Some(QUNS_PRESENTATION_MODE), true, false)),
            FullscreenKind::Borderless
        );
    }

    #[test]
    fn desktop_and_taskbar_never_count() {
        assert_eq!(
            classify_fullscreen(&facts(MON, Some(QUNS_RUNNING_D3D_FULL_SCREEN), false, true)),
            FullscreenKind::None
        );
    }

    #[test]
    fn the_desktop_and_the_taskbars_are_shell_classes() {
        for c in ["Progman", "WorkerW", "#32769", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
            assert!(is_shell_class(c), "{c}");
        }
        for c in ["Chrome_WidgetWin_1", "UnrealWindow", "", "progman"] {
            assert!(!is_shell_class(c), "{c}");
        }
    }

    #[test]
    fn the_desktop_covering_the_monitor_is_none_even_when_the_shell_is_busy() {
        assert_eq!(
            classify_fullscreen(&facts(MON, Some(QUNS_BUSY), false, true)),
            FullscreenKind::None
        );
        assert_eq!(
            classify_fullscreen(&facts(MON, Some(QUNS_PRESENTATION_MODE), false, true)),
            FullscreenKind::None
        );
    }

    #[test]
    fn small_window_is_none() {
        let w = IRect {
            left: 100,
            top: 100,
            right: 900,
            bottom: 700,
        };
        assert_eq!(
            classify_fullscreen(&facts(w, Some(1), false, false)),
            FullscreenKind::None
        );
    }

    #[test]
    fn games_are_known_by_their_folder_or_by_owning_the_screen() {
        assert!(in_game_library(r"D:\SteamLibrary\steamapps\common\Chivalry 2\game.exe"));
        assert!(in_game_library(r"C:\Program Files\Epic Games\Fortnite\game.exe"));
        assert!(!in_game_library(r"C:\Program Files (x86)\Epic Games\Launcher\Portal\x.exe"));
        assert!(!in_game_library(r"C:\Program Files\VideoLAN\VLC\vlc.exe"));
        assert!(looks_like_game(FullscreenKind::Exclusive, false));
        assert!(looks_like_game(FullscreenKind::Borderless, true));
        assert!(!looks_like_game(FullscreenKind::Borderless, false));
        assert!(!looks_like_game(FullscreenKind::None, true));
    }
}

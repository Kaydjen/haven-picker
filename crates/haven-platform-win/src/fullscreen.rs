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
}

//! `Foreground` from `KWin`'s window list.

use std::path::Path;
use std::sync::{Arc, PoisonError};
use std::time::Instant;

use haven_api::{Foreground, ForegroundInfo, FullscreenKind};

use super::games;
use super::windows::Window;
use crate::wayland::WaylandThread;

pub struct KdeForeground {
    wayland: Arc<WaylandThread>,
}

impl KdeForeground {
    pub(crate) fn new(wayland: Arc<WaylandThread>) -> Self {
        Self { wayland }
    }
}

/// The file name of the program of `pid`; the short name of the process where the path is not
/// ours to read.
fn exe_of(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let dir = Path::new("/proc").join(pid.to_string());
    if let Ok(path) = std::fs::read_link(dir.join("exe"))
        && let Some(name) = path.file_name()
    {
        let name = name.to_string_lossy();
        return Some(name.trim_end_matches(" (deleted)").to_owned());
    }
    let comm = std::fs::read_to_string(dir.join("comm")).ok()?;
    Some(comm.trim_end().to_owned())
}

pub(crate) fn front_info(window: Window) -> ForegroundInfo {
    let app_id = Some(window.app_id).filter(|id| !id.is_empty());
    let exe = exe_of(window.pid)
        .or_else(|| app_id.clone())
        .unwrap_or_default();
    ForegroundInfo {
        game: window.fullscreen && games::is_game(window.pid, &exe, app_id.as_deref()),
        exe,
        app_id,
        title: window.title,
        window: window.id,
        fullscreen: if window.fullscreen {
            FullscreenKind::Borderless
        } else {
            FullscreenKind::None
        },
        elevated: false,
    }
}

impl Foreground for KdeForeground {
    fn current(&self) -> Option<ForegroundInfo> {
        self.wayland
            .shared
            .front
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .current(Instant::now())
            .map(front_info)
    }
}

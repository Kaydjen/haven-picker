//! Change signals of the applications folders and the user's folders (inotify). Each one only
//! sends `Trigger::Debounced`; the scanner waits for quiet before it scans.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher as _};

use super::{Dirs, apps};
use crate::engine::{Config, Trigger};

/// Folders that change the index when something is added or removed: each with the number of
/// levels the scan reads.
pub fn watch_dirs(cfg: &Config, dirs: &Dirs) -> Vec<(PathBuf, u32)> {
    let mut v = Vec::new();
    if cfg.system_sources {
        v.extend(dirs.data().map(|d| (d.join("applications"), apps::DEPTH)));
    }
    v.extend(cfg.folders.iter().map(|d| (d.clone(), apps::FOLDER_DEPTH)));
    v
}

enum Message {
    Changed(notify::Result<Event>),
    Stop,
}

/// Watches the folders on its own thread until dropped.
pub struct Watcher {
    stop: Sender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    /// The watches are in place when this returns.
    pub fn start(wanted: Vec<(PathBuf, u32)>, tx: Sender<Trigger>) -> Option<Self> {
        let (events, rx) = mpsc::channel();
        let handler = events.clone();
        let inotify = notify::recommended_watcher(move |e| {
            let _ = handler.send(Message::Changed(e));
        });
        let inotify = match inotify {
            Ok(w) => w,
            Err(e) => {
                crate::log_warn(&format!("cannot watch for changes: {e}"));
                return None;
            }
        };
        let mut watches = Watches {
            inotify,
            wanted,
            set: HashSet::new(),
        };
        watches.sync();
        let thread = thread::Builder::new()
            .name("launcher-watch".into())
            .spawn(move || {
                while let Ok(Message::Changed(event)) = rx.recv() {
                    let changed = match event {
                        Ok(e) => watches.changed(&e),
                        Err(_) => true,
                    };
                    if changed && tx.send(Trigger::Debounced).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            stop: events,
            thread: Some(thread),
        })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self.stop.send(Message::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// One inotify watch for each folder that a scan reads, so that a large tree below a user's
/// folder costs nothing.
struct Watches {
    inotify: RecommendedWatcher,
    wanted: Vec<(PathBuf, u32)>,
    set: HashSet<PathBuf>,
}

fn with_subfolders(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    out.push(dir.to_path_buf());
    if depth <= 1 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for p in rd.flatten().map(|e| e.path()) {
        if p.is_dir() {
            with_subfolders(&p, depth - 1, out);
        }
    }
}

impl Watches {
    /// Watches what is not watched yet. For a wanted folder that is not there, the nearest
    /// folder above it is watched, to see it appear.
    fn sync(&mut self) {
        let mut folders = Vec::new();
        for (dir, depth) in &self.wanted {
            if dir.is_dir() {
                with_subfolders(dir, *depth, &mut folders);
            } else {
                folders.extend(
                    dir.ancestors()
                        .skip(1)
                        .find(|p| p.is_dir())
                        .map(Path::to_path_buf),
                );
            }
        }
        for path in folders {
            if self.set.contains(&path) {
                continue;
            }
            match self.inotify.watch(&path, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    self.set.insert(path);
                }
                Err(e) => crate::log_warn(&format!("cannot watch {}: {e}", path.display())),
            }
        }
    }

    /// Whether the event may change the index; keeps the watches in step with the folders.
    fn changed(&mut self, event: &Event) -> bool {
        // Reading a file is an event too, and every scan reads them.
        if event.kind.is_access() {
            return false;
        }
        let concerns = |p: &Path| {
            self.wanted
                .iter()
                .any(|(w, _)| p.starts_with(w) || w.starts_with(p))
        };
        if !event.paths.is_empty() && !event.paths.iter().any(|p| concerns(p)) {
            return false;
        }
        // A watched folder came, went or was replaced: watch it anew.
        for p in &event.paths {
            if self.set.remove(p) {
                let _ = self.inotify.unwatch(p);
            }
        }
        self.sync();
        true
    }
}

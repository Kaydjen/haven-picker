//! What a haven on Linux leaves for its guard: a small file per process in the runtime folder
//! with the heartbeat counter and the mark of a normal end. The file is written in place, so a
//! reader never finds it half made, and it outlives its process.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::instance::InstanceId;

const SUFFIX: &str = ".vitals";

/// The counter (8 bytes), then the mark (1 byte).
const MARK_AT: u64 = 8;
const LEN: usize = 9;

/// The file of the haven `pid` of this instance.
pub fn path(dir: &Path, id: &InstanceId, pid: u32) -> PathBuf {
    dir.join(format!("{}.{pid}{SUFFIX}", id.pipe_name()))
}

/// The writing side, held by haven itself.
#[derive(Debug)]
pub struct Vitals {
    file: File,
    beats: AtomicU64,
}

impl Vitals {
    pub fn create(path: &Path) -> io::Result<Self> {
        // A new file, never the old one: its guard may still be reading it.
        match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all_at(&[0; LEN], 0)?;
        Ok(Self {
            file,
            beats: AtomicU64::new(0),
        })
    }

    pub fn beat(&self) {
        let beats = self.beats.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.file.write_all_at(&beats.to_le_bytes(), 0);
    }

    /// Marks the end that is about to come as a normal one.
    pub fn quitting(&self) {
        if let Err(e) = self.file.write_all_at(&[1], MARK_AT) {
            tracing::warn!("guard: cannot mark the normal end: {e}");
        }
    }
}

/// What the file says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub beats: u64,
    pub quit: bool,
}

pub fn read(file: &File) -> Option<Seen> {
    let mut bytes = [0; LEN];
    file.read_exact_at(&mut bytes, 0).ok()?;
    let (beats, mark) = bytes.split_first_chunk::<8>()?;
    Some(Seen {
        beats: u64::from_le_bytes(*beats),
        quit: mark == [1],
    })
}

/// Removes what ended havens of this instance left. Other files are not touched.
pub fn sweep(dir: &Path, id: &InstanceId, alive: impl Fn(u32) -> bool) {
    let prefix = format!("{}.", id.pipe_name());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let pid = name
            .to_str()
            .and_then(|n| n.strip_prefix(&prefix))
            .and_then(|n| n.strip_suffix(SUFFIX))
            .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u32>().ok());
        if pid.is_some_and(|pid| !alive(pid)) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn seen(path: &Path) -> Option<Seen> {
        read(&File::open(path).unwrap())
    }

    #[test]
    fn beats_and_the_mark_are_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = path(dir.path(), &InstanceId::new(Some("v")), 7);
        let vitals = Vitals::create(&path).unwrap();
        assert_eq!(seen(&path), Some(Seen { beats: 0, quit: false }));
        vitals.beat();
        vitals.beat();
        assert_eq!(seen(&path), Some(Seen { beats: 2, quit: false }));
        vitals.quitting();
        assert_eq!(seen(&path), Some(Seen { beats: 2, quit: true }));
    }

    #[test]
    fn a_new_file_leaves_an_open_reader_with_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.vitals");
        let old = Vitals::create(&path).unwrap();
        old.quitting();
        let reader = File::open(&path).unwrap();
        let _new = Vitals::create(&path).unwrap();
        assert!(read(&reader).unwrap().quit);
        assert!(!seen(&path).unwrap().quit);
    }

    #[test]
    fn only_the_files_of_ended_havens_of_this_instance_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let id = InstanceId::new(Some("v"));
        let other = InstanceId::new(Some("v-two"));
        let ended = path(dir.path(), &id, 10);
        let running = path(dir.path(), &id, 11);
        let kept = [
            running.clone(),
            path(dir.path(), &other, 10),
            dir.path().join(format!("{}.lock", id.pipe_name())),
            dir.path().join(format!("{}.abc.vitals", id.pipe_name())),
            dir.path().join("someone.10.vitals"),
        ];
        for file in kept.iter().chain([&ended]) {
            fs::write(file, "x").unwrap();
        }
        sweep(dir.path(), &id, |pid| pid == 11);
        assert!(!ended.exists());
        assert!(kept.iter().all(|f| f.exists()));
    }
}

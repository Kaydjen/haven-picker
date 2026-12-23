//! Disk cache: the index (with the icon file names) and the launch history, in the data folder.
//! Every write goes to a temporary file first and is renamed over the old one.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::Entry;
use crate::stats::Stats;

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    entries: Vec<Entry>,
}

#[cfg(target_os = "linux")]
pub fn default_dir() -> PathBuf {
    let absolute = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let state = absolute("XDG_STATE_HOME")
        .or_else(|| absolute("HOME").map(|h| h.join(".local/state")))
        // Without a home: beside the plugin, which is its working folder.
        .unwrap_or_else(|| PathBuf::from("state"));
    state.join("haven").join("launcher")
}

#[cfg(not(target_os = "linux"))]
pub fn default_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    base.join("haven").join("state").join("launcher")
}

pub fn icons_dir(data: &Path) -> PathBuf {
    data.join("icons")
}

/// Writes `bytes` to `path` so that a reader never sees half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let mut f = fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)
}

pub fn save_index(data: &Path, entries: &[Entry]) -> std::io::Result<()> {
    let file = IndexFile { version: VERSION, entries: entries.to_vec() };
    let bytes = serde_json::to_vec(&file).map_err(std::io::Error::other)?;
    write_atomic(&data.join("index.json"), &bytes)
}

/// The cached index, prepared for matching; `None` when there is none or it is unreadable.
pub fn load_index(data: &Path) -> Option<Vec<Entry>> {
    let bytes = fs::read(data.join("index.json")).ok()?;
    let file: IndexFile = serde_json::from_slice(&bytes).ok()?;
    if file.version != VERSION {
        return None;
    }
    let mut entries = file.entries;
    for e in &mut entries {
        e.prepare();
    }
    Some(entries)
}

pub fn save_stats(data: &Path, stats: &Stats) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(stats).map_err(std::io::Error::other)?;
    write_atomic(&data.join("stats.json"), &bytes)
}

pub fn load_stats(data: &Path) -> Stats {
    fs::read(data.join("stats.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matching::tests::fake_index;

    #[test]
    fn index_and_stats_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut idx = fake_index();
        idx[3].icon = Some("abc.png".to_owned());
        idx[3].first_seen = 77;
        save_index(dir.path(), &idx).unwrap();
        let back = load_index(dir.path()).unwrap();
        assert_eq!(back.len(), idx.len());
        assert_eq!(back[3].key, idx[3].key);
        assert_eq!(back[3].icon.as_deref(), Some("abc.png"));
        assert_eq!(back[3].first_seen, 77);
        assert_eq!(back[3].aliases, idx[3].aliases);
        // The matching data is rebuilt on load.
        assert_eq!(back[3].prep.cands.len(), idx[3].prep.cands.len());
        assert!(!dir.path().join("index.tmp").exists());

        let mut s = Stats::default();
        s.record("k", "vsc", 100);
        save_stats(dir.path(), &s).unwrap();
        let s2 = load_stats(dir.path());
        assert_eq!(s2.queries.get("vsc").map(|q| q.0.as_str()), Some("k"));
        assert!((s2.launches["k"].count - 1.0).abs() < 1e-9);
    }

    #[test]
    fn broken_cache_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("index.json"), b"{not json").unwrap();
        assert!(load_index(dir.path()).is_none());
        assert!(load_stats(dir.path()).launches.is_empty());
    }
}

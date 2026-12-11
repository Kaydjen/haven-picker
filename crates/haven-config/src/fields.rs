//! The typing fields that survive a restart: pinned fields (text, place) and the text of the
//! menu field. They live in `state/fields.toml`, apart from the user's `config.toml`.

use std::fs;

use haven_api::FieldsSnapshot;

use crate::io::{ConfigDirs, IoError, atomic_write};

const FIELDS_FILE: &str = "fields.toml";

impl ConfigDirs {
    pub fn fields_file(&self) -> std::path::PathBuf {
        self.state_dir().join(FIELDS_FILE)
    }
}

/// Writes the snapshot (a temporary file, then a rename).
pub fn save_fields(dirs: &ConfigDirs, snapshot: &FieldsSnapshot) -> Result<(), IoError> {
    let text = toml::to_string_pretty(snapshot).map_err(|e| IoError::Io {
        path: dirs.fields_file(),
        source: std::io::Error::other(e.to_string()),
    })?;
    atomic_write(&dirs.fields_file(), text.as_bytes())
}

/// Reads the saved snapshot. A missing or unreadable file gives `None`: the fields start empty.
pub fn load_fields(dirs: &ConfigDirs) -> Option<FieldsSnapshot> {
    let text = fs::read_to_string(dirs.fields_file()).ok()?;
    toml::from_str(&text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use haven_api::{FieldId, PinnedField, Point};

    fn sample() -> FieldsSnapshot {
        FieldsSnapshot {
            menu_text: "calc".into(),
            pinned: vec![
                PinnedField {
                    id: FieldId(3),
                    text: "first \"quoted\"\nline".into(),
                    pos: Point::new(120.0, 40.5),
                    monitor: "2".into(),
                },
                PinnedField {
                    id: FieldId(4),
                    text: String::new(),
                    pos: Point::new(-1920.0, 10.0),
                    monitor: String::new(),
                },
            ],
            next_id: 5,
        }
    }

    #[test]
    fn a_snapshot_round_trips_through_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = ConfigDirs::new(tmp.path());
        assert_eq!(load_fields(&dirs), None);
        save_fields(&dirs, &sample()).unwrap();
        assert_eq!(load_fields(&dirs), Some(sample()));
        // no temporary file is left behind
        let names: Vec<_> = fs::read_dir(dirs.state_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("fields.toml")]);
    }

    #[test]
    fn an_unpinned_field_is_gone_after_the_next_save() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = ConfigDirs::new(tmp.path());
        let mut s = sample();
        save_fields(&dirs, &s).unwrap();
        s.pinned.remove(0);
        save_fields(&dirs, &s).unwrap();
        assert_eq!(load_fields(&dirs).unwrap().pinned.len(), 1);
    }

    #[test]
    fn a_broken_file_starts_the_fields_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = ConfigDirs::new(tmp.path());
        fs::create_dir_all(dirs.state_dir()).unwrap();
        fs::write(dirs.fields_file(), "pinned = [[[").unwrap();
        assert_eq!(load_fields(&dirs), None);
    }
}

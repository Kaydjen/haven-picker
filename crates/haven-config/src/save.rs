//! Writing edits into the user's `config.toml` without losing anything: the file is read again,
//! the result is checked with the same `parse` haven loads it with, and it replaces the old file
//! by a rename. After any error the file is as it was.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use haven_api::{Issue, IssueKind, Os, Scope, Severity};

use crate::edit::{self, Edit, EditError};
use crate::io::ConfigDirs;
use crate::parse;

/// The file as it was before the settings window first wrote; made once, kept for good.
pub const BACKUP_FILE: &str = "config.before-settings-window.toml";
/// The text with a mistake that was last replaced by going back to a good one.
pub const BROKEN_FILE: &str = "config.broken.toml";

impl ConfigDirs {
    pub fn backup_file(&self) -> PathBuf {
        self.state_dir().join(BACKUP_FILE)
    }

    pub fn broken_file(&self) -> PathBuf {
        self.state_dir().join(BROKEN_FILE)
    }
}

#[derive(Debug, Clone)]
pub struct Saved {
    /// The text now in the file: what to pass as `seen` next time.
    pub text: String,
    /// What `parse` says about it (problems that were there before included).
    pub issues: Vec<Issue>,
}

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    /// The file could not be loaded before the edit; `Issue::line` says where.
    #[error("config.toml has a mistake")]
    Broken { issues: Vec<Issue> },
    /// The result would be refused, or would dim a menu or item, or hold a value that is
    /// ignored. `issues` holds only what the edit would add.
    #[error("the change is not valid")]
    Rejected { issues: Vec<Issue> },
    #[error(transparent)]
    Edit(#[from] EditError),
    /// The file is not what the caller last saw; `text` is what it holds now.
    #[error("config.toml was changed outside")]
    ChangedOutside { text: String },
    #[error("{path}: no permission to write")]
    ReadOnly { path: PathBuf, source: io::Error },
    #[error("{path}: the disk is full")]
    DiskFull { path: PathBuf, source: io::Error },
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
}

fn fail(path: &Path) -> impl FnOnce(io::Error) -> SaveError + '_ {
    move |source| {
        let path = path.to_owned();
        match source.kind() {
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
                SaveError::ReadOnly { path, source }
            }
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
                SaveError::DiskFull { path, source }
            }
            _ => SaveError::Io { path, source },
        }
    }
}

/// Apply `edits` to `config.toml`, if it still holds `seen`. A symbolic link stays a link: the
/// file it points to is replaced.
pub fn save(dirs: &ConfigDirs, os: Os, seen: &str, edits: &[Edit]) -> Result<Saved, SaveError> {
    save_with(dirs, os, seen, edits, Write::write_all)
}

type Writer<'a> = &'a dyn Fn(&mut File, &[u8]) -> io::Result<()>;

fn save_with(
    dirs: &ConfigDirs,
    os: Os,
    seen: &str,
    edits: &[Edit],
    write: impl Fn(&mut File, &[u8]) -> io::Result<()>,
) -> Result<Saved, SaveError> {
    let file = dirs.config_file();
    let real = fs::canonicalize(&file).map_err(fail(&file))?;
    unchanged(&real, seen.as_bytes())?;

    let before = parse(seen, os).map_err(|issues| SaveError::Broken { issues })?;
    let text = edit::apply(seen, edits)?;
    let after = parse(&text, os).map_err(|issues| SaveError::Rejected { issues })?;
    let added = new_problems(&before.issues, &after.issues, edits);
    if !added.is_empty() {
        return Err(SaveError::Rejected { issues: added });
    }
    let saved = Saved {
        text,
        issues: after.issues,
    };
    if saved.text == seen {
        return Ok(saved);
    }
    swap(dirs, &real, seen.as_bytes(), saved.text.as_bytes(), &write)?;
    Ok(saved)
}

/// Put exactly the bytes `to` into `config.toml`, if it still holds `seen`: undo, redo and going
/// back to a good text. A text haven would refuse is written only when `may_be_broken`, which is
/// for bringing back one that stood in the file before.
pub fn replace(
    dirs: &ConfigDirs,
    os: Os,
    seen: &[u8],
    to: &[u8],
    may_be_broken: bool,
) -> Result<Saved, SaveError> {
    let file = dirs.config_file();
    let real = fs::canonicalize(&file).map_err(fail(&file))?;
    unchanged(&real, seen)?;

    let text = String::from_utf8_lossy(to).into_owned();
    let issues = match parse(&text, os) {
        Ok(parsed) => parsed.issues,
        Err(issues) if may_be_broken => issues,
        Err(issues) => return Err(SaveError::Rejected { issues }),
    };
    if to != seen {
        swap(dirs, &real, seen, to, &Write::write_all)?;
    }
    Ok(Saved { text, issues })
}

/// Keep a text that is about to be replaced because it has a mistake, in place of the one kept
/// before.
pub fn keep_broken(dirs: &ConfigDirs, bytes: &[u8]) -> Result<(), SaveError> {
    let file = dirs.config_file();
    let permissions = fs::metadata(&file).map_err(fail(&file))?.permissions();
    put_in_state(dirs, &dirs.broken_file(), bytes, &permissions, &Write::write_all)
}

/// Replace `real`, the file behind `config.toml`, by `to`.
fn swap(
    dirs: &ConfigDirs,
    real: &Path,
    seen: &[u8],
    to: &[u8],
    write: Writer<'_>,
) -> Result<(), SaveError> {
    let file = dirs.config_file();
    // A rename would replace a read-only file as well: ask the file itself.
    let permissions = fs::metadata(real).map_err(fail(real))?.permissions();
    if permissions.readonly() {
        return Err(fail(real)(ErrorKind::PermissionDenied.into()));
    }
    OpenOptions::new()
        .write(true)
        .open(real)
        .map_err(fail(real))?;

    back_up(dirs, seen, &permissions, write)?;

    let temp = write_temp(real, to, &permissions, write).map_err(fail(real))?;
    // An editor that saves between this check and the rename loses its change: the two calls
    // follow each other directly, but no file system call compares and replaces in one step.
    let result = match fs::canonicalize(&file) {
        Ok(now) if now == real => {
            unchanged(real, seen).and_then(|()| fs::rename(&temp, real).map_err(fail(real)))
        }
        Ok(now) => Err(SaveError::ChangedOutside {
            text: String::from_utf8_lossy(&fs::read(&now).map_err(fail(&now))?).into_owned(),
        }),
        Err(e) => Err(fail(&file)(e)),
    };
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn unchanged(path: &Path, seen: &[u8]) -> Result<(), SaveError> {
    let now = fs::read(path).map_err(fail(path))?;
    if now == seen {
        Ok(())
    } else {
        Err(SaveError::ChangedOutside {
            text: String::from_utf8_lossy(&now).into_owned(),
        })
    }
}

/// A new file beside `target` holding `bytes`, on disk. Nothing is left when it fails.
fn write_temp(
    target: &Path,
    bytes: &[u8],
    permissions: &Permissions,
    write: Writer<'_>,
) -> io::Result<PathBuf> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut name = std::ffi::OsString::from(".");
    name.push(target.file_name().unwrap_or_default());
    name.push(format!(
        ".{}-{nanos}-{}.tmp",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    ));
    let temp = target.with_file_name(name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let done = file
        .set_permissions(permissions.clone())
        .and_then(|()| write(&mut file, bytes))
        .and_then(|()| file.sync_all());
    drop(file);
    match done {
        Ok(()) => Ok(temp),
        Err(e) => {
            let _ = fs::remove_file(&temp);
            Err(e)
        }
    }
}

fn back_up(
    dirs: &ConfigDirs,
    bytes: &[u8],
    permissions: &Permissions,
    write: Writer<'_>,
) -> Result<(), SaveError> {
    let path = dirs.backup_file();
    if path.try_exists().map_err(fail(&path))? {
        return Ok(());
    }
    put_in_state(dirs, &path, bytes, permissions, write)
}

fn put_in_state(
    dirs: &ConfigDirs,
    path: &Path,
    bytes: &[u8],
    permissions: &Permissions,
    write: Writer<'_>,
) -> Result<(), SaveError> {
    let state = dirs.state_dir();
    fs::create_dir_all(&state).map_err(fail(&state))?;
    let temp = write_temp(path, bytes, permissions, write).map_err(fail(path))?;
    fs::rename(&temp, path).map_err(|e| {
        let _ = fs::remove_file(&temp);
        fail(path)(e)
    })
}

/// Problems of `after` that `before` did not have: errors (a dimmed menu or item) and ignored
/// values. Compared by menu and message, which stay the same when items move.
fn new_problems(before: &[Issue], after: &[Issue], edits: &[Edit]) -> Vec<Issue> {
    // Unknown keys are the user's to keep, and `quick_key` travels with a copied item.
    let matters = |i: &&Issue| {
        i.severity == Severity::Error
            || (i.kind != IssueKind::UnknownKey && !i.path.ends_with(".quick_key"))
    };
    let key = |i: &Issue| {
        let menu = match &i.scope {
            Scope::Menu { menu } | Scope::Slot { menu, .. } => menu.clone(),
            Scope::File => i.path.clone(),
        };
        (menu, i.message.clone())
    };
    let mut old: BTreeMap<(String, String), usize> = BTreeMap::new();
    for issue in before.iter().filter(matters) {
        let (mut menu, mut message) = key(issue);
        for edit in edits {
            if let Edit::RenameMenu { from, to } = edit {
                if menu == *from {
                    menu.clone_from(to);
                }
                message = message.replace(&format!("menu `{from}`"), &format!("menu `{to}`"));
            }
        }
        *old.entry((menu, message)).or_default() += 1;
    }
    after
        .iter()
        .filter(matters)
        .filter(|i| match old.get_mut(&key(i)) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::STARTER_CONFIG_TOML as STARTER;
    use crate::edit::Val;

    fn setup() -> (tempfile::TempDir, ConfigDirs) {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = ConfigDirs::new(tmp.path());
        fs::write(dirs.config_file(), STARTER).unwrap();
        (tmp, dirs)
    }

    fn change() -> Vec<Edit> {
        vec![Edit::Set {
            path: vec!["menus".into(), "main".into(), "scale".into()],
            value: Val::Float(1.5),
        }]
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_full_disk_leaves_the_file_and_no_temporary_one() {
        // The first write is the backup, the second the new file: fail each in turn.
        for failing in 0..2 {
            let (tmp, dirs) = setup();
            let calls = AtomicU32::new(0);
            let error = save_with(&dirs, Os::Linux, STARTER, &change(), |file, bytes| {
                if calls.fetch_add(1, Ordering::Relaxed) == failing {
                    file.write_all(&bytes[..bytes.len() / 2])?;
                    return Err(ErrorKind::StorageFull.into());
                }
                file.write_all(bytes)
            })
            .unwrap_err();
            assert!(matches!(error, SaveError::DiskFull { .. }), "{error:?}");
            assert_eq!(fs::read_to_string(dirs.config_file()).unwrap(), STARTER);
            if failing == 0 {
                assert_eq!(files(tmp.path()), ["config.toml", "state"]);
                assert_eq!(files(&dirs.state_dir()), [""; 0]);
            } else {
                assert_eq!(files(tmp.path()), ["config.toml", "state"]);
                assert_eq!(files(&dirs.state_dir()), [BACKUP_FILE]);
                assert_eq!(fs::read_to_string(dirs.backup_file()).unwrap(), STARTER);
            }
        }
    }

    #[test]
    fn a_change_between_reading_and_renaming_wins() {
        let (tmp, dirs) = setup();
        let outside = format!("{STARTER}# saved by an editor\n");
        let error = save_with(&dirs, Os::Linux, STARTER, &change(), |file, bytes| {
            fs::write(dirs.config_file(), &outside)?;
            file.write_all(bytes)
        })
        .unwrap_err();
        assert!(
            matches!(&error, SaveError::ChangedOutside { text } if *text == outside),
            "{error:?}"
        );
        assert_eq!(fs::read_to_string(dirs.config_file()).unwrap(), outside);
        assert_eq!(files(tmp.path()), ["config.toml", "state"]);
    }

    #[test]
    fn replacing_restores_bytes_and_refuses_a_broken_text() {
        let (tmp, dirs) = setup();
        let broken = b"not toml [\r\n\xff";
        let error = replace(&dirs, Os::Linux, STARTER.as_bytes(), broken, false).unwrap_err();
        assert!(matches!(error, SaveError::Rejected { .. }), "{error:?}");
        assert_eq!(fs::read_to_string(dirs.config_file()).unwrap(), STARTER);

        replace(&dirs, Os::Linux, STARTER.as_bytes(), broken, true).unwrap();
        assert_eq!(fs::read(dirs.config_file()).unwrap(), broken);
        keep_broken(&dirs, broken).unwrap();
        assert_eq!(fs::read(dirs.broken_file()).unwrap(), broken);

        replace(&dirs, Os::Linux, broken, STARTER.as_bytes(), false).unwrap();
        assert_eq!(fs::read_to_string(dirs.config_file()).unwrap(), STARTER);
        assert_eq!(files(tmp.path()), ["config.toml", "state"]);
    }

    #[test]
    fn replacing_leaves_a_change_from_outside_alone() {
        let (_tmp, dirs) = setup();
        let other = format!("{STARTER}# saved by an editor\n");
        fs::write(dirs.config_file(), &other).unwrap();
        let error = replace(&dirs, Os::Linux, STARTER.as_bytes(), b"", true).unwrap_err();
        assert!(
            matches!(&error, SaveError::ChangedOutside { text } if *text == other),
            "{error:?}"
        );
        assert_eq!(fs::read_to_string(dirs.config_file()).unwrap(), other);
    }
}

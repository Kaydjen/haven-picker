//! haven in the menu of applications: a desktop entry that runs `haven launch`, and the picture
//! in the user's icon theme. Written and removed only at the user's request.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub use crate::desktop_entry::Status;
use crate::desktop_entry::{self as desktop, Found, GROUP, foreign, look, plain};
use crate::guard_linux::own_exe;

/// The key that says the entry is haven's own.
const OURS: &str = "X-Haven-Menu";
/// The text chunk that says an icon file is haven's own.
const OUR_ICON: &str = "X-Haven-Icon";
/// The sizes the picture is written in.
const SIZES: [u32; 9] = [16, 22, 24, 32, 48, 64, 128, 256, 512];

/// The data folder of the user.
pub fn dir() -> Result<PathBuf, String> {
    desktop::user_dir("XDG_DATA_HOME", ".local/share")
}

/// What the entry starts.
#[derive(Debug, Clone)]
pub struct Entry {
    pub exe: PathBuf,
    pub config_dir: Option<PathBuf>,
}

impl Entry {
    /// The entry and the icon have one name, so another instance cannot have its own.
    pub fn only_the_usual_haven(instance: Option<&str>) -> Result<(), String> {
        match instance.filter(|i| !i.is_empty()) {
            None => Ok(()),
            Some(_) => {
                Err("the menu entry is only for the usual haven; leave out --instance".into())
            }
        }
    }

    /// The running binary with the config folder it was given.
    pub fn of_this_process(
        instance: Option<&str>,
        config_dir: Option<&Path>,
    ) -> Result<Self, String> {
        Self::only_the_usual_haven(instance)?;
        Ok(Self {
            exe: own_exe().map_err(|e| e.to_string())?,
            config_dir: config_dir
                .map(std::path::absolute)
                .transpose()
                .map_err(|e| e.to_string())?,
        })
    }

    fn text(&self) -> Result<String, String> {
        let mut args = vec!["launch"];
        if let Some(dir) = &self.config_dir {
            args.extend(["--config-dir", plain(dir.to_str())?]);
        }
        let exec = desktop::exec(&self.exe, &args)?;
        Ok(format!(
            "{GROUP}\nType=Application\nName=haven\nComment=Hotkey radial menu\n\
             Exec={exec}\nIcon=haven\nCategories=Utility;\nStartupWMClass=haven\n\
             Terminal=false\n{OURS}=true\n"
        ))
    }
}

/// What [`turn_on`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub entry: PathBuf,
    /// Icon files of others that were in the way.
    pub kept: Vec<PathBuf>,
}

impl fmt::Display for Written {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "on: {}", self.entry.display())?;
        for path in &self.kept {
            write!(f, "\n{}", foreign(path))?;
        }
        Ok(())
    }
}

fn entry_file(data: &Path) -> PathBuf {
    data.join("applications/haven.desktop")
}

fn theme(data: &Path) -> PathBuf {
    data.join("icons/hicolor")
}

fn icon_file(data: &Path, size: u32) -> PathBuf {
    theme(data).join(format!("{size}x{size}/apps/haven.png"))
}

/// Whether something that haven did not write is at `path`.
fn foreign_icon(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Err(e) => e.kind() != io::ErrorKind::NotFound,
        Ok(found) => {
            !found.is_file()
                || !fs::read(path).is_ok_and(|file| haven_icon::has_text(&file, OUR_ICON))
        }
    }
}

/// The desktop looks at the folder of the theme to see whether its icons have changed.
fn touch_theme(data: &Path) {
    let _ = fs::File::open(theme(data)).and_then(|f| f.set_modified(SystemTime::now()));
}

/// Writes the icons and the entry, replacing haven's earlier ones.
pub fn turn_on(data: &Path, entry: &Entry) -> Result<Written, String> {
    let path = entry_file(data);
    if matches!(look(&path, OURS), Found::Foreign) {
        return Err(foreign(&path));
    }
    let text = entry.text()?;
    let mut kept = Vec::new();
    for size in SIZES {
        let icon = icon_file(data, size);
        if foreign_icon(&icon) {
            kept.push(icon);
            continue;
        }
        let file = haven_icon::png_file(size, OUR_ICON, "true").map_err(|e| e.to_string())?;
        desktop::write(&icon, &file)?;
    }
    touch_theme(data);
    desktop::write(&path, text.as_bytes())?;
    Ok(Written { entry: path, kept })
}

/// Removes haven's entry and icons; files of others stay.
pub fn turn_off(data: &Path) -> Result<(), String> {
    for size in SIZES {
        let icon = icon_file(data, size);
        if icon.exists() && !foreign_icon(&icon) {
            fs::remove_file(&icon).map_err(|e| format!("{}: {e}", icon.display()))?;
        }
    }
    touch_theme(data);
    desktop::remove(&entry_file(data), OURS)
}

pub fn status(data: &Path) -> Status {
    desktop::status(&entry_file(data), OURS)
}

/// Lets KDE read the entries and icons anew; elsewhere nobody listens, which is fine.
pub fn tell_desktop() {
    let _ = haven_platform_linux::icons_changed();
    let _ = haven_shell::spawn("kbuildsycoca6", &[], None, &BTreeMap::new());
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::desktop_entry::value;

    /// A temporary home with a program in a folder with spaces.
    fn home() -> (tempfile::TempDir, PathBuf, Entry) {
        let home = tempfile::tempdir().unwrap();
        let exe = home.path().join("my apps (new)").join("haven");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        let data = home.path().join("share");
        let entry = Entry {
            exe,
            config_dir: None,
        };
        (home, data, entry)
    }

    fn files(folder: &Path) -> usize {
        fs::read_dir(folder).map_or(0, |all| {
            all.map(|e| {
                let path = e.unwrap().path();
                if path.is_dir() { files(&path) } else { 1 }
            })
            .sum()
        })
    }

    #[test]
    fn on_writes_the_entry_and_the_icons_and_off_removes_them() {
        let (_home, data, entry) = home();
        assert_eq!(status(&data), Status::Off);
        turn_off(&data).unwrap();

        let written = turn_on(&data, &entry).unwrap();
        assert_eq!(written.entry, data.join("applications/haven.desktop"));
        assert_eq!(written.kept, Vec::<PathBuf>::new());
        let text = fs::read_to_string(&written.entry).unwrap();
        let exec = format!("\"{}\" launch", entry.exe.display());
        for (key, wanted) in [
            ("Name", "haven"),
            ("Exec", exec.as_str()),
            ("Icon", "haven"),
            ("Categories", "Utility;"),
            ("StartupWMClass", "haven"),
            ("Terminal", "false"),
        ] {
            assert_eq!(value(&text, key), Some(wanted), "{key}");
        }
        for size in SIZES {
            let file = fs::read(icon_file(&data, size)).unwrap();
            assert!(haven_icon::has_text(&file, OUR_ICON), "{size}");
            assert_eq!(haven_icon::rasterize(&file, size).unwrap().width(), size);
        }
        assert_eq!(status(&data), Status::On);
        turn_on(&data, &entry).unwrap();
        assert_eq!(files(&data), SIZES.len() + 1, "nothing is left aside");

        turn_off(&data).unwrap();
        assert_eq!(files(&data), 0);
        assert_eq!(status(&data), Status::Off);
    }

    #[test]
    fn the_config_folder_is_handed_on_and_a_missing_program_is_told() {
        let (_home, data, entry) = home();
        let entry = Entry {
            config_dir: Some("/c d".into()),
            ..entry
        };
        let path = turn_on(&data, &entry).unwrap().entry;
        let text = fs::read_to_string(path).unwrap();
        let exec = format!("\"{}\" launch --config-dir \"/c d\"", entry.exe.display());
        assert_eq!(value(&text, "Exec"), Some(exec.as_str()));
        fs::remove_file(&entry.exe).unwrap();
        assert_eq!(status(&data), Status::Broken(entry.exe));
    }

    #[test]
    fn a_foreign_entry_is_left_alone_and_nothing_else_is_written() {
        let (_home, data, entry) = home();
        let path = entry_file(&data);
        let theirs = "[Desktop Entry]\nExec=other\n";
        desktop::write(&path, theirs.as_bytes()).unwrap();
        assert_eq!(status(&data), Status::Foreign(path.clone()));
        assert!(turn_on(&data, &entry).is_err());
        assert!(turn_off(&data).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), theirs);
        assert_eq!(files(&data), 1);
    }

    #[test]
    fn a_foreign_icon_is_never_overwritten_or_removed() {
        let (_home, data, entry) = home();
        let theirs = icon_file(&data, 48);
        desktop::write(&theirs, b"their picture").unwrap();
        let written = turn_on(&data, &entry).unwrap();
        assert_eq!(written.kept, std::slice::from_ref(&theirs));
        assert!(written.to_string().contains("48x48"));
        assert_eq!(fs::read(&theirs).unwrap(), b"their picture");
        turn_off(&data).unwrap();
        assert_eq!(fs::read(&theirs).unwrap(), b"their picture");
        assert_eq!(files(&data), 1);
    }

    #[test]
    fn a_replaced_program_and_another_instance_are_refused() {
        let (_home, data, entry) = home();
        for exe in ["/proc/self/exe", "/opt/haven (deleted)"] {
            let entry = Entry {
                exe: exe.into(),
                ..entry.clone()
            };
            assert!(turn_on(&data, &entry).is_err(), "{exe}");
        }
        assert_eq!(files(&data), 0);
        assert!(Entry::of_this_process(Some("two"), None).is_err());
        assert!(Entry::of_this_process(Some(""), None).is_ok());
    }
}

//! Start at sign-in: an XDG autostart entry, one per instance, that haven writes and removes
//! only at the user's request.

use std::path::{Path, PathBuf};

pub use crate::desktop_entry::Status;
use crate::desktop_entry::{self as desktop, Found, GROUP, foreign, look, plain};
use crate::guard_linux::own_exe;
use crate::instance::sanitize;

/// What an entry starts.
#[derive(Debug, Clone)]
pub struct Entry {
    pub exe: PathBuf,
    pub instance: Option<String>,
    pub config_dir: Option<PathBuf>,
}

impl Entry {
    /// The running binary with the instance and config folder it was given.
    pub fn of_this_process(
        instance: Option<&str>,
        config_dir: Option<&Path>,
    ) -> Result<Self, String> {
        let absolute = |p: &Path| std::path::absolute(p).map_err(|e| e.to_string());
        Ok(Self {
            exe: own_exe().map_err(|e| e.to_string())?,
            instance: instance.filter(|i| !i.is_empty()).map(str::to_owned),
            config_dir: config_dir.map(absolute).transpose()?,
        })
    }

    fn text(&self) -> Result<String, String> {
        let mut args = Vec::new();
        let instance = plain(Some(self.instance.as_deref().unwrap_or_default()))?;
        if !instance.is_empty() {
            args.extend(["--instance", instance]);
        }
        if let Some(dir) = &self.config_dir {
            args.extend(["--config-dir", plain(dir.to_str())?]);
        }
        let exec = desktop::exec(&self.exe, &args)?;
        let name = if instance.is_empty() {
            "haven".to_owned()
        } else {
            format!("haven ({})", sanitize(instance))
        };
        Ok(format!(
            "{GROUP}\nType=Application\nName={name}\nComment=Hotkey radial menu\n\
             Exec={exec}\nIcon=haven\nTerminal=false\n{OURS}=true\n"
        ))
    }
}

/// The key that says an entry is haven's own.
const OURS: &str = "X-Haven-Autostart";

/// The autostart folder of the user.
pub fn dir() -> Result<PathBuf, String> {
    desktop::user_dir("XDG_CONFIG_HOME", ".config").map(|config| config.join("autostart"))
}

fn file(dir: &Path, instance: Option<&str>) -> PathBuf {
    match instance.filter(|i| !i.is_empty()) {
        Some(i) => dir.join(format!("haven-{}.desktop", sanitize(i))),
        None => dir.join("haven.desktop"),
    }
}

/// Writes the entry of this instance, replacing haven's earlier one; its path.
pub fn turn_on(dir: &Path, entry: &Entry) -> Result<PathBuf, String> {
    let path = file(dir, entry.instance.as_deref());
    if matches!(look(&path, OURS), Found::Foreign) {
        return Err(foreign(&path));
    }
    desktop::write(&path, entry.text()?.as_bytes())?;
    Ok(path)
}

/// Removes haven's entry of this instance, if there is one.
pub fn turn_off(dir: &Path, instance: Option<&str>) -> Result<(), String> {
    desktop::remove(&file(dir, instance), OURS)
}

pub fn status(dir: &Path, instance: Option<&str>) -> Status {
    desktop::status(&file(dir, instance), OURS)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::desktop_entry::value;

    fn executable(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn entry(exe: &Path) -> Entry {
        Entry {
            exe: exe.to_owned(),
            instance: None,
            config_dir: None,
        }
    }

    #[test]
    fn on_status_and_off() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("autostart");
        let exe = home.path().join("a dir (new)").join("haven");
        executable(&exe);
        assert_eq!(status(&dir, None), Status::Off);
        turn_off(&dir, None).unwrap();

        let path = turn_on(&dir, &entry(&exe)).unwrap();
        assert_eq!(path, dir.join("haven.desktop"));
        assert_eq!(status(&dir, None), Status::On);
        turn_on(&dir, &entry(&exe)).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        fs::remove_file(&exe).unwrap();
        assert_eq!(status(&dir, None), Status::Broken(exe));
        turn_off(&dir, None).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn each_instance_has_an_entry_with_its_arguments() {
        let home = tempfile::tempdir().unwrap();
        let exe = home.path().join("haven");
        executable(&exe);
        let second = Entry {
            instance: Some("two".into()),
            config_dir: Some("/c d".into()),
            ..entry(&exe)
        };
        let path = turn_on(home.path(), &second).unwrap();
        assert_eq!(path, home.path().join("haven-two.desktop"));
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(value(&text, "Icon"), Some("haven"));
        let exec = format!("{} --instance two --config-dir \"/c d\"", exe.display());
        assert_eq!(value(&text, "Exec"), Some(exec.as_str()));
        assert_eq!(value(&text, "Name"), Some("haven (two)"));
        assert_eq!(status(home.path(), None), Status::Off);
        assert_eq!(status(home.path(), Some("two")), Status::On);
    }

    #[test]
    fn an_entry_turned_off_in_the_settings_counts_as_off() {
        let home = tempfile::tempdir().unwrap();
        let exe = home.path().join("haven");
        executable(&exe);
        let path = turn_on(home.path(), &entry(&exe)).unwrap();
        let text = fs::read_to_string(&path).unwrap() + "Hidden=true\n";
        fs::write(&path, text).unwrap();
        assert_eq!(status(home.path(), None), Status::Hidden(path));
        turn_on(home.path(), &entry(&exe)).unwrap();
        assert_eq!(status(home.path(), None), Status::On);
    }

    #[test]
    fn a_foreign_entry_is_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("haven.desktop");
        let theirs = "[Desktop Entry]\nExec=other\n[Desktop Action x]\nX-Haven-Autostart=true\n";
        fs::write(&path, theirs).unwrap();
        assert_eq!(status(home.path(), None), Status::Foreign(path.clone()));
        assert!(turn_on(home.path(), &entry(Path::new("/bin/true"))).is_err());
        assert!(turn_off(home.path(), None).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), theirs);
    }

    #[test]
    fn an_entry_never_names_a_replaced_program() {
        let home = tempfile::tempdir().unwrap();
        for path in ["/proc/self/exe", "/opt/haven (deleted)"] {
            assert!(turn_on(home.path(), &entry(Path::new(path))).is_err(), "{path}");
        }
        assert_eq!(status(home.path(), None), Status::Off);
    }

    #[test]
    fn a_path_an_entry_cannot_hold_is_refused() {
        let home = tempfile::tempdir().unwrap();
        for path in ["/a=b/haven", "/50%/haven", r"/a\b/haven"] {
            assert!(turn_on(home.path(), &entry(Path::new(path))).is_err(), "{path}");
        }
        assert!(turn_on(home.path(), &entry(Path::new("/a\nb/haven"))).is_err());
        assert_eq!(status(home.path(), None), Status::Off);
    }
}

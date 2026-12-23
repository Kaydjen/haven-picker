//! Start at sign-in: an XDG autostart entry, one per instance, that haven writes and removes
//! only at the user's request.

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::instance::sanitize;

const GROUP: &str = "[Desktop Entry]";
/// The key that says an entry is haven's own.
const OURS: &str = "X-Haven-Autostart";
/// Characters that make an argument of `Exec` need quotes.
const RESERVED: &str = " \t\"'\\><~|&;$*?#()`";

/// The autostart folder of the user.
pub fn dir() -> Result<PathBuf, String> {
    let set = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let config = set("XDG_CONFIG_HOME")
        .or_else(|| set("HOME").map(|home| home.join(".config")))
        .ok_or("neither XDG_CONFIG_HOME nor HOME is set")?;
    Ok(config.join("autostart"))
}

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
            exe: std::env::current_exe().map_err(|e| e.to_string())?,
            instance: instance.filter(|i| !i.is_empty()).map(str::to_owned),
            config_dir: config_dir.map(absolute).transpose()?,
        })
    }

    fn text(&self) -> Result<String, String> {
        fn plain(text: Option<&str>) -> Result<&str, String> {
            text.filter(|t| !t.chars().any(char::is_control))
                .ok_or_else(|| "a path or name has characters an entry cannot hold".to_owned())
        }
        let exe = plain(self.exe.to_str())?;
        // `=` is barred by the specification; `%` and `\` in the program are not read back by
        // those who start entries.
        if let Some(c) = exe.chars().find(|c| "=%\\".contains(*c)) {
            return Err(format!("an entry cannot start a program with `{c}` in its path: {exe}"));
        }
        let mut args = vec![exe];
        let instance = plain(Some(self.instance.as_deref().unwrap_or_default()))?;
        if !instance.is_empty() {
            args.extend(["--instance", instance]);
        }
        if let Some(dir) = &self.config_dir {
            args.extend(["--config-dir", plain(dir.to_str())?]);
        }
        let exec: Vec<String> = args.iter().map(|a| quote(a)).collect();
        let name = if instance.is_empty() {
            "haven".to_owned()
        } else {
            format!("haven ({})", sanitize(instance))
        };
        Ok(format!(
            "{GROUP}\nType=Application\nName={name}\nComment=Hotkey radial menu\n\
             Exec={}\nTerminal=false\n{OURS}=true\n",
            exec.join(" ")
        ))
    }
}

/// One argument as the `Exec` key wants it: quoted for the command line, then escaped as any
/// string value; `%` would start a field code.
fn quote(arg: &str) -> String {
    let arg = arg.replace('%', "%%");
    if !arg.is_empty() && !arg.chars().any(|c| RESERVED.contains(c)) {
        return arg;
    }
    let mut quoted = String::from("\"");
    for c in arg.chars() {
        if "\"`$\\".contains(c) {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted.replace('\\', "\\\\")
}

/// The program an `Exec` value starts.
fn program(exec: &str) -> String {
    // first the escapes of a string value
    let mut line = String::new();
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            line.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => line.push(' '),
            Some('t') => line.push('\t'),
            Some('n') => line.push('\n'),
            Some('r') => line.push('\r'),
            Some(other) => line.push(other),
            None => {}
        }
    }
    // then the first argument of the command line
    let mut first = String::new();
    let mut chars = line.trim_start().chars();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => first.extend(chars.next()),
            ' ' | '\t' if !quoted => break,
            _ => first.push(c),
        }
    }
    first.replace("%%", "%")
}

/// The value of `key` in the main group of a desktop entry.
fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .map(str::trim)
        .skip_while(|l| *l != GROUP)
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim_end() == key)
        .map(|(_, v)| v.trim_start())
}

fn file(dir: &Path, instance: Option<&str>) -> PathBuf {
    match instance.filter(|i| !i.is_empty()) {
        Some(i) => dir.join(format!("haven-{}.desktop", sanitize(i))),
        None => dir.join("haven.desktop"),
    }
}

enum Found {
    Nothing,
    Ours(String),
    Foreign,
}

fn look(path: &Path) -> Found {
    if fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return Found::Nothing;
    }
    match fs::read_to_string(path) {
        Ok(text) if value(&text, OURS).is_some() => Found::Ours(text),
        _ => Found::Foreign,
    }
}

fn foreign(path: &Path) -> String {
    format!("{} was not written by haven; it is left as it is", path.display())
}

/// Writes the entry of this instance, replacing haven's earlier one; its path.
pub fn turn_on(dir: &Path, entry: &Entry) -> Result<PathBuf, String> {
    let path = file(dir, entry.instance.as_deref());
    if matches!(look(&path), Found::Foreign) {
        return Err(foreign(&path));
    }
    let text = entry.text()?;
    let failed = |e: io::Error| format!("{}: {e}", path.display());
    fs::create_dir_all(dir).map_err(failed)?;
    // Written aside and moved in place: a sign-in never finds half an entry.
    let part = path.with_extension("desktop.part");
    let written = fs::File::create(&part).and_then(|mut f| {
        f.write_all(text.as_bytes())?;
        f.set_permissions(fs::Permissions::from_mode(0o644))?;
        fs::rename(&part, &path)
    });
    written.map_err(failed)?;
    Ok(path)
}

/// Removes haven's entry of this instance, if there is one.
pub fn turn_off(dir: &Path, instance: Option<&str>) -> Result<(), String> {
    let path = file(dir, instance);
    match look(&path) {
        Found::Nothing => Ok(()),
        Found::Ours(_) => fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display())),
        Found::Foreign => Err(foreign(&path)),
    }
}

/// Whether haven starts at sign-in, and what speaks against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Off,
    /// Haven's entry is there but says `Hidden=true`.
    Hidden(PathBuf),
    /// The entry of this name is someone else's.
    Foreign(PathBuf),
    On,
    /// The entry starts a program that is not there.
    Broken(PathBuf),
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Off => f.write_str("off"),
            Self::Hidden(p) => write!(f, "off: {} says Hidden=true", p.display()),
            Self::Foreign(p) => write!(f, "off: {} was not written by haven", p.display()),
            Self::On => f.write_str("on"),
            Self::Broken(p) => write!(f, "on, but the program no longer exists: {}", p.display()),
        }
    }
}

pub fn status(dir: &Path, instance: Option<&str>) -> Status {
    let path = file(dir, instance);
    let text = match look(&path) {
        Found::Nothing => return Status::Off,
        Found::Foreign => return Status::Foreign(path),
        Found::Ours(text) => text,
    };
    if value(&text, "Hidden").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        return Status::Hidden(path);
    }
    let program = PathBuf::from(program(value(&text, "Exec").unwrap_or_default()));
    let runs = |p: &Path| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    // A bare name, as the user may write it, is looked up in PATH.
    let found = if program.components().count() == 1 && !program.is_absolute() {
        std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|d| runs(&d.join(&program))))
    } else {
        runs(&program)
    };
    if found {
        Status::On
    } else {
        Status::Broken(program)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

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
    fn arguments_are_quoted_and_escaped() {
        assert_eq!(quote("/usr/bin/haven"), "/usr/bin/haven");
        assert_eq!(quote("/a b/haven"), "\"/a b/haven\"");
        assert_eq!(quote("50%"), "50%%");
        assert_eq!(quote("a $b"), r#""a \\$b""#);
        assert_eq!(quote(r#"q"\"#), r#""q\\"\\\\""#);
        assert_eq!(quote(""), "\"\"");
    }

    #[test]
    fn the_program_is_read_back_from_what_was_written() {
        for path in [
            "/usr/bin/haven",
            "/home/a b/My Apps (new)/haven",
            "/x/100% $HOME `id` \"q\" \\ ;&|/haven",
        ] {
            let exec = format!("{} --instance x", quote(path));
            assert_eq!(program(&exec), path, "{exec}");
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
    fn a_path_an_entry_cannot_hold_is_refused() {
        let home = tempfile::tempdir().unwrap();
        for path in ["/a=b/haven", "/50%/haven", r"/a\b/haven"] {
            assert!(turn_on(home.path(), &entry(Path::new(path))).is_err(), "{path}");
        }
        assert!(turn_on(home.path(), &entry(Path::new("/a\nb/haven"))).is_err());
        assert_eq!(status(home.path(), None), Status::Off);
    }
}

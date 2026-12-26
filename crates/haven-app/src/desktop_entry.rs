//! What the entries haven writes for the desktop have in common: the `Exec` line, telling its
//! own files from others, and writing and removing them.

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub(crate) const GROUP: &str = "[Desktop Entry]";
/// Characters that make an argument of `Exec` need quotes.
const RESERVED: &str = " \t\"'\\><~|&;$*?#()`";

/// A folder of the user: the one `variable` names, else `fallback` in the home folder.
pub(crate) fn user_dir(variable: &str, fallback: &str) -> Result<PathBuf, String> {
    let set = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    set(variable)
        .or_else(|| set("HOME").map(|home| home.join(fallback)))
        .ok_or_else(|| format!("neither {variable} nor HOME is set"))
}

pub(crate) fn plain(text: Option<&str>) -> Result<&str, String> {
    text.filter(|t| !t.chars().any(char::is_control))
        .ok_or_else(|| "a path or name has characters an entry cannot hold".to_owned())
}

/// The value of the `Exec` key that starts `exe` with `args`.
pub(crate) fn exec(exe: &Path, args: &[&str]) -> Result<String, String> {
    let exe = plain(exe.to_str())?;
    // What a replaced program is known by; an entry that names it starts nothing, or worse.
    if exe == "/proc/self/exe" || exe.ends_with(" (deleted)") {
        return Err(format!(
            "the haven program was replaced or removed while it ran ({exe}); start haven anew \
             and try again"
        ));
    }
    // `=` is barred by the specification; `%` and `\` in the program are not read back by
    // those who start entries.
    if let Some(c) = exe.chars().find(|c| "=%\\".contains(*c)) {
        return Err(format!("an entry cannot start a program with `{c}` in its path: {exe}"));
    }
    let all: Vec<String> = std::iter::once(exe).chain(args.iter().copied()).map(quote).collect();
    Ok(all.join(" "))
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
pub(crate) fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .map(str::trim)
        .skip_while(|l| *l != GROUP)
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim_end() == key)
        .map(|(_, v)| v.trim_start())
}

pub(crate) enum Found {
    Nothing,
    Ours(String),
    Foreign,
}

/// What is at `path`; haven's own entry has the key `ours`.
pub(crate) fn look(path: &Path, ours: &str) -> Found {
    if fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return Found::Nothing;
    }
    match fs::read_to_string(path) {
        Ok(text) if value(&text, ours).is_some() => Found::Ours(text),
        _ => Found::Foreign,
    }
}

pub(crate) fn foreign(path: &Path) -> String {
    format!("{} was not written by haven; it is left as it is", path.display())
}

/// Writes a file aside and moves it in place: the desktop never finds half a file.
pub(crate) fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let failed = |e: io::Error| format!("{}: {e}", path.display());
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(failed)?;
    }
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    fs::File::create(&part)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            f.set_permissions(fs::Permissions::from_mode(0o644))?;
            fs::rename(&part, path)
        })
        .map_err(failed)
}

/// Removes haven's entry at `path`, if there is one.
pub(crate) fn remove(path: &Path, ours: &str) -> Result<(), String> {
    match look(path, ours) {
        Found::Nothing => Ok(()),
        Found::Ours(_) => fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display())),
        Found::Foreign => Err(foreign(path)),
    }
}

/// Whether an entry of haven is there, and what speaks against it.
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

pub(crate) fn status(path: &Path, ours: &str) -> Status {
    let path = path.to_owned();
    let text = match look(&path, ours) {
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
    use super::*;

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
}

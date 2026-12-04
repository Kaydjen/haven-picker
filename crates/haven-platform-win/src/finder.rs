//! `ExecutableFinder`: the places the launcher (`CreateProcess`, then `ShellExecute`) looks in: a
//! path, the folders of `PATH` with the extensions of `PATHEXT`, and the `App Paths` registry
//! keys (per user and per machine).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use haven_api::ExecutableFinder;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegOpenKeyExW,
};

use crate::util::wide;

const APP_PATHS: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths";
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

#[derive(Debug, Default)]
pub struct WinExeFinder;

/// Extensions of `PATHEXT` (with the dot), or the Windows default.
pub fn path_extensions(pathext: Option<&OsString>) -> Vec<String> {
    let text = pathext.map_or_else(|| DEFAULT_PATHEXT.to_owned(), |v| v.to_string_lossy().into_owned());
    text.split(';')
        .map(str::trim)
        .filter(|e| e.starts_with('.') && e.len() > 1)
        .map(str::to_owned)
        .collect()
}

fn is_file(p: &Path) -> bool {
    // `symlink_metadata`: an app execution alias (`wt.exe` in `WindowsApps`) is a reparse point
    // that cannot be followed, but it is there.
    std::fs::symlink_metadata(p).is_ok_and(|m| !m.is_dir())
}

/// A path, with the extensions of `exts` tried when the name has none that exists.
fn path_exists(path: &Path, exts: &[String]) -> bool {
    if is_file(path) {
        return true;
    }
    let base = path.as_os_str();
    exts.iter().any(|e| {
        let mut full = base.to_owned();
        full.push(e);
        is_file(Path::new(&full))
    })
}

/// A program name (no folder part) searched in `dirs` in order.
pub fn found_in_dirs(name: &str, dirs: &[PathBuf], exts: &[String]) -> bool {
    dirs.iter().any(|d| path_exists(&d.join(name), exts))
}

fn registered(root: HKEY, name: &str) -> bool {
    let key = wide(&format!(r"{APP_PATHS}\{name}"));
    let mut handle: HKEY = std::ptr::null_mut();
    // SAFETY: NUL-terminated key name; the handle is closed right away when the open succeeded.
    unsafe {
        if RegOpenKeyExW(root, key.as_ptr(), 0, KEY_READ, &raw mut handle) == ERROR_SUCCESS {
            RegCloseKey(handle);
            true
        } else {
            false
        }
    }
}

/// `App Paths` entry of `name` (with and without `.exe`) in either hive.
pub fn app_path_registered(name: &str) -> bool {
    let mut names = vec![name.to_owned()];
    if Path::new(name).extension().is_none() {
        names.push(format!("{name}.exe"));
    }
    names.iter().any(|n| {
        registered(HKEY_CURRENT_USER, n) || registered(HKEY_LOCAL_MACHINE, n)
    })
}

impl ExecutableFinder for WinExeFinder {
    fn exists(&self, exe: &str) -> bool {
        let exe = exe.trim().trim_matches('"');
        let exts = path_extensions(std::env::var_os("PATHEXT").as_ref());
        let path = Path::new(exe);
        if exe.contains(['\\', '/']) || path.is_absolute() {
            // a path (relative ones to the folder haven runs in)
            return path_exists(path, &exts);
        }
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Ok(me) = std::env::current_exe()
            && let Some(dir) = me.parent()
        {
            dirs.push(dir.to_owned());
        }
        if let Ok(cwd) = std::env::current_dir() {
            dirs.push(cwd);
        }
        if let Some(p) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&p));
        }
        found_in_dirs(exe, &dirs, &exts) || app_path_registered(exe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("haven-finder-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn pathext_defaults_and_parses() {
        assert_eq!(path_extensions(None), vec![".COM", ".EXE", ".BAT", ".CMD"]);
        let v = OsString::from(".exe; .ps1 ;;bad;.");
        assert_eq!(path_extensions(Some(&v)), vec![".exe", ".ps1"]);
    }

    #[test]
    fn a_name_is_found_in_path_dirs_with_or_without_its_extension() {
        let a = temp_dir("a");
        let b = temp_dir("b");
        std::fs::write(b.join("tool.exe"), b"").unwrap();
        std::fs::write(b.join("script.cmd"), b"").unwrap();
        let exts = path_extensions(None);
        let dirs = vec![a.clone(), b.clone()];
        assert!(found_in_dirs("tool.exe", &dirs, &exts));
        assert!(found_in_dirs("tool", &dirs, &exts), "PATHEXT is applied");
        assert!(found_in_dirs("script", &dirs, &exts));
        assert!(!found_in_dirs("absent", &dirs, &exts));
        assert!(!found_in_dirs("tool.exe", std::slice::from_ref(&a), &exts));
        let _ = std::fs::remove_dir_all(a);
        let _ = std::fs::remove_dir_all(b);
    }

    #[test]
    fn a_folder_is_not_a_program() {
        let a = temp_dir("dir");
        std::fs::create_dir_all(a.join("sub.exe")).unwrap();
        assert!(!found_in_dirs("sub.exe", std::slice::from_ref(&a), &path_extensions(None)));
        let _ = std::fs::remove_dir_all(a);
    }

    #[test]
    fn paths_absolute_and_relative_are_checked_as_written() {
        let a = temp_dir("path");
        let exe = a.join("prog.exe");
        std::fs::write(&exe, b"").unwrap();
        let f = WinExeFinder;
        assert!(f.exists(exe.to_str().unwrap()));
        assert!(f.exists(&format!("\"{}\"", exe.display())), "quotes are dropped");
        assert!(f.exists(a.join("prog").to_str().unwrap()), "PATHEXT on a path too");
        assert!(!f.exists(a.join("nope.exe").to_str().unwrap()));
        let _ = std::fs::remove_dir_all(a);
    }

    #[test]
    fn system_programs_are_found_on_path() {
        let f = WinExeFinder;
        assert!(f.exists("cmd.exe"));
        assert!(f.exists("notepad"));
        assert!(!f.exists("definitely-not-installed-9f3a1.exe"));
    }

    #[test]
    fn app_paths_keys_count_as_found() {
        // `App Paths` has an entry for every registered program of the machine; `iexplore.exe` is
        // one on every Windows 10 and 11, `wordpad.exe` too on those that have it.
        assert!(app_path_registered("iexplore.exe") || app_path_registered("msedge.exe"));
        assert!(!app_path_registered("definitely-not-installed-9f3a1.exe"));
    }
}

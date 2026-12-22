//! `ExecutableFinder`: a path, or a name in the folders of `PATH`; either way a file that may be
//! executed.

use std::path::{Path, PathBuf};

use haven_api::ExecutableFinder;
use rustix::fs::{Access, access};

#[derive(Debug, Default)]
pub struct LinuxExeFinder;

fn is_program(path: &Path) -> bool {
    // `is_file` follows links, as starting the program does.
    path.is_file() && access(path, Access::EXEC_OK).is_ok()
}

/// `exe` as written in a `run` action, searched in `dirs` when it has no folder part.
fn find(exe: &str, dirs: &[PathBuf], home: Option<&Path>) -> bool {
    let exe = exe.trim().trim_matches('"');
    if let Some(rest) = exe.strip_prefix("~/") {
        return home.is_some_and(|h| is_program(&h.join(rest)));
    }
    if exe.contains('/') {
        // relative ones to the folder haven runs in
        return is_program(Path::new(exe));
    }
    !exe.is_empty()
        && dirs
            .iter()
            .filter(|d| !d.as_os_str().is_empty())
            .any(|d| is_program(&d.join(exe)))
}

impl ExecutableFinder for LinuxExeFinder {
    fn exists(&self, exe: &str) -> bool {
        let dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        find(exe, &dirs, home.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    fn file(path: &Path, mode: u32) {
        fs::write(path, b"").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_name_is_an_executable_file_in_a_path_folder() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        file(&a.path().join("tool"), 0o644);
        file(&b.path().join("tool"), 0o755);
        file(&b.path().join("notes"), 0o644);
        symlink(b.path().join("tool"), b.path().join("link")).unwrap();
        fs::create_dir(b.path().join("folder")).unwrap();
        let dirs = [a.path().to_owned(), b.path().to_owned()];
        assert!(
            find("tool", &dirs, None),
            "a later folder has it executable"
        );
        assert!(find("link", &dirs, None));
        assert!(!find("tool", &dirs[..1], None));
        assert!(!find("notes", &dirs, None));
        assert!(!find("folder", &dirs, None));
        assert!(!find("absent", &dirs, None));
        assert!(!find("", &dirs, None));
    }

    #[test]
    fn paths_are_taken_as_written_and_home_is_expanded() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join("bin")).unwrap();
        let program = home.path().join("bin/prog");
        file(&program, 0o700);
        let text = program.display().to_string();
        assert!(find(&text, &[], None));
        assert!(
            find(&format!("\"{text}\""), &[], None),
            "quotes are dropped"
        );
        assert!(find("~/bin/prog", &[], Some(home.path())));
        assert!(!find("~/bin/prog", &[], None));
        assert!(!find("~/bin/none", &[], Some(home.path())));
        assert!(!find(&format!("{text}-none"), &[], None));
    }

    #[test]
    fn the_shell_is_found_on_the_real_path() {
        assert!(LinuxExeFinder.exists("sh"));
        assert!(!LinuxExeFinder.exists("definitely-not-installed-9f3a1"));
    }
}

//! Settings of the desktop, read from its `kdeglobals` files.

use std::env;
use std::path::PathBuf;

/// The factor in the `[KDE]` group of one file, if it has a number there.
fn factor(text: &str) -> Option<f64> {
    let mut in_group = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_group = line == "[KDE]";
        } else if in_group && let Some((key, value)) = line.split_once('=') {
            // A key may carry a mark, e.g. `[$i]` for one the user cannot change.
            let key = key.split('[').next().unwrap_or_default().trim();
            if key == "AnimationDurationFactor" {
                return value.trim().parse().ok();
            }
        }
    }
    None
}

/// The `kdeglobals` files, the one that wins first.
fn files() -> Vec<PathBuf> {
    let set = |name: &str| env::var_os(name).filter(|v| !v.is_empty());
    let user = set("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|home| PathBuf::from(home).join(".config")));
    let system = set("XDG_CONFIG_DIRS").unwrap_or_else(|| "/etc/xdg".into());
    user.into_iter()
        .chain(env::split_paths(&system))
        .map(|dir| dir.join("kdeglobals"))
        .collect()
}

/// False when the animations of the desktop are switched off.
fn wanted(files: &[PathBuf]) -> bool {
    files
        .iter()
        .find_map(|file| factor(&std::fs::read_to_string(file).ok()?))
        != Some(0.0)
}

pub(crate) fn animations() -> bool {
    wanted(&files())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_factor_of_zero_switches_animations_off() {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("user");
        let system = dir.path().join("system");
        let both = [user.clone(), system.clone()];
        let write = |path: &PathBuf, text: &str| std::fs::write(path, text).unwrap();
        assert!(wanted(&both), "no file");
        write(&system, "[KDE]\nAnimationDurationFactor=0\n");
        assert!(!wanted(&both), "the system says off");
        write(
            &user,
            "[General]\nAnimationDurationFactor=0\n[KDE]\nSingleClick=false\n",
        );
        assert!(!wanted(&both), "the user file does not say");
        write(&user, "[KDE]\nAnimationDurationFactor = 0.5\n");
        assert!(wanted(&both), "the user wins");
        write(&user, "[KDE]\nAnimationDurationFactor[$i]=0.0\n");
        assert!(!wanted(std::slice::from_ref(&user)));
        write(&user, "[KDE]\nAnimationDurationFactor=fast\n");
        assert!(wanted(&[user]), "unreadable");
    }
}

//! Linux side of the index and of the Trash: desktop entries, their icons, folder watches and
//! launching. Follows the freedesktop.org specifications, with KDE Plasma as the desktop.

pub mod apps;
pub mod desktop;
pub mod exec;
pub mod icons;
pub mod launch;
pub mod trash;
pub mod watch;

use std::path::PathBuf;

/// The folders and settings of the session, as the environment gives them.
#[derive(Debug, Clone, Default)]
pub struct Dirs {
    pub home: PathBuf,
    pub data_home: PathBuf,
    /// The other data folders, the most important first, Flatpak exports included.
    pub data_dirs: Vec<PathBuf>,
    /// `XDG_CONFIG_HOME` and then `XDG_CONFIG_DIRS`.
    pub config: Vec<PathBuf>,
    /// Locale names to try for a translated key, the best first: `ru_RU`, `ru`.
    pub locales: Vec<String>,
    /// `XDG_CURRENT_DESKTOP`.
    pub desktops: Vec<String>,
    pub path: Vec<PathBuf>,
}

impl Dirs {
    pub fn from_env() -> Self {
        Self::from(&|name| std::env::var(name).ok())
    }

    /// Like [`Dirs::from_env`], with `var` in place of the environment.
    pub fn from(var: &dyn Fn(&str) -> Option<String>) -> Self {
        let set = |name: &str| var(name).filter(|v| !v.is_empty());
        let list = |name: &str, default: &str| -> Vec<PathBuf> {
            set(name)
                .unwrap_or_else(|| default.to_owned())
                .split(':')
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .collect()
        };
        let home = PathBuf::from(set("HOME").unwrap_or_else(|| "/".to_owned()));
        let base = |name: &str, default: &str| {
            set(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(default))
        };
        let data_home = base("XDG_DATA_HOME", ".local/share");
        let mut data_dirs = list("XDG_DATA_DIRS", "/usr/local/share:/usr/share");
        // Flatpak adds its exports to XDG_DATA_DIRS only in sessions started after it was set up.
        let user = set("FLATPAK_USER_DIR").map_or_else(|| data_home.join("flatpak"), PathBuf::from);
        let system =
            set("FLATPAK_SYSTEM_DIR").map_or_else(|| "/var/lib/flatpak".into(), PathBuf::from);
        for flatpak in [user, system] {
            let exports = flatpak.join("exports/share");
            if !data_dirs.contains(&exports) {
                data_dirs.push(exports);
            }
        }
        let mut config = vec![base("XDG_CONFIG_HOME", ".config")];
        config.extend(list("XDG_CONFIG_DIRS", "/etc/xdg"));
        let desktops = set("XDG_CURRENT_DESKTOP")
            .unwrap_or_else(|| "KDE".to_owned())
            .split(':')
            .map(str::to_owned)
            .collect();
        let locale = set("LC_ALL")
            .or_else(|| set("LC_MESSAGES"))
            .or_else(|| set("LANG"));
        Self {
            locales: locales(locale.as_deref(), set("LANGUAGE").as_deref()),
            path: list("PATH", "/usr/local/bin:/usr/bin"),
            home,
            data_home,
            data_dirs,
            config,
            desktops,
        }
    }

    /// The data folders, the most important first.
    pub fn data(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.data_home).chain(&self.data_dirs)
    }

    /// A value of `kdeglobals`, from the first config folder that has it.
    pub fn kde_setting(&self, group: &str, key: &str) -> Option<String> {
        self.config.iter().find_map(|dir| {
            let text = std::fs::read_to_string(dir.join("kdeglobals")).ok()?;
            desktop::Group::parse(&text, group)?
                .get(key)
                .filter(|v| !v.is_empty())
        })
    }
}

/// `ru_RU.UTF-8@mod` gives `ru_RU@mod`, `ru_RU`, `ru@mod`, `ru`. `LANGUAGE` (the list of
/// languages Plasma sets) comes first, unless the locale is the plain `C` one.
fn locales(locale: Option<&str>, language: Option<&str>) -> Vec<String> {
    let locale = locale.unwrap_or_default();
    let mut names = Vec::new();
    if !matches!(locale.split('.').next(), Some("C" | "POSIX" | "")) {
        names.extend(language.unwrap_or_default().split(':'));
        names.push(locale);
    }
    let mut out: Vec<String> = Vec::new();
    for name in names.into_iter().filter(|n| !n.is_empty()) {
        let (name, modifier) = name
            .split_once('@')
            .map_or((name, None), |(n, m)| (n, Some(m)));
        let full = name.split('.').next().unwrap_or(name);
        let lang = full.split('_').next().unwrap_or(full);
        for part in [full, lang] {
            for tried in [
                modifier.map(|m| format!("{part}@{m}")),
                Some(part.to_owned()),
            ] {
                if let Some(t) = tried
                    && !out.contains(&t)
                {
                    out.push(t);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_from_the_most_exact() {
        assert_eq!(locales(Some("ru_RU.UTF-8"), None), ["ru_RU", "ru"]);
        assert_eq!(
            locales(Some("sr_RS.UTF-8@latin"), None),
            ["sr_RS@latin", "sr_RS", "sr@latin", "sr"]
        );
        assert_eq!(
            locales(Some("en_US.UTF-8"), Some("uk:ru")),
            ["uk", "ru", "en_US", "en"]
        );
        assert_eq!(locales(Some("C.UTF-8"), Some("ru")), Vec::<String>::new());
        assert_eq!(locales(None, None), Vec::<String>::new());
    }
}

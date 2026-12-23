//! The programs of the index: desktop entries of the applications folders and the files in the
//! user's own folders.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::Dirs;
use super::desktop::Group;
use super::exec::{self, Fields};
use super::icons::Finder;
use crate::engine::Config;
use crate::index::{self, RawItem, Source};
use crate::model::Entry;
use crate::recycle;

/// How deep the applications folders are read.
pub const DEPTH: u32 = 5;
/// ... and the user's own folders: the folder itself and one level of subfolders.
pub const FOLDER_DEPTH: u32 = 2;
/// Programs that only run another one: they say nothing about what the entry is.
const WRAPPERS: [&str; 12] = [
    "flatpak",
    "snap",
    "env",
    "sh",
    "bash",
    "python",
    "python3",
    "java",
    "wine",
    "gtk-launch",
    "xdg-open",
    "distrobox",
];
/// The icon of a program that names none, in the user's folders.
const PLAIN_ICON: &str = "application-x-executable";

/// What a scan knows about an entry beside its [`RawItem`].
#[derive(Debug, Default)]
pub struct Extra {
    pub keywords: Vec<String>,
    pub summary: Option<String>,
    /// The icon file of the theme (or of the entry).
    pub icon: Option<PathBuf>,
}

/// One desktop entry that is shown.
#[derive(Debug)]
pub struct App {
    pub name: String,
    pub aliases: Vec<String>,
    pub keywords: Vec<String>,
    /// The comment of the entry, or else what kind of program it is.
    pub summary: Option<String>,
    pub icon: Option<String>,
    /// The program file, when it tells what the entry is.
    pub program: Option<PathBuf>,
    pub flatpak: bool,
}

fn is_executable(p: &Path) -> bool {
    p.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

pub fn find_program(name: &str, path: &[PathBuf]) -> Option<PathBuf> {
    if name.starts_with('/') {
        return Some(PathBuf::from(name)).filter(|p| is_executable(p));
    }
    path.iter().map(|d| d.join(name)).find(|p| is_executable(p))
}

fn file_name(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// The program an entry is about: the first word, or the one `env` is told to run.
fn program_of(command: &[String], path: &[PathBuf]) -> Option<PathBuf> {
    let mut words = command.iter();
    let mut first = words.next()?;
    if file_name(first) == "env" {
        first = words.find(|w| !w.contains('=') && !w.starts_with('-'))?;
    }
    if WRAPPERS.contains(&file_name(first)) {
        return None;
    }
    find_program(first, path)
}

/// Reads one desktop file; `None` when it is not a program to show in the menu of this desktop.
pub fn read(file: &Path, dirs: &Dirs) -> Option<App> {
    let text = std::fs::read_to_string(file).ok()?;
    let g = Group::parse(&text, "Desktop Entry")?;
    if g.get("Type").as_deref() != Some("Application") || g.flag("NoDisplay") || g.flag("Hidden") {
        return None;
    }
    let listed = |key: &str| g.list(key).iter().any(|d| dirs.desktops.contains(d));
    if (!g.list("OnlyShowIn").is_empty() && !listed("OnlyShowIn")) || listed("NotShowIn") {
        return None;
    }
    if let Some(t) = g.get("TryExec").filter(|t| !t.is_empty()) {
        find_program(&t, &dirs.path)?;
    }
    let name = g
        .localized("Name", &dirs.locales)
        .filter(|n| !n.is_empty())?;
    let icon = g.localized("Icon", &dirs.locales).filter(|i| !i.is_empty());
    let fields = Fields {
        name: &name,
        icon: icon.as_deref(),
        file,
    };
    let command = exec::command(&g.get("Exec")?, fields)?;

    let mut aliases = Vec::new();
    // The English names, and the Russian and Ukrainian ones whatever the session speaks.
    let others = ["Name", "Name[ru]", "Name[uk]", "GenericName"].map(|k| g.get(k));
    for alias in others
        .into_iter()
        .chain([g.localized("GenericName", &dirs.locales)])
        .flatten()
    {
        if !alias.is_empty() && alias != name && !aliases.contains(&alias) {
            aliases.push(alias);
        }
    }
    let mut keywords = g.list("Keywords");
    for k in g.localized_list("Keywords", &dirs.locales) {
        if !keywords.contains(&k) {
            keywords.push(k);
        }
    }
    let summary = ["Comment", "GenericName"]
        .iter()
        .filter_map(|key| g.localized(key, &dirs.locales))
        .find(|text| !text.is_empty() && *text != name);
    let flatpak =
        g.get("X-Flatpak").is_some() || command.first().is_some_and(|c| file_name(c) == "flatpak");
    let program = program_of(&command, &dirs.path);
    Some(App {
        name,
        aliases,
        keywords,
        summary,
        icon,
        program,
        flatpak,
    })
}

/// Every desktop file below `root` with its id: the path inside it, `/` written as `-`.
fn desktop_files(root: &Path, dir: &Path, depth: u32, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            if depth > 1 {
                desktop_files(root, &p, depth - 1, out);
            }
        } else if p.extension().is_some_and(|e| e == "desktop")
            && let Ok(rest) = p.strip_prefix(root)
        {
            out.push((rest.to_string_lossy().replace('/', "-"), p));
        }
    }
}

/// The desktop entries to show. A file hides every later one with the same id, also when it is
/// not shown itself.
pub fn find(dirs: &Dirs) -> Vec<(String, PathBuf, App)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for data in dirs.data() {
        let root = data.join("applications");
        let mut files = Vec::new();
        desktop_files(&root, &root, DEPTH, &mut files);
        for (id, path) in files {
            if seen.insert(id.clone())
                && let Some(app) = read(&path, dirs)
            {
                out.push((id, path, app));
            }
        }
    }
    out
}

/// Desktop files, executables and `AppImage` files in `dir` and up to `depth` levels of folders.
fn scan_folder(dir: &Path, depth: u32, dirs: &Dirs, out: &mut Vec<(RawItem, Extra)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let file = e.file_name().to_string_lossy().into_owned();
        if file.starts_with('.') {
            continue;
        }
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            if depth > 1 {
                scan_folder(&p, depth - 1, dirs, out);
            }
            continue;
        }
        let path = p.to_string_lossy().into_owned();
        let extension = p
            .extension()
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let item = |name: String, aliases: Vec<String>, target: Option<String>| RawItem {
            source: Source::UserFolder,
            key: format!("path:{path}"),
            name,
            launch: path.clone(),
            target,
            store: false,
            aliases,
        };
        if extension == "desktop" {
            if let Some(app) = read(&p, dirs) {
                let target = app.program.map(|t| t.to_string_lossy().into_owned());
                let extra = Extra {
                    keywords: app.keywords,
                    summary: app.summary,
                    icon: None,
                };
                let finder_name = app.icon.unwrap_or_else(|| PLAIN_ICON.to_owned());
                out.push((
                    item(app.name, app.aliases, target),
                    with_icon(extra, &finder_name),
                ));
            }
        } else if extension != "so" && is_executable(&p) {
            let name = p
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let extra = with_icon(Extra::default(), PLAIN_ICON);
            out.push((item(name, Vec::new(), Some(path.clone())), extra));
        }
    }
}

/// The icon name travels in `icon` until [`collect`] looks it up.
fn with_icon(mut extra: Extra, name: &str) -> Extra {
    extra.icon = Some(PathBuf::from(name));
    extra
}

/// Reads everything that can be launched, and finds the icon file of each.
pub fn collect(cfg: &Config) -> (Vec<RawItem>, HashMap<String, Extra>) {
    collect_in(cfg, &Dirs::from_env())
}

pub fn collect_in(cfg: &Config, dirs: &Dirs) -> (Vec<RawItem>, HashMap<String, Extra>) {
    let mut found = Vec::new();
    if cfg.system_sources {
        for (id, path, app) in find(dirs) {
            let item = RawItem {
                source: Source::DesktopFile,
                key: format!("desktop:{id}"),
                name: app.name,
                launch: path.to_string_lossy().into_owned(),
                target: app.program.map(|t| t.to_string_lossy().into_owned()),
                store: app.flatpak,
                aliases: app.aliases,
            };
            let extra = Extra {
                keywords: app.keywords,
                summary: app.summary,
                icon: app.icon.map(PathBuf::from),
            };
            found.push((item, extra));
        }
    }
    for d in &cfg.folders {
        scan_folder(d, FOLDER_DEPTH, dirs, &mut found);
    }

    let finder = cfg.helper_exe.is_some().then(|| Finder::new(dirs));
    let mut names: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    let mut extras = HashMap::new();
    let mut items = Vec::with_capacity(found.len());
    for (item, mut extra) in found {
        extra.icon = extra.icon.take().and_then(|name| {
            let finder = finder.as_ref()?;
            names
                .entry(name)
                .or_insert_with_key(|n| finder.find(&n.to_string_lossy()))
                .clone()
        });
        extras.entry(item.key.clone()).or_insert(extra);
        items.push(item);
    }
    if let Some(finder) = finder.filter(|_| cfg.system_sources) {
        let icon = finder.find("user-trash");
        extras.insert(
            recycle::OPEN_KEY.to_owned(),
            Extra {
                keywords: Vec::new(),
                summary: None,
                icon,
            },
        );
    }
    (items, extras)
}

/// The PNG of an icon file: another name when the file or the theme changes.
fn png_name(source: &Path) -> String {
    let changed = source
        .metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    index::icon_name(&format!("{}:{changed}", source.display()))
}

/// Puts the keywords and the pictures that are already drawn into the entries.
pub fn apply<S: BuildHasher>(
    entries: &mut [Entry],
    extras: &HashMap<String, Extra, S>,
    icons: &Path,
) {
    for e in entries {
        let Some(extra) = extras.get(&e.key) else {
            continue;
        };
        e.summary.clone_from(&extra.summary);
        e.icon = extra
            .icon
            .as_deref()
            .map(png_name)
            .filter(|n| icons.join(n).is_file());
        if e.keywords != extra.keywords {
            e.keywords.clone_from(&extra.keywords);
            e.prepare();
        }
    }
}

/// Draws the pictures that are missing; true when there is a new one for an entry.
pub fn draw_icons<S: BuildHasher>(extras: &HashMap<String, Extra, S>, icons: &Path) -> bool {
    let mut drawn = false;
    for (key, extra) in extras {
        let Some(source) = &extra.icon else { continue };
        // The Trash rows look for their picture under a fixed name.
        let fixed = key == recycle::OPEN_KEY;
        let dest = icons.join(if fixed {
            index::icon_name(key)
        } else {
            png_name(source)
        });
        if (fixed || !dest.is_file()) && super::icons::draw(source, &dest) {
            drawn |= !fixed;
        }
    }
    drawn
}

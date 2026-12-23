//! Starting what a row of the search stands for. Everything goes through `haven-shell`, so the
//! program never depends on haven.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::Dirs;
use super::apps::find_program;
use super::desktop::Group;
use super::exec::{self, Fields};
use crate::model::Entry;

/// The terminal when none is set, or the set one is not installed.
const TERMINAL: &str = "konsole";

/// How the user asked to start a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    Default,
    Admin,
    Folder,
}

impl LaunchMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "" | "default" => Some(Self::Default),
            "admin" => Some(Self::Admin),
            "folder" => Some(Self::Folder),
            _ => None,
        }
    }
}

/// What a desktop file asks to run.
#[derive(Debug, PartialEq, Eq)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
}

/// The command of a desktop file, inside the terminal when it wants one. An entry that can also
/// be started over D-Bus is started by its `Exec` line.
pub fn command(file: &Path, dirs: &Dirs) -> Result<Command, String> {
    let broken = || format!("`{}` cannot be read", file.display());
    let text = std::fs::read_to_string(file).map_err(|_| broken())?;
    let g = Group::parse(&text, "Desktop Entry").ok_or_else(broken)?;
    let name = g.localized("Name", &dirs.locales).unwrap_or_default();
    let icon = g.get("Icon");
    let fields = Fields {
        name: &name,
        icon: icon.as_deref(),
        file,
    };
    let mut words = exec::command(&g.get("Exec").ok_or_else(broken)?, fields).ok_or_else(broken)?;
    if g.flag("Terminal") {
        let mut terminal = terminal(dirs);
        terminal.append(&mut words);
        words = terminal;
    }
    let cwd = g.get("Path").filter(|p| Path::new(p).is_dir());
    let mut words = words.into_iter();
    let program = words.next().ok_or_else(broken)?;
    Ok(Command {
        program,
        args: words.collect(),
        cwd,
    })
}

/// The default terminal of KDE with the option that makes it run what follows.
fn terminal(dirs: &Dirs) -> Vec<String> {
    let set = dirs
        .kde_setting("General", "TerminalApplication")
        .and_then(|line| exec::split(&line))
        .filter(|w| {
            w.first()
                .is_some_and(|p| find_program(p, &dirs.path).is_some())
        });
    let mut words = set.unwrap_or_else(|| vec![TERMINAL.to_owned()]);
    let name = words
        .first()
        .and_then(|p| Path::new(p).file_name())
        .unwrap_or_default();
    let option = if name == "gnome-terminal" || name == "ptyxis" {
        "--"
    } else {
        "-e"
    };
    words.push(option.to_owned());
    words
}

fn start(program: &str, args: &[String], cwd: Option<&str>) -> Result<(), String> {
    haven_shell::spawn(program, args, cwd, &BTreeMap::new())
        .map_err(|e| format!("Could not start the program: {e}"))
}

fn open(target: &str) -> Result<(), String> {
    haven_shell::open(target).map_err(|e| format!("Could not open `{target}`: {e}"))
}

/// The folder of the program of an entry.
fn folder_of(e: &Entry) -> Option<PathBuf> {
    let target = Path::new(e.target.as_deref()?);
    target
        .is_file()
        .then(|| target.parent().map(Path::to_path_buf))
        .flatten()
}

/// Starts the program (or opens its folder).
pub fn launch(e: &Entry, mode: LaunchMode) -> Result<(), String> {
    match mode {
        LaunchMode::Admin => Err("Running as administrator is not supported on Linux".to_owned()),
        LaunchMode::Folder => {
            let folder = folder_of(e).ok_or("This app has no folder")?;
            open(&folder.to_string_lossy())
        }
        LaunchMode::Default => {
            let file = Path::new(&e.launch);
            if file.extension().is_some_and(|x| x == "desktop") {
                let c = command(file, &Dirs::from_env())?;
                start(&c.program, &c.args, c.cwd.as_deref())
            } else if file
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            {
                let folder = file.parent().map(|p| p.to_string_lossy().into_owned());
                start(&e.launch, &[], folder.as_deref())
            } else {
                open(&e.launch)
            }
        }
    }
}

//! File IO: directory resolution, loading with fallbacks, last-good copy, directory watcher.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use haven_api::{Config, ExecutableFinder, Issue, IssueKind, Os, Scope};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::{CONFIG_REFERENCE_TOML, STARTER_CONFIG_TOML, builtin_default, dim_missing_executables, parse};

pub const CONFIG_FILE: &str = "config.toml";
pub const REFERENCE_FILE: &str = "config-reference.toml";
pub const LAST_GOOD_FILE: &str = "config.last-good.toml";
pub const LOG_FILE: &str = "haven.log";

#[derive(Debug, thiserror::Error)]
pub enum IoError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("no config directory could be determined (set HAVEN_CONFIG or pass --config-dir)")]
    NoConfigDir,
    #[error("cannot watch {path}: {source}")]
    Watch {
        path: PathBuf,
        source: notify::Error,
    },
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> IoError + '_ {
    move |source| IoError::Io {
        path: path.to_owned(),
        source,
    }
}

/// Environment inputs for directory resolution (explicit so tests do not touch the process).
#[derive(Debug, Clone, Default)]
pub struct Env {
    pub haven_config: Option<PathBuf>,
    pub appdata: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub exe_dir: Option<PathBuf>,
}

impl Env {
    pub fn from_process() -> Self {
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Self {
            haven_config: var("HAVEN_CONFIG"),
            appdata: var("APPDATA"),
            xdg_config_home: var("XDG_CONFIG_HOME"),
            home: var("HOME").or_else(|| var("USERPROFILE")),
            exe_dir: std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_owned)),
        }
    }
}

/// Config directory: `explicit` (`--config-dir`) > `HAVEN_CONFIG` > `portable/` next to the
/// executable > `%APPDATA%\haven` (Windows) or `$XDG_CONFIG_HOME/haven` (elsewhere).
pub fn resolve_config_dir(explicit: Option<&Path>, env: &Env, os: Os) -> Result<PathBuf, IoError> {
    if let Some(p) = explicit {
        return Ok(p.to_owned());
    }
    if let Some(p) = &env.haven_config {
        return Ok(p.clone());
    }
    if let Some(portable) = env.exe_dir.as_ref().map(|d| d.join("portable")) {
        if portable.is_dir() {
            return Ok(portable);
        }
    }
    let base = match os {
        Os::Windows => env.appdata.clone(),
        _ => env
            .xdg_config_home
            .clone()
            .or_else(|| env.home.as_ref().map(|h| h.join(".config"))),
    };
    base.map(|b| b.join("haven")).ok_or(IoError::NoConfigDir)
}

#[derive(Debug, Clone)]
pub struct ConfigDirs {
    pub config_dir: PathBuf,
}

impl ConfigDirs {
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            config_dir: config_dir.into(),
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join(CONFIG_FILE)
    }

    pub fn reference_file(&self) -> PathBuf {
        self.config_dir.join(REFERENCE_FILE)
    }

    /// Logs and the last-good copy live here.
    pub fn state_dir(&self) -> PathBuf {
        self.config_dir.join("state")
    }

    pub fn last_good_file(&self) -> PathBuf {
        self.state_dir().join(LAST_GOOD_FILE)
    }

    pub fn log_file(&self) -> PathBuf {
        self.state_dir().join(LOG_FILE)
    }
}

/// Write `bytes` to `path` through a temporary file in the same directory and a rename, so a
/// reader never sees a half-written file.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), IoError> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir).map_err(io_err(dir))?;
    let mut name = path
        .file_name()
        .map(std::ffi::OsString::from)
        .unwrap_or_default();
    name.push(".tmp");
    let tmp = dir.join(name);
    let write = || -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        IoError::Io {
            path: path.to_owned(),
            source: e,
        }
    })
}

/// Writes `config-reference.toml` next to `config.toml` when its content differs from the text
/// built into this version (or the file is missing). Returns whether it wrote. The file is
/// replaced atomically; `config.toml` is never touched.
pub fn write_reference(dirs: &ConfigDirs) -> Result<bool, IoError> {
    let path = dirs.reference_file();
    if fs::read(&path).is_ok_and(|old| old == CONFIG_REFERENCE_TOML.as_bytes()) {
        return Ok(false);
    }
    atomic_write(&path, CONFIG_REFERENCE_TOML.as_bytes())?;
    Ok(true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    ConfigFile,
    LastGood,
    BuiltIn,
}

#[derive(Debug, Clone)]
pub struct Loaded {
    pub config: Config,
    pub source: Source,
    pub issues: Vec<Issue>,
}

fn io_issue(kind: IssueKind, path: &Path, msg: impl std::fmt::Display) -> Issue {
    Issue::warning(
        kind,
        Scope::File,
        path.display().to_string(),
        msg.to_string(),
    )
}

/// Treats every program as present: nothing is dimmed.
struct AllPresent;

impl ExecutableFinder for AllPresent {
    fn exists(&self, _: &str) -> bool {
        true
    }
}

/// The starter `config.toml` written on first run. On Windows the terminal slot starts Windows
/// Terminal when `wt.exe` is found and plain PowerShell otherwise.
pub fn first_run_config(os: Os, finder: &dyn ExecutableFinder) -> String {
    starter(os != Os::Windows || finder.exists("wt.exe"))
}

fn starter(windows_terminal: bool) -> String {
    const WT: &str = r#"action = { type = "run", exe = "wt.exe" }"#;
    const PS: &str = r#"action = { type = "run", exe = "powershell.exe" }"#;
    if windows_terminal {
        STARTER_CONFIG_TOML.to_owned()
    } else {
        STARTER_CONFIG_TOML.replacen(WT, PS, 1)
    }
}

/// [`load_with`] without a lookup of programs: no slot is dimmed for a missing program.
pub fn load(dirs: &ConfigDirs, os: Os) -> Loaded {
    load_with(dirs, os, &AllPresent)
}

/// Load the configuration: `config.toml`, else the last good copy, else the built-in menu.
/// A missing `config.toml` is created from the starter text. Slots whose program `finder`
/// does not find come out dim. Never fails.
pub fn load_with(dirs: &ConfigDirs, os: Os, finder: &dyn ExecutableFinder) -> Loaded {
    let mut loaded = load_file(dirs, os, finder);
    let missing = dim_missing_executables(&mut loaded.config, finder);
    loaded.issues.extend(missing);
    loaded
}

fn load_file(dirs: &ConfigDirs, os: Os, finder: &dyn ExecutableFinder) -> Loaded {
    let mut issues = Vec::new();
    let file = dirs.config_file();

    if !file.exists() {
        let text = first_run_config(os, finder);
        match atomic_write(&file, text.as_bytes()) {
            Ok(()) if keeps_own_settings(&dirs.last_good_file()) => issues.push(io_issue(
                IssueKind::Io,
                &file,
                format!(
                    "config.toml was gone, so a new one was made; your earlier settings are in {}",
                    dirs.last_good_file().display()
                ),
            )),
            Ok(()) => {}
            Err(e) => issues.push(io_issue(
                IssueKind::Io,
                &file,
                format!("cannot create default config: {e}"),
            )),
        }
    }

    match fs::read_to_string(&file) {
        Ok(text) => match parse(&text, os) {
            Ok(parsed) => {
                save_last_good(dirs, &text, &mut issues);
                issues.extend(parsed.issues);
                return Loaded {
                    config: parsed.config,
                    source: Source::ConfigFile,
                    issues,
                };
            }
            Err(errors) => issues.extend(errors),
        },
        Err(e) => issues.push(io_issue(
            IssueKind::Io,
            &file,
            format!("cannot read config: {e}"),
        )),
    }

    let last = dirs.last_good_file();
    match fs::read_to_string(&last) {
        Ok(text) => match parse(&text, os) {
            Ok(parsed) => {
                issues.push(io_issue(
                    IssueKind::Fallback,
                    &last,
                    "config.toml was not usable; running with the last good copy",
                ));
                issues.extend(parsed.issues);
                return Loaded {
                    config: parsed.config,
                    source: Source::LastGood,
                    issues,
                };
            }
            Err(_) => issues.push(io_issue(
                IssueKind::Io,
                &last,
                "the last good copy is not usable",
            )),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => issues.push(io_issue(
            IssueKind::Io,
            &last,
            format!("cannot read last good copy: {e}"),
        )),
    }

    issues.push(io_issue(
        IssueKind::Fallback,
        &file,
        "running with the built-in default menu",
    ));
    Loaded {
        config: builtin_default(),
        source: Source::BuiltIn,
        issues,
    }
}

fn is_starter(text: &str) -> bool {
    [true, false].into_iter().any(|wt| text == starter(wt))
}

/// Whether the last good copy holds settings that somebody made.
fn keeps_own_settings(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|text| !is_starter(&text))
}

fn save_last_good(dirs: &ConfigDirs, text: &str, issues: &mut Vec<Issue>) {
    let path = dirs.last_good_file();
    if fs::read(&path).is_ok_and(|old| old == text.as_bytes()) {
        return;
    }
    // A starter file that took the place of a lost config.toml is no reason to lose the copy too.
    if is_starter(text) && keeps_own_settings(&path) {
        return;
    }
    if let Err(e) = atomic_write(&path, text.as_bytes()) {
        issues.push(io_issue(
            IssueKind::Io,
            &path,
            format!("cannot save last good copy: {e}"),
        ));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigEvent {
    /// `config.toml` was created, written, renamed over or removed; the burst has settled.
    Changed,
}

/// Watches the config directory (not the file, so temp + rename saves are seen). Dropping it stops
/// the watcher.
pub struct ConfigWatcher {
    _watcher: RecommendedWatcher,
}

/// Start watching `dir`. Bursts of events for `config.toml` closer together than `debounce`
/// produce one `ConfigEvent::Changed`, sent after the burst has been quiet for `debounce`.
pub fn watch(
    dir: &Path,
    debounce: Duration,
) -> Result<(ConfigWatcher, Receiver<ConfigEvent>), IoError> {
    let (raw_tx, raw_rx) = mpsc::channel::<()>();
    let (tx, rx) = mpsc::channel();

    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(event) = res else { return };
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        if event
            .paths
            .iter()
            .any(|p| p.file_name().is_some_and(|n| n == CONFIG_FILE))
        {
            let _ = raw_tx.send(());
        }
    })
    .map_err(|source| IoError::Watch {
        path: dir.to_owned(),
        source,
    })?;
    watcher
        .watch(dir, RecursiveMode::NonRecursive)
        .map_err(|source| IoError::Watch {
            path: dir.to_owned(),
            source,
        })?;

    thread::Builder::new()
        .name("config-debounce".into())
        .spawn(move || {
            while raw_rx.recv().is_ok() {
                loop {
                    match raw_rx.recv_timeout(debounce) {
                        Ok(()) => {}
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                if tx.send(ConfigEvent::Changed).is_err() {
                    return;
                }
            }
        })
        .map_err(io_err(dir))?;

    Ok((ConfigWatcher { _watcher: watcher }, rx))
}

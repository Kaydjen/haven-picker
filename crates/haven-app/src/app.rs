//! The running instance: single-instance lock, config load, the owner thread with everything it
//! drives, the pipe, the config watcher. `run` uses the real platform; `run_with` takes any
//! backend (tests, `--headless`).

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use haven_api::Os;
use haven_config::io::{ConfigDirs, ConfigEvent, load_with, watch, write_reference};

use crate::backend::Backend;
use crate::error::AppError;
use crate::inbox::{Inbound, Inbox, Trace};
use crate::instance::{InstanceId, InstanceLock, PlatformLock};
use crate::ipc::IpcServer;
use crate::owner::{Owner, OwnerInit};
use crate::settings::WindowCommand;

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub config_dir: PathBuf,
    pub instance: InstanceId,
    pub os: Os,
    pub debounce: Duration,
    /// Log the time from each hotkey to the first frame handed to the OS (`--trace-latency`).
    pub trace_latency: bool,
    /// Wait before plugins that want it start in the background.
    pub prestart_delay: Duration,
    /// How long an error message stays when the pointer is not on it.
    pub note_time: Duration,
    /// How often a hidden cursor is vouched for (the cursor comes back by itself after a few
    /// missed refreshes).
    pub cursor_refresh: Duration,
    /// The guard process, when haven runs under one.
    pub supervision: Option<Arc<dyn Supervision>>,
    /// Makes this run fail on purpose after a delay (tests of the guard).
    pub fault: Option<(Fault, Duration)>,
    /// Quit on SIGTERM, SIGINT and SIGHUP (Linux; only for a process that is haven and
    /// nothing else).
    pub stop_on_signals: bool,
    /// Opens the settings window; without it `config.toml` is opened.
    pub window: Option<WindowCommand>,
}

/// What haven tells the guard process that watches it.
pub trait Supervision: Send + Sync + std::fmt::Debug {
    /// The instance lock is held and the pipe listens: start watching.
    fn started(&self);
    /// "Still alive", once a second from the owner thread.
    fn beat(&self);
    /// The end that is coming is a normal one.
    fn quitting(&self) {}
}

/// A failure made on purpose, to test what happens after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The process ends abnormally.
    Crash,
    /// The owner thread stops for good; the process stays alive.
    Hang,
}

impl RunOptions {
    pub fn new(config_dir: PathBuf, instance: InstanceId) -> Self {
        Self {
            config_dir,
            instance,
            os: Os::current(),
            debounce: Duration::from_millis(150),
            trace_latency: false,
            prestart_delay: Duration::from_secs(10),
            note_time: Duration::from_secs(5),
            cursor_refresh: Duration::from_secs(1),
            supervision: None,
            fault: None,
            stop_on_signals: false,
            window: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    /// The instance ran and was told to quit.
    Quit,
    /// Another instance holds the lock; nothing was started.
    AlreadyRunning,
}

/// Run an instance on the real platform until it receives `quit`. Blocks the calling thread.
#[cfg(windows)]
pub fn run(options: &RunOptions) -> Result<RunOutcome, AppError> {
    // The lock comes first: a second start must not touch the desktop.
    let Some(lock) = <PlatformLock as InstanceLock>::acquire(&options.instance)? else {
        tracing::info!("another instance is already running; nothing to do");
        return Ok(RunOutcome::AlreadyRunning);
    };
    let backend = Backend::windows().map_err(|e| AppError::Platform(e.to_string()))?;
    let outcome = serve(options, backend);
    drop(lock);
    outcome
}

/// Run an instance on the real platform until it receives `quit`. Blocks the calling thread.
#[cfg(target_os = "linux")]
pub fn run(options: &RunOptions) -> Result<RunOutcome, AppError> {
    // The lock comes first: a second start must not touch the desktop.
    let Some(_lock) = <PlatformLock as InstanceLock>::acquire(&options.instance)? else {
        tracing::info!("another instance is already running; nothing to do");
        return Ok(RunOutcome::AlreadyRunning);
    };
    let backend = Backend::linux().map_err(|e| AppError::Platform(e.to_string()))?;
    serve(options, backend)
}

/// Without a real backend there is nothing to run.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn run(options: &RunOptions) -> Result<RunOutcome, AppError> {
    run_with(options, Backend::headless())
}

/// Run an instance with the given backend until it receives `quit`.
pub fn run_with(options: &RunOptions, backend: Backend) -> Result<RunOutcome, AppError> {
    let Some(_lock) = <PlatformLock as InstanceLock>::acquire(&options.instance)? else {
        tracing::info!("another instance is already running; nothing to do");
        return Ok(RunOutcome::AlreadyRunning);
    };
    serve(options, backend)
}

fn serve(options: &RunOptions, backend: Backend) -> Result<RunOutcome, AppError> {
    let dirs = ConfigDirs::new(&options.config_dir);
    // The reference of every setting follows the version of haven; config.toml is never touched.
    match write_reference(&dirs) {
        Ok(true) => tracing::info!("config-reference.toml written"),
        Ok(false) => {}
        Err(e) => tracing::warn!("cannot write config-reference.toml: {e}"),
    }
    let finder = Arc::clone(&backend.finder);
    let loaded = load_with(&dirs, options.os, &*finder);
    tracing::info!(
        source = ?loaded.source,
        menus = loaded.config.menus.len(),
        dir = %dirs.config_dir.display(),
        "haven started"
    );

    let (inbox, rx) = Inbox::channel();
    let trace = Trace::new(options.trace_latency);
    let mut owner = Owner::new(OwnerInit {
        backend,
        inbox: inbox.clone(),
        rx,
        dirs: dirs.clone(),
        os: options.os,
        trace,
        prestart_delay: options.prestart_delay,
        note_time: options.note_time,
        cursor_refresh: options.cursor_refresh,
        supervision: options.supervision.clone(),
        window: options.window.clone(),
    })
    .map_err(AppError::Start)?;
    let server = IpcServer::start(&options.instance, inbox.clone())?;
    #[cfg(target_os = "linux")]
    if options.stop_on_signals
        && let Err(e) = crate::signals::watch(inbox.clone(), options.supervision.clone())
    {
        tracing::warn!("signals will end haven without a proper quit: {e}");
    }
    if let Some(s) = &options.supervision {
        s.started();
    }
    owner.boot(loaded);
    if let Some((fault, after)) = options.fault {
        let tx = inbox.clone();
        let _ = thread::Builder::new()
            .name("haven-fault".into())
            .spawn(move || {
                thread::sleep(after);
                tx.post(Inbound::Fault(fault));
            });
    }

    // Keep the watcher alive for the whole run. It reads and parses on its own thread; the owner
    // only applies the result.
    let _watcher = match watch(&options.config_dir, options.debounce) {
        Ok((watcher, rx)) => {
            let tx: Inbox = inbox.clone();
            let os = options.os;
            let _ = thread::Builder::new()
                .name("haven-config".into())
                .spawn(move || {
                    while let Ok(ConfigEvent::Changed) = rx.recv() {
                        tracing::info!("config.toml changed");
                        tx.post(Inbound::Config(Box::new(load_with(&dirs, os, &*finder))));
                    }
                });
            Some(watcher)
        }
        Err(e) => {
            tracing::warn!("config watcher not started: {e}");
            None
        }
    };
    drop(inbox);

    owner.run();
    server.shutdown();
    if let Some(s) = &options.supervision {
        s.quitting();
    }
    Ok(RunOutcome::Quit)
}

//! The running instance: loads the config, serves the pipe, reloads on change, stays until `quit`.

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use haven_api::{Config, Issue, Os, Severity};
use haven_config::io::{ConfigDirs, ConfigEvent, Source, load, watch};
use serde_json::json;

use crate::error::AppError;
use crate::instance::{InstanceId, InstanceLock, PlatformLock};
use crate::ipc::{IpcServer, Request, Response};
use crate::state::{Snapshot, to_json};

pub enum Event {
    Command {
        request: Request,
        reply: Sender<Response>,
    },
    ConfigChanged,
}

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub config_dir: PathBuf,
    pub instance: InstanceId,
    pub os: Os,
    pub debounce: Duration,
}

impl RunOptions {
    pub fn new(config_dir: PathBuf, instance: InstanceId) -> Self {
        Self {
            config_dir,
            instance,
            os: Os::current(),
            debounce: Duration::from_millis(150),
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

struct Runtime {
    dirs: ConfigDirs,
    os: Os,
    config: Config,
    source: Source,
    issues: Vec<Issue>,
    open_menu: Option<String>,
    reload_pending: bool,
}

impl Runtime {
    fn reload(&mut self) {
        let loaded = load(&self.dirs, self.os);
        log_issues(&loaded.issues);
        tracing::info!(source = ?loaded.source, menus = loaded.config.menus.len(), "config loaded");
        self.config = loaded.config;
        self.source = loaded.source;
        self.issues = loaded.issues;
        self.reload_pending = false;
        if let Some(open) = &self.open_menu {
            if self
                .config
                .menus
                .get(open)
                .is_none_or(|m| m.disabled.is_some())
            {
                self.open_menu = None;
            }
        }
    }

    /// A reload while a menu is open waits until it closes.
    fn request_reload(&mut self) -> bool {
        if self.open_menu.is_some() {
            self.reload_pending = true;
            false
        } else {
            self.reload();
            true
        }
    }

    fn handle(&mut self, request: Request) -> (Response, bool) {
        match request {
            Request::Open { menu } => (self.toggle(&menu), false),
            Request::State => (Response::ok(self.snapshot()), false),
            Request::Reload => {
                let applied = self.request_reload();
                let data = json!({ "applied": applied, "deferred": !applied, "source": self.source, "issues": self.issues.len() });
                (Response::ok(data), false)
            }
            Request::Quit => (Response::ok(json!({ "quitting": true })), true),
        }
    }

    fn toggle(&mut self, menu: &str) -> Response {
        let Some(found) = self.config.menus.get(menu) else {
            return Response::err(format!("unknown menu `{menu}`"));
        };
        if let Some(reason) = &found.disabled {
            return Response::err(format!("menu `{menu}` is disabled: {reason}"));
        }
        let action = if self.open_menu.as_deref() == Some(menu) {
            self.open_menu = None;
            "closed"
        } else {
            self.open_menu = Some(menu.to_owned());
            "opened"
        };
        tracing::info!(menu, action, "open command");
        if self.open_menu.is_none() && self.reload_pending {
            self.reload();
        }
        Response::ok(json!({ "action": action, "menu": menu, "open_menu": self.open_menu }))
    }

    fn snapshot(&self) -> serde_json::Value {
        to_json(&Snapshot {
            config_dir: &self.dirs.config_dir,
            config: &self.config,
            source: self.source,
            issues: &self.issues,
            open_menu: self.open_menu.as_deref(),
            reload_pending: self.reload_pending,
        })
    }
}

fn log_issues(issues: &[Issue]) {
    for issue in issues {
        match issue.severity {
            Severity::Error => tracing::error!("config: {issue}"),
            Severity::Warning => tracing::warn!("config: {issue}"),
        }
    }
}

/// Run an instance until it receives `quit`. Blocks the calling thread.
pub fn run(options: &RunOptions) -> Result<RunOutcome, AppError> {
    let Some(_lock) = <PlatformLock as InstanceLock>::acquire(&options.instance)? else {
        tracing::info!("another instance is already running; nothing to do");
        return Ok(RunOutcome::AlreadyRunning);
    };

    let dirs = ConfigDirs::new(&options.config_dir);
    let loaded = load(&dirs, options.os);
    log_issues(&loaded.issues);
    tracing::info!(
        source = ?loaded.source,
        menus = loaded.config.menus.len(),
        dir = %dirs.config_dir.display(),
        "haven started"
    );
    let mut runtime = Runtime {
        dirs,
        os: options.os,
        config: loaded.config,
        source: loaded.source,
        issues: loaded.issues,
        open_menu: None,
        reload_pending: false,
    };

    let (events_tx, events) = mpsc::channel();
    let server = IpcServer::start(&options.instance, events_tx.clone())?;

    // Keep the watcher alive for the whole run.
    let _watcher = match watch(&options.config_dir, options.debounce) {
        Ok((watcher, rx)) => {
            let tx = events_tx.clone();
            let _ = thread::Builder::new()
                .name("config-events".into())
                .spawn(move || {
                    while let Ok(ConfigEvent::Changed) = rx.recv() {
                        if tx.send(Event::ConfigChanged).is_err() {
                            break;
                        }
                    }
                });
            Some(watcher)
        }
        Err(e) => {
            tracing::warn!("config watcher not started: {e}");
            None
        }
    };
    drop(events_tx);

    while let Ok(event) = events.recv() {
        match event {
            Event::ConfigChanged => {
                tracing::info!("config.toml changed");
                runtime.request_reload();
            }
            Event::Command { request, reply } => {
                let (response, quit) = runtime.handle(request);
                let _ = reply.send(response);
                if quit {
                    break;
                }
            }
        }
    }

    tracing::info!("haven stopping");
    server.shutdown();
    Ok(RunOutcome::Quit)
}

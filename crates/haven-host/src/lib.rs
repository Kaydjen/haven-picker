//! Plugin process host: discovers manifests, spawns plugin processes, frames their JSON lines,
//! enforces deadlines and reports what happened as `(PluginId, HostEvent)`.
//!
//! The host reports facts only. Restart backoff, the crash counter and the plugin state
//! machine belong to the core's supervisor (design 6.4). Plugins use plain threads; the only
//! operating system specific code lives in the small `os` module.

mod deadlines;
mod discover;
mod error;
#[allow(unsafe_code, clippy::unused_self)]
mod os;
mod process;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use haven_protocol::methods::method;
use haven_protocol::rpc::{Id, RpcError};
use haven_protocol::{
    ActionInvokeParams, MAX_LINE_BYTES, Manifest, PluginId, RequestKind, SearchQueryParams,
    UiInputParams,
};
use serde_json::{Value, json};

pub use deadlines::Deadlines;
pub use discover::{
    DiscoveredPlugin, Discovery, DiscoveryIssue, MANIFEST_FILE, discover, load_manifest,
};
pub use error::Error;
pub use haven_protocol::{ExitCause, HostError, HostEvent, KillReason};
pub use process::SpawnSpec;

use process::Shared;

fn with_exe_suffix(p: &Path) -> PathBuf {
    let mut s = p.to_path_buf().into_os_string();
    s.push(std::env::consts::EXE_SUFFIX);
    PathBuf::from(s)
}

impl SpawnSpec {
    /// Builds the spec for an rpc plugin from its manifest. `dir` is the directory holding
    /// `plugin.toml`; a relative `exe` is looked up there (with the platform suffix added when
    /// the bare name does not exist). Settings, locale, first-start and log path are left at
    /// defaults for the caller to fill.
    pub fn from_manifest(manifest: &Manifest, dir: &Path) -> Result<SpawnSpec, Error> {
        let (exe, args) = manifest
            .rpc
            .as_ref()
            .and_then(|r| r.resolve(os::OS_NAME))
            .ok_or_else(|| {
                Error::NoCommand(manifest.id.clone(), "no [rpc] executable for this OS".to_owned())
            })?;
        let mut path = PathBuf::from(&exe);
        if path.is_relative() {
            let mut candidate = dir.join(&path);
            if !candidate.exists() && !std::env::consts::EXE_SUFFIX.is_empty() {
                let mut with_suffix = candidate.clone().into_os_string();
                with_suffix.push(std::env::consts::EXE_SUFFIX);
                if Path::new(&with_suffix).exists() {
                    candidate = PathBuf::from(with_suffix);
                }
            }
            if !candidate.exists()
                && let Some(beside) = std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent().map(|p| p.join(&path)))
                    .map(|p| with_exe_suffix(&p))
                    .filter(|p| p.exists())
            {
                // A bundled plugin built next to the app (a cargo build): its program sits in
                // the app's folder while its manifest stays in the source tree.
                candidate = beside;
            }
            path = candidate;
        }
        Ok(SpawnSpec {
            id: PluginId::new(&manifest.id),
            exe: path,
            args,
            dir: dir.to_path_buf(),
            env: Vec::new(),
            first_start: true,
            locale: "en".to_owned(),
            settings: json!({}),
            granted: manifest.capabilities.clone(),
            deadlines: manifest
                .deadlines
                .as_ref()
                .map_or_else(Deadlines::default, |o| Deadlines::default().with_overrides(o)),
            stderr_log: None,
        })
    }
}

/// Owns the plugin processes. Dropping it kills them all (job object / process groups); for a
/// polite end call [`Host::quit_all`] first.
pub struct Host {
    sink: Arc<dyn Fn(PluginId, HostEvent) + Send + Sync>,
    ids: Arc<AtomicU64>,
    // Process threads hold only a weak reference, so dropping the host closes the job.
    job: Arc<os::Job>,
    procs: Mutex<HashMap<PluginId, Arc<Shared>>>,
    max_line: usize,
}

impl Host {
    /// `sink` receives every event. It is called from host threads and must only post (no
    /// blocking, no calls back into the host).
    pub fn new(sink: impl Fn(PluginId, HostEvent) + Send + Sync + 'static) -> Result<Host, Error> {
        Ok(Host {
            sink: Arc::new(sink),
            ids: Arc::new(AtomicU64::new(1)),
            job: Arc::new(os::Job::new().map_err(Error::Job)?),
            procs: Mutex::new(HashMap::new()),
            max_line: MAX_LINE_BYTES,
        })
    }

    /// A host that delivers events through a channel.
    pub fn channel() -> Result<(Host, Receiver<(PluginId, HostEvent)>), Error> {
        let (tx, rx) = mpsc::channel();
        let host = Host::new(move |id, ev| {
            let _ = tx.send((id, ev));
        })?;
        Ok((host, rx))
    }

    /// Lowers the line cap (tests).
    #[must_use]
    pub fn with_max_line(mut self, bytes: usize) -> Self {
        self.max_line = bytes;
        self
    }

    fn procs(&self) -> MutexGuard<'_, HashMap<PluginId, Arc<Shared>>> {
        self.procs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, id: &PluginId) -> Result<Arc<Shared>, Error> {
        match self.procs().get(id) {
            Some(p) if !p.is_exited() => Ok(p.clone()),
            _ => Err(Error::NotRunning(id.clone())),
        }
    }

    /// Starts the process and sends `initialize`; `Ready` or an initialize `Error` follows as
    /// an event. Returns the handle of the `initialize` request. Fails if a process of this
    /// plugin is still alive.
    pub fn spawn(&self, spec: SpawnSpec) -> Result<u64, Error> {
        let id = spec.id.clone();
        let mut procs = self.procs();
        if procs.get(&id).is_some_and(|p| !p.is_exited()) {
            return Err(Error::AlreadyRunning(id));
        }
        let (shared, handle) =
            process::start(spec, &self.job, self.sink.clone(), self.ids.clone(), self.max_line)?;
        procs.insert(id, shared);
        Ok(handle)
    }

    /// True while the process of this plugin lives (ready or not).
    pub fn is_running(&self, id: &PluginId) -> bool {
        self.get(id).is_ok()
    }

    /// True once the handshake succeeded and the process lives.
    pub fn is_ready(&self, id: &PluginId) -> bool {
        self.get(id).is_ok_and(|p| p.is_ready())
    }

    /// Process id of the latest process of this plugin (also after it exited).
    pub fn pid(&self, id: &PluginId) -> Option<u32> {
        self.procs().get(id).map(|p| p.pid)
    }

    /// The last bytes the plugin wrote to stderr (diagnostics).
    pub fn stderr_tail(&self, id: &PluginId) -> String {
        self.procs().get(id).map(|p| p.stderr_tail()).unwrap_or_default()
    }

    /// Sends `action.invoke`; the handle comes back in `Response` / `Error`. The plugin is first
    /// allowed to take the foreground (Windows). Never retried by the host.
    pub fn invoke(&self, id: &PluginId, params: &ActionInvokeParams) -> Result<u64, Error> {
        let p = self.get(id)?;
        os::allow_set_foreground(p.pid);
        p.request(
            RequestKind::Invoke,
            method::ACTION_INVOKE,
            serde_json::to_value(params).unwrap_or_default(),
            p.deadlines().invoke,
        )
    }

    /// Sends `ui.input` for the hub surface; the handle comes back in `Response` / `Error`, as
    /// for an invoke (same deadline, and the plugin may take the foreground).
    pub fn hub_input(&self, id: &PluginId, params: &UiInputParams) -> Result<u64, Error> {
        let p = self.get(id)?;
        os::allow_set_foreground(p.pid);
        p.request(
            RequestKind::Invoke,
            method::UI_INPUT,
            serde_json::to_value(params).unwrap_or_default(),
            p.deadlines().invoke,
        )
    }

    /// Tells the plugin that the centre of the wheel came into view (`menu.opened`) or went
    /// away (`menu.closed`).
    pub fn hub_visible(&self, id: &PluginId, visible: bool) -> Result<(), Error> {
        let name = if visible { method::MENU_OPENED } else { method::MENU_CLOSED };
        self.get(id)?.notify(name, json!({ "surface": "hub" }))
    }

    /// Sends `search.query`. Rows arrive as `SearchItems` (`done` on the last); after the soft
    /// deadline the plugin is told to cancel and the rest is dropped.
    pub fn search(&self, id: &PluginId, params: &SearchQueryParams) -> Result<u64, Error> {
        let p = self.get(id)?;
        p.request(
            RequestKind::Search { search_id: params.search_id },
            method::SEARCH_QUERY,
            serde_json::to_value(params).unwrap_or_default(),
            p.deadlines().search,
        )
    }

    /// Cancels a request: its answer and further rows are dropped and the plugin gets
    /// `$/cancelRequest`. An action still has the grace to answer: `LateAnswer` if it does, a
    /// kill if not. For anything else no event is sent.
    pub fn cancel(&self, id: &PluginId, request: u64) {
        if let Ok(p) = self.get(id) {
            p.cancel(request);
        }
    }

    /// Answers a `HostCall` (`call_id` as delivered).
    pub fn respond(
        &self,
        id: &PluginId,
        call_id: Id,
        outcome: Result<Value, RpcError>,
    ) -> Result<(), Error> {
        self.get(id)?.respond(call_id, outcome)
    }

    /// Sends `settings.changed`.
    pub fn settings_changed(&self, id: &PluginId, values: Value) -> Result<(), Error> {
        self.get(id)?.notify(method::SETTINGS_CHANGED, json!({ "values": values }))
    }

    /// Polite end of one plugin: `shutdown`, `exit`, grace, kill. `Exited` follows.
    pub fn quit(&self, id: &PluginId) {
        if let Ok(p) = self.get(id) {
            p.quit();
        }
    }

    /// Polite end of every plugin.
    pub fn quit_all(&self) {
        let all: Vec<Arc<Shared>> = self.procs().values().cloned().collect();
        for p in all {
            p.quit();
        }
    }

    /// Kills one plugin at once. `Exited` follows.
    pub fn kill(&self, id: &PluginId) {
        if let Ok(p) = self.get(id) {
            p.kill_now();
        }
    }
}

//! The bridge between the core's plugin supervisor and `haven-host`: finds plugins, starts
//! their processes, turns the core's calls into protocol requests and the host's events into the
//! core's facts. It decides nothing (restarts, deadlines and crash counting are the core's).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use haven_api::{ActionSpec, PluginId, RequestId, RowAction, SearchId, SearchRow};
use haven_config::io::ConfigDirs;
use haven_core::search::PLUGIN_ROW_CAP;
use haven_core::{HubCommand, PluginCall, PluginFact, PluginSearchItem};
use haven_host::{
    Deadlines, Host, HostError, HostEvent, SpawnSpec, discover as discover_plugins,
};
use haven_protocol::{HubInput, Surface, UiInput, UiInputParams, UiInputResult};
use haven_protocol::host_api::HostRequest;
use haven_protocol::rpc::Id;
use haven_protocol::{
    ActionInvokeParams, InvokeContext, Manifest, PluginId as HostId, PluginKind, RequestKind, SearchItem,
    SearchQueryParams,
};
use serde_json::{Value, json};

/// Most rows asked from one plugin per search.
const SEARCH_LIMIT: u32 = 20;

/// The host's own reading of a row variant when the plugin gave no action for it: "admin" runs a
/// program elevated, "folder" opens the folder of the program or file; `Default` and `Fill` keep
/// `spec`.
fn variant_of(spec: ActionSpec, action: RowAction) -> ActionSpec {
    let parent = |p: &str| {
        Path::new(p)
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .map(|d| d.to_string_lossy().into_owned())
    };
    match (action, spec) {
        (RowAction::Admin, ActionSpec::Run(mut r)) => {
            r.elevate = true;
            ActionSpec::Run(r)
        }
        (RowAction::Folder, ActionSpec::Run(r)) => match parent(&r.exe) {
            Some(target) => ActionSpec::Open { target },
            None => ActionSpec::Run(r),
        },
        (RowAction::Folder, ActionSpec::Open { target }) => match parent(&target) {
            Some(target) => ActionSpec::Open { target },
            None => ActionSpec::Open { target },
        },
        (_, s) => s,
    }
}

pub fn host_id(id: &PluginId) -> HostId {
    HostId::new(id.as_str())
}

pub fn api_id(id: &HostId) -> PluginId {
    PluginId::new(id.as_str())
}

struct Found {
    manifest: Manifest,
    dir: PathBuf,
}

/// A search row with its score and its action (as the plugin sent it).
type Scored = (f64, PluginSearchItem, (String, RowSpec));
/// A row's action and its variants.
type RowSpec = (Value, BTreeMap<String, Value>);

enum Tracked {
    Invoke(RequestId),
    Search(RequestId, u64),
    /// A `ui.input` for the centre.
    Hub(RequestId),
}

/// What the owner does after the bridge looked at a host event.
pub enum Out {
    Fact(PluginFact),
    /// A `host.*` call of the plugin to answer.
    Call {
        plugin: HostId,
        call_id: Option<Id>,
        call: HostRequest,
    },
    /// The plugin broke the protocol (it is killed; the exit follows).
    Protocol(String),
}

/// What the owner does after the bridge looked at a call of the core.
pub enum CallOut {
    /// The request is on its way; its answer comes back as host events.
    Sent,
    /// The plugin has no process: run this action in the app, then answer the request.
    Perform(ActionSpec),
    /// The call failed before it was sent.
    Failed(String),
}

pub struct Bridge {
    host: Arc<Host>,
    found: BTreeMap<String, Found>,
    handles: HashMap<u64, (String, Tracked)>,
    /// Ids and actions of the rows handed to the core, by their position: what `Activate` runs.
    row_actions: HashMap<(String, u64), Vec<(String, RowSpec)>>,
    settings_sent: HashMap<String, Value>,
}

impl Bridge {
    pub fn new(host: Arc<Host>) -> Self {
        Self {
            host,
            found: BTreeMap::new(),
            handles: HashMap::new(),
            row_actions: HashMap::new(),
            settings_sent: HashMap::new(),
        }
    }

    pub fn host(&self) -> &Arc<Host> {
        &self.host
    }

    /// Plugin directories in priority order: the configured one, `<config>/plugins`, and
    /// `<exe dir>/plugins`.
    pub fn plugin_dirs(config_dir: &Path, configured: Option<&str>) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Some(d) = configured.filter(|d| !d.is_empty()) {
            dirs.push(PathBuf::from(d));
        }
        dirs.push(config_dir.join("plugins"));
        if let Some(exe_dir) = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(Path::to_path_buf))
        {
            dirs.push(exe_dir.join("plugins"));
            if let Some(src) = source_plugins_dir(&exe_dir) {
                dirs.push(src);
            }
        }
        dirs
    }

    /// Scans the directories; returns what the core must be told, and the manifests that could
    /// not be used (for the log).
    pub fn discover(&mut self, dirs: &[PathBuf]) -> (Vec<(PluginId, PluginFact)>, Vec<String>) {
        let found = discover_plugins(dirs);
        let source = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().and_then(source_plugins_dir));
        let mut facts = Vec::new();
        for p in found.plugins {
            if source.as_deref().is_some_and(|src| is_test_plugin(src, &p.dir)) {
                continue;
            }
            let m = &p.manifest;
            let rpc = m.kind == PluginKind::Rpc;
            // Only a resident plugin answers search queries (declarative search is not run).
            let searchable = rpc && m.search.is_some();
            facts.push((
                PluginId::new(&m.id),
                PluginFact::Discovered {
                    prestart: m.prestart() && rpc,
                    searchable,
                    keyword: m.keyword.clone(),
                    selection_actions: Vec::new(),
                    deadlines: m.deadlines.unwrap_or_default(),
                    keep_open_on_blur: m.keep_open_on_blur,
                },
            ));
            self.found.insert(
                m.id.clone(),
                Found {
                    manifest: p.manifest,
                    dir: p.dir,
                },
            );
        }
        let issues = found
            .issues
            .iter()
            .map(|i| format!("{}: {}", i.dir.display(), i.message))
            .collect();
        (facts, issues)
    }

    pub fn is_declarative(&self, id: &PluginId) -> bool {
        self.found
            .get(id.as_str())
            .is_some_and(|f| f.manifest.kind == PluginKind::Declarative)
    }

    pub fn known(&self) -> Vec<PluginId> {
        self.found.keys().map(|k| PluginId::new(k.as_str())).collect()
    }

    pub fn prestart_ids(&self) -> Vec<PluginId> {
        self.found
            .values()
            .filter(|f| f.manifest.kind == PluginKind::Rpc && f.manifest.prestart())
            .map(|f| PluginId::new(&f.manifest.id))
            .collect()
    }

    /// The settings object of a plugin: manifest defaults overlaid with `[plugins.<id>]`.
    pub fn settings(&self, id: &str, entry: Option<&haven_api::PluginEntry>) -> Value {
        let mut map = serde_json::Map::new();
        if let Some(f) = self.found.get(id) {
            for s in &f.manifest.settings {
                if let Some(d) = &s.default {
                    map.insert(s.key.clone(), d.clone());
                }
            }
        }
        if let Some(e) = entry {
            for (k, v) in &e.settings {
                if let Ok(v) = serde_json::to_value(v) {
                    map.insert(k.clone(), v);
                }
            }
        }
        Value::Object(map)
    }

    /// Starts the process of `id`. A declarative plugin has none: it is ready at once.
    pub fn spawn(
        &mut self,
        id: &PluginId,
        restart: bool,
        settings: Value,
        dirs: &ConfigDirs,
    ) -> Result<bool, String> {
        let f = self
            .found
            .get(id.as_str())
            .ok_or_else(|| format!("plugin {id} is not installed"))?;
        if f.manifest.kind == PluginKind::Declarative {
            return Ok(false);
        }
        let mut spec = SpawnSpec::from_manifest(&f.manifest, &f.dir).map_err(|e| e.to_string())?;
        spec.first_start = !restart;
        spec.deadlines = if restart {
            spec.deadlines
        } else {
            Deadlines { ..spec.deadlines }
        };
        spec.settings = settings.clone();
        let log_dir = dirs.state_dir().join("plugins");
        if fs::create_dir_all(&log_dir).is_ok() {
            spec.stderr_log = Some(log_dir.join(format!("{id}.log")));
        }
        self.settings_sent.insert(id.to_string(), settings);
        self.host.spawn(spec).map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// Sends `settings.changed` to the running plugins whose settings differ from what they
    /// were started or last told with.
    pub fn settings_changed(&mut self, id: &PluginId, now: Value) {
        let hid = host_id(id);
        if !self.host.is_ready(&hid) {
            return;
        }
        if self.settings_sent.get(id.as_str()) != Some(&now) {
            match self.host.settings_changed(&hid, now.clone()) {
                Ok(()) => {
                    self.settings_sent.insert(id.to_string(), now);
                }
                Err(e) => {
                    tracing::warn!(target: "plugin", "{id}: settings not delivered: {e}");
                }
            }
        }
    }

    // ---- calls of the core ----

    pub fn call(
        &mut self,
        plugin: &PluginId,
        req: RequestId,
        call: PluginCall,
        foreground: Option<String>,
    ) -> CallOut {
        let hid = host_id(plugin);
        let declarative = self.is_declarative(plugin);
        match call {
            PluginCall::Invoke {
                action,
                params,
                selection,
            } => {
                if declarative {
                    return self.declared_action(plugin, &action);
                }
                let params = serde_json::to_value(&params).unwrap_or(Value::Null);
                let p = ActionInvokeParams {
                    action,
                    params,
                    context: InvokeContext {
                        selection,
                        query: None,
                        cwd: None,
                        foreground,
                    },
                };
                match self.host.invoke(&hid, &p) {
                    Ok(h) => {
                        self.handles.insert(h, (plugin.to_string(), Tracked::Invoke(req)));
                        CallOut::Sent
                    }
                    Err(e) => CallOut::Failed(e.to_string()),
                }
            }
            PluginCall::Search {
                search,
                query,
                scope,
            } => {
                if declarative {
                    return CallOut::Failed("a declarative plugin has no search".to_owned());
                }
                let p = SearchQueryParams {
                    search_id: search.0,
                    query,
                    limit: SEARCH_LIMIT,
                    scope,
                };
                match self.host.search(&hid, &p) {
                    Ok(h) => {
                        self.handles.insert(h, (plugin.to_string(), Tracked::Search(req, search.0)));
                        CallOut::Sent
                    }
                    Err(e) => CallOut::Failed(e.to_string()),
                }
            }
            PluginCall::HubShown(visible) => match self.host.hub_visible(&hid, visible) {
                Ok(()) => CallOut::Sent,
                Err(e) => CallOut::Failed(e.to_string()),
            },
            PluginCall::HubInput { input } => match self.host.hub_input(&hid, &hub_params(input)) {
                Ok(h) => {
                    self.handles.insert(h, (plugin.to_string(), Tracked::Hub(req)));
                    CallOut::Sent
                }
                Err(e) => CallOut::Failed(e.to_string()),
            },
            PluginCall::Activate { search, item, action } => {
                let row = self
                    .row_actions
                    .get(&(plugin.to_string(), search.0))
                    .and_then(|rows| rows.get(item))
                    .map(|(_, spec)| spec.clone());
                let Some((default, variants)) = row else {
                    return CallOut::Failed("the row is gone".to_owned());
                };
                let chosen = variants.get(action.as_str()).cloned();
                let spec = match chosen {
                    Some(v) => serde_json::from_value::<ActionSpec>(v),
                    None => serde_json::from_value::<ActionSpec>(default)
                        .map(|s| variant_of(s, action)),
                };
                match spec {
                    Ok(spec) => CallOut::Perform(spec),
                    Err(e) => CallOut::Failed(format!("the row has no usable action: {e}")),
                }
            }
        }
    }

    /// The action a declarative plugin lists under `action` (what its manifest says).
    fn declared_action(&self, plugin: &PluginId, action: &str) -> CallOut {
        let Some(found) = self.found.get(plugin.as_str()) else {
            return CallOut::Failed(format!("plugin {plugin} is not installed"));
        };
        let Some(a) = found.manifest.actions.iter().find(|a| a.id == action) else {
            return CallOut::Failed(format!("plugin {plugin} has no action {action}"));
        };
        match a.action.clone().map(serde_json::from_value::<ActionSpec>) {
            Some(Ok(spec)) => CallOut::Perform(spec),
            Some(Err(e)) => CallOut::Failed(format!("action {action}: {e}")),
            None => CallOut::Failed(format!("action {action} has nothing to run")),
        }
    }

    pub fn cancel(&mut self, plugin: &PluginId, req: RequestId) {
        let found = self.handles.iter().find_map(|(h, (_, t))| match t {
            Tracked::Search(r, _) if *r == req => Some((*h, true)),
            // Kept: the plugin may still answer within the grace.
            Tracked::Invoke(r) | Tracked::Hub(r) if *r == req => Some((*h, false)),
            _ => None,
        });
        if let Some((h, forget)) = found {
            if forget {
                self.handles.remove(&h);
            }
            self.host.cancel(&host_id(plugin), h);
        }
    }

    pub fn kill(&mut self, plugin: &PluginId) {
        // Rows already on their way from the process must not change the actions any more.
        self.handles.retain(|_, (p, _)| p != plugin.as_str());
        self.host.kill(&host_id(plugin));
    }

    /// A new search replaces the rows of the old ones.
    pub fn forget_search(&mut self, keep: u64) {
        self.row_actions.retain(|(_, s), _| *s >= keep);
    }

    // ---- events of the host ----

    pub fn event(&mut self, plugin: &HostId, event: HostEvent) -> Vec<Out> {
        let pid = plugin.to_string();
        match event {
            HostEvent::Ready { .. } => vec![Out::Fact(PluginFact::Ready)],
            HostEvent::Exited { code, .. } => {
                self.handles.retain(|_, (p, _)| *p != pid);
                vec![Out::Fact(PluginFact::Exited { code })]
            }
            HostEvent::Response { request, result, .. } => {
                match self.handles.remove(&request).map(|(_, t)| t) {
                    Some(Tracked::Invoke(req)) => vec![Out::Fact(PluginFact::Response { req })],
                    Some(Tracked::Hub(req)) => {
                        vec![Out::Fact(if asks_to_close(result) {
                            PluginFact::HubClose { req }
                        } else {
                            PluginFact::Response { req }
                        })]
                    }
                    _ => Vec::new(),
                }
            }
            // Nothing is done with the answer, but the core must not end the plugin.
            HostEvent::LateAnswer { request } => match self.handles.remove(&request) {
                Some((_, Tracked::Invoke(req) | Tracked::Hub(req))) => {
                    vec![Out::Fact(PluginFact::Response { req })]
                }
                _ => Vec::new(),
            },
            HostEvent::HubUpdate { content } => {
                vec![Out::Fact(PluginFact::HubUpdate(content))]
            }
            HostEvent::Error {
                request,
                kind,
                error,
            } => self.error(request, &kind, &error),
            HostEvent::SearchItems {
                search_id,
                items,
                done,
            } => self.search_items(&pid, search_id, items, done),
            HostEvent::HostCall { call_id, call } => vec![Out::Call {
                plugin: plugin.clone(),
                call_id,
                call,
            }],
            HostEvent::ProtocolError { detail } => vec![Out::Protocol(detail)],
        }
    }

    fn error(&mut self, request: u64, kind: &RequestKind, error: &HostError) -> Vec<Out> {
        // After its deadline an action has the grace to answer: `LateAnswer`.
        if matches!(error, HostError::Deadline { .. })
            && let Some((_, Tracked::Invoke(req) | Tracked::Hub(req))) = self.handles.get(&request)
        {
            return vec![Out::Fact(PluginFact::Timeout { req: *req })];
        }
        let tracked = self.handles.remove(&request).map(|(_, t)| t);
        let Some(Tracked::Invoke(req) | Tracked::Search(req, _) | Tracked::Hub(req)) = tracked
        else {
            if matches!(kind, RequestKind::Initialize) {
                tracing::warn!(target: "plugin", "initialize failed: {error}");
            }
            return Vec::new();
        };
        match error {
            HostError::Deadline { .. } => vec![Out::Fact(PluginFact::Timeout { req })],
            // The process ended under the request: the exit that follows drops it.
            HostError::PluginGone => Vec::new(),
            other => vec![Out::Fact(PluginFact::Error {
                req,
                msg: other.to_string(),
            })],
        }
    }

    /// A batch of rows. Each batch goes to the core as it arrives; the row actions are kept by
    /// their position in the plugin's whole answer. An item whose id came in an earlier batch
    /// replaces that row (this decides where, for the core too); the others are new rows,
    /// sorted by score inside the batch and cut at the plugin's cap.
    fn search_items(
        &mut self,
        pid: &str,
        search_id: u64,
        items: Vec<SearchItem>,
        done: bool,
    ) -> Vec<Out> {
        let of_this = |p: &str, t: &Tracked| {
            p == pid && matches!(t, Tracked::Search(_, s) if *s == search_id)
        };
        // A search that was cancelled, timed out or ended takes no more rows: its actions must
        // stay those of the rows on screen.
        if !self.handles.values().any(|(p, t)| of_this(p, t)) {
            return Vec::new();
        }
        if done {
            // The search request ends with this event; its handle is not needed any more.
            self.handles.retain(|_, (p, t)| !of_this(p, t));
        }
        let held = self.row_actions.entry((pid.to_owned(), search_id)).or_default();
        let mut rows = Vec::with_capacity(items.len());
        let mut batch: Vec<Scored> = Vec::new();
        for i in items {
            let at = (!i.id.is_empty())
                .then(|| held.iter().position(|(id, _)| *id == i.id))
                .flatten();
            let item = PluginSearchItem {
                row: SearchRow {
                    id: i.id.clone(),
                    title: i.title,
                    subtitle: i.subtitle,
                    plugin: pid.to_owned(),
                    icon: i.icon,
                    new: i.new,
                    dim: false,
                    loading: i.loading,
                },
                copy_text: i.copy_text,
                fill_text: i.fill_text,
                replaces: at,
            };
            let spec = (i.action, i.actions);
            match at {
                Some(at) => {
                    held[at].1 = spec;
                    rows.push(item);
                }
                None => batch.push((i.score, item, (i.id, spec))),
            }
        }
        batch.sort_by(|a, b| b.0.total_cmp(&a.0));
        batch.truncate(PLUGIN_ROW_CAP.saturating_sub(held.len()));
        for (_, row, action) in batch {
            rows.push(row);
            held.push(action);
        }
        vec![Out::Fact(PluginFact::SearchItems {
            search: SearchId(search_id),
            items: rows,
            done,
        })]
    }
}

/// The result of `ui.input` is optional: anything else than `close` is a plain answer.
fn asks_to_close(result: Value) -> bool {
    serde_json::from_value::<UiInputResult>(result).is_ok_and(|r| r.close)
}

/// The wire form of what the mouse did to the player.
fn hub_params(input: HubCommand) -> UiInputParams {
    let (kind, delta, seek) = match input {
        HubCommand::Click => (HubInput::Click, None, None),
        HubCommand::Right => (HubInput::Right, None, None),
        HubCommand::Middle => (HubInput::Middle, None, None),
        HubCommand::Wheel { notches } => (HubInput::Wheel, Some(notches), None),
        HubCommand::Seek { track, position_ms } => {
            (HubInput::Seek, None, Some((track, position_ms)))
        }
        HubCommand::Next => (HubInput::Next, None, None),
        HubCommand::Previous => (HubInput::Previous, None, None),
    };
    let (track, position_ms) = seek.map_or((None, None), |(t, p)| (Some(t), Some(p)));
    UiInputParams {
        input: UiInput {
            surface: Surface::Hub,
            kind,
            delta,
        },
        track,
        position_ms,
    }
}

/// Reply to a `host.*` call that needs no work.
pub fn ok() -> Value {
    json!({ "ok": true })
}

/// Built from the source tree (`target/<profile>`): the `plugins` folder of the workspace, where
/// the bundled launcher lives.
fn source_plugins_dir(exe_dir: &Path) -> Option<PathBuf> {
    exe_dir
        .ancestors()
        .skip(1)
        .map(|a| a.join("plugins"))
        .find(|p| p.join(LAUNCHER_DIR).join("plugin.toml").is_file())
}

const LAUNCHER_DIR: &str = "launcher";
const BUNDLED_PLUGINS: &[&str] = &[
    LAUNCHER_DIR,
    haven_api::CALC_PLUGIN,
    haven_api::MUSIC_PLUGIN,
];

/// The plugins of the source tree other than the bundled ones (the demo ones) are for tests only.
fn is_test_plugin(source: &Path, dir: &Path) -> bool {
    dir.parent() == Some(source)
        && !dir
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|name| BUNDLED_PLUGINS.contains(&name))
}

#[cfg(test)]
mod source_tree_tests {
    use super::*;

    #[test]
    fn only_bundled_plugins_of_the_source_tree_are_used() {
        let src = Path::new("C:/src/haven/plugins");
        assert!(!is_test_plugin(src, &src.join("launcher")));
        assert!(!is_test_plugin(src, &src.join("calc")));
        assert!(is_test_plugin(src, &src.join("demo")));
        assert!(!is_test_plugin(src, Path::new("C:/Users/x/haven/plugins/demo")));
    }
}

/// Rows that finish later, through the bridge and the core together.
#[cfg(test)]
mod late_rows_tests {
    use std::collections::HashMap;

    use haven_api::{Capabilities, KeyName};
    use haven_core::{Effect, PluginEffectPlaceholder as Fx};
    use haven_testkit::Sim;

    use super::*;

    /// The core and the bridge with two plugins `a` and `b`; no plugin processes.
    struct Rig {
        sim: Sim,
        bridge: Bridge,
        /// The newest search request of each plugin.
        asked: HashMap<String, (RequestId, SearchId)>,
        handle: u64,
    }

    impl Rig {
        fn new() -> Self {
            let (host, _events) = Host::channel().expect("host");
            let mut sim = Sim::new(Capabilities::default());
            for p in ["a", "b"] {
                sim.discover(p, true, true, None);
                sim.plugin_fact(p, PluginFact::Prestart);
                sim.plugin_ready(p);
            }
            sim.tap("main");
            let mut rig = Self {
                sim,
                bridge: Bridge::new(Arc::new(host)),
                asked: HashMap::new(),
                handle: 0,
            };
            rig.type_text("x");
            rig
        }

        /// Does what the owner does with the plugin effects.
        fn apply(&mut self, fx: &[Effect]) {
            for e in Sim::plugin_effects(fx) {
                match e {
                    Fx::Cancel { plugin, req } => self.bridge.cancel(&plugin, req),
                    Fx::Call {
                        plugin,
                        req,
                        call: PluginCall::Search { search, .. },
                        ..
                    } => {
                        self.handle += 1;
                        let t = Tracked::Search(req, search.0);
                        self.bridge.handles.insert(self.handle, (plugin.to_string(), t));
                        self.asked.insert(plugin.to_string(), (req, search));
                    }
                    _ => {}
                }
            }
        }

        fn type_text(&mut self, t: &str) {
            let fx = self.sim.text(t);
            self.apply(&fx);
            let fx = self.sim.advance(30);
            self.apply(&fx);
        }

        fn batch_of(&mut self, search: SearchId, items: Vec<SearchItem>, done: bool) {
            self.event(HostEvent::SearchItems {
                search_id: search.0,
                items,
                done,
            });
        }

        /// The host's handle of request `req`.
        fn handle_of(&self, req: RequestId) -> u64 {
            *self
                .bridge
                .handles
                .iter()
                .find(|(_, (_, t))| matches!(t, Tracked::Search(r, _) if *r == req))
                .expect("a live request")
                .0
        }

        /// An event of plugin `a`'s process.
        fn event(&mut self, event: HostEvent) {
            for out in self.bridge.event(&HostId::new("a"), event) {
                if let Out::Fact(f) = out {
                    let fx = self.sim.plugin_fact("a", f);
                    self.apply(&fx);
                }
            }
        }

        /// One batch of plugin `a` for its newest search.
        fn batch(&mut self, items: Vec<SearchItem>) {
            let search = self.asked["a"].1;
            self.batch_of(search, items, false);
        }

        fn done(&mut self) {
            let search = self.asked["a"].1;
            self.batch_of(search, Vec::new(), true);
        }

        fn rows(&self) -> Vec<SearchRow> {
            self.sim.view().dynamic.search.expect("search view").rows
        }

        fn titles(&self) -> Vec<String> {
            self.rows().into_iter().map(|r| r.title).collect()
        }

        fn selected(&self) -> Option<usize> {
            self.sim.view().dynamic.search.expect("search view").selected
        }

        fn down(&mut self, n: usize) {
            for _ in 0..n {
                self.sim.key(KeyName::Down);
            }
        }

        /// Presses Enter and returns what the selected row would run.
        fn enter(&mut self) -> String {
            let fx = self.sim.key(KeyName::Enter);
            let (plugin, req, call) = Sim::plugin_effects(&fx)
                .into_iter()
                .find_map(|e| match e {
                    Fx::Call {
                        plugin,
                        req,
                        call: call @ PluginCall::Activate { .. },
                        ..
                    } => Some((plugin, req, call)),
                    _ => None,
                })
                .expect("a row was activated");
            match self.bridge.call(&plugin, req, call, None) {
                CallOut::Perform(ActionSpec::Open { target }) => target,
                _ => panic!("the row has no action"),
            }
        }
    }

    fn item(id: &str, title: &str, score: f64, target: &str) -> SearchItem {
        SearchItem {
            id: id.to_owned(),
            title: title.to_owned(),
            subtitle: Some(format!("sub {title}")),
            icon: None,
            score,
            action: json!({ "type": "open", "target": target }),
            actions: BTreeMap::new(),
            new: false,
            loading: false,
            copy_text: None,
            fill_text: None,
        }
    }

    fn loading(id: &str, title: &str, score: f64, target: &str) -> SearchItem {
        SearchItem {
            loading: true,
            ..item(id, title, score, target)
        }
    }

    fn many(n: usize) -> Vec<SearchItem> {
        (0..n)
            .map(|i| loading(&format!("id{i}"), &format!("t{i}"), -(i as f64), &format!("run{i}")))
            .collect()
    }

    #[test]
    fn a_late_answer_of_an_action_still_reaches_the_core() {
        let mut r = Rig::new();
        let a = HostId::new("a");
        let req = RequestId(900);
        let late = [PluginFact::Response { req }];
        let missed = HostEvent::Error {
            request: 77,
            kind: RequestKind::Invoke,
            error: HostError::Deadline { after_ms: 1 },
        };
        r.bridge.handles.insert(77, ("a".to_owned(), Tracked::Invoke(req)));
        let facts = |event: HostEvent, bridge: &mut Bridge| -> Vec<PluginFact> {
            let outs = bridge.event(&a, event).into_iter();
            outs.filter_map(|o| if let Out::Fact(f) = o { Some(f) } else { None }).collect()
        };
        assert_eq!(facts(missed, &mut r.bridge), [PluginFact::Timeout { req }]);
        // The core cancels what it was told is late.
        r.bridge.cancel(&api_id(&a), req);
        assert_eq!(facts(HostEvent::LateAnswer { request: 77 }, &mut r.bridge), late);
        assert!(r.bridge.handles.values().all(|(_, t)| !matches!(t, Tracked::Invoke(_))));
    }

    #[test]
    fn an_update_replaces_the_row_in_place_and_keeps_the_selection() {
        let mut r = Rig::new();
        r.batch(vec![loading("x", "X", 2.0, "x"), loading("y", "Y", 1.0, "y")]);
        r.down(1);
        r.batch(vec![item("y", "Y2", 99.0, "y")]);
        assert_eq!(r.titles(), ["X", "Y2"]);
        assert_eq!(r.selected(), Some(1));
        let rows = r.rows();
        assert!(rows[0].loading && !rows[1].loading);
        assert_eq!(rows[1].subtitle.as_deref(), Some("sub Y2"));
        assert_eq!((rows[1].plugin.as_str(), rows[1].id.as_str()), ("a", "y"));
    }

    #[test]
    fn enter_runs_the_action_the_row_has_now() {
        let mut r = Rig::new();
        r.batch(vec![loading("x", "X", 1.0, "old")]);
        assert!(r.rows()[0].loading);
        assert_eq!(r.enter(), "old");

        let mut r = Rig::new();
        r.batch(vec![loading("x", "X", 1.0, "old")]);
        r.batch(vec![item("x", "X", 1.0, "new")]);
        assert_eq!(r.enter(), "new");
    }

    #[test]
    fn updates_work_in_a_full_list_of_twenty() {
        let mut r = Rig::new();
        r.batch(many(20));
        r.batch(vec![item("id19", "last", 0.0, "last-new")]);
        assert_eq!(r.rows().len(), 20);
        assert_eq!(r.titles()[19], "last");
        r.down(19);
        assert_eq!(r.enter(), "last-new");
    }

    #[test]
    fn an_update_of_an_item_past_the_cap_is_dropped() {
        let mut r = Rig::new();
        r.batch(many(25));
        r.batch(vec![
            item("id22", "never a row", 9.0, "wrong"),
            item("id3", "third", 9.0, "third-new"),
        ]);
        let titles = r.titles();
        assert_eq!(titles.len(), 20);
        assert_eq!(titles[3], "third");
        assert!(!titles.iter().any(|t| t == "never a row"));
        r.down(3);
        assert_eq!(r.enter(), "third-new");
    }

    #[test]
    fn equal_and_empty_ids_of_one_batch_stay_separate_rows() {
        let start = || {
            let mut r = Rig::new();
            r.batch(vec![
                loading("d", "d1", 4.0, "d1"),
                loading("d", "d2", 3.0, "d2"),
                loading("", "e1", 2.0, "e1"),
                loading("", "e2", 1.0, "e2"),
            ]);
            assert_eq!(r.titles(), ["d1", "d2", "e1", "e2"]);
            r.batch(vec![item("d", "d new", 0.0, "d-new"), item("", "e3", 9.0, "e3")]);
            assert_eq!(r.titles(), ["d new", "d2", "e1", "e2", "e3"]);
            r
        };
        for (n, target) in ["d-new", "d2", "e1", "e2", "e3"].iter().enumerate() {
            let mut r = start();
            r.down(n);
            assert_eq!(r.enter(), *target);
        }
    }

    #[test]
    fn new_rows_and_an_update_in_one_batch_keep_their_actions() {
        let start = || {
            let mut r = Rig::new();
            r.batch(vec![loading("a", "A", 1.0, "a")]);
            r.batch(vec![
                item("b", "B", 5.0, "b"),
                item("a", "A2", 0.0, "a2"),
                item("c", "C", 9.0, "c"),
            ]);
            assert_eq!(r.titles(), ["A2", "C", "B"]);
            r
        };
        for (n, target) in ["a2", "c", "b"].iter().enumerate() {
            let mut r = start();
            r.down(n);
            assert_eq!(r.enter(), *target);
        }
    }

    /// A loading row, then `end`; its fallback must show and a later update must not land.
    fn ends_with_the_fallback(end: impl FnOnce(&mut Rig)) {
        let mut r = Rig::new();
        r.batch(vec![loading("x", "X", 1.0, "x")]);
        assert!(r.rows()[0].loading);
        let search = r.asked["a"].1;
        end(&mut r);
        let dim = r.rows()[0].dim;
        let row = r.rows().remove(0);
        assert!(!row.loading);
        assert_eq!(row.subtitle.as_deref(), Some("sub X"));
        r.batch_of(search, vec![item("x", "late", 1.0, "late")], false);
        assert_eq!(r.titles(), ["X"]);
        // Enter on the dimmed row of a crashed plugin does not run it.
        if !dim {
            assert_eq!(r.enter(), "x");
        }
    }

    #[test]
    fn done_shows_the_fallback() {
        ends_with_the_fallback(Rig::done);
    }

    #[test]
    fn an_error_shows_the_fallback() {
        ends_with_the_fallback(|r| {
            let req = r.asked["a"].0;
            r.event(HostEvent::Error {
                request: r.handle_of(req),
                kind: RequestKind::Search { search_id: r.asked["a"].1.0 },
                error: HostError::Write("failed".to_owned()),
            });
        });
    }

    #[test]
    fn the_soft_deadline_shows_the_fallback() {
        ends_with_the_fallback(|r| {
            let fx = r.sim.advance(1_500);
            r.apply(&fx);
        });
    }

    #[test]
    fn a_crash_shows_the_fallback() {
        ends_with_the_fallback(|r| {
            r.event(HostEvent::Exited {
                code: Some(1),
                cause: haven_protocol::ExitCause::Unexpected,
            });
            assert!(r.rows()[0].dim);
        });
    }

    #[test]
    fn a_row_without_a_fallback_keeps_its_second_line() {
        let mut r = Rig::new();
        r.batch(vec![SearchItem {
            subtitle: None,
            ..loading("x", "X", 1.0, "x")
        }]);
        r.done();
        assert_eq!(r.rows()[0].subtitle.as_deref(), Some(""));
    }

    #[test]
    fn a_late_update_after_a_new_keystroke_is_dropped() {
        let mut r = Rig::new();
        r.batch(vec![loading("x", "X", 1.0, "x")]);
        let old = r.asked["a"].1;
        r.type_text("y");
        r.batch_of(old, vec![item("x", "late", 1.0, "late")], false);
        // the rows of the old search stay until the new one answers, still loading
        assert_eq!(r.titles(), ["X"]);
        assert!(r.rows()[0].loading);
        r.batch(vec![loading("x", "X again", 1.0, "again")]);
        assert_eq!(r.titles(), ["X again"]);
        assert_eq!(r.enter(), "again");
    }
}

#[cfg(test)]
mod hub_tests {
    use super::*;

    #[test]
    fn mouse_commands_and_their_answer_on_the_wire() {
        let wire = |c| serde_json::to_value(hub_params(c)).expect("params");
        assert_eq!(
            wire(HubCommand::Seek { track: "t".into(), position_ms: 5 }),
            json!({"surface": "hub", "kind": "seek", "track": "t", "position_ms": 5})
        );
        assert_eq!(
            wire(HubCommand::Wheel { notches: -1.0 }),
            json!({"surface": "hub", "kind": "wheel", "delta": -1.0})
        );
        assert_eq!(wire(HubCommand::Previous), json!({"surface": "hub", "kind": "previous"}));
        assert!(asks_to_close(json!({"close": true})));
        for plain in [json!(null), json!({}), json!({"close": false}), json!("done")] {
            assert!(!asks_to_close(plain));
        }
    }
}

//! Plugin supervisor (design 6.4): a pure state machine per plugin. The host reports facts
//! (`PluginFact`), the core decides: restart with backoff, 5 crashes in 60 s mean `Failed`,
//! deadlines, queued invokes. Deadlines are core timers, so the whole thing runs on a fake clock.

use std::collections::BTreeMap;

use haven_api::{
    DimKind, LogLevel, MUSIC_PLUGIN, PluginId, RequestId, SearchId, Stamp, ToastKind, TrayLevel, Value,
};

use haven_protocol::DeadlineOverrides;

use crate::msg::{Effect, PluginCall, PluginEffectPlaceholder, PluginFact, PluginMsgPlaceholder};
use crate::state::{State, TimerKind};

/// Delay before restart number 1, 2, 3, ... (the last value repeats).
pub const BACKOFF_MS: [u32; 6] = [0, 250, 1000, 3000, 10_000, 30_000];
/// This many crashes inside `CRASH_WINDOW_MS` stop the restarting.
pub const CRASH_LIMIT: usize = 5;
pub const CRASH_WINDOW_MS: u64 = 60_000;
/// `ready` this long resets the crash counter.
pub const STABLE_MS: u32 = 60_000;
/// `initialize` deadline of the first start (not a crash when missed).
pub const FIRST_INIT_MS: u32 = 15_000;
/// `initialize` deadline of a restart (a miss counts as a crash).
pub const RESTART_INIT_MS: u32 = 5_000;
/// `action.invoke` accept deadline, also the longest wait for a plugin to become ready.
pub const INVOKE_MS: u32 = 10_000;
/// Soft deadline of one `search.query`; later results are dropped.
pub const SEARCH_SOFT_MS: u32 = 1_500;
/// Grace between `$/cancelRequest` and the kill.
pub const KILL_GRACE_MS: u32 = 500;

/// The deadlines of one plugin: the constants above, with the manifest's `[deadlines]` applied
/// (moved into their bounds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginDeadlines {
    pub first_init_ms: u32,
    pub restart_init_ms: u32,
    pub invoke_ms: u32,
    pub search_ms: u32,
    pub kill_grace_ms: u32,
}

impl Default for PluginDeadlines {
    fn default() -> Self {
        Self {
            first_init_ms: FIRST_INIT_MS,
            restart_init_ms: RESTART_INIT_MS,
            invoke_ms: INVOKE_MS,
            search_ms: SEARCH_SOFT_MS,
            kill_grace_ms: KILL_GRACE_MS,
        }
    }
}

impl PluginDeadlines {
    pub fn with_overrides(o: &DeadlineOverrides) -> Self {
        let o = o.clamped();
        let d = Self::default();
        // clamped values are far below `u32::MAX`
        let get = |v: Option<u64>, default: u32| v.map_or(default, |v| u32::try_from(v).unwrap_or(default));
        Self {
            first_init_ms: get(o.first_initialize_ms, d.first_init_ms),
            restart_init_ms: get(o.initialize_ms, d.restart_init_ms),
            invoke_ms: get(o.invoke_ms, d.invoke_ms),
            search_ms: get(o.search_ms, d.search_ms),
            kill_grace_ms: get(o.kill_grace_ms, d.kill_grace_ms),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginState {
    NotSpawned,
    Starting,
    Ready,
    /// Crashed `n` times in a row (and waiting or starting again).
    Restarting(u32),
    /// Too many crashes or a failed first start; only a manual restart leaves it.
    Failed,
    Disabled,
}

#[derive(Debug, Clone)]
pub(crate) enum InFlight {
    Invoke,
    Activate,
    Search(SearchId),
    /// A `ui.input`, from this opening of a menu. It fails into the log only.
    Hub(u64),
}

#[derive(Debug)]
pub(crate) struct PluginSup {
    pub installed: bool,
    pub prestart: bool,
    pub searchable: bool,
    pub keyword: Option<String>,
    pub selection_actions: Vec<String>,
    pub keep_open_on_blur: bool,
    pub state: PluginState,
    pub ever_ready: bool,
    pub crashes: Vec<Stamp>,
    pub consecutive: u32,
    /// A process was started and has not been seen to end.
    pub spawned: bool,
    pub backoff_done: bool,
    /// A kill was sent and the exit fact has not come yet.
    pub awaiting_exit: bool,
    pub last_error: Option<String>,
    /// Calls waiting for `ready`.
    pub queue: Vec<(RequestId, PluginCall)>,
    pub inflight: BTreeMap<RequestId, InFlight>,
    pub deadlines: PluginDeadlines,
}

impl PluginSup {
    fn new() -> Self {
        Self {
            installed: false,
            prestart: false,
            searchable: false,
            keyword: None,
            selection_actions: Vec::new(),
            keep_open_on_blur: false,
            state: PluginState::NotSpawned,
            ever_ready: false,
            crashes: Vec::new(),
            consecutive: 0,
            spawned: false,
            backoff_done: true,
            awaiting_exit: false,
            last_error: None,
            queue: Vec::new(),
            inflight: BTreeMap::new(),
            deadlines: PluginDeadlines::default(),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Plugins {
    pub map: BTreeMap<PluginId, PluginSup>,
    /// Bumped on every state change; part of the view's slot revision.
    pub rev: u64,
}

impl State {
    pub fn plugin_state(&self, id: &PluginId) -> Option<PluginState> {
        self.plugins.map.get(id).map(|s| s.state)
    }

    /// Why a plugin's slots are dim (`None` = ready, no dim).
    pub(crate) fn plugin_dim_info(&self, id: &PluginId) -> Option<(DimKind, String)> {
        let Some(sup) = self.plugins.map.get(id).filter(|s| s.installed) else {
            return Some((DimKind::Failed, format!("plugin {id} is not installed")));
        };
        match sup.state {
            PluginState::Ready => None,
            PluginState::NotSpawned => {
                Some((DimKind::Pending, format!("plugin {id} starts on first use")))
            }
            PluginState::Starting | PluginState::Restarting(_) => {
                Some((DimKind::Pending, format!("plugin {id} is starting")))
            }
            PluginState::Failed => Some((
                DimKind::Failed,
                format!(
                    "plugin {id} failed: {}",
                    sup.last_error.as_deref().unwrap_or("repeated crashes")
                ),
            )),
            PluginState::Disabled => Some((
                DimKind::Failed,
                format!("plugin {id} is disabled in the config"),
            )),
        }
    }

    pub(crate) fn plugin_needs_selection(&self, id: &PluginId, action: &str) -> bool {
        self.plugins
            .map
            .get(id)
            .is_some_and(|s| s.selection_actions.iter().any(|a| a == action))
    }

    pub(crate) fn plugin_keeps_open_on_blur(&self, id: &PluginId) -> bool {
        if let Some(v) = self
            .config
            .plugins
            .entries
            .get(id.as_str())
            .and_then(|e| e.keep_open_on_blur)
        {
            return v;
        }
        self.plugins
            .map
            .get(id)
            .is_some_and(|s| s.keep_open_on_blur)
    }

    pub(crate) fn should_keep_open_on_blur(&self) -> bool {
        if self.m.mode != crate::state::MenuMode::Search {
            return false;
        }
        if let Some(p) = self
            .search
            .as_ref()
            .and_then(|s| s.scope.as_ref())
            .or(self.m.forced_scope.as_ref())
        {
            return self.plugin_keeps_open_on_blur(p);
        }
        if self.fields.menu.text().trim().is_empty() {
            return false;
        }
        if let Some(p) = self
            .search
            .as_ref()
            .and_then(|s| s.rows.get(s.selected))
            .map(|r| &r.plugin)
        {
            return self.plugin_keeps_open_on_blur(p);
        }
        false
    }

    /// Non-ok plugins for the tray: id, text, level, restartable.
    pub(crate) fn plugin_health(&self) -> Vec<(PluginId, String, TrayLevel, bool)> {
        self.plugins
            .map
            .iter()
            .filter(|(_, s)| s.installed)
            .filter_map(|(id, s)| match s.state {
                PluginState::Failed => Some((
                    id.clone(),
                    format!("failed ({})", s.last_error.as_deref().unwrap_or("crashes")),
                    TrayLevel::Failed,
                    true,
                )),
                PluginState::Restarting(_) => Some((
                    id.clone(),
                    "restarting".to_owned(),
                    TrayLevel::Degraded,
                    false,
                )),
                _ => None,
            })
            .collect()
    }

    fn sup(&mut self, id: &PluginId) -> &mut PluginSup {
        self.plugins
            .map
            .entry(id.clone())
            .or_insert_with(PluginSup::new)
    }

    pub(crate) fn config_disabled(&self, id: &PluginId) -> bool {
        self.config
            .plugins
            .entries
            .get(id.as_str())
            .is_some_and(|e| !e.enabled)
    }

    fn set_plugin_state(&mut self, id: &PluginId, state: PluginState) {
        let sup = self.sup(id);
        if sup.state != state {
            sup.state = state;
            self.plugins.rev += 1;
        }
    }

    fn plugin_toast(&mut self, id: &PluginId, what: &str, kind: ToastKind, text: String) {
        self.toast(&format!("plugin:{id}:{what}"), kind, text);
    }

    // ---- facts ----

    pub(crate) fn on_plugin(&mut self, msg: PluginMsgPlaceholder) {
        let PluginMsgPlaceholder {
            plugin: id,
            at,
            fact,
        } = msg;
        match fact {
            PluginFact::Discovered {
                prestart,
                searchable,
                keyword,
                selection_actions,
                deadlines,
                keep_open_on_blur,
            } => {
                let disabled = self.config_disabled(&id);
                let sup = self.sup(&id);
                sup.installed = true;
                sup.prestart = prestart;
                sup.searchable = searchable;
                sup.keyword = keyword;
                sup.selection_actions = selection_actions;
                sup.deadlines = PluginDeadlines::with_overrides(&deadlines);
                sup.keep_open_on_blur = keep_open_on_blur;
                self.plugins.rev += 1;
                if disabled {
                    self.set_plugin_state(&id, PluginState::Disabled);
                }
                if id.as_str() == MUSIC_PLUGIN {
                    self.sync_music_plugin();
                }
            }
            // The player's plugin starts only for a menu that shows it.
            PluginFact::Prestart if id.as_str() == MUSIC_PLUGIN && !self.player.wanted => {}
            PluginFact::Prestart => self.ensure_started(&id),
            PluginFact::HubUpdate(content) => self.hub_update(&id, at, *content),
            PluginFact::HubClose { req } => self.hub_close(&id, req),
            PluginFact::Ready => self.on_ready(&id),
            PluginFact::Exited { code } => self.on_exited(&id, code, at),
            PluginFact::Response { req } => self.on_response(&id, req),
            PluginFact::Error { req, msg } => self.on_plugin_error(&id, req, &msg),
            PluginFact::Timeout { req } => self.on_request_timeout(&id, req),
            PluginFact::SearchItems {
                search,
                items,
                done,
            } => self.search_items(&id, search, items, done),
        }
    }

    pub(crate) fn ensure_started(&mut self, id: &PluginId) {
        let Some(sup) = self.plugins.map.get(id) else {
            return;
        };
        if !sup.installed || sup.state != PluginState::NotSpawned {
            return;
        }
        self.set_plugin_state(id, PluginState::Starting);
        self.sup(id).backoff_done = true;
        self.try_respawn(id);
    }

    /// Starts the process when the state wants one and nothing blocks it (backoff over, the old
    /// process gone).
    fn try_respawn(&mut self, id: &PluginId) {
        let Some(sup) = self.plugins.map.get(id) else {
            return;
        };
        let wants = matches!(
            sup.state,
            PluginState::Starting | PluginState::Restarting(_)
        );
        if !wants || sup.spawned || !sup.backoff_done || sup.awaiting_exit {
            return;
        }
        let restart = matches!(sup.state, PluginState::Restarting(_));
        let first = sup.state == PluginState::Starting;
        self.sup(id).spawned = true;
        self.emit(Effect::Plugin(PluginEffectPlaceholder::Spawn {
            plugin: id.clone(),
            restart,
        }));
        let d = self.sup(id).deadlines;
        let deadline = if first {
            d.first_init_ms
        } else {
            d.restart_init_ms
        };
        self.set_timer(TimerKind::PluginInit(id.clone()), deadline);
    }

    fn on_ready(&mut self, id: &PluginId) {
        let Some(sup) = self.plugins.map.get_mut(id) else {
            return;
        };
        if !sup.spawned
            || !matches!(
                sup.state,
                PluginState::Starting | PluginState::Restarting(_)
            )
        {
            return;
        }
        sup.ever_ready = true;
        let queued = std::mem::take(&mut sup.queue);
        self.set_plugin_state(id, PluginState::Ready);
        self.cancel_timer(&TimerKind::PluginInit(id.clone()));
        self.set_timer(TimerKind::PluginStable(id.clone()), STABLE_MS);
        for (req, call) in queued {
            self.cancel_timer(&TimerKind::InvokeWait(id.clone(), req));
            self.send_call(id, req, call);
        }
        self.search_plugin_ready(id);
    }

    fn on_exited(&mut self, id: &PluginId, code: Option<i32>, at: Stamp) {
        let Some(sup) = self.plugins.map.get_mut(id) else {
            return;
        };
        if sup.awaiting_exit {
            sup.awaiting_exit = false;
            sup.spawned = false;
            self.cancel_timer(&TimerKind::PluginGrace(id.clone()));
            self.try_respawn(id);
            return;
        }
        if sup.spawned
            && matches!(
                sup.state,
                PluginState::Starting | PluginState::Ready | PluginState::Restarting(_)
            )
        {
            let why = code.map_or_else(|| "exited".to_owned(), |c| format!("exited with code {c}"));
            self.crashed(id, at, why);
        }
    }

    fn on_response(&mut self, id: &PluginId, req: RequestId) {
        let Some(sup) = self.plugins.map.get_mut(id) else {
            return;
        };
        if matches!(
            sup.inflight.get(&req),
            Some(InFlight::Invoke | InFlight::Activate | InFlight::Hub(_))
        ) {
            sup.inflight.remove(&req);
            self.cancel_timer(&TimerKind::RequestDeadline(req));
            self.cancel_timer(&TimerKind::RequestGrace(req));
        }
        self.req_origins.remove(&req);
    }

    fn on_plugin_error(&mut self, id: &PluginId, req: RequestId, msg: &str) {
        let Some(sup) = self.plugins.map.get_mut(id) else {
            return;
        };
        let Some(kind) = sup.inflight.remove(&req) else {
            return;
        };
        self.cancel_timer(&TimerKind::RequestDeadline(req));
        self.cancel_timer(&TimerKind::RequestGrace(req));
        self.cancel_timer(&TimerKind::SearchSoft(req));
        match kind {
            InFlight::Search(search) => self.search_plugin_done(id, search),
            InFlight::Hub(_) => {
                self.log(LogLevel::Warn, "plugin", format!("{id}: ui.input failed: {msg}"));
            }
            InFlight::Invoke | InFlight::Activate => {
                let origin = self.req_origins.remove(&req);
                let text = match &origin {
                    Some(o) => format!("{}: the plugin reported an error", o.label),
                    None => format!("{id} reported an error"),
                };
                self.toast_full(
                    &format!("plugin:{id}:error:{}", req.0),
                    ToastKind::Error,
                    text,
                    Some(format!("{id}: {msg}")),
                    origin,
                );
            }
        }
    }

    /// The host (or our own deadline) says a request got no answer: cancel it, and when the
    /// plugin still does not react within the grace period, kill it and count a crash.
    fn on_request_timeout(&mut self, id: &PluginId, req: RequestId) {
        let Some(kind) = self
            .plugins
            .map
            .get(id)
            .and_then(|s| s.inflight.get(&req).cloned())
        else {
            return;
        };
        // The host and the core both keep the time: whoever is first speaks for both.
        self.cancel_timer(&TimerKind::RequestDeadline(req));
        self.emit(Effect::Plugin(PluginEffectPlaceholder::Cancel {
            plugin: id.clone(),
            req,
        }));
        match kind {
            InFlight::Search(search) => {
                // Soft deadline: the results are dropped, the plugin is left alone.
                if let Some(s) = self.plugins.map.get_mut(id) {
                    s.inflight.remove(&req);
                }
                self.cancel_timer(&TimerKind::SearchSoft(req));
                self.search_plugin_done(id, search);
            }
            InFlight::Invoke | InFlight::Activate => {
                self.plugin_toast(
                    id,
                    "timeout",
                    ToastKind::Warning,
                    format!("{id} did not answer in time"),
                );
                let grace = self.sup(id).deadlines.kill_grace_ms;
                self.set_timer(TimerKind::RequestGrace(req), grace);
            }
            InFlight::Hub(_) => {
                self.log(LogLevel::Warn, "plugin", format!("{id}: ui.input got no answer"));
                let grace = self.sup(id).deadlines.kill_grace_ms;
                self.set_timer(TimerKind::RequestGrace(req), grace);
            }
        }
    }

    // ---- crash handling ----

    fn kill(&mut self, id: &PluginId) {
        self.emit(Effect::Plugin(PluginEffectPlaceholder::Kill {
            plugin: id.clone(),
        }));
        self.sup(id).awaiting_exit = true;
        let grace = self.sup(id).deadlines.kill_grace_ms;
        self.set_timer(TimerKind::PluginGrace(id.clone()), grace);
    }

    /// Forgets the timers of one plugin's running process and fails its requests.
    fn drop_inflight(&mut self, id: &PluginId, why: &str) {
        let inflight = std::mem::take(&mut self.sup(id).inflight);
        self.cancel_timer(&TimerKind::PluginInit(id.clone()));
        self.cancel_timer(&TimerKind::PluginStable(id.clone()));
        for (req, kind) in inflight {
            self.cancel_timer(&TimerKind::RequestDeadline(req));
            self.cancel_timer(&TimerKind::RequestGrace(req));
            self.cancel_timer(&TimerKind::SearchSoft(req));
            match kind {
                // Never retried: an invoke may have had side effects (design 6.4).
                InFlight::Invoke | InFlight::Activate => {
                    self.plugin_toast(
                        id,
                        "lost",
                        ToastKind::Warning,
                        format!("{id} {why}; the action was not retried"),
                    );
                }
                InFlight::Search(search) => self.search_plugin_done(id, search),
                InFlight::Hub(_) => {
                    self.log(LogLevel::Warn, "plugin", format!("{id} {why}; ui.input was lost"));
                }
            }
        }
        self.search_plugin_crashed(id);
    }

    fn crashed(&mut self, id: &PluginId, at: Stamp, reason: String) {
        self.drop_inflight(id, "restarted");
        let sup = self.sup(id);
        sup.spawned = false;
        sup.last_error = Some(reason.clone());
        sup.crashes.push(at);
        sup.crashes.retain(|c| at.since(*c) < CRASH_WINDOW_MS);
        sup.consecutive += 1;
        let (n, recent) = (sup.consecutive, sup.crashes.len());
        self.log(
            LogLevel::Warn,
            "plugin",
            format!("{id} crashed ({reason}), crash {n}"),
        );
        if recent >= CRASH_LIMIT {
            self.fail_plugin(id, format!("crashed {recent} times in a minute"));
            return;
        }
        self.set_plugin_state(id, PluginState::Restarting(n));
        let delay = BACKOFF_MS[(n as usize - 1).min(BACKOFF_MS.len() - 1)];
        self.cancel_timer(&TimerKind::PluginBackoff(id.clone()));
        self.sup(id).backoff_done = delay == 0;
        if delay > 0 {
            self.set_timer(TimerKind::PluginBackoff(id.clone()), delay);
        }
        self.try_respawn(id);
    }

    fn fail_plugin(&mut self, id: &PluginId, reason: String) {
        self.sup(id).last_error = Some(reason.clone());
        self.set_plugin_state(id, PluginState::Failed);
        self.cancel_timer(&TimerKind::PluginBackoff(id.clone()));
        self.fail_queue(id, &reason);
        self.log(LogLevel::Error, "plugin", format!("{id} failed: {reason}"));
        self.plugin_toast(
            id,
            "failed",
            ToastKind::Error,
            format!("plugin {id} failed: {reason}"),
        );
    }

    fn fail_queue(&mut self, id: &PluginId, why: &str) {
        let queue = std::mem::take(&mut self.sup(id).queue);
        for (req, _) in queue {
            self.cancel_timer(&TimerKind::InvokeWait(id.clone(), req));
            self.plugin_toast(
                id,
                &format!("queued:{}", req.0),
                ToastKind::Warning,
                format!("plugin {id}: {why}"),
            );
        }
    }

    // ---- timers ----

    pub(crate) fn plugin_timer(&mut self, kind: TimerKind, at: Stamp) {
        match kind {
            TimerKind::PluginBackoff(id) => {
                self.sup(&id).backoff_done = true;
                self.try_respawn(&id);
            }
            TimerKind::PluginInit(id) => self.init_deadline(&id, at),
            TimerKind::PluginStable(id) => {
                if self.plugin_state(&id) == Some(PluginState::Ready) {
                    let sup = self.sup(&id);
                    sup.crashes.clear();
                    sup.consecutive = 0;
                }
            }
            TimerKind::PluginGrace(id) => {
                let sup = self.sup(&id);
                sup.awaiting_exit = false;
                sup.spawned = false;
                self.try_respawn(&id);
            }
            TimerKind::InvokeWait(id, req) => {
                let sup = self.sup(&id);
                if sup.queue.iter().any(|(r, _)| *r == req) {
                    sup.queue.retain(|(r, _)| *r != req);
                    self.plugin_toast(
                        &id,
                        "notready",
                        ToastKind::Warning,
                        format!("plugin {id} did not become ready in time"),
                    );
                }
            }
            TimerKind::RequestGrace(req) => {
                if let Some(id) = self.owner_of(req) {
                    self.kill(&id);
                    self.crashed(&id, at, "did not answer".to_owned());
                }
            }
            TimerKind::RequestDeadline(req) | TimerKind::SearchSoft(req) => {
                if let Some(id) = self.owner_of(req) {
                    self.on_request_timeout(&id, req);
                }
            }
            _ => {}
        }
    }

    fn owner_of(&self, req: RequestId) -> Option<PluginId> {
        self.plugins
            .map
            .iter()
            .find(|(_, s)| s.inflight.contains_key(&req))
            .map(|(id, _)| id.clone())
    }

    fn init_deadline(&mut self, id: &PluginId, at: Stamp) {
        match self.plugin_state(id) {
            Some(PluginState::Starting) => {
                // The first start may be slow (virus scanner, cold disk): not a crash.
                self.kill(id);
                self.drop_inflight(id, "did not start");
                self.sup(id).spawned = false;
                self.fail_plugin(id, "initialize timed out on the first start".to_owned());
            }
            Some(PluginState::Restarting(_)) => {
                self.kill(id);
                self.crashed(id, at, "initialize timed out".to_owned());
            }
            _ => {}
        }
    }

    // ---- requests ----

    pub(crate) fn send_call(&mut self, id: &PluginId, req: RequestId, call: PluginCall) {
        let kind = match &call {
            PluginCall::Invoke { .. } => InFlight::Invoke,
            PluginCall::Activate { .. } => InFlight::Activate,
            PluginCall::Search { search, .. } => InFlight::Search(*search),
            // `HubShown` is a notification and is not sent through here.
            PluginCall::HubInput { .. } | PluginCall::HubShown(_) => {
                InFlight::Hub(self.player.opening)
            }
        };
        let timer = match kind {
            InFlight::Search(_) => TimerKind::SearchSoft(req),
            _ => TimerKind::RequestDeadline(req),
        };
        let d = self.sup(id).deadlines;
        let ms = if matches!(kind, InFlight::Search(_)) {
            d.search_ms
        } else {
            d.invoke_ms
        };
        self.sup(id).inflight.insert(req, kind);
        let target = self.req_targets.remove(&req);
        self.emit(Effect::Plugin(PluginEffectPlaceholder::Call {
            plugin: id.clone(),
            req,
            call,
            target,
        }));
        self.set_timer(timer, ms);
    }

    /// `action.invoke`: sent at once when ready, else queued until ready (up to the invoke
    /// deadline, then a toast); a failed or missing plugin is refused. Never retried.
    pub(crate) fn invoke_plugin(
        &mut self,
        id: &PluginId,
        action: &str,
        params: &BTreeMap<String, Value>,
        selection: Option<String>,
    ) {
        let call = PluginCall::Invoke {
            action: action.to_owned(),
            params: params.clone(),
            selection,
        };
        self.call_when_ready(id, call);
    }

    /// Runs a row of the current search through its plugin.
    pub(crate) fn activate_row(
        &mut self,
        id: &PluginId,
        search: SearchId,
        item: usize,
        action: haven_api::RowAction,
    ) {
        self.call_when_ready(
            id,
            PluginCall::Activate {
                search,
                item,
                action,
            },
        );
    }

    /// A request made for a slot remembers it, to tell the user which slot failed.
    fn remember_origin(&mut self, req: RequestId) {
        if let Some(target) = self.cur_target.filter(|t| *t != 0) {
            if self.req_targets.len() >= 32 {
                self.req_targets.clear();
            }
            self.req_targets.insert(req, target);
        }
        if let Some(o) = self.cur_origin.clone() {
            if self.req_origins.len() >= 32 {
                self.req_origins.clear();
            }
            self.req_origins.insert(req, o);
        }
    }

    fn call_when_ready(&mut self, id: &PluginId, call: PluginCall) {
        let state = self
            .plugins
            .map
            .get(id)
            .filter(|s| s.installed)
            .map(|s| s.state);
        match state {
            None => {
                self.plugin_toast(
                    id,
                    "missing",
                    ToastKind::Warning,
                    format!("plugin {id} is not installed"),
                );
            }
            Some(PluginState::Failed | PluginState::Disabled) => {
                if let Some((_, text)) = self.plugin_dim_info(id) {
                    self.plugin_toast(id, "unavailable", ToastKind::Warning, text);
                }
            }
            Some(PluginState::Ready) => {
                let req = self.new_req();
                self.remember_origin(req);
                self.send_call(id, req, call);
            }
            Some(PluginState::NotSpawned | PluginState::Starting | PluginState::Restarting(_)) => {
                self.ensure_started(id);
                let req = self.new_req();
                self.remember_origin(req);
                self.sup(id).queue.push((req, call));
                let wait = self.sup(id).deadlines.invoke_ms;
                self.set_timer(TimerKind::InvokeWait(id.clone(), req), wait);
            }
        }
    }

    /// Search request to a ready plugin; `false` when it cannot be asked now.
    pub(crate) fn search_call(
        &mut self,
        id: &PluginId,
        search: SearchId,
        query: &str,
        scope: Option<String>,
    ) -> bool {
        if self.plugin_state(id) != Some(PluginState::Ready) {
            self.ensure_started(id);
            return false;
        }
        let req = self.new_req();
        self.send_call(
            id,
            req,
            PluginCall::Search {
                search,
                query: query.to_owned(),
                scope,
            },
        );
        true
    }

    /// Cancels this plugin's request of the given search.
    pub(crate) fn cancel_search_requests(&mut self, search: SearchId) {
        let mut cancel = Vec::new();
        for (id, sup) in &mut self.plugins.map {
            sup.inflight.retain(|req, kind| {
                if matches!(kind, InFlight::Search(s) if *s == search) {
                    cancel.push((id.clone(), *req));
                    false
                } else {
                    true
                }
            });
        }
        for (id, req) in cancel {
            self.cancel_timer(&TimerKind::SearchSoft(req));
            self.emit(Effect::Plugin(PluginEffectPlaceholder::Cancel {
                plugin: id,
                req,
            }));
        }
    }

    pub(crate) fn searchable_plugins(&self) -> Vec<(PluginId, Option<String>)> {
        self.plugins
            .map
            .iter()
            .filter(|(_, s)| s.installed && s.searchable && s.state != PluginState::Disabled)
            .map(|(id, s)| (id.clone(), s.keyword.clone()))
            .collect()
    }

    // ---- config and tray ----

    pub(crate) fn plugins_config_changed(&mut self) {
        let ids: Vec<PluginId> = self.plugins.map.keys().cloned().collect();
        for id in ids {
            let disabled = self.config_disabled(&id);
            let state = self.plugin_state(&id);
            if disabled && state != Some(PluginState::Disabled) {
                self.stop_plugin(&id, "was disabled");
                self.set_plugin_state(&id, PluginState::Disabled);
            } else if !disabled && state == Some(PluginState::Disabled) {
                let sup = self.sup(&id);
                sup.crashes.clear();
                sup.consecutive = 0;
                self.set_plugin_state(&id, PluginState::NotSpawned);
            }
        }
    }

    /// Ends the process, if any, and forgets what waited for it; it may be started again.
    pub(crate) fn stop_plugin(&mut self, id: &PluginId, why: &str) {
        if !self.plugins.map.contains_key(id) {
            return;
        }
        self.drop_inflight(id, why);
        self.fail_queue(id, why);
        self.cancel_timer(&TimerKind::PluginBackoff(id.clone()));
        if self.sup(id).spawned {
            self.kill(id);
        }
        self.sup(id).spawned = false;
        self.set_plugin_state(id, PluginState::NotSpawned);
    }

    /// A configuration reload gives plugins that crashed too often a fresh start.
    pub(crate) fn reset_failed_plugins(&mut self) {
        let failed: Vec<PluginId> = self
            .plugins
            .map
            .iter()
            .filter(|(_, s)| s.state == PluginState::Failed)
            .map(|(id, _)| id.clone())
            .collect();
        for id in failed {
            self.restart_plugin(&id);
        }
    }

    /// Tray "Restart plugin": resets the crash counter and starts again with the full handshake.
    pub(crate) fn restart_plugin(&mut self, id: &PluginId) {
        let usable = self
            .plugins
            .map
            .get(id)
            .is_some_and(|s| s.installed && s.state != PluginState::Disabled);
        if !usable {
            self.plugin_toast(
                id,
                "norestart",
                ToastKind::Warning,
                format!("plugin {id} cannot be restarted"),
            );
            return;
        }
        self.drop_inflight(id, "restarted");
        self.cancel_timer(&TimerKind::PluginBackoff(id.clone()));
        let sup = self.sup(id);
        sup.crashes.clear();
        sup.consecutive = 0;
        sup.last_error = None;
        sup.backoff_done = true;
        let was_running = sup.spawned;
        let ever = sup.ever_ready;
        if was_running {
            self.kill(id);
            self.sup(id).spawned = false;
        }
        self.set_plugin_state(
            id,
            if ever {
                PluginState::Restarting(0)
            } else {
                PluginState::Starting
            },
        );
        self.try_respawn(id);
    }
}

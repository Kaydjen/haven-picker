//! Helpers for plugin authors (Rust). A plugin is a process that speaks JSON-RPC 2.0 over
//! stdin/stdout, one JSON object per line. This crate runs that loop for you:
//!
//! ```no_run
//! use haven_plugin_sdk::{Plugin, ok};
//!
//! Plugin::new("hello")
//!     .on_invoke(|ctx, req, _cancel| {
//!         ctx.toast(&format!("action {}", req.action))?;
//!         Ok(ok())
//!     })
//!     .run();
//! ```
//!
//! Rules the SDK follows for you: every line is flushed; stdout carries protocol only (log to
//! stderr, see [`Ctx::log`]); a dedicated thread reads stdin so `$/cancelRequest` reaches a
//! busy handler; each `action.invoke` and `search.query` runs on its own thread; the process
//! ends on `exit` or when stdin closes.
//!
//! A plugin of the player in the centre of the wheel (the `hub` surface) sends what to show
//! with [`Ctx::hub_update`] and takes the mouse with [`Plugin::on_hub_input`]. Its hub handlers
//! run one after another on one thread of their own, in the order the host sent them.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::Duration;

pub use haven_protocol as protocol;
use haven_protocol::host_api::{CardButton, HostRequest, LogLevel, MenuItem, ToastKind};
use haven_protocol::methods::{CancelParams, SettingsChangedParams, feature, method};
use haven_protocol::rpc::{Id, Message, Notification, Request, Response, RpcError};
use haven_protocol::{
    ActionInvokeParams, Capability, InitializeParams, InitializeResult, PROTOCOL_VERSION,
    SearchDone, SearchItem, SearchQueryParams, SearchResultParams, Surface, UiContent,
    UiInputParams, UiInputResult, UiUpdate,
};
use serde_json::{Value, json};

/// The conventional "accepted" answer of `action.invoke`.
pub fn ok() -> Value {
    json!({ "ok": true })
}

fn relock<'a, T>(
    r: Result<MutexGuard<'a, T>, PoisonError<MutexGuard<'a, T>>>,
) -> MutexGuard<'a, T> {
    r.unwrap_or_else(PoisonError::into_inner)
}

/// Set by `$/cancelRequest`. Cheap to clone; check it in long loops or wait on it.
#[derive(Clone, Default)]
pub struct CancelToken(Arc<TokenInner>);

#[derive(Default)]
struct TokenInner {
    flag: AtomicBool,
    lock: Mutex<()>,
    cv: Condvar,
}

impl CancelToken {
    pub fn is_cancelled(&self) -> bool {
        self.0.flag.load(Ordering::SeqCst)
    }

    pub fn cancel(&self) {
        self.0.flag.store(true, Ordering::SeqCst);
        let _guard = relock(self.0.lock.lock());
        self.0.cv.notify_all();
    }

    /// Sleeps for `d`, waking early on cancel. Returns true if the request was cancelled.
    pub fn sleep(&self, d: Duration) -> bool {
        let guard = relock(self.0.lock.lock());
        let (_g, _) = self
            .0
            .cv
            .wait_timeout_while(guard, d, |()| !self.is_cancelled())
            .unwrap_or_else(PoisonError::into_inner);
        self.is_cancelled()
    }
}

struct Inner {
    next_id: AtomicI64,
    waiting: Mutex<HashMap<Id, Sender<Result<Value, RpcError>>>>,
    tokens: Mutex<HashMap<Id, CancelToken>>,
    init: OnceLock<InitializeParams>,
}

/// Handle to the host: host API calls, logging, raw output. Cheap to clone, usable from any
/// thread.
#[derive(Clone)]
pub struct Ctx(Arc<Inner>);

fn write_line(line: &str) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(line.as_bytes()).and_then(|()| out.write_all(b"\n")).and_then(|()| out.flush());
}

fn send(msg: &Message) {
    write_line(&msg.to_line());
}

impl Ctx {
    /// What the host sent in `initialize` (after the handshake).
    pub fn init(&self) -> Option<&InitializeParams> {
        self.0.init.get()
    }

    /// The plugin's settings object from `config.toml`.
    pub fn settings(&self) -> Value {
        self.init().map_or(Value::Null, |i| i.settings.clone())
    }

    /// Writes one raw line to stdout. Only for tests that break the protocol on purpose.
    #[doc(hidden)]
    pub fn write_raw_line(&self, line: &str) {
        write_line(line);
    }

    /// Sends a host API request and waits for the answer. Blocks the calling thread until the
    /// core answers (a card waits for the user): call it from a handler thread.
    pub fn call(&self, request: &HostRequest) -> Result<Value, RpcError> {
        let id = Id::Num(self.0.next_id.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = mpsc::channel();
        relock(self.0.waiting.lock()).insert(id.clone(), tx);
        send(&Message::Request(Request::new(id.clone(), request.method(), request.params())));
        rx.recv().unwrap_or_else(|_| Err(RpcError::internal("the host closed the connection")))
    }

    pub fn toast(&self, text: &str) -> Result<(), RpcError> {
        self.toast_kind(text, ToastKind::Info)
    }

    pub fn toast_kind(&self, text: &str, kind: ToastKind) -> Result<(), RpcError> {
        self.call(&HostRequest::Toast { text: text.to_owned(), kind }).map(drop)
    }

    /// Shows a toast without waiting for the host: returns at once, so it never delays the
    /// answer of an `action.invoke`. The host cannot report a failure of a toast sent this way.
    pub fn toast_nowait(&self, text: &str) {
        self.toast_kind_nowait(text, ToastKind::Info);
    }

    pub fn toast_kind_nowait(&self, text: &str, kind: ToastKind) {
        send(&toast_notification(text, kind));
    }

    pub fn open(&self, target: &str) -> Result<(), RpcError> {
        self.call(&HostRequest::Open { target: target.to_owned() }).map(drop)
    }

    pub fn clipboard_get(&self) -> Result<Option<String>, RpcError> {
        self.call(&HostRequest::ClipboardGet).map(|v| text_of(&v))
    }

    pub fn clipboard_set(&self, text: &str) -> Result<(), RpcError> {
        self.call(&HostRequest::ClipboardSet { text: text.to_owned() }).map(drop)
    }

    pub fn selection_get(&self) -> Result<Option<String>, RpcError> {
        self.call(&HostRequest::SelectionGet).map(|v| text_of(&v))
    }

    pub fn paste(&self, text: &str) -> Result<(), RpcError> {
        self.call(&HostRequest::Paste { text: text.to_owned() }).map(drop)
    }

    /// Runs an action spec (JSON in the shape of `ActionSpec`).
    pub fn perform(&self, action: Value) -> Result<(), RpcError> {
        self.call(&HostRequest::Perform { action }).map(drop)
    }

    /// Shows a submenu drawn by the core; returns the chosen item id.
    pub fn menu_show(&self, items: Vec<MenuItem>) -> Result<Option<String>, RpcError> {
        self.call(&HostRequest::MenuShow { items }).map(|v| str_of(&v, "selected"))
    }

    /// Shows a card with up to 3 buttons; returns the clicked button id.
    pub fn card_show(
        &self,
        title: &str,
        body: &str,
        buttons: &[(&str, &str)],
    ) -> Result<Option<String>, RpcError> {
        let buttons = buttons
            .iter()
            .map(|(id, label)| CardButton { id: (*id).to_owned(), label: (*label).to_owned() })
            .collect();
        self.call(&HostRequest::CardShow {
            title: title.to_owned(),
            body: body.to_owned(),
            buttons,
        })
        .map(|v| str_of(&v, "clicked"))
    }

    /// Replaces what the centre of the wheel shows (needs the `hub` capability). Without a
    /// `track` there is nothing to show. Returns at once; the host answers nothing.
    pub fn hub_update(&self, content: &UiContent) {
        send(&hub_notification(content));
    }

    /// Logs to stderr (the host keeps it in the plugin's log file). If the `log` capability was
    /// granted the line also goes to the host log.
    pub fn log(&self, level: LogLevel, message: &str) {
        log_stderr(level, message);
        if self.init().is_some_and(|i| i.capabilities_granted.contains(&Capability::Log)) {
            let req = HostRequest::Log { level, message: message.to_owned() };
            send(&Message::Notification(Notification::new(req.method(), req.params())));
        }
    }
}

/// A toast as a notification: no id, so the host sends no answer.
fn toast_notification(text: &str, kind: ToastKind) -> Message {
    let req = HostRequest::Toast { text: text.to_owned(), kind };
    Message::Notification(Notification::new(req.method(), req.params()))
}

/// `ui.update` of the centre as a notification.
fn hub_notification(content: &UiContent) -> Message {
    let params = UiUpdate { surface: Surface::Hub, content: content.clone() };
    Message::Notification(Notification::new(
        method::UI_UPDATE,
        serde_json::to_value(params).unwrap_or_default(),
    ))
}

/// Logs one line to stderr without a [`Ctx`].
pub fn log_stderr(level: LogLevel, message: &str) {
    let tag = match level {
        LogLevel::Debug => "DEBUG",
        LogLevel::Info => "INFO",
        LogLevel::Warn => "WARN",
        LogLevel::Error => "ERROR",
    };
    eprintln!("[{tag}] {message}");
}

fn text_of(v: &Value) -> Option<String> {
    str_of(v, "text")
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Where a search handler streams its rows.
pub struct SearchSink {
    search_id: u64,
    token: CancelToken,
}

impl SearchSink {
    /// Sends a batch of rows. Returns false (and sends nothing) once the search was cancelled:
    /// the handler should stop.
    ///
    /// A slow part of a row may come later: send the row with `loading` set and `subtitle` as
    /// the fallback text, then send an item with the same `id` in a later batch.
    pub fn send(&self, items: Vec<SearchItem>) -> bool {
        if self.token.is_cancelled() {
            return false;
        }
        let params = SearchResultParams { search_id: self.search_id, items };
        send(&Message::Notification(Notification::new(
            method::SEARCH_RESULT,
            serde_json::to_value(params).unwrap_or_default(),
        )));
        true
    }
}

type InitFn = dyn Fn(&Ctx, &InitializeParams) -> Result<(), RpcError> + Send + Sync;
type InvokeFn =
    dyn Fn(&Ctx, ActionInvokeParams, &CancelToken) -> Result<Value, RpcError> + Send + Sync;
type SearchFn = dyn Fn(&Ctx, SearchQueryParams, &SearchSink, &CancelToken) -> Result<(), RpcError>
    + Send
    + Sync;
type SettingsFn = dyn Fn(&Ctx, Value) + Send + Sync;
type HubInputFn = dyn Fn(&Ctx, UiInputParams) -> Result<UiInputResult, RpcError> + Send + Sync;
type HubShownFn = dyn Fn(&Ctx, bool) + Send + Sync;

/// What waits for the hub thread.
enum HubEvent {
    Input(Id, UiInputParams),
    Shown(bool),
}

/// Builder and run loop of a plugin.
pub struct Plugin {
    name: String,
    on_init: Option<Arc<InitFn>>,
    on_invoke: Option<Arc<InvokeFn>>,
    on_search: Option<Arc<SearchFn>>,
    on_settings: Option<Arc<SettingsFn>>,
    on_hub_input: Option<Arc<HubInputFn>>,
    on_hub_shown: Option<Arc<HubShownFn>>,
}

impl Plugin {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            on_init: None,
            on_invoke: None,
            on_search: None,
            on_settings: None,
            on_hub_input: None,
            on_hub_shown: None,
        }
    }

    /// Called during `initialize`, before the answer is sent. Return an error to refuse.
    #[must_use]
    pub fn on_initialize(
        mut self,
        f: impl Fn(&Ctx, &InitializeParams) -> Result<(), RpcError> + Send + Sync + 'static,
    ) -> Self {
        self.on_init = Some(Arc::new(f));
        self
    }

    /// Handles `action.invoke`; the returned value is the "accepted" answer. Runs on its own
    /// thread.
    #[must_use]
    pub fn on_invoke(
        mut self,
        f: impl Fn(&Ctx, ActionInvokeParams, &CancelToken) -> Result<Value, RpcError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.on_invoke = Some(Arc::new(f));
        self
    }

    /// Handles `search.query`: stream rows with the sink, return when done (or cancelled).
    /// Runs on its own thread; announces the `search` feature.
    #[must_use]
    pub fn on_search(
        mut self,
        f: impl Fn(&Ctx, SearchQueryParams, &SearchSink, &CancelToken) -> Result<(), RpcError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.on_search = Some(Arc::new(f));
        self
    }

    /// Handles `settings.changed`.
    #[must_use]
    pub fn on_settings_changed(mut self, f: impl Fn(&Ctx, Value) + Send + Sync + 'static) -> Self {
        self.on_settings = Some(Arc::new(f));
        self
    }

    /// Handles `ui.input` of the centre: a click, another button, the wheel or a finished
    /// turn. Return `close: true` to close the menu. Announces the `hub` surface.
    #[must_use]
    pub fn on_hub_input(
        mut self,
        f: impl Fn(&Ctx, UiInputParams) -> Result<UiInputResult, RpcError> + Send + Sync + 'static,
    ) -> Self {
        self.on_hub_input = Some(Arc::new(f));
        self
    }

    /// Told when the centre comes into view (`true`) and when it goes away, so that the plugin
    /// can rest in between.
    #[must_use]
    pub fn on_hub_shown(mut self, f: impl Fn(&Ctx, bool) + Send + Sync + 'static) -> Self {
        self.on_hub_shown = Some(Arc::new(f));
        self
    }

    /// Runs the loop until `exit` or end of stdin. Returns the process exit code.
    pub fn run(self) -> i32 {
        let ctx = Ctx(Arc::new(Inner {
            next_id: AtomicI64::new(1),
            waiting: Mutex::new(HashMap::new()),
            tokens: Mutex::new(HashMap::new()),
            init: OnceLock::new(),
        }));
        let this = Arc::new(self);
        let hub = (this.on_hub_input.is_some() || this.on_hub_shown.is_some())
            .then(|| this.start_hub(&ctx));
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            match Message::parse(&line) {
                Ok(Message::Response(r)) => {
                    if let Some(tx) = relock(ctx.0.waiting.lock()).remove(&r.id) {
                        let _ = tx.send(r.outcome);
                    }
                }
                Ok(Message::Request(r)) => this.on_request(&ctx, hub.as_ref(), r),
                Ok(Message::Notification(n)) => {
                    if !this.on_notification(&ctx, hub.as_ref(), &n) {
                        break;
                    }
                }
                Err(e) => log_stderr(LogLevel::Warn, &format!("ignoring bad line: {e}")),
            }
        }
        // Wake everything that waits for the host and stop busy handlers.
        relock(ctx.0.waiting.lock()).clear();
        for t in relock(ctx.0.tokens.lock()).values() {
            t.cancel();
        }
        0
    }

    /// The thread of the hub handlers: they may call the host, which the reading thread must
    /// not wait for.
    fn start_hub(self: &Arc<Self>, ctx: &Ctx) -> Sender<HubEvent> {
        let (tx, rx) = mpsc::channel();
        let (this, ctx) = (self.clone(), ctx.clone());
        let spawned = thread::Builder::new().name("hub".to_owned()).spawn(move || {
            for event in rx {
                match event {
                    HubEvent::Input(id, params) => {
                        let outcome = match &this.on_hub_input {
                            Some(f) => guarded(|| f(&ctx, params))
                                .map(|r| serde_json::to_value(r).unwrap_or_default()),
                            None => Err(RpcError::method_not_found("this plugin takes no input")),
                        };
                        send(&Message::Response(Response { id, outcome }));
                    }
                    HubEvent::Shown(shown) => {
                        if let Some(f) = &this.on_hub_shown {
                            let _ = guarded(|| {
                                f(&ctx, shown);
                                Ok(())
                            });
                        }
                    }
                }
            }
        });
        if let Err(e) = spawned {
            log_stderr(LogLevel::Error, &format!("cannot start the hub thread: {e}"));
        }
        tx
    }

    fn on_request(self: &Arc<Self>, ctx: &Ctx, hub: Option<&Sender<HubEvent>>, req: Request) {
        let Request { id, method: name, params } = req;
        match name.as_str() {
            method::INITIALIZE => {
                let outcome = self.initialize(ctx, params);
                send(&Message::Response(Response { id, outcome }));
            }
            method::SHUTDOWN => send(&Message::Response(Response::ok(id, Value::Null))),
            method::ACTION_INVOKE => {
                let Some(handler) = self.on_invoke.clone() else {
                    return reply_err(id, RpcError::method_not_found("this plugin has no actions"));
                };
                let args = match serde_json::from_value::<ActionInvokeParams>(params) {
                    Ok(a) => a,
                    Err(e) => return reply_err(id, RpcError::invalid_params(e.to_string())),
                };
                spawn_worker(ctx, id, move |ctx, token, id| {
                    let outcome = guarded(|| handler(ctx, args, token));
                    send(&Message::Response(Response { id, outcome }));
                });
            }
            method::SEARCH_QUERY => {
                let Some(handler) = self.on_search.clone() else {
                    return reply_err(id, RpcError::method_not_found("this plugin has no search"));
                };
                let args = match serde_json::from_value::<SearchQueryParams>(params) {
                    Ok(a) => a,
                    Err(e) => return reply_err(id, RpcError::invalid_params(e.to_string())),
                };
                spawn_worker(ctx, id, move |ctx, token, id| {
                    let search_id = args.search_id;
                    let sink = SearchSink { search_id, token: token.clone() };
                    let outcome = guarded(|| handler(ctx, args, &sink, token)).and_then(|()| {
                        if token.is_cancelled() {
                            Err(RpcError::cancelled())
                        } else {
                            Ok(serde_json::to_value(SearchDone { search_id, done: true })
                                .unwrap_or_default())
                        }
                    });
                    send(&Message::Response(Response { id, outcome }));
                });
            }
            method::UI_INPUT => {
                let Some(hub) = hub else {
                    return reply_err(id, RpcError::method_not_found("this plugin takes no input"));
                };
                let args = match serde_json::from_value::<UiInputParams>(params) {
                    Ok(a) => a,
                    Err(e) => return reply_err(id, RpcError::invalid_params(e.to_string())),
                };
                if hub.send(HubEvent::Input(id.clone(), args)).is_err() {
                    reply_err(id, RpcError::internal("the hub thread is gone"));
                }
            }
            other => reply_err(id, RpcError::method_not_found(format!("unknown method {other}"))),
        }
    }

    fn initialize(&self, ctx: &Ctx, params: Value) -> Result<Value, RpcError> {
        let init: InitializeParams =
            serde_json::from_value(params).map_err(|e| RpcError::invalid_params(e.to_string()))?;
        if init.protocol_version != PROTOCOL_VERSION {
            return Err(RpcError::invalid_params(format!(
                "host speaks protocol {}, this plugin {PROTOCOL_VERSION}",
                init.protocol_version
            )));
        }
        if let Some(f) = &self.on_init {
            f(ctx, &init)?;
        }
        let _ = ctx.0.init.set(init);
        let mut capabilities = Vec::new();
        if self.on_invoke.is_some() {
            capabilities.push(feature::ACTIONS.to_owned());
        }
        if self.on_search.is_some() {
            capabilities.push(feature::SEARCH.to_owned());
        }
        Ok(serde_json::to_value(InitializeResult {
            protocol_version: PROTOCOL_VERSION,
            name: self.name.clone(),
            capabilities,
            subscriptions: Vec::new(),
            surfaces: self.on_hub_input.iter().map(|_| Surface::Hub.into()).collect(),
        })
        .unwrap_or_default())
    }

    /// Returns false to stop the loop.
    fn on_notification(
        &self,
        ctx: &Ctx,
        hub: Option<&Sender<HubEvent>>,
        n: &Notification,
    ) -> bool {
        match n.method.as_str() {
            method::EXIT => return false,
            method::CANCEL => {
                if let Ok(p) = serde_json::from_value::<CancelParams>(n.params.clone()) {
                    if let Some(t) = relock(ctx.0.tokens.lock()).get(&p.id) {
                        t.cancel();
                    }
                }
            }
            method::MENU_OPENED | method::MENU_CLOSED => {
                if let Some(hub) = hub {
                    let _ = hub.send(HubEvent::Shown(n.method == method::MENU_OPENED));
                }
            }
            method::SETTINGS_CHANGED => {
                if let (Some(f), Ok(p)) = (
                    &self.on_settings,
                    serde_json::from_value::<SettingsChangedParams>(n.params.clone()),
                ) {
                    f(ctx, p.values);
                }
            }
            _ => {}
        }
        true
    }
}

fn reply_err(id: Id, e: RpcError) {
    send(&Message::Response(Response::err(id, e)));
}

/// Runs a handler on its own thread with a cancel token registered under the request id.
fn spawn_worker(
    ctx: &Ctx,
    id: Id,
    work: impl FnOnce(&Ctx, &CancelToken, Id) + Send + 'static,
) {
    let token = CancelToken::default();
    relock(ctx.0.tokens.lock()).insert(id.clone(), token.clone());
    let ctx = ctx.clone();
    let spawned = thread::Builder::new().name(format!("request-{id}")).spawn({
        let id = id.clone();
        move || {
            work(&ctx, &token, id.clone());
            relock(ctx.0.tokens.lock()).remove(&id);
        }
    });
    if spawned.is_err() {
        reply_err(id, RpcError::internal("cannot start a worker thread"));
    }
}

/// Turns a panic in a handler into an error answer.
fn guarded<T>(f: impl FnOnce() -> Result<T, RpcError>) -> Result<T, RpcError> {
    match panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(_) => Err(RpcError::internal("the handler panicked")),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use haven_protocol::parse_host_request;

    use super::*;

    #[test]
    fn token_sleep_wakes_on_cancel() {
        let t = CancelToken::default();
        let t2 = t.clone();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            t2.cancel();
        });
        let start = Instant::now();
        assert!(t.sleep(Duration::from_secs(5)));
        assert!(start.elapsed() < Duration::from_secs(2));
        h.join().expect("join");
    }

    #[test]
    fn token_sleep_times_out() {
        let t = CancelToken::default();
        assert!(!t.sleep(Duration::from_millis(10)));
    }

    #[test]
    fn a_nowait_toast_is_a_notification_the_host_understands() {
        let Message::Notification(n) = toast_notification("hi", ToastKind::Warn) else {
            panic!("a toast without wait must have no id");
        };
        let parsed = parse_host_request(&n.method, &n.params).expect("parses");
        assert_eq!(parsed, HostRequest::Toast { text: "hi".into(), kind: ToastKind::Warn });
    }

    #[test]
    fn a_hub_update_is_a_notification_with_the_hub_surface() {
        let content = UiContent { track: Some("t".into()), ..UiContent::default() };
        let Message::Notification(n) = hub_notification(&content) else {
            panic!("an update must have no id");
        };
        assert_eq!(n.method, method::UI_UPDATE);
        let update: UiUpdate = serde_json::from_value(n.params).expect("parses");
        assert_eq!((update.surface, update.content), (Surface::Hub, content));
    }

    #[test]
    fn panic_becomes_error() {
        let r: Result<(), RpcError> = guarded(|| panic!("boom"));
        assert!(r.is_err());
    }
}

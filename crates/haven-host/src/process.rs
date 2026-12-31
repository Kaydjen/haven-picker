//! One plugin process: stdin writer, stdout reader, stderr drain and a watchdog thread, all
//! sharing one state. Nothing here blocks the caller: requests are queued to the writer thread,
//! answers arrive as events.
//!
//! Event order per process: `Ready` (or an initialize `Error`), then anything, then exactly one
//! `Exited`. Events are emitted while the state lock is held to keep that order, so the sink
//! must only post (never call back into the host).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use haven_protocol::host_api::parse_host_request;
use haven_protocol::methods::{CancelParams, method};
use haven_protocol::rpc::{Id, Message, Notification, Request, Response, RpcError};
use haven_protocol::{
    Capability, ExitCause, HostError, HostEvent, InitializeParams, InitializeResult, KillReason,
    PROTOCOL_VERSION, PluginId, RequestKind, SearchResultParams, Surface, UiUpdate,
};
use serde_json::Value;

use crate::deadlines::Deadlines;
use crate::error::Error;
use crate::os::{self, Job};

/// Where events go. Must only post (no blocking, no calls back into the host).
pub(crate) type Sink = Arc<dyn Fn(PluginId, HostEvent) + Send + Sync>;

/// Everything needed to start one plugin process.
#[derive(Debug, Clone)]
pub struct SpawnSpec {
    pub id: PluginId,
    pub exe: PathBuf,
    pub args: Vec<String>,
    /// Working directory; also sent as `plugin_dir`.
    pub dir: PathBuf,
    pub env: Vec<(String, String)>,
    /// First start of this plugin in this session (the `initialize` deadline is longer and a
    /// miss is not a crash).
    pub first_start: bool,
    pub locale: String,
    /// The plugin's settings as a JSON object.
    pub settings: Value,
    /// Host API capabilities the plugin may use.
    pub granted: Vec<Capability>,
    pub deadlines: Deadlines,
    /// Where stderr is appended (rotated at 1 MiB); `None` still drains it.
    pub stderr_log: Option<PathBuf>,
}

const STDERR_LOG_CAP: u64 = 1024 * 1024;
const STDERR_TAIL: usize = 8 * 1024;
const EOF_EXIT_WAIT: Duration = Duration::from_millis(300);

enum Quit {
    No,
    ShutdownSent,
    ExitSent { kill_at: Instant },
}

struct Pending {
    kind: RequestKind,
    limit: Duration,
    deadline: Instant,
    /// Deadline passed and the plugin was told to cancel; waiting out the kill grace.
    expired: bool,
    kill_at: Option<Instant>,
}

impl Pending {
    fn next_wake(&self) -> Instant {
        if self.expired { self.kill_at.unwrap_or(self.deadline) } else { self.deadline }
    }
}

struct State {
    pending: HashMap<u64, Pending>,
    exited: bool,
    ready: bool,
    kill_reason: Option<KillReason>,
    quit: Quit,
    granted: HashSet<Capability>,
    writer: Option<Sender<String>>,
}

pub(crate) struct Shared {
    pub(crate) id: PluginId,
    pub(crate) pid: u32,
    sink: Sink,
    ids: Arc<AtomicU64>,
    deadlines: Deadlines,
    first_start: bool,
    max_line: usize,
    child: Mutex<Child>,
    job: Weak<Job>,
    state: Mutex<State>,
    cv: Condvar,
    stderr_tail: Mutex<Vec<u8>>,
    started: Instant,
}

/// Request ids on the wire are numbers; handles never get near `i64::MAX`.
fn wire_id(handle: u64) -> Id {
    Id::Num(i64::try_from(handle).unwrap_or(i64::MAX))
}

fn relock<'a, T>(r: Result<MutexGuard<'a, T>, PoisonError<MutexGuard<'a, T>>>) -> MutexGuard<'a, T> {
    r.unwrap_or_else(PoisonError::into_inner)
}

/// Starts the process and its threads and sends `initialize`. Returns the handle of the
/// `initialize` request.
pub(crate) fn start(
    spec: SpawnSpec,
    job: &Arc<Job>,
    sink: Sink,
    ids: Arc<AtomicU64>,
    max_line: usize,
) -> Result<(Arc<Shared>, u64), Error> {
    let mut cmd = Command::new(&spec.exe);
    cmd.args(&spec.args)
        .current_dir(&spec.dir)
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    job.prepare(&mut cmd);
    let spawn_err = |source| Error::Spawn { exe: spec.exe.clone(), source };
    let mut child = cmd.spawn().map_err(spawn_err)?;
    if let Err(e) = job.adopt(&child) {
        let _ = os::kill(&mut child);
        let _ = child.wait();
        return Err(Error::Job(e));
    }
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = os::kill(&mut child);
        let _ = child.wait();
        return Err(spawn_err(io::Error::other("missing standard handles")));
    };
    let (tx, rx) = mpsc::channel::<String>();
    let shared = Arc::new(Shared {
        id: spec.id.clone(),
        pid: child.id(),
        sink,
        ids,
        deadlines: spec.deadlines,
        first_start: spec.first_start,
        max_line,
        child: Mutex::new(child),
        job: Arc::downgrade(job),
        state: Mutex::new(State {
            pending: HashMap::new(),
            exited: false,
            ready: false,
            kill_reason: None,
            quit: Quit::No,
            granted: spec.granted.iter().copied().collect(),
            writer: Some(tx),
        }),
        cv: Condvar::new(),
        stderr_tail: Mutex::new(Vec::new()),
        started: Instant::now(),
    });

    let name = |what: &str| format!("plugin-{}-{what}", spec.id);
    let started = (|| -> io::Result<()> {
        thread::Builder::new().name(name("stdin")).spawn(move || writer_loop(&rx, stdin))?;
        let s = shared.clone();
        let log = spec.stderr_log.clone();
        thread::Builder::new().name(name("stderr")).spawn(move || stderr_loop(&s, stderr, log))?;
        let s = shared.clone();
        thread::Builder::new().name(name("watch")).spawn(move || watchdog_loop(&s))?;
        let s = shared.clone();
        thread::Builder::new().name(name("stdout")).spawn(move || reader_loop(&s, stdout))?;
        Ok(())
    })();
    if let Err(e) = started {
        // Threads that did start end when the process dies.
        let mut st = shared.lock();
        shared.kill(&mut st, KillReason::Requested);
        drop(st);
        return Err(spawn_err(e));
    }

    let params = InitializeParams {
        protocol_version: PROTOCOL_VERSION,
        host_version: haven_api::build::number().to_owned(),
        locale: spec.locale.clone(),
        plugin_dir: spec.dir.to_string_lossy().into_owned(),
        settings: spec.settings.clone(),
        capabilities_granted: spec.granted.clone(),
    };
    let limit =
        if spec.first_start { spec.deadlines.first_initialize } else { spec.deadlines.initialize };
    let handle = shared.request(
        RequestKind::Initialize,
        method::INITIALIZE,
        serde_json::to_value(&params).unwrap_or_default(),
        limit,
    )?;
    Ok((shared, handle))
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        relock(self.state.lock())
    }

    fn emit(&self, event: HostEvent) {
        (self.sink)(self.id.clone(), event);
    }

    pub(crate) fn is_exited(&self) -> bool {
        self.lock().exited
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.lock().ready
    }

    pub(crate) fn stderr_tail(&self) -> String {
        String::from_utf8_lossy(&relock(self.stderr_tail.lock())).into_owned()
    }

    pub(crate) fn deadlines(&self) -> Deadlines {
        self.deadlines
    }

    #[allow(clippy::unused_self)]
    fn queue(&self, st: &State, msg: &Message) -> Result<(), String> {
        let mut line = msg.to_line();
        line.push('\n');
        match &st.writer {
            Some(w) => w.send(line).map_err(|_| "plugin stopped reading".to_owned()),
            None => Err("stdin is closed".to_owned()),
        }
    }

    /// Sends a request and tracks its deadline. `Initialize` and `Shutdown` may go before the
    /// plugin is ready; everything else needs `Ready`.
    pub(crate) fn request(
        &self,
        kind: RequestKind,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<u64, Error> {
        let mut st = self.lock();
        if st.exited {
            return Err(Error::NotRunning(self.id.clone()));
        }
        let needs_ready = !matches!(kind, RequestKind::Initialize | RequestKind::Shutdown);
        if needs_ready && !st.ready {
            return Err(Error::NotReady(self.id.clone()));
        }
        let handle = self.ids.fetch_add(1, Ordering::Relaxed);
        let msg = Message::Request(Request::new(wire_id(handle), method, params));
        self.queue(&st, &msg).map_err(|e| Error::Write(self.id.clone(), e))?;
        st.pending.insert(
            handle,
            Pending { kind, limit, deadline: Instant::now() + limit, expired: false, kill_at: None },
        );
        drop(st);
        self.cv.notify_all();
        Ok(handle)
    }

    pub(crate) fn notify(&self, method: &str, params: Value) -> Result<(), Error> {
        let st = self.lock();
        if st.exited {
            return Err(Error::NotRunning(self.id.clone()));
        }
        self.queue(&st, &Message::Notification(Notification::new(method, params)))
            .map_err(|e| Error::Write(self.id.clone(), e))
    }

    pub(crate) fn respond(&self, id: Id, outcome: Result<Value, RpcError>) -> Result<(), Error> {
        let st = self.lock();
        if st.exited {
            return Err(Error::NotRunning(self.id.clone()));
        }
        self.queue(&st, &Message::Response(Response { id, outcome }))
            .map_err(|e| Error::Write(self.id.clone(), e))
    }

    /// Drops the answer and the results of a request and tells the plugin. An action still has
    /// to be answered within the grace, as after its deadline.
    pub(crate) fn cancel(&self, handle: u64) {
        let mut st = self.lock();
        if st.exited {
            return;
        }
        match st.pending.get_mut(&handle) {
            None => return,
            Some(p) if p.expired => return, // told already
            Some(p) if p.kind == RequestKind::Invoke => {
                p.expired = true;
                p.kill_at = Some(Instant::now() + self.deadlines.kill_grace);
            }
            Some(_) => {
                st.pending.remove(&handle);
            }
        }
        self.send_cancel(&st, handle);
        drop(st);
        self.cv.notify_all();
    }

    fn send_cancel(&self, st: &State, handle: u64) {
        let params =
            serde_json::to_value(CancelParams { id: wire_id(handle) }).unwrap_or_default();
        let _ = self.queue(st, &Message::Notification(Notification::new(method::CANCEL, params)));
    }

    pub(crate) fn kill_now(&self) {
        let mut st = self.lock();
        if !st.exited {
            self.kill(&mut st, KillReason::Requested);
        }
    }

    fn kill(&self, st: &mut State, reason: KillReason) {
        if st.kill_reason.is_none() {
            st.kill_reason = Some(reason);
        }
        let _ = os::kill(&mut relock(self.child.lock()));
    }

    fn protocol_error(&self, st: &mut State, detail: String) {
        self.emit(HostEvent::ProtocolError { detail });
        self.kill(st, KillReason::ProtocolError);
    }

    /// Polite quit: `shutdown`, then `exit`, then the grace, then the kill (design 6.4).
    pub(crate) fn quit(&self) {
        let mut st = self.lock();
        if st.exited || !matches!(st.quit, Quit::No) {
            return;
        }
        st.quit = Quit::ShutdownSent;
        let handle = self.ids.fetch_add(1, Ordering::Relaxed);
        let msg =
            Message::Request(Request::new(wire_id(handle), method::SHUTDOWN, Value::Null));
        if self.queue(&st, &msg).is_err() {
            self.advance_to_exit(&mut st);
        } else {
            let limit = self.deadlines.kill_grace;
            st.pending.insert(
                handle,
                Pending {
                    kind: RequestKind::Shutdown,
                    limit,
                    deadline: Instant::now() + limit,
                    expired: false,
                    kill_at: None,
                },
            );
        }
        drop(st);
        self.cv.notify_all();
    }

    fn advance_to_exit(&self, st: &mut State) {
        if matches!(st.quit, Quit::ExitSent { .. }) {
            return;
        }
        let _ =
            self.queue(st, &Message::Notification(Notification::new(method::EXIT, Value::Null)));
        // Dropping the sender closes stdin once the queued lines are written.
        st.writer = None;
        st.quit = Quit::ExitSent { kill_at: Instant::now() + self.deadlines.kill_grace };
    }

    // ---- reader side -------------------------------------------------------------------

    /// Returns false when the reader should stop.
    fn handle_line(&self, text: &str) -> bool {
        let mut st = self.lock();
        if st.exited {
            return false;
        }
        let msg = match Message::parse(text) {
            Ok(m) => m,
            Err(e) => {
                let snippet: String = text.chars().take(80).collect();
                self.protocol_error(&mut st, format!("{e}: {snippet:?}"));
                return false;
            }
        };
        match msg {
            Message::Response(r) => self.on_response(&mut st, r),
            Message::Notification(n) => self.on_incoming(&mut st, None, &n.method, &n.params),
            Message::Request(r) => self.on_incoming(&mut st, Some(r.id), &r.method, &r.params),
        }
    }

    fn on_response(&self, st: &mut State, r: Response) -> bool {
        let Id::Num(n) = r.id else { return true };
        let Ok(handle) = u64::try_from(n) else { return true };
        // Unknown id: a late answer of a cancelled or expired request.
        let Some(p) = st.pending.remove(&handle) else { return true };
        if p.expired {
            // The deadline error was already reported; the plugin lives.
            self.emit(HostEvent::LateAnswer { request: handle });
            return true;
        }
        match p.kind {
            RequestKind::Initialize => self.on_initialize(st, handle, r.outcome),
            RequestKind::Shutdown => self.advance_to_exit(st),
            RequestKind::Invoke => self.emit(match r.outcome {
                Ok(result) => HostEvent::Response { request: handle, kind: p.kind, result },
                Err(e) => {
                    HostEvent::Error { request: handle, kind: p.kind, error: HostError::Rpc(e) }
                }
            }),
            RequestKind::Search { search_id } => self.emit(match r.outcome {
                Ok(_) => HostEvent::SearchItems { search_id, items: Vec::new(), done: true },
                Err(e) => {
                    HostEvent::Error { request: handle, kind: p.kind, error: HostError::Rpc(e) }
                }
            }),
        }
        true
    }

    fn on_initialize(&self, st: &mut State, handle: u64, outcome: Result<Value, RpcError>) {
        let fail = |this: &Self, st: &mut State, error: HostError| {
            this.emit(HostEvent::Error { request: handle, kind: RequestKind::Initialize, error });
            this.kill(st, KillReason::InitializeFailed);
        };
        let value = match outcome {
            Ok(v) => v,
            Err(e) => return fail(self, st, HostError::Rpc(e)),
        };
        let result = match serde_json::from_value::<InitializeResult>(value) {
            Ok(r) => r,
            Err(e) => return fail(self, st, HostError::InitializeFailed(e.to_string())),
        };
        if result.protocol_version != PROTOCOL_VERSION {
            let error = HostError::VersionMismatch {
                plugin: result.protocol_version,
                host: PROTOCOL_VERSION,
            };
            return fail(self, st, error);
        }
        st.ready = true;
        let _ = self
            .queue(st, &Message::Notification(Notification::new(method::INITIALIZED, Value::Null)));
        self.emit(HostEvent::Ready {
            name: result.name,
            capabilities: result.capabilities,
            subscriptions: result.subscriptions,
            surfaces: result.surfaces,
            startup_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
        });
    }

    /// A request or a notification from the plugin. Returns false when the reader should stop.
    /// `ui.update`: only the `hub` surface is supported.
    fn on_ui_update(&self, st: &mut State, id: Option<Id>, params: &Value) {
        let parsed = serde_json::from_value::<UiUpdate>(params.clone());
        let refusal = match parsed {
            Ok(u) if u.surface != Surface::Hub => RpcError::method_not_found(format!(
                "{} is not supported in protocol v0 for this surface",
                method::UI_UPDATE
            )),
            Ok(_) if !st.granted.contains(&Capability::Hub) => RpcError::method_not_found(format!(
                "capability {:?} is not granted",
                Capability::Hub
            )),
            Ok(u) => {
                self.emit(HostEvent::HubUpdate { content: Box::new(u.content) });
                if let Some(id) = id {
                    let ok = Response::ok(id, serde_json::json!({ "ok": true }));
                    let _ = self.queue(st, &Message::Response(ok));
                }
                return;
            }
            Err(e) => RpcError::invalid_params(format!("bad {}: {e}", method::UI_UPDATE)),
        };
        if let Some(id) = id {
            let _ = self.queue(st, &Message::Response(Response::err(id, refusal)));
        }
    }

    fn on_incoming(&self, st: &mut State, id: Option<Id>, name: &str, params: &Value) -> bool {
        if name == method::SEARCH_RESULT {
            return match serde_json::from_value::<SearchResultParams>(params.clone()) {
                Ok(p) => {
                    let live = st.pending.values().any(|q| {
                        !q.expired && q.kind == RequestKind::Search { search_id: p.search_id }
                    });
                    if live {
                        self.emit(HostEvent::SearchItems {
                            search_id: p.search_id,
                            items: p.items,
                            done: false,
                        });
                    }
                    true
                }
                Err(e) => {
                    self.protocol_error(st, format!("bad {name}: {e}"));
                    false
                }
            };
        }
        if name == method::UI_UPDATE {
            self.on_ui_update(st, id, params);
            return true;
        }
        if !name.starts_with("host.") {
            // Unknown methods: refuse requests, ignore the rest.
            if let Some(id) = id {
                let err =
                    RpcError::method_not_found(format!("{name} is not supported in protocol v0"));
                let _ = self.queue(st, &Message::Response(Response::err(id, err)));
            }
            return true;
        }
        match parse_host_request(name, params) {
            Err(e) => {
                if let Some(id) = id {
                    let _ = self.queue(st, &Message::Response(Response::err(id, e)));
                }
            }
            Ok(call) if !st.granted.contains(&call.capability()) => {
                if let Some(id) = id {
                    let err = RpcError::method_not_found(format!(
                        "capability {:?} is not granted",
                        call.capability()
                    ));
                    let _ = self.queue(st, &Message::Response(Response::err(id, err)));
                }
            }
            Ok(call) => self.emit(HostEvent::HostCall { call_id: id, call }),
        }
        true
    }

    /// Reaps the process and reports the end. Runs when stdout is done.
    fn finish(&self) {
        let t0 = Instant::now();
        let mut killed_for_eof = false;
        let status = loop {
            let polled = relock(self.child.lock()).try_wait();
            match polled {
                Ok(Some(s)) => break Some(s),
                Err(_) => break None,
                Ok(None) => {}
            }
            if !killed_for_eof && t0.elapsed() >= EOF_EXIT_WAIT {
                killed_for_eof = true;
                let mut st = self.lock();
                if matches!(st.quit, Quit::No) {
                    self.kill(&mut st, KillReason::StdoutClosed);
                }
            }
            thread::sleep(Duration::from_millis(2));
        };
        if let Some(job) = self.job.upgrade() {
            job.forget(self.pid);
        }
        let mut st = self.lock();
        st.exited = true;
        st.writer = None;
        let cause = match (st.kill_reason, &st.quit) {
            (Some(r), _) => ExitCause::Killed(r),
            (None, Quit::No) => ExitCause::Unexpected,
            (None, _) => ExitCause::Requested,
        };
        let mut pending: Vec<(u64, Pending)> = st.pending.drain().collect();
        pending.sort_by_key(|(h, _)| *h);
        for (handle, p) in pending {
            if !p.expired && p.kind != RequestKind::Shutdown {
                self.emit(HostEvent::Error {
                    request: handle,
                    kind: p.kind,
                    error: HostError::PluginGone,
                });
            }
        }
        self.emit(HostEvent::Exited { code: status.and_then(|s| s.code()), cause });
        drop(st);
        self.cv.notify_all();
    }

    // ---- watchdog ----------------------------------------------------------------------

    fn check_pending(&self, st: &mut State, handle: u64, now: Instant) {
        let Some(p) = st.pending.get_mut(&handle) else { return };
        if p.expired {
            if p.kill_at.is_some_and(|k| now >= k) {
                st.pending.remove(&handle);
                self.kill(st, KillReason::InvokeDeadline);
            }
            return;
        }
        if now < p.deadline {
            return;
        }
        let after_ms = u64::try_from(p.limit.as_millis()).unwrap_or(u64::MAX);
        match p.kind.clone() {
            RequestKind::Initialize => {
                st.pending.remove(&handle);
                self.emit(HostEvent::Error {
                    request: handle,
                    kind: RequestKind::Initialize,
                    error: HostError::InitializeTimeout { after_ms, first_start: self.first_start },
                });
                self.kill(st, KillReason::InitializeDeadline);
            }
            RequestKind::Invoke => {
                p.expired = true;
                p.kill_at = Some(now + self.deadlines.kill_grace);
                self.send_cancel(st, handle);
                self.emit(HostEvent::Error {
                    request: handle,
                    kind: RequestKind::Invoke,
                    error: HostError::Deadline { after_ms },
                });
            }
            kind @ RequestKind::Search { .. } => {
                st.pending.remove(&handle);
                self.send_cancel(st, handle);
                self.emit(HostEvent::Error {
                    request: handle,
                    kind,
                    error: HostError::Deadline { after_ms },
                });
            }
            RequestKind::Shutdown => {
                st.pending.remove(&handle);
                self.advance_to_exit(st);
            }
        }
    }
}

// ---- threads -----------------------------------------------------------------------------

fn writer_loop(rx: &Receiver<String>, mut stdin: ChildStdin) {
    for line in rx {
        if stdin.write_all(line.as_bytes()).and_then(|()| stdin.flush()).is_err() {
            break;
        }
    }
}

fn watchdog_loop(sh: &Shared) {
    let mut st = sh.lock();
    loop {
        if st.exited {
            return;
        }
        let now = Instant::now();
        let handles: Vec<u64> = st.pending.keys().copied().collect();
        for h in handles {
            sh.check_pending(&mut st, h, now);
        }
        let mut next = st.pending.values().map(Pending::next_wake).min();
        if let Quit::ExitSent { kill_at } = st.quit {
            if now >= kill_at {
                sh.kill(&mut st, KillReason::QuitTimeout);
            } else {
                next = Some(next.map_or(kill_at, |n| n.min(kill_at)));
            }
        }
        st = match next {
            Some(t) => {
                let wait = t.saturating_duration_since(Instant::now());
                match sh.cv.wait_timeout(st, wait) {
                    Ok((g, _)) => g,
                    Err(e) => e.into_inner().0,
                }
            }
            None => relock(sh.cv.wait(st)),
        };
    }
}

fn reader_loop(sh: &Shared, stdout: ChildStdout) {
    let mut reader = BufReader::with_capacity(64 * 1024, stdout);
    let mut buf = Vec::new();
    loop {
        match read_line(&mut reader, &mut buf, sh.max_line) {
            Ok(Line::Text) => {
                if buf.last() == Some(&b'\r') {
                    buf.pop();
                }
                if buf.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                let go = if let Ok(text) = std::str::from_utf8(&buf) {
                    sh.handle_line(text)
                } else {
                    let mut st = sh.lock();
                    sh.protocol_error(&mut st, "line is not UTF-8".to_owned());
                    false
                };
                if !go {
                    break;
                }
            }
            Ok(Line::TooLong) => {
                let mut st = sh.lock();
                let detail = format!("line longer than {} bytes", sh.max_line);
                sh.protocol_error(&mut st, detail);
                break;
            }
            Ok(Line::Eof) | Err(_) => break,
        }
    }
    sh.finish();
}

pub(crate) enum Line {
    Text,
    TooLong,
    Eof,
}

/// Reads one line into `buf` (without the newline), never holding more than `max` bytes.
pub(crate) fn read_line<R: BufRead>(r: &mut R, buf: &mut Vec<u8>, max: usize) -> io::Result<Line> {
    buf.clear();
    loop {
        let chunk = match r.fill_buf() {
            Ok(c) => c,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok(if buf.is_empty() { Line::Eof } else { Line::Text });
        }
        if let Some(i) = chunk.iter().position(|&b| b == b'\n') {
            if buf.len() + i > max {
                return Ok(Line::TooLong);
            }
            buf.extend_from_slice(&chunk[..i]);
            r.consume(i + 1);
            return Ok(Line::Text);
        }
        let n = chunk.len();
        if buf.len() + n > max {
            return Ok(Line::TooLong);
        }
        buf.extend_from_slice(chunk);
        r.consume(n);
    }
}

struct LogFile {
    path: PathBuf,
    file: Option<File>,
    written: u64,
}

impl LogFile {
    fn open(path: PathBuf) -> Self {
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let file = OpenOptions::new().create(true).append(true).open(&path).ok();
        let written = file.as_ref().and_then(|f| f.metadata().ok()).map_or(0, |m| m.len());
        Self { path, file, written }
    }

    fn write(&mut self, bytes: &[u8]) {
        if self.written + bytes.len() as u64 > STDERR_LOG_CAP {
            self.file = None;
            let mut old = self.path.clone().into_os_string();
            old.push(".1");
            let _ = fs::rename(&self.path, PathBuf::from(old));
            self.file = OpenOptions::new().create(true).append(true).open(&self.path).ok();
            self.written = 0;
        }
        if let Some(f) = &mut self.file {
            if f.write_all(bytes).is_ok() {
                self.written += bytes.len() as u64;
            } else {
                self.file = None;
            }
        }
    }
}

/// Reads stderr until EOF so the pipe can never fill up.
fn stderr_loop(sh: &Shared, mut err: ChildStderr, log: Option<PathBuf>) {
    let mut log = log.map(LogFile::open);
    let mut buf = [0u8; 4096];
    loop {
        let n = match err.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if let Some(l) = &mut log {
            l.write(&buf[..n]);
        }
        let mut tail = relock(sh.stderr_tail.lock());
        tail.extend_from_slice(&buf[..n]);
        if tail.len() > STDERR_TAIL {
            let cut = tail.len() - STDERR_TAIL;
            tail.drain(..cut);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn read_all(input: &[u8], max: usize) -> Vec<String> {
        let mut r = BufReader::with_capacity(8, Cursor::new(input.to_vec()));
        let mut buf = Vec::new();
        let mut out = Vec::new();
        loop {
            match read_line(&mut r, &mut buf, max).expect("read") {
                Line::Text => out.push(String::from_utf8_lossy(&buf).into_owned()),
                Line::TooLong => {
                    out.push("<too long>".into());
                    return out;
                }
                Line::Eof => return out,
            }
        }
    }

    #[test]
    fn splits_lines_across_small_chunks() {
        assert_eq!(read_all(b"abc\ndefghijklmnop\n\nx", 100), ["abc", "defghijklmnop", "", "x"]);
    }

    #[test]
    fn cap_is_exact() {
        assert_eq!(read_all(b"12345\n", 5), ["12345"]);
        assert_eq!(read_all(b"123456\n", 5), ["<too long>"]);
        assert_eq!(read_all(b"1234567890123456789", 5), ["<too long>"]);
    }
}

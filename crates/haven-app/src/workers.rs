//! The worker pool (two threads): everything that may block on the OS leaves the owner thread
//! through here: launching, opening, injecting, reading the selection, the clipboard.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel as xb;
use haven_api::{
    Clock, Completion, Component, Failure, Inject, InjectRequest, Origin, PlatformEvent,
    RequestId, RunAction,
};
use haven_core::{ClipboardDone, Msg, SelectionDone};
use haven_host::Host;
use haven_protocol::rpc::{Id, RpcError};
use haven_protocol::PluginId as HostPluginId;
use serde_json::{Value, json};

use crate::backend::SharedBackend;
use crate::inbox::Inbox;

/// How long an injection waits for the menu chord to be released.
const CHORD_WAIT: Duration = Duration::from_millis(600);

/// Where the answer of a plugin's host call goes.
#[derive(Debug, Clone)]
pub struct Reply {
    pub plugin: HostPluginId,
    pub call_id: Option<Id>,
}

/// Notepad on `file`: the way to show a file when no program is set for its type.
fn notepad(file: &str) -> RunAction {
    RunAction {
        exe: "notepad.exe".to_owned(),
        args: vec![file.to_owned()],
        cwd: None,
        env: std::collections::BTreeMap::new(),
        window: None,
        elevate: false,
        if_running: None,
        wait: false,
        detach: true,
        shell: None,
        stdout: None,
    }
}

pub enum Job {
    Run(RunAction),
    Open(String),
    /// A file for the user to read or edit: the default program for its type, and Notepad when
    /// none is set (opening fails).
    OpenFile(String),
    Inject(InjectRequest),
    /// The selection for the core (a slot action that needs it).
    ReadSelection(RequestId),
    /// `host.selection.get`.
    PluginSelection(Reply),
    PluginClipboardGet(Reply),
    PluginClipboardSet(Reply, String),
    /// `host.paste`.
    PluginPaste(Reply, String),
    /// The clipboard text for the core (the typing field pastes it).
    ReadClipboard(RequestId),
    /// Copy from the typing field.
    WriteClipboard(String),
}

struct Ctx {
    backend: SharedBackend,
    host: Arc<Host>,
    inbox: Inbox,
    clock: Arc<dyn Clock>,
}

pub struct Workers {
    tx: Option<xb::Sender<(Job, Option<Origin>)>>,
    joins: Vec<JoinHandle<()>>,
}

impl Workers {
    pub fn start(
        backend: SharedBackend,
        host: Arc<Host>,
        inbox: Inbox,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let (tx, rx) = xb::unbounded::<(Job, Option<Origin>)>();
        let ctx = Arc::new(Ctx {
            backend,
            host,
            inbox,
            clock,
        });
        let joins = (0..2)
            .filter_map(|i| {
                let rx = rx.clone();
                let ctx = Arc::clone(&ctx);
                thread::Builder::new()
                    .name(format!("haven-worker-{i}"))
                    .spawn(move || {
                        while let Ok((job, origin)) = rx.recv() {
                            let c = Arc::clone(&ctx);
                            if catch_unwind(AssertUnwindSafe(|| c.run(job, origin.as_ref()))).is_err() {
                                ctx.fail(Component::Launcher, "worker_panic", "a worker job panicked", None);
                            }
                        }
                    })
                    .ok()
            })
            .collect();
        Self { tx: Some(tx), joins }
    }

    pub fn submit(&self, job: Job) {
        self.submit_for(job, None);
    }

    /// A job started by a slot: if it fails, the failure says which slot it was.
    pub fn submit_for(&self, job: Job, origin: Option<Origin>) {
        if let Some(tx) = &self.tx {
            let _ = tx.send((job, origin));
        }
    }

    /// Stops accepting jobs and waits for the running ones.
    pub fn shutdown(&mut self) {
        self.tx = None;
        for j in self.joins.drain(..) {
            let _ = j.join();
        }
    }
}

impl Ctx {
    fn fail(&self, source: Component, kind: &str, detail: impl Into<String>, origin: Option<&Origin>) {
        let detail = detail.into();
        tracing::warn!(target: "effect", "{source:?} {kind}: {detail}");
        self.inbox.msg(Msg::Platform(PlatformEvent::Failed(Failure {
            source,
            kind: kind.to_owned(),
            detail,
            at: self.clock.now(),
            origin: origin.cloned(),
        })));
    }

    fn done(&self, source: Component, kind: &str, detail: &str) {
        self.inbox.msg(Msg::Platform(PlatformEvent::Done(Completion {
            source,
            kind: kind.to_owned(),
            detail: detail.to_owned(),
            at: self.clock.now(),
        })));
    }

    fn answer(&self, reply: &Reply, outcome: Result<Value, RpcError>) {
        if let Some(id) = &reply.call_id
            && let Err(e) = self.host.respond(&reply.plugin, id.clone(), outcome)
        {
            tracing::debug!(target: "plugin", "{}: answer not delivered: {e}", reply.plugin);
        }
    }

    fn wait_chord(&self) -> bool {
        let injector = self.backend.get().injector;
        let start = Instant::now();
        while !injector.chord_released() {
            if start.elapsed() > CHORD_WAIT {
                return false;
            }
            thread::sleep(Duration::from_millis(2));
        }
        true
    }

    fn inject(&self, what: &Inject) -> Result<(), String> {
        if !self.wait_chord() {
            return Err("the menu hotkey is still held, nothing was sent".to_owned());
        }
        self.backend
            .get()
            .injector
            .inject(what)
            .map_err(|e| e.to_string())
    }

    fn run(&self, job: Job, origin: Option<&Origin>) {
        let b = self.backend.get();
        match job {
            Job::Run(action) => match b.launcher.run(&action) {
                Ok(()) => self.done(Component::Launcher, "run", &action.exe),
                Err(e) => self.fail(Component::Launcher, "launch", format!("{}: {e}", action.exe), origin),
            },
            Job::Open(target) => match b.launcher.open(&target) {
                Ok(()) => self.done(Component::Launcher, "open", &target),
                Err(e) => self.fail(Component::Launcher, "open", format!("{target}: {e}"), origin),
            },
            Job::OpenFile(target) => match b.launcher.open(&target) {
                Ok(()) => self.done(Component::Launcher, "open", &target),
                Err(first) => match b.launcher.run(&notepad(&target)) {
                    Ok(()) => self.done(Component::Launcher, "open", &target),
                    Err(_) => self.fail(Component::Launcher, "open", format!("{target}: {first}"), origin),
                },
            },
            Job::Inject(req) => match self.inject(&req.payload) {
                Ok(()) => self.done(Component::Injector, "inject", ""),
                Err(e) => self.fail(Component::Injector, "inject", e, origin),
            },
            Job::ReadSelection(request) => {
                let result = b.selection.read().map_err(|e| e.to_string());
                self.inbox.msg(Msg::Selection(SelectionDone {
                    request,
                    result,
                    at: self.clock.now(),
                }));
            }
            Job::ReadClipboard(request) => {
                let result = b.clipboard.get().map_err(|e| e.to_string());
                self.inbox.msg(Msg::Clipboard(ClipboardDone {
                    request,
                    result,
                    at: self.clock.now(),
                }));
            }
            Job::WriteClipboard(text) => match b.clipboard.set(&text) {
                Ok(()) => self.done(Component::Selection, "clipboard", ""),
                Err(e) => self.fail(Component::Selection, "clipboard", e.to_string(), origin),
            },
            Job::PluginSelection(reply) => {
                let outcome = match b.selection.read() {
                    Ok(t) if t.is_empty() => Ok(json!({ "text": null })),
                    Ok(t) => Ok(json!({ "text": t })),
                    Err(e) => Err(RpcError::internal(format!("cannot read the selection: {e}"))),
                };
                self.answer(&reply, outcome);
            }
            Job::PluginClipboardGet(reply) => {
                let outcome = match b.clipboard.get() {
                    Ok(t) => Ok(json!({ "text": t })),
                    Err(e) => Err(RpcError::internal(format!("clipboard: {e}"))),
                };
                self.answer(&reply, outcome);
            }
            Job::PluginClipboardSet(reply, text) => {
                let outcome = match b.clipboard.set(&text) {
                    Ok(()) => Ok(json!({ "ok": true })),
                    Err(e) => Err(RpcError::internal(format!("clipboard: {e}"))),
                };
                self.answer(&reply, outcome);
            }
            Job::PluginPaste(reply, text) => {
                let outcome = match self.inject(&Inject::Text(text)) {
                    Ok(()) => Ok(json!({ "ok": true })),
                    Err(e) => Err(RpcError::internal(e)),
                };
                self.answer(&reply, outcome);
            }
        }
    }
}

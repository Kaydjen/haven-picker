//! The worker pool (two threads): everything that may block on the OS leaves the owner thread
//! through here: launching, opening, injecting, reading the selection, the clipboard. A program
//! that is waited for gets a thread of its own, so it never holds up the others.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel as xb;
use haven_api::{
    Clock, Completion, Component, Failure, Inject, InjectRequest, Origin, PlatformEvent,
    RequestId, RunAction,
};
use haven_core::{ClipboardDone, Msg, RunEnded, SelectionDone, WaitedRun};
use haven_host::Host;
use haven_protocol::rpc::{Id, RpcError};
use haven_protocol::PluginId as HostPluginId;
use serde_json::{Value, json};

use crate::backend::SharedBackend;
use crate::editor;
use crate::inbox::Inbox;
use crate::pause::SendGate;

/// How long an injection waits for the menu chord to be released.
const CHORD_WAIT: Duration = Duration::from_millis(600);

/// How long the window a chain is for may take to come back to the front, after a program that
/// was in front of it has ended.
const FRONT_WAIT: Duration = Duration::from_millis(500);

/// Where the answer of a plugin's host call goes.
#[derive(Debug, Clone)]
pub struct Reply {
    pub plugin: HostPluginId,
    pub call_id: Option<Id>,
}

pub enum Job {
    Run(RunAction),
    /// A step of a chain that waits for the program to end.
    RunAndWait(WaitedRun),
    Open(String),
    /// A file for the user to read or edit: the default program for its type, and an editor
    /// when none is set (opening fails).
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
    gate: SendGate,
}

pub struct Workers {
    tx: Option<xb::Sender<(Job, Option<Origin>)>>,
    joins: Vec<JoinHandle<()>>,
    ctx: Arc<Ctx>,
}

impl Workers {
    pub fn start(
        backend: SharedBackend,
        host: Arc<Host>,
        inbox: Inbox,
        clock: Arc<dyn Clock>,
        gate: SendGate,
    ) -> Self {
        let (tx, rx) = xb::unbounded::<(Job, Option<Origin>)>();
        let ctx = Arc::new(Ctx {
            backend,
            host,
            inbox,
            clock,
            gate,
        });
        let joins = (0..2)
            .filter_map(|i| {
                let rx = rx.clone();
                let ctx = Arc::clone(&ctx);
                thread::Builder::new()
                    .name(format!("haven-worker-{i}"))
                    .spawn(move || {
                        while let Ok((job, origin)) = rx.recv() {
                            ctx.run_caught(job, origin.as_ref());
                        }
                    })
                    .ok()
            })
            .collect();
        Self {
            tx: Some(tx),
            joins,
            ctx,
        }
    }

    pub fn submit(&self, job: Job) {
        self.submit_for(job, None);
    }

    /// A job started by a slot: if it fails, the failure says which slot it was.
    pub fn submit_for(&self, job: Job, origin: Option<Origin>) {
        let Some(tx) = &self.tx else { return };
        match job {
            Job::Run(ref a) | Job::RunAndWait(WaitedRun { action: ref a, .. }) if a.is_waited_for() => {
                let ctx = Arc::clone(&self.ctx);
                let own = thread::Builder::new()
                    .name("haven-wait".into())
                    .spawn(move || ctx.run_caught(job, origin.as_ref()));
                if let Err(e) = own {
                    self.ctx.fail(Component::Launcher, "launch", format!("no thread: {e}"), None);
                }
            }
            job => {
                let _ = tx.send((job, origin));
            }
        }
    }

    /// Stops accepting jobs and waits for the running ones, but not for programs to end.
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

    /// Waits until `target` is in front again, but not longer than `FRONT_WAIT`.
    fn wait_front(&self, target: Option<u64>) {
        let Some(target) = target.filter(|t| *t != 0) else {
            return;
        };
        let front = self.backend.get().foreground;
        let start = Instant::now();
        while front.current().is_none_or(|f| f.window != target) && start.elapsed() < FRONT_WAIT {
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn inject(&self, what: &Inject) -> Result<(), String> {
        if !self.wait_chord() {
            return Err("the menu hotkey is still held, nothing was sent".to_owned());
        }
        if let Some(refusal) = self.gate.refusal() {
            return Err(refusal);
        }
        self.backend
            .get()
            .injector
            .inject(what)
            .map_err(|e| e.to_string())
    }

    /// The selection of the front program. Reading it can send keys (Ctrl+C), so a pause
    /// refuses it like any other sending.
    fn read_selection(&self) -> Result<String, String> {
        // the adapter waits for the chord too; asking the gate after it leaves no gap
        let _ = self.wait_chord();
        if let Some(refusal) = self.gate.refusal() {
            return Err(refusal);
        }
        self.backend
            .get()
            .selection
            .read()
            .map_err(|e| e.to_string())
    }

    fn run_caught(&self, job: Job, origin: Option<&Origin>) {
        if catch_unwind(AssertUnwindSafe(|| self.run(job, origin))).is_err() {
            self.fail(Component::Launcher, "worker_panic", "a worker job panicked", None);
        }
    }

    /// Starts a program (and follows it to its end when it is waited for); `false` = it did
    /// not start.
    fn launch(&self, action: &RunAction, origin: Option<&Origin>) -> bool {
        match self.backend.get().launcher.run(action) {
            Ok(()) => {
                self.done(Component::Launcher, "run", &action.exe);
                true
            }
            Err(e) => {
                let detail = format!("{}: {e}", action.exe);
                self.fail(Component::Launcher, "launch", detail, origin);
                false
            }
        }
    }

    fn run(&self, job: Job, origin: Option<&Origin>) {
        let b = self.backend.get();
        match job {
            Job::Run(action) => {
                self.launch(&action, origin);
            }
            Job::RunAndWait(WaitedRun {
                action,
                request,
                target,
            }) => {
                let started = self.launch(&action, origin);
                if started {
                    self.wait_front(target);
                }
                self.inbox.msg(Msg::RunEnded(RunEnded {
                    request,
                    started,
                    at: self.clock.now(),
                }));
            }
            Job::Open(target) => match b.launcher.open(&target) {
                Ok(()) => self.done(Component::Launcher, "open", &target),
                Err(e) => self.fail(Component::Launcher, "open", format!("{target}: {e}"), origin),
            },
            Job::OpenFile(target) => match b.launcher.open(&target) {
                Ok(()) => self.done(Component::Launcher, "open", &target),
                Err(first) => {
                    let exists = |name: &str| b.finder.exists(name);
                    let editor = editor::instead_of_default(cfg!(windows), &target, exists);
                    match editor.map(|action| b.launcher.run(&action)) {
                        Some(Ok(())) => self.done(Component::Launcher, "open", &target),
                        _ => self.fail(Component::Launcher, "open", format!("{target}: {first}"), origin),
                    }
                }
            },
            Job::Inject(req) => match self.inject(&req.payload) {
                Ok(()) => self.done(Component::Injector, "inject", ""),
                Err(e) => self.fail(Component::Injector, "inject", e, origin),
            },
            Job::ReadSelection(request) => {
                let result = self.read_selection();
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
                let outcome = match self.read_selection() {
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use haven_api::SelectionReader;
    use haven_testkit::{Call, FakePlatform};

    use super::*;
    use crate::backend::Backend;
    use crate::pause::Pause;

    struct Reads(Arc<AtomicU32>);

    impl SelectionReader for Reads {
        fn read(&self) -> haven_api::PlatformResult<String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok("picked".to_owned())
        }
    }

    fn backend(f: &FakePlatform, reads: &Arc<AtomicU32>) -> Backend {
        Backend {
            info: Arc::new(f.clone()),
            hotkeys: Arc::new(f.clone()),
            keys: Arc::new(f.clone()),
            mouse: Arc::new(f.clone()),
            pointer: Arc::new(f.clone()),
            overlay: Arc::new(f.clone()),
            pinned: Arc::new(f.clone()),
            displays: Arc::new(f.clone()),
            foreground: Arc::new(f.clone()),
            selection: Arc::new(Reads(Arc::clone(reads))),
            injector: Arc::new(f.clone()),
            launcher: Arc::new(f.clone()),
            tray: Arc::new(f.clone()),
            env: Arc::new(f.clone()),
            clipboard: Arc::new(f.clone()),
            cursor: Arc::new(f.clone()),
            finder: Arc::new(f.clone()),
            vsync: Arc::new(|| {}),
            set_raw_factor: Arc::new(|_| {}),
            set_hook_suspended: Arc::new(|_| {}),
            refresh_hotkey_hook: Arc::new(|| {}),
            system_animations: || true,
            fonts_dir: haven_ui::system_fonts_dir(),
            rebuild: None,
        }
    }

    /// Runs a plugin's paste, a plugin's selection read and an injection; returns how many
    /// were sent and how often the selection was read.
    fn send_everything(pause: Pause) -> (usize, u32) {
        let fake = FakePlatform::windows_like();
        let reads = Arc::new(AtomicU32::new(0));
        let gate = SendGate::default();
        gate.set(pause);
        let (inbox, _rx) = Inbox::channel();
        let mut workers = Workers::start(
            SharedBackend::new(backend(&fake, &reads)),
            Arc::new(Host::new(|_, _| {}).unwrap()),
            inbox,
            backend(&fake, &reads).info.clock(),
            gate,
        );
        let reply = || Reply {
            plugin: HostPluginId::new("demo"),
            call_id: None,
        };
        workers.submit(Job::PluginPaste(reply(), "hello".to_owned()));
        workers.submit(Job::PluginSelection(reply()));
        workers.submit(Job::Inject(InjectRequest {
            request: RequestId(1),
            payload: Inject::Text("hello".to_owned()),
        }));
        workers.shutdown();
        let sent = fake.count(|c| matches!(c, Call::Inject(..)));
        (sent, reads.load(Ordering::SeqCst))
    }

    #[test]
    fn a_pause_refuses_a_plugins_paste_and_selection() {
        assert_eq!(send_everything(Pause::default()), (2, 1));
        let recorder = Pause {
            recorder: true,
            ..Pause::default()
        };
        assert_eq!(send_everything(recorder), (2, 1));
        for pause in [
            Pause {
                hand: true,
                ..Pause::default()
            },
            Pause {
                fullscreen: true,
                ..Pause::default()
            },
        ] {
            assert_eq!(send_everything(pause), (0, 0), "{pause:?}");
        }
    }
}

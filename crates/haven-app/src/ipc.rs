//! Line-JSON protocol on the local socket (named pipe on Windows): one request line, one
//! response line per connection.

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use interprocess::local_socket::{
    GenericNamespaced, ListenerOptions, Stream, ToNsName, prelude::*,
};
#[cfg(windows)]
use interprocess::os::windows::local_socket::ListenerOptionsExt;
use serde::{Deserialize, Serialize};

use crate::inbox::{Inbound, Inbox};
use crate::error::AppError;
use crate::instance::InstanceId;

const MAX_REQUEST_BYTES: u64 = 64 * 1024;
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Open { menu: String },
    Close,
    State,
    Reload,
    Quit,
    /// Start a plugin that stopped or failed once more.
    RestartPlugin {
        plugin: String,
    },
    /// Take no hotkeys for `seconds`, so that a window can record one; asking again renews the
    /// pause, 0 ends it.
    PauseHotkeys {
        seconds: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl Response {
    pub fn ok(data: serde_json::Value) -> Self {
        Self {
            ok: true,
            error: None,
            data: Some(data),
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(message.into()),
            data: None,
        }
    }
}

fn socket_name(id: &InstanceId) -> std::io::Result<interprocess::local_socket::Name<'_>> {
    id.pipe_name().to_ns_name::<GenericNamespaced>()
}

/// Send one request to the running instance and wait for its answer.
pub fn send(id: &InstanceId, request: &Request) -> Result<Response, AppError> {
    let name = socket_name(id).map_err(|e| AppError::Ipc(e.to_string()))?;
    let stream = Stream::connect(name).map_err(|e| AppError::NotRunning(e.to_string()))?;
    let line = serde_json::to_string(request).map_err(|e| AppError::Ipc(e.to_string()))?;

    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = (|| -> std::io::Result<String> {
            let mut writer = &stream;
            writer.write_all(line.as_bytes())?;
            writer.write_all(b"\n")?;
            writer.flush()?;
            let mut answer = String::new();
            BufReader::new(&stream).read_line(&mut answer)?;
            Ok(answer)
        })();
        let _ = tx.send(result);
    });
    let answer = rx
        .recv_timeout(REPLY_TIMEOUT)
        .map_err(|_| AppError::Ipc("no answer from the running instance".into()))?
        .map_err(|e| AppError::Ipc(e.to_string()))?;
    serde_json::from_str(answer.trim()).map_err(|e| AppError::Ipc(format!("bad answer: {e}")))
}

/// Accepts connections and forwards each request to the runtime loop.
pub struct IpcServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    id: InstanceId,
}

impl IpcServer {
    pub fn start(id: &InstanceId, events: Inbox) -> Result<Self, AppError> {
        let name = socket_name(id).map_err(|source| AppError::Listen {
            name: id.pipe_name().into(),
            source,
        })?;
        let options = ListenerOptions::new().name(name);
        // Only the current user may talk to the instance.
        #[cfg(windows)]
        let options = options.security_descriptor(
            haven_platform_win::pipe_security_descriptor().map_err(|source| AppError::Listen {
                name: id.pipe_name().into(),
                source,
            })?,
        );
        let listener = options
            .create_sync()
            .map_err(|source| AppError::Listen {
                name: id.pipe_name().into(),
                source,
            })?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("ipc-accept".into())
            .spawn(move || {
                loop {
                    let conn = listener.accept();
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    match conn {
                        Ok(stream) => {
                            let events = events.clone();
                            let _ = thread::Builder::new()
                                .name("ipc-conn".into())
                                .spawn(move || handle(stream, &events));
                        }
                        Err(e) => {
                            tracing::warn!("ipc accept failed: {e}");
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
            })
            .map_err(|source| AppError::Listen {
                name: id.pipe_name().into(),
                source,
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
            id: id.clone(),
        })
    }

    /// Stop accepting and wait for the accept thread.
    pub fn shutdown(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocked `accept` with a throw-away connection.
        if let Ok(name) = socket_name(&self.id) {
            let _ = Stream::connect(name);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn handle(stream: Stream, events: &Inbox) {
    let mut line = String::new();
    let read = BufReader::new((&stream).take(MAX_REQUEST_BYTES)).read_line(&mut line);
    let response = match read {
        Ok(0) => return,
        Ok(_) => match serde_json::from_str::<Request>(line.trim()) {
            Ok(request) => dispatch(request, events),
            Err(e) => Response::err(format!("bad request: {e}")),
        },
        Err(e) => Response::err(format!("cannot read request: {e}")),
    };
    if let Ok(mut text) = serde_json::to_string(&response) {
        text.push('\n');
        let mut writer = &stream;
        let _ = writer
            .write_all(text.as_bytes())
            .and_then(|()| writer.flush());
    }
}

fn dispatch(request: Request, events: &Inbox) -> Response {
    let (reply, wait) = mpsc::channel();
    events.post(Inbound::Cli { request, reply });
    wait.recv_timeout(REPLY_TIMEOUT)
        .unwrap_or_else(|_| Response::err("the running instance did not answer"))
}

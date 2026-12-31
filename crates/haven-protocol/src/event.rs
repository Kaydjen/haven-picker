//! What the plugin host tells the core. Facts only: restart backoff, crash counting and the
//! plugin state machine belong to the core's supervisor.

use std::fmt;
use std::sync::Arc;

use serde_json::Value;

use crate::host_api::HostRequest;
use crate::methods::SearchItem;
use crate::reserved::UiContent;
use crate::rpc::{Id, RpcError};

/// Stable id of a plugin (the `id` of its manifest). Cheap to clone.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PluginId(pub Arc<str>);

impl PluginId {
    pub fn new(id: &str) -> Self {
        Self(Arc::from(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for PluginId {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

/// What a host request was, so the core can correlate without its own table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestKind {
    Initialize,
    Invoke,
    Search { search_id: u64 },
    Shutdown,
}

/// Why the host killed a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillReason {
    /// `action.invoke` got no answer within its deadline and ignored the cancel.
    InvokeDeadline,
    /// `initialize` got no answer in time.
    InitializeDeadline,
    /// Non-JSON, a line over the cap, or a malformed message.
    ProtocolError,
    /// The `initialize` answer was unusable (protocol version mismatch or bad shape).
    InitializeFailed,
    /// stdout closed while the process kept running.
    StdoutClosed,
    /// `shutdown` -> `exit` did not end the process within the grace.
    QuitTimeout,
    /// The core asked (`Host::kill`).
    Requested,
}

/// How a process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitCause {
    /// It ended after a polite quit (`shutdown` -> `exit`).
    Requested,
    /// It ended on its own: a crash or a voluntary exit.
    Unexpected,
    /// The host killed it.
    Killed(KillReason),
}

/// Why a request failed.
#[derive(Debug, Clone, PartialEq)]
pub enum HostError {
    /// The plugin answered with a JSON-RPC error.
    Rpc(RpcError),
    /// No answer within the deadline (`invoke`, `search`, `shutdown`).
    Deadline { after_ms: u64 },
    /// `initialize` was not answered in time. At first start this is not counted as a crash.
    InitializeTimeout { after_ms: u64, first_start: bool },
    /// The plugin speaks another protocol version.
    VersionMismatch { plugin: u32, host: u32 },
    /// The `initialize` answer was malformed.
    InitializeFailed(String),
    /// The process ended while the request was pending ("plugin restarted").
    PluginGone,
    /// Writing to the plugin failed.
    Write(String),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HostError::Rpc(e) => write!(f, "plugin error: {e}"),
            HostError::Deadline { after_ms } => write!(f, "no answer within {after_ms} ms"),
            HostError::InitializeTimeout { after_ms, .. } => {
                write!(f, "initialize not answered within {after_ms} ms")
            }
            HostError::VersionMismatch { plugin, host } => {
                write!(f, "protocol version mismatch (plugin {plugin}, host {host})")
            }
            HostError::InitializeFailed(s) => write!(f, "initialize failed: {s}"),
            HostError::PluginGone => f.write_str("plugin restarted"),
            HostError::Write(s) => write!(f, "write failed: {s}"),
        }
    }
}

impl std::error::Error for HostError {}

/// An event of one plugin process. Delivered as `(PluginId, HostEvent)`. Per process the order
/// is: `Ready` or an initialize `Error`, then any number of other events, then exactly one
/// `Exited` (after which no event of that process follows).
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    /// `initialize` succeeded; the plugin may be used.
    Ready {
        name: String,
        /// Offered features (`search`, `actions`).
        capabilities: Vec<String>,
        /// Reserved, as sent by the plugin.
        subscriptions: Vec<String>,
        /// Reserved, as sent by the plugin.
        surfaces: Vec<String>,
        /// Milliseconds from spawn to the `initialize` answer.
        startup_ms: u64,
    },
    /// The process is gone. Always the last event of a process.
    Exited { code: Option<i32>, cause: ExitCause },
    /// A request got its answer. Search answers arrive as [`HostEvent::SearchItems`] instead.
    Response { request: u64, kind: RequestKind, result: Value },
    /// A request failed. `request` is the handle `Host::invoke`/`search`/`spawn` returned.
    Error { request: u64, kind: RequestKind, error: HostError },
    /// An action that had missed its deadline or was cancelled answered within the grace. The
    /// answer itself is dropped; the plugin lives on.
    LateAnswer { request: u64 },
    /// A streamed batch of search rows; `done` is true on the final (empty) event of a search.
    /// Rows of cancelled or timed-out searches are never delivered.
    SearchItems { search_id: u64, items: Vec<SearchItem>, done: bool },
    /// A capability-checked host API call from the plugin. Answer with `Host::respond` using
    /// `call_id` (`None` means it was a notification: no answer wanted).
    HostCall { call_id: Option<Id>, call: HostRequest },
    /// `ui.update` for the `hub` surface, from a plugin that holds the `hub` capability.
    HubUpdate { content: Box<UiContent> },
    /// The plugin broke the protocol; the host kills it, `Exited` follows.
    ProtocolError { detail: String },
}

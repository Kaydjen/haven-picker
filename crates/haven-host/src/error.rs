//! Errors of the host API (calls that fail synchronously). Failures of requests that were sent
//! arrive later as `HostEvent::Error`.

use std::io;
use std::path::PathBuf;

use haven_protocol::PluginId;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot create the process job: {0}")]
    Job(#[source] io::Error),
    #[error("cannot start `{exe}`: {source}")]
    Spawn {
        exe: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("plugin `{0}` is already running")]
    AlreadyRunning(PluginId),
    #[error("plugin `{0}` is not running")]
    NotRunning(PluginId),
    #[error("plugin `{0}` has not finished its handshake")]
    NotReady(PluginId),
    #[error("plugin `{0}` takes no more messages: {1}")]
    Write(PluginId, String),
    #[error("plugin `{0}` has no process to start: {1}")]
    NoCommand(String, String),
}

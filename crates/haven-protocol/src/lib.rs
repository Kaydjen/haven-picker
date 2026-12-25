//! Wire types shared with plugin processes: JSON-RPC 2.0 messages (one JSON object per line),
//! the method catalogue with typed parameters, the `plugin.toml` manifest and the events the
//! plugin host reports to the core.
//!
//! This crate knows nothing about processes or the rest of haven: actions travel as
//! `serde_json::Value` and are parsed into `ActionSpec` by whoever needs them.

pub mod event;
pub mod host_api;
pub mod manifest;
pub mod methods;
pub mod reserved;
pub mod rpc;

pub use event::{ExitCause, HostError, HostEvent, KillReason, PluginId, RequestKind};
pub use host_api::{
    CardButton, Capability, HostRequest, LogLevel, MenuItem, ToastKind, parse_host_request,
};
pub use manifest::{
    DeadlineOverrides, Manifest, ManifestAction, PluginKind, RpcSection, SearchSection,
    SettingSpec, SettingType,
};
pub use methods::{
    ActionInvokeParams, InitializeParams, InitializeResult, InvokeContext, SearchDone,
    SearchItem, SearchQueryParams, SearchResultParams,
};
pub use reserved::{
    HubInput, ImageRef, Surface, UiContent, UiInput, UiInputParams, UiInputResult, UiUpdate,
};
pub use rpc::{Id, Message, Notification, ParseError, Request, Response, RpcError};

/// Version of the wire protocol spoken by this build (`initialize` handshake guard).
pub const PROTOCOL_VERSION: u32 = 0;

/// Longest accepted line in either direction, in bytes (without the newline).
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

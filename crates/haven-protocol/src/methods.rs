//! Method names and typed parameters of the core <-> plugin conversation (protocol v0).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::host_api::Capability;
use crate::rpc::Id;

/// Method names.
pub mod method {
    // core -> plugin
    pub const INITIALIZE: &str = "initialize";
    pub const INITIALIZED: &str = "initialized";
    pub const ACTION_INVOKE: &str = "action.invoke";
    pub const SEARCH_QUERY: &str = "search.query";
    pub const CANCEL: &str = "$/cancelRequest";
    pub const SETTINGS_CHANGED: &str = "settings.changed";
    pub const SHUTDOWN: &str = "shutdown";
    pub const EXIT: &str = "exit";
    // plugin -> core
    pub const SEARCH_RESULT: &str = "search.result";
    pub const HOST_TOAST: &str = "host.toast";
    pub const HOST_OPEN: &str = "host.open";
    pub const HOST_CLIPBOARD_GET: &str = "host.clipboard.get";
    pub const HOST_CLIPBOARD_SET: &str = "host.clipboard.set";
    pub const HOST_SELECTION_GET: &str = "host.selection.get";
    pub const HOST_PASTE: &str = "host.paste";
    pub const HOST_PERFORM: &str = "host.perform";
    pub const HOST_MENU_SHOW: &str = "host.menu.show";
    pub const HOST_CARD_SHOW: &str = "host.card.show";
    pub const HOST_LOG: &str = "host.log";
    // the `hub` surface (other surfaces are answered "not supported")
    pub const UI_UPDATE: &str = "ui.update";
    pub const UI_INPUT: &str = "ui.input";
    pub const MENU_OPENED: &str = "menu.opened";
    pub const MENU_CLOSED: &str = "menu.closed";
}

/// Capability names a plugin reports in `initialize` (what it offers, not what it may call).
pub mod feature {
    pub const SEARCH: &str = "search";
    pub const ACTIONS: &str = "actions";
}

/// `initialize` request parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitializeParams {
    pub protocol_version: u32,
    pub host_version: String,
    pub locale: String,
    pub plugin_dir: String,
    /// The plugin's section of `config.toml` as a JSON object.
    #[serde(default)]
    pub settings: Value,
    /// Host API capabilities the plugin may use.
    #[serde(default)]
    pub capabilities_granted: Vec<Capability>,
}

/// `initialize` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitializeResult {
    pub protocol_version: u32,
    pub name: String,
    /// Offered features, see [`feature`].
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// RESERVED: event names the plugin wants (`slot.hover`, ...). Unused in v0.
    #[serde(default)]
    pub subscriptions: Vec<String>,
    /// Surfaces the plugin draws on; only `hub` is used (its capability is in the manifest).
    #[serde(default)]
    pub surfaces: Vec<String>,
}

/// Where the action was started from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InvokeContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Title or process name of the window that was in the foreground before the menu opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
}

/// `action.invoke` request parameters. The response (any JSON value, conventionally
/// `{"ok": true}`) means "accepted"; long work continues on the plugin's side.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionInvokeParams {
    pub action: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub context: InvokeContext,
}

/// `search.query` request parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchQueryParams {
    pub search_id: u64,
    pub query: String,
    pub limit: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// One search row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchItem {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub score: f64,
    /// An `ActionSpec` as JSON.
    pub action: Value,
    /// Optional `ActionSpec`s for the variants `"admin"` and `"folder"` (Ctrl+Shift+Enter and
    /// Shift+Enter on the row). Missing ones fall back to the host's own rule.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, Value>,
    /// Draw a small "new" mark on the row (for example a program installed recently).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new: bool,
    /// A slow part of the row is still on its way; `subtitle` is the fallback text, shown if
    /// it never comes. An item with the same `id` in a later batch of the search replaces
    /// the row in place.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loading: bool,
    /// Optional text copied by Ctrl+C when the search field has no text selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_text: Option<String>,
    /// Optional text filled into the active search field on click or Ctrl+Enter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill_text: Option<String>,
}

/// `search.result` notification parameters (a streamed batch).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResultParams {
    pub search_id: u64,
    pub items: Vec<SearchItem>,
}

/// Result of `search.query` once the plugin has sent everything.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchDone {
    pub search_id: u64,
    pub done: bool,
}

/// `$/cancelRequest` notification parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CancelParams {
    pub id: Id,
}

/// `settings.changed` notification parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsChangedParams {
    pub values: Value,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn round<T: Serialize + for<'a> Deserialize<'a> + PartialEq + std::fmt::Debug>(v: &T) {
        let s = serde_json::to_string(v).expect("ser");
        let back: T = serde_json::from_str(&s).expect("de");
        assert_eq!(&back, v);
    }

    #[test]
    fn initialize_round_trip() {
        round(&InitializeParams {
            protocol_version: 0,
            host_version: "0.1.0".into(),
            locale: "en".into(),
            plugin_dir: "C:/p".into(),
            settings: json!({"greeting": "hi"}),
            capabilities_granted: vec![Capability::Toast, Capability::Card],
        });
        round(&InitializeResult {
            protocol_version: 0,
            name: "demo".into(),
            capabilities: vec![feature::SEARCH.into(), feature::ACTIONS.into()],
            subscriptions: vec![],
            surfaces: vec![],
        });
    }

    #[test]
    fn initialize_result_tolerates_missing_reserved_parts() {
        let r: InitializeResult =
            serde_json::from_value(json!({"protocol_version": 0, "name": "x"})).expect("de");
        assert!(r.capabilities.is_empty() && r.subscriptions.is_empty());
    }

    #[test]
    fn invoke_and_search_round_trip() {
        round(&ActionInvokeParams {
            action: "echo".into(),
            params: json!({"a": [1, 2]}),
            context: InvokeContext {
                selection: Some("sel".into()),
                query: None,
                cwd: Some("C:/".into()),
                foreground: Some("notepad".into()),
            },
        });
        round(&SearchQueryParams { search_id: 3, query: "q".into(), limit: 20, scope: None });
        round(&SearchResultParams {
            search_id: 3,
            items: vec![SearchItem {
                id: "1".into(),
                title: "t".into(),
                subtitle: Some("s".into()),
                icon: None,
                score: 0.5,
                action: json!({"type": "open", "target": "x"}),
                actions: BTreeMap::from([("folder".to_owned(), json!({"type": "open", "target": "y"}))]),
                new: true,
                copy_text: Some("42".into()),
                fill_text: Some("42".into()),
                loading: true,
            }],
        });
        round(&SearchDone { search_id: 3, done: true });
        round(&CancelParams { id: Id::Num(4) });
    }
}

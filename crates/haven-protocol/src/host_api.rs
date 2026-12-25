//! Host API: requests a plugin sends to the core (`host.*`), gated by capabilities that the
//! manifest asks for and the core grants in `initialize`.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::methods::method;
use crate::rpc::RpcError;

/// One grantable group of host API calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Toast,
    Open,
    /// `host.clipboard.get` and `host.clipboard.set`.
    Clipboard,
    Selection,
    Paste,
    /// `host.perform`: run any action spec.
    Perform,
    Menu,
    Card,
    Log,
    /// `ui.update` for the `hub` surface (the centre of the wheel).
    Hub,
}

impl Capability {
    pub const ALL: [Capability; 10] = [
        Capability::Toast,
        Capability::Open,
        Capability::Clipboard,
        Capability::Selection,
        Capability::Paste,
        Capability::Perform,
        Capability::Menu,
        Capability::Card,
        Capability::Log,
        Capability::Hub,
    ];
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastKind {
    #[default]
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

/// A button of `host.card.show` (at most 3 per card).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardButton {
    pub id: String,
    pub label: String,
}

/// A row of `host.menu.show`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MenuItem {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Optional `ActionSpec` as JSON, run by the core when the row is chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Value>,
}

/// A typed host API request. Expected replies (the core answers with `Host::respond`):
///
/// | request | result value |
/// |---|---|
/// | `ClipboardGet`, `SelectionGet` | `{"text": string or null}` |
/// | `CardShow` | `{"clicked": button id or null}` |
/// | `MenuShow` | `{"selected": item id or null}` |
/// | every other | `{"ok": true}` |
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
pub enum HostRequest {
    Toast { text: String, kind: ToastKind },
    Open { target: String },
    ClipboardGet,
    ClipboardSet { text: String },
    SelectionGet,
    Paste { text: String },
    /// `action` is an `ActionSpec` as JSON.
    Perform { action: Value },
    MenuShow { items: Vec<MenuItem> },
    CardShow { title: String, body: String, buttons: Vec<CardButton> },
    Log { level: LogLevel, message: String },
}

/// Most buttons a card may have.
pub const MAX_CARD_BUTTONS: usize = 3;

impl HostRequest {
    pub fn capability(&self) -> Capability {
        match self {
            HostRequest::Toast { .. } => Capability::Toast,
            HostRequest::Open { .. } => Capability::Open,
            HostRequest::ClipboardGet | HostRequest::ClipboardSet { .. } => Capability::Clipboard,
            HostRequest::SelectionGet => Capability::Selection,
            HostRequest::Paste { .. } => Capability::Paste,
            HostRequest::Perform { .. } => Capability::Perform,
            HostRequest::MenuShow { .. } => Capability::Menu,
            HostRequest::CardShow { .. } => Capability::Card,
            HostRequest::Log { .. } => Capability::Log,
        }
    }

    pub fn method(&self) -> &'static str {
        match self {
            HostRequest::Toast { .. } => method::HOST_TOAST,
            HostRequest::Open { .. } => method::HOST_OPEN,
            HostRequest::ClipboardGet => method::HOST_CLIPBOARD_GET,
            HostRequest::ClipboardSet { .. } => method::HOST_CLIPBOARD_SET,
            HostRequest::SelectionGet => method::HOST_SELECTION_GET,
            HostRequest::Paste { .. } => method::HOST_PASTE,
            HostRequest::Perform { .. } => method::HOST_PERFORM,
            HostRequest::MenuShow { .. } => method::HOST_MENU_SHOW,
            HostRequest::CardShow { .. } => method::HOST_CARD_SHOW,
            HostRequest::Log { .. } => method::HOST_LOG,
        }
    }

    /// The `params` member as sent on the wire.
    pub fn params(&self) -> Value {
        match self {
            HostRequest::Toast { text, kind } => json!({"text": text, "kind": kind}),
            HostRequest::Open { target } => json!({"target": target}),
            HostRequest::ClipboardGet | HostRequest::SelectionGet => Value::Null,
            HostRequest::ClipboardSet { text } | HostRequest::Paste { text } => {
                json!({"text": text})
            }
            HostRequest::Perform { action } => json!({"action": action}),
            HostRequest::MenuShow { items } => json!({"items": items}),
            HostRequest::CardShow { title, body, buttons } => {
                json!({"title": title, "body": body, "buttons": buttons})
            }
            HostRequest::Log { level, message } => json!({"level": level, "message": message}),
        }
    }
}

fn take<T: for<'a> Deserialize<'a>>(params: &Value, key: &str) -> Result<T, RpcError> {
    let v = params.get(key).cloned().unwrap_or(Value::Null);
    serde_json::from_value(v).map_err(|e| RpcError::invalid_params(format!("{key}: {e}")))
}

/// Decodes a plugin -> core call. Unknown and reserved methods give `METHOD_NOT_FOUND`, bad
/// parameters `INVALID_PARAMS`; the host answers those itself.
pub fn parse_host_request(method_name: &str, params: &Value) -> Result<HostRequest, RpcError> {
    Ok(match method_name {
        method::HOST_TOAST => HostRequest::Toast {
            text: take(params, "text")?,
            kind: match params.get("kind") {
                None | Some(Value::Null) => ToastKind::Info,
                Some(_) => take(params, "kind")?,
            },
        },
        method::HOST_OPEN => HostRequest::Open { target: take(params, "target")? },
        method::HOST_CLIPBOARD_GET => HostRequest::ClipboardGet,
        method::HOST_CLIPBOARD_SET => HostRequest::ClipboardSet { text: take(params, "text")? },
        method::HOST_SELECTION_GET => HostRequest::SelectionGet,
        method::HOST_PASTE => HostRequest::Paste { text: take(params, "text")? },
        method::HOST_PERFORM => HostRequest::Perform { action: take(params, "action")? },
        method::HOST_MENU_SHOW => HostRequest::MenuShow { items: take(params, "items")? },
        method::HOST_CARD_SHOW => {
            let buttons: Vec<CardButton> = take(params, "buttons")?;
            if buttons.len() > MAX_CARD_BUTTONS {
                return Err(RpcError::invalid_params("a card has at most 3 buttons"));
            }
            HostRequest::CardShow {
                title: take(params, "title")?,
                body: take(params, "body")?,
                buttons,
            }
        }
        method::HOST_LOG => {
            HostRequest::Log { level: take(params, "level")?, message: take(params, "message")? }
        }
        method::UI_UPDATE | method::UI_INPUT => {
            return Err(RpcError::method_not_found(format!(
                "{method_name} is reserved and not supported in protocol v0"
            )));
        }
        other => return Err(RpcError::method_not_found(format!("unknown method {other}"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<HostRequest> {
        vec![
            HostRequest::Toast { text: "t".into(), kind: ToastKind::Warn },
            HostRequest::Open { target: "https://x".into() },
            HostRequest::ClipboardGet,
            HostRequest::ClipboardSet { text: "c".into() },
            HostRequest::SelectionGet,
            HostRequest::Paste { text: "p".into() },
            HostRequest::Perform { action: json!({"type": "open", "target": "x"}) },
            HostRequest::MenuShow {
                items: vec![MenuItem {
                    id: "a".into(),
                    label: "A".into(),
                    icon: None,
                    action: Some(json!({"type": "keys", "keys": "ctrl+c"})),
                }],
            },
            HostRequest::CardShow {
                title: "T".into(),
                body: "B".into(),
                buttons: vec![CardButton { id: "ok".into(), label: "OK".into() }],
            },
            HostRequest::Log { level: LogLevel::Info, message: "m".into() },
        ]
    }

    #[test]
    fn wire_round_trip_for_every_call() {
        for req in all() {
            let back = parse_host_request(req.method(), &req.params()).expect("parse");
            assert_eq!(back, req);
        }
    }

    #[test]
    fn serde_round_trip() {
        for req in all() {
            let s = serde_json::to_string(&req).expect("ser");
            assert_eq!(serde_json::from_str::<HostRequest>(&s).expect("de"), req);
        }
    }

    #[test]
    fn errors() {
        assert_eq!(
            parse_host_request("host.nope", &Value::Null).unwrap_err().code,
            crate::rpc::code::METHOD_NOT_FOUND
        );
        assert_eq!(
            parse_host_request(method::UI_UPDATE, &Value::Null).unwrap_err().code,
            crate::rpc::code::METHOD_NOT_FOUND
        );
        assert_eq!(
            parse_host_request(method::HOST_TOAST, &json!({"text": 5})).unwrap_err().code,
            crate::rpc::code::INVALID_PARAMS
        );
        let four = json!({"title": "t", "body": "b", "buttons": [
            {"id":"1","label":"1"},{"id":"2","label":"2"},{"id":"3","label":"3"},{"id":"4","label":"4"}]});
        assert!(parse_host_request(method::HOST_CARD_SHOW, &four).is_err());
    }

    #[test]
    fn capability_names_are_snake_case() {
        assert_eq!(serde_json::to_string(&Capability::Clipboard).expect("ser"), "\"clipboard\"");
    }
}

//! JSON-RPC 2.0 envelope: requests, notifications and responses, one object per line.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Standard and haven specific error codes.
pub mod code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    /// Unknown method, a capability that was not granted, or a reserved method.
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    /// The request was cancelled by `$/cancelRequest`.
    pub const REQUEST_CANCELLED: i64 = -32800;
}

/// Request id: number or string, as in JSON-RPC.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    Num(i64),
    Str(String),
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Id::Num(n) => write!(f, "{n}"),
            Id::Str(s) => f.write_str(s),
        }
    }
}

/// The `error` member of a failed response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), data: None }
    }

    pub fn method_not_found(message: impl Into<String>) -> Self {
        Self::new(code::METHOD_NOT_FOUND, message)
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(code::INVALID_PARAMS, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(code::INTERNAL_ERROR, message)
    }

    pub fn cancelled() -> Self {
        Self::new(code::REQUEST_CANCELLED, "cancelled")
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: Id,
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub id: Id,
    pub outcome: Result<Value, RpcError>,
}

/// One decoded line.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request(Request),
    Notification(Notification),
    Response(Response),
}

#[derive(Debug)]
pub enum ParseError {
    /// The line is not JSON.
    Json(serde_json::Error),
    /// JSON, but not an object.
    NotObject,
    /// `jsonrpc` is missing or not `"2.0"`.
    BadVersion,
    /// An object that is neither a request, a notification nor a response.
    BadShape(&'static str),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Json(e) => write!(f, "not JSON: {e}"),
            ParseError::NotObject => f.write_str("not a JSON object"),
            ParseError::BadVersion => f.write_str("missing or wrong \"jsonrpc\" member"),
            ParseError::BadShape(s) => write!(f, "bad message shape: {s}"),
        }
    }
}

impl std::error::Error for ParseError {}

impl Request {
    pub fn new(id: Id, method: impl Into<String>, params: Value) -> Self {
        Self { id, method: method.into(), params }
    }
}

impl Notification {
    pub fn new(method: impl Into<String>, params: Value) -> Self {
        Self { method: method.into(), params }
    }
}

impl Response {
    pub fn ok(id: Id, result: Value) -> Self {
        Self { id, outcome: Ok(result) }
    }

    pub fn err(id: Id, error: RpcError) -> Self {
        Self { id, outcome: Err(error) }
    }
}

impl Message {
    /// Decodes one line (without the trailing newline).
    pub fn parse(line: &str) -> Result<Message, ParseError> {
        let value: Value = serde_json::from_str(line).map_err(ParseError::Json)?;
        let Value::Object(mut obj) = value else {
            return Err(ParseError::NotObject);
        };
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err(ParseError::BadVersion);
        }
        let id = match obj.remove("id") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                serde_json::from_value::<Id>(v).map_err(|_| ParseError::BadShape("bad id"))?,
            ),
        };
        if let Some(method) = obj.remove("method") {
            let Value::String(method) = method else {
                return Err(ParseError::BadShape("method is not a string"));
            };
            let params = obj.remove("params").unwrap_or(Value::Null);
            return Ok(match id {
                Some(id) => Message::Request(Request { id, method, params }),
                None => Message::Notification(Notification { method, params }),
            });
        }
        let Some(id) = id else {
            return Err(ParseError::BadShape("no method and no id"));
        };
        if let Some(error) = obj.remove("error") {
            let error = serde_json::from_value::<RpcError>(error)
                .map_err(|_| ParseError::BadShape("bad error object"))?;
            return Ok(Message::Response(Response { id, outcome: Err(error) }));
        }
        match obj.remove("result") {
            Some(result) => Ok(Message::Response(Response { id, outcome: Ok(result) })),
            None => Err(ParseError::BadShape("response without result or error")),
        }
    }

    /// Encodes as one compact line without the trailing newline.
    pub fn to_line(&self) -> String {
        let mut obj = Map::new();
        obj.insert("jsonrpc".into(), Value::String("2.0".into()));
        match self {
            Message::Request(r) => {
                obj.insert("id".into(), id_value(&r.id));
                obj.insert("method".into(), Value::String(r.method.clone()));
                if !r.params.is_null() {
                    obj.insert("params".into(), r.params.clone());
                }
            }
            Message::Notification(n) => {
                obj.insert("method".into(), Value::String(n.method.clone()));
                if !n.params.is_null() {
                    obj.insert("params".into(), n.params.clone());
                }
            }
            Message::Response(r) => {
                obj.insert("id".into(), id_value(&r.id));
                match &r.outcome {
                    Ok(v) => obj.insert("result".into(), v.clone()),
                    Err(e) => obj.insert(
                        "error".into(),
                        serde_json::to_value(e).unwrap_or(Value::Null),
                    ),
                };
            }
        }
        // serde_json compact output never contains a raw newline.
        Value::Object(obj).to_string()
    }
}

fn id_value(id: &Id) -> Value {
    match id {
        Id::Num(n) => Value::from(*n),
        Id::Str(s) => Value::String(s.clone()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn round(m: &Message) -> Message {
        let line = m.to_line();
        assert!(!line.contains('\n'));
        Message::parse(&line).expect("parse")
    }

    #[test]
    fn request_round_trip() {
        let m = Message::Request(Request::new(Id::Num(7), "action.invoke", json!({"a": 1})));
        assert_eq!(round(&m), m);
        let m = Message::Request(Request::new(Id::Str("x".into()), "shutdown", Value::Null));
        assert_eq!(round(&m), m);
    }

    #[test]
    fn notification_round_trip() {
        let m = Message::Notification(Notification::new("exit", Value::Null));
        assert_eq!(round(&m), m);
        let m = Message::Notification(Notification::new("search.result", json!({"x": "é\n"})));
        assert_eq!(round(&m), m);
    }

    #[test]
    fn response_round_trip() {
        let m = Message::Response(Response::ok(Id::Num(1), json!({"ok": true})));
        assert_eq!(round(&m), m);
        let m = Message::Response(Response::err(Id::Num(2), RpcError::method_not_found("no")));
        assert_eq!(round(&m), m);
        let m = Message::Response(Response::ok(Id::Num(3), Value::Null));
        assert_eq!(round(&m), m);
    }

    #[test]
    fn rejects_garbage() {
        assert!(matches!(Message::parse("hello"), Err(ParseError::Json(_))));
        assert!(matches!(Message::parse("[1]"), Err(ParseError::NotObject)));
        assert!(matches!(Message::parse("{}"), Err(ParseError::BadVersion)));
        assert!(matches!(
            Message::parse(r#"{"jsonrpc":"2.0"}"#),
            Err(ParseError::BadShape(_))
        ));
        assert!(matches!(
            Message::parse(r#"{"jsonrpc":"2.0","id":1}"#),
            Err(ParseError::BadShape(_))
        ));
    }
}

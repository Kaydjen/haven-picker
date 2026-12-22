//! Calculator plugin process speaking Haven's JSON-RPC stdio protocol.

use std::collections::BTreeMap;

use haven_plugin_sdk::protocol::rpc::RpcError;
use haven_plugin_sdk::protocol::{ActionInvokeParams, SearchItem, SearchQueryParams};
use haven_plugin_sdk::{CancelToken, Ctx, Plugin, SearchSink, ok};
use serde_json::{Value, json};

fn invoke(ctx: &Ctx, req: ActionInvokeParams, _cancel: &CancelToken) -> Result<Value, RpcError> {
    if req.action != "copy" {
        return Err(RpcError::invalid_params(format!("unknown action {}", req.action)));
    }
    let text = req
        .params
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params("missing text parameter"))?;
    ctx.clipboard_set(text)?;
    Ok(ok())
}

#[allow(clippy::unnecessary_wraps)]
fn search(
    _ctx: &Ctx,
    req: SearchQueryParams,
    sink: &SearchSink,
    cancel: &CancelToken,
) -> Result<(), RpcError> {
    if cancel.is_cancelled() {
        return Ok(());
    }
    let scoped = req.scope.as_deref() == Some("calc");
    let rows = calc::evaluate(&req.query, scoped);
    if rows.is_empty() || cancel.is_cancelled() {
        return Ok(());
    }
    let items: Vec<SearchItem> = rows
        .into_iter()
        .enumerate()
        .map(|(idx, row)| {
            let mut actions = BTreeMap::new();
            actions.insert(
                "folder".to_owned(),
                json!({ "type": "text", "text": row.copy_text }),
            );
            SearchItem {
                id: row.id,
                title: row.title,
                subtitle: (!row.subtitle.is_empty()).then_some(row.subtitle),
                icon: Some("builtin:calc".to_owned()),
                score: 100.0 - idx as f64,
                action: json!({
                    "type": "plugin",
                    "plugin": "calc",
                    "action": "copy",
                    "params": { "text": row.copy_text },
                }),
                actions,
                new: false,
                copy_text: Some(row.copy_text),
                fill_text: row.fill_text,
                loading: false,
            }
        })
        .collect();
    sink.send(items);
    Ok(())
}

fn main() {
    let code = Plugin::new("Calculator")
        .on_invoke(invoke)
        .on_search(search)
        .run();
    std::process::exit(code);
}

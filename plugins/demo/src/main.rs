//! Demo plugin: exercises the whole plugin protocol and doubles as the fake plugin of the host
//! tests. Actions: `toast`, `echo`, `slow` (5 s), `crash`, `hang`, `window`, `card`, plus the
//! test hooks `clipboard`, `noisy`, `garbage` and `huge`, and a search provider that streams 3 batches.

mod window;

use std::process;
use std::thread;
use std::time::Duration;

use haven_plugin_sdk::protocol::rpc::RpcError;
use haven_plugin_sdk::protocol::{ActionInvokeParams, SearchItem, SearchQueryParams};
use haven_plugin_sdk::{CancelToken, Ctx, Plugin, SearchSink, ok};
use serde_json::{Value, json};

const SEARCH_BATCHES: usize = 3;
const ITEMS_PER_BATCH: usize = 2;
const BATCH_DELAY: Duration = Duration::from_millis(150);

fn invoke(ctx: &Ctx, req: ActionInvokeParams, _cancel: &CancelToken) -> Result<Value, RpcError> {
    match req.action.as_str() {
        "toast" => {
            let default = ctx
                .settings()
                .get("greeting")
                .and_then(Value::as_str)
                .unwrap_or("Hello from the demo plugin")
                .to_owned();
            let text = req.params.get("text").and_then(Value::as_str).unwrap_or(&default);
            ctx.toast(text)?;
            Ok(ok())
        }
        "echo" => Ok(json!({
            "ok": true,
            "echo": { "action": req.action, "params": req.params, "context": req.context },
        })),
        "slow" => {
            thread::sleep(Duration::from_secs(5));
            Ok(ok())
        }
        "crash" => process::exit(1),
        "hang" => loop {
            thread::sleep(Duration::from_secs(3600));
        },
        "window" => Ok(json!({ "ok": true, "foreground": window::open()? })),
        "card" => {
            let clicked = ctx.card_show(
                "Demo card",
                "Pick one of three buttons.",
                &[("alpha", "Alpha"), ("beta", "Beta"), ("gamma", "Gamma")],
            )?;
            Ok(json!({ "ok": true, "clicked": clicked }))
        }
        // Host API call that the host may refuse: the result carries the error.
        "clipboard" => Ok(match ctx.clipboard_get() {
            Ok(text) => json!({ "ok": true, "text": text }),
            Err(e) => json!({ "ok": false, "error_code": e.code, "error": e.message }),
        }),
        // Test hook: floods stderr, which the host must keep draining.
        "noisy" => {
            for i in 0..20_000 {
                eprintln!("noise line {i} {}", "n".repeat(90));
            }
            Ok(ok())
        }
        // Test hooks that break the protocol on purpose.
        "garbage" => {
            ctx.write_raw_line("this is not json");
            Ok(ok())
        }
        "huge" => {
            ctx.write_raw_line(&"x".repeat(1024 * 1024 + 1024));
            Ok(ok())
        }
        other => Err(RpcError::invalid_params(format!("unknown action {other}"))),
    }
}

#[allow(clippy::unnecessary_wraps)] // the handler signature returns a result
fn search(
    _ctx: &Ctx,
    req: SearchQueryParams,
    sink: &SearchSink,
    cancel: &CancelToken,
) -> Result<(), RpcError> {
    let mut sent = 0usize;
    for batch in 0..SEARCH_BATCHES {
        if cancel.sleep(BATCH_DELAY) {
            return Ok(());
        }
        let mut items = Vec::new();
        for i in 0..ITEMS_PER_BATCH {
            if sent >= req.limit as usize {
                break;
            }
            sent += 1;
            items.push(SearchItem {
                id: format!("{batch}.{i}"),
                title: format!("Demo {} ({batch}.{i})", req.query),
                subtitle: Some("from the demo plugin".to_owned()),
                icon: None,
                score: 1.0 - (batch * ITEMS_PER_BATCH + i) as f64 / 10.0,
                action: json!({ "type": "plugin", "plugin": "demo", "action": "echo" }),
                actions: std::collections::BTreeMap::default(),
                new: false,
                copy_text: None,
                fill_text: None,
                loading: false,
            });
        }
        if !sink.send(items) {
            return Ok(());
        }
    }
    Ok(())
}

fn main() {
    // Test hook: never answer `initialize` (never even read stdin).
    if std::env::var_os("HAVEN_DEMO_STALL_INIT").is_some() {
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    }
    let code = Plugin::new("Demo").on_invoke(invoke).on_search(search).run();
    // Test hook: outlive the closing of stdin, so only the job object can end this process.
    if std::env::var_os("HAVEN_DEMO_IGNORE_EOF").is_some() {
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    }
    process::exit(code);
}

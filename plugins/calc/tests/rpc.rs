//! Real JSON-RPC stdio integration tests for the `calc-plugin` binary.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct RpcClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl RpcClient {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_calc-plugin"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn calc-plugin");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        Self { child, stdin, stdout, next_id: 1 }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn send(&mut self, msg: &Value) {
        let line = serde_json::to_string(msg).expect("serialize JSON-RPC message");
        writeln!(self.stdin, "{line}").expect("write to plugin stdin");
        self.stdin.flush().expect("flush plugin stdin");
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        loop {
            line.clear();
            let n = self.stdout.read_line(&mut line).expect("read from plugin stdout");
            assert!(n > 0, "unexpected EOF from calc-plugin stdout");
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                return serde_json::from_str(trimmed).expect("valid JSON-RPC line");
            }
        }
    }

    fn request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.alloc_id();
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        id
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }));
    }

    fn search(&mut self, search_id: u64, query: &str, scope: Option<&str>) -> (Vec<Value>, Value, Duration) {
        let start = Instant::now();
        let req_id = self.request(
            "search.query",
            json!({
                "search_id": search_id,
                "query": query,
                "limit": 20,
                "scope": scope,
            }),
        );
        let mut items = Vec::new();
        loop {
            let msg = self.recv();
            if msg.get("method").and_then(Value::as_str) == Some("search.result") {
                let params = msg.get("params").expect("search.result params");
                assert_eq!(
                    params.get("search_id").and_then(Value::as_u64),
                    Some(search_id)
                );
                let batch = params
                    .get("items")
                    .and_then(Value::as_array)
                    .expect("search.result items array");
                items.extend(batch.iter().cloned());
                continue;
            }
            if msg.get("id").and_then(Value::as_u64) == Some(req_id) {
                let elapsed = start.elapsed();
                let result = msg.get("result").cloned().expect("search.query result");
                return (items, result, elapsed);
            }
            panic!("unexpected message during search: {msg}");
        }
    }
}

#[test]
fn calc_plugin_json_rpc_end_to_end() {
    let mut rpc = RpcClient::spawn();

    // 1. Initialize handshake and capabilities check.
    let init_id = rpc.request(
        "initialize",
        json!({
            "protocol_version": 0,
            "host_version": "0.1.0",
            "locale": "en",
            "plugin_dir": ".",
            "settings": {},
            "capabilities_granted": ["clipboard", "toast", "log"],
        }),
    );
    let init_resp = rpc.recv();
    assert_eq!(init_resp.get("id").and_then(Value::as_u64), Some(init_id));
    let init_result = init_resp.get("result").expect("initialize result");
    assert_eq!(init_result.get("protocol_version").and_then(Value::as_u64), Some(0));
    let caps: Vec<&str> = init_result
        .get("capabilities")
        .and_then(Value::as_array)
        .expect("capabilities array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(caps.contains(&"search"), "missing search capability: {caps:?}");
    assert!(caps.contains(&"actions"), "missing actions capability: {caps:?}");

    rpc.notify("initialized", json!({}));

    // 2. Basic arithmetic search + round-trip latency bound.
    let (items, done, elapsed) = rpc.search(1, "22+2", None);
    let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
    println!("calc-plugin search.query(\"22+2\") round-trip: {elapsed_ms:.3} ms");
    assert!(
        elapsed < Duration::from_millis(50),
        "expected round-trip < 50 ms, got {elapsed_ms:.3} ms"
    );
    assert_eq!(done, json!({ "search_id": 1, "done": true }));
    assert_eq!(items.len(), 1, "expected 1 item for 22+2, got {items:?}");
    let item = &items[0];
    assert_eq!(item.get("title").and_then(Value::as_str), Some("24"));
    assert!(
        item.get("subtitle").is_none_or(Value::is_null),
        "plain math should omit echo subtitle, got {item:?}"
    );
    assert_eq!(item.get("copy_text").and_then(Value::as_str), Some("24"));
    assert_eq!(item.get("fill_text").and_then(Value::as_str), Some("24"));
    assert_eq!(item.get("icon").and_then(Value::as_str), Some("builtin:calc"));
    assert_eq!(
        item.get("actions").and_then(|a| a.get("folder")),
        Some(&json!({ "type": "text", "text": "24" }))
    );

    // 3. CIDR query -> 3 rows with fill_text: None.
    let (cidr_items, cidr_done, _) = rpc.search(2, "192.168.1.10/24", None);
    assert_eq!(cidr_done, json!({ "search_id": 2, "done": true }));
    assert_eq!(cidr_items.len(), 3, "expected 3 CIDR rows, got {cidr_items:?}");
    for row in &cidr_items {
        assert!(
            row.get("fill_text").is_none_or(Value::is_null),
            "expected fill_text: None on CIDR row, got {row:?}"
        );
    }

    // 4. Scoped bare number query -> 1 row with hex in subtitle.
    let (scoped_items, scoped_done, _) = rpc.search(3, "42", Some("calc"));
    assert_eq!(scoped_done, json!({ "search_id": 3, "done": true }));
    assert_eq!(scoped_items.len(), 1, "expected 1 scoped row, got {scoped_items:?}");
    assert_eq!(scoped_items[0].get("title").and_then(Value::as_str), Some("42"));
    let subtitle = scoped_items[0]
        .get("subtitle")
        .and_then(Value::as_str)
        .expect("subtitle");
    assert!(
        subtitle.contains("0x2A"),
        "expected subtitle to contain 0x2A, got {subtitle:?}"
    );

    // 5. Conflict / non-math query -> 0 items and done: true.
    let (empty_items, empty_done, _) = rpc.search(4, "notepad++", None);
    assert_eq!(empty_done, json!({ "search_id": 4, "done": true }));
    assert!(empty_items.is_empty(), "expected 0 items for notepad++, got {empty_items:?}");

    // 6. action.invoke "copy" -> host.clipboard.set request -> {"ok": true} (no toast).
    let invoke_id = rpc.request(
        "action.invoke",
        json!({
            "action": "copy",
            "params": { "text": "24" },
        }),
    );
    let clip_req = rpc.recv();
    assert_eq!(
        clip_req.get("method").and_then(Value::as_str),
        Some("host.clipboard.set")
    );
    assert_eq!(
        clip_req
            .get("params")
            .and_then(|p| p.get("text"))
            .and_then(Value::as_str),
        Some("24")
    );
    let clip_id = clip_req.get("id").cloned().expect("host.clipboard.set request id");
    rpc.send(&json!({
        "jsonrpc": "2.0",
        "id": clip_id,
        "result": { "ok": true },
    }));

    let invoke_resp = rpc.recv();
    assert_eq!(invoke_resp.get("id").and_then(Value::as_u64), Some(invoke_id));
    assert_eq!(invoke_resp.get("result"), Some(&json!({ "ok": true })));

    // 7. $/cancelRequest + exit -> clean exit with code 0.
    rpc.notify("$/cancelRequest", json!({ "id": 999 }));
    rpc.notify("exit", Value::Null);

    let status = rpc.child.wait().expect("wait for calc-plugin exit");
    assert_eq!(status.code(), Some(0), "expected clean exit code 0, got {status}");
}

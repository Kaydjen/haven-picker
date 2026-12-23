//! Launcher plugin process. With `--extract-icons <list> <out dir>` it is the short-lived icon
//! helper, with `--empty-recycle-bin` the one that empties the Recycle Bin; otherwise it speaks the plugin protocol on stdin/stdout.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use haven_plugin_sdk::protocol::rpc::RpcError;
use haven_plugin_sdk::protocol::{
    ActionInvokeParams, InitializeParams, SearchItem, SearchQueryParams,
};
use haven_plugin_sdk::{CancelToken, Ctx, Plugin, SearchSink, ok};
use launcher::cache;
use launcher::engine::{Config, Engine, Row};
use launcher::recycle;
use serde_json::{Value, json};

static ENGINE: OnceLock<Engine> = OnceLock::new();

/// Folders from the plugin settings: a `;` separated string or a list of strings.
fn folders_of(settings: &Value) -> Vec<PathBuf> {
    match settings.get("folders") {
        Some(Value::String(s)) => {
            s.split(';').map(str::trim).filter(|p| !p.is_empty()).map(PathBuf::from).collect()
        }
        Some(Value::Array(a)) => {
            a.iter().filter_map(Value::as_str).filter(|p| !p.is_empty()).map(PathBuf::from).collect()
        }
        _ => Vec::new(),
    }
}

fn data_dir_of(settings: &Value) -> PathBuf {
    settings
        .get("data_dir")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map_or_else(cache::default_dir, PathBuf::from)
}

#[allow(clippy::unnecessary_wraps)]
fn initialize(_ctx: &Ctx, init: &InitializeParams) -> Result<(), RpcError> {
    let cfg = Config {
        data_dir: data_dir_of(&init.settings),
        folders: folders_of(&init.settings),
        system_sources: true,
        debounce: Duration::from_secs(2),
        helper_exe: std::env::current_exe().ok(),
    };
    let _ = ENGINE.set(Engine::start(cfg));
    Ok(())
}

fn settings_changed(_ctx: &Ctx, values: Value) {
    if let Some(engine) = ENGINE.get() {
        engine.set_folders(folders_of(&values));
    }
}

/// The row's `ActionSpec`: a `launch` call back to this plugin with the row variant.
fn launch_spec(key: &str, q: &str, variant: &str) -> Value {
    json!({
        "type": "plugin", "plugin": "launcher", "action": "launch",
        "params": { "id": key, "q": q, "action": variant },
    })
}

/// What Enter does on the row.
fn action_of(key: &str, q: &str) -> Value {
    if key == recycle::EMPTY_KEY {
        json!({ "type": "plugin", "plugin": "launcher", "action": "empty_bin" })
    } else {
        launch_spec(key, q, "default")
    }
}

/// Running as administrator is something only Windows has.
const VARIANTS: &[&str] =
    if cfg!(target_os = "linux") { &["folder"] } else { &["admin", "folder"] };

/// The administrator and "show in folder" variants; the Recycle Bin has none.
fn variants_of(key: &str, q: &str) -> BTreeMap<String, Value> {
    if [recycle::OPEN_KEY, recycle::EMPTY_KEY].contains(&key) {
        return BTreeMap::new();
    }
    VARIANTS.iter().map(|&v| (v.to_owned(), launch_spec(key, q, v))).collect()
}

#[allow(clippy::unnecessary_wraps)]
fn search(
    _ctx: &Ctx,
    req: SearchQueryParams,
    sink: &SearchSink,
    cancel: &CancelToken,
) -> Result<(), RpcError> {
    let Some(engine) = ENGINE.get() else { return Ok(()) };
    let q = req.query.trim().to_lowercase();
    let limit = req.limit.clamp(1, 50) as usize;
    engine.search_in_batches(&req.query, limit, &|| cancel.is_cancelled(), &mut |rows| {
        sink.send(rows.into_iter().map(|r| item_of(r, &q)).collect());
    });
    Ok(())
}

fn item_of(r: Row, q: &str) -> SearchItem {
    SearchItem {
        action: action_of(&r.key, q),
        actions: variants_of(&r.key, q),
        id: r.key,
        title: r.name,
        subtitle: Some(r.subtitle).filter(|s| !s.is_empty()),
        icon: r.icon.map(|p| p.to_string_lossy().into_owned()),
        score: r.score,
        new: r.is_new,
        loading: r.loading,
        copy_text: None,
        fill_text: None,
    }
}

#[cfg(windows)]
fn run(entry: &launcher::model::Entry, mode: launcher::platform::LaunchMode) -> Result<(), String> {
    launcher::platform::launch(entry, mode)
}

#[cfg(target_os = "linux")]
fn run(
    entry: &launcher::model::Entry,
    mode: launcher::linux::launch::LaunchMode,
) -> Result<(), String> {
    launcher::linux::launch::launch(entry, mode)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn run(_: &launcher::model::Entry, _: ()) -> Result<(), String> {
    Err("launching is only supported on Windows".to_owned())
}

#[cfg(windows)]
fn parse_mode(s: &str) -> Option<launcher::platform::LaunchMode> {
    launcher::platform::LaunchMode::parse(s)
}

#[cfg(target_os = "linux")]
fn parse_mode(s: &str) -> Option<launcher::linux::launch::LaunchMode> {
    launcher::linux::launch::LaunchMode::parse(s)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn parse_mode(_: &str) -> Option<()> {
    Some(())
}

#[cfg(any(windows, target_os = "linux"))]
fn empty_bin() -> Result<(), String> {
    recycle::empty()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn empty_bin() -> Result<(), String> {
    Err("the Recycle Bin is only supported on Windows".to_owned())
}

#[cfg(not(target_os = "linux"))]
const ALREADY_EMPTY: &str = "The Recycle Bin is already empty";
#[cfg(target_os = "linux")]
const ALREADY_EMPTY: &str = "The Trash is already empty";

fn invoke(ctx: &Ctx, req: ActionInvokeParams, _cancel: &CancelToken) -> Result<Value, RpcError> {
    if req.action == "empty_bin" {
        // The system asks the user first, which can take any time: answer now, report later.
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let done = match ENGINE.get() {
                Some(engine) => engine.empty_bin(empty_bin),
                None => empty_bin().map(|()| true),
            };
            match done {
                Ok(true) => {}
                Ok(false) => ctx.toast_nowait(ALREADY_EMPTY),
                Err(msg) => ctx.toast_kind_nowait(&msg, haven_plugin_sdk::protocol::ToastKind::Error),
            }
        });
        return Ok(ok());
    }
    if req.action != "launch" {
        return Err(RpcError::invalid_params(format!("unknown action {}", req.action)));
    }
    let engine = ENGINE.get().ok_or_else(|| RpcError::internal("the launcher is not ready"))?;
    let id = req.params.get("id").and_then(Value::as_str).unwrap_or_default();
    let query = req.params.get("q").and_then(Value::as_str).unwrap_or_default().to_owned();
    let action = req.params.get("action").and_then(Value::as_str).unwrap_or("default");
    let mode = parse_mode(action)
        .ok_or_else(|| RpcError::invalid_params(format!("unknown launch action {action}")))?;
    let entry = engine.entry(id).ok_or_else(|| RpcError::internal("This program is not in the index any more"))?;
    let key = entry.key.clone();
    if action == "admin" {
        // The consent prompt can take longer than the invoke deadline: answer now, report later.
        let ctx = ctx.clone();
        std::thread::spawn(move || match run(&entry, mode) {
            Ok(()) => {
                if let Some(e) = ENGINE.get() {
                    e.record_launch(&key, &query);
                }
            }
            Err(msg) => ctx.toast_kind_nowait(&msg, haven_plugin_sdk::protocol::ToastKind::Error),
        });
        return Ok(ok());
    }
    run(&entry, mode).map_err(RpcError::internal)?;
    if action != "folder" {
        engine.record_launch(&key, &query);
    }
    Ok(ok())
}

fn main() {
    #[cfg(windows)]
    if let Some(code) = haven_shell::helper_main().or_else(recycle::helper_main) {
        std::process::exit(code);
    }
    #[cfg(target_os = "linux")]
    if let Some(code) = recycle::helper_main() {
        std::process::exit(code);
    }
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--extract-icons") && args.len() == 4 {
        #[cfg(windows)]
        std::process::exit(launcher::icons::run_helper(&args[2], &args[3]));
        #[cfg(not(windows))]
        std::process::exit(2);
    }
    let code = Plugin::new("Launcher")
        .on_initialize(initialize)
        .on_invoke(invoke)
        .on_search(search)
        .on_settings_changed(settings_changed)
        .run();
    std::process::exit(code);
}

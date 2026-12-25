//! Music player plugin process: speaks the plugin protocol on stdin/stdout.

use std::sync::OnceLock;

use haven_plugin_sdk::protocol::host_api::LogLevel;
use haven_plugin_sdk::protocol::rpc::RpcError;
use haven_plugin_sdk::protocol::{InitializeParams, UiInputParams, UiInputResult};
use haven_plugin_sdk::{Ctx, Plugin};
use music::cover::Cache;
use music::runtime::Music;
use music::settings;
use serde_json::Value;

static MUSIC: OnceLock<Music> = OnceLock::new();

fn read_settings(ctx: &Ctx, values: &Value) -> settings::Settings {
    let (settings, wrong) = settings::parse(values);
    for line in wrong {
        ctx.log(LogLevel::Warn, &line);
    }
    settings
}

fn initialize(ctx: &Ctx, init: &InitializeParams) -> Result<(), RpcError> {
    let settings = read_settings(ctx, &init.settings);
    let cache = Cache::create(&Cache::base_dir());
    let out = ctx.clone();
    let music = Music::start(
        settings,
        cache,
        |events| {
            #[cfg(target_os = "linux")]
            return Box::new(music::mpris::start(None, events));
            #[cfg(windows)]
            return Box::new(music::smtc::start(events));
        },
        move |content| out.hub_update(content),
    )
    .map_err(|e| RpcError::internal(format!("cannot start: {e}")))?;
    let _ = MUSIC.set(music);
    Ok(())
}

#[allow(clippy::unnecessary_wraps)]
fn input(_ctx: &Ctx, params: UiInputParams) -> Result<UiInputResult, RpcError> {
    Ok(UiInputResult { close: MUSIC.get().is_some_and(|m| m.input(params)) })
}

fn main() {
    let code = Plugin::new("Music player")
        .on_initialize(initialize)
        .on_hub_input(input)
        .on_hub_shown(|_, shown| {
            if let Some(m) = MUSIC.get() {
                m.shown(shown);
            }
        })
        .on_settings_changed(|ctx, values| {
            if let Some(m) = MUSIC.get() {
                m.settings(read_settings(ctx, &values));
            }
        })
        .run();
    if let Some(m) = MUSIC.get() {
        m.stop();
    }
    std::process::exit(code);
}

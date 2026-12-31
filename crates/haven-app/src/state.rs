//! Diagnostics: the JSON printed by `haven state`.

use haven_api::{Config, ForegroundInfo, Issue};
use haven_config::io::Source;
use serde_json::{Value, json};

pub struct Snapshot<'a> {
    pub config_dir: &'a std::path::Path,
    pub config: &'a Config,
    pub source: Source,
    pub issues: &'a [Issue],
    pub open_menu: Option<&'a str>,
    pub reload_pending: bool,
    /// One entry per installed plugin: id, supervisor state, last error.
    pub plugins: Vec<Value>,
    /// Why haven is paused; empty while it is not.
    pub pause_reasons: Vec<&'static str>,
    /// The window in front now; its names are what an `[apps]` entry can use.
    pub front: Option<ForegroundInfo>,
    pub capabilities: Value,
}

pub fn to_json(s: &Snapshot<'_>) -> Value {
    let menus: Vec<Value> = s
        .config
        .menus
        .iter()
        .map(|(id, menu)| {
            let disabled_slots: Vec<Value> = menu
                .slots
                .iter()
                .filter_map(|slot| {
                    slot.disabled
                        .as_ref()
                        .map(|r| json!({ "id": slot.id, "reason": r }))
                })
                .collect();
            json!({
                "id": id,
                "hotkey": menu.hotkey,
                "slots": menu.slots.len(),
                "disabled": menu.disabled,
                "disabled_slots": disabled_slots,
            })
        })
        .collect();
    json!({
        "version": haven_api::build::number(),
        "build": haven_api::build::name(),
        "pid": std::process::id(),
        "config_dir": s.config_dir.display().to_string(),
        "config_source": s.source,
        "open_menu": s.open_menu,
        "paused": !s.pause_reasons.is_empty(),
        "pause_reasons": s.pause_reasons,
        "front_window": s.front.as_ref().map(|f| json!({ "app_id": f.app_id, "exe": f.exe, "game": f.game })),
        "reload_pending": s.reload_pending,
        "menus": menus,
        "issues": s.issues,
        "plugins": s.plugins,
        "capabilities": s.capabilities,
    })
}

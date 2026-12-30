//! Unknown-key detection: walks the raw TOML tree against the known key schema.

use haven_api::{Issue, IssueKind, Scope, THEME_SECTIONS};
use toml::{Table, Value};

/// Keys accepted in this table.
pub const TOP: &[&str] = &[
    "version", "tuning", "theme", "menus", "apps", "plugins", "search",
];
/// Keys accepted in this table.
pub const SEARCH: &[&str] = &["plugin_order", "max_rows", "direct_hotkey", "direct_position"];
/// Keys accepted in this table.
pub const TUNING: &[&str] = &[
    "dead_zone",
    "launch_at",
    "tap_ms",
    "keep_open_on_release",
    "move_threshold",
    "settle_ms",
    "semicircle_folders",
    "flash_ms",
    "max_open_ms",
    "pointer_source",
    "raw_scale",
    "pointer_speed",
    "reduce_motion",
    "animations",
    "same_hotkey",
    "side_buttons",
    "hide_cursor",
    "pause_in_fullscreen",
    "play_mode",
];
/// Keys accepted in this table.
pub const MENU: &[&str] = &[
    "hotkey",
    "position",
    "fixed",
    "scale",
    "start_angle",
    "sweep",
    "inner",
    "outer",
    "theme",
    "centre",
    "slots",
];
/// Keys accepted in this table.
pub const SLOT: &[&str] = &[
    "id",
    "label",
    "icon",
    "quick_key",
    "color",
    "weight",
    "height",
    "action",
];
/// Keys accepted in this table.
pub const APP: &[&str] = &["exclusive", "pointer", "typing", "hook_hotkeys", "fullscreen"];

/// Keys accepted in an action of this `type`.
pub fn action_keys(kind: &str) -> &'static [&'static str] {
    match kind {
        "run" => &[
            "type",
            "exe",
            "args",
            "cwd",
            "env",
            "window",
            "elevate",
            "if_running",
            "wait",
            "detach",
            "shell",
            "stdout",
        ],
        "open" => &["type", "target"],
        "keys" => &["type", "keys"],
        "text" => &["type", "text"],
        "chain" => &["type", "steps"],
        "submenu" => &["type", "items"],
        "builtin" => &["type", "name", "scope"],
        "plugin" => &["type", "plugin", "action", "params"],
        _ => &["type"],
    }
}

pub fn check(root: &Table, issues: &mut Vec<Issue>) {
    unknown(root, TOP, "", &Scope::File, issues);
    if let Some(Value::Table(t)) = root.get("tuning") {
        unknown(t, TUNING, "tuning", &Scope::File, issues);
    }
    if let Some(Value::Table(t)) = root.get("search") {
        unknown(t, SEARCH, "search", &Scope::File, issues);
    }
    if let Some(Value::Table(t)) = root.get("theme") {
        theme(t, true, "theme", &Scope::File, issues);
    }
    if let Some(Value::Table(apps)) = root.get("apps") {
        for (exe, rule) in apps {
            if let Value::Table(rule) = rule {
                unknown(rule, APP, &format!("apps.{exe}"), &Scope::File, issues);
            }
        }
    }
    if let Some(Value::Table(menus)) = root.get("menus") {
        for (id, menu) in menus {
            if let Value::Table(menu) = menu {
                self::menu(id, menu, issues);
            }
        }
    }
}

fn menu(id: &str, menu: &Table, issues: &mut Vec<Issue>) {
    let path = format!("menus.{id}");
    let scope = Scope::Menu {
        menu: id.to_owned(),
    };
    // `center` is the other spelling of `centre`, not a setting of its own.
    let known: Vec<&str> = MENU.iter().copied().chain(["center"]).collect();
    unknown(menu, &known, &path, &scope, issues);
    if let Some(Value::Table(fixed)) = menu.get("fixed") {
        unknown(fixed, &["x", "y"], &format!("{path}.fixed"), &scope, issues);
    }
    if let Some(Value::Table(t)) = menu.get("theme") {
        theme(t, false, &format!("{path}.theme"), &scope, issues);
    }
    slots(id, menu.get("slots"), &format!("{path}.slots"), issues);
}

fn slots(menu: &str, slots: Option<&Value>, path: &str, issues: &mut Vec<Issue>) {
    let Some(Value::Array(slots)) = slots else {
        return;
    };
    for (i, slot) in slots.iter().enumerate() {
        let Value::Table(slot) = slot else { continue };
        let slot_path = format!("{path}[{i}]");
        let id = slot
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("#{i}"), str::to_owned);
        let scope = Scope::Slot {
            menu: menu.to_owned(),
            slot: id,
        };
        unknown(slot, SLOT, &slot_path, &scope, issues);
        if let Some(Value::Table(action)) = slot.get("action") {
            self::action(menu, &scope, action, &format!("{slot_path}.action"), issues);
        }
    }
}

fn action(menu: &str, scope: &Scope, action: &Table, path: &str, issues: &mut Vec<Issue>) {
    let kind = action.get("type").and_then(Value::as_str).unwrap_or("");
    unknown(action, action_keys(kind), path, scope, issues);
    match kind {
        "submenu" => slots(menu, action.get("items"), &format!("{path}.items"), issues),
        "chain" => {
            if let Some(Value::Array(steps)) = action.get("steps") {
                for (i, step) in steps.iter().enumerate() {
                    if let Value::Table(step) = step {
                        self::action(menu, scope, step, &format!("{path}.steps[{i}]"), issues);
                    }
                }
            }
        }
        _ => {}
    }
}

fn theme(t: &Table, allow_name: bool, path: &str, scope: &Scope, issues: &mut Vec<Issue>) {
    for (key, value) in t {
        let key_path = join(path, key);
        if allow_name && key == "name" {
            continue;
        }
        match THEME_SECTIONS.iter().find(|(name, _)| name == key) {
            None => issues.push(unknown_issue(scope, &key_path)),
            Some((_, tokens)) => {
                if let Value::Table(section) = value {
                    unknown(section, tokens, &key_path, scope, issues);
                }
            }
        }
    }
}

/// Keys that existed once and are now written differently: (path, what to say).
const REPLACED: &[(&str, &str)] = &[
    (
        "tuning.launch_distance",
        "`tuning.launch_distance` was replaced by `tuning.launch_at` (a fraction of the ring depth, \
         0.0 to 1.0) and is ignored",
    ),
    (
        "theme.effect.veil_opacity",
        "`veil_opacity` is no longer used: the screen is never dimmed behind a menu",
    ),
];

fn unknown(table: &Table, known: &[&str], path: &str, scope: &Scope, issues: &mut Vec<Issue>) {
    for key in table.keys() {
        if !known.contains(&key.as_str()) {
            issues.push(unknown_issue(scope, &join(path, key)));
        }
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn unknown_issue(scope: &Scope, path: &str) -> Issue {
    if let Some((_, message)) = REPLACED.iter().find(|(p, _)| *p == path || path.ends_with(&format!(".{p}"))) {
        return Issue::warning(IssueKind::UnknownKey, scope.clone(), path, *message);
    }
    Issue::warning(
        IssueKind::UnknownKey,
        scope.clone(),
        path,
        format!("unknown key `{path}` ignored"),
    )
}

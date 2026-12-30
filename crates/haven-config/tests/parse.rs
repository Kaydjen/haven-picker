#![allow(
    clippy::unwrap_used,
    clippy::format_push_string,
    clippy::needless_range_loop
)]

use std::fmt::Write;

use haven_api::{
    ActionSpec, Config, FullscreenMode, Issue, IssueKind, MenuCentre, Os, PauseIn, Scope,
    Severity,
};
use haven_config::{STARTER_CONFIG_TOML, builtin_default, parse};

/// A menu `main` with `n` plain slots (`s0`, `s1`, ...) followed by `extra` raw TOML.
fn menu_with(n: usize, extra: &str) -> String {
    let mut s = String::from("[menus.main]\nhotkey = \"Ctrl+Alt+Space\"\n");
    for i in 0..n {
        s.push_str(&format!(
            "[[menus.main.slots]]\nid = \"s{i}\"\naction = {{ type = \"open\", target = \"x{i}\" }}\n"
        ));
    }
    s.push_str(extra);
    s
}

fn ok(text: &str) -> (Config, Vec<Issue>) {
    let p = parse(text, Os::Windows).expect("should load");
    (p.config, p.issues)
}

fn rejected(text: &str) -> Vec<Issue> {
    parse(text, Os::Windows).expect_err("should be rejected")
}

fn kinds(issues: &[Issue]) -> Vec<IssueKind> {
    issues.iter().map(|i| i.kind).collect()
}

#[test]
fn default_file_is_clean_on_every_os() {
    for os in [Os::Windows, Os::Linux, Os::Other] {
        let p = parse(STARTER_CONFIG_TOML, os).expect("default config parses");
        assert!(p.issues.is_empty(), "{os:?}: {:?}", p.issues);
        let main = &p.config.menus["main"];
        assert_eq!(main.slots.len(), 5);
        assert!(main.disabled.is_none());
        assert!(main.slots.iter().all(|s| s.disabled.is_none()));
    }
}

#[test]
fn builtin_default_menu_is_valid() {
    let cfg = builtin_default();
    let main = &cfg.menus["main"];
    assert_eq!(main.slots.len(), 4);
    assert!(main.disabled.is_none());
}

#[test]
fn defaults_match_the_design() {
    let (cfg, issues) = ok(&menu_with(4, ""));
    assert!(issues.is_empty(), "{issues:?}");
    let t = &cfg.tuning;
    assert_eq!(
        (
            t.dead_zone,
            t.launch_at,
            t.tap_ms,
            t.move_threshold,
            t.settle_ms
        ),
        (25.0, 0.15, 250, 6.0, 80)
    );
    let s = &cfg.menus["main"].slots[0];
    assert_eq!((s.weight, s.height), (1.0, 1.0));
}

#[test]
fn hide_cursor_defaults_on_and_can_be_turned_off() {
    let (cfg, issues) = ok(&menu_with(4, ""));
    assert!(issues.is_empty(), "{issues:?}");
    assert!(cfg.tuning.hide_cursor);
    let (cfg, issues) = ok(&format!("[tuning]
hide_cursor = false
{}", menu_with(4, "")));
    assert!(issues.is_empty(), "{issues:?}");
    assert!(!cfg.tuning.hide_cursor);
}

#[test]
fn syntax_error_rejects_the_file_with_a_line() {
    let issues = rejected("version = 1\n[menus.main\nhotkey = 1\n");
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].kind, IssueKind::Syntax);
    assert_eq!(issues[0].severity, Severity::Error);
    assert_eq!(issues[0].scope, Scope::File);
    assert_eq!(issues[0].line, Some(2));
}

#[test]
fn type_errors_reject_the_file_and_name_the_path() {
    let unknown_action = menu_with(4, "").replace("\"open\"", "\"teleport\"");
    let issues = rejected(&unknown_action);
    assert_eq!(kinds(&issues), [IssueKind::Type]);
    assert!(
        issues[0].path.starts_with("menus.main.slots[0]"),
        "{}",
        issues[0].path
    );

    let issues =
        rejected(&menu_with(4, "").replace("id = \"s1\"", "id = \"s1\"\nweight = \"heavy\""));
    assert_eq!(issues[0].kind, IssueKind::Type);
    assert_eq!(issues[0].path, "menus.main.slots[1].weight");

    let issues = rejected("[tuning]\ndead_zone = \"wide\"\n");
    assert_eq!(issues[0].path, "tuning.dead_zone");

    // A negative number for an unsigned knob is a type error too.
    assert_eq!(rejected("[tuning]\ntap_ms = -5\n")[0].kind, IssueKind::Type);
}

#[test]
fn unsupported_version_rejects_the_file() {
    let issues = rejected("version = 2\n");
    assert_eq!(issues[0].kind, IssueKind::Version);
}

#[test]
fn slot_count_outside_range_dims_only_that_menu() {
    let text = format!("{}{}", menu_with(3, ""), "[menus.other]\n").replace(
        "[menus.other]\n",
        &menu_with(5, "")
            .replace("main", "other")
            .replace("Ctrl+Alt+Space", "Ctrl+Alt+K"),
    );
    let (cfg, issues) = ok(&text);
    assert!(
        cfg.menus["main"]
            .disabled
            .as_deref()
            .unwrap()
            .contains("4 to 12")
    );
    assert!(cfg.menus["other"].disabled.is_none());
    assert!(issues.iter().any(|i| i.kind == IssueKind::Range
        && i.scope
            == Scope::Menu {
                menu: "main".into()
            }));

    let (cfg, _) = ok(&menu_with(13, ""));
    assert!(cfg.menus["main"].disabled.is_some());
    let (cfg, _) = ok(&menu_with(12, ""));
    assert!(cfg.menus["main"].disabled.is_none());
}

#[test]
fn slot_range_errors_dim_the_slot_and_keep_the_rest() {
    let text = menu_with(6, "")
        .replace("id = \"s0\"", "id = \"s0\"\nweight = 0")
        .replace("id = \"s1\"", "id = \"s1\"\nheight = 1.3")
        .replace("id = \"s2\"", "id = \"s2\"\nheight = 0.4")
        .replace("id = \"s3\"", "id = \"s3\"\nweight = 99");
    let (cfg, issues) = ok(&text);
    let slots = &cfg.menus["main"].slots;
    for i in 0..4 {
        assert!(slots[i].disabled.is_some(), "slot {i}");
    }
    assert!(slots[4].disabled.is_none() && slots[5].disabled.is_none());
    assert!(cfg.menus["main"].disabled.is_none());
    assert!(
        issues
            .iter()
            .any(|i| i.path == "menus.main.slots[1].height" && i.kind == IssueKind::Range)
    );
    assert!(issues.iter().all(|i| matches!(i.scope, Scope::Slot { .. })));
}

#[test]
fn height_bounds_are_inclusive() {
    let text = menu_with(4, "")
        .replace("id = \"s0\"", "id = \"s0\"\nheight = 0.5")
        .replace("id = \"s1\"", "id = \"s1\"\nheight = 1.2");
    let (cfg, issues) = ok(&text);
    assert!(issues.is_empty(), "{issues:?}");
    assert!(cfg.menus["main"].slots.iter().all(|s| s.disabled.is_none()));
}

#[test]
fn duplicate_ids_and_hotkeys_are_dimmed() {
    let text = menu_with(4, "").replace("id = \"s1\"", "id = \"s0\"");
    let (cfg, _) = ok(&text);
    let slots = &cfg.menus["main"].slots;
    assert!(slots[1].disabled.is_some());
    assert!(slots[2].disabled.is_none());
    assert!(slots[3].disabled.is_none());

    let two = format!(
        "{}{}",
        menu_with(4, ""),
        menu_with(4, "").replace("main", "second")
    );
    let (cfg, issues) = ok(&two);
    assert!(cfg.menus["main"].disabled.is_none());
    assert!(
        cfg.menus["second"]
            .disabled
            .as_deref()
            .unwrap()
            .contains("already used")
    );
    assert!(issues.iter().any(|i| i.kind == IssueKind::Duplicate));
}

#[test]
fn bad_menu_settings_dim_the_menu() {
    let cases = [
        ("hotkey = \"Ctrl+Alt+Space\"", "hotkey = \"Ctrl+Nope\""),
        (
            "hotkey = \"Ctrl+Alt+Space\"",
            "hotkey = \"Ctrl+Alt+Space\"\nposition = \"fixed\"",
        ),
        (
            "hotkey = \"Ctrl+Alt+Space\"",
            "hotkey = \"Ctrl+Alt+Space\"\nscale = 9.0",
        ),
        (
            "hotkey = \"Ctrl+Alt+Space\"",
            "hotkey = \"Ctrl+Alt+Space\"\nsweep = 0",
        ),
        (
            "hotkey = \"Ctrl+Alt+Space\"",
            "hotkey = \"Ctrl+Alt+Space\"\nposition = \"fixed\"\nfixed = { x = 150, y = 1 }",
        ),
    ];
    for (from, to) in cases {
        let (cfg, issues) = ok(&menu_with(4, "").replace(from, to));
        assert!(cfg.menus["main"].disabled.is_some(), "{to}");
        assert!(
            issues.iter().any(|i| matches!(i.scope, Scope::Menu { .. })),
            "{to}"
        );
    }
}

#[test]
fn submenu_depth_and_size_are_checked() {
    let leaf = |n: usize| -> String {
        (0..n)
            .map(|i| format!("{{ id = \"l{i}\", action = {{ type = \"open\", target = \"t\" }} }}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    // level 2: fine
    let sub2 = format!("{{ type = \"submenu\", items = [{}] }}", leaf(4));
    let text = menu_with(4, "").replace(
        "action = { type = \"open\", target = \"x0\" }",
        &format!("action = {sub2}"),
    );
    let (cfg, issues) = ok(&text);
    assert!(cfg.menus["main"].slots[0].disabled.is_none(), "{issues:?}");

    // too few items in the submenu
    let sub_small = format!("{{ type = \"submenu\", items = [{}] }}", leaf(2));
    let text = menu_with(4, "").replace(
        "action = { type = \"open\", target = \"x0\" }",
        &format!("action = {sub_small}"),
    );
    let (cfg, _) = ok(&text);
    assert!(cfg.menus["main"].slots[0].disabled.is_some());

    // level 4: over the cap, the level-3 slot holding it is dimmed
    let l3 = format!(
        "{{ type = \"submenu\", items = [{{ id = \"d\", action = {{ type = \"submenu\", items = [{}] }} }}, {}] }}",
        leaf(4),
        leaf(3)
    );
    let text = menu_with(4, "").replace(
        "action = { type = \"open\", target = \"x0\" }",
        &format!(
            "action = {{ type = \"submenu\", items = [{{ id = \"c\", action = {l3} }}, {}] }}",
            leaf(3)
        ),
    );
    let (cfg, issues) = ok(&text);
    assert!(
        issues
            .iter()
            .any(|i| i.kind == IssueKind::Range && i.message.contains("nested")),
        "{issues:?} {cfg:?}"
    );
}

#[test]
fn semicircle_folders_defaults_off_and_can_be_turned_on() {
    let (cfg, _) = ok("");
    assert!(!cfg.tuning.semicircle_folders);
    let (cfg, issues) = ok("[tuning]\nsemicircle_folders = true\n");
    assert!(cfg.tuning.semicircle_folders);
    assert!(issues.is_empty(), "{issues:?}");
    let issues = rejected("[tuning]\nsemicircle_folders = \"on\"\n");
    assert_eq!(issues[0].kind, IssueKind::Type);
}

#[test]
fn keep_open_on_release_defaults_off_and_can_be_turned_on() {
    let (cfg, _) = ok("");
    assert!(!cfg.tuning.keep_open_on_release);
    let (cfg, issues) = ok("[tuning]\nkeep_open_on_release = true\n");
    assert!(cfg.tuning.keep_open_on_release);
    assert!(issues.is_empty(), "{issues:?}");
}

#[test]
fn out_of_range_tuning_falls_back_with_a_warning() {
    let (cfg, issues) = ok("[tuning]\ndead_zone = 900\ntap_ms = 0\nsettle_ms = 5\n");
    assert_eq!(cfg.tuning.dead_zone, 25.0);
    assert_eq!(cfg.tuning.tap_ms, 250);
    assert_eq!(cfg.tuning.settle_ms, 5);
    assert_eq!(issues.len(), 2);
    assert!(
        issues
            .iter()
            .all(|i| i.severity == Severity::Warning && i.kind == IssueKind::Range)
    );

    let (cfg, issues) = ok("[tuning]\nlaunch_at = 1.5\n");
    assert_eq!(cfg.tuning.launch_at, 0.15);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].path, "tuning.launch_at");
    assert_eq!(issues[0].kind, IssueKind::Range);
}

#[test]
fn pointer_speed_defaults_to_one_and_is_range_checked() {
    let (cfg, issues) = ok("");
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(cfg.tuning.pointer_speed, 1.0);
    let (cfg, issues) = ok("[tuning]
pointer_speed = 2.5
");
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(cfg.tuning.pointer_speed, 2.5);
    for bad in ["0.1", "4.5", "0.0", "-1.0"] {
        let (cfg, issues) = ok(&format!("[tuning]
pointer_speed = {bad}
"));
        assert_eq!(cfg.tuning.pointer_speed, 1.0, "{bad}");
        assert_eq!(issues.len(), 1, "{bad}: {issues:?}");
        assert_eq!(issues[0].path, "tuning.pointer_speed");
        assert_eq!(issues[0].kind, IssueKind::Range);
    }
}

#[test]
fn launch_at_is_read_and_a_dead_zone_beyond_it_is_allowed() {
    let (cfg, issues) = ok("[tuning]\nlaunch_at = 0.4\ndead_zone = 80\n");
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!((cfg.tuning.launch_at, cfg.tuning.dead_zone), (0.4, 80.0));
}

#[test]
fn the_old_launch_distance_still_loads_with_a_note_that_names_its_replacement() {
    let (cfg, issues) = ok("[tuning]\nlaunch_distance = 60\n");
    assert_eq!(cfg.tuning.launch_at, 0.15, "the old value is ignored");
    assert_eq!(issues.len(), 1);
    let i = &issues[0];
    assert_eq!((i.severity, i.kind), (Severity::Warning, IssueKind::UnknownKey));
    assert_eq!(i.path, "tuning.launch_distance");
    assert!(i.message.contains("launch_at"), "{}", i.message);
}

#[test]
fn the_old_veil_opacity_is_ignored_with_a_note_that_the_screen_is_never_dimmed() {
    let (_, issues) = ok("[theme.effect]\nveil_opacity = 0.5\n");
    assert_eq!(issues.len(), 1, "{issues:?}");
    let i = &issues[0];
    assert_eq!(i.severity, Severity::Warning);
    assert_eq!(i.path, "theme.effect.veil_opacity");
    assert!(i.message.contains("never dimmed"), "{}", i.message);
}

#[test]
fn unknown_keys_are_warnings_naming_the_path() {
    let text = menu_with(4, "")
        .replace(
            "hotkey = \"Ctrl+Alt+Space\"",
            "hotkey = \"Ctrl+Alt+Space\"\nsparkle = true",
        )
        .replace(
            "action = { type = \"open\", target = \"x0\" }",
            "action = { type = \"open\", target = \"x0\", wat = 1 }\nlabell = \"x\"",
        )
        + "[tuning]\ndead_zon = 3\n[theme.color]\naccent = \"#d33\"\nneon = \"#fff\"\n[theme.sparkles]\nx = 1\n[mystery]\na = 1\n";
    let (cfg, issues) = ok(&text);
    let paths: Vec<&str> = issues.iter().map(|i| i.path.as_str()).collect();
    for expected in [
        "menus.main.sparkle",
        "menus.main.slots[0].action.wat",
        "menus.main.slots[0].labell",
        "tuning.dead_zon",
        "theme.color.neon",
        "theme.sparkles",
        "mystery",
    ] {
        assert!(paths.contains(&expected), "missing {expected} in {paths:?}");
    }
    assert!(
        issues
            .iter()
            .all(|i| i.kind == IssueKind::UnknownKey && i.severity == Severity::Warning)
    );
    // Everything else still loads.
    assert!(cfg.menus["main"].slots.iter().all(|s| s.disabled.is_none()));
    assert_eq!(cfg.theme.color["accent"].as_str(), Some("#d33"));
}

#[test]
fn invalid_theme_values_are_dropped_with_a_warning() {
    let (cfg, issues) =
        ok("[theme.color]\naccent = \"red\"\nbg = \"#101010\"\n[theme.effect]\nfill_alpha = 3\n");
    assert!(!cfg.theme.color.contains_key("accent"));
    assert!(cfg.theme.color.contains_key("bg"));
    assert!(!cfg.theme.effect.contains_key("fill_alpha"));
    assert_eq!(issues.len(), 2);
}

#[test]
fn motion_values_out_of_range_are_dropped_with_a_warning() {
    let (cfg, issues) = ok(
        "[theme.motion]\nlift_ms = 150\nlift_px = 99\nfade_ms = \"slow\"\nopen_scale = 0.9\nfield_in_ms = 0\n",
    );
    assert!(cfg.theme.motion.contains_key("lift_ms"));
    assert!(cfg.theme.motion.contains_key("open_scale"));
    assert!(cfg.theme.motion.contains_key("field_in_ms"));
    assert!(!cfg.theme.motion.contains_key("lift_px"));
    assert!(!cfg.theme.motion.contains_key("fade_ms"));
    assert_eq!(issues.len(), 2);
    assert!(issues.iter().all(|i| i.kind == IssueKind::Range));
}

const OS_SLOT: &str = r#"
[menus.main]
hotkey = "Ctrl+Alt+Space"
[[menus.main.slots]]
id = "term"
action = { type = "run", exe = "wt.exe", args = ["-d", "."] }
[menus.main.slots.linux]
action = { type = "run", exe = "konsole" }
[[menus.main.slots]]
id = "a"
action = { type = "open", target = "a" }
[[menus.main.slots]]
id = "b"
action = { type = "open", target = "b" }
[[menus.main.slots]]
id = "c"
action = { type = "open", target = "c" }
"#;

fn run_exe(cfg: &Config, slot: usize) -> (String, Vec<String>) {
    match cfg.menus["main"].slots[slot].action.as_ref().unwrap() {
        ActionSpec::Run(r) => (r.exe.clone(), r.args.clone()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn per_os_variant_is_merged_over_the_base() {
    let win = parse(OS_SLOT, Os::Windows).unwrap();
    assert_eq!(
        run_exe(&win.config, 0),
        ("wt.exe".to_owned(), vec!["-d".to_owned(), ".".to_owned()])
    );
    assert!(win.issues.is_empty(), "{:?}", win.issues);

    let lin = parse(OS_SLOT, Os::Linux).unwrap();
    // Same `type`: merged, so args of the base survive.
    assert_eq!(run_exe(&lin.config, 0).0, "konsole");
    assert!(lin.issues.is_empty(), "{:?}", lin.issues);
}

#[test]
fn per_os_variant_with_another_type_replaces_the_action() {
    let text = OS_SLOT.replace(
        "action = { type = \"run\", exe = \"konsole\" }",
        "action = { type = \"open\", target = \"term://\" }",
    );
    let lin = parse(&text, Os::Linux).unwrap();
    assert!(lin.issues.is_empty(), "{:?}", lin.issues);
    assert!(matches!(
        lin.config.menus["main"].slots[0].action,
        Some(ActionSpec::Open { .. })
    ));
}

#[test]
fn slot_without_action_for_this_os_is_dimmed() {
    let text = r#"
[menus.main]
[[menus.main.slots]]
id = "only-linux"
[menus.main.slots.linux]
action = { type = "run", exe = "konsole" }
[[menus.main.slots]]
id = "a"
action = { type = "open", target = "a" }
[[menus.main.slots]]
id = "b"
action = { type = "open", target = "b" }
[[menus.main.slots]]
id = "c"
action = { type = "open", target = "c" }
"#;
    let win = parse(text, Os::Windows).unwrap();
    let slot = &win.config.menus["main"].slots[0];
    assert!(slot.action.is_none());
    assert!(slot.disabled.as_deref().unwrap().contains("windows"));
    assert_eq!(win.issues[0].kind, IssueKind::MissingVariant);
    assert!(
        win.config.menus["main"].slots[1..]
            .iter()
            .all(|s| s.disabled.is_none())
    );

    let lin = parse(text, Os::Linux).unwrap();
    assert!(lin.config.menus["main"].slots[0].disabled.is_none());
    assert!(lin.issues.is_empty(), "{:?}", lin.issues);
}

fn with_run(exe: &str, args: &str) -> String {
    menu_with(4, "").replace(
        "action = { type = \"open\", target = \"x0\" }",
        &format!("action = {{ type = \"run\", exe = \"{exe}\", args = [{args}] }}"),
    )
}

#[test]
fn bat_and_cmd_with_placeholders_are_refused() {
    for exe in ["tool.bat", "TOOL.CMD", "C:\\\\x\\\\go.cmd"] {
        for arg in ["\"{query}\"", "\"--q={selection}\""] {
            let (cfg, issues) = ok(&with_run(exe, arg));
            let slot = &cfg.menus["main"].slots[0];
            assert!(
                slot.disabled.as_deref().unwrap().contains("HAVEN_QUERY"),
                "{exe} {arg}"
            );
            assert!(issues.iter().any(|i| i.kind == IssueKind::BatPlaceholder));
            assert!(
                cfg.menus["main"].slots[1..]
                    .iter()
                    .all(|s| s.disabled.is_none())
            );
        }
    }
}

#[test]
fn bat_without_placeholders_and_exe_with_placeholders_are_fine() {
    for (exe, arg) in [
        ("tool.bat", "\"plain\""),
        ("tool.exe", "\"{query}\""),
        ("tool.cmd", ""),
    ] {
        let (cfg, issues) = ok(&with_run(exe, arg));
        assert!(cfg.menus["main"].slots[0].disabled.is_none(), "{exe} {arg}");
        assert!(issues.is_empty(), "{issues:?}");
    }
}

#[test]
fn bat_placeholder_is_found_inside_chains() {
    let text = menu_with(4, "").replace(
        "action = { type = \"open\", target = \"x0\" }",
        "action = { type = \"chain\", steps = [{ type = \"open\", target = \"a\" }, { type = \"run\", exe = \"x.bat\", args = [\"{selection}\"] }] }",
    );
    let (cfg, issues) = ok(&text);
    assert!(cfg.menus["main"].slots[0].disabled.is_some());
    assert!(issues.iter().any(|i| i.kind == IssueKind::BatPlaceholder));
}

#[test]
fn all_action_variants_deserialize() {
    let text = r#"
[menus.main]
[[menus.main.slots]]
id = "run"
action = { type = "run", exe = "a.exe", args = ["x"], cwd = "~", env = { K = "v" }, window = "hidden", elevate = true, if_running = "focus", wait = true, detach = false, shell = "pwsh", stdout = "toast" }
[[menus.main.slots]]
id = "text"
action = { type = "text", text = "hello" }
[[menus.main.slots]]
id = "keys"
action = { type = "keys", keys = "Ctrl+C" }
[[menus.main.slots]]
id = "plugin"
action = { type = "plugin", plugin = "demo", action = "hello", params = { n = 1, s = "x", l = [1, 2] } }
[[menus.main.slots]]
id = "builtin"
action = { type = "builtin", name = "search", scope = "d" }
[[menus.main.slots]]
id = "chain"
action = { type = "chain", steps = [{ type = "open", target = "x" }, { type = "text", text = "y" }] }
[plugins]
dir = "plugins"
[plugins.demo]
enabled = false
greeting = "hi"
[apps."game.exe"]
exclusive = "blind"
pointer = "raw"
typing = "on"
"#;
    let (cfg, issues) = ok(text);
    assert!(issues.is_empty(), "{issues:?}");
    assert!(cfg.menus["main"].slots.iter().all(|s| s.disabled.is_none()));
    assert_eq!(cfg.plugins.dir.as_deref(), Some("plugins"));
    assert!(!cfg.plugins.entries["demo"].enabled);
    assert_eq!(
        cfg.plugins.entries["demo"].settings["greeting"].as_str(),
        Some("hi")
    );
    assert!(cfg.apps.contains_key("game.exe"));
    let json = serde_json::to_string(&cfg).unwrap();
    assert!(json.contains("\"type\":\"run\""));
}

#[test]
fn slots_know_their_line_in_the_file() {
    let text = "version = 1\n\
[menus.main]\n\
hotkey = \"Ctrl+Alt+Space\"\n\
[[menus.main.slots]]\n\
id = \"a\"\n\
action = { type = \"run\", exe = \"a.exe\" }\n\
[[menus.main.slots]]\n\
id = \"sub\"\n\
action = { type = \"submenu\", items = [\n\
  { id = \"s0\", action = { type = \"run\", exe = \"x.exe\" } },\n\
  { id = \"s1\", action = { type = \"run\", exe = \"x.exe\" } },\n\
  { id = \"s2\", action = { type = \"run\", exe = \"x.exe\" } },\n\
  { id = \"s3\", action = { type = \"run\", exe = \"x.exe\" } },\n\
] }\n\
[[menus.main.slots]]\n\
id = \"c\"\n\
action = { type = \"run\", exe = \"c.exe\" }\n\
[[menus.main.slots]]\n\
id = \"d\"\n\
action = { type = \"run\", exe = \"d.exe\" }\n";
    let (cfg, _) = ok(text);
    let slots = &cfg.menus["main"].slots;
    let lines: Vec<_> = slots.iter().map(|s| s.line).collect();
    // the header line of each slot table, or its first key
    assert!(matches!(lines[0], Some(4 | 5)), "{lines:?}");
    assert!(matches!(lines[1], Some(7 | 8)), "{lines:?}");
    assert!(matches!(lines[2], Some(15 | 16)), "{lines:?}");
    assert!(matches!(lines[3], Some(18 | 19)), "{lines:?}");
    let Some(haven_api::ActionSpec::Submenu { items }) = &slots[1].action else {
        panic!("submenu")
    };
    assert_eq!(items[0].line, Some(10));
    assert_eq!(items[3].line, Some(13));
}

fn two_menus(a: &str, b: &str) -> String {
    let mut text = String::new();
    for (i, hk) in [a, b].into_iter().enumerate() {
        let _ = writeln!(text, "[menus.m{i}]
hotkey = {hk:?}");
        for n in 0..4 {
            let _ = writeln!(
                text,
                "[[menus.m{i}.slots]]
id = \"s{n}\"
action = {{ type = \"open\", target = \"x\" }}"
            );
        }
    }
    text
}

#[test]
fn single_key_hotkeys_are_valid() {
    let p = parse(&two_menus("`", "F13"), Os::Windows).expect("loads");
    assert!(p.issues.is_empty(), "{:?}", p.issues);
    assert_eq!(p.config.menus["m0"].hotkey.as_deref(), Some("`"));
    assert!(p.config.menus["m0"].disabled.is_none());
    assert!(p.config.menus["m1"].disabled.is_none());
}

#[test]
fn a_named_key_and_its_character_are_the_same_hotkey() {
    let p = parse(&two_menus("`", "OemTilde"), Os::Windows).expect("loads");
    assert!(kinds(&p.issues).contains(&IssueKind::Duplicate), "{:?}", p.issues);
    assert!(p.config.menus["m1"].disabled.is_some());
}

#[test]
fn a_modifier_alone_is_not_a_hotkey() {
    let p = parse(&two_menus("Ctrl", "F13"), Os::Windows).expect("loads");
    assert!(p.config.menus["m0"].disabled.is_some());
}

#[test]
fn quick_key_is_ignored_with_a_warning() {
    let text = menu_with(4, "").replace("id = \"s1\"", "id = \"s1\"\nquick_key = \"1\"");
    let (cfg, issues) = ok(&text);
    assert!(cfg.menus["main"].slots.iter().all(|s| s.disabled.is_none()));
    let w: Vec<_> = issues.iter().filter(|i| i.path.ends_with(".quick_key")).collect();
    assert_eq!(w.len(), 1, "{issues:?}");
    assert!(w[0].message.contains("no longer used"));
}

#[test]
fn search_section_has_defaults_and_is_validated() {
    let (cfg, issues) = ok(&menu_with(4, ""));
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(cfg.search.max_rows, 8);
    let direct = if cfg!(target_os = "linux") { "Win+Shift+Space" } else { "Win+`" };
    assert_eq!(cfg.search.direct_hotkey, direct);
    assert_eq!(cfg.search.plugin_order, Vec::<String>::new());
    let text = format!(
        "[search]\nplugin_order = [\"b\", \"a\"]\nmax_rows = 0\ndirect_hotkey = \"Ctrl+Alt+F\"\ndirect_position = \"center\"\n{}",
        menu_with(4, "")
    );
    let (cfg, issues) = ok(&text);
    assert_eq!(cfg.search.plugin_order, vec!["b", "a"]);
    assert_eq!(cfg.search.direct_hotkey, "Ctrl+Alt+F");
    assert_eq!(cfg.search.direct_position, haven_api::config::DirectPosition::Centre);
    assert_eq!(cfg.search.max_rows, 8, "out of range: the default");
    assert!(issues.iter().any(|i| i.path == "search.max_rows"), "{issues:?}");
}

#[test]
fn pause_keys_parse_and_reject_unknown_values() {
    let plain = parse(&menu_with(4, ""), Os::Linux).unwrap().config;
    assert_eq!(plain.tuning.pause_in_fullscreen, PauseIn::Off);
    for (word, value) in [("off", PauseIn::Off), ("games", PauseIn::Games)] {
        let text = menu_with(4, &format!("[tuning]\npause_in_fullscreen = \"{word}\"\n"));
        let config = parse(&text, Os::Linux).unwrap().config;
        assert_eq!(config.tuning.pause_in_fullscreen, value);
    }

    let set = menu_with(
        4,
        "[tuning]\npause_in_fullscreen = \"all\"\n[apps.\"game.exe\"]\nfullscreen = \"work\"\n\
         [apps.\"film.exe\"]\nfullscreen = \"pause\"\n[apps.\"other.exe\"]\ntyping = \"off\"\n",
    );
    let config = parse(&set, Os::Linux).unwrap().config;
    assert_eq!(config.tuning.pause_in_fullscreen, PauseIn::All);
    assert_eq!(config.apps["game.exe"].fullscreen, Some(FullscreenMode::Work));
    assert_eq!(config.apps["film.exe"].fullscreen, Some(FullscreenMode::Pause));
    assert_eq!(config.apps["other.exe"].fullscreen, None);

    for (text, path) in [
        (
            "[apps.\"game.exe\"]\nfullscreen = \"maybe\"\n",
            "apps.game.exe.fullscreen",
        ),
        (
            "[tuning]\npause_in_fullscreen = \"yes\"\n",
            "tuning.pause_in_fullscreen",
        ),
    ] {
        let issues = rejected(text);
        assert!(
            issues
                .iter()
                .any(|i| i.kind == IssueKind::Type && i.path == path),
            "{issues:?}"
        );
    }
}

#[test]
fn app_hook_hotkeys_parses_on_off_and_rejects_invalid() {
    for (val, expected) in [
        ("off", haven_api::HookHotkeysMode::Off),
        ("on", haven_api::HookHotkeysMode::On),
    ] {
        let text = format!("[apps.\"game.exe\"]\nhook_hotkeys = \"{val}\"\n{}", menu_with(4, ""));
        let (cfg, issues) = ok(&text);
        assert!(issues.is_empty(), "{val}: {issues:?}");
        assert_eq!(cfg.apps["game.exe"].hook_hotkeys, Some(expected));
    }

    let issues = rejected("[apps.\"game.exe\"]\nhook_hotkeys = \"maybe\"\n");
    assert!(
        issues
            .iter()
            .any(|i| i.kind == IssueKind::Type && i.path == "apps.game.exe.hook_hotkeys"),
        "{issues:?}"
    );
}

#[test]
fn the_centre_of_a_menu_is_empty_unless_it_says_music() {
    let centre = |line: &str| {
        let (cfg, issues) = ok(&menu_with(4, &format!("[menus.other]\n{line}\n")));
        assert!(issues.iter().all(|i| i.kind != IssueKind::UnknownKey), "{issues:?}");
        cfg.menus["other"].centre
    };
    assert_eq!(centre(""), MenuCentre::Empty);
    assert_eq!(centre("centre = \"empty\""), MenuCentre::Empty);
    assert_eq!(centre("centre = \"music\""), MenuCentre::Music);
    assert_eq!(centre("center = \"music\""), MenuCentre::Music);
}

#[test]
fn a_wrong_centre_is_reported_like_a_wrong_position() {
    for line in ["centre = \"clock\"", "centre = 1", "center = \"clock\"", "centre = \"music\"\ncenter = \"music\""] {
        let issues = rejected(&format!("[menus.main]\n{line}\n"));
        assert_eq!(kinds(&issues), [IssueKind::Type], "{line}");
        assert!(issues[0].path.starts_with("menus.main"), "{line}: {issues:?}");
    }
}

#[test]
fn a_smaller_wheel_has_no_centre_of_its_own() {
    let extra = "[[menus.main.slots]]\nid = \"more\"\n[menus.main.slots.action]\ntype = \"submenu\"\n\
                 centre = \"music\"\nitems = [{ id = \"a\", action = { type = \"builtin\", name = \"back\" } }]\n";
    let (_, issues) = ok(&menu_with(4, extra));
    let unknown: Vec<&str> = issues
        .iter()
        .filter(|i| i.kind == IssueKind::UnknownKey)
        .map(|i| i.path.as_str())
        .collect();
    assert_eq!(unknown.len(), 1, "{issues:?}");
    assert!(unknown[0].ends_with("action.centre"), "{issues:?}");
}

#[test]
fn menus_remember_their_place_in_the_text() {
    let mut text = String::from("[tuning]\nsame_hotkey = \"next\"\n");
    // `zed` is written through its slot tables only; `b` has its theme before its own table.
    for (header, menu) in [("", "zed"), ("[menus.b.theme.ring]\n[menus.b]\n", "b"), ("[menus.a]\n", "a")] {
        text.push_str(header);
        for n in 0..4 {
            let _ = writeln!(
                text,
                "[[menus.{menu}.slots]]\nid = \"s{n}\"\naction = {{ type = \"open\", target = \"x\" }}"
            );
        }
    }
    let (cfg, _) = ok(&text);
    assert_eq!(cfg.tuning.same_hotkey, haven_api::SameHotkey::Next);
    let places: Vec<_> = ["zed", "b", "a"].iter().map(|m| cfg.menus[*m].place).collect();
    assert_eq!(places, [Some(0), Some(1), Some(2)]);
}

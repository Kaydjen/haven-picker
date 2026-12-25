//! The reference file (`config-reference.toml`) is the one place that explains every setting.
//! These tests keep it complete and correct, and keep the starter `config.toml` inside it.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::time::Duration;

use haven_api::{Os, THEME_SECTIONS, Tuning};
use haven_config::io::{ConfigDirs, ConfigEvent, watch, write_reference};
use haven_config::keys::{APP, MENU, SLOT, TOP, TUNING, action_keys};
use haven_config::{CONFIG_REFERENCE_TOML as REFERENCE, STARTER_CONFIG_TOML, parse};
use tempfile::tempdir;

/// `# key = value` or `# [header]`: a setting written as a comment.
fn is_setting_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("# ") else {
        return false;
    };
    if rest.starts_with('[') {
        return true;
    }
    let key_end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '"')))
        .unwrap_or(rest.len());
    key_end > 0 && rest[key_end..].starts_with(" = ")
}

/// The reference with its setting lines uncommented. The part before the first commented
/// header holds the defaults of `[tuning]` and `[theme.*]`; after it come examples. With
/// `examples` false only the defaults are uncommented.
fn uncommented(examples: bool) -> String {
    let mut in_examples = false;
    let mut out = String::new();
    for line in REFERENCE.lines() {
        if line.starts_with("# [") {
            in_examples = true;
        }
        if is_setting_line(line) && (examples || !in_examples) {
            out.push_str(&line[2..]);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// The text of one section: from its (active) header to the next header.
fn section<'a>(text: &'a str, header: &str) -> &'a str {
    let start = text.find(&format!("\n{header}\n")).unwrap_or_else(|| panic!("no {header}"));
    let body = &text[start + 1..];
    let end = body[header.len()..]
        .find("\n[")
        .map_or(body.len(), |e| e + header.len());
    &body[..end]
}

fn has_setting(text: &str, key: &str) -> bool {
    text.lines().any(|l| {
        let l = l.strip_prefix("# ").unwrap_or(l);
        l.starts_with(&format!("{key} = "))
    })
}

fn mentions(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        let edge = |c: Option<char>| !c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        edge(before) && edge(after)
    })
}

#[test]
fn every_key_the_parser_knows_is_in_the_reference() {
    let defaults = uncommented(false);
    for key in TUNING {
        assert!(has_setting(section(&defaults, "[tuning]"), key), "tuning.{key}");
    }
    for (name, tokens) in THEME_SECTIONS {
        let body = section(&defaults, &format!("[theme.{name}]"));
        for token in *tokens {
            assert!(has_setting(body, token), "theme.{name}.{token}");
        }
    }
    assert!(has_setting(section(&defaults, "[theme]"), "name"));
    for key in TOP {
        let found = match *key {
            "version" => has_setting(REFERENCE, "version"),
            // A CRLF checkout (core.autocrlf) puts \r before the newlines.
            "tuning" | "theme" => REFERENCE.replace("\r\n", "\n").contains(&format!("\n[{key}]\n")),
            "menus" => REFERENCE.contains("# [menus.example]"),
            "apps" => REFERENCE.contains("# [apps.\"game.exe\"]"),
            "plugins" => REFERENCE.contains("# [plugins]"),
            "search" => REFERENCE.contains("# [search]"),
            other => panic!("top-level key `{other}` is new: document it and list it here"),
        };
        assert!(found, "top-level `{key}`");
    }
    let examples = uncommented(true);
    for key in MENU.iter().filter(|k| **k != "slots" && **k != "theme") {
        assert!(has_setting(REFERENCE, key), "menus.<name>.{key}");
    }
    assert!(REFERENCE.contains("# [menus.example.theme.color]"));
    assert!(REFERENCE.contains("# [[menus.example.slots]]"));
    for key in SLOT {
        assert!(has_setting(REFERENCE, key), "slot {key}");
    }
    for key in APP {
        assert!(has_setting(REFERENCE, key), "apps.<exe>.{key}");
    }
    for kind in [
        "run", "open", "keys", "text", "chain", "submenu", "builtin", "plugin",
    ] {
        assert!(
            REFERENCE.contains(&format!("type = \"{kind}\"")),
            "action type {kind}"
        );
        for field in action_keys(kind).iter().filter(|k| **k != "type") {
            let explained = REFERENCE
                .lines()
                .any(|l| l.strip_prefix("#   ").is_some_and(|l| l.starts_with(&format!("{field} "))));
            assert!(explained, "action `{kind}` field `{field}` is not explained");
        }
    }
    for name in [
        "settings",
        "config_reference",
        "reload",
        "show_log",
        "quit",
        "search",
        "back",
    ] {
        assert!(
            REFERENCE.contains(&format!("\"{name}\"")),
            "builtin name {name}"
        );
        assert!(
            examples.contains("type = \"builtin\""),
            "builtin example is present"
        );
    }
    for os in ["linux", "windows"] {
        assert!(mentions(REFERENCE, os), "{os} variant");
    }
}

#[test]
fn the_defaults_written_in_the_reference_are_the_real_defaults() {
    let text = uncommented(false);
    let p = parse(&text, Os::Windows).expect("the reference parses");
    assert!(p.issues.is_empty(), "{:?}", p.issues);
    assert_eq!(p.config.tuning, Tuning::default());
    assert!(p.config.menus.is_empty());
    // every theme token has a line, so every token ended up in the parsed theme
    let theme = &p.config.theme;
    for (name, tokens) in THEME_SECTIONS {
        let mut theme = theme.clone();
        let table = theme.section_mut(name).unwrap();
        for token in *tokens {
            assert!(table.contains_key(*token), "theme.{name}.{token}");
        }
    }
}

#[test]
fn the_examples_in_the_reference_are_valid_settings() {
    let text = uncommented(true);
    for os in [Os::Windows, Os::Linux] {
        let p = parse(&text, os).expect("the examples parse");
        // `quick_key` is documented as unused: its example line only draws the warning
        let issues: Vec<_> = p.issues.iter().filter(|i| !i.path.ends_with(".quick_key")).collect();
        assert!(issues.is_empty(), "{os:?}: {issues:?}");
        let menu = &p.config.menus["example"];
        assert!(menu.disabled.is_none());
        assert!(menu.slots.iter().all(|s| s.disabled.is_none()));
        assert_eq!(menu.centre, haven_api::MenuCentre::Empty);
        assert!(text.contains("\ncentre = \"empty\"\n"));
        assert!(text.contains("\"music\"") && text.contains("\"center\""));
        assert!(p.config.apps.contains_key("game.exe"));
        assert!(p.config.plugins.entries.contains_key("demo"));
    }
}

#[test]
fn the_reference_lines_are_short() {
    for (i, line) in REFERENCE.lines().enumerate() {
        let is_example_code = is_setting_line(line);
        assert!(
            is_example_code || line.chars().count() <= 90,
            "line {} is {} characters: {line}",
            i + 1,
            line.chars().count()
        );
    }
}

#[test]
fn the_starter_config_is_clean_and_uses_only_documented_keys() {
    for os in [Os::Windows, Os::Linux, Os::Other] {
        let p = parse(STARTER_CONFIG_TOML, os).expect("the starter config parses");
        assert!(p.issues.is_empty(), "{os:?}: {:?}", p.issues);
    }
    let table: toml::Table = STARTER_CONFIG_TOML.parse().unwrap();
    let mut keys = Vec::new();
    collect_keys(&toml::Value::Table(table), &mut keys);
    assert!(keys.len() > 5);
    for key in keys {
        assert!(mentions(REFERENCE, &key), "`{key}` is not in the reference");
    }
    assert!(STARTER_CONFIG_TOML.contains("config-reference.toml"));
    assert!(STARTER_CONFIG_TOML.contains("\"Config reference\""));
}

fn collect_keys(value: &toml::Value, out: &mut Vec<String>) {
    match value {
        toml::Value::Table(t) => {
            for (k, v) in t {
                // menu names are the user's own
                if k != "main" {
                    out.push(k.clone());
                }
                collect_keys(v, out);
            }
        }
        toml::Value::Array(a) => a.iter().for_each(|v| collect_keys(v, out)),
        _ => {}
    }
}

#[test]
fn the_reference_is_written_once_and_not_again_while_it_is_the_same() {
    let tmp = tempdir().unwrap();
    let dirs = ConfigDirs::new(tmp.path().join("haven"));
    assert!(write_reference(&dirs).unwrap());
    assert_eq!(fs::read_to_string(dirs.reference_file()).unwrap(), REFERENCE);
    let before = fs::metadata(dirs.reference_file()).unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert!(!write_reference(&dirs).unwrap());
    let after = fs::metadata(dirs.reference_file()).unwrap().modified().unwrap();
    assert_eq!(before, after, "an unchanged reference is not written again");
    assert!(!dirs.config_file().exists(), "config.toml is never created by it");

    // an edited or older reference is put right again
    fs::write(dirs.reference_file(), "old text\n").unwrap();
    assert!(write_reference(&dirs).unwrap());
    assert_eq!(fs::read_to_string(dirs.reference_file()).unwrap(), REFERENCE);
}

#[test]
fn the_reference_never_touches_config_toml() {
    let tmp = tempdir().unwrap();
    let dirs = ConfigDirs::new(tmp.path());
    fs::write(dirs.config_file(), "# mine\n").unwrap();
    assert!(write_reference(&dirs).unwrap());
    assert_eq!(fs::read_to_string(dirs.config_file()).unwrap(), "# mine\n");
}

#[test]
fn writing_the_reference_does_not_trigger_a_reload() {
    let tmp = tempdir().unwrap();
    let dirs = ConfigDirs::new(tmp.path());
    fs::write(dirs.config_file(), "version = 1\n").unwrap();
    let (_w, rx) = watch(tmp.path(), Duration::from_millis(100)).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    while rx.try_recv().is_ok() {}

    assert!(write_reference(&dirs).unwrap());
    fs::write(dirs.reference_file(), "edited by mistake\n").unwrap();
    assert!(write_reference(&dirs).unwrap());
    assert!(
        rx.recv_timeout(Duration::from_millis(800)).is_err(),
        "the reference must not start a reload"
    );

    fs::write(dirs.config_file(), "version = 1\n# edited\n").unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        ConfigEvent::Changed
    );
}

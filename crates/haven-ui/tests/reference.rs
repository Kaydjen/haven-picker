//! The look defaults written in `config-reference.toml` are the ones the renderer really uses.

use haven_api::{Os, THEME_SECTIONS};
use haven_config::{CONFIG_REFERENCE_TOML, parse};
use haven_ui::Theme;

/// The `[theme.*]` part of the reference with its `# key = value` lines uncommented.
fn theme_defaults() -> String {
    let mut out = String::new();
    for line in CONFIG_REFERENCE_TOML.lines() {
        if line.starts_with("# [") {
            break;
        }
        let setting = line.strip_prefix("# ").is_some_and(|rest| {
            rest.split_once(" = ")
                .is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        });
        out.push_str(if setting { &line[2..] } else { line });
        out.push('\n');
    }
    out
}

#[test]
fn the_reference_defaults_resolve_to_the_default_theme() {
    let parsed = parse(&theme_defaults(), Os::Windows).expect("the reference parses");
    assert!(parsed.issues.is_empty(), "{:?}", parsed.issues);
    assert_eq!(Theme::resolve(&parsed.config.theme), Theme::default());
}

#[test]
fn every_theme_token_has_a_line_in_the_reference() {
    let text = theme_defaults();
    for (section, tokens) in THEME_SECTIONS {
        let header = format!("\n[theme.{section}]\n");
        let start = text.find(&header).unwrap_or_else(|| panic!("no [theme.{section}]"));
        let body = &text[start + header.len()..];
        let body = &body[..body.find("\n[").unwrap_or(body.len())];
        for token in *tokens {
            assert!(
                body.lines().any(|l| l.starts_with(&format!("{token} = "))),
                "theme.{section}.{token} is missing in the reference"
            );
        }
    }
}

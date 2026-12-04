//! `parse(&str) -> Result<Parsed, Vec<Issue>>`: TOML text to the api `Config` plus diagnostics.

use haven_api::{CONFIG_VERSION, Config, Issue, IssueKind, Os, Scope};
use toml::{Table, Value};

use crate::{keys, lines, merge, validate};

/// A usable configuration and the non-fatal issues found while loading it.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub config: Config,
    pub issues: Vec<Issue>,
}

/// Parse and validate `text` for `os`.
///
/// `Err` means the file is rejected (syntax error, wrong type, unsupported version). `Ok` may
/// still carry warnings and menu/slot issues; the affected items have `disabled` set.
pub fn parse(text: &str, os: Os) -> Result<Parsed, Vec<Issue>> {
    let mut root: Table = match text.parse() {
        Ok(t) => t,
        Err(e) => {
            let mut issue =
                Issue::error(IssueKind::Syntax, Scope::File, "", e.message().to_owned());
            if let Some(span) = e.span() {
                let (line, col) = line_col(text, span.start);
                issue = issue.at(line, col);
            }
            return Err(vec![issue]);
        }
    };

    if let Some(version) = root.get("version") {
        match version.as_integer() {
            Some(v) if v == i64::from(CONFIG_VERSION) => {}
            Some(v) => {
                return Err(vec![Issue::error(
                    IssueKind::Version,
                    Scope::File,
                    "version",
                    format!(
                        "unsupported config version {v}; this build reads version {CONFIG_VERSION}"
                    ),
                )]);
            }
            None => {
                return Err(vec![Issue::error(
                    IssueKind::Type,
                    Scope::File,
                    "version",
                    "`version` must be an integer",
                )]);
            }
        }
    }

    merge::apply_os(&mut root, os);

    let mut issues = Vec::new();
    keys::check(&root, &mut issues);

    let mut config: Config = match serde_path_to_error::deserialize(Value::Table(root)) {
        Ok(c) => c,
        Err(e) => {
            let path = e.path().to_string();
            let path = if path == "." { String::new() } else { path };
            return Err(vec![Issue::error(
                IssueKind::Type,
                Scope::File,
                path,
                e.inner().to_string(),
            )]);
        }
    };

    lines::fill_slot_lines(text, &mut config);
    validate::validate(&mut config, os, &mut issues);
    Ok(Parsed { config, issues })
}

fn line_col(text: &str, offset: usize) -> (u32, u32) {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line as u32, col as u32)
}

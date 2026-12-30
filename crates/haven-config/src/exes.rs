//! Dims slots whose program cannot be found. Runs when a configuration is loaded (never when a
//! menu opens); the lookup itself is a platform service (`ExecutableFinder`), so this stays pure.

use haven_api::{ActionSpec, Config, ExecutableFinder, Issue, IssueKind, Scope, Slot};

/// An `exe` the finder can judge: a path or a bare program name. URIs (`mailto:`, `shell:...`),
/// placeholders and variables are left alone: the shell resolves those at run time.
pub fn checkable(exe: &str) -> bool {
    let exe = exe.trim();
    if exe.is_empty() || exe.contains(['{', '%', '$']) || exe.starts_with('~') {
        return false;
    }
    // `scheme:` with at least two letters is a URI; one letter is a drive.
    if let Some((scheme, _)) = exe.split_once(':')
        && scheme.len() >= 2
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return false;
    }
    true
}

/// The first program of `action` that is not found.
fn missing(action: &ActionSpec, finder: &dyn ExecutableFinder) -> Option<String> {
    match action {
        ActionSpec::Run(run) if run.shell.is_none() => {
            let exe = run.exe.trim().trim_matches('"');
            (checkable(exe) && !finder.exists(exe)).then(|| exe.to_owned())
        }
        ActionSpec::Chain { steps } => steps.iter().find_map(|s| missing(s, finder)),
        _ => None,
    }
}

fn walk(
    menu: &str,
    slots: &mut [Slot],
    finder: &dyn ExecutableFinder,
    found: &mut Vec<Issue>,
    path: &str,
) {
    for (i, slot) in slots.iter_mut().enumerate() {
        let here = format!("{path}[{i}]");
        match &mut slot.action {
            Some(ActionSpec::Submenu { items }) => {
                walk(menu, items, finder, found, &format!("{here}.action.items"));
            }
            Some(action) => {
                if let Some(exe) = missing(action, finder) {
                    let reason = format!("not found: {exe}");
                    found.push(Issue::warning(
                        IssueKind::MissingProgram,
                        Scope::Slot {
                            menu: menu.to_owned(),
                            slot: slot.id.clone(),
                        },
                        format!("{here}.action"),
                        reason.clone(),
                    ));
                    if slot.disabled.is_none() {
                        slot.disabled = Some(reason);
                    }
                }
            }
            None => {}
        }
    }
}

/// Dims every slot of `config` whose `run` program is not found, with the reason
/// `not found: <exe>`. A slot that is already dim keeps its first reason. Returns one warning
/// per slot dimmed.
pub fn dim_missing_executables(config: &mut Config, finder: &dyn ExecutableFinder) -> Vec<Issue> {
    let mut found = Vec::new();
    for (id, menu) in &mut config.menus {
        walk(id, &mut menu.slots, finder, &mut found, &format!("menus.{id}.slots"));
    }
    found
}

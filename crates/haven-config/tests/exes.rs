//! Slots whose program is not found come out dim, with the reason, at load time.

use std::collections::BTreeSet;
use std::fmt::Write;

use haven_api::{Config, ExecutableFinder, IssueKind, Os, Severity};
use haven_config::io::{ConfigDirs, Loaded, load_with};
use haven_config::{dim_missing_executables, parse};

/// A machine where only the listed programs exist.
struct Machine(BTreeSet<&'static str>);

impl ExecutableFinder for Machine {
    fn exists(&self, exe: &str) -> bool {
        self.0.contains(exe)
    }
}

fn menu(actions: &[&str]) -> String {
    let mut s = String::from("[menus.main]\nhotkey = \"Ctrl+Alt+Space\"\n");
    for (i, a) in actions.iter().enumerate() {
        let _ = write!(s, "[[menus.main.slots]]\nid = \"s{i}\"\naction = {a}\n");
    }
    s
}

fn run(exe: &str) -> String {
    format!("{{ type = \"run\", exe = {exe:?} }}")
}

fn load(text: &str) -> Config {
    parse(text, Os::Windows).expect("loads").config
}

fn reasons(c: &Config) -> Vec<Option<String>> {
    c.menus["main"].slots.iter().map(|s| s.disabled.clone()).collect()
}

#[test]
fn a_missing_program_dims_its_slot_with_the_reason() {
    let mut c = load(&menu(&[&run("wt.exe"), &run("notepad.exe"), &run("a.exe"), &run("b.exe")]));
    let machine = Machine(["notepad.exe", "a.exe", "b.exe"].into());
    let issues = dim_missing_executables(&mut c, &machine);
    assert_eq!(
        reasons(&c),
        vec![Some("not found: wt.exe".to_owned()), None, None, None]
    );
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].kind, IssueKind::MissingProgram);
    assert_eq!(issues[0].severity, Severity::Warning);
    assert_eq!(issues[0].path, "menus.main.slots[0].action");
}

#[test]
fn what_cannot_be_checked_is_never_dimmed() {
    let none = Machine(BTreeSet::new());
    let mut c = load(&menu(&[
        "{ type = \"open\", target = \"nowhere.txt\" }",
        &run("mailto:someone@example.com"),
        &run("shell:Downloads"),
        &run("ms-settings:display"),
        &run("%ComSpec%"),
        &run("{query}.exe"),
        "{ type = \"run\", exe = \"gone.exe\", shell = \"cmd\" }",
        "{ type = \"builtin\", name = \"quit\" }",
    ]));
    let issues = dim_missing_executables(&mut c, &none);
    assert!(issues.is_empty(), "{issues:?}");
    assert!(reasons(&c).iter().all(Option::is_none), "{:?}", reasons(&c));
}

#[test]
fn a_drive_path_is_checked_like_any_path() {
    let none = Machine(BTreeSet::new());
    let mut c = load(&menu(&[&run("C:/Tools/x.exe"), &run("a.exe"), &run("b.exe"), &run("c.exe")]));
    dim_missing_executables(&mut c, &none);
    assert_eq!(reasons(&c)[0].as_deref(), Some("not found: C:/Tools/x.exe"));
}

#[test]
fn chains_and_submenus_are_looked_into() {
    let sub = "{ type = \"submenu\", items = [\
        { id = \"i0\", action = { type = \"run\", exe = \"gone.exe\" } },\
        { id = \"i1\", action = { type = \"run\", exe = \"a.exe\" } },\
        { id = \"i2\", action = { type = \"run\", exe = \"a.exe\" } },\
        { id = \"i3\", action = { type = \"run\", exe = \"a.exe\" } } ] }";
    let chain = "{ type = \"chain\", steps = [\
        { type = \"run\", exe = \"a.exe\" }, { type = \"run\", exe = \"lost.exe\" } ] }";
    let mut c = load(&menu(&[sub, chain, &run("a.exe"), &run("a.exe")]));
    let issues = dim_missing_executables(&mut c, &Machine(["a.exe"].into()));
    assert_eq!(issues.len(), 2, "{issues:?}");
    let Some(haven_api::ActionSpec::Submenu { items }) = &c.menus["main"].slots[0].action else {
        panic!("submenu")
    };
    assert_eq!(items[0].disabled.as_deref(), Some("not found: gone.exe"));
    assert!(items[1].disabled.is_none());
    assert_eq!(
        c.menus["main"].slots[1].disabled.as_deref(),
        Some("not found: lost.exe")
    );
    assert!(c.menus["main"].slots[0].disabled.is_none(), "the submenu slot itself stays usable");
}

#[test]
fn a_slot_that_is_dim_already_keeps_its_first_reason() {
    let mut c = load(&menu(&[
        "{ type = \"run\", exe = \"gone.bat\", args = [\"{query}\"] }",
        &run("a.exe"),
        &run("a.exe"),
        &run("a.exe"),
    ]));
    let before = reasons(&c)[0].clone();
    assert!(before.is_some());
    dim_missing_executables(&mut c, &Machine(["a.exe"].into()));
    assert_eq!(reasons(&c)[0], before);
}

#[test]
fn loading_a_file_dims_through_the_finder() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        menu(&[&run("wt.exe"), &run("a.exe"), &run("a.exe"), &run("a.exe")]),
    )
    .unwrap();
    let dirs = ConfigDirs::new(dir.path());
    let loaded = load_with(&dirs, Os::Windows, &Machine(["a.exe"].into()));
    assert_eq!(reasons(&loaded.config)[0].as_deref(), Some("not found: wt.exe"));
    assert!(loaded.issues.iter().any(|i| i.kind == IssueKind::MissingProgram));
}

#[allow(clippy::unwrap_used)]
fn first_run_terminal(machine: &Machine) -> (String, Loaded) {
    let dir = tempfile::tempdir().unwrap();
    let dirs = ConfigDirs::new(dir.path());
    let loaded = load_with(&dirs, Os::Windows, machine);
    (std::fs::read_to_string(dirs.config_file()).unwrap(), loaded)
}

#[allow(clippy::unwrap_used)]
fn terminal_exe(c: &Config) -> String {
    let slot = c.menus["main"].slots.iter().find(|s| s.id == "terminal").unwrap();
    match &slot.action {
        Some(haven_api::ActionSpec::Run(r)) => r.exe.clone(),
        other => panic!("unexpected action {other:?}"),
    }
}

#[test]
fn first_run_terminal_is_windows_terminal_when_found() {
    let (text, loaded) = first_run_terminal(&Machine(["wt.exe", "powershell.exe"].into()));
    assert!(text.contains("exe = \"wt.exe\""));
    assert_eq!(terminal_exe(&loaded.config), "wt.exe");
}

#[test]
fn first_run_terminal_falls_back_to_powershell() {
    let (text, loaded) = first_run_terminal(&Machine(["powershell.exe"].into()));
    assert!(!text.contains("wt.exe"));
    assert_eq!(terminal_exe(&loaded.config), "powershell.exe");
    let slot = loaded.config.menus["main"].slots.iter().find(|s| s.id == "terminal").unwrap();
    assert!(slot.disabled.is_none());
}

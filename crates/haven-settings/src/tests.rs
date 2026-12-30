//! The window's behaviour against a config folder on disk, with a stand-in for haven.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use haven_api::{Config, Os, PauseIn, THEME_SECTIONS};
use haven_config::edit::{self, Edit, Seg, Val};
use haven_config::io::ConfigDirs;
use haven_config::{keys, parse};
use haven_core::resolve::resolve_config;
use haven_ui::theme::Theme;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::doc::{Doc, Parsed};
use crate::entries::{self, Entry};
use crate::host::Host;
use crate::model::{APP, BEHAVIOUR, Kind, LOOK, MENU, PLUGINS, SEARCH, WITHOUT_ROW};
use crate::state::{App, UiEvent};
use crate::view::{Item, ItemKind, Page, View};

const FILE: &str = r##"version = 1

# mine
[tuning]
dead_zone = 30 # small

[theme.color]
bg = "#111111"

[theme.search]
width = 500

[theme.motion]
open_ms = 90

[search]
max_rows = 6

[menus.main]
hotkey = "Ctrl+Space"

[[menus.main.slots]]
id = "a"
action = { type = "open", target = "a" }

[apps."game.exe"]
typing = "off"

[plugins.music]
spin = false
"##;

#[derive(Clone, Default)]
pub(crate) struct Haven {
    /// What `state` answers; `None` when nothing runs.
    state: Arc<Mutex<Option<Value>>>,
    pub(crate) asked: Arc<Mutex<Vec<String>>>,
}

impl Host for Haven {
    fn state(&self) -> Option<Value> {
        self.state.lock().unwrap().clone()
    }

    fn reload(&self) {
        self.asked.lock().unwrap().push("reload".into());
    }

    fn restart_plugin(&self, id: &str) -> Result<(), String> {
        self.asked.lock().unwrap().push(format!("restart {id}"));
        Ok(())
    }

    fn pause_hotkeys(&self, seconds: u64) {
        self.asked.lock().unwrap().push(format!("pause {seconds}"));
    }

    fn autostart(&self) -> Option<bool> {
        None
    }

    fn set_autostart(&self, _on: bool) -> Result<(), String> {
        Ok(())
    }

    fn open(&self, path: &Path) -> Result<(), String> {
        self.asked
            .lock()
            .unwrap()
            .push(format!("open {}", path.display()));
        Ok(())
    }

    fn play_line(&self) -> Option<String> {
        Some("\"/opt/haven\" play %command%".into())
    }

    fn program_picker(&self) -> Option<crate::ProgramPicker> {
        Some(|| Ok(None))
    }

    fn program_found(&self, exe: &str) -> bool {
        !exe.contains("missing")
    }

    fn programs(&self) -> Vec<String> {
        vec!["game.exe".into(), "editor".into()]
    }
}

pub(crate) struct Window {
    pub(crate) app: App<Haven>,
    pub(crate) haven: Haven,
    dir: TempDir,
}

impl Window {
    pub(crate) fn open(text: &str) -> Self {
        Self::open_on(text, Os::Linux)
    }

    pub(crate) fn open_on(text: &str, os: Os) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.toml"), text).unwrap();
        let haven = Haven::default();
        *haven.state.lock().unwrap() = Some(json!({ "plugins": [] }));
        let doc = Doc::open(ConfigDirs::new(dir.path()), os);
        let app = App::new(doc, haven.clone(), os);
        Self { app, haven, dir }
    }

    pub(crate) fn file(&self) -> String {
        fs::read_to_string(self.dir.path().join("config.toml")).unwrap()
    }

    pub(crate) fn write_file(&self, text: &str) {
        fs::write(self.dir.path().join("config.toml"), text).unwrap();
    }

    pub(crate) fn does(&mut self, name: &str, id: &str, value: &str) -> Option<String> {
        self.app.command(&UiEvent::new(name, id, value))
    }

    pub(crate) fn view(&mut self) -> View {
        self.app.view()
    }

    pub(crate) fn row(&mut self, page: Page, id: &str) -> Item {
        self.app.show(page);
        let view = self.view();
        view.items
            .iter()
            .find(|i| i.id == id)
            .unwrap_or_else(|| panic!("no row {id} on {page:?}"))
            .clone()
    }
}

/// The lines of `after` that `before` does not have, and the other way round.
pub(crate) fn difference(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
    let lines = |text: &str| text.lines().map(str::to_owned).collect::<Vec<_>>();
    let (mut gone, mut new) = (lines(before), lines(after));
    let start = gone.iter().zip(&new).take_while(|(a, b)| a == b).count();
    gone.drain(..start);
    new.drain(..start);
    let end = gone
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    gone.truncate(gone.len() - end);
    new.truncate(new.len() - end);
    (gone, new)
}

/// One action adds or changes this one line and leaves the rest; going back restores the file.
fn one_line(command: &str, id: &str, value: &str, line: &str) {
    let mut w = Window::open(FILE);
    w.does(command, id, value);
    let after = w.file();
    let (gone, new) = difference(FILE, &after);
    assert_eq!(new, [line.to_owned()], "{id}: {after}");
    assert!(gone.len() <= 1, "{id}: {gone:?}");
    let replaced = !gone.is_empty();
    w.does("reset", id, "");
    let back = w.file();
    if replaced {
        // The key was in the file, so going back takes its line out.
        assert_eq!(difference(FILE, &back), (gone, vec![]), "{id}");
    } else {
        assert_eq!(back, FILE, "{id}");
    }
}

#[test]
fn a_switch_changes_its_line_only() {
    one_line("toggle", "tuning/hide_cursor", "0", "hide_cursor = false");
    one_line("toggle", "tuning/side_buttons", "0", "side_buttons = false");
    one_line("toggle", "tuning/semicircle_folders", "1", "semicircle_folders = true");
    one_line("toggle", "tuning/keep_open_on_release", "1", "keep_open_on_release = true");
}

#[test]
fn a_number_changes_its_line_only() {
    one_line("set", "tuning/tap_ms", "300", "tap_ms = 300");
    one_line("slid", "tuning/dead_zone", "40", "dead_zone = 40 # small");
    one_line("set", "menus/main/scale", "1.5", "scale = 1.5");
}

#[test]
fn a_choice_and_a_list_change_their_line_only() {
    one_line(
        "choose",
        "tuning/same_hotkey",
        "ignore",
        "same_hotkey = \"ignore\"",
    );
    one_line("choose", "tuning/same_hotkey", "next", "same_hotkey = \"next\"");
    one_line("choose", "plugins/music/click", "next", "click = \"next\"");
    one_line(
        "choose",
        "apps/game.exe/exclusive",
        "blind",
        "exclusive = \"blind\"",
    );
}

#[test]
fn a_text_a_hotkey_and_a_curve_change_their_line_only() {
    one_line(
        "set",
        "theme/search/placeholder_text",
        "Find",
        "placeholder_text = \"Find\"",
    );
    one_line(
        "set",
        "search/direct_hotkey",
        "Alt+F",
        "direct_hotkey = \"Alt+F\"",
    );
    one_line(
        "choose",
        "theme/motion/easing",
        "linear",
        "easing = \"linear\"",
    );
}

#[test]
fn a_colour_typed_or_picked_changes_its_line_only() {
    one_line(
        "set",
        "theme/color/accent",
        "#00FF00",
        "accent = \"#00ff00\"",
    );
    one_line(
        "pick",
        "theme/color/accent",
        "240,1,1",
        "accent = \"#0000ff\"",
    );
}

#[test]
fn the_order_of_groups_and_the_place_of_a_menu_change_their_line_only() {
    let mut w = Window::open(FILE);
    w.does("order", "launcher", "-1");
    assert_eq!(
        difference(FILE, &w.file()).1,
        ["plugin_order = [\"launcher\", \"calc\", \"demo\"]"]
    );
    w.does("reset", "search/plugin_order", "");
    assert_eq!(w.file(), FILE);

    w.does("choose", "menus/main/position", "fixed");
    let (gone, new) = difference(FILE, &w.file());
    assert_eq!((gone.len(), new.len()), (0, 2), "{new:?}");
    w.does("place", "menus/main/fixed", "x:25");
    assert!(w.file().contains("x = 25"), "{}", w.file());
    assert_eq!(difference(FILE, &w.file()).1.len(), 2);
}

#[test]
fn every_row_can_be_set_and_taken_back() {
    let mut w = Window::open(FILE);
    let file = Parsed::new(FILE.to_owned());
    for entry in entries::all(&file) {
        let id = entry.id();
        let (command, value) = match entry.setting.kind {
            Kind::Switch(on) => ("toggle", if on { "0" } else { "1" }.to_owned()),
            Kind::Number(default, range) => {
                let other = if default == Some(range.lo) {
                    range.hi
                } else {
                    range.lo
                };
                ("set", format!("{other}"))
            }
            Kind::Choice(default, options) | Kind::List(default, options) => {
                let other = options.iter().find(|(v, _)| *v != default && !v.is_empty());
                ("choose", other.unwrap().0.to_owned())
            }
            Kind::Text(_) => ("set", "something".to_owned()),
            Kind::Colour(_) => ("set", "#123456".to_owned()),
            Kind::Easing => ("choose", "linear".to_owned()),
            Kind::Hotkey(_) => ("set", "Ctrl+Alt+K".to_owned()),
            // Covered by their own test.
            Kind::Order | Kind::Place => continue,
        };
        w.does(command, &id, &value);
        let written = w.file();
        assert!(parse(&written, Os::Linux).is_ok(), "{id}: {written}");
        assert!(
            Parsed::new(written.clone()).value(&entry.path).is_some(),
            "{id} is not in the file after {command} {value}: {written}"
        );
        w.does("reset", &id, "");
        assert!(
            Parsed::new(w.file()).value(&entry.path).is_none(),
            "{id} stays"
        );
        w.write_file(FILE);
        w.app.file_changed();
    }
}

#[test]
fn a_value_out_of_range_is_said_at_the_row_and_not_saved() {
    let mut w = Window::open(FILE);
    w.does("set", "tuning/dead_zone", "9000");
    assert_eq!(w.file(), FILE);
    let row = w
        .view()
        .items
        .into_iter()
        .find(|i| i.id == "tuning/dead_zone")
        .unwrap();
    assert!(row.error.contains("500"), "{}", row.error);
    assert_eq!(row.value, "9000");
}

#[test]
fn programs_are_added_set_and_removed() {
    let apps = |w: &Window| parse(&w.file(), Os::Linux).unwrap().config.apps;
    let mut w = Window::open(FILE);
    w.does("add-app", "", "editor");
    assert!(apps(&w).contains_key("editor"), "{}", w.file());
    w.app.show(Page::Programs);
    assert!(w.view().items.iter().any(|i| i.id == "apps/editor/typing"));
    // Works on Linux, so it is not folded away with the settings for Windows.
    assert!(w.view().items.iter().any(|i| i.id == "apps/editor/fullscreen"));
    assert!(!w.view().items.iter().any(|i| i.id == "apps/editor/exclusive"));
    w.does("choose", "apps/editor/fullscreen", "pause");
    assert!(apps(&w)["editor"].fullscreen.is_some(), "{}", w.file());
    w.does("choose", "apps/editor/typing", "off");
    assert!(apps(&w)["editor"].typing.is_some(), "{}", w.file());
    w.does("remove-app", "editor", "");
    assert!(!apps(&w).contains_key("editor"), "{}", w.file());
    // Nothing of the file as it was is lost.
    assert!(difference(FILE, &w.file()).0.is_empty(), "{}", w.file());
}

#[test]
fn programs_can_be_excepted_from_the_pause() {
    let work = |w: &Window| {
        let apps = parse(&w.file(), Os::Linux).unwrap().config.apps;
        let mut names: Vec<String> = apps
            .iter()
            .filter(|(_, rule)| rule.fullscreen == Some(haven_api::FullscreenMode::Work))
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    };
    let mut w = Window::open(FILE);
    let row = |w: &mut Window| w.view().items.into_iter().find(|i| i.id == "exceptions").unwrap();
    let open: Vec<String> = row(&mut w).options.into_iter().map(|o| o.0).collect();
    assert_eq!(open, ["", "game.exe", "editor"]);
    w.does("add-exception", "", "editor");
    // Already in the file under another spelling: its settings stay together.
    w.does("add-exception", "", " GAME.exe ");
    w.does("add-exception", "", "  ");
    assert_eq!(work(&w), ["editor", "game.exe"], "{}", w.file());
    assert_eq!(row(&mut w).options.len(), 1);
    let items = w.view().items;
    let at = items.iter().position(|i| i.id == "exceptions").unwrap();
    assert_eq!(items[at - 1].id, "tuning/pause_in_fullscreen");
    let mut shown = [items[at + 1].label.as_str(), items[at + 2].label.as_str()];
    shown.sort_unstable();
    assert_eq!(shown, ["editor", "game.exe"]);
    assert_eq!(items[at + 3].id, "tuning/play_mode");
    w.does("search", "", "exceptions");
    assert!(w.view().items.iter().any(|i| i.id == "exception/editor"));
    w.does("jump", "exceptions", "");
    assert!(w.view().page == Page::Behaviour && row(&mut w).hit);
    w.does("exception/editor", "", "");
    w.does("exception/game.exe", "", "");
    assert_eq!(work(&w), Vec::<String>::new());
    // What was there before stays, and nothing else is left.
    assert_eq!(w.file(), FILE);
}

#[test]
fn both_switches_for_games_are_written_and_the_steam_line_can_be_copied() {
    let tuning = |w: &Window| parse(&w.file(), Os::Linux).unwrap().config.tuning;
    let mut w = Window::open(FILE);
    assert!(tuning(&w).pause_in_fullscreen == PauseIn::Off && tuning(&w).play_mode);
    w.does("choose", "tuning/pause_in_fullscreen", "all");
    assert_eq!(tuning(&w).pause_in_fullscreen, PauseIn::All);
    w.does("choose", "tuning/pause_in_fullscreen", "games");
    w.does("toggle", "tuning/play_mode", "0");
    assert!(tuning(&w).pause_in_fullscreen == PauseIn::Games && !tuning(&w).play_mode, "{}", w.file());
    w.app.show(Page::Behaviour);
    let items = w.view().items;
    let at = items.iter().position(|i| i.id == "play-line").unwrap();
    assert_eq!(items[at - 1].id, "tuning/play_mode");
    assert_eq!(items[at].value2, "\"/opt/haven\" play %command%");
    assert!(items[at].last && !items[at - 1].last);
    for words in ["steam", "line for steam", "launch options"] {
        w.does("search", "", words);
        let items = w.view().items;
        let row = items.iter().find(|i| i.id == "play-line").expect(words);
        assert_eq!(row.group, "Behaviour");
        assert_eq!(items.iter().filter(|i| i.last).count(), 1, "{words}");
    }
    w.does("jump", "play-line", "");
    let view = w.view();
    assert!(!view.searching && view.page == Page::Behaviour);
    w.does("search", "", "dead_zone");
    assert!(!w.view().items.iter().any(|i| i.id == "play-line"));
}

#[test]
fn search_finds_by_label_explanation_and_key_and_jumps_to_the_row() {
    let mut w = Window::open(FILE);
    for words in ["safe zone", "items start by accident", "dead_zone"] {
        w.does("search", "", words);
        let view = w.view();
        assert!(view.searching);
        assert!(
            view.items.iter().any(|i| i.id == "tuning/dead_zone"),
            "{words}"
        );
    }
    w.does("search", "", "name of a font");
    assert!(w.view().items.iter().any(|i| i.id == "theme/font/family"));
    w.does("jump", "theme/font/family", "");
    let view = w.view();
    assert_eq!(view.page, Page::Look);
    assert!(!view.searching);
    assert!(
        view.items
            .iter()
            .any(|i| i.id == "theme/font/family" && i.hit)
    );
}

#[test]
fn every_page_has_its_rows() {
    let mut w = Window::open(FILE);
    for page in Page::ALL {
        w.app.show(page);
        let view = w.view();
        assert_eq!(view.page, page);
        assert!(!view.title.is_empty(), "{page:?}");
        if page != Page::Config {
            assert!(!view.items.is_empty(), "{page:?}");
        }
    }
    let changed = {
        w.app.show(Page::Changed);
        w.view().items
    };
    assert!(changed.iter().any(|i| i.id == "tuning/dead_zone"));
}

#[test]
fn without_a_running_haven_the_window_says_so_and_still_saves() {
    let mut w = Window::open(FILE);
    assert_eq!(w.view().quiet, "");
    *w.haven.state.lock().unwrap() = None;
    w.app.refresh();
    assert_ne!(w.view().quiet, "");
    w.does("toggle", "tuning/hide_cursor", "0");
    assert!(w.file().contains("hide_cursor = false"));
}

#[test]
fn a_broken_file_is_named_by_line_and_left_alone() {
    let broken = "version = 1\n[tuning]\ndead_zone = \n";
    let mut w = Window::open(broken);
    let view = w.view();
    assert!(view.broken && view.locked);
    assert!(
        view.banners.iter().any(|b| b.text.contains("line 3")),
        "{:?}",
        view.banners
    );
    w.does("toggle", "tuning/hide_cursor", "0");
    w.does("set", "tuning/tap_ms", "300");
    w.does("reset-all", "", "");
    assert_eq!(w.file(), broken);
}

#[test]
fn a_change_made_elsewhere_is_noticed_and_kept() {
    let mut w = Window::open(FILE);
    w.write_file(&FILE.replace("dead_zone = 30", "dead_zone = 44"));
    assert!(w.app.file_changed().is_some());
    assert_eq!(w.row(Page::Behaviour, "tuning/dead_zone").value, "44");

    // Changed again before the window has looked: the change goes on top.
    w.write_file(&FILE.replace("dead_zone = 30", "dead_zone = 55"));
    let said = w.does("toggle", "tuning/hide_cursor", "0").unwrap();
    assert!(said.contains("another program"), "{said}");
    let text = w.file();
    assert!(
        text.contains("dead_zone = 55") && text.contains("hide_cursor = false"),
        "{text}"
    );
}

#[cfg(unix)]
#[test]
fn a_change_that_cannot_be_written_waits() {
    use std::os::unix::fs::PermissionsExt;

    let mut w = Window::open(FILE);
    let file = w.dir.path().join("config.toml");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    w.does("toggle", "tuning/hide_cursor", "0");
    assert_eq!(w.file(), FILE);
    let view = w.view();
    assert!(view.status_bad && !view.banners.is_empty(), "{view:?}");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    w.does("retry", "", "");
    assert!(w.file().contains("hide_cursor = false"), "{}", w.file());
    assert!(!w.view().status_bad);
}

#[test]
fn the_model_has_a_row_or_a_reason_for_every_key() {
    let mut known: Vec<String> = keys::TOP
        .iter()
        .filter(|k| !["tuning", "theme", "menus", "apps", "plugins", "search"].contains(k))
        .map(|k| (*k).to_owned())
        .collect();
    known.extend(keys::TUNING.iter().map(|k| format!("tuning.{k}")));
    known.extend(keys::SEARCH.iter().map(|k| format!("search.{k}")));
    known.extend(keys::MENU.iter().map(|k| format!("menus.*.{k}")));
    known.extend(keys::APP.iter().map(|k| format!("apps.*.{k}")));
    known.push("theme.name".to_owned());
    for (section, names) in THEME_SECTIONS {
        known.extend(names.iter().map(|k| format!("theme.{section}.{k}")));
    }
    let known: BTreeSet<String> = known.into_iter().collect();

    let mut rows = BTreeSet::new();
    for group in BEHAVIOUR.iter().chain(SEARCH) {
        rows.extend(
            group
                .settings
                .iter()
                .map(|s| format!("{}.{}", group.section, s.key)),
        );
    }
    for tab in LOOK {
        rows.extend(
            tab.settings
                .iter()
                .map(|(t, s)| format!("theme.{t}.{}", s.key)),
        );
    }
    rows.extend(MENU.iter().map(|s| format!("menus.*.{}", s.key)));
    rows.extend(APP.iter().map(|s| format!("apps.*.{}", s.key)));
    let excepted: BTreeSet<String> = WITHOUT_ROW.iter().map(|(k, _)| (*k).to_owned()).collect();

    let missing: Vec<_> = known
        .iter()
        .filter(|k| !rows.contains(*k) && !excepted.contains(*k))
        .collect();
    assert!(
        missing.is_empty(),
        "keys without a row or a reason: {missing:?}"
    );
    let strange: Vec<_> = rows
        .iter()
        .chain(&excepted)
        .filter(|k| !known.contains(*k))
        .collect();
    assert!(strange.is_empty(), "not keys haven knows: {strange:?}");
    let both: Vec<_> = rows.intersection(&excepted).collect();
    assert!(both.is_empty(), "{both:?}");
}

/// Drops the line numbers, which move when a line is added, and the radius a menu states when it
/// is the usual one (the drawn ring stays in the comparison).
fn without_lines(text: &str) -> String {
    let mut parts = text.split("line: Some(");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        out.push_str(part.trim_start_matches(|c: char| c.is_ascii_digit()));
    }
    out.replace("inner: Some(54.0)", "inner: None")
        .replace("outer: Some(150.0)", "outer: None")
        // A menu that states its radius also states the size of its canvas, which is otherwise
        // the usual 170.
        .replace("], outer: 150.0, ring:", "], outer: 170.0, ring:")
}

fn resolved(text: &str) -> (Config, String, String) {
    let mut config = parse(text, Os::Linux)
        .unwrap_or_else(|e| panic!("{e:?}\n{text}"))
        .config;
    let theme = format!("{:?}", Theme::resolve(&config.theme));
    let (mut menus, problems) = resolve_config(&config, 1);
    // The view carries the theme as written; its effect is compared by `theme` and the radii.
    for menu in menus.values_mut() {
        let wheel = Arc::make_mut(&mut menu.wheel);
        Arc::make_mut(&mut wheel.view).theme = haven_api::ThemeConfig::default();
    }
    let menus = without_lines(&format!("{:?}", (menus, problems)));
    // What is left compares what is neither look nor menu.
    config.theme = haven_api::ThemeConfig::default();
    config.menus.clear();
    // Writing out the usual order of the bundled plugins orders them as no list does.
    if config.search.plugin_order == entries::usual_order() {
        config.search.plugin_order.clear();
    }
    (config, theme, menus)
}

#[test]
fn the_models_defaults_are_what_haven_does_without_the_key() {
    let mut base = "[menus.main]\nhotkey = \"Ctrl+Space\"\n".to_owned();
    for id in ["a", "b", "c", "d"] {
        let _ = write!(
            base,
            "[[menus.main.slots]]\nid = \"{id}\"\naction = {{ type = \"open\", target = \"t\" }}\n"
        );
    }
    let base = base.as_str();
    let usual = resolved(base);
    let file = Parsed::new(base.to_owned());
    let rows: Vec<Entry> = entries::all(&file)
        .into_iter()
        .filter(|e| e.path[0] != "plugins")
        .collect();
    for entry in rows {
        let Some(value) = entry.default.clone() else {
            continue;
        };
        if value == Val::Str(String::new()) {
            continue;
        }
        let path = entry.path.iter().map(|p| Seg::from(p.as_str())).collect();
        let text = edit::apply(base, &[Edit::Set { path, value }]).unwrap();
        let now = resolved(&text);
        assert_eq!(now.0, usual.0, "{}", entry.dotted());
        assert_eq!(now.1, usual.1, "{}", entry.dotted());
        assert_eq!(now.2, usual.2, "{}", entry.dotted());
    }
}

#[test]
fn the_bundled_plugins_rows_follow_their_manifests() {
    let plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
    for plugin in PLUGINS {
        let Ok(text) = fs::read_to_string(plugins.join(plugin.id).join("plugin.toml")) else {
            continue;
        };
        let manifest: toml::Value = toml::from_str(&text).unwrap();
        let default_of = |key: &str| {
            plugin
                .settings
                .iter()
                .find(|s| s.key == key)
                .map(|s| s.kind)
        };
        let keep_open = manifest
            .get("keep_open_on_blur")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
        // The plugin of the centre has no search field to keep open.
        let centre = manifest["capabilities"]
            .as_array()
            .is_some_and(|c| c.iter().any(|c| c.as_str() == Some("hub")));
        assert_eq!(
            default_of("keep_open_on_blur"),
            (!centre).then_some(Kind::Switch(keep_open)),
            "{}",
            plugin.id
        );
        let declared = manifest.get("settings").and_then(toml::Value::as_array);
        for setting in declared.into_iter().flatten() {
            let key = setting["key"].as_str().unwrap();
            let row = Entry::new(
                "",
                &["plugins", plugin.id],
                *plugin.settings.iter().find(|s| s.key == key).unwrap_or_else(|| {
                    panic!("{}.{key} has no row", plugin.id)
                }),
            );
            let default = match &setting["default"] {
                toml::Value::Boolean(b) => Val::Bool(*b),
                toml::Value::Integer(i) => Val::Int(*i),
                other => Val::Str(other.as_str().unwrap().to_owned()),
            };
            assert_eq!(row.default, Some(default), "{}.{key}", plugin.id);
        }
    }
}

impl Window {
    fn set_read_only(&self, on: bool) {
        let file = self.dir.path().join("config.toml");
        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(on);
        fs::set_permissions(&file, permissions).unwrap();
    }

    fn dead_zone(&mut self) -> String {
        self.row(Page::Behaviour, "tuning/dead_zone").value
    }
}

#[test]
fn undo_and_redo_bring_back_the_exact_bytes() {
    let original = FILE.replace('\n', "\r\n");
    let mut w = Window::open(&original);
    assert!(!w.view().can_undo && !w.view().can_redo);

    w.does("set", "tuning/dead_zone", "40");
    let first = w.file();
    w.does("set", "tuning/dead_zone", "50");
    let second = w.file();
    assert!(w.view().can_undo);

    assert_eq!(w.does("undo", "", ""), None);
    assert_eq!(w.file(), first);
    w.does("undo", "", "");
    assert_eq!(w.file(), original);
    assert!(!w.view().can_undo && w.view().can_redo);
    assert_eq!(w.does("undo", "", ""), None);
    assert_eq!(w.file(), original);

    w.does("redo", "", "");
    w.does("redo", "", "");
    assert_eq!(w.file(), second);
    assert!(!w.view().can_redo);

    // A new change after an undo ends what could be redone.
    w.does("undo", "", "");
    w.does("set", "tuning/dead_zone", "60");
    assert!(!w.view().can_redo);
}

#[test]
fn a_change_from_outside_stays_and_the_history_starts_anew() {
    let mut w = Window::open(FILE);
    w.does("set", "tuning/dead_zone", "40");
    let outside = format!("{}# saved by an editor\n", w.file());
    w.write_file(&outside);

    // Seen only by the undo itself, before any tick.
    let said = w.does("undo", "", "").unwrap();
    assert!(said.contains("nothing was undone"), "{said}");
    assert_eq!(w.file(), outside);
    assert!(!w.view().can_undo);

    w.does("set", "tuning/dead_zone", "50");
    w.write_file(&outside);
    let said = w.app.file_changed().unwrap();
    assert!(said.ends_with("Undo starts again from here."), "{said}");
    assert!(!w.view().can_undo);
}

#[test]
fn an_undo_that_cannot_be_written_keeps_the_history() {
    let mut w = Window::open(FILE);
    w.does("set", "tuning/dead_zone", "40");
    let changed = w.file();
    w.set_read_only(true);
    let said = w.does("undo", "", "").unwrap();
    assert_eq!(said, "Not undone: the file cannot be written (no permission).");
    assert_eq!(w.file(), changed);
    assert!(w.view().can_undo);
    w.set_read_only(false);
    w.does("undo", "", "");
    assert_eq!(w.file(), FILE);
}

#[test]
fn a_broken_file_goes_back_to_the_last_good_text_and_can_be_undone() {
    let mut w = Window::open(FILE);
    let broken = format!("{FILE}[tuning\n");
    w.write_file(&broken);
    w.app.file_changed();
    w.app.show(Page::Config);
    let banner = w.view().banners[0].clone();
    assert_eq!(banner.command, "go-back");
    assert_eq!(banner.button, "Go back to the last good text");

    let said = w.does("go-back", "", "").unwrap();
    assert!(said.contains("state/config.broken.toml"), "{said}");
    assert_eq!(w.file(), FILE);
    let kept = w.dir.path().join("state").join("config.broken.toml");
    assert_eq!(fs::read_to_string(&kept).unwrap(), broken);
    assert!(!w.view().broken);

    w.does("undo", "", "");
    assert_eq!(w.file(), broken);
    assert!(w.view().broken);
    w.does("redo", "", "");
    assert_eq!(w.file(), FILE);
}

#[test]
fn a_file_broken_from_the_start_goes_back_to_what_haven_runs_with() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, "version = 1\n[tuning\n").unwrap();
    let dirs = ConfigDirs::new(dir.path());

    // Nothing to go back to.
    let doc = Doc::open(dirs.clone(), Os::Linux);
    assert!(!doc.can_go_back());

    fs::create_dir_all(dirs.state_dir()).unwrap();
    fs::write(dirs.last_good_file(), FILE).unwrap();
    let mut app = App::new(Doc::open(dirs, Os::Linux), Haven::default(), Os::Linux);
    assert_eq!(app.doc.shown(), FILE);
    app.command(&UiEvent::new("go-back", "", ""));
    assert_eq!(fs::read_to_string(&file).unwrap(), FILE);
}

#[test]
fn closing_with_something_unsaved_asks_first() {
    let mut w = Window::open(FILE);
    assert!(w.app.ask_close());

    // A refused value.
    w.does("set", "tuning/dead_zone", "nonsense");
    assert!(!w.app.ask_close());
    assert_eq!(w.view().banners[0].command, "close-anyway");
    assert!(w.app.ask_close(), "asked twice");

    // A change that could not be written.
    let mut w = Window::open(FILE);
    w.set_read_only(true);
    w.does("set", "tuning/dead_zone", "40");
    assert!(!w.app.ask_close());
    let banners = w.view().banners;
    assert_eq!(banners[0].button, "Close anyway");
    assert_eq!(banners[1].command, "retry");
    let said = w.does("retry", "", "").unwrap();
    assert!(said.starts_with("Still not saved:"), "{said}");

    w.set_read_only(false);
    assert_eq!(w.does("retry", "", ""), Some("Saved.".to_owned()));
    assert_eq!(w.view().banners.len(), 0);
    assert!(w.app.ask_close());
}

#[test]
fn undo_drops_a_change_that_is_still_waiting() {
    let mut w = Window::open(FILE);
    w.set_read_only(true);
    w.does("set", "tuning/dead_zone", "40");
    assert!(w.view().can_undo);
    w.set_read_only(false);
    let said = w.does("undo", "", "").unwrap();
    assert_eq!(said, "The change that was not saved is dropped.");
    assert_eq!(w.file(), FILE);
    assert_eq!(w.dead_zone(), "30");
    assert_eq!(w.view().banners.len(), 0);
}

#[test]
fn set_all_back_offers_undo() {
    let mut w = Window::open(FILE);
    w.app.show(Page::Changed);
    let said = w.does("reset-all", "", "").unwrap();
    assert!(crate::state::offers_undo(&said));
    w.does("undo", "", "");
    assert_eq!(w.file(), FILE);
}

#[test]
fn the_plugins_page_says_what_is_true() {
    let states = |w: &mut Window| {
        w.app.show(Page::Plugins);
        w.view()
            .items
            .iter()
            .filter(|i| i.kind == crate::view::ItemKind::Plugin)
            .map(|i| (i.id.clone(), i.value.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let mut w = Window::open(FILE);
    *w.haven.state.lock().unwrap() = Some(json!({ "plugins": [
        { "id": "launcher", "state": "Ready" },
        { "id": "calc", "state": "Failed" },
        { "id": "music", "state": "NotSpawned" },
    ] }));
    assert!(w.app.refresh());
    let now = states(&mut w);
    assert_eq!(now["launcher"], "Ready");
    assert_eq!(now["calc"], "Stopped after it kept crashing");
    assert!(now["music"].starts_with("No wheel shows it yet."), "{}", now["music"]);

    // Both spellings of the key count.
    for key in ["centre", "center"] {
        w.write_file(&FILE.replace("[menus.main]\n", &format!("[menus.main]\n{key} = \"music\"\n")));
        w.app.file_changed();
        assert_eq!(states(&mut w)["music"], "Starts when needed");
    }

    *w.haven.state.lock().unwrap() = None;
    assert!(w.app.refresh());
    assert_eq!(states(&mut w)["launcher"], "Unknown while haven is not running");
    assert_eq!(w.view().status, "Saved. Changes apply when haven starts.");
}

#[test]
fn every_setting_has_a_short_name_and_full_words() {
    let file = Parsed::new("[menus.main]\n[apps.\"game\"]\n".to_owned());
    for e in crate::entries::all(&file) {
        let s = e.setting;
        assert!(s.label.chars().count() <= 20, "{}: {}", e.dotted(), s.label);
        assert!(!s.desc.is_empty() && s.desc.chars().count() <= 170, "{}: {}", e.dotted(), s.desc);
    }
}

#[test]
fn rows_tabs_and_plugins_have_a_drawing() {
    let mut w = Window::open(FILE);
    for page in Page::ALL.into_iter().filter(|p| *p != Page::Look) {
        w.app.show(page);
        for i in w.view().items {
            if i.kind == ItemKind::Plugin || i.kind == ItemKind::Row && !i.label.is_empty() {
                assert!(!crate::icons::of(&i).is_empty(), "{}", i.id);
            }
        }
    }
    for tab in LOOK {
        assert!(!crate::icons::tab(tab.title).is_empty(), "{}", tab.title);
    }
}

#[test]
fn the_small_window_shows_the_wheel_on_every_page() {
    let mut t = Window::open(FILE);
    assert!(!t.app.view().floating);
    assert_eq!(t.app.float_preview(), None);
    t.app.command(&UiEvent::new("float", "", "on"));
    assert!(t.app.view().floating);
    for page in [Page::Behaviour, Page::Look, Page::Menu, Page::General] {
        t.app.show(page);
        t.app.command(&UiEvent::new("pointer", "", "0.5,0"));
        let spec = t.app.float_preview().unwrap();
        assert!(spec.menu.is_some() && spec.pointer.is_some(), "{page:?}");
    }
    t.app.command(&UiEvent::new("search", "", "zone"));
    assert_eq!(t.app.preview(), None);
    assert!(t.app.float_preview().is_some());
    t.app.command(&UiEvent::new("float", "", "off"));
    assert_eq!(t.app.float_preview(), None);
}

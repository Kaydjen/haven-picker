//! The menu pages against a config folder on disk.

use std::collections::BTreeMap;

use haven_api::{ActionSpec, Builtin, IfRunning, Os, RunAction, ShellKind, StdoutMode, WindowMode};
use haven_config::edit::Val;
use haven_config::{CONFIG_REFERENCE_TOML, STARTER_CONFIG_TOML, parse};

use crate::menus::{join_words, split_words};
use crate::recorder::{Pressed, pressed};
use crate::state::offers_undo;
use crate::tests::{Window, difference};
use crate::view::{Control, ItemKind, Page, View};

const FILE: &str = r#"version = 1

[menus.main]
hotkey = "Ctrl+Space" # mine

[[menus.main.slots]]
id = "a"
label = "A"
action = { type = "run", exe = "konsole" }

[[menus.main.slots]]
id = "b"
action = { type = "open", target = "b" }

# the middle one
[[menus.main.slots]]
id = "c"
action = { type = "keys", keys = "Ctrl+C" }

[[menus.main.slots]]
id = "d"

[menus.main.slots.action]
type = "submenu"

[[menus.main.slots.action.items]]
id = "d1"
action = { type = "text", text = "one" }

[[menus.main.slots.action.items]]
id = "d2"
action = { type = "text", text = "two" }

[[menus.main.slots.action.items]]
id = "d3"
action = { type = "text", text = "three" }

[[menus.main.slots.action.items]]
id = "d4"
action = { type = "text", text = "four" }

[[menus.main.slots]]
id = "e"
action = { type = "submenu", items = [
    { id = "e1", action = { type = "builtin", name = "back" } },
    { id = "e2", action = { type = "builtin", name = "reload" } },
    { id = "e3", action = { type = "builtin", name = "quit" } },
    { id = "e4", action = { type = "builtin", name = "search" } },
] }
"#;

impl Window {
    fn page(text: &str) -> Self {
        let mut w = Self::open(text);
        w.app.show(Page::Menu);
        w.app.open_menu("main", Some(0));
        w
    }

    fn key(&mut self, what: &str) -> Option<String> {
        self.does("wheel-key", "", what)
    }

    /// Picks the item at `index` of the wheel shown.
    fn pick(&mut self, index: usize) {
        self.does("menu-centre", "", "");
        for _ in 0..=index {
            self.key("next");
        }
    }

    fn accepted(&mut self, after: &str) {
        let text = self.file();
        assert!(parse(&text, Os::Linux).is_ok(), "{after}: {text}");
        assert!(!self.view().broken, "{after}: {text}");
    }
}

/// Does the action, then undoes and redoes it: each state comes back byte for byte.
fn there_and_back(w: &mut Window, what: &str, act: impl FnOnce(&mut Window)) -> (Vec<String>, Vec<String>) {
    let before = w.file();
    act(w);
    let after = w.file();
    assert_ne!(before, after, "{what} changed nothing: {:?}", w.view().items);
    w.accepted(what);
    w.does("undo", "", "");
    assert_eq!(w.file(), before, "undo of {what}");
    w.does("redo", "", "");
    assert_eq!(w.file(), after, "redo of {what}");
    difference(&before, &after)
}

fn sorted(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    lines.sort_unstable();
    lines
}

#[test]
fn a_field_of_an_item_changes_its_line_only() {
    let mut w = Window::page(FILE);
    w.pick(0);
    let (gone, new) = there_and_back(&mut w, "rename", |w| {
        w.does("set", "item:name:a", "Shell");
    });
    assert_eq!((gone, new), (vec!["label = \"A\"".into()], vec!["label = \"Shell\"".into()]));
    let (gone, new) = there_and_back(&mut w, "program", |w| {
        w.does("set", "item:exe:a", "kitty");
    });
    assert_eq!(gone, ["action = { type = \"run\", exe = \"konsole\" }"]);
    assert_eq!(new, ["action = { type = \"run\", exe = \"kitty\" }"]);
    let (gone, new) = there_and_back(&mut w, "picture", |w| {
        w.does("choose", "item:icon:a", "builtin:star");
    });
    assert_eq!((gone, new), (vec![], vec!["icon = \"builtin:star\"".into()]));
    w.key("next");
    let (gone, new) = there_and_back(&mut w, "kind of action", |w| {
        w.does("choose", "item:type:b", "text");
    });
    assert_eq!((gone.len(), new.len()), (1, 1), "{gone:?} {new:?}");
}

#[test]
fn moving_adding_and_deleting_leave_the_other_lines() {
    let mut w = Window::page(FILE);
    w.pick(1);
    let before = w.file();
    there_and_back(&mut w, "move", |w| {
        w.key("move-next");
    });
    assert_eq!(sorted(&w.file()), sorted(&before));

    let before = w.file();
    let (gone, _) = there_and_back(&mut w, "duplicate", |w| {
        w.does("item-copy", "", "");
    });
    assert!(gone.is_empty(), "{gone:?}");
    let mut said = None;
    let (_, new) = there_and_back(&mut w, "delete", |w| said = w.does("item-delete", "", ""));
    assert!(new.is_empty(), "{new:?}");
    assert!(offers_undo(&said.unwrap()));
    assert_eq!(sorted(&w.file()), sorted(&before));
    let (gone, _) = there_and_back(&mut w, "add", |w| {
        w.does("menu-add", "", "");
    });
    assert!(gone.is_empty(), "{gone:?}");
}

#[test]
fn a_smaller_wheel_keeps_four_items_and_goes_with_its_item() {
    for at in [3, 4] {
        let mut w = Window::page(FILE);
        w.pick(at);
        w.does("menu-enter", "", "");
        let before = w.file();
        w.key("delete");
        assert_eq!(w.file(), before, "the last four stay");
        there_and_back(&mut w, "add inside", |w| {
            w.does("menu-add", "", "");
        });
        there_and_back(&mut w, "move inside", |w| {
            w.key("move-next");
        });
        there_and_back(&mut w, "delete inside", |w| {
            w.does("item-delete", "", "");
        });
        w.does("menu-up", "", "");
        there_and_back(&mut w, "delete the item with its wheel", |w| {
            w.does("item-delete", "", "");
        });
    }
}

#[test]
fn a_menu_is_made_renamed_and_deleted() {
    let mut w = Window::page(FILE);
    there_and_back(&mut w, "new menu", |w| {
        w.does("menu-new", "", "");
    });
    let mut said = None;
    w.does("menu-delete", "", "");
    there_and_back(&mut w, "delete menu", |w| said = w.does("menu-delete-yes", "", ""));
    assert!(offers_undo(&said.unwrap()));

    w.does("menu-open", "main", "");
    w.does("menu-new", "", "");
    w.does("menu-centre", "", "");
    let (gone, new) = there_and_back(&mut w, "rename menu", |w| {
        w.does("set", "item:menuname", "other");
    });
    assert_eq!(gone.len(), new.len(), "{gone:?} {new:?}");
    // The page stays with the menu through an undo and a redo of its name.
    assert_eq!(w.view().title, "Menu other");
    w.does("undo", "", "");
    assert_eq!(w.view().title, "Menu menu-2");
    w.does("redo", "", "");
    assert_eq!(w.view().title, "Menu other");
}

#[test]
fn a_menu_opens_at_its_centre() {
    let mut w = Window::page(FILE);
    w.does("menu-open", "main", "");
    assert!(w.view().items.iter().any(|i| i.id == "item:menuname"));
}

#[test]
fn the_wheel_says_whose_settings_are_under_the_pointer() {
    let mut w = Window::page(FILE);
    let under = |w: &mut Window, at: &str| {
        w.does("wheel-hover", "", at);
        w.view().editor.unwrap().under
    };
    assert_eq!(under(&mut w, "0,0"), "Settings of the menu \"main\"");
    assert_eq!(under(&mut w, "0,-0.6"), "Settings of the item \"A\"");
    assert_eq!(under(&mut w, "1,1"), "");
    assert_eq!(under(&mut w, ""), "");
    w.app.pick_item(Some(3));
    w.does("menu-enter", "", "");
    assert_eq!(under(&mut w, "0,0"), "Back to the menu \"main\"");
}

#[test]
fn a_menu_is_renamed_and_deleted_from_the_list() {
    let mut w = Window::page(FILE);
    assert!(w.does("menu-list-delete", "main", "").unwrap().contains("one menu"));
    w.does("menu-new", "", "");
    w.does("menu-new", "", "");
    w.does("menu-open", "main", "");

    // Another menu than the one shown: the page stays where it is.
    there_and_back(&mut w, "rename in the list", |w| {
        w.does("menu-list-rename", "menu-2", "games");
    });
    assert_eq!(w.view().title, "Menu main");
    assert_eq!(w.view().menus, ["main", "games", "menu-3"]);
    assert!(w.does("menu-list-rename", "games", "two words").unwrap().contains("no spaces"));
    assert!(w.does("menu-list-rename", "games", "Main").unwrap().contains("already"));
    let mut said = None;
    there_and_back(&mut w, "delete in the list", |w| {
        said = w.does("menu-list-delete", "games", "");
    });
    assert!(offers_undo(&said.unwrap()));
    assert_eq!(w.view().title, "Menu main");
    assert_eq!(w.view().menus, ["main", "menu-3"]);

    // The menu shown: its page follows the name, and gives way to the first menu.
    w.does("menu-list-rename", "main", "work");
    assert_eq!(w.view().title, "Menu work");
    w.does("menu-list-delete", "work", "");
    assert_eq!(w.view().title, "Menu menu-3");
}

#[test]
fn the_hotkey_recorder_quiets_haven_and_lets_it_go() {
    let mut w = Window::page(FILE);
    w.does("menu-centre", "", "");
    let id = "menus/main/hotkey";
    let quiet = |w: &Window| std::mem::take(&mut *w.haven.asked.lock().unwrap());

    w.does("rec-start", id, "");
    w.app.keep_recording();
    assert_eq!(quiet(&w), ["pause 10", "pause 10"]);
    w.does("rec-key", id, "|\u{1b}");
    assert_eq!(quiet(&w), ["pause 0"]);
    w.app.keep_recording();
    assert_eq!(quiet(&w), Vec::<String>::new());

    // Loss of focus, another item, another page and closing end it too.
    for end in ["rec-stop", "wheel-key", "page", "close"] {
        w.app.show(Page::Menu);
        w.does("menu-centre", "", "");
        w.does("rec-start", id, "");
        quiet(&w);
        match end {
            "rec-stop" => drop(w.does("rec-stop", id, "")),
            "wheel-key" => drop(w.key("next")),
            "page" => drop(w.does("page", "look", "")),
            _ => w.app.stop_recording(),
        }
        assert_eq!(quiet(&w), ["pause 0"], "{end}");
    }

    w.app.show(Page::Menu);
    w.does("menu-centre", "", "");
    w.does("set", "search/direct_hotkey", "Alt+Space");
    let before = w.file();
    w.does("rec-start", id, "");
    // The search field has this one.
    w.does("rec-key", id, "A| ");
    assert_eq!(w.file(), before);
    let (gone, new) = there_and_back(&mut w, "recorded hotkey", |w| {
        w.does("rec-key", id, "CA|w");
    });
    assert_eq!(gone, ["hotkey = \"Ctrl+Space\" # mine"]);
    assert_eq!(new, ["hotkey = \"Ctrl+Alt+W\" # mine"]);
}

#[test]
fn key_presses_become_hotkeys() {
    assert_eq!(pressed("CA", "w"), Pressed::Keys("Ctrl+Alt+W".into()));
    assert_eq!(pressed("CS", "@"), Pressed::Keys("Ctrl+Shift+2".into()));
    assert_eq!(pressed("", "\u{f704}"), Pressed::Keys("F1".into()));
    assert_eq!(pressed("C", "\u{3}"), Pressed::Keys("Ctrl+C".into()));
    assert_eq!(pressed("C", "\u{11}"), Pressed::Wait);
    assert_eq!(pressed("", "\u{1b}"), Pressed::Cancel);
    assert_eq!(pressed("", "\u{8}"), Pressed::Off);
    assert_eq!(pressed("", "ё"), Pressed::Unknown);
}

#[test]
fn a_broken_file_is_not_written_by_the_menu_pages() {
    let mut w = Window::page(FILE);
    w.pick(1);
    let broken = format!("{FILE}\n[menus.main\n");
    w.write_file(&broken);
    w.app.file_changed();
    for (name, id, value) in [
        ("menu-new", "", ""),
        ("menu-add", "", ""),
        ("menu-delete-yes", "", ""),
        ("menu-list-delete", "main", ""),
        ("menu-list-rename", "main", "other"),
        ("wheel-key", "", "move-next"),
        ("wheel-key", "", "delete"),
        ("item-copy", "", ""),
        ("item-delete", "", ""),
        ("set", "item:name:b", "x"),
        ("rec-start", "menus/main/hotkey", ""),
    ] {
        assert_eq!(w.does(name, id, value), None, "{name}");
        assert_eq!(w.file(), broken, "{name}");
    }
    assert_eq!(w.view().title, "Menu main");
    assert!(w.haven.asked.lock().unwrap().is_empty());
}

/// Every key an action can have, per kind, as haven reads it.
fn every_action() -> Vec<ActionSpec> {
    vec![
        ActionSpec::Run(RunAction {
            exe: "konsole".into(),
            args: vec!["a".into()],
            cwd: Some("/".into()),
            env: BTreeMap::from([("A".into(), "b".into())]),
            window: Some(WindowMode::Hidden),
            elevate: true,
            if_running: Some(IfRunning::Focus),
            wait: true,
            detach: true,
            shell: Some(ShellKind::Sh),
            stdout: Some(StdoutMode::Copy),
        }),
        ActionSpec::Open { target: "a".into() },
        ActionSpec::Keys { keys: "Ctrl+C".into() },
        ActionSpec::Text { text: "a".into() },
        ActionSpec::Chain {
            steps: vec![ActionSpec::Keys { keys: "Ctrl+C".into() }],
        },
        ActionSpec::Submenu { items: Vec::new() },
        ActionSpec::Builtin {
            name: Builtin::Search,
            scope: Some("apps".into()),
        },
        ActionSpec::Plugin {
            plugin: "demo".into(),
            action: "toast".into(),
            params: BTreeMap::new(),
        },
    ]
}

#[test]
fn every_kind_of_action_and_each_of_its_keys_has_a_field() {
    for action in every_action() {
        let value = serde_json::to_value(&action).unwrap();
        let kind = value["type"].as_str().unwrap().to_owned();
        let written = match kind.as_str() {
            // What the fields are asked for is in the file, so that nothing stays folded.
            "run" => "{ type = \"run\", exe = \"konsole\", wait = true }".to_owned(),
            "open" => "{ type = \"open\", target = \"a\" }".to_owned(),
            "keys" => "{ type = \"keys\", keys = \"Ctrl+C\" }".to_owned(),
            "text" => "{ type = \"text\", text = \"a\" }".to_owned(),
            "chain" => "{ type = \"chain\", steps = [{ type = \"keys\", keys = \"Ctrl+C\" }] }".to_owned(),
            "builtin" => "{ type = \"builtin\", name = \"search\" }".to_owned(),
            "plugin" => "{ type = \"plugin\", plugin = \"demo\", action = \"toast\" }".to_owned(),
            "submenu" => String::new(),
            other => panic!("a new kind of action: {other}"),
        };
        let mut w = Window::page(FILE);
        if written.is_empty() {
            w.pick(3);
        } else {
            w.write_file(&FILE.replace("{ type = \"run\", exe = \"konsole\" }", &written));
            w.app.file_changed();
            w.pick(0);
        }
        let view = w.view();
        let has = |key: &str| view.items.iter().any(|i| i.id.starts_with(&format!("item:{key}")));
        for key in value.as_object().unwrap().keys() {
            let shown = match key.as_str() {
                "type" => has("type:"),
                "steps" => has("step.0:"),
                "items" => view.items.iter().any(|i| i.id == "menu-enter"),
                // The command of haven; "name" is the words on the item.
                "name" => has("command:"),
                key => has(&format!("{key}:")),
            };
            assert!(shown, "{kind}: no field for {key}: {:?}", ids(&view));
        }
    }
}

#[test]
fn every_key_of_an_item_has_a_field_or_a_reason() {
    let without = [("quick_key", "no longer used: haven ignores it")];
    let mut w = Window::page(FILE);
    w.write_file(&FILE.replace("label = \"A\"", "label = \"A\"\nweight = 2"));
    w.app.file_changed();
    w.pick(0);
    let view = w.view();
    for key in ["id", "label", "icon", "quick_key", "color", "weight", "height", "action"] {
        let row = match key {
            "label" => "name",
            "action" => "type",
            key => key,
        };
        let shown = view.items.iter().any(|i| i.id == format!("item:{row}:a"));
        assert!(shown != without.iter().any(|(k, _)| *k == key), "{key}: {:?}", ids(&view));
    }
}

fn ids(view: &View) -> Vec<&str> {
    view.items.iter().map(|i| i.id.as_str()).collect()
}

/// A small generator with a fixed seed, so that a failure repeats.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % sides.max(1) as u64).unwrap()
    }
}

const TYPED: &[&str] = &[
    "", " ", "a", "d1", "new name", "other", "main", "0", "1", "0.7", "99", "-1", "#33aaff", "red",
    "konsole", "Ctrl+Alt+J", "Alt+Space", "builtin:star", "builtin:none", "a=1; b=2", "\"q\" x",
    "https://example.com", "two\nlines",
];

/// One action the page offers, as its controls would send it.
fn something(view: &View, dice: &mut Dice) -> (String, String, String) {
    let event = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
    match dice.roll(10) {
        0 => {
            let keys = ["next", "prev", "move-next", "move-prev", "enter", "delete", "up"];
            event("wheel-key", "", keys[dice.roll(keys.len())])
        }
        1 => {
            let buttons = [
                "menu-centre", "menu-add", "menu-add", "menu-new", "menu-delete",
                "menu-delete-yes", "menu-enter", "menu-up", "undo", "redo",
            ];
            event(buttons[dice.roll(buttons.len())], "", "")
        }
        _ => {
            if view.items.is_empty() {
                return event("menu-centre", "", "");
            }
            let item = &view.items[dice.roll(view.items.len())];
            let option = |dice: &mut Dice| {
                if item.options.is_empty() {
                    String::new()
                } else {
                    item.options[dice.roll(item.options.len())].0.clone()
                }
            };
            let typed = TYPED[dice.roll(TYPED.len())];
            match item.control {
                Control::Bar => {
                    let command = option(dice);
                    event(&command, "", "")
                }
                Control::Step => match dice.roll(3) {
                    0 => event("choose", &item.unit, &option(dice)),
                    1 => event("item-step-del", &item.id, ""),
                    _ => event("set", &item.id, typed),
                },
                Control::Switch => event("toggle", &item.id, if item.on { "0" } else { "1" }),
                Control::Choice | Control::List | Control::Icons => {
                    if dice.roll(3) == 0 {
                        event("set", &item.id, typed)
                    } else {
                        event("choose", &item.id, &option(dice))
                    }
                }
                Control::Hotkey => match dice.roll(3) {
                    0 => event("rec-start", &item.id, ""),
                    1 => event("rec-key", &item.id, "CA|j"),
                    _ => event("rec-clear", &item.id, ""),
                },
                _ if item.kind == ItemKind::Button => event(&item.id, "", ""),
                _ if item.kind == ItemKind::Fold => event("fold", &item.id, ""),
                _ => event("set", &item.id, typed),
            }
        }
    }
}

/// The reference with every commented setting uncommented.
fn reference() -> String {
    CONFIG_REFERENCE_TOML
        .lines()
        .flat_map(|line| {
            let setting = line.strip_prefix("# ").filter(|rest| {
                rest.starts_with('[')
                    || rest
                        .split_once(" = ")
                        .is_some_and(|(k, _)| !k.is_empty() && !k.contains(' '))
            });
            [setting.unwrap_or(line), "\n"]
        })
        .collect()
}

#[test]
fn whatever_is_done_on_the_menu_pages_haven_accepts_the_file() {
    let reference = reference();
    for (name, text) in [
        ("starter", STARTER_CONFIG_TOML),
        ("reference", reference.as_str()),
        ("smaller wheels", FILE),
    ] {
        for seed in 1..=3_u64 {
            let mut w = Window::open(text);
            w.app.show(Page::Menu);
            w.accepted(name);
            let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut changes = 0;
            let mut last = w.file();
            for step in 0..300 {
                let view = w.view();
                if view.page != Page::Menu {
                    w.app.show(Page::Menu);
                    continue;
                }
                let (command, id, value) = something(&view, &mut dice);
                w.does(&command, &id, &value);
                let now = w.file();
                if now != last {
                    changes += 1;
                    w.accepted(&format!("{name}, seed {seed}, step {step}: {command} {id} {value:?}"));
                    last = now;
                }
            }
            assert!(changes > 25, "{name}, seed {seed}: only {changes} changes");
        }
    }
}

#[test]
fn a_hotkey_kde_usually_has_is_kept_with_a_word_about_it() {
    let mut w = Window::page(FILE);
    let id = "menus/main/hotkey";
    w.does("menu-centre", "", "");
    let said = w.does("set", id, "Ctrl+Alt+T").expect("a word about it");
    assert!(said.contains("Konsole"), "{said}");
    assert!(w.file().contains("hotkey = \"Ctrl+Alt+T\" # mine"));
    w.does("rec-start", id, "");
    let said = w.does("rec-key", id, "M|e").expect("a word about it");
    assert!(said.contains("Dolphin"), "{said}");
    assert!(w.file().contains("hotkey = \"Win+E\" # mine"));
}

#[test]
fn the_words_of_a_program_survive_being_shown() {
    let lists: [&[&str]; 6] = [
        &["-c", "echo \"hi there\""],
        &["a\"b", "", " "],
        &["C:\\my dir\\", "C:\\tools", "\\\\server\\share"],
        &["say \\\"x\\\\\" ", "\\", "\\\\"],
        &["\"", "\"\"", "\\\""],
        &[],
    ];
    for list in lists {
        let values: Vec<Val> = list.iter().map(|w| Val::Str((*w).to_owned())).collect();
        let shown = join_words(&values);
        assert_eq!(split_words(&shown), list, "{shown}");
    }
    assert_eq!(split_words("--new \"two words\" x"), ["--new", "two words", "x"]);
}

#[test]
fn folders_written_as_a_list_stay_apart_when_edited() {
    let id = "plugins/launcher/folders";
    let mut w = Window::open(&format!("{FILE}\n[plugins.launcher]\nfolders = [\"/a, b\", \"/c\"]\n"));
    let row = w.row(Page::Plugins, id);
    assert_eq!(row.value, "/a, b;/c");
    w.does("set", id, &format!("{};/d", row.value));
    assert!(w.file().contains("folders = \"/a, b;/c;/d\""), "{}", w.file());
}

#[test]
fn a_program_is_chosen_from_a_file_dialog() {
    let mut w = Window::page(FILE);
    w.app.pick_item(Some(0));
    assert!(w.app.choose_program("item:exe:a").is_some());
    assert!(w.app.choose_program("item:exe:a").is_none(), "one dialog at a time");
    assert_eq!(w.app.program_chosen(Ok(Some("/opt/my apps/run".into()))), None);
    assert!(w.file().contains(r#"exe = "/opt/my apps/run""#), "{}", w.file());

    let before = w.file();
    assert!(w.app.choose_program("item:exe:a").is_some());
    assert_eq!(w.app.program_chosen(Ok(None)), None, "cancelled");
    assert!(w.app.choose_program("item:exe:a").is_some());
    let said = w.app.program_chosen(Err("no portal".into()));
    assert!(said.is_some_and(|s| s.contains("no portal")));
    assert!(w.app.choose_program("item:exe:a").is_some());
    w.app.pick_item(Some(1));
    let said = w.app.program_chosen(Ok(Some("/bin/other".into())));
    assert_eq!(said.as_deref(), Some("Not changed: another item is open now."));
    assert_eq!(w.file(), before);
}

#[test]
fn the_program_field_knows_windows() {
    let mut w = Window::open_on(FILE, Os::Windows);
    w.does("menu-open", "main", "");
    w.app.pick_item(Some(0));
    let program = |w: &mut Window| {
        let row = w.view().items.into_iter().find(|i| i.id == "item:exe:a");
        row.expect("the row of the program")
    };
    let row = program(&mut w);
    assert!(row.on, "it has the button");
    assert_eq!(row.value2, "notepad");
    // As "Copy as path" of the Explorer gives it.
    w.does("set", "item:exe:a", r#" "C:\Games\My game\a.exe" "#);
    let row = program(&mut w);
    assert_eq!((row.value.as_str(), row.error.as_str()), (r"C:\Games\My game\a.exe", ""));
    w.does("set", "item:exe:a", r"C:\missing.exe");
    assert!(program(&mut w).error.contains("did not find"));
}

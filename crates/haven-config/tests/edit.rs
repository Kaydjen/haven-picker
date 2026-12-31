//! `edit`: exact results for the forms people write, then seeded random edits over whole files.
//! `HAVEN_EDIT_SEEDS` runs more of them, `HAVEN_EDIT_FILE` adds one more file to run over.

#![allow(clippy::unwrap_used)]

use haven_api::Os;
use haven_config::edit::{Edit, EditError, Seg, Val, apply, slots_path};
use haven_config::{CONFIG_REFERENCE_TOML, STARTER_CONFIG_TOML, parse};
use toml::{Table, Value};

fn path(dotted: &str) -> Vec<Seg> {
    dotted
        .split('.')
        .map(|p| p.parse::<usize>().map_or_else(|_| Seg::from(p), Seg::Index))
        .collect()
}

fn set(at: &str, value: Val) -> Edit {
    Edit::Set {
        path: path(at),
        value,
    }
}

fn remove(at: &str) -> Edit {
    Edit::Remove { path: path(at) }
}

fn s(text: &str) -> Val {
    Val::Str(text.to_owned())
}

fn table<const N: usize>(entries: [(&str, Val); N]) -> Val {
    Val::Table(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}

fn item(id: &str) -> Val {
    table([
        ("id", s(id)),
        ("action", table([("type", s("open")), ("target", s("x"))])),
    ])
}

fn one(text: &str, edit: Edit) -> String {
    apply(text, &[edit]).unwrap()
}

#[track_caller]
fn check(text: &str, edit: Edit, expected: &str) {
    assert_eq!(one(text, edit), expected);
}

// ---- exact results ------------------------------------------------------------------------

#[test]
fn a_value_is_replaced_and_nothing_else() {
    let text = "[menus.m]\r\nscale  =  1.0   # big\r\n  hotkey='F1'";
    check(
        text,
        set("menus.m.scale", Val::Float(2.0)),
        "[menus.m]\r\nscale  =  2.0   # big\r\n  hotkey='F1'",
    );
    // The same value in another spelling stays as written.
    check(text, set("menus.m.hotkey", s("F1")), text);
}

#[test]
fn a_new_key_goes_after_the_last_one_of_its_table() {
    let text = "[menus.m]\r\n  hotkey = \"F1\"";
    let added = one(text, set("menus.m.centre", s("music")));
    assert_eq!(
        added,
        "[menus.m]\r\n  hotkey = \"F1\"\r\n  centre = \"music\""
    );
    check(&added, remove("menus.m.centre"), text);

    let text = "[tuning]\ntap_ms = 1\n#   explains tap_ms\n\n[search]\n";
    check(
        text,
        set("tuning.flash_ms", Val::Int(3)),
        "[tuning]\ntap_ms = 1\n#   explains tap_ms\nflash_ms = 3\n\n[search]\n",
    );
}

#[test]
fn missing_tables_get_a_header() {
    check(
        "a = 1\n",
        set("plugins.music.click", s("next")),
        "a = 1\n\n[plugins.music]\nclick = \"next\"\n",
    );
    // A menu that exists only through its items.
    check(
        "[[menus.m.slots]]\nid = \"a\"\n",
        set("menus.m.scale", Val::Int(2)),
        "[menus.m]\nscale = 2\n\n[[menus.m.slots]]\nid = \"a\"\n",
    );
    // Below one item of a list the header stands inside that item.
    check(
        "[[menus.m.slots]]\nid = \"a\"\n\n[[menus.m.slots]]\nid = \"b\"\n",
        set("menus.m.slots.0.linux.label", s("A")),
        "[[menus.m.slots]]\nid = \"a\"\n\n[menus.m.slots.linux]\nlabel = \"A\"\n\n[[menus.m.slots]]\nid = \"b\"\n",
    );
    check("", set("version", Val::Int(1)), "version = 1\n");
}

#[test]
fn inline_tables_and_dotted_keys_stay_what_they_are() {
    let text = "[[menus.m.slots]]\naction = { type = \"run\", exe = \"a\" }\n";
    check(
        text,
        set("menus.m.slots.0.action.args", Val::List(vec![s("-n")])),
        "[[menus.m.slots]]\naction = { type = \"run\", exe = \"a\", args = [\"-n\"] }\n",
    );
    check(
        text,
        remove("menus.m.slots.0.action.exe"),
        "[[menus.m.slots]]\naction = { type = \"run\" }\n",
    );
    check(
        text,
        remove("menus.m.slots.0.action.type"),
        "[[menus.m.slots]]\naction = { exe = \"a\" }\n",
    );
    let text = "[menus.m]\ntheme.color.bg = \"#000\"\nscale = 1\n";
    check(
        text,
        set("menus.m.theme.color.fg", s("#fff")),
        "[menus.m]\ntheme.color.bg = \"#000\"\ntheme.color.fg = \"#fff\"\nscale = 1\n",
    );
    check(text, remove("menus.m.theme"), "[menus.m]\nscale = 1\n");
}

#[test]
fn a_whole_action_can_be_set_and_removed() {
    let text = "[[menus.m.slots]]\nid = \"a\"\n[menus.m.slots.action]\ntype = \"run\"  # kind\nexe = \"a\"\n";
    let open = table([("type", s("open")), ("target", s("t"))]);
    check(
        text,
        set("menus.m.slots.0.action", open),
        "[[menus.m.slots]]\nid = \"a\"\n[menus.m.slots.action]\ntype = \"open\"  # kind\ntarget = \"t\"\n",
    );
    check(
        text,
        remove("menus.m.slots.0.action"),
        "[[menus.m.slots]]\nid = \"a\"\n",
    );
    // The last key goes, the header stays.
    check(
        "[tuning]\ntap_ms = 1\n",
        remove("tuning.tap_ms"),
        "[tuning]\n",
    );
}

const THREE: &str = "[menus.m]
hotkey = \"F1\"

# about a
[[menus.m.slots]]
id = \"a\"
# more on a

# about b
[[menus.m.slots]]
id = \"b\"  # b
[menus.m.slots.linux]
label = \"B\"

[[menus.m.slots]]
id = \"c\"

# free note
";

#[test]
fn items_move_and_go_with_their_comments() {
    let list = slots_path("m", &[]);
    let moved = one(
        THREE,
        Edit::MoveItem {
            list: list.clone(),
            from: 0,
            to: 1,
        },
    );
    assert_eq!(
        moved,
        "[menus.m]\nhotkey = \"F1\"\n\n# about b\n[[menus.m.slots]]\nid = \"b\"  # b\n\
         [menus.m.slots.linux]\nlabel = \"B\"\n\n# about a\n[[menus.m.slots]]\nid = \"a\"\n\
         # more on a\n\n[[menus.m.slots]]\nid = \"c\"\n\n# free note\n"
    );
    check(
        &moved,
        Edit::MoveItem {
            list: list.clone(),
            from: 1,
            to: 0,
        },
        THREE,
    );
    check(
        THREE,
        Edit::RemoveItem {
            list: list.clone(),
            index: 1,
        },
        "[menus.m]\nhotkey = \"F1\"\n\n# about a\n[[menus.m.slots]]\nid = \"a\"\n# more on a\n\n\
         [[menus.m.slots]]\nid = \"c\"\n\n# free note\n",
    );
    let copy = one(
        THREE,
        Edit::DuplicateItem {
            list: list.clone(),
            index: 1,
            id: "b2".into(),
        },
    );
    assert!(copy.contains(
        "label = \"B\"\n\n[[menus.m.slots]]\nid = \"b2\"  # b\n[menus.m.slots.linux]\nlabel = \"B\"\n\n[[menus"
    ));
    check(&copy, Edit::RemoveItem { list, index: 2 }, THREE);
}

#[test]
fn a_comment_below_an_item_does_not_pass_to_another() {
    let tight = "[[a]]\nx = 1\n[[a]]\nx = 2\n# about 2\n";
    let refused = apply(
        tight,
        &[Edit::MoveItem {
            list: path("a"),
            from: 1,
            to: 0,
        }],
    );
    assert!(
        matches!(refused, Err(EditError::Unsupported(_))),
        "{refused:?}"
    );
    let added = one(
        tight,
        Edit::AddItem {
            list: path("a"),
            index: 2,
            item: table([("x", Val::Int(3))]),
        },
    );
    assert_eq!(added, format!("{tight}\n[[a]]\nx = 3\n"));
    check(&added, remove("a.2"), tight);
}

#[test]
fn elements_of_an_array_keep_their_comments() {
    let text = "items = [\n  # first\n  { id = \"a\" }, # A\n  { id = \"b\" } # B\n]\n";
    check(
        text,
        Edit::MoveItem {
            list: path("items"),
            from: 1,
            to: 0,
        },
        "items = [\n  { id = \"b\" }, # B\n  # first\n  { id = \"a\" } # A\n]\n",
    );
    let added = one(
        text,
        Edit::AddItem {
            list: path("items"),
            index: 2,
            item: table([("id", s("c"))]),
        },
    );
    assert_eq!(
        added,
        "items = [\n  # first\n  { id = \"a\" }, # A\n  { id = \"b\" }, # B\n  { id = \"c\" }\n]\n"
    );
    check(&added, remove("items.2"), text);
    check(
        text,
        remove("items.0"),
        "items = [\n  { id = \"b\" } # B\n]\n",
    );

    let text = "a = [{ id = \"a\" }, { id = \"b\" }]";
    check(text, remove("a.0"), "a = [{ id = \"b\" }]");
    check(text, remove("a.1"), "a = [{ id = \"a\" }]");
    check(
        "a = []",
        Edit::AddItem {
            list: path("a"),
            index: 0,
            item: table([]),
        },
        "a = [{}]",
    );
}

#[test]
fn menus_are_added_removed_and_renamed() {
    let added = one(
        THREE,
        Edit::AddMenu {
            name: "n".into(),
            menu: table([("hotkey", s("F2")), ("slots", Val::List(vec![item("x")]))]),
        },
    );
    assert_eq!(
        added,
        format!(
            "{THREE}\n[menus.n]\nhotkey = \"F2\"\n\n[[menus.n.slots]]\nid = \"x\"\n\
             action = {{ type = \"open\", target = \"x\" }}\n"
        )
    );
    check(&added, Edit::RemoveMenu { name: "n".into() }, THREE);

    let renamed = one(
        THREE,
        Edit::RenameMenu {
            from: "m".into(),
            to: "main menu".into(),
        },
    );
    assert_eq!(renamed, THREE.replace("menus.m", "menus.\"main menu\""));
    check(
        "[menus]\nm . scale = 1\n\"m\".sweep = 9\n",
        Edit::RenameMenu {
            from: "m".into(),
            to: "n".into(),
        },
        "[menus]\nn . scale = 1\nn.sweep = 9\n",
    );
}

#[test]
fn centre_is_changed_in_the_spelling_that_is_there() {
    check(
        "[menus.m]\ncenter = \"empty\"\n",
        set("menus.m.centre", s("music")),
        "[menus.m]\ncenter = \"music\"\n",
    );
}

#[test]
fn strings_never_span_lines() {
    let out = one("a = 1\n", set("a", s("x\r\ny\"\\")));
    assert_eq!(out, "a = \"x\\r\\ny\\\"\\\\\"\n");
}

#[test]
fn what_cannot_be_changed_exactly_is_refused() {
    let refused = |text: &str, edit: Edit| {
        let error = apply(text, &[edit]).unwrap_err();
        assert!(
            matches!(error, EditError::Unsupported(_)),
            "{text}: {error:?}"
        );
    };
    // a new value would drop the comment inside the old one
    refused("a = [\n 1, # one\n]\n", set("a", Val::List(vec![])));
    // a list of blocks is changed item by item
    refused("[[a]]\n", set("a", Val::List(vec![])));
    refused("[a]\n", set("a", Val::Int(1)));
    refused("a = 1\n", set("a.b", Val::Int(1)));
    // one item written in two places
    refused(
        "[[m.slots]]\n[t]\n[m.slots.linux]\n[[m.slots]]\n",
        Edit::MoveItem {
            list: path("m.slots"),
            from: 0,
            to: 1,
        },
    );
    refused(
        "menus = { m = {} }\n",
        Edit::RenameMenu {
            from: "m".into(),
            to: "n".into(),
        },
    );
    refused(
        "menus = { m = {} }\n",
        Edit::AddMenu {
            name: "n".into(),
            menu: table([]),
        },
    );
    assert!(matches!(apply("a = [", &[]), Err(EditError::Syntax(_))));
    assert!(matches!(
        apply("", &[remove("a")]),
        Err(EditError::NotFound(_))
    ));
}

#[test]
fn a_byte_order_mark_stays() {
    check("\u{feff}a = 1\n", set("a", Val::Int(2)), "\u{feff}a = 2\n");
    assert!(parse("\u{feff}version = 1\n", Os::Linux).is_ok());
}

// ---- random edits -------------------------------------------------------------------------

const SYNTHETIC: &str = r##"# my settings

version = 1
some_future_key = [1, 2]   # unknown, kept

[tuning]
tap_ms = 250 # quick

# The big one.
[menus.main]
hotkey = "Ctrl+Alt+Space"
mystery = { a = 1 }
theme.color.accent = '#e5353b'

# The first item.
[[menus.main.slots]]
id = "t1"
label = "Terminal"
action = { type = "run", exe = "wt.exe", elevate = true }
[menus.main.slots.linux]
action = { type = "run", exe = "konsole" }

[[menus.main.slots]]
  id = "t2"
  label = """Two
lines"""
  [menus.main.slots.action]
  type = "submenu"

  # inside the small wheel
  [[menus.main.slots.action.items]]
  id = "s1"
  action = { type = "open", target = "https://example.com/1" }

  [[menus.main.slots.action.items]]
  id = "s2"   # second
  action.type = "keys"
  action.keys = "Ctrl+C"

  [[menus.main.slots.action.items]]
  id = "s3"
  action = { type = "submenu", items = [
    # deepest
    { id = "d1", action = { type = "text", text = "a # b" } },
    { id = "d2", action = { type = "builtin", name = "back" } }, # back
    # third
    { id = "d3", action = { type = "builtin", name = "reload" } },
    { id = "d4", weight = 2.0, action = { type = "builtin", name = "quit" } }
  ] }

  [[menus.main.slots.action.items]]
  id = "s4"
  action = { type = "builtin", name = "reload" }

# Only for Windows.
[[menus.main.slots]]
id = "t3"
[menus.main.slots.windows]
action = { type = "open", target = "C:\\" }

[[menus.main.slots]]
id = "t4"
action = { type = "chain", steps = [{ type = "keys", keys = "Ctrl+C" }] }

[menus.small]
slots = [{ id = "a1", action = { type = "builtin", name = "reload" } }, { id = "a2" }, { id = "a3", color = "#fff" }, { id = "a4" }]
center = "music"

[apps."game.exe"]
typing = "off"

[plugins.launcher]
folders = "D:\\Tools"

# the end"##;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}

/// The model: the file as `toml` reads it, without empty tables and lists (a `[[...]]` list
/// disappears with its last item, an inline one stays as `[]`).
fn model(text: &str) -> Value {
    let mut value = Value::Table(
        text.trim_start_matches('\u{feff}')
            .parse::<Table>()
            .unwrap(),
    );
    prune(&mut value);
    value
}

fn prune(value: &mut Value) -> bool {
    match value {
        Value::Table(t) => {
            let gone: Vec<String> = t
                .iter_mut()
                .filter_map(|(k, v)| (!prune(v)).then(|| k.clone()))
                .collect();
            for k in gone {
                t.remove(&k);
            }
            !t.is_empty()
        }
        Value::Array(a) => {
            for v in a.iter_mut() {
                prune(v);
            }
            !a.is_empty()
        }
        _ => true,
    }
}

fn get<'a>(value: &'a mut Value, at: &[Seg]) -> Option<&'a mut Value> {
    at.iter().try_fold(value, |v, seg| match seg {
        Seg::Key(k) => v.as_table_mut()?.get_mut(k),
        Seg::Index(i) => v.as_array_mut()?.get_mut(*i),
    })
}

fn to_toml(val: &Val) -> Value {
    match val {
        Val::Bool(b) => Value::Boolean(*b),
        Val::Int(i) => Value::Integer(*i),
        Val::Float(f) => Value::Float(*f),
        Val::Str(s) => Value::String(s.clone()),
        Val::List(l) => Value::Array(l.iter().map(to_toml).collect()),
        Val::Table(t) => Value::Table(t.iter().map(|(k, v)| (k.clone(), to_toml(v))).collect()),
    }
}

/// Paths of every list of items in the model.
fn lists(root: &mut Value) -> Vec<Vec<Seg>> {
    fn walk(list: Vec<Seg>, root: &mut Value, out: &mut Vec<Vec<Seg>>) {
        let Some(len) = get(root, &list).and_then(|l| l.as_array()).map(Vec::len) else {
            return;
        };
        for i in 0..len {
            let mut inner = list.clone();
            inner.extend([Seg::Index(i), "action".into(), "items".into()]);
            walk(inner, root, out);
        }
        out.push(list);
    }
    let names: Vec<String> = menu_names(root);
    let mut out = Vec::new();
    for name in names {
        walk(slots_path(&name, &[]), root, &mut out);
    }
    out
}

fn menu_names(root: &mut Value) -> Vec<String> {
    get(root, &path("menus"))
        .and_then(|m| m.as_table())
        .map_or_else(Vec::new, |m| m.keys().cloned().collect())
}

/// Whether `small` is `big` with one run of bytes taken out.
fn one_cut(big: &str, small: &str) -> bool {
    let (big, small) = (big.as_bytes(), small.as_bytes());
    if small.len() > big.len() {
        return false;
    }
    let head = big.iter().zip(small).take_while(|(a, b)| a == b).count();
    let tail = big
        .iter()
        .rev()
        .zip(small.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    head + tail >= small.len()
}

/// As `one_cut`, allowing for the one comma an array element needs or takes with it.
fn one_cut_or_comma(big: &str, small: &str) -> bool {
    one_cut(big, small)
        || big
            .match_indices(',')
            .any(|(i, _)| one_cut(&format!("{}{}", &big[..i], &big[i + 1..]), small))
}

/// Where the value of `at` is written, looked up without the code under test.
fn value_span(text: &str, at: &[Seg]) -> Option<std::ops::Range<usize>> {
    let doc = toml_edit::Document::parse(text).unwrap();
    let mut item: &toml_edit::Item = doc.as_item();
    for seg in at {
        item = match seg {
            Seg::Key(k) => item.get(k.as_str())?,
            Seg::Index(i) => item.get(*i)?,
        };
    }
    item.as_value()?.span()
}

#[track_caller]
fn only_the_value_changed(old: &str, new: &str, at: &[Seg], context: &str) {
    let body = old.trim_start_matches('\u{feff}');
    let bom = old.len() - body.len();
    let span = value_span(body, at).unwrap_or_else(|| panic!("{context}: no value"));
    assert!(
        new.starts_with(&old[..span.start + bom]),
        "{context}: bytes before changed"
    );
    assert!(
        new.ends_with(&old[span.end + bom..]),
        "{context}: bytes after changed"
    );
}

fn sorted_bytes(text: &str) -> Vec<u8> {
    let mut b = text.as_bytes().to_vec();
    b.sort_unstable();
    b
}

/// One random edit: applied to the text and to the model, with the checks that fit its kind.
/// Returns false when the edit is refused.
fn random_edit(rng: &mut Rng, text: &mut String, n: usize, context: &str) -> bool {
    let mut expected = model(text);
    let lists = lists(&mut expected);
    if lists.is_empty() {
        return true;
    }
    let list = rng.pick(&lists).clone();
    let len = get(&mut expected, &list).unwrap().as_array().unwrap().len();
    let index = rng.below(len);
    let mut slot = list.clone();
    slot.push(index.into());
    let names = menu_names(&mut expected);
    let fresh = format!("new{n}");

    let kind = rng.below(10);
    let edit = match kind {
        0 | 1 => {
            let (mut at, value) = match rng.below(9) {
                0 => (slot.clone(), ("label", s("Na me #\"'"))),
                1 => (slot.clone(), ("weight", Val::Float(2.5))),
                2 => (slot.clone(), ("icon", s("builtin:star"))),
                3 => (
                    slot.clone(),
                    ("action", table([("type", s("open")), ("target", s("y"))])),
                ),
                4 => (
                    path(&format!("menus.{}", rng.pick(&names))),
                    ("scale", Val::Float(1.5)),
                ),
                5 => (
                    path(&format!("menus.{}", rng.pick(&names))),
                    ("centre", s("empty")),
                ),
                6 => (
                    path(&format!("menus.{}.theme.color", rng.pick(&names))),
                    ("accent", s("#123456")),
                ),
                7 => (path("plugins.music"), ("click", s("next"))),
                _ => (path("tuning"), ("tap_ms", Val::Int(300))),
            };
            let (key, value) = value;
            at.push(key.into());
            // The other spelling of `centre` is the same setting.
            if key == "centre" {
                let mut other = at.clone();
                *other.last_mut().unwrap() = "center".into();
                if get(&mut expected, &other).is_some() {
                    at = other;
                }
            }
            Edit::Set { path: at, value }
        }
        2 => {
            let mut at = slot.clone();
            at.push((*rng.pick(&["label", "icon", "color", "weight"])).into());
            if get(&mut expected, &at).is_none() {
                return true;
            }
            Edit::Remove { path: at }
        }
        3 => Edit::AddItem {
            list: list.clone(),
            index: rng.below(len + 1),
            item: item(&fresh),
        },
        4 => Edit::MoveItem {
            list: list.clone(),
            from: index,
            to: rng.below(len),
        },
        5 => Edit::DuplicateItem {
            list: list.clone(),
            index,
            id: fresh.clone(),
        },
        6 => Edit::RemoveItem {
            list: list.clone(),
            index,
        },
        7 if rng.below(3) == 0 => Edit::RemoveMenu {
            name: rng.pick(&names).clone(),
        },
        8 if rng.below(3) == 0 => Edit::AddMenu {
            name: fresh.clone(),
            menu: table([
                ("scale", Val::Int(1)),
                ("slots", Val::List(vec![item("x"), item("y")])),
            ]),
        },
        9 if rng.below(3) == 0 => Edit::RenameMenu {
            from: rng.pick(&names).clone(),
            to: fresh.clone(),
        },
        _ => return true,
    };
    let context = format!("{context}, edit {n}: {edit:?}");

    let existed = match &edit {
        Edit::Set { path, .. } => get(&mut expected, path).is_some(),
        _ => false,
    };
    let old = text.clone();
    let new = match apply(&old, std::slice::from_ref(&edit)) {
        Ok(new) => new,
        Err(EditError::Unsupported(_)) => return false,
        Err(e) => panic!("{context}: {e}\n{old}"),
    };
    let context = format!("{context}\n--- before\n{old}\n--- after\n{new}");

    match &edit {
        Edit::Set { path, value } => {
            let mut at = &mut expected;
            for seg in &path[..path.len() - 1] {
                at = match seg {
                    Seg::Key(k) => at
                        .as_table_mut()
                        .unwrap()
                        .entry(k.clone())
                        .or_insert_with(|| Value::Table(Table::new())),
                    Seg::Index(i) => &mut at.as_array_mut().unwrap()[*i],
                };
            }
            let Some(Seg::Key(key)) = path.last() else {
                unreachable!()
            };
            at.as_table_mut()
                .unwrap()
                .insert(key.clone(), to_toml(value));
            if existed {
                if value_span(old.trim_start_matches('\u{feff}'), path).is_some() {
                    only_the_value_changed(&old, &new, path, &context);
                }
            } else {
                assert!(one_cut(&new, &old), "{context}: not a pure insertion");
                let headers = |t: &str| {
                    t.lines()
                        .filter(|l| l.trim_start().starts_with('['))
                        .count()
                };
                if headers(&old) == headers(&new) {
                    let back = one(&new, Edit::Remove { path: path.clone() });
                    assert_eq!(back, old, "{context}: set then remove");
                }
            }
        }
        Edit::Remove { path } => {
            let (Seg::Key(key), parent) = path.split_last().unwrap() else {
                unreachable!()
            };
            get(&mut expected, parent)
                .unwrap()
                .as_table_mut()
                .unwrap()
                .remove(key);
            assert!(one_cut_or_comma(&old, &new), "{context}: not a single cut");
        }
        Edit::AddItem { index, item, .. } => {
            get(&mut expected, &list)
                .unwrap()
                .as_array_mut()
                .unwrap()
                .insert(*index, to_toml(item));
            assert!(
                one_cut_or_comma(&new, &old),
                "{context}: not a pure insertion"
            );
            let back = one(
                &new,
                Edit::RemoveItem {
                    list: list.clone(),
                    index: *index,
                },
            );
            assert_eq!(back, old, "{context}: add then remove");
        }
        Edit::MoveItem { from, to, .. } => {
            let a = get(&mut expected, &list).unwrap().as_array_mut().unwrap();
            let moved = a.remove(*from);
            a.insert(*to, moved);
            assert_eq!(
                sorted_bytes(&old),
                sorted_bytes(&new),
                "{context}: bytes changed"
            );
            let back = one(
                &new,
                Edit::MoveItem {
                    list: list.clone(),
                    from: *to,
                    to: *from,
                },
            );
            assert_eq!(back, old, "{context}: move there and back");
        }
        Edit::DuplicateItem { index, id, .. } => {
            let a = get(&mut expected, &list).unwrap().as_array_mut().unwrap();
            let mut copy = a[*index].clone();
            copy.as_table_mut()
                .unwrap()
                .insert("id".into(), Value::String(id.clone()));
            a.insert(index + 1, copy);
            assert!(
                one_cut_or_comma(&new, &old),
                "{context}: not a pure insertion"
            );
            let back = one(
                &new,
                Edit::RemoveItem {
                    list: list.clone(),
                    index: index + 1,
                },
            );
            assert_eq!(back, old, "{context}: duplicate then remove");
        }
        Edit::RemoveItem { index, .. } => {
            let gone = get(&mut expected, &list)
                .unwrap()
                .as_array_mut()
                .unwrap()
                .remove(*index);
            // An item written in several places would need several cuts.
            assert!(
                one_cut_or_comma(&old, &new),
                "{context}: not a single cut of {gone}"
            );
        }
        Edit::RemoveMenu { name } => {
            get(&mut expected, &path("menus"))
                .unwrap()
                .as_table_mut()
                .unwrap()
                .remove(name);
            assert!(new.len() < old.len());
            // Every line that is left was there, in the same order.
            let mut before = old.lines();
            assert!(
                new.lines().all(|l| before.any(|b| b == l)),
                "{context}: a line changed"
            );
        }
        Edit::AddMenu { name, menu } => {
            let Value::Table(menus) = get(&mut expected, &path("menus")).unwrap() else {
                unreachable!()
            };
            menus.insert(name.clone(), to_toml(menu));
            assert!(one_cut(&new, &old), "{context}: not a pure insertion");
            let back = one(&new, Edit::RemoveMenu { name: name.clone() });
            assert_eq!(back, old, "{context}: add then remove");
        }
        Edit::RenameMenu { from, to } => {
            let menus = get(&mut expected, &path("menus"))
                .unwrap()
                .as_table_mut()
                .unwrap();
            let menu = menus.remove(from).unwrap();
            menus.insert(to.clone(), menu);
            let back = one(
                &new,
                Edit::RenameMenu {
                    from: to.clone(),
                    to: from.clone(),
                },
            );
            // A quoted or spaced spelling of the name comes back bare.
            assert_eq!(
                model(&back),
                model(&old),
                "{context}: rename there and back"
            );
            assert_eq!(new.lines().count(), old.lines().count(), "{context}");
        }
    }
    prune(&mut expected);
    assert_eq!(model(&new), expected, "{context}: wrong model");
    // A submenu without items is not a config haven takes (`save` refuses it): check the edit,
    // then go on from the file as it was.
    let emptied = matches!(edit, Edit::RemoveItem { .. }) && len == 1 && list.len() > 3;
    match parse(&new, Os::Linux) {
        Ok(_) => *text = new,
        Err(issues) => assert!(emptied, "{context}: haven refuses it: {issues:?}"),
    }
    true
}

fn run(name: &str, base: &str, seeds: u64) {
    parse(base, Os::Linux).unwrap_or_else(|e| panic!("{name}: {e:?}"));
    let seeds = std::env::var("HAVEN_EDIT_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(seeds);
    let (mut done, mut refused) = (0, 0);
    for seed in 1..=seeds {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut text = base.to_owned();
        for n in 0..25 {
            let context = format!("{name}, seed {seed}");
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                random_edit(&mut rng, &mut text, n, &context)
            }));
            match result {
                Ok(true) => done += 1,
                Ok(false) => refused += 1,
                Err(e) => {
                    eprintln!("FAILED: {name}, seed {seed}, edit {n}");
                    std::panic::resume_unwind(e);
                }
            }
        }
    }
    println!("{name}: {done} edits passed, {refused} refused");
    assert!(
        refused * 10 < done,
        "{name}: {refused} of {} refused",
        done + refused
    );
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
fn random_edits_over_the_starter_config() {
    run("starter", STARTER_CONFIG_TOML, 60);
    run(
        "starter crlf",
        &STARTER_CONFIG_TOML.replace("\r\n", "\n").replace('\n', "\r\n"),
        20,
    );
}

#[test]
fn random_edits_over_the_reference() {
    run("reference", &reference(), 12);
}

#[test]
fn random_edits_over_a_realistic_file() {
    run("synthetic", SYNTHETIC, 80);
}

#[test]
fn random_edits_over_crlf_without_a_final_newline() {
    let crlf = SYNTHETIC.replace('\n', "\r\n");
    assert!(!crlf.ends_with('\n'));
    run("synthetic crlf", &crlf, 60);
    run("synthetic bom", &format!("\u{feff}{SYNTHETIC}\n"), 20);
}

#[test]
fn random_edits_over_the_file_named_by_the_environment() {
    if let Ok(file) = std::env::var("HAVEN_EDIT_FILE") {
        run("given file", &std::fs::read_to_string(file).unwrap(), 200);
    }
}

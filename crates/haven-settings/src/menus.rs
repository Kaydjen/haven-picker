//! The pages of the menus: the wheel of one menu, the item picked in it and the menu's own
//! settings. Every action becomes edits of the file. The hotkey recorder is in `recorder.rs`,
//! the drawing of the wheel in `editor_wheel.rs`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use haven_api::{MAX_SLOTS, MIN_SLOTS, Os};
use haven_config::edit::{Edit, Seg, Val};
use toml_edit::{Item as Toml, Value};

use crate::entries::{self, Entry};
use crate::host::{Host, ProgramPicker};
use crate::model::{LOOK, MENU, PLUGINS};
use crate::state::{App, UiEvent, format_number, heading, note, shown_text, ITEM_DELETED, MENU_DELETED};
use crate::editor_wheel::Spot;
use crate::view::{Control, Item, ItemKind, MenuHead, Page, PreviewKind, View};

/// What the menu pages remember between two actions.
#[derive(Debug, Clone, Default)]
pub(crate) struct MenuState {
    /// The menu shown; the first one when there is no such menu.
    pub name: String,
    /// The items with smaller wheels that were opened, from the top.
    pub path: Vec<usize>,
    /// The item that is edited; `None` shows the centre and the menu itself.
    pub pick: Option<usize>,
    /// The id of an item for which "Start a program" is chosen while no program is typed yet.
    pub draft: Option<String>,
    /// "Delete menu" waits for the answer.
    pub asking: bool,
    /// An item held by the mouse: where it was, and where it was dragged to.
    pub drag: Option<(usize, Option<usize>)>,
    /// Where the pointer rests on the wheel, from -1 to 1 across the picture.
    pub hover: Option<(f32, f32)>,
}

const ONE_MENU: &str = "haven needs one menu.";

/// The kinds of action, in the words of the page.
pub(crate) const ACTION_TYPES: &[(&str, &str)] = &[
    ("run", "Start a program"),
    ("open", "Open a file, folder or web page"),
    ("keys", "Press keys"),
    ("text", "Type text"),
    ("chain", "Several steps"),
    ("submenu", "Open a smaller wheel"),
    ("builtin", "haven command"),
    ("plugin", "Plugin action"),
];

const COMMANDS: &[(&str, &str)] = &[
    ("settings", "Open settings"),
    ("config_reference", "Open the config reference"),
    ("reload", "Reload settings"),
    ("show_log", "Open the log"),
    ("search", "Open the search field"),
    ("back", "Back to the bigger wheel"),
    ("quit", "Quit haven"),
];

const STEP_KINDS: &[(&str, &str)] = &[
    ("run", "Program"),
    ("open", "Open"),
    ("keys", "Keys"),
    ("text", "Text"),
    ("builtin", "haven"),
];

const ID_RULE: &str = "The short name must be filled in and different for every item.";
const FROM_WINDOWS: &str =
    "This comes from the Windows version of this item; change it in config.toml.";

/// The table `key` of a table.
pub(crate) fn get<'a>(value: &'a Val, key: &str) -> Option<&'a Val> {
    match value {
        Val::Table(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn text_of<'a>(value: &'a Val, key: &str) -> &'a str {
    match get(value, key) {
        Some(Val::Str(s)) => s,
        _ => "",
    }
}

fn table(entries: &[(&str, Val)]) -> Val {
    Val::Table(
        entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
    )
}

fn str_val(s: &str) -> Val {
    Val::Str(s.to_owned())
}

/// `over` laid on `base` the way haven lays the table of one system over an item.
fn merged(base: Option<&Val>, over: Option<&Val>) -> Val {
    match (base, over) {
        (Some(Val::Table(b)), Some(Val::Table(o))) => {
            let kind = |t: &[(String, Val)]| {
                t.iter()
                    .find(|(k, _)| k == "type")
                    .map(|(_, v)| v.clone())
            };
            if kind(o).is_some() && kind(o) != kind(b) {
                return Val::Table(o.clone());
            }
            let mut out = b.clone();
            for (key, value) in o {
                if let Some(at) = out.iter().position(|(k, _)| k == key) {
                    out[at].1 = merged(Some(&out[at].1.clone()), Some(value));
                } else {
                    out.push((key.clone(), value.clone()));
                }
            }
            Val::Table(out)
        }
        (_, Some(o)) => o.clone(),
        (Some(b), None) => b.clone(),
        (None, None) => Val::Table(Vec::new()),
    }
}

fn from_value(value: &Value) -> Val {
    match value {
        Value::String(s) => Val::Str(s.value().clone()),
        Value::Integer(i) => Val::Int(*i.value()),
        Value::Float(f) => Val::Float(*f.value()),
        Value::Boolean(b) => Val::Bool(*b.value()),
        Value::Datetime(d) => Val::Str(d.value().to_string()),
        Value::Array(a) => Val::List(a.iter().map(from_value).collect()),
        Value::InlineTable(t) => Val::Table(
            t.iter()
                .map(|(k, v)| (k.to_owned(), from_value(v)))
                .collect(),
        ),
    }
}

fn from_table(t: &toml_edit::Table) -> Val {
    Val::Table(
        t.iter()
            .filter_map(|(k, item)| {
                let v = match item {
                    Toml::Value(v) => from_value(v),
                    Toml::Table(t) => from_table(t),
                    Toml::ArrayOfTables(a) => Val::List(a.iter().map(from_table).collect()),
                    Toml::None => return None,
                };
                Some((k.to_owned(), v))
            })
            .collect(),
    )
}

/// The table of one menu as the file spells it.
fn menu_table(text: &str, name: &str) -> Val {
    toml_edit::Document::parse(text)
        .ok()
        .and_then(|doc| {
            let root = from_table(doc.as_table());
            get(&root, "menus").and_then(|m| get(m, name)).cloned()
        })
        .unwrap_or_else(|| Val::Table(Vec::new()))
}

/// One wheel of the menu: its items and where their list is in the file.
pub(crate) struct Level {
    pub slots: Vec<Val>,
    at: Vec<Seg>,
    /// The words on the item that opens this wheel.
    pub parent: String,
}

fn list_of(value: Option<&Val>) -> Vec<Val> {
    match value {
        Some(Val::List(l)) => l.clone(),
        _ => Vec::new(),
    }
}

/// The wheel reached through `path`, and how much of the path exists.
fn level(menu: &Val, name: &str, path: &[usize], os: Os) -> (Level, usize) {
    let mut level = Level {
        slots: list_of(get(menu, "slots")),
        at: vec!["menus".into(), name.into(), "slots".into()],
        parent: String::new(),
    };
    for (depth, &i) in path.iter().enumerate() {
        let Some(slot) = level.slots.get(i) else {
            return (level, depth);
        };
        let over = get(slot, os.key());
        let action = merged(get(slot, "action"), over.and_then(|o| get(o, "action")));
        if text_of(&action, "type") != "submenu" {
            return (level, depth);
        }
        let mut at = level.at.clone();
        at.push(i.into());
        let over_items = over
            .and_then(|o| get(o, "action"))
            .and_then(|a| get(a, "items"));
        let items = if over_items.is_some() {
            at.push(os.key().into());
            over_items
        } else {
            get(slot, "action").and_then(|a| get(a, "items"))
        };
        at.extend(["action".into(), "items".into()]);
        level = Level {
            slots: list_of(items),
            at,
            parent: label_of(slot, os),
        };
    }
    (level, path.len())
}

fn label_of(slot: &Val, os: Os) -> String {
    let over = get(slot, os.key());
    let label = match over.map(|o| text_of(o, "label")) {
        Some(l) if !l.is_empty() => l,
        _ => text_of(slot, "label"),
    };
    if label.is_empty() {
        text_of(slot, "id").to_owned()
    } else {
        label.to_owned()
    }
}

/// The item that is edited.
struct Slot {
    id: String,
    /// Path of its table in the file.
    at: Vec<Seg>,
    base: Val,
    /// The table of this system, if the item has one.
    over: Option<Val>,
    os: Os,
}

impl Slot {
    fn new(level: &Level, index: usize, os: Os) -> Option<Self> {
        let table = level.slots.get(index)?;
        let mut at = level.at.clone();
        at.push(index.into());
        Some(Self {
            id: text_of(table, "id").to_owned(),
            at,
            base: table.clone(),
            over: get(table, os.key()).cloned(),
            os,
        })
    }

    fn over_action(&self) -> Option<&Val> {
        self.over.as_ref().and_then(|o| get(o, "action"))
    }

    fn action(&self) -> Val {
        merged(get(&self.base, "action"), self.over_action())
    }

    fn field(&self, key: &str) -> Option<&Val> {
        self.over
            .as_ref()
            .and_then(|o| get(o, key))
            .or_else(|| get(&self.base, key))
    }

    /// Where `key` of the item is written: the table of this system if it says so already.
    fn path(&self, key: &str) -> Vec<Seg> {
        let mut at = self.at.clone();
        if self.over.as_ref().is_some_and(|o| get(o, key).is_some()) {
            at.push(self.os.key().into());
        }
        at.push(key.into());
        at
    }

    fn action_path(&self) -> Vec<Seg> {
        let mut at = self.at.clone();
        if self.over_action().is_some() {
            at.push(self.os.key().into());
        }
        at.push("action".into());
        at
    }

    /// The edit that writes `value` to `key` of the action, or takes the key out.
    fn set_action(&self, key: &str, value: Option<Val>) -> Result<Vec<Edit>, &'static str> {
        let mut path = self.action_path();
        path.push(key.into());
        let here = self.over_action().or_else(|| get(&self.base, "action"));
        if let Some(value) = value {
            return Ok(vec![Edit::Set { path, value }]);
        }
        let inherited = self.over_action().is_some_and(|o| {
            let base = get(&self.base, "action");
            base.is_some_and(|b| {
                get(b, key).is_some()
                    && (get(o, "type").is_none() || get(o, "type") == get(b, "type"))
            })
        });
        if inherited {
            let neutral = match key {
                "wait" | "detach" | "elevate" => Val::Bool(false),
                "args" => Val::List(Vec::new()),
                "window" => str_val("normal"),
                _ => return Err(FROM_WINDOWS),
            };
            return Ok(vec![Edit::Set {
                path,
                value: neutral,
            }]);
        }
        if here.is_some_and(|a| get(a, key).is_some()) {
            Ok(vec![Edit::Remove { path }])
        } else {
            Ok(Vec::new())
        }
    }
}

/// `-a "two words"` as the arguments of a program. A quote inside a word is written `\"`, and
/// backslashes count as such only in front of a quote, so that Windows paths need no care.
pub(crate) fn split_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut any = false;
    let mut slashes = 0;
    for c in text.chars() {
        if c == '\\' {
            slashes += 1;
            any = true;
            continue;
        }
        let before = std::mem::take(&mut slashes);
        if c == '"' {
            word.extend(std::iter::repeat_n('\\', before / 2));
            any = true;
            if before % 2 == 1 {
                word.push('"');
            } else {
                quoted = !quoted;
            }
            continue;
        }
        word.extend(std::iter::repeat_n('\\', before));
        if c.is_whitespace() && !quoted {
            if any {
                out.push(std::mem::take(&mut word));
                any = false;
            }
        } else {
            word.push(c);
            any = true;
        }
    }
    word.extend(std::iter::repeat_n('\\', slashes));
    if any {
        out.push(word);
    }
    out
}

/// The text that [`split_words`] takes apart into `list` again.
pub(crate) fn join_words(list: &[Val]) -> String {
    list.iter()
        .map(|v| join_word(&shown_text(v)))
        .collect::<Vec<_>>()
        .join(" ")
}

fn join_word(word: &str) -> String {
    let quoted = word.is_empty() || word.contains(char::is_whitespace);
    let mut out = String::new();
    let mut slashes = 0;
    for c in word.chars() {
        if c == '"' {
            // Twice the backslashes before it, and one for the quote itself.
            out.extend(std::iter::repeat_n('\\', slashes + 1));
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        out.push(c);
    }
    if quoted {
        out.extend(std::iter::repeat_n('\\', slashes));
        format!("\"{out}\"")
    } else {
        out
    }
}

/// `a=1; b=2` as a table. With `typed`, numbers and yes / no keep their kind.
pub(crate) fn split_pairs(text: &str, typed: bool) -> Option<Val> {
    let mut out: Vec<(String, Val)> = Vec::new();
    for part in text.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (key, value) = part.split_once('=')?;
        let (key, value) = (key.trim(), value.trim());
        if key.is_empty() || out.iter().any(|(k, _)| k == key) {
            return None;
        }
        let value = match value {
            "true" if typed => Val::Bool(true),
            "false" if typed => Val::Bool(false),
            _ => match (value.parse::<i64>(), value.parse::<f64>()) {
                (Ok(n), _) if typed => Val::Int(n),
                (_, Ok(n)) if typed && n.is_finite() => Val::Float(n),
                _ => str_val(value),
            },
        };
        out.push((key.to_owned(), value));
    }
    Some(Val::Table(out))
}

fn join_pairs(value: Option<&Val>) -> String {
    match value {
        Some(Val::Table(entries)) => entries
            .iter()
            .map(|(k, v)| format!("{k}={}", shown_text(v)))
            .collect::<Vec<_>>()
            .join("; "),
        _ => String::new(),
    }
}

/// The value one step of a chain is about.
fn main_key(kind: &str) -> &'static str {
    match kind {
        "run" => "exe",
        "open" => "target",
        "keys" => "keys",
        "text" => "text",
        "plugin" => "action",
        _ => "name",
    }
}

fn new_value(kind: &str, os: Os) -> &'static str {
    match kind {
        "run" if os == Os::Windows => "notepad",
        "run" => "konsole",
        "open" => "https://example.com",
        "keys" => "Ctrl+V",
        "text" => "Best regards",
        _ => "reload",
    }
}

fn step(kind: &str, value: &str) -> Val {
    table(&[("type", str_val(kind)), (main_key(kind), str_val(value))])
}

/// The action a freshly chosen kind starts with.
fn new_action(kind: &str) -> Option<Val> {
    let kind_of = ("type", str_val(kind));
    Some(match kind {
        "open" => table(&[kind_of, ("target", str_val("https://example.com"))]),
        "keys" => table(&[kind_of, ("keys", str_val("Ctrl+C"))]),
        "text" => table(&[kind_of, ("text", str_val("Best regards"))]),
        "chain" => table(&[
            kind_of,
            (
                "steps",
                Val::List(vec![
                    step("keys", "Ctrl+C"),
                    step("open", "https://example.com"),
                ]),
            ),
        ]),
        "builtin" => table(&[kind_of, ("name", str_val("reload"))]),
        "plugin" => table(&[
            kind_of,
            ("plugin", str_val("demo")),
            ("action", str_val("toast")),
        ]),
        "submenu" => table(&[
            kind_of,
            (
                "items",
                Val::List(new_items(&[], MIN_SLOTS)),
            ),
        ]),
        _ => return None,
    })
}

/// `count` new items with ids that none of `taken` has.
fn new_items(taken: &[Val], count: usize) -> Vec<Val> {
    let mut ids: Vec<String> = taken.iter().map(|s| text_of(s, "id").to_owned()).collect();
    let mut out = Vec::new();
    let mut n = 1;
    while out.len() < count {
        let id = format!("item-{n}");
        if !ids.contains(&id) {
            let label = if taken.is_empty() {
                format!("Item {n}")
            } else {
                "New item".to_owned()
            };
            out.push(table(&[
                ("id", str_val(&id)),
                ("label", str_val(&label)),
                (
                    "action",
                    table(&[
                        ("type", str_val("open")),
                        ("target", str_val("https://example.com")),
                    ]),
                ),
            ]));
            ids.push(id);
        }
        n += 1;
    }
    out
}

fn free_id(taken: &[Val], wanted: &str) -> String {
    (2..u32::MAX)
        .map(|n| format!("{wanted}-{n}"))
        .find(|id| taken.iter().all(|s| text_of(s, "id") != id))
        .unwrap_or_default()
}

/// Whether a folder of `PATH` has the program; `true` for what is no plain name.
fn on_path(exe: &str) -> bool {
    if exe.contains(['/', '{', '$', '~', '%']) {
        return true;
    }
    std::env::var_os("PATH")
        .is_none_or(|paths| std::env::split_paths(&paths).any(|dir| dir.join(exe).is_file()))
}

/// A path without the quotes that "Copy as path" of Windows puts around it.
fn unquoted(text: &str) -> &str {
    text.strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .map_or(text, str::trim)
}

/// How long an answer about a program holds: the page is made anew at every move of the pointer.
const FOUND_FOR: Duration = Duration::from_secs(2);

fn row(id: String, label: &str, control: Control, value: String) -> Item {
    Item {
        kind: ItemKind::Row,
        id,
        control,
        label: label.to_owned(),
        value,
        first: true,
        last: true,
        ..Item::default()
    }
}

fn button(command: &str, label: &str) -> Item {
    Item {
        kind: ItemKind::Button,
        id: command.to_owned(),
        label: label.to_owned(),
        ..Item::default()
    }
}

fn options(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect()
}

/// A row of buttons; `off` names up to two that cannot be pressed.
fn bar(id: &str, buttons: &[(&str, &str)], off: [&str; 2]) -> Item {
    let mut item = row(id.to_owned(), "", Control::Bar, off[0].to_owned());
    off[1].clone_into(&mut item.value2);
    item.options = options(buttons);
    item
}

impl<H: Host> App<H> {
    /// The menu the pages are about.
    pub(crate) fn menu_name(&self) -> String {
        let menus = entries::menus(&self.parsed());
        if menus.contains(&self.menu.name) {
            self.menu.name.clone()
        } else {
            menus.first().cloned().unwrap_or_default()
        }
    }

    pub(crate) fn menu_level(&self, text: &str) -> Level {
        let name = self.menu_name();
        level(&menu_table(text, &name), &name, &self.menu.path, self.os).0
    }

    /// Goes to the page of a menu.
    pub(crate) fn open_menu(&mut self, name: &str, pick: Option<usize>) {
        self.show(Page::Menu);
        name.clone_into(&mut self.menu.name);
        self.menu.path.clear();
        self.menu.pick = pick;
        self.errors.clear();
    }

    /// After an undo or a redo, `before` being the menus of the file until then: the page stays
    /// with a menu that only got its earlier name back.
    pub(crate) fn follow_menu(&mut self, before: &[String]) {
        self.menu.draft = None;
        self.menu.asking = false;
        let now = entries::menus(&self.parsed());
        if now.contains(&self.menu.name) {
            return;
        }
        let mut new = now.iter().filter(|m| !before.contains(m));
        if let (Some(name), None) = (new.next(), new.next()) {
            name.clone_into(&mut self.menu.name);
        }
    }

    /// Keeps the path and the picked item inside what the file has.
    pub(crate) fn settle(&mut self) {
        let name = self.menu_name();
        let menu = menu_table(&self.doc.shown(), &name);
        let (found, depth) = level(&menu, &name, &self.menu.path, self.os);
        if depth < self.menu.path.len() {
            self.menu.path.truncate(depth);
            self.menu.pick = None;
        }
        self.menu.pick = self
            .menu
            .pick
            .filter(|_| !found.slots.is_empty())
            .map(|i| i.min(found.slots.len() - 1));
    }

    fn picked(&self) -> Option<(Level, Slot)> {
        let level = self.menu_level(&self.doc.shown());
        let slot = Slot::new(&level, self.menu.pick?, self.os)?;
        Some((level, slot))
    }

    /// Picks another item or the centre.
    pub(crate) fn pick_item(&mut self, pick: Option<usize>) {
        if self.menu.pick != pick {
            self.menu.draft = None;
            self.menu.asking = false;
            self.errors.clear();
            self.stop_recording();
        }
        self.menu.pick = pick;
    }

    /// Whether the system finds the program of an item; `true` where the window cannot tell.
    fn program_found(&self, exe: &str) -> bool {
        match self.os {
            Os::Linux => on_path(exe),
            Os::Windows if haven_config::checkable(exe) => {
                let mut asked = self.found.borrow_mut();
                if let Some((name, at, found)) = &*asked
                    && name == exe
                    && at.elapsed() < FOUND_FOR
                {
                    return *found;
                }
                let found = self.host.program_found(exe);
                *asked = Some((exe.to_owned(), Instant::now(), found));
                found
            }
            _ => true,
        }
    }

    /// The file dialog for the row `id`; `None` while one is open or nothing can be changed.
    pub fn choose_program(&mut self, id: &str) -> Option<ProgramPicker> {
        if self.choosing.is_some() || self.doc.mistake().is_some() {
            return None;
        }
        let picker = self.host.program_picker()?;
        self.choosing = Some((id.to_owned(), self.menu_name(), self.menu.path.clone()));
        Some(picker)
    }

    /// The answer of the file dialog. It is for the item it was opened for, or for none.
    pub fn program_chosen(&mut self, answer: Result<Option<PathBuf>, String>) -> Option<String> {
        let (id, menu, path) = self.choosing.take()?;
        let file = match answer {
            Ok(file) => file?,
            Err(why) => return Some(format!("The file dialog did not open: {why}.")),
        };
        let slot = split_id(&id).map(|(_, slot)| slot.to_owned());
        let here = self.page == Page::Menu
            && self.menu_name() == menu
            && self.menu.path == path
            && self.picked().map(|(_, s)| s.id) == slot;
        if !here {
            return Some("Not changed: another item is open now.".to_owned());
        }
        self.command(&UiEvent::new("set", &id, &file.to_string_lossy()))
    }

    fn enter_submenu(&mut self) {
        let Some(i) = self.menu.pick else { return };
        self.menu.path.push(i);
        let inside = self.menu_level(&self.doc.shown());
        let name = self.menu_name();
        let menu = menu_table(&self.doc.shown(), &name);
        if level(&menu, &name, &self.menu.path, self.os).1 < self.menu.path.len()
            || inside.slots.is_empty()
        {
            self.menu.path.pop();
            return;
        }
        self.menu.pick = None;
        self.pick_item(Some(0));
    }

    fn leave_submenu(&mut self) {
        if let Some(i) = self.menu.path.pop() {
            self.menu.pick = None;
            self.pick_item(Some(i));
        }
    }

    /// Actions whose name starts with `menu-`.
    pub(crate) fn menu_command(&mut self, c: &UiEvent) -> Option<String> {
        let id = c.id.as_str();
        match c.name.as_str() {
            "menu-open" => self.open_menu(id, None),
            "menu-new" => return self.new_menu(),
            "menu-centre" => self.pick_item(None),
            "menu-add" => return self.add_item(),
            "menu-enter" => self.enter_submenu(),
            "menu-up" => self.leave_submenu(),
            "menu-delete" => self.menu.asking = true,
            "menu-delete-no" => self.menu.asking = false,
            "menu-delete-yes" => {
                self.menu.asking = false;
                let name = self.menu_name();
                return self.delete_menu(&name);
            }
            // From the list on the left: the page shown may be another one, so a refusal is said
            // in the message at the bottom.
            "menu-list-delete" => {
                let menus = entries::menus(&self.parsed());
                if !menus.iter().any(|m| m == id) {
                    return None;
                }
                if menus.len() < 2 {
                    return Some(ONE_MENU.to_owned());
                }
                let said = self.delete_menu(id);
                return self.errors.remove("item:bar").map(|(why, _)| why).or(said);
            }
            "menu-list-rename" => {
                if !entries::menus(&self.parsed()).iter().any(|m| m == id) {
                    return None;
                }
                let said = self.rename_menu(id, &c.value);
                return self.errors.remove("item:menuname").map(|(why, _)| why).or(said);
            }
            "menu-look" => {
                let name = self.menu_name();
                self.show(Page::Look);
                self.tab = LOOK.iter().position(|t| t.title == "Colours").unwrap_or(0);
                self.scope = Some(name);
            }
            _ => {}
        }
        None
    }

    fn delete_menu(&mut self, name: &str) -> Option<String> {
        let shown = self.menu_name() == name;
        let edit = Edit::RemoveMenu { name: name.to_owned() };
        let said = self.write("item:bar", vec![edit], "");
        if self.errors.contains_key("item:bar") {
            return said;
        }
        if shown && self.doc.failure().is_none() {
            self.menu.name.clear();
            self.menu.path.clear();
            self.menu.pick = None;
        }
        said.or_else(|| self.deleted(MENU_DELETED))
    }

    /// The words after something was deleted, once it is gone from the file.
    fn deleted(&self, words: &str) -> Option<String> {
        self.doc.failure().is_none().then(|| words.to_owned())
    }

    fn new_menu(&mut self) -> Option<String> {
        let menus = entries::menus(&self.parsed());
        let name = (2..u32::MAX)
            .map(|n| format!("menu-{n}"))
            .find(|n| menus.iter().all(|m| !m.eq_ignore_ascii_case(n)))?;
        let items = Val::List(new_items(&[], MIN_SLOTS));
        let edit = Edit::AddMenu {
            name: name.clone(),
            menu: table(&[("slots", items)]),
        };
        self.show(Page::Menu);
        let said = self.write("item:bar", vec![edit], "");
        if !entries::menus(&self.parsed()).contains(&name) {
            return said;
        }
        self.open_menu(&name, None);
        said.or_else(|| Some("New menu with 4 items. Give it a hotkey.".to_owned()))
    }

    fn add_item(&mut self) -> Option<String> {
        let level = self.menu_level(&self.doc.shown());
        let len = level.slots.len();
        if len >= MAX_SLOTS {
            return None;
        }
        // A wheel that is short of items gets all it lacks, so that haven takes the file.
        let count = MIN_SLOTS.saturating_sub(len).max(1);
        let edits = new_items(&level.slots, count)
            .into_iter()
            .enumerate()
            .map(|(n, item)| Edit::AddItem {
                list: level.at.clone(),
                index: len + n,
                item,
            })
            .collect();
        self.pick_item(None);
        let said = self.write("item:bar", edits, "");
        if !self.errors.contains_key("item:bar") {
            self.pick_item(Some(len));
        }
        said
    }

    pub(crate) fn move_item(&mut self, from: usize, to: usize) -> Option<String> {
        let level = self.menu_level(&self.doc.shown());
        if from == to || from >= level.slots.len() || to >= level.slots.len() {
            return None;
        }
        let edit = Edit::MoveItem {
            list: level.at,
            from,
            to,
        };
        let said = self.write("item:bar", vec![edit], "");
        if !self.errors.contains_key("item:bar") {
            self.menu.pick = Some(to);
        }
        said
    }

    /// The buttons of the menu pages whose name starts with `item-`.
    pub(crate) fn item_command(&mut self, c: &UiEvent) -> Option<String> {
        match c.name.as_str() {
            "item-muson" => {
                let path = ["plugins", "music", "enabled"].map(str::to_owned);
                let edit = Edit::Set {
                    path: path.iter().map(|p| Seg::from(p.as_str())).collect(),
                    value: Val::Bool(true),
                };
                return self.write("item:bar", vec![edit], "");
            }
            "item-hole" => {
                let name = self.menu_name();
                let edit = Edit::Set {
                    path: vec!["menus".into(), name.as_str().into(), "inner".into()],
                    value: Val::Int(54),
                };
                return self.write("item:bar", vec![edit], "");
            }
            "item-plugins" => self.show(Page::Plugins),
            "item-step-add" => {
                let (_, slot) = self.picked()?;
                let mut steps = list_of(get(&slot.action(), "steps"));
                steps.push(step("keys", "Ctrl+V"));
                return self.write_action("item:bar", &slot, "steps", Some(Val::List(steps)), "");
            }
            "item-step-del" => {
                let (key, _) = split_id(&c.id)?;
                let at: usize = key.strip_prefix("step.")?.parse().ok()?;
                let (_, slot) = self.picked()?;
                let mut steps = list_of(get(&slot.action(), "steps"));
                if steps.len() < 2 || at >= steps.len() {
                    return None;
                }
                steps.remove(at);
                self.errors.clear();
                return self.write_action("item:bar", &slot, "steps", Some(Val::List(steps)), "");
            }
            _ => {
                let (level, slot) = self.picked()?;
                let i = self.menu.pick?;
                let len = level.slots.len();
                match c.name.as_str() {
                    "item-move-back" => return self.move_item(i, (i + len - 1) % len),
                    "item-move-on" => return self.move_item(i, (i + 1) % len),
                    "item-copy" if len < MAX_SLOTS => {
                        let edit = Edit::DuplicateItem {
                            list: level.at,
                            index: i,
                            id: free_id(&level.slots, &slot.id),
                        };
                        let said = self.write("item:bar", vec![edit], "");
                        if !self.errors.contains_key("item:bar") {
                            self.pick_item(Some(i + 1));
                        }
                        return said;
                    }
                    "item-delete" if len > MIN_SLOTS => {
                        let edit = Edit::RemoveItem {
                            list: level.at,
                            index: i,
                        };
                        self.menu.draft = None;
                        self.errors.clear();
                        let said = self.write("item:bar", vec![edit], "");
                        self.settle();
                        if !self.errors.contains_key("item:bar") {
                            return said.or_else(|| self.deleted(ITEM_DELETED));
                        }
                        return said;
                    }
                    _ => {}
                }
            }
        }
        None
    }

    fn write_action(
        &mut self,
        id: &str,
        slot: &Slot,
        key: &str,
        value: Option<Val>,
        typed: &str,
    ) -> Option<String> {
        match slot.set_action(key, value) {
            Ok(edits) if edits.is_empty() => {
                self.errors.remove(id);
                None
            }
            Ok(edits) => self.write(id, edits, typed),
            Err(why) => self.refuse(id, why, typed),
        }
    }

    /// `set`, `choose` and `toggle` of a row whose id starts with `item:`.
    pub(crate) fn item_value(&mut self, id: &str, value: &str, how: &str) -> Option<String> {
        if id == "item:menuname" {
            let name = self.menu_name();
            return self.rename_menu(&name, value);
        }
        let (key, slot_id) = split_id(id)?;
        let (level, slot) = self.picked()?;
        // What was typed for another item than the one shown now is dropped.
        if slot.id != slot_id {
            return None;
        }
        let text = if key == "exe" { unquoted(value.trim()) } else { value.trim() };
        let action = slot.action();
        match key {
            "name" => return self.set_field(id, &slot, "label", value),
            "icon" => {
                if how == "set"
                    && !text.is_empty()
                    && let Some(why) = self.no_picture(text)
                {
                    return self.refuse(id, why, value);
                }
                return self.set_field(id, &slot, "icon", text);
            }
            "color" => {
                let colour = if how == "pick" {
                    let n: Vec<f64> = value.split(',').filter_map(|p| p.parse().ok()).collect();
                    let [hue, saturation, brightness] = n[..] else {
                        return None;
                    };
                    let [r, g, b] = crate::state::from_hsv(hue, saturation, brightness);
                    format!("#{r:02x}{g:02x}{b:02x}")
                } else {
                    text.to_ascii_lowercase()
                };
                if !colour.is_empty()
                    && (!colour.starts_with('#')
                        || haven_ui::theme::Rgba::parse(&colour).is_none())
                {
                    return self.refuse(id, "A colour looks like #e5353b.", value);
                }
                return self.set_field(id, &slot, "color", &colour);
            }
            "weight" | "height" => return self.set_number(id, &slot, key, text),
            "id" => {
                if text == slot.id {
                    self.errors.remove(id);
                    return None;
                }
                if text.is_empty() || level.slots.iter().any(|s| text_of(s, "id") == text) {
                    return self.refuse(id, ID_RULE, value);
                }
                let edit = Edit::Set {
                    path: slot.path("id"),
                    value: str_val(text),
                };
                if self.menu.draft.as_deref() == Some(slot.id.as_str()) {
                    self.menu.draft = Some(text.to_owned());
                }
                return self.write(id, vec![edit], value);
            }
            "type" => return self.set_type(id, &slot, text),
            _ => {}
        }
        if let Some(at) = key.strip_prefix("step.") {
            return self.set_step(id, &slot, at.parse().ok()?, None, value);
        }
        if let Some(at) = key.strip_prefix("stepkind.") {
            return self.set_step(id, &slot, at.parse().ok()?, Some(text), "");
        }
        let draft = self.menu.draft.as_deref() == Some(slot.id.as_str());
        if draft {
            if key != "exe" || text.is_empty() {
                return self.refuse(id, "Type the program to start.", value);
            }
            let said = self.replace_action(
                id,
                &slot,
                table(&[("type", str_val("run")), ("exe", str_val(text))]),
                value,
            );
            if !self.errors.contains_key(id) {
                self.menu.draft = None;
            }
            return said;
        }
        let new = match key {
            "exe" | "target" | "keys" | "text" => {
                if text.is_empty() {
                    return self.refuse(id, "This cannot be empty.", value);
                }
                let kept = if key == "text" { value } else { text };
                Some(str_val(kept))
            }
            "args" => {
                let words = split_words(text);
                (!words.is_empty()).then(|| Val::List(words.iter().map(|w| str_val(w)).collect()))
            }
            "cwd" | "scope" => (!text.is_empty()).then(|| str_val(text)),
            "env" | "params" => match split_pairs(text, key == "params") {
                Some(Val::Table(pairs)) if pairs.is_empty() => None,
                Some(pairs) => Some(pairs),
                None => return self.refuse(id, "Write it as name=value; name=value.", value),
            },
            "shell" | "if_running" => (!text.is_empty()).then(|| str_val(text)),
            "window" => (text != "normal").then(|| str_val(text)),
            "stdout" => (text != "nothing").then(|| str_val(text)),
            "wait" | "detach" | "elevate" => (text == "1").then_some(Val::Bool(true)),
            "name" | "command" => Some(str_val(text)),
            "plugin" | "action" => {
                if text.is_empty() {
                    return self.refuse(id, "This cannot be empty.", value);
                }
                Some(str_val(text))
            }
            _ => return None,
        };
        let key = if key == "command" { "name" } else { key };
        if get(&action, key) == new.as_ref() {
            self.errors.remove(id);
            return None;
        }
        self.write_action(id, &slot, key, new, value)
    }

    fn set_field(&mut self, id: &str, slot: &Slot, key: &str, text: &str) -> Option<String> {
        if slot.field(key).map(shown_text).unwrap_or_default() == text {
            self.errors.remove(id);
            return None;
        }
        let path = slot.path(key);
        let edit = if text.is_empty() {
            Edit::Remove { path }
        } else {
            Edit::Set {
                path,
                value: str_val(text),
            }
        };
        self.write(id, vec![edit], text)
    }

    fn set_number(&mut self, id: &str, slot: &Slot, key: &str, text: &str) -> Option<String> {
        let (min, max) = if key == "weight" {
            (0.1, 10.0)
        } else {
            (0.5, 1.2)
        };
        let Ok(n) = text.replace(',', ".").parse::<f64>() else {
            return self.refuse(id, "Type a number.", text);
        };
        if !(min..=max).contains(&n) {
            let (a, b) = (format_number(min), format_number(max));
            return self.refuse(id, format!("The allowed range is {a} to {b}."), text);
        }
        let n = (n * 1000.0).round() / 1000.0;
        // 1 is what an item without the key has.
        let usual = (n - 1.0).abs() < 1e-9;
        let path = slot.path(key);
        let edit = match slot.field(key) {
            None if usual => {
                self.errors.remove(id);
                return None;
            }
            Some(_) if usual => Edit::Remove { path },
            _ => Edit::Set {
                path,
                value: entries::number_val(n),
            },
        };
        self.write(id, vec![edit], text)
    }

    /// Puts `action` in the place of the item's action.
    fn replace_action(
        &mut self,
        id: &str,
        slot: &Slot,
        action: Val,
        typed: &str,
    ) -> Option<String> {
        let edit = Edit::Set {
            path: slot.action_path(),
            value: action,
        };
        self.write(id, vec![edit], typed)
    }

    fn set_type(&mut self, id: &str, slot: &Slot, kind: &str) -> Option<String> {
        self.errors.clear();
        self.menu.draft = None;
        if text_of(&slot.action(), "type") == kind {
            return None;
        }
        if kind == "run" {
            self.menu.draft = Some(slot.id.clone());
            return None;
        }
        let action = new_action(kind)?;
        if kind == "submenu" && slot.over_action().is_some() {
            // A smaller wheel is the same on every system: the override goes.
            let mut over = slot.at.clone();
            over.push(slot.os.key().into());
            if !matches!(&slot.over, Some(Val::Table(t)) if t.len() == 1) {
                over.push("action".into());
            }
            let mut path = slot.at.clone();
            path.push("action".into());
            let edits = vec![
                Edit::Remove { path: over },
                Edit::Set {
                    path,
                    value: action,
                },
            ];
            return self.write(id, edits, "");
        }
        self.replace_action(id, slot, action, "")
    }

    fn set_step(
        &mut self,
        id: &str,
        slot: &Slot,
        at: usize,
        kind: Option<&str>,
        value: &str,
    ) -> Option<String> {
        let mut steps = list_of(get(&slot.action(), "steps"));
        let old = steps.get(at)?.clone();
        steps[at] = match kind {
            Some(kind) if text_of(&old, "type") == kind => return None,
            Some(kind) => step(kind, new_value(kind, slot.os)),
            None => {
                let kind = text_of(&old, "type");
                let key = main_key(kind);
                let text = match kind {
                    "text" => value,
                    "run" => unquoted(value.trim()),
                    _ => value.trim(),
                };
                if text.is_empty() {
                    return self.refuse(id, "This cannot be empty.", value);
                }
                if text_of(&old, key) == text {
                    self.errors.remove(id);
                    return None;
                }
                let Val::Table(mut entries) = old.clone() else {
                    return None;
                };
                if let Some(entry) = entries.iter_mut().find(|(k, _)| k == key) {
                    entry.1 = str_val(text);
                } else {
                    entries.push((key.to_owned(), str_val(text)));
                }
                Val::Table(entries)
            }
        };
        self.write_action(id, slot, "steps", Some(Val::List(steps)), value)
    }

    /// Why `text` is no picture haven can draw.
    fn no_picture(&self, text: &str) -> Option<&'static str> {
        if let Some(name) = text.strip_prefix("builtin:") {
            return haven_ui::icons::builtin(name)
                .is_none()
                .then_some("haven has no picture of this name.");
        }
        let path = std::path::Path::new(text);
        let path = match self.doc.dirs().config_file().parent() {
            Some(folder) if path.is_relative() => folder.join(path),
            _ => path.to_owned(),
        };
        match std::fs::read(path) {
            Err(_) => Some("There is no file of this name."),
            Ok(bytes) => haven_ui::icons::rasterize(&bytes, 32)
                .is_none()
                .then_some("This file is not an SVG or PNG picture."),
        }
    }

    fn rename_menu(&mut self, from: &str, typed: &str) -> Option<String> {
        let id = "item:menuname";
        let to = typed.trim();
        let shown = self.menu_name() == from;
        if to == from {
            self.errors.remove(id);
            return None;
        }
        if to.is_empty()
            || !to
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return self.refuse(id, "Letters, digits, - and _ only, no spaces.", typed);
        }
        if entries::menus(&self.parsed())
            .iter()
            .any(|m| m.eq_ignore_ascii_case(to) && m != from)
        {
            return self.refuse(id, "There is already a menu with this name.", typed);
        }
        let edit = Edit::RenameMenu {
            from: from.to_owned(),
            to: to.to_owned(),
        };
        let said = self.write(id, vec![edit], typed);
        if entries::menus(&self.parsed()).iter().any(|m| m == to) {
            if shown {
                to.clone_into(&mut self.menu.name);
            }
            if self.scope.as_deref() == Some(from) {
                self.scope = Some(to.to_owned());
            }
        }
        said
    }

    /// The page of the current menu.
    pub(crate) fn menu_page(&self, view: &mut View) {
        let text = self.doc.shown();
        let name = self.menu_name();
        view.title = format!("Menu {name}");
        if name.is_empty() {
            return;
        }
        let level = self.menu_level(&text);
        let pick = self
            .menu
            .pick
            .filter(|i| *i < level.slots.len());
        let mut head = MenuHead {
            can_add: level.slots.len() < MAX_SLOTS,
            centre: pick.is_none(),
            ..MenuHead::default()
        };
        if !self.menu.path.is_empty() {
            head.up = if self.menu.path.len() == 1 {
                name.clone()
            } else {
                "Bigger wheel".to_owned()
            };
            head.here.clone_from(&level.parent);
        }
        head.under = self.under_pointer(&level, &name, &head.up);
        view.editor = Some(head);
        view.preview = Some(PreviewKind::Edit);
        match pick.and_then(|i| Slot::new(&level, i, self.os)) {
            Some(slot) => self.item_editor(&level, &slot, view),
            None => self.centre_editor(&text, &name, view),
        }
        join_cards(&mut view.items);
        for item in &mut view.items {
            if item.kind == ItemKind::Row && item.desc.is_empty() {
                full_words(&item.id).clone_into(&mut item.desc);
            }
        }
        for item in &mut view.items {
            if let Some((why, typed)) = self.errors.get(&item.id)
                && item.id.starts_with("item:")
            {
                item.error.clone_from(why);
                if item.control == Control::Step {
                    item.value2.clone_from(typed);
                } else if !matches!(item.control, Control::Switch | Control::Bar) {
                    item.value.clone_from(typed);
                }
            }
        }
    }

    /// The words beside the pointer: whose settings a click on the wheel shows.
    fn under_pointer(&self, level: &Level, name: &str, up: &str) -> String {
        if self.menu.drag.is_some_and(|(_, to)| to.is_some()) {
            return String::new();
        }
        match self.menu.hover.and_then(|at| self.spot_at(at)) {
            Some(Spot::Centre) if up.is_empty() => format!("Settings of the menu \"{name}\""),
            Some(Spot::Centre) if up == name => format!("Back to the menu \"{name}\""),
            Some(Spot::Centre) => "Back to the bigger wheel".to_owned(),
            Some(Spot::Item(i)) => level.slots.get(i).map_or_else(String::new, |slot| {
                format!("Settings of the item \"{}\"", label_of(slot, self.os))
            }),
            Some(Spot::Outside) | None => String::new(),
        }
    }

    fn item_editor(&self, level: &Level, slot: &Slot, view: &mut View) {
        let id = |key: &str| format!("item:{key}:{}", slot.id);
        let field = |key: &str| slot.field(key).map(shown_text).unwrap_or_default();
        let out = &mut view.items;

        let mut name = row(id("name"), "Name", Control::Line, field("label"));
        name.value2.clone_from(&slot.id);
        out.push(name);

        let action = slot.action();
        let draft = self.menu.draft.as_deref() == Some(slot.id.as_str());
        let kind = if draft {
            "run"
        } else {
            text_of(&action, "type")
        };
        let mut kinds = row(
            id("type"),
            "When chosen",
            Control::List,
            kind.to_owned(),
        );
        kinds.options = options(ACTION_TYPES);
        if kind != "submenu" && self.menu.path.len() >= 2 {
            kinds.options.retain(|(k, _)| k != "submenu");
        }
        out.push(kinds);
        let empty = Val::Table(Vec::new());
        self.action_rows(slot, kind, if draft { &empty } else { &action }, out);
        if slot.over_action().is_some() && !draft {
            let base = get(&slot.base, "action");
            let kind = base.map_or("", |b| text_of(b, "type"));
            let what = base
                .map(|b| text_of(b, main_key(kind)))
                .filter(|v| !v.is_empty())
                .or_else(|| {
                    ACTION_TYPES
                        .iter()
                        .find(|(k, _)| *k == kind)
                        .map(|(_, words)| *words)
                });
            let (here, there) = match self.os {
                Os::Linux => ("Linux", "Windows"),
                Os::Windows => ("Windows", "Linux"),
                Os::Other => ("this system", "Windows"),
            };
            out.push(note(&match what {
                Some(what) => format!("Used on {here}. On {there} this item does: {what}."),
                None => format!("Used on {here} only."),
            }));
        }

        let icon = field("icon");
        let mut pictures = row(id("icon"), "Picture", Control::Icons, icon.clone());
        pictures.value2 = if icon.starts_with("builtin:") {
            String::new()
        } else {
            icon.clone()
        };
        if !icon.is_empty()
            && let Some(why) = self.no_picture(&icon)
        {
            why.clone_into(&mut pictures.error);
        }
        out.push(pictures);

        let set = ["weight", "height", "color"]
            .iter()
            .any(|k| slot.field(k).is_some());
        let fold = format!("item-size:{}", slot.id);
        let open = set != self.unfolded.contains(&fold);
        out.push(Item {
            kind: ItemKind::Fold,
            id: fold,
            label: "Size and colour".to_owned(),
            on: open,
            ..Item::default()
        });
        if open {
            let number = |key: &str, label: &str, desc: &str, lo: f64, hi: f64, step: f64| {
                let mut item = row(id(key), label, Control::Number, String::new());
                desc.clone_into(&mut item.desc);
                item.number = match &self.held {
                    Some((held, n)) if *held == item.id => *n,
                    _ => field(key).parse().unwrap_or(1.0),
                };
                item.value = format_number(item.number);
                (item.lo, item.hi, item.step) = (lo, hi, step);
                "×".clone_into(&mut item.unit);
                item
            };
            out.push(number("weight", "Width", "", 0.3, 3.0, 0.1));
            out.push(number("height", "Height", "", 0.5, 1.2, 0.05));
            let color = field("color");
            let mut colour = row(
                id("color"),
                "Colour",
                Control::Colour,
                color.clone(),
            );
            colour.colour = haven_ui::theme::Rgba::parse(&color)
                .map_or(0, |c| u32::from_be_bytes([c.a, c.r, c.g, c.b]));
            out.push(colour);
            out.push(row(
                id("id"),
                "Config name",
                Control::Line,
                slot.id.clone(),
            ));
        }

        let len = level.slots.len();
        let off = [
            if len <= MIN_SLOTS {
                "item-delete"
            } else {
                ""
            },
            if len >= MAX_SLOTS {
                "item-copy"
            } else {
                ""
            },
        ];
        out.push(bar(
            "item:bar",
            &[
                ("item-move-back", "Move back"),
                ("item-move-on", "Move on"),
                ("item-copy", "Duplicate"),
                ("item-delete", "Delete"),
            ],
            off,
        ));
        if len <= MIN_SLOTS {
            out.push(note(
                "A wheel needs 4 to 12 items, so none can be deleted now.",
            ));
        }
    }

    /// The fields of one kind of action.
    fn action_rows(&self, slot: &Slot, kind: &str, action: &Val, out: &mut Vec<Item>) {
        let id = |key: &str| format!("item:{key}:{}", slot.id);
        let text = |key: &str| get(action, key).map(shown_text).unwrap_or_default();
        let line = |key: &str, label: &str, value: String, placeholder: &str| {
            let mut item = row(id(key), label, Control::Line, value);
            placeholder.clone_into(&mut item.value2);
            item
        };
        let choice = |key: &str, label: &str, value: String, list: &[(&str, &str)]| {
            let mut item = row(id(key), label, Control::List, value);
            item.options = options(list);
            item
        };
        let switch = |key: &str, label: &str| {
            let mut item = row(id(key), label, Control::Switch, String::new());
            item.on = get(action, key) == Some(&Val::Bool(true));
            item
        };
        match kind {
            "run" => {
                let exe = text("exe");
                let mut program = line("exe", "Program", exe.clone(), new_value("run", self.os));
                program.on = self.host.program_picker().is_some();
                if !exe.is_empty() && !self.program_found(&exe) {
                    program.error = format!("haven did not find \"{exe}\" on this computer.");
                }
                out.push(program);
                if self.menu.draft.as_deref() == Some(slot.id.as_str()) {
                    return;
                }
                let args = match get(action, "args") {
                    Some(Val::List(l)) => join_words(l),
                    _ => String::new(),
                };
                out.push(line(
                    "args",
                    "Start options",
                    args,
                    "{selection} is the selected text",
                ));
                let used = [
                    "cwd",
                    "env",
                    "shell",
                    "wait",
                    "detach",
                    "elevate",
                    "window",
                    "if_running",
                    "stdout",
                ]
                .iter()
                .any(|k| get(action, k).is_some());
                let fold = format!("item-more:{}", slot.id);
                let open = used != self.unfolded.contains(&fold);
                out.push(Item {
                    kind: ItemKind::Fold,
                    id: fold,
                    label: "More options".to_owned(),
                    on: open,
                    ..Item::default()
                });
                if !open {
                    return;
                }
                out.push(line(
                    "cwd",
                    "Start folder",
                    text("cwd"),
                    "The folder haven started in",
                ));
                out.push(line(
                    "env",
                    "Variables",
                    join_pairs(get(action, "env")),
                    "MODE=dark; LANG=en",
                ));
                out.push(choice(
                    "shell",
                    "Use a shell",
                    text("shell"),
                    &[
                        ("", "No"),
                        ("sh", "sh"),
                        ("pwsh", "PowerShell"),
                        ("cmd", "cmd (Windows only)"),
                    ],
                ));
                out.push(switch("wait", "Wait until it ends"));
                out.push(switch("detach", "Separate from haven"));
                out.push(heading("Windows only"));
                out.push(switch("elevate", "Run as administrator"));
                let window = match text("window") {
                    w if w.is_empty() => "normal".to_owned(),
                    w => w,
                };
                out.push(choice(
                    "window",
                    "Window",
                    window,
                    &[
                        ("normal", "Normal"),
                        ("minimized", "Minimized"),
                        ("maximized", "Maximized"),
                        ("hidden", "Hidden"),
                    ],
                ));
                out.push(heading("Not working yet"));
                out.push(choice(
                    "if_running",
                    "Already running",
                    text("if_running"),
                    &[
                        ("", "Nothing special"),
                        ("focus", "Bring it to the front"),
                        ("new", "Start another"),
                        ("ignore", "Do nothing"),
                    ],
                ));
                let stdout = match text("stdout") {
                    s if s.is_empty() => "nothing".to_owned(),
                    s => s,
                };
                out.push(choice(
                    "stdout",
                    "Its output",
                    stdout,
                    &[
                        ("nothing", "Nothing"),
                        ("copy", "Copy it"),
                        ("paste", "Paste it"),
                        ("toast", "Show it as a message"),
                    ],
                ));
            }
            "open" => out.push(line(
                "target",
                "What to open",
                text("target"),
                "",
            )),
            "keys" => out.push(line("keys", "Keys", text("keys"), "Ctrl+Shift+T")),
            "text" => out.push(line("text", "Text to type", text("text"), "")),
            "builtin" => {
                out.push(choice("command", "Command", text("name"), COMMANDS));
                if text("name") == "search" {
                    out.push(line(
                        "scope",
                        "Search only in",
                        text("scope"),
                        "All plugins",
                    ));
                }
            }
            "plugin" => {
                let plugin = text("plugin");
                let mut names: Vec<(&str, &str)> =
                    PLUGINS.iter().map(|p| (p.id, p.name)).collect();
                if !plugin.is_empty() && PLUGINS.iter().all(|p| p.id != plugin) {
                    names.push((&plugin, &plugin));
                }
                out.push(choice("plugin", "Plugin", plugin.clone(), &names));
                out.push(line("action", "Action", text("action"), ""));
                out.push(line(
                    "params",
                    "Values",
                    join_pairs(get(action, "params")),
                    "text=hi",
                ));
            }
            "chain" => {
                out.push(heading("Steps, from top to bottom"));
                let steps = list_of(get(action, "steps"));
                for (n, one) in steps.iter().enumerate() {
                    let kind = text_of(one, "type");
                    let mut item = row(
                        id(&format!("step.{n}")),
                        "",
                        Control::Step,
                        kind.to_owned(),
                    );
                    item.value2 = get(one, main_key(kind))
                        .map(shown_text)
                        .unwrap_or_default();
                    item.unit = id(&format!("stepkind.{n}"));
                    item.options = options(STEP_KINDS);
                    if STEP_KINDS.iter().all(|(k, _)| *k != kind) {
                        item.options.push((kind.to_owned(), kind.to_owned()));
                    }
                    item.on = steps.len() > 1;
                    item.first = n == 0;
                    item.last = n + 1 == steps.len();
                    out.push(item);
                }
                out.push(button("item-step-add", "Add step"));
            }
            "submenu" => {
                let inside = list_of(get(action, "items")).len();
                out.push(button("menu-enter", &format!("Edit its {inside} items")));
            }
            _ => {}
        }
    }

    /// What the centre and the menu as a whole have.
    fn centre_editor(&self, text: &str, name: &str, view: &mut View) {
        let file = crate::doc::Parsed::new(text.to_owned());
        let setting = |key: &str| MENU.iter().find(|s| s.key == key).copied();
        let entry = |key: &str| setting(key).map(|s| entries::menu_entry(&file, name, s));
        let out = &mut view.items;
        out.push(heading("Centre of the wheel"));
        self.card(&file, entry("centre"), out);
        let value = |path: &[&str]| {
            file.value(&path.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>())
        };
        if value(&["menus", name, "centre"]) == Some(str_val("music")) {
            self.music_rows(&file, name, out);
        }

        out.push(heading(&format!("Menu {name}")));
        out.push(row(
            "item:menuname".to_owned(),
            "Name",
            Control::Line,
            name.to_owned(),
        ));
        let rest = MENU
            .iter()
            .filter(|s| s.key != "centre")
            .map(|s| entries::menu_entry(&file, name, *s));
        self.card(&file, rest, out);
        let alone = entries::menus(&file).len() < 2;
        if self.menu.asking && !alone {
            out.push(note(&format!(
                "Delete the menu {name} with all its items?"
            )));
            out.push(bar(
                "item:bar",
                &[("menu-delete-yes", "Delete"), ("menu-delete-no", "Keep")],
                ["", ""],
            ));
        } else {
            out.push(bar(
                "item:bar",
                &[
                    ("menu-look", "Give it its own look"),
                    ("menu-delete", "Delete menu"),
                ],
                [if alone { "menu-delete" } else { "" }, ""],
            ));
            if alone {
                out.push(note(ONE_MENU));
            }
        }
    }

    fn music_rows(&self, file: &crate::doc::Parsed, name: &str, out: &mut Vec<Item>) {
        let Some(music) = PLUGINS.iter().find(|p| p.id == "music") else {
            return;
        };
        let of = |key: &str| {
            music
                .settings
                .iter()
                .find(|s| s.key == key)
                .map(|s| Entry::new("Plugins, Music player", &["plugins", "music"], *s))
        };
        let value = |e: &Entry| file.value(&e.path).or_else(|| e.default.clone());
        if of("enabled").is_some_and(|e| value(&e) == Some(Val::Bool(false))) {
            out.push(note("The music player is turned off."));
            out.push(button("item-muson", "Turn it on"));
            return;
        }
        let inner = ["menus", name, "inner"].map(str::to_owned);
        let hole = file
            .value(&inner)
            .or_else(|| {
                MENU.iter()
                    .find(|s| s.key == "inner")
                    .and_then(|s| entries::menu_entry(file, name, *s).default)
            })
            .map(|v| shown_text(&v))
            .and_then(|v| v.parse::<f64>().ok());
        if hole.is_some_and(|h| h < 40.0) {
            out.push(note(
                "The hole is too small to see a cover well. 40 px or more works.",
            ));
            out.push(button("item-hole", "Make it 54 px"));
        }
        let mouse = ["click", "scroll", "right", "middle", "turn", "turn_s", "volume_step"];
        let record = of("look").is_some_and(|e| value(&e) == Some(str_val("record")));
        let rows = music
            .settings
            .iter()
            .map(|s| s.key)
            .filter(|k| *k != "enabled" && !mouse.contains(k) && (record || *k != "spin"))
            .filter_map(of);
        self.card(file, rows, out);
        out.push(heading("Mouse in the centre"));
        let turning = of("turn").and_then(|e| value(&e)) == Some(Val::Bool(true));
        let volume = of("scroll").is_some_and(|e| value(&e) == Some(str_val("volume")));
        let rows = mouse
            .iter()
            .filter(|k| (turning || **k != "turn_s") && (volume || **k != "volume_step"))
            .filter_map(|k| of(k));
        self.card(file, rows, out);
        out.push(button("item-plugins", "More about the player in Plugins"));
    }
}

/// Rows that follow each other make one card.
fn join_cards(items: &mut [Item]) {
    let is_row: Vec<bool> = items.iter().map(|i| i.kind == ItemKind::Row).collect();
    for (n, item) in items.iter_mut().enumerate() {
        if item.kind == ItemKind::Row {
            item.first = n == 0 || !is_row[n - 1];
            item.last = !is_row.get(n + 1).copied().unwrap_or(false);
        }
    }
}

/// What a row of the item editor does, for a pointer that rests on it.
fn full_words(id: &str) -> &'static str {
    let id = id.strip_prefix("item:").unwrap_or(id);
    let key = id.split(':').next().unwrap_or(id);
    match key {
        "name" => "The word shown on the item.",
        "type" => "What happens when you choose this item.",
        "icon" => "The picture on the item: one of haven's own, or a file of yours.",
        "weight" => "How much of the circle the item takes, compared with the others. 2 is twice as much.",
        "height" => "How far out the item reaches. Changes only its look.",
        "color" => "Colour of this item's name and picture.",
        "id" => "The name of this item in config.toml. Nobody sees it on the wheel.",
        "exe" => "The program that starts: its name, or the whole path to it.",
        "args" => "Words given to the program when it starts, such as a file to open.",
        "cwd" => "The folder the program works in when it starts.",
        "env" => "Extra variables for the program, as name=value, separated by ;",
        "shell" => "Runs the line through a command shell. Needed only for shell commands.",
        "wait" => "In a chain of actions, the next one starts only when this program has ended.",
        "detach" => "The program runs fully apart from haven. It keeps running without haven either way.",
        "elevate" => "Starts the program with administrator rights. Windows asks you first.",
        "window" => "How the window of the program opens.",
        "if_running" => "What happens when the program is open already.",
        "stdout" => "What happens to the text the program prints.",
        "target" => "A file, a folder or a web address. It opens in the program you normally use for it.",
        "keys" => "The keys haven presses for you, such as Ctrl+Shift+T.",
        "text" => "haven types this text into the window you were in.",
        "command" => "Something haven itself does.",
        "scope" => "Searches in one plugin only. Leave it empty to search in all.",
        "plugin" => "The plugin that does the work.",
        "action" => "The name of the action, as the plugin's guide calls it.",
        "params" => "Values the action needs, as name=value, separated by ;",
        "menuname" => "The name of this menu in the list on the left and in config.toml.",
        "bar" => "",
        _ if key.starts_with("step.") => "The steps run one after another, from top to bottom.",
        _ => "",
    }
}

/// `item:<key>:<id of the item>` in its two parts.
fn split_id(id: &str) -> Option<(&str, &str)> {
    id.strip_prefix("item:")?.split_once(':')
}

/// Whether an action of the menu pages would change the file.
pub(crate) fn changes_menu(c: &UiEvent) -> bool {
    let name = c.name.as_str();
    matches!(name, "menu-new" | "menu-add" | "menu-delete" | "menu-delete-yes" | "wheel-drop")
        || name.starts_with("menu-list-")
        || name.starts_with("item-")
        || name.starts_with("rec-") && name != "rec-stop"
        || c.id.starts_with("item:") && name != "fold"
        || name == "wheel-key" && matches!(c.value.as_str(), "move-next" | "move-prev" | "delete")
}

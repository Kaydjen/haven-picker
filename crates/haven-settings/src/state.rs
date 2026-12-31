//! The window without the window: which page is open, what it shows and what every action of the
//! user does to the file. Nothing here draws.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::time::Instant;

use haven_api::{Hotkey, Os};
use haven_config::edit::{Edit, Seg, Val};
use haven_ui::theme::Rgba;
use serde_json::Value;

use crate::doc::{Doc, Parsed, Refused, Travel};
use crate::editor_wheel::EditShot;
use crate::entries::{self, Entry, number_val};
use crate::host::Host;
use crate::menus::{MenuState, changes_menu};
use crate::model::{BEHAVIOUR, Group, Kind, LOOK, Num, PLUGINS, Preview, SEARCH, without_effect};
use crate::view::{Banner, Control, Item, ItemKind, Line, Page, PreviewKind, Reference, View};

/// Said after a change that is worth an "Undo" button beside the words.
const UNDOABLE: &[&str] = &[ALL_DEFAULT, ITEM_DELETED, MENU_DELETED];
pub(crate) const ITEM_DELETED: &str = "Item deleted.";
pub(crate) const MENU_DELETED: &str = "Menu deleted.";
const ALL_DEFAULT: &str = "Everything is back to default.";

/// Whether the message `said` comes with an "Undo" button.
pub fn offers_undo(said: &str) -> bool {
    UNDOABLE.contains(&said)
}

/// One action of the user: its name, the row or button it is about, and what was entered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiEvent {
    pub name: String,
    pub id: String,
    pub value: String,
}

impl UiEvent {
    pub fn new(name: &str, id: &str, value: &str) -> Self {
        Self {
            name: name.to_owned(),
            id: id.to_owned(),
            value: value.to_owned(),
        }
    }
}

/// What the wheel or field beside the rows is drawn from.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewSpec {
    pub kind: PreviewKind,
    /// The settings shown, a slider still held included.
    pub text: String,
    /// The menu drawn; `None` draws sample items.
    pub menu: Option<String>,
    /// Where the pointer is over the wheel, both from -1 to 1.
    pub pointer: Option<(f32, f32)>,
    /// What of the wheel is edited, on a menu page.
    pub edit: Option<EditShot>,
}

pub struct App<H: Host> {
    pub(crate) doc: Doc,
    pub(crate) host: H,
    pub(crate) os: Os,
    pub(crate) page: Page,
    pub(crate) tab: usize,
    pub(crate) scope: Option<String>,
    search: String,
    filter: String,
    /// The row a jump went to.
    hit: Option<String>,
    /// Rows with a refused value: `(what is wrong, what was typed)`.
    pub(crate) errors: HashMap<String, (String, String)>,
    pub(crate) unfolded: HashSet<String>,
    /// A slider that is being dragged.
    pub(crate) held: Option<(String, f64)>,
    pub(crate) menu: MenuState,
    /// The hotkey row that is being recorded, and why the last keys were not taken.
    pub(crate) recording: Option<String>,
    pub(crate) clash: Option<String>,
    /// The hotkey row with a field open for typing.
    pub(crate) typing: Option<String>,
    pointer: Option<(f32, f32)>,
    /// The wheel stands in its own small window.
    floating: bool,
    daemon: Option<Value>,
    autostart: Option<bool>,
    programs: Vec<String>,
    /// The last program asked about, when, and whether it was found.
    pub(crate) found: RefCell<Option<(String, Instant, bool)>>,
    /// The row a file dialog is open for, with its menu and wheel.
    pub(crate) choosing: Option<(String, String, Vec<usize>)>,
    /// The window was asked to close while something was not saved.
    closing: bool,
}

impl<H: Host> App<H> {
    pub fn new(doc: Doc, host: H, os: Os) -> Self {
        let daemon = host.state();
        let autostart = host.autostart();
        // For the page the window opens with.
        let programs = host.programs();
        Self {
            doc,
            host,
            os,
            page: Page::default(),
            tab: 0,
            scope: None,
            search: String::new(),
            filter: String::new(),
            hit: None,
            errors: HashMap::new(),
            unfolded: HashSet::new(),
            held: None,
            menu: MenuState::default(),
            recording: None,
            clash: None,
            typing: None,
            pointer: None,
            floating: false,
            daemon,
            autostart,
            programs,
            found: RefCell::new(None),
            choosing: None,
            closing: false,
        }
    }

    pub fn show(&mut self, page: Page) {
        self.stop_recording();
        self.typing = None;
        self.menu.draft = None;
        self.menu.asking = false;
        self.menu.drag = None;
        self.menu.hover = None;
        self.page = page;
        self.search.clear();
        self.hit = None;
        self.errors.clear();
        self.pointer = None;
        match page {
            Page::Programs | Page::Behaviour => self.programs = self.host.programs(),
            Page::Plugins => self.daemon = self.host.state(),
            Page::General => self.autostart = self.host.autostart(),
            _ => {}
        }
    }

    /// The file may have changed. The words to tell the user, if it did.
    pub fn file_changed(&mut self) -> Option<String> {
        let had_history = self.doc.can_undo() || self.doc.can_redo();
        if !self.doc.read() {
            return None;
        }
        self.errors.clear();
        let mut said =
            "config.toml was changed in another program. This is the new state.".to_owned();
        if had_history && !self.doc.can_undo() && !self.doc.can_redo() {
            said.push_str(" Undo starts again from here.");
        }
        Some(said)
    }

    /// Asks haven for its state again; whether what the window shows of it changed.
    pub fn refresh(&mut self) -> bool {
        let daemon = self.host.state();
        let part = |v: &Option<Value>| v.as_ref().map(|v| v["plugins"].clone());
        let changed = part(&self.daemon) != part(&daemon);
        self.daemon = daemon;
        changed
    }

    /// Does one action. The answer is a message for the user.
    pub fn command(&mut self, c: &UiEvent) -> Option<String> {
        let said = self.act(c);
        if self.unsaved().is_none() {
            self.closing = false;
        }
        if self.page == Page::Menu {
            self.settle();
        }
        said
    }

    /// Whether the window can close without losing anything.
    pub fn nothing_unsaved(&self) -> bool {
        self.unsaved().is_none()
    }

    /// What would be lost if the window closed now.
    fn unsaved(&self) -> Option<&'static str> {
        if self.doc.failure().is_some() {
            Some("The last change is not in config.toml yet. Closing now loses it.")
        } else if !self.errors.is_empty() {
            Some("A value that was not accepted is not saved. Closing now loses what you typed.")
        } else {
            None
        }
    }

    /// Whether the window may close. When something would be lost, a banner says so first and
    /// the window stays; asking once more closes it.
    pub fn ask_close(&mut self) -> bool {
        if self.unsaved().is_none() || self.closing {
            return true;
        }
        self.closing = true;
        false
    }

    /// What an undo, a redo or going back said; `done` names what did not happen.
    fn travelled(&mut self, travel: Travel, done: &str) -> Option<String> {
        if travel != Travel::Nothing && !matches!(travel, Travel::Failed(_)) {
            self.errors.clear();
        }
        match travel {
            Travel::Nothing => None,
            Travel::Done => {
                if self.doc.is_link() {
                    self.host.reload();
                }
                None
            }
            Travel::Dropped => Some("The change that was not saved is dropped.".to_owned()),
            Travel::ChangedOutside => Some(format!(
                "config.toml was changed in another program, so nothing was {done}. This is the new state."
            )),
            Travel::Failed(why) => Some(format!("Not {done}: {why}.")),
        }
    }

    fn act(&mut self, c: &UiEvent) -> Option<String> {
        let (id, value) = (c.id.as_str(), c.value.as_str());
        let name = c.name.as_str();
        // A file with a mistake is not written to: what would change it does nothing.
        if self.doc.mistake().is_some() && changes_menu(c) {
            return None;
        }
        if name.starts_with("menu-") {
            return self.menu_command(c);
        }
        if name.starts_with("item-") {
            return self.item_command(c);
        }
        if name.starts_with("wheel-") {
            return self.wheel_command(c);
        }
        if name.starts_with("rec-") {
            return self.record_command(c);
        }
        // The fields of an item of a menu; a slider being dragged is kept like any other.
        if id.starts_with("item:") && name != "slide" && name != "fold" {
            if name == "slid" {
                self.held = None;
            }
            if name == "reset" {
                return None;
            }
            return self.item_value(id, value, name);
        }
        if let Some(program) = name.strip_prefix(EXCEPTION) {
            return self.remove_exception(program);
        }
        match name {
            "page" => self.show(Page::from_name(id)?),
            "search" => {
                value.clone_into(&mut self.search);
                self.hit = None;
                self.errors.clear();
            }
            "filter" => value.clone_into(&mut self.filter),
            "tab" => {
                self.tab = value.parse().ok().filter(|t| *t < LOOK.len())?;
                self.errors.clear();
            }
            "scope" => {
                let menus = entries::menus(&self.parsed());
                let at = value.parse::<usize>().ok()?;
                self.scope = at.checked_sub(1).and_then(|i| menus.get(i).cloned());
                self.errors.clear();
            }
            "search-look" => {
                self.show(Page::Look);
                self.tab = LOOK
                    .iter()
                    .position(|t| t.preview == Preview::Field)
                    .unwrap_or(0);
            }
            "fold" => {
                if !self.unfolded.remove(id) {
                    self.unfolded.insert(id.to_owned());
                }
            }
            "set" => return self.enter(id, value),
            "toggle" => {
                if id == "autostart" {
                    let done = self.host.set_autostart(value == "1");
                    self.autostart = self.host.autostart();
                    return done.err().map(|e| format!("Not changed: {e}"));
                }
                let entry = self.entry(id)?;
                return self.put(&entry, Val::Bool(value == "1"));
            }
            "choose" => return self.choose(id, value),
            "pick" => return self.pick(id, value),
            "copied" => return Some("Copied.".to_owned()),
            "slide" => self.held = Some((id.to_owned(), value.parse().ok()?)),
            "slid" => {
                self.held = None;
                return self.enter(id, value);
            }
            "place" => return self.place(id, value),
            "order" => return self.reorder(id, value.parse().ok()?),
            "reset" => {
                let entry = self.entry(id)?;
                return self.remove(&entry);
            }
            "reset-all" => return self.reset_all(),
            "show" => return self.show_in_file(id),
            "jump" => self.jump(id),
            "add-line" => {
                let entry = self.entry(id)?;
                let value = entry.default.clone()?;
                self.hit = Some(entry.id());
                return self.write(
                    id,
                    vec![Edit::Set {
                        path: segs(&entry.path),
                        value,
                    }],
                    "",
                );
            }
            "add-app" => return self.add_app(value),
            "add-exception" => return self.add_exception(value),
            "remove-app" => {
                return self.write(
                    id,
                    vec![Edit::Remove {
                        path: vec![Seg::from("apps"), Seg::from(id)],
                    }],
                    "",
                );
            }
            "restart" => {
                let done = self.host.restart_plugin(id);
                self.daemon = self.host.state();
                return done.err().map(|e| format!("Not restarted: {e}"));
            }
            "open-folder" => return self.open(self.doc.dirs().config_file().parent()?.to_owned()),
            "open-log" => return self.open(self.doc.dirs().log_file()),
            "open-config" => return self.open(self.doc.dirs().config_file()),
            "undo" => {
                let menus = entries::menus(&self.parsed());
                let travel = self.doc.undo();
                self.follow_menu(&menus);
                return self.travelled(travel, "undone");
            }
            "redo" => {
                let menus = entries::menus(&self.parsed());
                let travel = self.doc.redo();
                self.follow_menu(&menus);
                return self.travelled(travel, "redone");
            }
            "go-back" => {
                let travel = self.doc.go_back();
                let done = travel == Travel::Done;
                let said = self.travelled(travel, "changed");
                return if done {
                    Some("The last good text is back. The broken one is kept in state/config.broken.toml.".to_owned())
                } else {
                    said
                };
            }
            "reload" => {
                self.doc.read();
                self.daemon = self.host.state();
                if self.daemon.is_none() {
                    return Some("haven is not running.".to_owned());
                }
                self.host.reload();
                return Some("Settings reloaded.".to_owned());
            }
            "retry" => {
                return match self.doc.write(Vec::new()) {
                    Ok(_) => {
                        if self.doc.is_link() {
                            self.host.reload();
                        }
                        Some("Saved.".to_owned())
                    }
                    Err(_) => self
                        .doc
                        .failure()
                        .map(|why| format!("Still not saved: {why}.")),
                };
            }
            "float" => {
                self.floating = value == "on";
                self.pointer = None;
            }
            "pointer" => {
                self.pointer = value
                    .split_once(',')
                    .and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)));
            }
            _ => {}
        }
        None
    }

    fn open(&self, path: std::path::PathBuf) -> Option<String> {
        self.host
            .open(&path)
            .err()
            .map(|e| format!("Could not open {}: {e}", path.display()))
    }

    pub(crate) fn parsed(&self) -> Parsed {
        Parsed::new(self.doc.shown())
    }

    pub(crate) fn entry(&self, id: &str) -> Option<Entry> {
        let file = self.parsed();
        entries::all(&file)
            .into_iter()
            .find(|e| e.id() == id)
            .or_else(|| {
                // A row of one menu that the file says nothing about yet.
                entries::menus(&file).iter().find_map(|menu| {
                    LOOK.iter().find_map(|tab| {
                        tab.settings.iter().find_map(|(table, s)| {
                            let e = entries::menu_look(&file, menu, tab.title, table, *s);
                            (e.id() == id).then_some(e)
                        })
                    })
                })
            })
    }

    /// Writes `edits` for the row `id`; `typed` stays in its field when haven refuses it.
    pub(crate) fn write(&mut self, id: &str, edits: Vec<Edit>, typed: &str) -> Option<String> {
        match self.doc.write(edits) {
            Ok(written) => {
                self.errors.remove(id);
                if self.doc.is_link() {
                    self.host.reload();
                }
                written.changed_outside.then(|| {
                    "config.toml was changed in another program. Your change was made on top of it."
                        .to_owned()
                })
            }
            Err(Refused::Value(why)) => {
                self.errors.insert(id.to_owned(), (why, typed.to_owned()));
                None
            }
            // The banners say it.
            Err(Refused::Broken | Refused::NotWritten) => None,
        }
    }

    /// Sets a row; the usual value leaves the file, except for the settings of a menu.
    pub(crate) fn put(&mut self, entry: &Entry, value: Val) -> Option<String> {
        if !entry.is_menu() && entry.default.as_ref().is_some_and(|d| same(d, &value)) {
            return self.remove(entry);
        }
        let id = entry.id();
        if self.parsed().value(&entry.path).as_ref() == Some(&value) {
            self.errors.remove(&id);
            return None;
        }
        let typed = shown_text(&value);
        self.write(
            &id,
            vec![Edit::Set {
                path: segs(&entry.path),
                value,
            }],
            &typed,
        )
    }

    pub(crate) fn remove(&mut self, entry: &Entry) -> Option<String> {
        let id = entry.id();
        if self.parsed().value(&entry.path).is_none() {
            self.errors.remove(&id);
            return None;
        }
        self.write(
            &id,
            vec![Edit::Remove {
                path: segs(&entry.path),
            }],
            "",
        )
    }

    pub(crate) fn refuse(&mut self, id: &str, why: impl Into<String>, typed: &str) -> Option<String> {
        self.errors
            .insert(id.to_owned(), (why.into(), typed.to_owned()));
        None
    }

    /// Text of a field, taken on Enter or when the field is left.
    fn enter(&mut self, id: &str, typed: &str) -> Option<String> {
        let entry = self.entry(id)?;
        let text = typed.trim();
        match entry.setting.kind {
            Kind::Number(_, range) => match number(text, range) {
                Ok(n) => self.put(&entry, number_val(n)),
                Err(why) => self.refuse(id, why, typed),
            },
            Kind::Colour(_) => {
                if text.starts_with('#') && Rgba::parse(text).is_some() {
                    self.put(&entry, Val::Str(text.to_ascii_lowercase()))
                } else {
                    self.refuse(id, "A colour looks like #e5353b.", typed)
                }
            }
            Kind::Easing => match curve(text) {
                Some(list) => self.put(&entry, list),
                None => self.refuse(id, "Four numbers: x from 0 to 1, y from -1 to 2.", typed),
            },
            Kind::Text(_) if text.is_empty() => self.remove(&entry),
            Kind::Text(_) => self.put(&entry, Val::Str(typed.to_owned())),
            Kind::Hotkey(_) => {
                if !text.is_empty()
                    && let Err(e) = text.parse::<Hotkey>()
                {
                    return self.refuse(id, format!("Not a hotkey: {e}"), typed);
                }
                if let Some(who) = self.clash_of(id, text) {
                    return self.refuse(id, Self::taken(text, &who), typed);
                }
                self.typing = None;
                self.keep_hotkey(&entry, Some(text).filter(|t| !t.is_empty()))
            }
            _ => None,
        }
    }

    /// A colour from the picker, `hue,saturation,value`; the alpha of the setting stays.
    fn pick(&mut self, id: &str, value: &str) -> Option<String> {
        let entry = self.entry(id)?;
        let n: Vec<f64> = value.split(',').filter_map(|p| p.parse().ok()).collect();
        let [hue, saturation, brightness] = n[..] else {
            return None;
        };
        let now = self
            .parsed()
            .value(&entry.path)
            .or_else(|| entry.default.clone());
        let alpha = now.and_then(|v| Rgba::parse(&shown_text(&v)).map(|c| c.a));
        let [r, g, b] = from_hsv(hue, saturation, brightness);
        let mut text = format!("#{r:02x}{g:02x}{b:02x}");
        if let Some(a) = alpha.filter(|a| *a != 255) {
            let _ = write!(text, "{a:02x}");
        }
        self.put(&entry, Val::Str(text))
    }

    fn choose(&mut self, id: &str, value: &str) -> Option<String> {
        let entry = self.entry(id)?;
        match entry.setting.kind {
            Kind::Easing => match value {
                "out" => self.remove(&entry),
                "linear" => self.put(&entry, Val::Str("linear".to_owned())),
                _ => {
                    if matches!(self.parsed().value(&entry.path), Some(Val::List(_))) {
                        None
                    } else {
                        let list = curve("0.2, 0.8, 0.2, 1")?;
                        self.put(&entry, list)
                    }
                }
            },
            // "Default" of a program.
            Kind::Choice(..) if value.is_empty() => self.remove(&entry),
            Kind::Choice(..) | Kind::List(..) => {
                let place = entry.setting.key == "position" && value == "fixed";
                let mut at = entry.path.clone();
                at.pop();
                at.push("fixed".to_owned());
                if place && self.parsed().value(&at).is_none() {
                    let edits = vec![
                        Edit::Set {
                            path: segs(&entry.path),
                            value: Val::Str(value.to_owned()),
                        },
                        Edit::Set {
                            path: segs(&at),
                            value: position(50.0, 50.0),
                        },
                    ];
                    return self.write(id, edits, "");
                }
                self.put(&entry, Val::Str(value.to_owned()))
            }
            _ => None,
        }
    }

    /// `value` is `x:<percent>` or `y:<percent>`.
    fn place(&mut self, id: &str, value: &str) -> Option<String> {
        let entry = self.entry(id)?;
        let (axis, typed) = value.split_once(':')?;
        let Ok(n) = typed.trim().parse::<f64>() else {
            return self.refuse(id, "Type a number.", typed);
        };
        if !(0.0..=100.0).contains(&n) {
            return self.refuse(id, "The allowed range is 0 to 100.", typed);
        }
        let (mut x, mut y) = place_of(self.parsed().value(&entry.path).as_ref());
        if axis == "x" {
            x = n;
        } else {
            y = n;
        }
        self.put(&entry, position(x, y))
    }

    fn reorder(&mut self, plugin: &str, by: i32) -> Option<String> {
        let entry = self.entry("search/plugin_order")?;
        let mut list = order_of(self.parsed().value(&entry.path).as_ref());
        let at = list.iter().position(|p| p == plugin)?;
        let to = usize::try_from(i32::try_from(at).ok()? + by).ok()?;
        if to >= list.len() {
            return None;
        }
        list.swap(at, to);
        self.put(&entry, Val::List(list.into_iter().map(Val::Str).collect()))
    }

    fn add_app(&mut self, name: &str) -> Option<String> {
        let name = program_name(name)?;
        if entries::apps(&self.parsed())
            .iter()
            .any(|a| a.eq_ignore_ascii_case(&name))
        {
            return Some("This program is already in the list.".to_owned());
        }
        self.write(
            "add-app",
            vec![Edit::Set {
                path: vec![Seg::from("apps"), Seg::from(name.as_str())],
                value: Val::Table(Vec::new()),
            }],
            &name,
        )
    }

    fn changed(file: &Parsed) -> Vec<Entry> {
        entries::all(file)
            .into_iter()
            .filter(|e| e.setting.key != "hotkey" && file.value(&e.path).is_some())
            .collect()
    }

    fn reset_all(&mut self) -> Option<String> {
        let file = self.parsed();
        let edits: Vec<Edit> = Self::changed(&file)
            .into_iter()
            .filter(|e| !e.group.starts_with("Menu ") && !e.group.starts_with("Programs"))
            .map(|e| Edit::Remove {
                path: segs(&e.path),
            })
            .collect();
        if edits.is_empty() {
            return None;
        }
        let said = self.write("reset-all", edits, "");
        if self.errors.contains_key("reset-all") {
            return self.errors.remove("reset-all").map(|(why, _)| why);
        }
        said.or_else(|| {
            (self.doc.failure().is_none()).then(|| ALL_DEFAULT.to_owned())
        })
    }

    fn show_in_file(&mut self, id: &str) -> Option<String> {
        let entry = self.entry(id)?;
        self.show(Page::Config);
        self.filter.clear();
        self.hit = Some(entry.id());
        let found = Parsed::new(self.doc.file_text().to_owned()).line(&entry.path);
        found
            .is_none()
            .then(|| "Not in your file yet: it has its default value.".to_owned())
    }

    /// Goes to the page of a row and marks it.
    fn jump(&mut self, id: &str) {
        if id == PLAY_LINE || id == EXCEPTIONS || id.starts_with(EXCEPTION) {
            self.show(Page::Behaviour);
            self.hit = Some(id.to_owned());
            return;
        }
        let Some(entry) = self.entry(id) else {
            return;
        };
        let group = entry.group.as_str();
        let tab_of = |title: &str| LOOK.iter().position(|t| t.title == title);
        if group == "Behaviour" {
            self.show(Page::Behaviour);
            for g in BEHAVIOUR.iter().filter(|g| g.windows_only) {
                if g.settings.iter().any(|s| s.key == entry.setting.key) {
                    self.unfolded.insert(g.title.to_owned());
                }
            }
        } else if let Some(tab) = group.strip_prefix("Look, ") {
            self.show(Page::Look);
            self.tab = tab_of(tab).unwrap_or(0);
            self.scope = None;
        } else if let Some(rest) = group.strip_prefix("Look of ") {
            self.show(Page::Look);
            self.tab = rest
                .split_once(" only, ")
                .and_then(|(_, t)| tab_of(t))
                .unwrap_or(0);
            self.scope = entry.path.get(1).cloned();
        } else if group == "Search" {
            self.show(Page::Search);
        } else if group.starts_with("Programs") {
            self.show(Page::Programs);
            if entry.setting.key != "typing" {
                self.unfolded.insert(format!(
                    "apps/{}",
                    entry.path.get(1).map_or("", String::as_str)
                ));
            }
        } else if group.starts_with("Plugins") {
            self.show(Page::Plugins);
        } else {
            let menu = entry.path.get(1).cloned().unwrap_or_default();
            self.open_menu(&menu, None);
        }
        self.hit = Some(id.to_owned());
    }

    fn row(&self, file: &Parsed, e: &Entry) -> Option<Item> {
        let id = e.id();
        let raw = file.value(&e.path);
        let value = raw.clone().or_else(|| e.default.clone());
        let text = match (&value, e.setting.kind) {
            // Such a text may also be written as a list; it is read back split at `;`.
            (Some(Val::List(l)), Kind::Text(_)) => {
                l.iter().map(shown_text).collect::<Vec<_>>().join(";")
            }
            _ => value.as_ref().map(shown_text).unwrap_or_default(),
        };
        let mut item = Item {
            kind: ItemKind::Row,
            id: id.clone(),
            label: e.setting.label.to_owned(),
            desc: e.setting.desc.to_owned(),
            value: text.clone(),
            in_file: true,
            hit: self.hit.as_deref() == Some(id.as_str()),
            ..Item::default()
        };
        let options = |o: &[(&str, &str)]| {
            o.iter()
                .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
                .collect()
        };
        match e.setting.kind {
            Kind::Switch(_) => {
                item.control = Control::Switch;
                item.on = value == Some(Val::Bool(true));
            }
            Kind::Number(_, range) => {
                item.control = Control::Number;
                item.number = match &self.held {
                    Some((held, n)) if *held == id => *n,
                    _ => value.as_ref().and_then(as_f64).unwrap_or(range.lo),
                };
                if value.is_none() || self.held.as_ref().is_some_and(|(h, _)| *h == id) {
                    item.value = format_number(item.number);
                }
                item.lo = range.lo;
                item.hi = range.hi;
                item.step = range.step;
                range.unit.clone_into(&mut item.unit);
            }
            Kind::Choice(_, o) => {
                item.control = Control::Choice;
                item.options = options(o);
            }
            Kind::List(_, o) => {
                item.control = Control::List;
                item.options = options(o);
            }
            Kind::Text(_) => item.control = Control::Text,
            Kind::Hotkey(_) => {
                item.control = Control::Hotkey;
                if self.recording.as_deref() == Some(id.as_str()) {
                    "rec".clone_into(&mut item.value2);
                } else if self.typing.as_deref() == Some(id.as_str()) {
                    "type".clone_into(&mut item.value2);
                }
            }
            Kind::Colour(_) => {
                item.control = Control::Colour;
                item.colour =
                    Rgba::parse(&text).map_or(0, |c| u32::from_be_bytes([c.a, c.r, c.g, c.b]));
            }
            Kind::Easing => {
                item.control = Control::Easing;
                item.options = options(&[
                    ("out", "Gentle stop"),
                    ("linear", "Even"),
                    ("own", "Own curve"),
                ]);
                if matches!(value, Some(Val::List(_))) {
                    item.value2 = text;
                    "own".clone_into(&mut item.value);
                }
            }
            Kind::Order => {
                item.control = Control::Order;
                item.options = order_of(value.as_ref())
                    .into_iter()
                    .map(|id| {
                        let name = PLUGINS
                            .iter()
                            .find(|p| p.id == id)
                            .map_or(id.as_str(), |p| p.name)
                            .to_owned();
                        (id, name)
                    })
                    .collect();
            }
            Kind::Place => {
                // Only a menu that opens at a fixed place has one.
                let mut at = e.path.clone();
                at.pop();
                at.push("position".to_owned());
                if file.value(&at) != Some(Val::Str("fixed".to_owned())) {
                    return None;
                }
                item.control = Control::Place;
                let (x, y) = place_of(value.as_ref());
                item.value = format_number(x);
                item.value2 = format_number(y);
            }
        }
        if raw.is_some() && !matches!(e.setting.kind, Kind::Hotkey(_)) {
            item.back = format!("Back to {}", default_words(e));
        }
        if self.recording.as_deref() == Some(id.as_str())
            && let Some(clash) = &self.clash
        {
            item.error.clone_from(clash);
        }
        if let Some((why, typed)) = self.errors.get(&id) {
            item.error.clone_from(why);
            if item.control == Control::Easing {
                item.value2.clone_from(typed);
            } else if item.control == Control::Hotkey {
                // The button keeps the saved hotkey; only the field holds what was typed.
                if self.typing.as_deref() == Some(id.as_str()) {
                    item.unit.clone_from(typed);
                }
            } else if item.control != Control::Place {
                item.value.clone_from(typed);
            }
        }
        Some(item)
    }

    /// Rows of one card, with its corners.
    pub(crate) fn card(&self, file: &Parsed, list: impl IntoIterator<Item = Entry>, out: &mut Vec<Item>) {
        let mut rows: Vec<Item> = list
            .into_iter()
            .filter_map(|e| self.row(file, &e))
            .collect();
        close_card(&mut rows);
        out.append(&mut rows);
    }

    fn groups(&self, file: &Parsed, groups: &[Group], label: &str, out: &mut Vec<Item>) {
        for g in groups {
            let folds = g.windows_only && self.os == Os::Linux;
            if folds {
                out.push(Item {
                    kind: ItemKind::Fold,
                    id: g.title.to_owned(),
                    label: g.title.to_owned(),
                    on: self.unfolded.contains(g.title),
                    ..Item::default()
                });
                if !self.unfolded.contains(g.title) {
                    continue;
                }
            } else if g.windows_only {
                out.push(heading("Mouse movement"));
            } else {
                out.push(heading(g.title));
            }
            let mut rows: Vec<Item> = g
                .settings
                .iter()
                .filter_map(|s| self.row(file, &Entry::new(label, &[g.section], *s)))
                .collect();
            for setting in g.settings {
                let more = self.beside(file, setting.key);
                let after = rows.iter().position(|i| i.id == format!("{}/{}", g.section, setting.key));
                let at = after.map_or(rows.len(), |at| at + 1);
                rows.splice(at..at, more);
            }
            close_card(&mut rows);
            out.append(&mut rows);
        }
    }

    /// The rows under a setting that are not settings of the file themselves.
    fn beside(&self, file: &Parsed, key: &str) -> Vec<Item> {
        let mut rows: Vec<Item> = match key {
            "pause_in_fullscreen" => self.exceptions(file),
            "play_mode" => self.host.play_line().map(play_line).into_iter().collect(),
            _ => Vec::new(),
        };
        for row in &mut rows {
            row.hit = self.hit.as_deref() == Some(row.id.as_str());
            if let Some((why, _)) = self.errors.get(&row.id) {
                row.error.clone_from(why);
            }
        }
        rows
    }

    /// The programs haven does not pause for: a row to add one and a row for each.
    fn exceptions(&self, file: &Parsed) -> Vec<Item> {
        let names: Vec<String> = entries::apps(file)
            .into_iter()
            .filter(|app| {
                file.value(&["apps", app, "fullscreen"].map(str::to_owned))
                    == Some(Val::Str("work".to_owned()))
            })
            .collect();
        let open: Vec<(String, String)> = self
            .programs
            .iter()
            .filter(|p| !names.iter().any(|n| n.eq_ignore_ascii_case(p)))
            .map(|p| (p.clone(), p.clone()))
            .collect();
        let hint = if open.is_empty() { "No program open" } else { "Choose a program" };
        let add = Item {
            kind: ItemKind::Row,
            id: EXCEPTIONS.to_owned(),
            control: Control::Program,
            label: "Exceptions".to_owned(),
            desc: "Programs that haven does not pause for. Choose one that is open, or type its name and press Enter.".to_owned(),
            options: std::iter::once((String::new(), hint.to_owned()))
                .chain(open)
                .collect(),
            ..Item::default()
        };
        std::iter::once(add)
            .chain(names.into_iter().map(|name| Item {
                kind: ItemKind::Row,
                id: format!("{EXCEPTION}{name}"),
                control: Control::Action,
                desc: "haven keeps working while this program fills the whole screen.".to_owned(),
                label: name,
                value: "Remove".to_owned(),
                ..Item::default()
            }))
            .collect()
    }

    fn add_exception(&mut self, name: &str) -> Option<String> {
        let name = program_name(name)?;
        // The program may have settings already, in another spelling of its name.
        let known = entries::apps(&self.parsed())
            .into_iter()
            .find(|a| a.eq_ignore_ascii_case(&name))
            .unwrap_or(name);
        self.write(
            EXCEPTIONS,
            vec![Edit::Set {
                path: ["apps", known.as_str(), "fullscreen"].map(Seg::from).to_vec(),
                value: Val::Str("work".to_owned()),
            }],
            &known,
        )
    }

    fn remove_exception(&mut self, name: &str) -> Option<String> {
        let mut path = vec!["apps".to_owned(), name.to_owned()];
        // A program without other settings leaves the file as a whole.
        let only = matches!(self.parsed().value(&path), Some(Val::Table(keys)) if keys.len() == 1);
        if !only {
            path.push("fullscreen".to_owned());
        }
        self.write(EXCEPTIONS, vec![Edit::Remove { path: segs(&path) }], "")
    }

    fn gathered(&self, file: &Parsed, list: Vec<Entry>, out: &mut Vec<Item>) {
        let mut rows: Vec<Item> = list
            .iter()
            .filter_map(|e| {
                let mut item = self.row(file, e)?;
                item.group.clone_from(&e.group);
                Some(item)
            })
            .collect();
        close_card(&mut rows);
        out.append(&mut rows);
    }

    pub fn view(&self) -> View {
        let file = self.parsed();
        let changed = Self::changed(&file).len();
        let mistake = self.doc.mistake();
        let line = mistake
            .and_then(|m| m.line)
            .map_or_else(String::new, |l| format!("line {l}"));
        let mut view = View {
            page: self.page,
            searching: !self.search.trim().is_empty(),
            search: self.search.clone(),
            filter: self.filter.clone(),
            changed,
            broken: mistake.is_some(),
            floating: self.floating,
            can_undo: self.doc.can_undo(),
            can_redo: self.doc.can_redo(),
            quiet: if self.daemon.is_none() {
                "haven is not running.".to_owned()
            } else {
                String::new()
            },
            folder: display_folder(self.doc.dirs().config_file().parent()),
            ..View::default()
        };
        view.status = if mistake.is_some() {
            view.status_bad = true;
            if line.is_empty() {
                "Not applied: config.toml cannot be read".to_owned()
            } else {
                format!("Not applied: {line} has a mistake")
            }
        } else if self.doc.failure().is_some() {
            view.status_bad = true;
            "Not saved yet".to_owned()
        } else if self.daemon.is_none() {
            "Saved. Changes apply when haven starts.".to_owned()
        } else {
            "Saved. Changes apply at once.".to_owned()
        };

        view.menus = entries::menus(&file);
        view.recording = self.recording.is_some();
        if self.page == Page::Menu {
            view.menu = self.menu_name();
        }
        let config_page = self.page == Page::Config && !view.searching;
        if view.searching {
            self.results(&file, &mut view);
        } else {
            self.page_view(&file, &mut view);
        }

        if let Some(m) = mistake
            && !config_page
        {
            view.locked = true;
            view.banners.push(Banner {
                text: if line.is_empty() {
                    m.message.clone()
                } else {
                    format!(
                        "config.toml has a mistake in {line}. Settings can be changed here again once it is fixed."
                    )
                },
                soft: false,
                button: "Show the line".to_owned(),
                command: "page:config".to_owned(),
            });
        }
        if let Some(why) = self.doc.failure() {
            view.banners.insert(
                0,
                Banner {
                    text: format!(
                        "Your last change is not in config.toml yet: {why}. It is kept here."
                    ),
                    soft: false,
                    button: "Try again".to_owned(),
                    command: "retry".to_owned(),
                },
            );
        }
        if self.closing
            && let Some(lost) = self.unsaved()
        {
            view.banners.insert(
                0,
                Banner {
                    text: lost.to_owned(),
                    soft: false,
                    button: "Close anyway".to_owned(),
                    command: "close-anyway".to_owned(),
                },
            );
        }
        view
    }

    fn results(&self, file: &Parsed, view: &mut View) {
        let words: Vec<String> = self
            .search
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let found: Vec<Entry> = entries::all(file)
            .into_iter()
            .filter(|e| {
                let synonyms = match e.setting.kind {
                    Kind::Number(..) => "size",
                    Kind::Colour(_) => "color colour",
                    Kind::Hotkey(_) => "shortcut key",
                    Kind::Switch(_) => "on off",
                    _ => "",
                };
                let text = format!(
                    "{} {} {} {} {synonyms}",
                    e.group,
                    e.dotted(),
                    e.setting.label,
                    e.setting.desc
                )
                .to_lowercase();
                words.iter().all(|w| text.contains(w.as_str()))
            })
            .collect();
        self.gathered(file, found, &mut view.items);
        // These rows are not settings of the file, so they are not among the entries.
        for key in ["pause_in_fullscreen", "play_mode"] {
            let mut more = self.beside(file, key);
            let Some(first) = more.first() else { continue };
            let text = format!("Behaviour {} {}", first.label, first.desc).to_lowercase();
            if !words.iter().all(|w| text.contains(w.as_str())) {
                continue;
            }
            for item in &mut more {
                "Behaviour".clone_into(&mut item.group);
            }
            let rows = &mut view.items;
            let after = rows.iter().position(|i| i.id == format!("tuning/{key}"));
            let at = after.map_or(rows.len(), |at| at + 1);
            rows.splice(at..at, more);
            for row in rows.iter_mut() {
                row.first = false;
                row.last = false;
            }
            close_card(rows);
        }
        view.title = match view.items.len() {
            0 => "Nothing found".to_owned(),
            1 => "1 setting found".to_owned(),
            n => format!("{n} settings found"),
        };
        if view.items.is_empty() {
            view.items.push(note(
                "Try another word, or the name from the config file, such as tap_ms.",
            ));
        }
    }

    fn page_view(&self, file: &Parsed, view: &mut View) {
        match self.page {
            Page::Behaviour => {
                "Behaviour".clone_into(&mut view.title);
                self.groups(file, BEHAVIOUR, "Behaviour", &mut view.items);
                view.preview = Some(PreviewKind::Try);
            }
            Page::Look => self.look(file, view),
            Page::Search => {
                "Search field".clone_into(&mut view.title);
                self.groups(file, SEARCH, "Search", &mut view.items);
                view.items.push(heading("Its look"));
                view.items.push(Item {
                    kind: ItemKind::Button,
                    id: "search-look".to_owned(),
                    label: "Change size, colours and text".to_owned(),
                    ..Item::default()
                });
            }
            Page::Programs => self.programs_page(file, view),
            Page::Plugins => self.plugins_page(file, view),
            Page::General => self.general(view),
            Page::Changed => {
                "Changed settings".clone_into(&mut view.title);
                "Menus and their items are not touched by setting all back."
                    .clone_into(&mut view.intro);
                let changed = Self::changed(file);
                view.reset_all = !changed.is_empty();
                if changed.is_empty() {
                    view.items
                        .push(note("Nothing is changed. haven runs on its defaults."));
                } else {
                    self.gathered(file, changed, &mut view.items);
                }
            }
            Page::Config => self.config_page(view),
            Page::Menu => self.menu_page(view),
        }
    }

    fn look(&self, file: &Parsed, view: &mut View) {
        "Look".clone_into(&mut view.title);
        let menus = entries::menus(file);
        view.tabs = LOOK.iter().map(|t| t.title.to_owned()).collect();
        view.tab = self.tab;
        view.scopes = std::iter::once("all menus".to_owned())
            .chain(menus.iter().map(|m| format!("{m} only")))
            .collect();
        let scope = self.scope.as_ref().filter(|s| menus.contains(s));
        view.scope = scope
            .and_then(|s| menus.iter().position(|m| m == s))
            .map_or(0, |i| i + 1);
        let tab = &LOOK[self.tab];
        self.card(
            file,
            tab.settings.iter().map(|(table, s)| match scope {
                Some(menu) => entries::menu_look(file, menu, tab.title, table, *s),
                None => Entry::new(format!("Look, {}", tab.title), &["theme", table], *s),
            }),
            &mut view.items,
        );
        view.preview = Some(match tab.preview {
            Preview::Wheel => PreviewKind::Wheel,
            Preview::Field => PreviewKind::Field,
            Preview::Pinned => PreviewKind::Pinned,
        });
    }

    fn programs_page(&self, file: &Parsed, view: &mut View) {
        "Programs".clone_into(&mut view.title);
        "Special treatment while one program is in front.".clone_into(&mut view.intro);
        let apps = entries::apps(file);
        for app in &apps {
            view.items.push(Item {
                kind: ItemKind::App,
                id: app.clone(),
                label: app.clone(),
                ..Item::default()
            });
            let rows = crate::model::APP
                .iter()
                .map(|s| Entry::new(format!("Programs, {app}"), &["apps", app], *s));
            if self.os == Os::Linux {
                let (here, windows): (Vec<Entry>, Vec<Entry>) =
                    rows.partition(|e| !without_effect("apps", e.setting.key, self.os));
                self.card(file, here, &mut view.items);
                let fold = format!("apps/{app}");
                let open = self.unfolded.contains(&fold);
                view.items.push(Item {
                    kind: ItemKind::Fold,
                    id: fold,
                    label: "Windows only, no effect on this computer".to_owned(),
                    on: open,
                    ..Item::default()
                });
                if open {
                    self.card(file, windows, &mut view.items);
                }
            } else {
                self.card(file, rows, &mut view.items);
            }
        }
        view.items.push(heading("Add a program"));
        view.items.push(Item {
            kind: ItemKind::AddApp,
            id: "add-app".to_owned(),
            options: self
                .programs
                .iter()
                .filter(|p| !apps.iter().any(|a| a.eq_ignore_ascii_case(p)))
                .take(8)
                .map(|p| (p.clone(), p.clone()))
                .collect(),
            ..Item::default()
        });
    }

    fn plugins_page(&self, file: &Parsed, view: &mut View) {
        "Plugins".clone_into(&mut view.title);
        for plugin in PLUGINS {
            let off = file.value(&["plugins", plugin.id, "enabled"].map(str::to_owned))
                == Some(Val::Bool(false));
            let (mut state, bad, mut restart) = self.plugin_state(plugin.id, off);
            // A wheel is the only thing that shows this one: say how to get it there.
            if plugin.id == "music" && !off && !bad && state != NOT_INSTALLED && !shows_music(file) {
                NO_WHEEL_SHOWS_MUSIC.clone_into(&mut state);
                restart = false;
            }
            view.items.push(Item {
                kind: ItemKind::Plugin,
                id: plugin.id.to_owned(),
                label: plugin.name.to_owned(),
                desc: plugin.desc.to_owned(),
                value: state,
                on: bad,
                control: if restart {
                    Control::Action
                } else {
                    Control::None
                },
                ..Item::default()
            });
            self.card(
                file,
                plugin.settings.iter().map(|s| {
                    Entry::new(
                        format!("Plugins, {}", plugin.name),
                        &["plugins", plugin.id],
                        *s,
                    )
                }),
                &mut view.items,
            );
        }
        view.items.push(heading("Folders"));
        self.card(
            file,
            [Entry::new(
                "Plugins",
                &["plugins"],
                crate::model::PLUGIN_DIR,
            )],
            &mut view.items,
        );
    }

    /// `(words, stopped by a failure, can be restarted)`.
    fn plugin_state(&self, id: &str, off: bool) -> (String, bool, bool) {
        if off {
            return ("Off".to_owned(), false, false);
        }
        let Some(data) = &self.daemon else {
            return (
                "Unknown while haven is not running".to_owned(),
                false,
                false,
            );
        };
        let found = data["plugins"]
            .as_array()
            .and_then(|list| list.iter().find(|p| p["id"] == id));
        let Some(plugin) = found else {
            return (NOT_INSTALLED.to_owned(), false, false);
        };
        let state = plugin["state"].as_str().unwrap_or_default();
        match state {
            "Ready" => ("Ready".to_owned(), false, true),
            "NotSpawned" => ("Starts when needed".to_owned(), false, true),
            "Failed" => ("Stopped after it kept crashing".to_owned(), true, true),
            "Disabled" => ("Off".to_owned(), false, false),
            _ => ("Starting".to_owned(), false, false),
        }
    }

    fn general(&self, view: &mut View) {
        "General".clone_into(&mut view.title);
        if let Some(on) = self.autostart {
            view.items.push(heading("Start"));
            view.items.push(Item {
                kind: ItemKind::Row,
                id: "autostart".to_owned(),
                control: Control::Switch,
                label: "Start with the computer".to_owned(),
                desc: "haven starts by itself when you sign in. Kept by the system, not in config.toml.".to_owned(),
                on,
                first: true,
                last: true,
                ..Item::default()
            });
        }
        let action = |id: &str, label: &str, desc: &str, button: &str| Item {
            kind: ItemKind::Row,
            id: id.to_owned(),
            control: Control::Action,
            label: label.to_owned(),
            desc: desc.to_owned(),
            value: button.to_owned(),
            ..Item::default()
        };
        view.items.push(heading("Files"));
        let mut files = vec![
            action(
                "open-folder",
                "Config folder",
                &format!("The folder with config.toml: {}", view.folder),
                "Open",
            ),
            action(
                "open-log",
                "Log",
                "A text file with what haven did and what went wrong.",
                "Open",
            ),
            action(
                "reload",
                "Reload settings",
                "Reads config.toml again. Only needed if a change was not noticed.",
                "Reload",
            ),
        ];
        close_card(&mut files);
        view.items.append(&mut files);
        view.items.push(heading("About"));
        view.items.push(Item {
            kind: ItemKind::Row,
            label: haven_api::build::name(),
            first: true,
            ..Item::default()
        });
        view.items.push(Item {
            kind: ItemKind::AboutSlint,
            last: true,
            ..Item::default()
        });
    }

    fn config_page(&self, view: &mut View) {
        "config.toml".clone_into(&mut view.title);
        let text = self.doc.file_text();
        text.clone_into(&mut view.file_text);
        let file = Parsed::new(text.to_owned());
        let shown = self.parsed();
        let hit = self.hit.as_deref();
        let all = entries::all(&shown);
        let hit_line = all
            .iter()
            .find(|e| Some(e.id().as_str()) == hit)
            .and_then(|e| file.line(&e.path));
        view.marked_line = self
            .doc
            .mistake()
            .and_then(|m| m.line)
            .map(|l| l as usize)
            .or(hit_line)
            .unwrap_or(0);
        view.lines = text
            .lines()
            .enumerate()
            .map(|(i, l)| source_line(i + 1, l, view.marked_line))
            .collect();
        let filter = self.filter.to_lowercase();
        view.refs = all
            .iter()
            .filter(|e| {
                format!(
                    "{} {} {} {}",
                    e.dotted(),
                    e.setting.label,
                    e.setting.desc,
                    e.group
                )
                .to_lowercase()
                .contains(&filter)
            })
            .map(|e| {
                let in_file = shown.value(&e.path).is_some();
                Reference {
                    id: e.id(),
                    code: e.dotted(),
                    about: about(e),
                    in_file,
                    can_add: !in_file
                        && e.default
                            .as_ref()
                            .is_some_and(|d| !matches!(d, Val::Str(s) if s.is_empty())),
                    marked: Some(e.id().as_str()) == hit,
                }
            })
            .collect();
        if let Some(m) = self.doc.mistake() {
            let (button, command) = if self.doc.can_go_back() {
                ("Go back to the last good text", "go-back")
            } else {
                ("", "")
            };
            view.banners.push(Banner {
                text: match m.line {
                    Some(l) => format!(
                        "Line {l}: {}. haven keeps the last settings that worked.",
                        m.message.trim_end_matches('.')
                    ),
                    None => m.message.clone(),
                },
                soft: false,
                button: button.to_owned(),
                command: command.to_owned(),
            });
        } else if !self.doc.unknown().is_empty() {
            view.banners.push(Banner {
                text: format!(
                    "haven does not know {} and ignores it.",
                    self.doc.unknown().join(", ")
                ),
                soft: true,
                button: String::new(),
                command: String::new(),
            });
        }
    }

    pub fn preview(&self) -> Option<PreviewSpec> {
        if !self.search.trim().is_empty() {
            return None;
        }
        let kind = match self.page {
            Page::Behaviour => PreviewKind::Try,
            Page::Look => match LOOK[self.tab].preview {
                Preview::Wheel => PreviewKind::Wheel,
                Preview::Field => PreviewKind::Field,
                Preview::Pinned => PreviewKind::Pinned,
            },
            Page::Menu => return Some(self.edit_shot()),
            _ => return None,
        };
        Some(self.wheel_shot(kind))
    }

    /// What the small window shows: the wheel, whatever page is open.
    pub fn float_preview(&self) -> Option<PreviewSpec> {
        if !self.floating {
            return None;
        }
        let mut spec = self.wheel_shot(match self.page {
            _ if !self.search.trim().is_empty() => PreviewKind::Float,
            Page::Behaviour => PreviewKind::Try,
            Page::Look => PreviewKind::Wheel,
            _ => PreviewKind::Float,
        });
        spec.pointer = self.pointer;
        if self.page == Page::Menu {
            spec.menu = Some(self.menu_name());
        }
        Some(spec)
    }

    fn wheel_shot(&self, kind: PreviewKind) -> PreviewSpec {
        let mut text = self.doc.shown();
        if let Some((id, n)) = &self.held
            && let Some(entry) = self.entry(id)
            && let Ok(changed) = haven_config::edit::apply(
                &text,
                &[Edit::Set {
                    path: segs(&entry.path),
                    value: number_val(round(*n)),
                }],
            )
        {
            text = changed;
        }
        let menus = entries::menus(&Parsed::new(text.clone()));
        let menu = self
            .scope
            .clone()
            .filter(|s| self.page == Page::Look && menus.contains(s))
            .or_else(|| {
                if menus.iter().any(|m| m == "main") {
                    Some("main".to_owned())
                } else {
                    menus.first().cloned()
                }
            });
        PreviewSpec {
            kind,
            text,
            menu,
            pointer: self.pointer.filter(|_| kind == PreviewKind::Try),
            edit: None,
        }
    }
}

const NOT_INSTALLED: &str = "Not installed";
const NO_WHEEL_SHOWS_MUSIC: &str = "No wheel shows it yet. To turn it on, open a wheel under \
    Menus and set \"In the centre\" to Music player.";

/// Whether some wheel has the music player in its centre.
fn shows_music(file: &Parsed) -> bool {
    entries::menus(file).iter().any(|menu| {
        file.value(&["menus", menu, "centre"].map(str::to_owned))
            == Some(Val::Str("music".to_owned()))
    })
}

fn segs(path: &[String]) -> Vec<Seg> {
    path.iter().map(|p| Seg::from(p.as_str())).collect()
}

pub(crate) fn heading(text: &str) -> Item {
    Item {
        kind: ItemKind::Heading,
        label: text.to_owned(),
        ..Item::default()
    }
}

pub(crate) fn note(text: &str) -> Item {
    Item {
        kind: ItemKind::Note,
        label: text.to_owned(),
        ..Item::default()
    }
}

const PLAY_LINE: &str = "play-line";
const EXCEPTIONS: &str = "exceptions";
/// Before the name of the program, in the command that takes it off the list.
const EXCEPTION: &str = "exception/";

/// What was typed as the name of a program, as config.toml can hold it.
fn program_name(typed: &str) -> Option<String> {
    let name: String = typed
        .trim()
        .chars()
        .filter(|c| !matches!(c, '"' | '\\' | '[' | ']' | '/') && !c.is_control())
        .collect();
    Some(name).filter(|n| !n.is_empty())
}

/// The row under "Play mode" that hands out the line for Steam.
fn play_line(line: String) -> Item {
    Item {
        kind: ItemKind::Row,
        id: PLAY_LINE.to_owned(),
        control: Control::Copy,
        label: "Line for Steam".to_owned(),
        desc: "Copy it. In Steam, right-click the game, choose Properties and paste it under Launch options. It counts for that game only.".to_owned(),
        value: "Copy".to_owned(),
        value2: line,
        ..Item::default()
    }
}

fn close_card(rows: &mut [Item]) {
    if let Some(first) = rows.first_mut() {
        first.first = true;
    }
    if let Some(last) = rows.last_mut() {
        last.last = true;
    }
}

fn round(n: f64) -> f64 {
    (n * 1000.0).round() / 1000.0
}

pub fn format_number(n: f64) -> String {
    let text = format!("{:.3}", round(n));
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

fn number(text: &str, range: Num) -> Result<f64, String> {
    let n: f64 = text
        .replace(',', ".")
        .parse()
        .ok()
        .filter(|n: &f64| n.is_finite())
        .ok_or("Type a number.")?;
    if n < range.min || n > range.max {
        return Err(format!(
            "The allowed range is {} to {}.",
            format_number(range.min),
            format_number(range.max)
        ));
    }
    let n = round(n);
    if range.whole && n.fract() != 0.0 {
        return Err("Use a whole number.".to_owned());
    }
    Ok(n)
}

pub(crate) fn from_hsv(hue: f64, saturation: f64, value: f64) -> [u8; 3] {
    let channel = |n: f64| {
        let k = (n + hue / 60.0).rem_euclid(6.0);
        let v = value - value * saturation * k.min(4.0 - k).clamp(0.0, 1.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let byte = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        byte
    };
    [channel(5.0), channel(3.0), channel(1.0)]
}

fn curve(text: &str) -> Option<Val> {
    let n: Vec<f64> = text
        .split(',')
        .map(|p| p.trim().parse().ok())
        .collect::<Option<_>>()?;
    let [x1, y1, x2, y2] = n[..] else { return None };
    let x = |v: f64| (0.0..=1.0).contains(&v);
    let y = |v: f64| (-1.0..=2.0).contains(&v);
    (x(x1) && y(y1) && x(x2) && y(y2))
        .then(|| Val::List([x1, y1, x2, y2].into_iter().map(number_val).collect()))
}

fn as_f64(v: &Val) -> Option<f64> {
    match v {
        #[allow(clippy::cast_precision_loss)]
        Val::Int(i) => Some(*i as f64),
        Val::Float(f) => Some(*f),
        _ => None,
    }
}

/// Numbers compare by value, colours without case.
fn same(a: &Val, b: &Val) -> bool {
    match (a, b) {
        (Val::Str(a), Val::Str(b)) if a.starts_with('#') => a.eq_ignore_ascii_case(b),
        (Val::List(a), Val::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        _ => match (as_f64(a), as_f64(b)) {
            (Some(a), Some(b)) => (a - b).abs() < 1e-9,
            _ => a == b,
        },
    }
}

pub(crate) fn shown_text(v: &Val) -> String {
    match v {
        Val::Bool(b) => b.to_string(),
        Val::Int(i) => i.to_string(),
        Val::Float(f) => format_number(*f),
        Val::Str(s) => s.clone(),
        Val::List(l) => l.iter().map(shown_text).collect::<Vec<_>>().join(", "),
        Val::Table(_) => String::new(),
    }
}

fn place_of(v: Option<&Val>) -> (f64, f64) {
    let mut at = (50.0, 50.0);
    if let Some(Val::Table(t)) = v {
        for (key, value) in t {
            match (key.as_str(), as_f64(value)) {
                ("x", Some(n)) => at.0 = n,
                ("y", Some(n)) => at.1 = n,
                _ => {}
            }
        }
    }
    at
}

fn position(x: f64, y: f64) -> Val {
    Val::Table(vec![
        ("x".to_owned(), number_val(x)),
        ("y".to_owned(), number_val(y)),
    ])
}

/// The order of the result groups: what the file lists, then the rest as usual.
fn order_of(v: Option<&Val>) -> Vec<String> {
    let mut out: Vec<String> = match v {
        Some(Val::List(l)) => l
            .iter()
            .filter_map(|v| match v {
                Val::Str(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    for id in entries::usual_order() {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// The default as "Back to …" says it.
fn default_words(e: &Entry) -> String {
    let text = e.default.as_ref().map(shown_text).unwrap_or_default();
    match e.setting.kind {
        Kind::Order => "usual order".to_owned(),
        Kind::Switch(_) => if text == "true" { "on" } else { "off" }.to_owned(),
        Kind::Choice(_, o) | Kind::List(_, o) => o
            .iter()
            .find(|(v, _)| *v == text)
            .map_or(text, |(_, words)| (*words).to_owned()),
        Kind::Easing => "gentle stop".to_owned(),
        Kind::Number(_, range) if !text.is_empty() && !range.unit.is_empty() => {
            format!("{text} {}", range.unit)
        }
        _ if text.is_empty() => "not set".to_owned(),
        _ => text,
    }
}

fn about(e: &Entry) -> String {
    let mut out = format!("{}.", e.setting.label);
    if !e.setting.desc.is_empty() {
        out.push(' ');
        out.push_str(e.setting.desc);
    }
    match e.setting.kind {
        Kind::Number(_, r) => {
            let _ = write!(
                out,
                " Range {} to {}.",
                format_number(r.min),
                format_number(r.max)
            );
        }
        Kind::Choice(_, o) | Kind::List(_, o) => {
            let values: Vec<&str> = o
                .iter()
                .map(|(v, _)| *v)
                .filter(|v| !v.is_empty())
                .collect();
            let _ = write!(out, " One of: {}.", values.join(", "));
        }
        _ => {}
    }
    out
}

/// The folder with the home directory written as `~`.
fn display_folder(folder: Option<&std::path::Path>) -> String {
    let Some(folder) = folder else {
        return String::new();
    };
    if let Some(home) = std::env::var_os("HOME")
        && let Ok(rest) = folder.strip_prefix(&home)
    {
        return format!("~/{}", rest.display());
    }
    folder.display().to_string()
}

/// One line of the file, split for colouring.
fn source_line(number: usize, text: &str, marked: usize) -> Line {
    let mut line = Line {
        number,
        rest: text.replace('\t', "  "),
        class: "plain",
        marked: number == marked,
        ..Line::default()
    };
    let start = text.trim_start();
    if start.starts_with('#') {
        line.class = "comment";
    } else if start.starts_with('[') {
        line.class = "header";
    } else if let Some(at) = text.find('=') {
        let key = &text[..at];
        let name = key.trim();
        if !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            let after = &text[at + 1..];
            let value = after.trim_start();
            line.key = key.trim_end().replace('\t', "  ");
            line.middle = format!(
                "{}={}",
                &key[key.trim_end().len()..],
                &after[..after.len() - value.len()]
            );
            value.clone_into(&mut line.rest);
            if value.starts_with(['"', '[', '{']) {
                line.class = "string";
            }
        }
    }
    line
}

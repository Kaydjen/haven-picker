//! The rows of the model laid over one file: each with its full path, the heading it is listed
//! under and the value haven uses when the file says nothing.

use haven_config::edit::Val;

use crate::doc::Parsed;
use crate::model::{APP, BEHAVIOUR, Kind, LOOK, MENU, PLUGIN_DIR, PLUGINS, SEARCH, Setting};

#[derive(Debug, Clone)]
pub struct Entry {
    /// e.g. `Behaviour`, `Look, Colours`, `Menu main`.
    pub group: String,
    pub path: Vec<String>,
    pub setting: Setting,
    /// What applies without the key.
    pub default: Option<Val>,
}

impl Entry {
    pub fn new(group: impl Into<String>, table: &[&str], setting: Setting) -> Self {
        let mut path: Vec<String> = table.iter().map(|s| (*s).to_owned()).collect();
        path.push(setting.key.to_owned());
        Self {
            group: group.into(),
            path,
            setting,
            default: default_of(setting.kind),
        }
    }

    /// Names the row; no part of a path holds a `/`.
    pub fn id(&self) -> String {
        self.path.join("/")
    }

    /// `section.key` as the file spells it.
    pub fn dotted(&self) -> String {
        dotted(&self.path)
    }

    pub fn is_menu(&self) -> bool {
        self.path.first().is_some_and(|s| s == "menus")
    }
}

pub fn dotted(path: &[String]) -> String {
    let mut out = String::new();
    for (i, part) in path.iter().enumerate() {
        if i > 0 {
            out.push('.');
        }
        if part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            out.push_str(part);
        } else {
            out.push('"');
            out.push_str(part);
            out.push('"');
        }
    }
    out
}

#[allow(clippy::cast_possible_truncation)]
pub fn number_val(n: f64) -> Val {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        Val::Int(n as i64)
    } else {
        Val::Float(n)
    }
}

fn default_of(kind: Kind) -> Option<Val> {
    let text = |s: &str| Some(Val::Str(s.to_owned()));
    match kind {
        Kind::Switch(b) => Some(Val::Bool(b)),
        Kind::Number(n, _) => n.map(number_val),
        Kind::Choice(d, _)
        | Kind::List(d, _)
        | Kind::Text(d)
        | Kind::Colour(d)
        | Kind::Hotkey(d) => text(d),
        Kind::Easing => text("out"),
        Kind::Order => Some(Val::List(usual_order().into_iter().map(Val::Str).collect())),
        Kind::Place => None,
    }
}

/// The plugins with results, in the order haven lists them without `plugin_order`.
pub fn usual_order() -> Vec<String> {
    let first = [haven_api::CALC_PLUGIN, haven_api::LAUNCHER_PLUGIN];
    first
        .into_iter()
        .chain(
            PLUGINS
                .iter()
                .map(|p| p.id)
                .filter(|id| *id != haven_api::MUSIC_PLUGIN && !first.contains(id)),
        )
        .map(str::to_owned)
        .collect()
}

pub fn menus(file: &Parsed) -> Vec<String> {
    file.tables(&["menus".to_owned()])
}

pub fn apps(file: &Parsed) -> Vec<String> {
    file.tables(&["apps".to_owned()])
}

pub fn menu_entry(file: &Parsed, menu: &str, setting: Setting) -> Entry {
    let mut entry = Entry::new(format!("Menu {menu}"), &["menus", menu], setting);
    let ring = match setting.key {
        "inner" => Some("inner_radius"),
        "outer" => Some("outer_radius"),
        _ => None,
    };
    if let Some(ring) = ring {
        let global = ["theme", "ring", ring].map(str::to_owned);
        let usual = LOOK
            .iter()
            .flat_map(|t| t.settings)
            .find(|(_, s)| s.key == ring)
            .and_then(|(_, s)| default_of(s.kind));
        entry.default = file.value(&global).or(usual);
    }
    entry
}

/// A row of "Look" for one menu only: without the key the menu looks as all menus do.
pub fn menu_look(file: &Parsed, menu: &str, tab: &str, table: &str, setting: Setting) -> Entry {
    let mut entry = Entry::new(
        format!("Look of {menu} only, {tab}"),
        &["menus", menu, "theme", table],
        setting,
    );
    let global = ["theme", table, setting.key].map(str::to_owned);
    if let Some(value) = file.value(&global) {
        entry.default = Some(value);
    }
    entry
}

/// Every row the window can show for this file, in the order of the pages.
pub fn all(file: &Parsed) -> Vec<Entry> {
    let mut out = Vec::new();
    let menus = menus(file);
    for menu in &menus {
        out.extend(MENU.iter().map(|s| menu_entry(file, menu, *s)));
    }
    for group in BEHAVIOUR {
        out.extend(
            group
                .settings
                .iter()
                .map(|s| Entry::new("Behaviour", &[group.section], *s)),
        );
    }
    for tab in LOOK {
        out.extend(
            tab.settings.iter().map(|(table, s)| {
                Entry::new(format!("Look, {}", tab.title), &["theme", table], *s)
            }),
        );
    }
    for group in SEARCH {
        out.extend(
            group
                .settings
                .iter()
                .map(|s| Entry::new("Search", &[group.section], *s)),
        );
    }
    for app in apps(file) {
        out.extend(
            APP.iter()
                .map(|s| Entry::new(format!("Programs, {app}"), &["apps", &app], *s)),
        );
    }
    for plugin in PLUGINS {
        out.extend(plugin.settings.iter().map(|s| {
            Entry::new(
                format!("Plugins, {}", plugin.name),
                &["plugins", plugin.id],
                *s,
            )
        }));
    }
    out.push(Entry::new("Plugins", &["plugins"], PLUGIN_DIR));
    for menu in &menus {
        for tab in LOOK {
            for (table, setting) in tab.settings {
                let entry = menu_look(file, menu, tab.title, table, *setting);
                if file.value(&entry.path).is_some() {
                    out.push(entry);
                }
            }
        }
    }
    out
}

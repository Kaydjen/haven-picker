//! `config.toml` as the window holds it: the text last seen, the changes that could not be
//! written yet, and what the file says about itself. Every write goes through
//! `haven_config::save`, so the rest of the file stays as the user wrote it.

use std::fs;
use std::io::ErrorKind;

use haven_api::{Config, Issue, IssueKind, Os};
use haven_config::edit::{self, Edit, Val};
use haven_config::io::ConfigDirs;
use haven_config::parse;
use haven_config::save::{SaveError, keep_broken, replace, save};
use toml_edit::{Item, TableLike, Value};

/// Why a change is not in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// haven would not accept the value: nothing was kept.
    Value(String),
    /// The file has a mistake: nothing may be written.
    Broken,
    /// The file could not be written: the change is kept and can be tried again.
    NotWritten,
}

/// What a successful write went through.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Written {
    /// Another program had changed the file; the change was made on top of that.
    pub changed_outside: bool,
}

/// What undo, redo or going back to a good text did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Travel {
    Nothing,
    Done,
    /// The changes that were waiting to be written are gone; the file was not touched.
    Dropped,
    /// Another program has the file now: it was read again and nothing was written.
    ChangedOutside,
    Failed(String),
}

/// An earlier content of the file.
struct Step {
    bytes: Vec<u8>,
    /// It could not be loaded when it stood in the file.
    broken: bool,
}

/// How many changes can be undone.
const HISTORY: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mistake {
    pub line: Option<u32>,
    pub message: String,
}

pub struct Doc {
    dirs: ConfigDirs,
    os: Os,
    /// What the file holds, as far as the window knows.
    seen: String,
    /// The same, byte for byte.
    bytes: Vec<u8>,
    /// The last attempt to read the file failed.
    unreadable: bool,
    past: Vec<Step>,
    next: Vec<Step>,
    /// The last text that could be loaded.
    good: String,
    pending: Vec<Edit>,
    /// Why `pending` is not in the file.
    failure: Option<String>,
    mistake: Option<Mistake>,
    /// Keys haven ignores because it does not know them.
    unknown: Vec<String>,
    config: Config,
}

impl Doc {
    pub fn open(dirs: ConfigDirs, os: Os) -> Self {
        // haven writes a starter file when there is none; the window may come first.
        if matches!(fs::metadata(dirs.config_file()), Err(e) if e.kind() == ErrorKind::NotFound) {
            let _ = haven_config::io::load(&dirs, os);
        }
        let mut doc = Self {
            dirs,
            os,
            seen: String::new(),
            bytes: Vec::new(),
            unreadable: false,
            past: Vec::new(),
            next: Vec::new(),
            good: String::new(),
            pending: Vec::new(),
            failure: None,
            mistake: None,
            unknown: Vec::new(),
            config: Config::default(),
        };
        doc.read();
        // Broken from the start: show what haven keeps running with.
        if doc.mistake.is_some()
            && let Ok(text) = fs::read_to_string(doc.dirs.last_good_file())
            && let Ok(parsed) = parse(&text, os)
        {
            doc.good = text;
            doc.config = parsed.config;
        }
        doc
    }

    pub fn dirs(&self) -> &ConfigDirs {
        &self.dirs
    }

    /// Reads the file again. `true` when it holds something else than before.
    pub fn read(&mut self) -> bool {
        match fs::read(self.dirs.config_file()) {
            Ok(bytes) => {
                let changed = bytes != self.bytes;
                self.unreadable = false;
                if changed {
                    // Another program's text: going back would silently drop it.
                    self.forget();
                    self.hold(bytes);
                }
                self.check();
                changed
            }
            Err(e) => {
                self.unreadable = true;
                let message = format!("config.toml cannot be read: {e}");
                let changed = self.mistake.as_ref().is_none_or(|m| m.message != message);
                self.mistake = Some(Mistake {
                    line: None,
                    message,
                });
                changed
            }
        }
    }

    fn hold(&mut self, bytes: Vec<u8>) {
        self.seen = String::from_utf8_lossy(&bytes).into_owned();
        self.bytes = bytes;
    }

    fn forget(&mut self) {
        self.past.clear();
        self.next.clear();
    }

    /// The content now in the file has been replaced: it can be brought back.
    fn remember(&mut self, step: Step) {
        self.past.push(step);
        if self.past.len() > HISTORY {
            self.past.remove(0);
        }
        self.next.clear();
    }

    /// The file as a step of the history.
    fn now(&self) -> Step {
        Step {
            bytes: self.bytes.clone(),
            broken: self.mistake.is_some(),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty() || !self.pending.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.next.is_empty() && self.pending.is_empty()
    }

    /// Takes back the last change: one that is still waiting, else one in the file.
    pub fn undo(&mut self) -> Travel {
        if !self.pending.is_empty() {
            self.pending.clear();
            self.failure = None;
            return Travel::Dropped;
        }
        self.travel(false)
    }

    pub fn redo(&mut self) -> Travel {
        if !self.pending.is_empty() {
            return Travel::Nothing;
        }
        self.travel(true)
    }

    fn travel(&mut self, forward: bool) -> Travel {
        let from = if forward { &self.next } else { &self.past };
        let Some(step) = from.last() else {
            return Travel::Nothing;
        };
        let current = self.now();
        match replace(&self.dirs, self.os, &self.bytes, &step.bytes, step.broken) {
            Ok(_) => {
                let (from, to) = if forward {
                    (&mut self.next, &mut self.past)
                } else {
                    (&mut self.past, &mut self.next)
                };
                if let Some(step) = from.pop() {
                    to.push(current);
                    self.hold(step.bytes);
                }
                self.check();
                Travel::Done
            }
            Err(e) => self.not_replaced(e),
        }
    }

    fn not_replaced(&mut self, error: SaveError) -> Travel {
        match error {
            SaveError::ChangedOutside { .. } => {
                self.read();
                Travel::ChangedOutside
            }
            e => Travel::Failed(why(&e)),
        }
    }

    /// Whether the file has a mistake and there is a good text to put back.
    pub fn can_go_back(&self) -> bool {
        self.mistake.is_some() && !self.unreadable && !self.good.is_empty()
    }

    /// Replaces a broken file by the last good text, keeping the broken one in `state/`.
    pub fn go_back(&mut self) -> Travel {
        if !self.can_go_back() {
            return Travel::Nothing;
        }
        if let Err(e) = keep_broken(&self.dirs, &self.bytes) {
            return Travel::Failed(format!(
                "a copy of the broken text could not be kept first ({})",
                why(&e)
            ));
        }
        let broken = self.now();
        match replace(
            &self.dirs,
            self.os,
            &self.bytes,
            self.good.as_bytes(),
            false,
        ) {
            Ok(saved) => {
                self.remember(broken);
                self.hold(saved.text.into_bytes());
                self.check();
                Travel::Done
            }
            Err(e) => self.not_replaced(e),
        }
    }

    fn check(&mut self) {
        match parse(&self.seen, self.os) {
            Ok(parsed) => {
                self.mistake = None;
                self.good.clone_from(&self.seen);
                self.unknown = parsed
                    .issues
                    .iter()
                    .filter(|i| i.kind == IssueKind::UnknownKey)
                    .map(|i| i.path.clone())
                    .collect();
                self.config = parsed.config;
            }
            Err(issues) => {
                let first = issues.first();
                self.mistake = Some(Mistake {
                    line: first.and_then(|i| i.line),
                    message: first.map_or_else(String::new, |i| i.message.clone()),
                });
                self.unknown.clear();
            }
        }
    }

    /// The text of the file.
    pub fn file_text(&self) -> &str {
        &self.seen
    }

    pub fn mistake(&self) -> Option<&Mistake> {
        self.mistake.as_ref()
    }

    pub fn unknown(&self) -> &[String] {
        &self.unknown
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// The settings shown: the last text that could be loaded, with the changes still waiting.
    pub fn shown(&self) -> String {
        let base = if self.mistake.is_some() {
            &self.good
        } else {
            &self.seen
        };
        if self.pending.is_empty() {
            base.clone()
        } else {
            edit::apply(base, &self.pending).unwrap_or_else(|_| base.clone())
        }
    }

    /// The configuration of the file as last loaded.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Writes `edits`, after any that are still waiting.
    pub fn write(&mut self, edits: Vec<Edit>) -> Result<Written, Refused> {
        if self.mistake.is_some() {
            return Err(Refused::Broken);
        }
        let mut all = self.pending.clone();
        all.extend(edits);
        let mut written = Written::default();
        // Once more when the file turns out to have changed: the change goes on top.
        for _ in 0..2 {
            match save(&self.dirs, self.os, &self.seen, &all) {
                Ok(saved) => {
                    if saved.text != self.seen {
                        self.remember(self.now());
                        self.hold(saved.text.into_bytes());
                    }
                    self.pending.clear();
                    self.failure = None;
                    self.check();
                    return Ok(written);
                }
                Err(SaveError::ChangedOutside { text }) => {
                    self.forget();
                    self.hold(text.into_bytes());
                    self.check();
                    written.changed_outside = true;
                    if self.mistake.is_some() {
                        self.keep(all, "config.toml was changed in another program");
                        return Err(Refused::Broken);
                    }
                }
                Err(SaveError::Broken { .. }) => {
                    self.check();
                    return Err(Refused::Broken);
                }
                Err(SaveError::Rejected { issues }) => {
                    return Err(Refused::Value(reason(&issues)));
                }
                Err(SaveError::Edit(e)) => return Err(Refused::Value(e.to_string())),
                Err(
                    e @ (SaveError::ReadOnly { .. }
                    | SaveError::DiskFull { .. }
                    | SaveError::Io { .. }),
                ) => {
                    self.keep(all, &why(&e));
                    return Err(Refused::NotWritten);
                }
            }
        }
        self.keep(all, "another program keeps changing the file");
        Err(Refused::NotWritten)
    }

    fn keep(&mut self, edits: Vec<Edit>, why: &str) {
        self.pending = edits;
        self.failure = Some(why.to_owned());
    }

    /// `true` when the config folder holds a link instead of the file: a watcher of the folder
    /// does not see the file behind it change.
    pub fn is_link(&self) -> bool {
        fs::symlink_metadata(self.dirs.config_file()).is_ok_and(|m| m.file_type().is_symlink())
    }
}

/// Why the file could not be written, in words.
fn why(error: &SaveError) -> String {
    match error {
        SaveError::ReadOnly { .. } => "the file cannot be written (no permission)".to_owned(),
        SaveError::DiskFull { .. } => "the disk is full".to_owned(),
        SaveError::Io { source, .. } => source.to_string(),
        other => other.to_string(),
    }
}

fn reason(issues: &[Issue]) -> String {
    let what = issues
        .first()
        .map_or("the value is not valid", |i| i.message.as_str());
    format!("Not saved: {what}")
}

/// `centre` may also be written `center`.
fn get<'a>(table: &'a dyn TableLike, key: &str) -> Option<(&'a toml_edit::Key, &'a Item)> {
    table.get_key_value(key).or_else(|| {
        (key == "centre")
            .then(|| table.get_key_value("center"))
            .flatten()
    })
}

fn find<'a>(root: &'a dyn TableLike, path: &[String]) -> Option<(&'a toml_edit::Key, &'a Item)> {
    let (first, rest) = path.split_first()?;
    let (key, item) = get(root, first)?;
    if rest.is_empty() {
        Some((key, item))
    } else {
        find(item.as_table_like()?, rest)
    }
}

fn val(value: &Value) -> Val {
    match value {
        Value::String(s) => Val::Str(s.value().clone()),
        Value::Integer(i) => Val::Int(*i.value()),
        Value::Float(f) => Val::Float(*f.value()),
        Value::Boolean(b) => Val::Bool(*b.value()),
        Value::Datetime(d) => Val::Str(d.value().to_string()),
        Value::Array(a) => Val::List(a.iter().map(val).collect()),
        Value::InlineTable(t) => {
            Val::Table(t.iter().map(|(k, v)| (k.to_owned(), val(v))).collect())
        }
    }
}

/// A read-only view of one text, to look keys up in it.
pub struct Parsed(Option<toml_edit::Document<String>>);

impl Parsed {
    pub fn new(text: String) -> Self {
        Self(toml_edit::Document::parse(text).ok())
    }

    pub fn value(&self, path: &[String]) -> Option<Val> {
        let (_, item) = find(self.0.as_ref()?.as_table(), path)?;
        match item {
            Item::Value(v) => Some(val(v)),
            Item::Table(t) => Some(Val::Table(
                t.iter()
                    .filter_map(|(k, v)| v.as_value().map(|v| (k.to_owned(), val(v))))
                    .collect(),
            )),
            _ => None,
        }
    }

    /// Names of the tables inside the table at `path`, in the order of the file.
    pub fn tables(&self, path: &[String]) -> Vec<String> {
        let Some(document) = self.0.as_ref() else {
            return Vec::new();
        };
        find(document.as_table(), path)
            .and_then(|(_, item)| item.as_table_like())
            .map(|t| {
                t.iter()
                    .filter(|(_, v)| v.is_table_like())
                    .map(|(k, _)| k.to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Line of the key at `path`, counted from 1.
    pub fn line(&self, path: &[String]) -> Option<usize> {
        let document = self.0.as_ref()?;
        let (key, _) = find(document.as_table(), path)?;
        let start = key.span()?.start;
        Some(document.raw()[..start].matches('\n').count() + 1)
    }
}

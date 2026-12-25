//! Changes to the text of a config file that leave every other byte as the user wrote it.
//!
//! `toml_edit` only finds where things are (byte ranges) and writes new values; each edit
//! replaces those ranges and nothing else. A form that cannot be changed that way is reported
//! as [`EditError::Unsupported`].
//!
//! Two kinds of places hold things. Lines: a statement is a `[header]` or a `key = value`; an
//! item written as `[[...]]` is the run of its statements together with the comment directly
//! above them. Containers: the elements of an inline array or inline table.

use std::fmt::Write as _;
use std::ops::Range;

use toml_edit::{Document, Item, Key, Table, Value};

/// One step of a path into the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seg {
    Key(String),
    Index(usize),
}

impl From<&str> for Seg {
    fn from(key: &str) -> Self {
        Self::Key(key.to_owned())
    }
}

impl From<usize> for Seg {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

/// A value to write. Tables keep the order of their keys.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<Val>),
    Table(Vec<(String, Val)>),
}

/// One change. `list` is the path of a list of items: `menus.<m>.slots`, or the `items` of a
/// submenu (see [`slots_path`]).
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// Write a value, creating the key and the tables on the way. On a table written with a
    /// header or dotted keys, a `Val::Table` changes its keys one by one.
    Set {
        path: Vec<Seg>,
        value: Val,
    },
    /// Remove a key, a table or an item.
    Remove {
        path: Vec<Seg>,
    },
    /// Insert `item` (a table) so that it gets this index.
    AddItem {
        list: Vec<Seg>,
        index: usize,
        item: Val,
    },
    RemoveItem {
        list: Vec<Seg>,
        index: usize,
    },
    MoveItem {
        list: Vec<Seg>,
        from: usize,
        to: usize,
    },
    /// Copy an item right after itself and give the copy the new `id`.
    DuplicateItem {
        list: Vec<Seg>,
        index: usize,
        id: String,
    },
    AddMenu {
        name: String,
        menu: Val,
    },
    RemoveMenu {
        name: String,
    },
    RenameMenu {
        from: String,
        to: String,
    },
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EditError {
    #[error("the file is not valid TOML: {0}")]
    Syntax(String),
    #[error("there is no `{0}` in the file")]
    NotFound(String),
    #[error("`{0}` already exists")]
    Exists(String),
    #[error("cannot change this without rewriting your text: {0}")]
    Unsupported(String),
}

/// Path of the items of `menu`, or of the submenu reached through the items `parents`.
pub fn slots_path(menu: &str, parents: &[usize]) -> Vec<Seg> {
    let mut path = vec!["menus".into(), menu.into(), "slots".into()];
    for &i in parents {
        path.extend([i.into(), "action".into(), "items".into()]);
    }
    path
}

const BOM: char = '\u{feff}';

/// `text` with the edits applied in order. Every byte an edit does not concern stays.
pub fn apply(text: &str, edits: &[Edit]) -> Result<String, EditError> {
    // A broken file is reported as such, whatever the edits are.
    parse_doc(text.strip_prefix(BOM).unwrap_or(text))?;
    let (bom, mut body) = match text.strip_prefix(BOM) {
        Some(rest) => (true, rest.to_owned()),
        None => (false, text.to_owned()),
    };
    for edit in edits {
        apply_one(&mut body, edit)?;
        // Nothing that is not TOML leaves this module.
        if let Err(EditError::Syntax(why)) = parse_doc(&body).map(drop) {
            return Err(EditError::Unsupported(format!(
                "the result would not be TOML ({why})"
            )));
        }
    }
    if bom {
        body.insert(0, BOM);
    }
    Ok(body)
}

fn parse_doc(text: &str) -> Result<Document<&str>, EditError> {
    Document::parse(text).map_err(|e| EditError::Syntax(e.message().to_owned()))
}

fn apply_one(text: &mut String, edit: &Edit) -> Result<(), EditError> {
    match edit {
        Edit::Set { path, value } => set(text, &spelled(text, path)?, value),
        Edit::Remove { path } => remove(text, &spelled(text, path)?),
        Edit::AddItem { list, index, item } => add_item(text, list, *index, item),
        Edit::RemoveItem { list, index } => remove(text, &child(list, *index)),
        Edit::MoveItem { list, from, to } => move_item(text, list, *from, *to),
        Edit::DuplicateItem { list, index, id } => duplicate(text, list, *index, id),
        Edit::AddMenu { name, menu } => add_menu(text, name, menu),
        Edit::RemoveMenu { name } => remove(text, &menu_path(name)),
        Edit::RenameMenu { from, to } => rename(text, from, to),
    }
}

fn menu_path(name: &str) -> Vec<Seg> {
    vec!["menus".into(), name.into()]
}

fn child(path: &[Seg], seg: impl Into<Seg>) -> Vec<Seg> {
    let mut out = path.to_vec();
    out.push(seg.into());
    out
}

fn show(path: &[Seg]) -> String {
    let mut out = String::new();
    for seg in path {
        match seg {
            Seg::Key(k) if out.is_empty() => out.push_str(k),
            Seg::Key(k) => {
                out.push('.');
                out.push_str(k);
            }
            Seg::Index(i) => {
                let _ = write!(out, "[{i}]");
            }
        }
    }
    out
}

fn not_found(path: &[Seg]) -> EditError {
    EditError::NotFound(show(path))
}

fn unsupported(path: &[Seg], why: &str) -> EditError {
    EditError::Unsupported(format!("`{}` {why}", show(path)))
}

/// `menus.<m>.centre` is written `center` by some users; change the spelling that is there.
fn spelled(text: &str, path: &[Seg]) -> Result<Vec<Seg>, EditError> {
    let mut path = path.to_vec();
    if let [Seg::Key(menus), _, Seg::Key(last)] = path.as_slice() {
        if menus == "menus" && last == "centre" {
            let doc = parse_doc(text)?;
            let other = child(&path[..2], "center");
            if find(doc.as_table(), &path).is_none() && find(doc.as_table(), &other).is_some() {
                path = other;
            }
        }
    }
    Ok(path)
}

// ---- finding -----------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Node<'a> {
    Table(&'a Table),
    Aot(&'a toml_edit::ArrayOfTables),
    Value(&'a Value),
}

fn item_node(item: &Item) -> Option<Node<'_>> {
    match item {
        Item::None => None,
        Item::Value(v) => Some(Node::Value(v)),
        Item::Table(t) => Some(Node::Table(t)),
        Item::ArrayOfTables(a) => Some(Node::Aot(a)),
    }
}

fn step<'a>(node: Node<'a>, seg: &Seg) -> Option<Node<'a>> {
    match (node, seg) {
        (Node::Table(t), Seg::Key(k)) => t.get(k).and_then(item_node),
        (Node::Aot(a), Seg::Index(i)) => a.get(*i).map(Node::Table),
        (Node::Value(Value::InlineTable(t)), Seg::Key(k)) => t.get(k).map(Node::Value),
        (Node::Value(Value::Array(a)), Seg::Index(i)) => a.get(*i).map(Node::Value),
        _ => None,
    }
}

fn find<'a>(root: &'a Table, path: &[Seg]) -> Option<Node<'a>> {
    path.iter().try_fold(Node::Table(root), step)
}

/// A header or a `key = value` line. `start` is the start of its first line, `end` the end of
/// its last line without the line ending.
#[derive(Debug)]
struct Stmt {
    path: Vec<Seg>,
    /// Path of the table of the header this statement is or stands under.
    owner: Vec<Seg>,
    header: bool,
    span: Range<usize>,
    start: usize,
    end: usize,
}

fn stmts(text: &str, root: &Table) -> Vec<Stmt> {
    fn walk(text: &str, table: &Table, path: &[Seg], owner: &[Seg], out: &mut Vec<Stmt>) {
        for (key, item) in table {
            let path = child(path, key);
            match item {
                Item::None => {}
                Item::Value(v) => {
                    if let Some(span) = v.span() {
                        out.push(stmt(text, path, owner, false, span));
                    }
                }
                Item::Table(t) if t.is_dotted() => walk(text, t, &path, owner, out),
                Item::Table(t) => header(text, t, &path, out),
                Item::ArrayOfTables(a) => {
                    for (i, t) in a.iter().enumerate() {
                        header(text, t, &child(&path, i), out);
                    }
                }
            }
        }
    }
    fn header(text: &str, t: &Table, path: &[Seg], out: &mut Vec<Stmt>) {
        if let (false, Some(span)) = (t.is_implicit(), t.span()) {
            out.push(stmt(text, path.to_vec(), path, true, span));
        }
        walk(text, t, path, path, out);
    }
    fn stmt(text: &str, path: Vec<Seg>, owner: &[Seg], header: bool, span: Range<usize>) -> Stmt {
        Stmt {
            path,
            owner: owner.to_vec(),
            header,
            start: line_start(text, span.start),
            end: line_end(text, span.end),
            span,
        }
    }
    let mut out = Vec::new();
    walk(text, root, &[], &[], &mut out);
    out.sort_by_key(|s| s.span.start);
    out
}

// ---- lines -------------------------------------------------------------------------------

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

/// End of the line that holds `at`, before its `\n` or `\r\n`.
fn line_end(text: &str, at: usize) -> usize {
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    if end > 0 && text.as_bytes()[end - 1] == b'\r' && end < text.len() {
        end - 1
    } else {
        end
    }
}

fn next_line(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i + 1)
}

/// The line ending used around `at`.
fn newline(text: &str, at: usize) -> &'static str {
    let lf = text[at..]
        .find('\n')
        .map(|i| at + i)
        .or_else(|| text[..at].rfind('\n'));
    match lf {
        Some(i) if i > 0 && text.as_bytes()[i - 1] == b'\r' => "\r\n",
        _ => "\n",
    }
}

fn indent(text: &str, at: usize) -> &str {
    let line = &text[line_start(text, at)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

/// Start of the comment lines directly above the line that starts at `at`.
fn lead(text: &str, mut at: usize) -> usize {
    while at > 0 {
        let above = line_start(text, at - 1);
        if !is_comment(&text[above..at]) {
            break;
        }
        at = above;
    }
    at
}

/// End of the comment lines below the line ending at `end`, if they belong to it: those followed
/// by an empty line or the end of the file.
fn trail(text: &str, end: usize) -> usize {
    let mut at = next_line(text, end);
    let mut last = end;
    while at < text.len() {
        let line = &text[at..line_end(text, at)];
        if is_blank(line) {
            return last;
        }
        if !is_comment(line) {
            return end;
        }
        last = at + line.len();
        at = next_line(text, at);
    }
    last
}

/// End of the last line with text before the line that starts at `at`.
fn text_before(text: &str, at: usize) -> Option<usize> {
    let head = text[..at].trim_end();
    (!head.is_empty()).then(|| line_end(text, head.len() - 1))
}

/// Start of the first line with text after the line ending at `end`.
fn text_after(text: &str, end: usize) -> Option<usize> {
    let rest = &text[end..];
    let skipped = rest.len() - rest.trim_start().len();
    (skipped < rest.len()).then(|| line_start(text, end + skipped))
}

/// Whether the block ends with a comment of its own below its last statement. It stays its own
/// only with an empty line or the end of the file after it.
fn ends_with_comment(text: &str, block: &Range<usize>) -> bool {
    is_comment(&text[line_start(text, block.end)..block.end])
}

fn blank_lines(between: &str) -> usize {
    between.matches('\n').count().saturating_sub(1)
}

fn blanks_before(text: &str, at: usize) -> usize {
    text_before(text, at).map_or(0, |p| blank_lines(&text[p..at]))
}

fn insert_after(text: &mut String, end: usize, lines: &[String]) {
    if text.is_empty() {
        let lines: Vec<&str> = lines
            .iter()
            .map(String::as_str)
            .filter(|l| !l.is_empty())
            .collect();
        *text = lines.join("\n") + "\n";
        return;
    }
    let nl = newline(text, end);
    let mut add = String::new();
    for line in lines {
        add.push_str(nl);
        add.push_str(line);
    }
    text.insert_str(end, &add);
}

fn insert_before(text: &mut String, start: usize, lines: &[String]) {
    let nl = newline(text, start);
    let add = lines.join(nl) + nl;
    text.insert_str(start, &add);
}

/// Append a block after the last line with text, one empty line between.
fn append_block(text: &mut String, lines: Vec<String>) {
    let end = text.trim_end().len();
    if end == 0 {
        insert_after(text, text.len(), &lines);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        return;
    }
    let mut all = vec![String::new()];
    all.extend(lines);
    insert_after(text, line_end(text, end - 1), &all);
}

/// Remove the lines from `start` to the line ending at `end`, with the empty lines that only
/// separated them.
fn remove_lines(text: &mut String, start: usize, end: usize) {
    let before = text_before(text, start);
    let range = match text_after(text, end) {
        None => match before {
            // Keep the file's way of ending.
            Some(p) => p..end,
            None => 0..text.len(),
        },
        Some(next) if before.is_some_and(|p| blank_lines(&text[p..start]) > 0) => start..next,
        Some(_) => start..next_line(text, end),
    };
    text.replace_range(range, "");
}

/// Runs of neighbouring statements under `prefix`, as index ranges.
fn runs(all: &[Stmt], prefix: &[Seg]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (i, s) in all.iter().enumerate() {
        if s.path.starts_with(prefix) {
            match out.last_mut() {
                Some(r) if r.end == i => r.end += 1,
                _ => out.push(i..i + 1),
            }
        }
    }
    out
}

/// The lines of a run: a run that begins with a header takes the comment above it and the
/// comments below it.
fn run_lines(text: &str, all: &[Stmt], run: &Range<usize>) -> Range<usize> {
    let first = &all[run.start];
    let last = &all[run.end - 1];
    if first.header {
        lead(text, first.start)..trail(text, last.end)
    } else {
        first.start..last.end
    }
}

// ---- formatting --------------------------------------------------------------------------

fn key_text(key: &str) -> String {
    Key::new(key).display_repr().into_owned()
}

fn to_value(val: &Val) -> Value {
    match val {
        Val::Bool(b) => Value::from(*b),
        Val::Int(i) => Value::from(*i),
        Val::Float(f) => Value::from(*f),
        Val::Str(s) => Value::from(s.as_str()),
        Val::List(l) => Value::Array(l.iter().map(to_value).collect()),
        Val::Table(t) => {
            Value::InlineTable(t.iter().map(|(k, v)| (k.as_str(), to_value(v))).collect())
        }
    }
}

/// `val` as TOML on one line.
fn inline(val: &Val) -> String {
    match val {
        // Control characters are escaped so that a string never spans lines.
        Val::Str(s) if s.chars().any(char::is_control) => {
            let mut out = String::from("\"");
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if c.is_control() => {
                        let _ = write!(out, "\\u{:04X}", u32::from(c));
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        Val::Str(_) | Val::Bool(_) | Val::Int(_) | Val::Float(_) => to_value(val).to_string(),
        Val::List(l) => format!("[{}]", l.iter().map(inline).collect::<Vec<_>>().join(", ")),
        Val::Table(t) if t.is_empty() => "{}".to_owned(),
        Val::Table(t) => format!(
            "{{ {} }}",
            t.iter()
                .map(|(k, v)| format!("{} = {}", key_text(k), inline(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn same(value: &Value, val: &Val) -> bool {
    match (value, val) {
        (Value::Boolean(a), Val::Bool(b)) => a.value() == b,
        (Value::Integer(a), Val::Int(b)) => a.value() == b,
        (Value::Float(a), Val::Float(b)) => a.value().to_bits() == b.to_bits(),
        (Value::String(a), Val::Str(b)) => a.value() == b,
        (Value::Array(a), Val::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::InlineTable(a), Val::Table(b)) => {
            a.len() == b.len() && b.iter().all(|(k, v)| a.get(k).is_some_and(|a| same(a, v)))
        }
        _ => false,
    }
}

fn header_text(path: &[Seg]) -> String {
    path.iter()
        .filter_map(|s| match s {
            Seg::Key(k) => Some(key_text(k)),
            Seg::Index(_) => None,
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// A list of tables that is written as `[[...]]` blocks and not on one line: the items of a
/// menu or of a submenu.
fn is_item_list(key: &str, val: &Val) -> bool {
    matches!(key, "slots" | "items")
        && matches!(val, Val::List(l) if !l.is_empty() && l.iter().all(|v| matches!(v, Val::Table(_))))
}

fn holds_item_list(val: &Val) -> bool {
    matches!(val, Val::Table(t) if t.iter().any(|(k, v)| is_item_list(k, v)))
}

/// The lines of the table `path`: its header, its keys, then the blocks of tables inside it
/// that hold item lists.
fn block(
    path: &[Seg],
    array: bool,
    entries: &[(String, Val)],
    pad: (&str, &str),
    out: &mut Vec<String>,
) {
    let name = header_text(path);
    let head = if array {
        format!("[[{name}]]")
    } else {
        format!("[{name}]")
    };
    out.push(format!("{}{head}", pad.0));
    let nested = |k: &str, v: &Val| is_item_list(k, v) || holds_item_list(v);
    for (k, v) in entries.iter().filter(|(k, v)| !nested(k, v)) {
        out.push(format!("{}{} = {}", pad.1, key_text(k), inline(v)));
    }
    for (k, v) in entries.iter().filter(|(k, v)| nested(k, v)) {
        let path = child(path, k.as_str());
        match v {
            Val::List(items) => {
                for item in items {
                    if let Val::Table(t) = item {
                        block(&path, true, t, pad, out);
                    }
                }
            }
            Val::Table(t) => block(&path, false, t, pad, out),
            _ => {}
        }
    }
}

// ---- inline arrays and tables ------------------------------------------------------------

/// Position of the first byte at or after `at` that is not space, comma or comment.
fn significant(text: &str, mut at: usize) -> usize {
    let b = text.as_bytes();
    while at < b.len() {
        match b[at] {
            b' ' | b'\t' | b'\r' | b'\n' | b',' => at += 1,
            b'#' => at = line_end(text, at),
            _ => break,
        }
    }
    at
}

fn has_comment(toml: &str) -> bool {
    let b = toml.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'#' => return true,
            q @ (b'"' | b'\'') => {
                let triple = b[i..].starts_with(&[q, q, q]);
                let n = if triple { 3 } else { 1 };
                i += n;
                while i < b.len() && !(b[i] == q && (!triple || b[i..].starts_with(&[q, q, q]))) {
                    i += if q == b'"' && b[i] == b'\\' { 2 } else { 1 };
                }
                i += n;
            }
            _ => i += 1,
        }
    }
    false
}

/// An element of a container with the comments that belong to it.
struct Elem {
    value: Range<usize>,
    /// Comment lines above, when the element starts its line; empty otherwise.
    lead: Range<usize>,
    /// Comment behind it on the same line, or empty.
    tail: Range<usize>,
    comma: Option<usize>,
    own_line: bool,
    /// Nothing but its comma and comment follows on the line.
    ends_line: bool,
}

/// The elements of an inline array or table.
struct Seq {
    span: Range<usize>,
    elems: Vec<Elem>,
}

fn seq(text: &str, value: &Value) -> Option<Seq> {
    let span = value.span()?;
    let spans: Vec<Range<usize>> = match value {
        Value::Array(a) => a.iter().map(Value::span).collect::<Option<_>>()?,
        Value::InlineTable(t) => {
            let mut ends = Vec::new();
            leaf_spans(t, &mut ends)?;
            ends.sort_by_key(|s| s.start);
            // An entry begins with its key: the first thing after the entry before it.
            let mut at = span.start + 1;
            ends.into_iter()
                .map(|v| {
                    let start = significant(text, at);
                    at = v.end;
                    start..v.end
                })
                .collect()
        }
        _ => return None,
    };
    let elems = spans
        .into_iter()
        .map(|v| {
            let ls = line_start(text, v.start);
            let own_line = ls > span.start && text[ls..v.start].trim().is_empty();
            let lead = if own_line {
                lead(text, ls)..ls
            } else {
                v.start..v.start
            };
            let mut next = v.end;
            while next < span.end {
                match text.as_bytes()[next] {
                    b' ' | b'\t' | b'\r' | b'\n' => next += 1,
                    b'#' => next = line_end(text, next),
                    _ => break,
                }
            }
            let comma = (text.as_bytes().get(next) == Some(&b',')).then_some(next);
            let after = comma.map_or(v.end, |c| c + 1);
            let rest = &text[after..line_end(text, after)];
            let spaces = rest.len() - rest.trim_start_matches([' ', '\t']).len();
            let tail = if rest[spaces..].starts_with('#') {
                after..after + rest.len()
            } else {
                after..after
            };
            let ends_line = rest[spaces..].is_empty() || rest[spaces..].starts_with('#');
            Elem {
                value: v,
                lead,
                tail,
                comma,
                own_line,
                ends_line,
            }
        })
        .collect();
    Some(Seq { span, elems })
}

fn leaf_spans(table: &toml_edit::InlineTable, out: &mut Vec<Range<usize>>) -> Option<()> {
    for (_, value) in table {
        match value {
            Value::InlineTable(t) if t.is_dotted() => leaf_spans(t, out)?,
            v => out.push(v.span()?),
        }
    }
    Some(())
}

/// Insert the element `add` so that it gets index `at`. `braces` for an inline table.
fn seq_insert(
    text: &mut String,
    path: &[Seg],
    seq: &Seq,
    at: usize,
    add: &str,
    braces: bool,
) -> Result<(), EditError> {
    let (open, close) = (seq.span.start + 1, seq.span.end - 1);
    let n = seq.elems.len();
    if at > n {
        return Err(not_found(&child(path, at)));
    }
    if n == 0 {
        let inside = &text[open..close];
        if has_comment(inside) {
            return Err(unsupported(path, "is empty but holds comments"));
        }
        if inside.contains('\n') {
            let outer = indent(text, close);
            let line = format!("{outer}  {add},");
            let start = line_start(text, close);
            insert_before(text, start, &[line]);
        } else if braces {
            text.replace_range(open..close, &format!(" {add} "));
        } else {
            text.replace_range(open..close, add);
        }
        return Ok(());
    }
    let model = &seq.elems[at.min(n - 1)];
    if model.own_line {
        let pad = indent(text, model.value.start).to_owned();
        if at < n {
            insert_before(text, model.lead.start, &[format!("{pad}{add},")]);
        } else if model.ends_line {
            let end = line_end(text, model.tail.end);
            let comma = if model.comma.is_some() { "," } else { "" };
            insert_after(text, end, &[format!("{pad}{add}{comma}")]);
            if model.comma.is_none() {
                text.insert(model.value.end, ',');
            }
        } else {
            text.insert_str(model.value.end, &format!(", {add}"));
        }
    } else if at < n {
        text.insert_str(model.value.start, &format!("{add}, "));
    } else {
        text.insert_str(model.value.end, &format!(", {add}"));
    }
    Ok(())
}

fn seq_remove(text: &mut String, path: &[Seg], seq: &Seq, at: usize) -> Result<(), EditError> {
    let n = seq.elems.len();
    let e = seq.elems.get(at).ok_or_else(|| not_found(path))?;
    let prev = at.checked_sub(1).map(|i| &seq.elems[i]);
    if e.own_line && e.ends_line {
        let start = e.lead.start;
        let end = next_line(text, e.tail.end);
        text.replace_range(start..end, "");
        if let (None, Some(p)) = (e.comma, prev) {
            if let Some(c) = p.comma {
                text.remove(c);
            }
        }
        return Ok(());
    }
    let range = if n == 1 {
        seq.span.start + 1..seq.span.end - 1
    } else if at + 1 < n {
        e.value.start..seq.elems[at + 1].value.start
    } else {
        prev.map_or(e.value.start, |p| p.value.end)..e.value.end
    };
    let cut = text[range.clone()].to_owned();
    // Comments inside the removed value are its own; those around it are not.
    let around = cut.replacen(&text[e.value.clone()], "", 1);
    if has_comment(&around) {
        return Err(unsupported(
            path,
            "cannot be removed without losing a comment",
        ));
    }
    text.replace_range(range, "");
    Ok(())
}

fn seq_move(text: &mut String, path: &[Seg], seq: &Seq, order: &[usize]) -> Result<(), EditError> {
    let mut splices: Vec<(Range<usize>, String)> = Vec::new();
    for (place, &from) in order.iter().enumerate() {
        if place == from {
            continue;
        }
        let (to, from) = (&seq.elems[place], &seq.elems[from]);
        if (!from.lead.is_empty() && !to.own_line) || (!from.tail.is_empty() && !to.ends_line) {
            return Err(unsupported(
                path,
                "has comments that cannot move with their items",
            ));
        }
        for (dst, src) in [
            (&to.lead, &from.lead),
            (&to.value, &from.value),
            (&to.tail, &from.tail),
        ] {
            splices.push((dst.clone(), text[src.clone()].to_owned()));
        }
    }
    splice(text, splices);
    Ok(())
}

fn splice(text: &mut String, mut splices: Vec<(Range<usize>, String)>) {
    splices.sort_by_key(|(r, _)| (r.start, r.end));
    for (range, new) in splices.into_iter().rev() {
        text.replace_range(range, &new);
    }
}

// ---- set and remove ----------------------------------------------------------------------

fn set(text: &mut String, path: &[Seg], val: &Val) -> Result<(), EditError> {
    let doc = parse_doc(text)?;
    let root = doc.as_table();
    let mut node = Node::Table(root);
    let mut depth = 0;
    while depth < path.len() {
        match step(node, &path[depth]) {
            Some(next) => node = next,
            None => break,
        }
        depth += 1;
    }
    if depth == path.len() {
        match node {
            Node::Value(old) => {
                if same(old, val) {
                    return Ok(());
                }
                let span = old
                    .span()
                    .ok_or_else(|| unsupported(path, "is built from dotted keys"))?;
                if has_comment(&text[span.clone()]) {
                    return Err(unsupported(
                        path,
                        "holds comments that a new value would drop",
                    ));
                }
                drop(doc);
                text.replace_range(span, &inline(val));
                return Ok(());
            }
            Node::Table(table) => {
                let Val::Table(entries) = val else {
                    return Err(unsupported(path, "is a table"));
                };
                let gone: Vec<String> = table
                    .iter()
                    .map(|(k, _)| k.to_owned())
                    .filter(|k| !entries.iter().any(|(e, _)| e == k))
                    .collect();
                drop(doc);
                // New and changed keys first, so that the table never runs empty on the way.
                for (k, v) in entries {
                    set(text, &child(path, k.as_str()), v)?;
                }
                for k in gone {
                    remove(text, &child(path, k.as_str()))?;
                }
                return Ok(());
            }
            Node::Aot(_) => return Err(unsupported(path, "is a list of `[[...]]` blocks")),
        }
    }

    let parent = &path[..depth];
    let mut keys = Vec::new();
    for seg in &path[depth..] {
        match seg {
            Seg::Key(k) => keys.push(k.as_str()),
            Seg::Index(_) => return Err(not_found(path)),
        }
    }
    // The value for the first missing key, with the tables below it written inline.
    let nested = |skip: usize| {
        keys[skip..]
            .iter()
            .rev()
            .fold(val.clone(), |v, k| Val::Table(vec![((*k).to_owned(), v)]))
    };
    let entry = |key: &str, v: &Val| format!("{} = {}", key_text(key), inline(v));

    match node {
        Node::Value(v @ Value::InlineTable(t)) if !t.is_dotted() => {
            let seq = seq(text, v).ok_or_else(|| unsupported(parent, "cannot be located"))?;
            let at = seq.elems.len();
            let add = entry(keys[0], &nested(1));
            drop(doc);
            seq_insert(text, parent, &seq, at, &add, true)
        }
        Node::Value(_) => Err(unsupported(parent, "is not a table that can take a key")),
        Node::Aot(_) => Err(not_found(path)),
        Node::Table(table) => {
            let all = stmts(text, root);
            let dotted = table.is_dotted();
            let has_header = !parent.is_empty() && all.iter().any(|s| s.header && s.path == parent);
            drop(doc);
            if dotted {
                let last = all
                    .iter()
                    .rfind(|s| !s.header && s.path.starts_with(parent))
                    .ok_or_else(|| unsupported(parent, "cannot be located"))?;
                let mut name: Vec<String> = parent[last.owner.len()..]
                    .iter()
                    .filter_map(|s| match s {
                        Seg::Key(k) => Some(key_text(k)),
                        Seg::Index(_) => None,
                    })
                    .collect();
                name.extend(keys.iter().map(|k| key_text(k)));
                let line = format!(
                    "{}{} = {}",
                    indent(text, last.start),
                    name.join("."),
                    inline(val)
                );
                let end = trail(text, last.end);
                insert_after(text, end, &[line]);
                return Ok(());
            }
            if keys.len() == 1 && (has_header || parent.is_empty()) {
                let own = all.iter().rfind(|s| !s.header && s.owner == parent);
                let after = own.or_else(|| all.iter().find(|s| s.header && s.path == parent));
                let line = entry(keys[0], val);
                if let Some(s) = after {
                    let line = format!("{}{line}", indent(text, s.start));
                    let end = trail(text, s.end);
                    insert_after(text, end, &[line]);
                } else if let Some(first) = all.first() {
                    let start = lead(text, first.start);
                    insert_before(text, start, &[line]);
                } else {
                    append_block(text, vec![line]);
                }
                return Ok(());
            }
            // A new header for the tables on the way to the last key.
            let mut table_path = parent.to_vec();
            table_path.extend(keys[..keys.len() - 1].iter().map(|k| Seg::from(*k)));
            let key = keys[keys.len() - 1];
            let lines = vec![format!("[{}]", header_text(&table_path)), entry(key, val)];
            let implicit = !has_header && !parent.is_empty() && keys.len() == 1;
            if implicit {
                let first = all
                    .iter()
                    .find(|s| s.path.starts_with(parent))
                    .ok_or_else(|| unsupported(parent, "cannot be located"))?;
                let start = lead(text, first.start);
                let mut lines = lines;
                lines.push(String::new());
                insert_before(text, start, &lines);
            } else if let Some(last) = all
                .iter()
                .rfind(|s| !parent.is_empty() && s.path.starts_with(parent))
            {
                let end = trail(text, last.end);
                let mut all_lines = vec![String::new()];
                all_lines.extend(lines);
                insert_after(text, end, &all_lines);
            } else {
                append_block(text, lines);
            }
            Ok(())
        }
    }
}

fn remove(text: &mut String, path: &[Seg]) -> Result<(), EditError> {
    let (key, parent) = path.split_last().ok_or_else(|| not_found(path))?;
    let doc = parse_doc(text)?;
    let root = doc.as_table();
    let target = find(root, path).ok_or_else(|| not_found(path))?;
    let parent_node = find(root, parent).ok_or_else(|| not_found(path))?;

    if let Node::Value(container) = parent_node {
        let seq = seq(text, container).ok_or_else(|| unsupported(path, "cannot be located"))?;
        let at = match (container, key) {
            (Value::Array(_), Seg::Index(i)) => *i,
            (Value::InlineTable(t), _) if !t.is_dotted() => {
                let span = match target {
                    Node::Value(v) => v.span(),
                    _ => None,
                };
                span.and_then(|s| seq.elems.iter().position(|e| e.value.end == s.end))
                    .ok_or_else(|| unsupported(path, "is built from dotted keys"))?
            }
            _ => {
                return Err(unsupported(
                    path,
                    "is part of dotted keys inside an inline table",
                ));
            }
        };
        drop(doc);
        return seq_remove(text, path, &seq, at);
    }

    let all = stmts(text, root);
    drop(doc);
    let runs = runs(&all, path);
    if runs.is_empty() {
        return Err(unsupported(path, "cannot be located"));
    }
    // From the end, so that the earlier positions stay right.
    for run in runs.iter().rev() {
        let lines = run_lines(text, &all, run);
        if all[run.start].header {
            remove_lines(text, lines.start, lines.end);
        } else {
            let next = next_line(text, lines.end);
            let ends_file = next == lines.end;
            let start = if ends_file && lines.start > 0 {
                line_end(text, lines.start - 1)
            } else {
                lines.start
            };
            text.replace_range(start..next, "");
        }
    }
    Ok(())
}

// ---- items and menus ---------------------------------------------------------------------

/// How a list of items is written.
enum List {
    /// `[[...]]` blocks: the lines of each item.
    Blocks(Vec<Range<usize>>),
    Inline(Seq),
    Missing,
}

fn list(text: &str, path: &[Seg]) -> Result<List, EditError> {
    let doc = parse_doc(text)?;
    let root = doc.as_table();
    match find(root, path) {
        None => Ok(List::Missing),
        Some(Node::Value(v @ Value::Array(_))) => seq(text, v)
            .map(List::Inline)
            .ok_or_else(|| unsupported(path, "cannot be located")),
        Some(Node::Aot(a)) => {
            let all = stmts(text, root);
            let mut blocks = Vec::new();
            for i in 0..a.len() {
                let item = child(path, i);
                match runs(&all, &item).as_slice() {
                    [run] => blocks.push(run_lines(text, &all, run)),
                    _ => {
                        return Err(unsupported(
                            &item,
                            "is split over several places in the file",
                        ));
                    }
                }
            }
            if blocks.windows(2).any(|w| w[0].end >= w[1].start) {
                return Err(unsupported(path, "has items out of order"));
            }
            Ok(List::Blocks(blocks))
        }
        Some(_) => Err(unsupported(path, "is not a list")),
    }
}

fn add_item(text: &mut String, path: &[Seg], index: usize, item: &Val) -> Result<(), EditError> {
    let Val::Table(entries) = item else {
        return Err(unsupported(path, "takes only tables as items"));
    };
    match list(text, path)? {
        List::Inline(seq) => seq_insert(text, path, &seq, index, &inline(item), false),
        List::Blocks(blocks) => {
            if index > blocks.len() {
                return Err(not_found(&child(path, index)));
            }
            let model = &blocks[index.saturating_sub(1)];
            let header = first_line_with(text, model, '[');
            let pad = indent(text, header).to_owned();
            let body = next_line(text, header);
            let inner = if body < model.end {
                indent(text, body).to_owned()
            } else {
                pad.clone()
            };
            let mut lines = Vec::new();
            block(path, true, entries, (&pad, &inner), &mut lines);
            if index == 0 {
                let gap = blanks_before(text, model.start);
                lines.extend(std::iter::repeat_n(String::new(), gap));
                let start = model.start;
                insert_before(text, start, &lines);
            } else {
                let end = model.end;
                let gap = match text_after(text, end) {
                    Some(next) => blank_lines(&text[end..next]),
                    None => blanks_before(text, model.start),
                };
                let gap = gap.max(usize::from(ends_with_comment(text, model)));
                let mut all: Vec<String> = std::iter::repeat_n(String::new(), gap).collect();
                all.append(&mut lines);
                insert_after(text, end, &all);
            }
            Ok(())
        }
        List::Missing => {
            if index != 0 {
                return Err(not_found(&child(path, index)));
            }
            let doc = parse_doc(text)?;
            let parent = &path[..path.len().saturating_sub(1)];
            let inline_parent = match find(doc.as_table(), parent) {
                Some(Node::Value(_)) => true,
                Some(Node::Table(t)) => t.is_dotted(),
                _ => false,
            };
            let all = stmts(text, doc.as_table());
            drop(doc);
            if inline_parent {
                return set(text, path, &Val::List(vec![item.clone()]));
            }
            let mut lines = Vec::new();
            block(path, true, entries, ("", ""), &mut lines);
            match all.iter().rfind(|s| s.path.starts_with(parent)) {
                Some(last) => {
                    let end = trail(text, last.end);
                    let mut with_gap = vec![String::new()];
                    with_gap.extend(lines);
                    insert_after(text, end, &with_gap);
                }
                None => append_block(text, lines),
            }
            Ok(())
        }
    }
}

/// Start of the first line in `range` whose text begins with `c`.
fn first_line_with(text: &str, range: &Range<usize>, c: char) -> usize {
    let mut at = range.start;
    while at < range.end && !text[at..].trim_start_matches([' ', '\t']).starts_with(c) {
        at = next_line(text, at);
    }
    at
}

fn move_item(text: &mut String, path: &[Seg], from: usize, to: usize) -> Result<(), EditError> {
    let written = list(text, path)?;
    let len = match &written {
        List::Blocks(b) => b.len(),
        List::Inline(s) => s.elems.len(),
        List::Missing => 0,
    };
    for i in [from, to] {
        if i >= len {
            return Err(not_found(&child(path, i)));
        }
    }
    let mut order: Vec<usize> = (0..len).collect();
    let moved = order.remove(from);
    order.insert(to, moved);
    match written {
        List::Inline(seq) => seq_move(text, path, &seq, &order),
        List::Blocks(blocks) => {
            let joins_next = |(place, &from): (usize, &usize)| {
                let end = blocks[place].end;
                place != from
                    && ends_with_comment(text, &blocks[from])
                    && text_after(text, end).is_some_and(|next| blank_lines(&text[end..next]) == 0)
            };
            if order.iter().enumerate().any(joins_next) {
                return Err(unsupported(
                    path,
                    "has a comment that would join the next item",
                ));
            }
            let splices = order
                .iter()
                .enumerate()
                .filter(|(place, from)| place != *from)
                .map(|(place, &from)| {
                    (blocks[place].clone(), text[blocks[from].clone()].to_owned())
                })
                .collect();
            splice(text, splices);
            Ok(())
        }
        List::Missing => Ok(()),
    }
}

fn duplicate(text: &mut String, path: &[Seg], index: usize, id: &str) -> Result<(), EditError> {
    let missing = || not_found(&child(path, index));
    match list(text, path)? {
        List::Inline(seq) => {
            let elem = seq.elems.get(index).ok_or_else(missing)?;
            let copy = text[elem.value.clone()].to_owned();
            seq_insert(text, path, &seq, index + 1, &copy, false)?;
        }
        List::Blocks(blocks) => {
            let own = blocks.get(index).ok_or_else(missing)?;
            // The comment above belongs to the original.
            let start = first_line_with(text, own, '[');
            let end = own.end;
            let gap = match text_after(text, end) {
                Some(next) => blank_lines(&text[end..next]),
                None => blanks_before(text, own.start),
            };
            let gap = gap.max(usize::from(ends_with_comment(text, own)));
            let mut lines: Vec<String> = std::iter::repeat_n(String::new(), gap).collect();
            lines.extend(text[start..end].lines().map(str::to_owned));
            insert_after(text, end, &lines);
        }
        List::Missing => return Err(missing()),
    }
    let mut id_path = child(path, index + 1);
    id_path.push("id".into());
    set(text, &id_path, &Val::Str(id.to_owned()))
}

fn add_menu(text: &mut String, name: &str, menu: &Val) -> Result<(), EditError> {
    let path = menu_path(name);
    let Val::Table(entries) = menu else {
        return Err(unsupported(&path, "must be a table"));
    };
    let doc = parse_doc(text)?;
    let root = doc.as_table();
    if find(root, &path).is_some() {
        return Err(EditError::Exists(show(&path)));
    }
    if matches!(find(root, &path[..1]), Some(Node::Value(_))) {
        return Err(unsupported(&path[..1], "is written as one inline table"));
    }
    drop(doc);
    let mut lines = Vec::new();
    block(&path, false, entries, ("", ""), &mut lines);
    // An empty line before each item.
    let mut spaced = Vec::new();
    for (i, line) in lines.into_iter().enumerate() {
        if i > 0 && line.starts_with('[') {
            spaced.push(String::new());
        }
        spaced.push(line);
    }
    append_block(text, spaced);
    Ok(())
}

/// Ranges of the dot-separated keys that start at `at`.
fn key_segments(text: &str, mut at: usize) -> Vec<Range<usize>> {
    let b = text.as_bytes();
    let skip = |mut i: usize| {
        while i < b.len() && matches!(b[i], b' ' | b'\t' | b'[') {
            i += 1;
        }
        i
    };
    let mut out = Vec::new();
    loop {
        at = skip(at);
        let start = at;
        match b.get(at) {
            Some(&q @ (b'"' | b'\'')) => {
                at += 1;
                while at < b.len() && b[at] != q {
                    at += if q == b'"' && b[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
            }
            _ => {
                while at < b.len()
                    && (b[at].is_ascii_alphanumeric() || matches!(b[at], b'_' | b'-'))
                {
                    at += 1;
                }
            }
        }
        out.push(start..at);
        at = skip(at);
        if b.get(at) != Some(&b'.') {
            return out;
        }
        at += 1;
    }
}

fn rename(text: &mut String, from: &str, to: &str) -> Result<(), EditError> {
    let (old, new) = (menu_path(from), menu_path(to));
    let doc = parse_doc(text)?;
    let root = doc.as_table();
    if find(root, &old).is_none() {
        return Err(not_found(&old));
    }
    if from == to {
        return Ok(());
    }
    if find(root, &new).is_some() {
        return Err(EditError::Exists(show(&new)));
    }
    if matches!(find(root, &old[..1]), Some(Node::Value(_))) {
        return Err(unsupported(&old[..1], "is written as one inline table"));
    }
    let mut splices = Vec::new();
    for s in stmts(text, root) {
        if !s.path.starts_with(&old) {
            continue;
        }
        // A header spells the whole path, a key line the part below its header.
        let skipped = if s.header { 0 } else { s.owner.len() };
        if skipped > 1 {
            continue;
        }
        let segments = key_segments(text, s.start);
        if let Some(range) = segments.get(1 - skipped) {
            splices.push((range.clone(), key_text(to)));
        }
    }
    drop(doc);
    splice(text, splices);
    let done = parse_doc(text)?;
    if find(done.as_table(), &old).is_some() || find(done.as_table(), &new).is_none() {
        return Err(unsupported(
            &old,
            "is written in a way that cannot be renamed",
        ));
    }
    Ok(())
}

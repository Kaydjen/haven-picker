//! Text model of a field: text, caret, selection and a linear undo history.
//!
//! Positions are byte offsets that always sit on char boundaries.

/// What kind of edit the open history group is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    /// Typed characters; closes when a non-word char is typed.
    Typing,
    /// Consecutive single deletions.
    Deleting,
}

/// Movement and edit commands that need no outside help.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Backspace,
    Delete,
    BackspaceWord,
    Left { select: bool, word: bool },
    Right { select: bool, word: bool },
    Home { select: bool },
    End { select: bool },
    SelectAll,
    Undo,
    Redo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextModel {
    text: String,
    caret: usize,
    anchor: usize,
    history: Vec<String>,
    at: usize,
    group: Option<Group>,
}

impl Default for TextModel {
    fn default() -> Self {
        Self::new("")
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl TextModel {
    pub fn new(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            caret: text.len(),
            anchor: text.len(),
            history: vec![text.to_owned()],
            at: 0,
            group: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn caret(&self) -> usize {
        self.caret
    }
    pub fn anchor(&self) -> usize {
        self.anchor
    }
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
    pub fn has_selection(&self) -> bool {
        self.caret != self.anchor
    }
    pub fn selection(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }
    pub fn selected_text(&self) -> &str {
        let (a, b) = self.selection();
        &self.text[a..b]
    }
    pub fn can_undo(&self) -> bool {
        self.at > 0
    }
    pub fn can_redo(&self) -> bool {
        self.at + 1 < self.history.len()
    }

    /// Select the whole text, caret at the end.
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
        self.group = None;
    }

    /// Set caret and anchor from outside (a mouse selection); clamps to
    /// char boundaries.
    pub fn set_selection(&mut self, anchor: usize, caret: usize) {
        self.anchor = self.floor(anchor);
        self.caret = self.floor(caret);
        self.group = None;
    }

    fn floor(&self, mut i: usize) -> usize {
        i = i.min(self.text.len());
        while !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    fn record(&mut self) {
        self.history.truncate(self.at + 1);
        self.history.push(self.text.clone());
        self.at += 1;
    }

    /// Replace the last history entry (the open group grows).
    fn amend(&mut self) {
        self.history[self.at] = self.text.clone();
    }

    fn commit(&mut self, kind: Group, close: bool) {
        if self.group == Some(kind) {
            self.amend();
        } else {
            self.record();
        }
        self.group = if close { None } else { Some(kind) };
    }

    fn replace_selection(&mut self, with: &str) {
        let (a, b) = self.selection();
        self.text.replace_range(a..b, with);
        self.caret = a + with.len();
        self.anchor = self.caret;
    }

    /// Typed text. Grouped by word.
    pub fn insert(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let had_sel = self.has_selection();
        self.replace_selection(s);
        let boundary = s.chars().any(|c| !is_word(c));
        if had_sel && self.group != Some(Group::Typing) {
            self.record();
            self.group = if boundary { None } else { Some(Group::Typing) };
            return;
        }
        self.commit(Group::Typing, boundary);
    }

    /// Paste or any one-shot replacement: exactly one entry.
    pub fn paste(&mut self, s: &str) {
        let s = clean_paste(s);
        if s.is_empty() && !self.has_selection() {
            return;
        }
        self.replace_selection(&s);
        self.record();
        self.group = None;
    }

    /// Remove the selection as one entry. Returns the removed text.
    pub fn cut(&mut self) -> String {
        if !self.has_selection() {
            return String::new();
        }
        let out = self.selected_text().to_owned();
        self.replace_selection("");
        self.record();
        self.group = None;
        out
    }

    /// Replace the whole text as a single entry (pin / unpin / keyword).
    pub fn push_entry(&mut self, text: &str) {
        text.clone_into(&mut self.text);
        self.caret = self.text.len();
        self.anchor = self.caret;
        self.record();
        self.group = None;
    }

    /// Replace the first `n` bytes with `s` as one entry; the caret keeps its place in the
    /// text that stays.
    pub fn replace_front(&mut self, n: usize, s: &str) {
        let n = self.floor(n);
        self.text.replace_range(..n, s);
        let shift = |p: usize| if p >= n { p - n + s.len() } else { s.len() };
        self.caret = shift(self.caret);
        self.anchor = shift(self.anchor);
        self.record();
        self.group = None;
    }

    fn prev(&self, i: usize) -> usize {
        self.text[..i]
            .char_indices()
            .next_back()
            .map_or(0, |(p, _)| p)
    }
    fn next(&self, i: usize) -> usize {
        self.text[i..]
            .chars()
            .next()
            .map_or(self.text.len(), |c| i + c.len_utf8())
    }
    fn word_left(&self, i: usize) -> usize {
        let mut p = i;
        while p > 0 {
            let q = self.prev(p);
            if self.text[q..p].chars().all(char::is_whitespace) {
                p = q;
            } else {
                break;
            }
        }
        if p == 0 {
            return 0;
        }
        let first = self.text[self.prev(p)..p].chars().next().unwrap_or(' ');
        let class = is_word(first);
        while p > 0 {
            let q = self.prev(p);
            let c = self.text[q..p].chars().next().unwrap_or(' ');
            if c.is_whitespace() || is_word(c) != class {
                break;
            }
            p = q;
        }
        p
    }
    fn word_right(&self, i: usize) -> usize {
        let mut p = i;
        let len = self.text.len();
        while p < len {
            let q = self.next(p);
            if self.text[p..q].chars().all(char::is_whitespace) {
                p = q;
            } else {
                break;
            }
        }
        if p >= len {
            return len;
        }
        let class = is_word(self.text[p..].chars().next().unwrap_or(' '));
        while p < len {
            let q = self.next(p);
            let c = self.text[p..q].chars().next().unwrap_or(' ');
            if c.is_whitespace() || is_word(c) != class {
                break;
            }
            p = q;
        }
        p
    }

    fn move_to(&mut self, to: usize, select: bool) {
        self.caret = to;
        if !select {
            self.anchor = to;
        }
        self.group = None;
    }

    /// Apply a command. Returns true when the text changed.
    pub fn apply(&mut self, e: Edit) -> bool {
        let before = self.text.len();
        let was = self.text.clone();
        match e {
            Edit::Backspace => {
                if self.has_selection() {
                    self.replace_selection("");
                    self.record();
                    self.group = None;
                } else if self.caret > 0 {
                    let p = self.prev(self.caret);
                    self.text.replace_range(p..self.caret, "");
                    self.caret = p;
                    self.anchor = p;
                    self.commit(Group::Deleting, false);
                }
            }
            Edit::Delete => {
                if self.has_selection() {
                    self.replace_selection("");
                    self.record();
                    self.group = None;
                } else if self.caret < self.text.len() {
                    let n = self.next(self.caret);
                    self.text.replace_range(self.caret..n, "");
                    self.commit(Group::Deleting, false);
                }
            }
            Edit::BackspaceWord => {
                if self.has_selection() {
                    self.replace_selection("");
                } else if self.caret > 0 {
                    let p = self.word_left(self.caret);
                    self.text.replace_range(p..self.caret, "");
                    self.caret = p;
                    self.anchor = p;
                } else {
                    return false;
                }
                self.record();
                self.group = None;
            }
            Edit::Left { select, word } => {
                let to = if !select && self.has_selection() && !word {
                    self.selection().0
                } else if word {
                    self.word_left(self.caret)
                } else {
                    self.prev(self.caret)
                };
                self.move_to(to, select);
            }
            Edit::Right { select, word } => {
                let to = if !select && self.has_selection() && !word {
                    self.selection().1
                } else if word {
                    self.word_right(self.caret)
                } else {
                    self.next(self.caret)
                };
                self.move_to(to, select);
            }
            Edit::Home { select } => self.move_to(0, select),
            Edit::End { select } => self.move_to(self.text.len(), select),
            Edit::SelectAll => self.select_all(),
            Edit::Undo => {
                if self.at > 0 {
                    self.at -= 1;
                    self.load();
                }
            }
            Edit::Redo => {
                if self.at + 1 < self.history.len() {
                    self.at += 1;
                    self.load();
                }
            }
        }
        let _ = before;
        self.text != was
    }

    fn load(&mut self) {
        self.text = self.history[self.at].clone();
        self.caret = self.text.len();
        self.anchor = self.caret;
        self.group = None;
    }
}

/// Line breaks and tabs in pasted text become spaces.
pub fn clean_paste(s: &str) -> String {
    s.chars()
        .filter(|c| *c != '\r')
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Word,
    Space,
    Punct,
}

fn char_class(c: char) -> CharClass {
    if is_word(c) {
        CharClass::Word
    } else if c.is_whitespace() {
        CharClass::Space
    } else {
        CharClass::Punct
    }
}

/// Byte bounds `(lo, hi)` of the word, punctuation run, or whitespace run at `byte_offset`.
/// Always returns valid char boundaries in `0..=text.len()`.
pub fn word_bounds(text: &str, byte_offset: usize) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    let mut i = byte_offset.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    if i == text.len() {
        i = text.char_indices().next_back().map_or(0, |(p, _)| p);
    }
    let Some(ch) = text[i..].chars().next() else {
        return (0, 0);
    };
    let cls = char_class(ch);
    let mut lo = i;
    for (p, c) in text[..i].char_indices().rev() {
        if char_class(c) != cls {
            break;
        }
        lo = p;
    }
    let mut hi = i + ch.len_utf8();
    for c in text[hi..].chars() {
        if char_class(c) != cls {
            break;
        }
        hi += c.len_utf8();
    }
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(m: &mut TextModel, s: &str) {
        for c in s.chars() {
            m.insert(&c.to_string());
        }
    }

    #[test]
    fn typing_groups_by_word() {
        let mut m = TextModel::default();
        typed(&mut m, "hello world");
        assert_eq!(m.text(), "hello world");
        m.apply(Edit::Undo);
        assert_eq!(m.text(), "hello ");
        m.apply(Edit::Undo);
        assert_eq!(m.text(), "");
        m.apply(Edit::Redo);
        assert_eq!(m.text(), "hello ");
    }

    #[test]
    fn caret_jump_starts_a_group() {
        let mut m = TextModel::default();
        typed(&mut m, "ab");
        m.apply(Edit::Home { select: false });
        typed(&mut m, "x");
        assert_eq!(m.text(), "xab");
        m.apply(Edit::Undo);
        assert_eq!(m.text(), "ab");
    }

    #[test]
    fn paste_cut_delete_selection_are_single_entries() {
        let mut m = TextModel::default();
        m.paste("one\ntwo");
        assert_eq!(m.text(), "one two");
        m.select_all();
        assert_eq!(m.cut(), "one two");
        assert_eq!(m.text(), "");
        m.apply(Edit::Undo);
        assert_eq!(m.text(), "one two");
        m.apply(Edit::Undo);
        assert_eq!(m.text(), "");
    }

    #[test]
    fn backspace_run_is_one_entry() {
        let mut m = TextModel::default();
        m.paste("abcd");
        m.apply(Edit::Backspace);
        m.apply(Edit::Backspace);
        assert_eq!(m.text(), "ab");
        m.apply(Edit::Undo);
        assert_eq!(m.text(), "abcd");
    }

    #[test]
    fn russian_text_edits_on_char_boundaries() {
        let mut m = TextModel::default();
        typed(&mut m, "привет мир");
        m.apply(Edit::Backspace);
        assert_eq!(m.text(), "привет ми");
        m.apply(Edit::BackspaceWord);
        assert_eq!(m.text(), "привет ");
        m.apply(Edit::Left {
            select: false,
            word: true,
        });
        assert_eq!(m.caret(), 0);
        m.apply(Edit::Right {
            select: true,
            word: false,
        });
        assert_eq!(m.selected_text(), "п");
        m.apply(Edit::Delete);
        assert_eq!(m.text(), "ривет ");
    }

    #[test]
    fn word_moves_and_selection() {
        let mut m = TextModel::new("foo bar  baz");
        m.apply(Edit::Left {
            select: true,
            word: true,
        });
        assert_eq!(m.selected_text(), "baz");
        m.apply(Edit::Left {
            select: false,
            word: true,
        });
        assert_eq!(m.caret(), 4);
        m.apply(Edit::Right {
            select: false,
            word: true,
        });
        assert_eq!(m.caret(), 7);
        m.apply(Edit::SelectAll);
        assert_eq!(m.selected_text(), "foo bar  baz");
    }

    #[test]
    fn push_entry_and_insert_front() {
        let mut m = TextModel::default();
        typed(&mut m, "x");
        m.push_entry("abc");
        m.replace_front(0, "kw ");
        m.replace_front(3, "zz ");
        assert_eq!(m.text(), "zz abc");
        m.apply(Edit::Undo);
        assert_eq!(m.text(), "kw abc");
        m.apply(Edit::Undo);
        assert_eq!(m.text(), "abc");
        m.apply(Edit::Undo);
        assert_eq!(m.text(), "x");
    }

    #[test]
    fn word_bounds_en_ru_punct_and_boundaries() {
        let s = "hello_world  привет, мир!";
        let slice = |off| {
            let (lo, hi) = word_bounds(s, off);
            &s[lo..hi]
        };
        assert_eq!(word_bounds("", 0), (0, 0));
        assert_eq!(slice(0), "hello_world");
        assert_eq!(slice(5), "hello_world");
        assert_eq!(slice(11), "  ");
        let ru_start = s.find("привет").unwrap();
        assert_eq!(slice(ru_start), "привет");
        // mid-char byte offset floors to char boundary
        assert_eq!(slice(ru_start + 1), "привет");
        let comma = s.find(',').unwrap();
        assert_eq!(slice(comma), ",");
        let end = s.len();
        assert_eq!(slice(end), "!");
        let punct = "foo---bar";
        let (lo, hi) = word_bounds(punct, 4);
        assert_eq!(&punct[lo..hi], "---");
    }
}

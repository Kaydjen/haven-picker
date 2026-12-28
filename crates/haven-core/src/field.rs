//! The text fields of the launcher: the menu field (its text survives closing), its phases
//! (wheel or field), the pinned fields and what is saved between runs.

use std::collections::BTreeMap;

use haven_api::{
    CursorCmd, FieldId, FieldPlace, FieldView, FieldsSnapshot, Key, KeyCode, KeyEvent, KeyName,
    LogLevel, MouseHookCmd, SameHotkey,
    PinnedCmd, PinnedEvent, PinnedField, PinnedView, Point, RequestId, Stamp, TextView, ToastKind,
};

use crate::menu::{CloseReason, Kind};
use crate::msg::{ClipboardDone, Effect};
use crate::search::Owner;
use crate::state::{MenuMode, State, TimerKind};
use crate::text::{Edit, TextModel, clean_paste};

/// Vertical step between the windows of fields pinned one after another.
const PIN_STEP: f32 = 28.0;

#[derive(Debug)]
pub(crate) struct Pinned {
    pub id: FieldId,
    pub model: TextModel,
    pub pos: Point,
    pub monitor: String,
}

#[derive(Debug, Default)]
pub(crate) struct Fields {
    /// The menu field: survives closing, never cleared by it.
    pub menu: TextModel,
    pub pinned: Vec<Pinned>,
    pub next_id: u64,
    /// The pinned field that has the keyboard.
    pub focus: Option<FieldId>,
    /// The result list is drawn above the field.
    pub list_above: bool,
    pub pending_paste: BTreeMap<RequestId, Owner>,
    /// What was last handed out for saving.
    pub saved: FieldsSnapshot,
}

impl Fields {
    fn snapshot(&self) -> FieldsSnapshot {
        FieldsSnapshot {
            menu_text: self.menu.text().to_owned(),
            pinned: self
                .pinned
                .iter()
                .map(|p| PinnedField {
                    id: p.id,
                    text: p.model.text().to_owned(),
                    pos: p.pos,
                    monitor: p.monitor.clone(),
                })
                .collect(),
            next_id: self.next_id,
        }
    }
}

fn text_view(m: &TextModel) -> TextView {
    TextView {
        text: m.text().to_owned(),
        caret: m.caret(),
        anchor: m.anchor(),
    }
}

/// The edit a key stands for, when it is a plain text edit.
fn edit_for(c: &KeyCode) -> Option<Edit> {
    if c.mods.alt || c.mods.win {
        return None;
    }
    let (ctrl, shift) = (c.mods.ctrl, c.mods.shift);
    Some(match c.name {
        KeyName::Backspace if ctrl => Edit::BackspaceWord,
        KeyName::Backspace => Edit::Backspace,
        KeyName::Delete => Edit::Delete,
        KeyName::Left => Edit::Left {
            select: shift,
            word: ctrl,
        },
        KeyName::Right => Edit::Right {
            select: shift,
            word: ctrl,
        },
        KeyName::Home => Edit::Home { select: shift },
        KeyName::End => Edit::End { select: shift },
        KeyName::Letter('a') if ctrl => Edit::SelectAll,
        KeyName::Letter('z') if ctrl && shift => Edit::Redo,
        KeyName::Letter('z') if ctrl => Edit::Undo,
        KeyName::Letter('y') if ctrl => Edit::Redo,
        _ => return None,
    })
}

/// A key the field handles (used to decide that the wheel phase gives way to the field).
fn is_field_key(c: &KeyCode) -> bool {
    if c.mods.alt || c.mods.win {
        return false;
    }
    if edit_for(c).is_some() {
        return true;
    }
    c.mods.ctrl && matches!(c.name, KeyName::Letter('c' | 'x' | 'v' | 'p'))
}

impl State {
    // ---- access ----

    pub(crate) fn model(&self, o: Owner) -> Option<&TextModel> {
        match o {
            Owner::Menu => Some(&self.fields.menu),
            Owner::Pinned(id) => self
                .fields
                .pinned
                .iter()
                .find(|p| p.id == id)
                .map(|p| &p.model),
        }
    }

    pub(crate) fn model_mut(&mut self, o: Owner) -> Option<&mut TextModel> {
        match o {
            Owner::Menu => Some(&mut self.fields.menu),
            Owner::Pinned(id) => self
                .fields
                .pinned
                .iter_mut()
                .find(|p| p.id == id)
                .map(|p| &mut p.model),
        }
    }

    pub(crate) fn field_text(&self, o: Owner) -> String {
        self.model(o)
            .map(|m| m.text().to_owned())
            .unwrap_or_default()
    }

    /// The text of the menu field (kept between openings).
    pub fn menu_text(&self) -> &str {
        self.fields.menu.text()
    }

    /// Texts of the pinned fields with their ids.
    pub fn pinned_texts(&self) -> Vec<(FieldId, String)> {
        self.fields
            .pinned
            .iter()
            .map(|p| (p.id, p.model.text().to_owned()))
            .collect()
    }

    /// The menu field is shown (wheel phase with saved text, or field phase).
    pub fn field_shown(&self) -> bool {
        self.m.mode != MenuMode::Closed && self.m.mode != MenuMode::Hold && self.field_visible()
    }

    fn field_visible(&self) -> bool {
        self.m.field_shown || self.m.mode == MenuMode::Search
    }

    /// The field has the keyboard (field phase).
    pub fn in_field_phase(&self) -> bool {
        self.m.mode == MenuMode::Search
    }

    /// Where the wheel's virtual pointer sits and the field's anchor.
    pub(crate) fn field_anchor(&self) -> Point {
        match self.m.kind {
            Kind::Direct => self.m.field_at,
            Kind::Wheel => self.m.levels.last().map_or(self.m.p, |l| l.centre),
        }
    }

    // ---- phases ----

    /// The wheel phase starts: the field is shown (selected) when text was saved.
    pub(crate) fn init_field(&mut self) {
        if self.m.kind == Kind::Wheel
            && self.m.typing_ok
            && !self.m.blind
            && !self.fields.menu.is_empty()
        {
            self.m.field_shown = true;
            self.m.field_below = true;
            self.fields.menu.select_all();
        }
    }

    /// Wheel phase to field phase: the wheel fades, the cursor is shown, the search starts.
    pub(crate) fn enter_field_phase(&mut self) {
        if self.m.mode == MenuMode::Search {
            return;
        }
        self.m.mode = MenuMode::Search;
        self.m.field_focused = true;
        self.m.field_shown = true;
        self.m.hot = None;
        self.m.latch = false;
        self.show_cursor(true);
        self.start_search(Owner::Menu);
    }

    /// Field phase to wheel phase (bare Ctrl, or the text was erased): the cursor is hidden, the
    /// wheel is where it was and the virtual pointer is back at its centre.
    pub(crate) fn back_to_wheel_phase(&mut self) {
        if self.m.kind == Kind::Direct || self.m.mode != MenuMode::Search {
            return;
        }
        self.search_reset();
        self.m.mode = MenuMode::Sticky;
        self.m.field_shown = !self.fields.menu.is_empty();
        // Erased to empty: the next typing brings the field over the wheel's place.
        self.m.field_below &= self.m.field_shown;
        self.m.forced_scope = None;
        self.show_cursor(false);
        if let Some(rest) = self.m.levels.last().map(|l| l.centre + l.rest) {
            self.m.p = rest;
        }
        self.m.hot = None;
        self.m.latch = false;
        self.m.astray = false;
        self.m.settle_until = self.now.plus_ms(u64::from(self.config.tuning.settle_ms));
    }

    fn show_cursor(&mut self, show: bool) {
        if self.m.cursor_shown != show {
            self.m.cursor_shown = show;
            self.emit(Effect::Cursor(if show {
                CursorCmd::Show
            } else {
                CursorCmd::Hide
            }));
        }
    }

    /// Bare Ctrl.
    pub(crate) fn ctrl_tap(&mut self) {
        match self.m.mode {
            // Where the player takes the click, Ctrl opens an empty field too.
            MenuMode::Sticky if self.m.field_shown || self.player_shown() => {
                self.enter_field_phase();
            }
            MenuMode::Search => self.back_to_wheel_phase(),
            _ => {}
        }
    }

    /// A left click while the menu is open and the mouse hook is armed.
    pub(crate) fn on_mouse_click(&mut self) {
        if self.click_player() {
            return;
        }
        if self.m.mode == MenuMode::Sticky && self.m.typing_ok && self.m.field_shown {
            self.enter_field_phase();
        }
    }

    /// An outside click observed while the search field has focus.
    pub(crate) fn on_outside_click(&mut self, at: Stamp) {
        if self.m.mode == MenuMode::Search && self.m.field_focused {
            self.blur_or_close(at, CloseReason::OutsideClick);
        }
    }

    /// Blurs the search field when the active plugin keeps open on blur, or closes the menu.
    pub(crate) fn blur_or_close(&mut self, at: Stamp, reason: CloseReason) {
        if self.should_keep_open_on_blur() {
            self.log(
                LogLevel::Debug,
                "menu",
                format!("field left open, unfocused: {reason}"),
            );
            self.m.field_focused = false;
            self.m.last_input = at;
            self.cancel_timer(&TimerKind::MaxOpen);
            self.disarm_input();
        } else {
            self.cancel_menu(reason);
        }
    }

    /// Restores focus to a blurred search field.
    pub(crate) fn focus_field(&mut self, at: Stamp) {
        if self.m.mode == MenuMode::Search && !self.m.field_focused {
            self.m.field_focused = true;
            self.m.last_input = at;
            // The window in front now is the new target of keys and text.
            if let Some(fg) = self.context.foreground.clone() {
                self.m.fg = fg;
            }
            self.m.switch_keys = false;
            self.set_timer(TimerKind::MaxOpen, self.config.tuning.max_open_ms);
        }
    }

    // ---- keys ----

    /// Keys in the wheel phase.
    pub(crate) fn wheel_phase_key(&mut self, ev: &KeyEvent) {
        let (key, at) = (&ev.key, ev.at);
        match key {
            Key::CtrlTap => self.ctrl_tap(),
            Key::WinTap => {}
            // Space alone goes to the next wheel, one for each press; Shift goes back.
            Key::Text(t)
                if t == " "
                    && self.config.tuning.same_hotkey == SameHotkey::Next
                    && self.cycle.len() > 1 =>
            {
                if !ev.repeat {
                    self.switch_menu(if ev.shift { -1 } else { 1 }, at);
                }
            }
            Key::Text(_) => {
                self.enter_field_phase();
                self.field_input(Owner::Menu, key, at);
            }
            Key::Code(c) if c.mods.alt || c.mods.win => {}
            Key::Code(c) => match c.name {
                KeyName::Esc if !c.mods.is_combo() => {
                    self.cancel_menu(CloseReason::Esc);
                    self.refocus_pinned();
                }
                KeyName::Backspace if self.depth() > 0 && !c.mods.is_combo() => self.pop_level(at),
                _ => {
                    let switch = if self.m.field_shown {
                        is_field_key(c)
                    } else {
                        c.mods.ctrl
                            && match c.name {
                                KeyName::Letter('v') => true,
                                KeyName::Letter('z') => self.fields.menu.can_undo(),
                                _ => false,
                            }
                    };
                    if switch {
                        self.enter_field_phase();
                        self.field_input(Owner::Menu, key, at);
                    }
                }
            },
        }
    }

    /// Keys in the field phase of the menu.
    pub(crate) fn field_phase_key(&mut self, key: &Key, at: Stamp) {
        match key {
            Key::CtrlTap => self.ctrl_tap(),
            _ => self.field_input(Owner::Menu, key, at),
        }
    }

    /// One key for a field (the menu field in its field phase, or a focused pinned one).
    pub(crate) fn field_input(&mut self, owner: Owner, key: &Key, _at: Stamp) {
        match key {
            Key::Text(t) => {
                let t = clean_paste(t);
                self.edit_field(owner, false, |m| {
                    m.insert(&t);
                    !t.is_empty()
                });
            }
            Key::Code(c) => self.field_code(owner, c),
            Key::CtrlTap | Key::WinTap => {}
        }
    }

    fn field_code(&mut self, owner: Owner, c: &KeyCode) {
        if c.mods.alt || c.mods.win {
            return;
        }
        let ctrl = c.mods.ctrl;
        let plain = !ctrl && !c.mods.shift;
        match c.name {
            KeyName::Esc if plain => match owner {
                Owner::Menu => {
                    self.cancel_menu(CloseReason::Esc);
                    self.refocus_pinned();
                }
                Owner::Pinned(id) => {
                    if self.fields.focus == Some(id) {
                        self.fields.focus = None;
                    }
                    self.search_reset();
                    self.emit(Effect::Pinned(PinnedCmd::ReturnFocus));
                }
            },
            KeyName::Up if plain => self.search_move(true),
            KeyName::Down if plain => self.search_move(false),
            KeyName::Tab if plain => self.search_tab(),
            KeyName::Enter => self.search_enter(Self::row_action_of(c)),
            KeyName::Letter('c') if ctrl => {
                if let Some(m) = self.model(owner) {
                    if m.has_selection() {
                        let text = m.selected_text().to_owned();
                        self.emit(Effect::WriteClipboard(text));
                    } else if let Some(text) = self
                        .search
                        .as_ref()
                        .filter(|s| s.owner == owner && s.fresh)
                        .and_then(|s| s.rows.get(s.selected))
                        .and_then(|r| r.copy_text.clone())
                    {
                        self.emit(Effect::WriteClipboard(text));
                    }
                }
            }
            KeyName::Letter('x') if ctrl => {
                let mut cut = String::new();
                self.edit_field(owner, true, |m| {
                    cut = m.cut();
                    !cut.is_empty()
                });
                if !cut.is_empty() {
                    self.emit(Effect::WriteClipboard(cut));
                }
            }
            KeyName::Letter('v') if ctrl => {
                let req = self.new_req();
                self.fields.pending_paste.insert(req, owner);
                self.emit(Effect::ReadClipboard(req));
            }
            KeyName::Letter('p') if ctrl => {
                if owner == Owner::Menu {
                    self.pin_menu_field();
                }
            }
            _ => {
                if let Some(e) = edit_for(c) {
                    let erase = matches!(e, Edit::Backspace | Edit::Delete | Edit::BackspaceWord);
                    self.edit_field(owner, erase, |m| m.apply(e));
                }
            }
        }
    }

    /// Runs an edit on a field. `erase_key` marks the keys whose emptying result hides the menu
    /// field.
    fn edit_field(
        &mut self,
        owner: Owner,
        erase_key: bool,
        f: impl FnOnce(&mut TextModel) -> bool,
    ) {
        let Some(m) = self.model_mut(owner) else {
            return;
        };
        let was_empty = m.is_empty();
        let changed = f(m);
        let erased = erase_key && !was_empty && m.is_empty();
        if changed {
            self.text_changed(owner, erased);
        }
    }

    /// The text of a field changed.
    fn text_changed(&mut self, owner: Owner, erased: bool) {
        match owner {
            Owner::Menu => {
                if erased && self.m.kind == Kind::Wheel {
                    self.back_to_wheel_phase();
                } else {
                    self.search_text_changed();
                }
            }
            Owner::Pinned(id) => {
                if self.fields.focus == Some(id) {
                    if self.search.as_ref().is_some_and(|s| s.owner == owner) {
                        self.search_text_changed();
                    } else {
                        self.start_search(owner);
                    }
                }
            }
        }
    }

    /// The clipboard answer to a Ctrl+V.
    pub(crate) fn on_clipboard(&mut self, c: ClipboardDone) {
        let Some(owner) = self.fields.pending_paste.remove(&c.request) else {
            return;
        };
        let live = match owner {
            Owner::Menu => self.m.mode == MenuMode::Search,
            Owner::Pinned(id) => self.m.mode == MenuMode::Closed && self.fields.focus == Some(id),
        };
        if !live {
            return;
        }
        match c.result {
            Ok(Some(text)) => {
                let text = clean_paste(&text);
                self.edit_field(owner, false, |m| {
                    let before = m.text().to_owned();
                    m.paste(&text);
                    m.text() != before
                });
            }
            Ok(None) => {}
            Err(e) => self.toast(
                "clipboard",
                ToastKind::Warning,
                format!("cannot read the clipboard: {e}"),
            ),
        }
    }

    // ---- pinning ----

    /// Ctrl+P or the pin button: the menu field text moves into a new pinned field.
    pub(crate) fn pin_menu_field(&mut self) {
        if self.fields.menu.is_empty() || self.m.mode == MenuMode::Closed {
            return;
        }
        let text = self.fields.menu.text().to_owned();
        let id = FieldId(self.fields.next_id);
        self.fields.next_id += 1;
        let pos = self.m.field_pos.unwrap_or_else(|| {
            let at = self.field_anchor();
            let n = self.fields.pinned.len() as f32;
            Point::new(at.x, at.y + PIN_STEP * n)
        });
        let monitor = self
            .m
            .monitor
            .as_ref()
            .map(|m| m.id.0.to_string())
            .unwrap_or_default();
        self.fields.pinned.push(Pinned {
            id,
            model: TextModel::new(&text),
            pos,
            monitor: monitor.clone(),
        });
        self.emit(Effect::Pinned(PinnedCmd::Create { id, pos, monitor }));
        self.fields.menu.push_entry("");
        self.text_changed(Owner::Menu, true);
        // The pinned field takes over: the menu closes (mock-up, his scenario 2: the next hotkey
        // opens a new, empty menu).
        self.cancel_menu(CloseReason::Pinned);
    }

    /// The unpin button of a pinned field: it closes and its text goes to the menu field as one
    /// history entry.
    pub(crate) fn unpin(&mut self, id: FieldId) {
        let Some(i) = self.fields.pinned.iter().position(|p| p.id == id) else {
            return;
        };
        let p = self.fields.pinned.remove(i);
        self.emit(Effect::Pinned(PinnedCmd::Destroy { id }));
        if self.fields.focus == Some(id) {
            self.fields.focus = None;
            if self.search.as_ref().map(|s| s.owner) == Some(Owner::Pinned(id)) {
                self.search_reset();
            }
        }
        if p.model.is_empty() {
            return;
        }
        self.fields.menu.push_entry(p.model.text());
        match self.m.mode {
            MenuMode::Sticky => self.m.field_shown = true,
            MenuMode::Search => self.search_text_changed(),
            _ => {}
        }
    }

    // ---- events of the windows ----

    pub(crate) fn on_pinned(&mut self, id: FieldId, event: PinnedEvent, at: Stamp) {
        if !self.fields.pinned.iter().any(|p| p.id == id) {
            return;
        }
        match event {
            PinnedEvent::Unpin => self.unpin(id),
            PinnedEvent::Moved { pos, monitor } => {
                if let Some(p) = self.fields.pinned.iter_mut().find(|p| p.id == id) {
                    p.pos = pos;
                    p.monitor = monitor;
                }
            }
            PinnedEvent::Select { anchor, caret } => {
                if let Some(m) = self.model_mut(Owner::Pinned(id)) {
                    m.set_selection(anchor, caret);
                }
            }
            PinnedEvent::Focus(true) => {
                self.fields.focus = Some(id);
                if self.m.mode == MenuMode::Closed {
                    self.start_pinned_search();
                }
            }
            PinnedEvent::Focus(false) => {
                if self.fields.focus == Some(id) {
                    self.fields.focus = None;
                    if self.search.as_ref().map(|s| s.owner) == Some(Owner::Pinned(id)) {
                        self.search_reset();
                    }
                }
            }
            PinnedEvent::Key(key) => {
                // While the wheel is open its hook has the keys; the pinned field gets nothing.
                if self.m.mode != MenuMode::Closed {
                    return;
                }
                if self.fields.focus != Some(id) {
                    self.fields.focus = Some(id);
                    self.start_pinned_search();
                }
                self.field_input(Owner::Pinned(id), &key, at);
            }
        }
    }

    /// Starts the search of the focused pinned field when it has text.
    pub(crate) fn start_pinned_search(&mut self) {
        if let Some(id) = self.fields.focus
            && self.model(Owner::Pinned(id)).is_some_and(|m| !m.is_empty())
        {
            self.start_search(Owner::Pinned(id));
        }
    }

    /// After the menu closed by Esc or the hotkey: the pinned field that had the keyboard gets
    /// it back.
    pub(crate) fn refocus_pinned(&mut self) {
        if let Some(id) = self.fields.focus {
            self.emit(Effect::Pinned(PinnedCmd::Focus { id }));
        }
    }

    // ---- saved data ----

    /// Puts the saved data back (once, at start).
    pub(crate) fn restore_fields(&mut self, snap: haven_api::FieldsSnapshot) {
        for p in std::mem::take(&mut self.fields.pinned) {
            self.emit(Effect::Pinned(PinnedCmd::Destroy { id: p.id }));
        }
        self.fields.menu = TextModel::new(&snap.menu_text);
        let mut next = snap.next_id;
        for p in &snap.pinned {
            next = next.max(p.id.0 + 1);
            self.fields.pinned.push(Pinned {
                id: p.id,
                model: TextModel::new(&p.text),
                pos: p.pos,
                monitor: p.monitor.clone(),
            });
            self.emit(Effect::Pinned(PinnedCmd::Create {
                id: p.id,
                pos: p.pos,
                monitor: p.monitor.clone(),
            }));
        }
        self.fields.next_id = next;
        self.fields.saved = self.fields.snapshot();
    }

    /// Hands out the data to keep when it changed.
    pub(crate) fn sync_fields(&mut self) {
        let snap = self.fields.snapshot();
        if snap != self.fields.saved {
            self.fields.saved = snap.clone();
            self.emit(Effect::SaveFields(snap));
        }
    }

    // ---- views ----

    pub(crate) fn field_view(&self) -> Option<FieldView> {
        if !self.field_visible() || self.m.mode == MenuMode::Closed {
            return None;
        }
        let place = match (self.m.kind, self.m.mode) {
            (Kind::Direct, _) => match self.config.search.direct_position {
                haven_api::config::DirectPosition::Top => FieldPlace::TopThird,
                haven_api::config::DirectPosition::Centre => FieldPlace::Centre,
            },
            (Kind::Wheel, MenuMode::Search) if !self.m.field_below => FieldPlace::OverWheel,
            (Kind::Wheel, _) => FieldPlace::BelowWheel,
        };
        Some(FieldView {
            text: text_view(&self.fields.menu),
            active: self.m.mode == MenuMode::Search && self.m.field_focused,
            blurred: self.m.mode == MenuMode::Search && !self.m.field_focused,
            place,
            can_pin: !self.fields.menu.is_empty(),
        })
    }

    pub(crate) fn pinned_views(&self) -> Vec<PinnedView> {
        self.fields
            .pinned
            .iter()
            .map(|p| PinnedView {
                id: p.id,
                text: text_view(&p.model),
                pos: p.pos,
                focused: self.fields.focus == Some(p.id),
            })
            .collect()
    }

    /// Mouse hook and cursor follow the phase.
    pub(crate) fn sync_mouse(&mut self) {
        // The side buttons are taken only while they have somewhere to go.
        let side = self.config.tuning.side_buttons
            && self.cycle.len() > 1
            && self.m.typing_ok
            && self.m.mode == MenuMode::Sticky
            && self.m.kind == Kind::Wheel;
        // In a tapped wheel with an open semicircle the right button goes back, so the mouse is
        // taken whole there too.
        let back = self.m.typing_ok
            && self.m.mode == MenuMode::Sticky
            && self.m.kind == Kind::Wheel
            && self.band_open();
        // With the pointer in the hole of a shown player (or the button held on it, or not back
        // from a turn yet), the mouse is the player's.
        let want = if back || self.player_shown() && (self.m.press.is_some() || self.on_record())
        {
            MouseHookCmd::Hub {
                armed: self.m.typing_ok,
                side,
            }
        } else if self.m.typing_ok {
            match self.m.mode {
                MenuMode::Sticky if self.m.kind == Kind::Wheel => MouseHookCmd::Arm { side },
                MenuMode::Search if self.m.field_focused => MouseHookCmd::ObserveOutside,
                _ => MouseHookCmd::Disarm,
            }
        } else {
            MouseHookCmd::Disarm
        };
        if want != self.m.mouse {
            self.m.mouse = want;
            self.emit(Effect::MouseHook(want));
        }
    }
}

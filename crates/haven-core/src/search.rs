//! Search session (design 6.5): one list from the plugins, grouped by plugin in a fixed order,
//! debounced, with stale answers dropped. The text comes from a field (the menu field or a
//! pinned one); the keyword of a plugin stays in the text and only scopes the search.

use haven_api::{
    FieldId, KeyCode, PinnedCmd, PluginId, RowAction, SearchId, SearchRow, SearchView, Stamp,
    ToastKind,
};

use crate::menu::CloseReason;
use crate::msg::{Effect, PluginSearchItem};
use crate::state::{MenuMode, State, TimerKind};

/// Pause after the last keystroke before the plugins are asked.
pub const DEBOUNCE_MS: u32 = 30;
/// Rows appear after the first answer or this long, whichever comes first.
pub const ROWS_AFTER_MS: u32 = 50;
/// Enter before the first result waits this long for the first row.
pub const ENTER_WAIT_MS: u32 = 300;
/// Rows kept per plugin.
pub const PLUGIN_ROW_CAP: usize = 20;

/// Whose text drives the search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    Menu,
    Pinned(FieldId),
}

#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub plugin: PluginId,
    /// Index inside the answer of that plugin (for `Activate`).
    pub item: usize,
    pub search: SearchId,
    pub item_view: SearchRow,
    pub copy_text: Option<String>,
    pub fill_text: Option<String>,
}

impl Row {
    /// Takes the new version of this row; its place, selection and `item` stay.
    fn replace(&mut self, mut new: PluginSearchItem) {
        let old = &self.item_view;
        new.row.dim = old.dim;
        // A row that had a second line because it was loading keeps one, empty if need be, so
        // that its title does not move.
        if !new.row.loading && (old.loading || old.subtitle.as_deref() == Some("")) {
            new.row.subtitle.get_or_insert_default();
        }
        self.item_view = new.row;
        self.copy_text = new.copy_text;
        self.fill_text = new.fill_text;
    }

    /// The rest of a loading row will not come: its fallback text shows.
    fn settle(&mut self) {
        if std::mem::take(&mut self.item_view.loading) {
            self.item_view.subtitle.get_or_insert_default();
        }
    }
}

#[derive(Debug)]
pub(crate) struct SearchSession {
    pub owner: Owner,
    /// What the plugins are asked: the text without the keyword prefix.
    pub query: String,
    pub scope: Option<PluginId>,
    pub rows: Vec<Row>,
    pub selected: usize,
    /// Index of the first visible row.
    pub first: usize,
    /// The newest search; answers carrying another id are stale.
    pub current: Option<SearchId>,
    /// The rows on screen belong to `current` (its first answer came, or 50 ms passed).
    pub fresh: bool,
    pub pending: Vec<PluginId>,
    /// Plugins that were not running yet when `current` was asked; each gets it once it is ready.
    waiting: Vec<PluginId>,
    /// Enter was pressed before the first row; the variant waits with it.
    pub enter_pending: Option<RowAction>,
}

impl SearchSession {
    fn new(owner: Owner) -> Self {
        Self {
            owner,
            query: String::new(),
            scope: None,
            rows: Vec::new(),
            selected: 0,
            first: 0,
            current: None,
            fresh: true,
            pending: Vec::new(),
            waiting: Vec::new(),
            enter_pending: None,
        }
    }

    /// Ends the loading of `plugin`'s rows, of one search or of all of them.
    fn settle(&mut self, plugin: &PluginId, search: Option<SearchId>) {
        for r in &mut self.rows {
            if &r.plugin == plugin && search.is_none_or(|s| r.search == s) {
                r.settle();
            }
        }
    }

    pub fn view(&self, max_rows: usize) -> SearchView {
        SearchView {
            query: self.query.clone(),
            scope: self.scope.as_ref().map(ToString::to_string),
            rows: self.rows.iter().map(|r| r.item_view.clone()).collect(),
            selected: if self.rows.is_empty() {
                None
            } else {
                Some(self.selected)
            },
            first: self.first,
            max_rows,
            pinned: match self.owner {
                Owner::Menu => None,
                Owner::Pinned(id) => Some(id),
            },
        }
    }

    /// Keeps the selected row inside the visible window.
    fn reveal(&mut self, max_rows: usize) {
        let max_rows = max_rows.max(1);
        if self.selected < self.first {
            self.first = self.selected;
        } else if self.selected >= self.first + max_rows {
            self.first = self.selected + 1 - max_rows;
        }
        self.clamp_first(max_rows);
    }

    fn clamp_first(&mut self, max_rows: usize) {
        let last = self.rows.len().saturating_sub(max_rows.max(1));
        self.first = self.first.min(last);
    }
}

impl State {
    pub(crate) fn max_rows(&self) -> usize {
        (self.config.search.max_rows as usize).max(1)
    }

    /// Starts a search session for the field `owner` and asks for its current text.
    pub(crate) fn start_search(&mut self, owner: Owner) {
        self.search_reset();
        self.search = Some(SearchSession::new(owner));
        self.search_text_changed();
    }

    /// Leaves the search forgetting everything it started.
    pub(crate) fn search_reset(&mut self) {
        if let Some(s) = self.search.take()
            && let Some(cur) = s.current
        {
            self.cancel_search_requests(cur);
        }
        self.cancel_timers_where(|k| {
            matches!(
                k,
                TimerKind::SearchDebounce | TimerKind::SearchRows(_) | TimerKind::EnterWait
            )
        });
    }

    /// The keyword prefix of the text: the plugin and the byte length of `kw `.
    pub(crate) fn keyword_scope(&self, text: &str) -> Option<(PluginId, usize)> {
        self.searchable_plugins().into_iter().find_map(|(id, kw)| {
            let kw = kw.filter(|k| !k.is_empty())?;
            let n = kw.len();
            let head = text.get(..n)?;
            (head.to_lowercase() == kw.to_lowercase() && text[n..].starts_with(' '))
                .then_some((id, n + 1))
        })
    }

    /// The text of the owner changed: work out scope and query and start a new search.
    pub(crate) fn search_text_changed(&mut self) {
        let Some(owner) = self.search.as_ref().map(|s| s.owner) else {
            return;
        };
        let text = self.field_text(owner);
        let (scope, query) = match self.keyword_scope(&text) {
            Some((id, n)) => (Some(id), text[n..].to_owned()),
            None => (
                match owner {
                    Owner::Menu => self.m.forced_scope.clone(),
                    Owner::Pinned(_) => None,
                },
                text,
            ),
        };
        if let Some(s) = self.search.as_mut() {
            s.scope = scope;
            s.query = query;
            s.enter_pending = None;
        }
        self.cancel_timer(&TimerKind::EnterWait);
        self.search_changed();
    }

    /// The query or scope changed: the previous search is cancelled, a new id is taken and the
    /// plugins are asked after the debounce.
    fn search_changed(&mut self) {
        let id = SearchId(self.next_search);
        self.next_search += 1;
        let prev = self.search.as_mut().and_then(|s| s.current.replace(id));
        if let Some(prev) = prev {
            self.cancel_search_requests(prev);
            self.cancel_timer(&TimerKind::SearchRows(prev));
        }
        let Some(s) = self.search.as_mut() else {
            return;
        };
        s.pending.clear();
        s.waiting.clear();
        if s.query.trim().is_empty() {
            // Empty query shows nothing (design 6.5).
            s.rows.clear();
            s.selected = 0;
            s.first = 0;
            s.fresh = true;
            self.cancel_timer(&TimerKind::SearchDebounce);
        } else {
            s.fresh = false;
            self.set_timer(TimerKind::SearchDebounce, DEBOUNCE_MS);
        }
    }

    /// The debounce elapsed: ask the plugins.
    pub(crate) fn search_issue(&mut self, _at: Stamp) {
        let Some(s) = self.search.as_ref() else {
            return;
        };
        let (Some(id), query, scope) = (s.current, s.query.clone(), s.scope.clone()) else {
            return;
        };
        let scope_str = scope.as_ref().map(ToString::to_string);
        let targets: Vec<PluginId> = match scope {
            Some(p) => vec![p],
            None => self
                .searchable_plugins()
                .into_iter()
                .map(|(p, _)| p)
                .collect(),
        };
        let mut asked = Vec::new();
        let mut waiting = Vec::new();
        for p in targets {
            if self.search_call(&p, id, &query, scope_str.clone()) {
                asked.push(p);
            } else {
                waiting.push(p);
            }
        }
        let Some(s) = self.search.as_mut() else {
            return;
        };
        s.waiting = waiting;
        if asked.is_empty() {
            s.fresh = true;
            s.rows.clear();
            s.selected = 0;
            s.first = 0;
        } else {
            s.pending = asked;
            self.set_timer(TimerKind::SearchRows(id), ROWS_AFTER_MS);
        }
    }

    /// A plugin became ready: it gets the search it was not running for.
    pub(crate) fn search_plugin_ready(&mut self, plugin: &PluginId) {
        let Some(s) = self.search.as_mut() else {
            return;
        };
        let Some(at) = s.waiting.iter().position(|p| p == plugin) else {
            return;
        };
        s.waiting.remove(at);
        let (Some(id), query, scope) = (s.current, s.query.clone(), s.scope.clone()) else {
            return;
        };
        if self.search_call(plugin, id, &query, scope.map(|p| p.to_string()))
            && let Some(s) = self.search.as_mut()
        {
            s.pending.push(plugin.clone());
        }
    }

    /// 50 ms without any answer: show the (empty) result of this search.
    pub(crate) fn search_rows_due(&mut self, id: SearchId) {
        let Some(s) = self.search.as_mut() else {
            return;
        };
        if s.current == Some(id) && !s.fresh {
            s.fresh = true;
            s.rows.clear();
            s.selected = 0;
            s.first = 0;
        }
    }

    pub(crate) fn search_enter_expired(&mut self) {
        if let Some(s) = self.search.as_mut() {
            s.enter_pending = None;
        }
    }

    /// Position of a plugin's group: `calc` and `launcher` lead unless explicitly listed in
    /// `plugin_order`, then the configured order, then the others by id.
    fn group_key(&self, plugin: &PluginId) -> (usize, String) {
        let name = plugin.to_string();
        let order = &self.config.search.plugin_order;
        let calc_lead = usize::from(!order.iter().any(|p| p == haven_api::CALC_PLUGIN));
        let launcher_lead = usize::from(!order.iter().any(|p| p == haven_api::LAUNCHER_PLUGIN));
        let lead = calc_lead + launcher_lead;
        let rank = if name == haven_api::CALC_PLUGIN && calc_lead == 1 {
            0
        } else if name == haven_api::LAUNCHER_PLUGIN && launcher_lead == 1 {
            calc_lead
        } else {
            order
                .iter()
                .position(|p| *p == name)
                .map_or(order.len() + lead + 1, |i| i + lead)
        };
        (rank, name)
    }

    /// Takes `enter_pending` once at least one row is present and no higher-priority plugin
    /// (smaller `group_key` than the current top row's plugin) is still pending.
    fn take_ready_enter(&mut self) -> Option<RowAction> {
        let (action, top_plugin, pending) = {
            let s = self.search.as_ref()?;
            let action = s.enter_pending?;
            let top = s.rows.first()?.plugin.clone();
            (action, top, s.pending.clone())
        };
        let top_key = self.group_key(&top_plugin);
        if pending.iter().any(|p| self.group_key(p) < top_key) {
            return None;
        }
        if let Some(s) = self.search.as_mut() {
            s.enter_pending = None;
            s.selected = 0;
        }
        Some(action)
    }

    /// One batch of rows from one plugin. Stale ids are dropped. Rows go into their plugin's
    /// group; the row that is selected stays selected.
    pub(crate) fn search_items(
        &mut self,
        plugin: &PluginId,
        search: SearchId,
        items: Vec<PluginSearchItem>,
        done: bool,
    ) {
        let key = self.group_key(plugin);
        let keys: Vec<(usize, String)> = match self.search.as_ref() {
            Some(s) => s.rows.iter().map(|r| self.group_key(&r.plugin)).collect(),
            None => return,
        };
        let max_rows = self.max_rows();
        let Some(s) = self.search.as_mut() else {
            return;
        };
        // Stale ids, plugins we did not ask and answers after the soft deadline are dropped.
        if s.current != Some(search) || !s.pending.contains(plugin) {
            return;
        }
        let first = !s.fresh;
        let mut keys = keys;
        if first {
            s.rows.clear();
            keys.clear();
            s.selected = 0;
            s.first = 0;
            s.fresh = true;
        }
        let mut have = s.rows.iter().filter(|r| &r.plugin == plugin).count();
        for mut item in items {
            item.row.plugin = plugin.to_string();
            if let Some(i) = item.replaces {
                if let Some(r) = s
                    .rows
                    .iter_mut()
                    .find(|r| &r.plugin == plugin && r.search == search && r.item == i)
                {
                    r.replace(item);
                }
                continue;
            }
            if have >= PLUGIN_ROW_CAP {
                continue;
            }
            let at = keys.partition_point(|k| *k <= key);
            if !s.rows.is_empty() && at <= s.selected {
                s.selected += 1;
            }
            keys.insert(at, key.clone());
            s.rows.insert(
                at,
                Row {
                    plugin: plugin.clone(),
                    item: have,
                    search,
                    item_view: item.row,
                    copy_text: item.copy_text,
                    fill_text: item.fill_text,
                },
            );
            have += 1;
        }
        s.reveal(max_rows);
        if done {
            s.pending.retain(|p| p != plugin);
            s.settle(plugin, Some(search));
        }
        if done {
            self.drop_search_request(plugin, search);
        }
        if first {
            self.cancel_timer(&TimerKind::SearchRows(search));
        }
        if let Some(action) = self.take_ready_enter() {
            self.cancel_timer(&TimerKind::EnterWait);
            self.activate_selected_row(action);
        }
    }

    /// Forgets the in-flight request of `plugin` for `search` (it answered).
    fn drop_search_request(&mut self, plugin: &PluginId, search: SearchId) {
        let req = self.plugins.map.get_mut(plugin).and_then(|sup| {
            let req = sup
                .inflight
                .iter()
                .find(|(_, k)| matches!(k, crate::plugins::InFlight::Search(s) if *s == search))
                .map(|(r, _)| *r);
            if let Some(r) = req {
                sup.inflight.remove(&r);
            }
            req
        });
        if let Some(req) = req {
            self.cancel_timer(&TimerKind::SearchSoft(req));
        }
    }

    /// A plugin will not answer this search (error, soft deadline, crash).
    pub(crate) fn search_plugin_done(&mut self, plugin: &PluginId, search: SearchId) {
        let Some(s) = self.search.as_mut() else {
            return;
        };
        if s.current != Some(search) {
            return;
        }
        s.pending.retain(|p| p != plugin);
        s.settle(plugin, Some(search));
        if s.pending.is_empty() && !s.fresh {
            s.fresh = true;
            s.rows.clear();
            s.selected = 0;
            s.first = 0;
            self.cancel_timer(&TimerKind::SearchRows(search));
        }
        if let Some(action) = self.take_ready_enter() {
            self.cancel_timer(&TimerKind::EnterWait);
            self.activate_selected_row(action);
        }
    }

    /// Rows of a crashed plugin stay but are dimmed; the selection stays too.
    pub(crate) fn search_plugin_crashed(&mut self, plugin: &PluginId) {
        if let Some(s) = self.search.as_mut() {
            for r in s.rows.iter_mut().filter(|r| &r.plugin == plugin) {
                r.item_view.dim = true;
            }
            s.settle(plugin, None);
        }
    }

    // ---- list keys ----

    /// Up and Down. The best row is nearest the field: with the list below the field Down goes
    /// to the next row, with the list above it Up does.
    pub(crate) fn search_move(&mut self, up: bool) {
        let above = self.fields.list_above;
        let max_rows = self.max_rows();
        let Some(s) = self.search.as_mut() else {
            return;
        };
        if s.rows.is_empty() {
            return;
        }
        let next = up == above;
        let max = s.rows.len() - 1;
        s.selected = if next {
            (s.selected + 1).min(max)
        } else {
            s.selected.saturating_sub(1)
        };
        s.reveal(max_rows);
    }

    /// Mouse wheel over the list: the window scrolls, the selection stays.
    pub(crate) fn search_scroll(&mut self, lines: i32) {
        let max_rows = self.max_rows();
        let Some(s) = self.search.as_mut() else {
            return;
        };
        s.first = if lines < 0 {
            s.first.saturating_sub(lines.unsigned_abs() as usize)
        } else {
            s.first.saturating_add(lines.unsigned_abs() as usize)
        };
        s.clamp_first(max_rows);
    }

    /// Tab: the selected row's plugin keyword and a space go to the start of the text. A
    /// plugin without a keyword does nothing.
    pub(crate) fn search_tab(&mut self) {
        let Some(s) = self.search.as_ref() else {
            return;
        };
        let (owner, Some(row)) = (s.owner, s.rows.get(s.selected)) else {
            return;
        };
        let plugin = row.plugin.clone();
        let Some(kw) = self
            .plugins
            .map
            .get(&plugin)
            .and_then(|p| p.keyword.clone())
            .filter(|k| !k.is_empty())
        else {
            return;
        };
        let text = self.field_text(owner);
        let strip = self.keyword_scope(&text).map_or(0, |(_, n)| n);
        if let Some(m) = self.model_mut(owner) {
            m.replace_front(strip, &format!("{kw} "));
        }
        self.search_text_changed();
    }

    pub(crate) fn search_enter(&mut self, action: RowAction) {
        let Some(s) = self.search.as_mut() else {
            return;
        };
        if s.query.trim().is_empty() {
            return;
        }
        if s.fresh {
            if !s.rows.is_empty() {
                self.activate_selected_row(action);
            }
        } else {
            // Before the first result: launch the first row if it arrives in time (critic A4).
            s.enter_pending = Some(action);
            self.set_timer(TimerKind::EnterWait, ENTER_WAIT_MS);
        }
    }

    /// Enter, Ctrl+Shift+Enter, Shift+Enter.
    pub(crate) fn row_action_of(c: &KeyCode) -> RowAction {
        RowAction::from_mods(c.mods.shift, c.mods.ctrl)
    }

    /// Replaces the active field's text with `text` as a single undoable entry and refreshes
    /// the search without closing the field or touching the clipboard.
    fn fill_field(&mut self, owner: Owner, text: &str) {
        if let Some(m) = self.model_mut(owner) {
            m.push_entry(text);
        }
        self.search_text_changed();
    }

    /// A mouse click on a result row: select it, fill the field if the row carries `fill_text`
    /// (for Default/Fill clicks), or run it like Enter.
    pub(crate) fn search_click(&mut self, index: usize, action: RowAction) {
        let max_rows = self.max_rows();
        let Some(s) = self.search.as_mut() else {
            return;
        };
        if index >= s.rows.len() {
            return;
        }
        s.selected = index;
        s.reveal(max_rows);
        if matches!(action, RowAction::Default | RowAction::Fill)
            && let Some(text) = s.rows[index].fill_text.clone()
        {
            let owner = s.owner;
            self.fill_field(owner, &text);
            return;
        }
        let action = if action == RowAction::Fill {
            RowAction::Default
        } else {
            action
        };
        self.activate_selected_row(action);
    }

    fn activate_selected_row(&mut self, action: RowAction) {
        let Some(s) = self.search.as_ref() else {
            return;
        };
        let owner = s.owner;
        let Some(row) = s.rows.get(s.selected).cloned() else {
            return;
        };
        let action = if action == RowAction::Fill {
            if let Some(text) = row.fill_text {
                self.fill_field(owner, &text);
                return;
            }
            RowAction::Default
        } else {
            action
        };
        if row.item_view.dim {
            self.toast(
                &format!("row:{}", row.plugin),
                ToastKind::Warning,
                format!("plugin {} is not available", row.plugin),
            );
            return;
        }
        // A menu row types only into the window the menu was opened over; a pinned one anywhere.
        let target = (owner == Owner::Menu).then_some(self.m.fg.window);
        if owner == Owner::Menu {
            self.log_close(CloseReason::Action);
            self.m.flash = None;
            self.m.mode = MenuMode::Closing;
            self.cancel_timer(&TimerKind::MaxOpen);
            self.search_reset();
            self.disarm_input();
            self.let_go_of_focus();
            // The text has done its job: the next opening starts empty (Ctrl+Z brings it
            // back). The field goes now, so it is not seen empty while the menu closes.
            self.fields.menu.push_entry("");
            self.m.field_shown = false;
            let flash = if self.config.tuning.reduce_motion {
                0
            } else {
                self.config.tuning.flash_ms
            };
            if flash == 0 {
                self.finish_close();
            } else {
                self.set_timer(TimerKind::Flash, flash);
            }
        } else {
            // A pinned field stays; its list closes until the text changes again.
            self.search_reset();
            if action == RowAction::Folder {
                if let Owner::Pinned(id) = owner
                    && self.fields.focus == Some(id)
                {
                    self.fields.focus = None;
                }
                self.emit(Effect::Pinned(PinnedCmd::ReturnFocus));
            }
        }
        self.cur_target = target;
        self.activate_row(&row.plugin, row.search, row.item, action);
        self.cur_target = None;
    }
}


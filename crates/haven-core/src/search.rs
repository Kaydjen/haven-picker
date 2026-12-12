//! Search session (design 6.5): one list from the plugins, grouped by plugin in a fixed order,
//! debounced, with stale answers dropped. The text comes from a field (the menu field or a
//! pinned one); the keyword of a plugin stays in the text and only scopes the search.

use haven_api::{
    FieldId, KeyCode, PluginId, RowAction, SearchId, SearchRow, SearchView, Stamp, ToastKind,
};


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
            enter_pending: None,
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
        }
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
        let targets: Vec<PluginId> = match scope {
            Some(p) => vec![p],
            None => self
                .searchable_plugins()
                .into_iter()
                .map(|(p, _)| p)
                .collect(),
        };
        let mut asked = Vec::new();
        for p in targets {
            if self.search_call(&p, id, &query) {
                asked.push(p);
            }
        }
        let Some(s) = self.search.as_mut() else {
            return;
        };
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

    /// Position of a plugin's group: the configured order first (`launcher` leads unless it is
    /// listed), then the others by id.
    fn group_key(&self, plugin: &PluginId) -> (usize, String) {
        let name = plugin.to_string();
        let order = &self.config.search.plugin_order;
        let lead = usize::from(
            !order
                .iter()
                .any(|p| p == haven_api::LAUNCHER_PLUGIN),
        );
        let rank = if name == haven_api::LAUNCHER_PLUGIN && lead == 1 {
            0
        } else {
            order
                .iter()
                .position(|p| *p == name)
                .map_or(order.len() + lead + 1, |i| i + lead)
        };
        (rank, name)
    }

    /// One batch of rows from one plugin. Stale ids are dropped. Rows go into their plugin's
    /// group; the row that is selected stays selected.
    pub(crate) fn search_items(
        &mut self,
        plugin: &PluginId,
        search: SearchId,
        items: Vec<SearchRow>,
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
        let have = s.rows.iter().filter(|r| &r.plugin == plugin).count();
        let room = PLUGIN_ROW_CAP.saturating_sub(have);
        for (i, mut row) in items.into_iter().take(room).enumerate() {
            row.plugin = plugin.to_string();
            let at = keys.partition_point(|k| *k <= key);
            if !s.rows.is_empty() && at <= s.selected {
                s.selected += 1;
            }
            keys.insert(at, key.clone());
            s.rows.insert(
                at,
                Row {
                    plugin: plugin.clone(),
                    item: have + i,
                    search,
                    item_view: row,
                },
            );
        }
        s.reveal(max_rows);
        if done {
            s.pending.retain(|p| p != plugin);
        }
        let launch = s.enter_pending.filter(|_| !s.rows.is_empty());
        if done {
            self.drop_search_request(plugin, search);
        }
        if first {
            self.cancel_timer(&TimerKind::SearchRows(search));
        }
        if let Some(action) = launch {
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
        if s.pending.is_empty() && !s.fresh {
            s.fresh = true;
            s.rows.clear();
            s.selected = 0;
            s.first = 0;
            self.cancel_timer(&TimerKind::SearchRows(search));
        }
    }

    /// Rows of a crashed plugin stay but are dimmed; the selection stays too.
    pub(crate) fn search_plugin_crashed(&mut self, plugin: &PluginId) {
        if let Some(s) = self.search.as_mut() {
            for r in s.rows.iter_mut().filter(|r| &r.plugin == plugin) {
                r.item_view.dim = true;
            }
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

    /// A mouse click on a result row: select it and run it like Enter (with Shift or Ctrl like
    /// the Enter variants).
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
        if row.item_view.dim {
            self.toast(
                &format!("row:{}", row.plugin),
                ToastKind::Warning,
                format!("plugin {} is not available", row.plugin),
            );
            return;
        }
        if owner == Owner::Menu {
            self.m.flash = None;
            self.m.mode = MenuMode::Closing;
            self.cancel_timer(&TimerKind::MaxOpen);
            self.search_reset();
            self.disarm_input();
            // The text has done its job: the next opening starts empty (Ctrl+Z brings it
            // back). The field goes now, so it is not seen empty while the menu closes.
            self.fields.menu.push_entry("");
            self.m.field_shown = false;
            let flash =if self.config.tuning.reduce_motion {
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
        }
        self.activate_row(&row.plugin, row.search, row.item, action);
    }
}


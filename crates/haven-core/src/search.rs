//! Search session (design 6.5): one mixed list from the plugins, debounced, with stale answers
//! dropped and a stable row order.

use haven_api::{
    HookCmd, Key, KeyEvent, KeyName, PluginId, SearchId, SearchRow, SearchView, ToastKind,
};

use crate::msg::Effect;
use crate::state::{MenuMode, State, TimerKind};

/// Pause after the last keystroke before the plugins are asked.
pub const DEBOUNCE_MS: u32 = 30;
/// Rows appear after the first answer or this long, whichever comes first.
pub const ROWS_AFTER_MS: u32 = 50;
/// Enter before the first result waits this long for the first row.
pub const ENTER_WAIT_MS: u32 = 300;
/// Rows kept per plugin.
pub const PLUGIN_ROW_CAP: usize = 20;

#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub plugin: PluginId,
    /// Index inside the answer of that plugin (for `Activate`).
    pub item: usize,
    pub search: SearchId,
    pub item_view: SearchRow,
}

#[derive(Debug, Default)]
pub(crate) struct SearchSession {
    pub query: String,
    pub scope: Option<PluginId>,
    pub rows: Vec<Row>,
    pub selected: usize,
    /// The newest search; answers carrying another id are stale.
    pub current: Option<SearchId>,
    /// The rows on screen belong to `current` (its first answer came, or 50 ms passed).
    pub fresh: bool,
    pub pending: Vec<PluginId>,
    pub enter_pending: bool,
}

impl SearchSession {
    pub fn view(&self) -> SearchView {
        SearchView {
            query: self.query.clone(),
            scope: self.scope.as_ref().map(ToString::to_string),
            rows: self.rows.iter().map(|r| r.item_view.clone()).collect(),
            selected: if self.rows.is_empty() {
                None
            } else {
                Some(self.selected)
            },
        }
    }
}

impl State {
    /// Opens the search panel (from Sticky): the typed first letter is kept as the query.
    pub(crate) fn enter_search(&mut self, scope: Option<String>, initial: Option<String>) {
        self.m.mode = MenuMode::Search;
        self.m.hot = None;
        self.m.latch = false;
        self.search = Some(SearchSession {
            query: initial.unwrap_or_default(),
            scope: scope.map(PluginId::new),
            fresh: true,
            ..SearchSession::default()
        });
        self.search_changed();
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
            s.fresh = true;
            self.cancel_timer(&TimerKind::SearchDebounce);
        } else {
            s.fresh = false;
            self.set_timer(TimerKind::SearchDebounce, DEBOUNCE_MS);
        }
    }

    /// The debounce elapsed: ask the plugins.
    pub(crate) fn search_issue(&mut self, _at: haven_api::Stamp) {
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
        }
    }

    pub(crate) fn search_enter_expired(&mut self) {
        if let Some(s) = self.search.as_mut() {
            s.enter_pending = false;
        }
    }

    /// One batch of rows from one plugin. Stale ids are dropped. Rows only ever go below the
    /// ones already shown, so the selected row never moves; `done` ends the plugin's part.
    pub(crate) fn search_items(
        &mut self,
        plugin: &PluginId,
        search: SearchId,
        items: Vec<SearchRow>,
        done: bool,
    ) {
        let Some(s) = self.search.as_mut() else {
            return;
        };
        // Stale ids, plugins we did not ask and answers after the soft deadline are dropped.
        if s.current != Some(search) || !s.pending.contains(plugin) {
            return;
        }
        let first = !s.fresh;
        if first {
            s.rows.clear();
            s.selected = 0;
            s.fresh = true;
        }
        let have = s.rows.iter().filter(|r| &r.plugin == plugin).count();
        let room = PLUGIN_ROW_CAP.saturating_sub(have);
        let rows = items.into_iter().take(room).enumerate().map(|(i, mut row)| {
            row.plugin = plugin.to_string();
            Row {
                plugin: plugin.clone(),
                item: have + i,
                search,
                item_view: row,
            }
        });
        s.rows.extend(rows);
        if done {
            s.pending.retain(|p| p != plugin);
        }
        let launch = s.enter_pending && !s.rows.is_empty();
        if done {
            self.drop_search_request(plugin, search);
        }
        if first {
            self.cancel_timer(&TimerKind::SearchRows(search));
        }
        if launch {
            self.cancel_timer(&TimerKind::EnterWait);
            self.activate_selected_row();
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

    // ---- keys ----

    pub(crate) fn search_key(&mut self, ev: &KeyEvent) {
        if self.search.is_none() {
            return;
        }
        match &ev.key {
            Key::Text(t) => {
                if let Some(s) = self.search.as_mut() {
                    s.query.push_str(t);
                }
                self.apply_keyword();
                self.search_changed();
            }
            Key::Code(c) => match c.name {
                KeyName::Esc => self.cancel_menu(),
                KeyName::Backspace => self.search_backspace(),
                KeyName::Up => self.search_move(1),
                KeyName::Down => self.search_move(-1),
                KeyName::Tab => self.search_tab(),
                KeyName::Enter => self.search_enter(),
                _ => {}
            },
        }
    }

    /// `kw ` + text scopes the search to the plugin with that keyword.
    fn apply_keyword(&mut self) {
        let Some(s) = self.search.as_ref() else {
            return;
        };
        if s.scope.is_some() {
            return;
        }
        let q = s.query.to_lowercase();
        let hit = self.searchable_plugins().into_iter().find_map(|(id, kw)| {
            let kw = kw?.to_lowercase();
            q.strip_prefix(&format!("{kw} "))
                .map(|rest| (id, rest.to_owned()))
        });
        if let (Some((id, rest)), Some(s)) = (hit, self.search.as_mut()) {
            s.scope = Some(id);
            s.query = rest;
        }
    }

    fn search_backspace(&mut self) {
        let Some(s) = self.search.as_mut() else {
            return;
        };
        if s.query.pop().is_some() || s.scope.take().is_some() {
            self.search_changed();
        } else {
            // Empty and unscoped: back to the wheel.
            self.search_reset();
            self.m.mode = MenuMode::Sticky;
        }
    }

    /// Best row sits nearest the field; Up goes away from it (sketch), Down towards it.
    fn search_move(&mut self, by: i32) {
        let Some(s) = self.search.as_mut() else {
            return;
        };
        if s.rows.is_empty() {
            return;
        }
        let max = s.rows.len() - 1;
        s.selected = if by > 0 {
            (s.selected + 1).min(max)
        } else {
            s.selected.saturating_sub(1)
        };
    }

    fn search_tab(&mut self) {
        let Some(s) = self.search.as_mut() else {
            return;
        };
        let Some(row) = s.rows.get(s.selected) else {
            return;
        };
        let plugin = row.plugin.clone();
        s.scope = Some(plugin);
        self.search_changed();
    }

    fn search_enter(&mut self) {
        let Some(s) = self.search.as_mut() else {
            return;
        };
        if s.query.trim().is_empty() {
            return;
        }
        if s.fresh {
            if !s.rows.is_empty() {
                self.activate_selected_row();
            }
        } else {
            // Before the first result: launch the first row if it arrives in time (critic A4).
            s.enter_pending = true;
            self.set_timer(TimerKind::EnterWait, ENTER_WAIT_MS);
        }
    }

    fn activate_selected_row(&mut self) {
        let Some(s) = self.search.as_ref() else {
            return;
        };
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
        self.m.flash = None;
        self.m.mode = MenuMode::Closing;
        self.cancel_timer(&TimerKind::MaxOpen);
        self.search_reset();
        if self.m.hook.take().is_some() {
            self.emit(Effect::Hook(HookCmd::Disarm));
        }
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
        self.activate_row(&row.plugin, row.search, row.item);
    }
}

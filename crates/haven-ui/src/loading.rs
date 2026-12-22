//! The dots of rows whose second line is still on its way: blank at first, then "•" "• •" "• • •"
//! in turn. A row is known by its plugin and id, so the run goes on when keystrokes replace the
//! list. Time comes in as a parameter.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use haven_api::SearchRow;

/// A row shows nothing until it has been loading this long.
const AFTER: Duration = Duration::from_millis(100);
/// One dot more per step.
const STEP: Duration = Duration::from_millis(300);
/// A row may be missing from the list this long without ending its run.
const GRACE: Duration = Duration::from_millis(100);

type Key = (String, String);

struct Run {
    since: Instant,
    /// When the row was first missing from the list.
    gone: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Loading {
    runs: BTreeMap<Key, Run>,
    /// The runs of the rows on screen.
    visible: BTreeSet<Key>,
    pub(crate) reduce_motion: bool,
}

/// A row without an id is known by its title.
fn key(r: &SearchRow) -> Key {
    let name = if r.id.is_empty() { &r.title } else { &r.id };
    (r.plugin.clone(), name.clone())
}

/// How many dots a row loading for `elapsed` shows, and how long until that changes.
fn dots(elapsed: Duration, reduce_motion: bool) -> (usize, Option<Duration>) {
    let Some(run) = elapsed.checked_sub(AFTER) else {
        return (0, Some(AFTER.saturating_sub(elapsed)));
    };
    if reduce_motion {
        return (3, None);
    }
    let step = run.as_nanos() / STEP.as_nanos();
    let into = Duration::from_nanos((run.as_nanos() % STEP.as_nanos()) as u64);
    ((step % 3) as usize + 1, Some(STEP.saturating_sub(into)))
}

impl Loading {
    /// Takes the list as drawn at `now`; `shown` are the indexes of the rows on screen.
    pub(crate) fn update(
        &mut self,
        rows: &[SearchRow],
        shown: std::ops::Range<usize>,
        now: Instant,
    ) {
        let waiting: BTreeSet<Key> = rows.iter().filter(|r| r.loading).map(key).collect();
        let loaded: BTreeSet<Key> = rows.iter().filter(|r| !r.loading).map(key).collect();
        self.runs.retain(|k, run| {
            if waiting.contains(k) {
                if run.gone.take().is_some_and(|t| now.saturating_duration_since(t) > GRACE) {
                    run.since = now;
                }
                return true;
            }
            !loaded.contains(k)
                && now.saturating_duration_since(*run.gone.get_or_insert(now)) <= GRACE
        });
        for k in waiting {
            self.runs.entry(k).or_insert(Run { since: now, gone: None });
        }
        self.visible = rows[shown].iter().filter(|r| r.loading).map(key).collect();
    }

    /// The list is not on screen any more: every run ends.
    pub(crate) fn clear(&mut self) {
        self.runs.clear();
        self.visible.clear();
    }

    fn dots_of(&self, k: &Key, now: Instant) -> (usize, Option<Duration>) {
        let since = self.runs.get(k).map_or(now, |r| r.since);
        dots(now.saturating_duration_since(since), self.reduce_motion)
    }

    /// The text in place of the second line of a loading row.
    pub(crate) fn text(&self, r: &SearchRow, now: Instant) -> &'static str {
        ["", "•", "• •", "• • •"][self.dots_of(&key(r), now).0]
    }

    /// What the rows on screen show at `now`; differs once one of them has to be redrawn.
    pub(crate) fn stages(&self, now: Instant) -> Vec<usize> {
        self.visible.iter().map(|k| self.dots_of(k, now).0).collect()
    }

    /// Time until a row on screen changes; `None` when none will.
    pub(crate) fn next_change(&self, now: Instant) -> Option<Duration> {
        self.visible.iter().filter_map(|k| self.dots_of(k, now).1).min()
    }
}

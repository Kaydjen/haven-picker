//! Launch history: frecency (launch count with time decay) and per-query learning.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

const HALF_LIFE_DAYS: f64 = 30.0;
const MAX_QUERIES: usize = 400;
/// An entry the user chose for exactly this text goes first.
const LEARNED_EXACT: f64 = 5000.0;
/// ... and for a longer text that starts with what is typed now.
const LEARNED_PREFIX: f64 = 1500.0;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Launch {
    /// Decayed number of launches at time `at`.
    pub count: f64,
    pub at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    #[serde(default)]
    pub launches: HashMap<String, Launch>,
    /// Normalised query -> (chosen key, time of the choice).
    #[serde(default)]
    pub queries: HashMap<String, (String, u64)>,
}

fn decay(count: f64, from: u64, to: u64) -> f64 {
    let days = to.saturating_sub(from) as f64 / 86_400.0;
    count * 0.5f64.powf(days / HALF_LIFE_DAYS)
}

impl Stats {
    pub fn record(&mut self, key: &str, query: &str, now: u64) {
        let l = self.launches.entry(key.to_owned()).or_default();
        l.count = decay(l.count, l.at, now) + 1.0;
        l.at = now;
        let q = norm_query(query);
        if !q.is_empty() {
            self.queries.insert(q, (key.to_owned(), now));
            if self.queries.len() > MAX_QUERIES
                && let Some(old) =
                    self.queries.iter().min_by_key(|(_, (_, t))| *t).map(|(k, _)| k.clone())
            {
                self.queries.remove(&old);
            }
        }
    }

    /// Score added to a matching entry: frecency plus the per-query boost.
    pub fn bonus(&self, key: &str, query: &str, now: u64) -> f64 {
        let mut b = 0.0;
        if let Some(l) = self.launches.get(key) {
            let c = decay(l.count, l.at, now);
            let age_hours = now.saturating_sub(l.at) as f64 / 3600.0;
            b += c.min(40.0) * 3.0 + (30.0 - age_hours).max(0.0);
        }
        let learned = self
            .queries
            .iter()
            .filter(|(q, (k, _))| k == key && q.starts_with(query))
            .map(|(q, _)| if q == query { LEARNED_EXACT } else { LEARNED_PREFIX })
            .fold(0.0, f64::max);
        b += learned;
        b
    }
}

fn norm_query(q: &str) -> String {
    crate::text::norm(q.trim())
}

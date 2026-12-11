//! Result rows: which letters of a title match the query, and a small LRU cache for decoded icons.

use std::collections::VecDeque;
use std::hash::Hash;
use std::ops::Range;

/// Byte ranges of `title` that match `query`: the first case-insensitive occurrence of the whole
/// query, else its letters in order (spaces skipped), each as far left as possible. Empty when
/// the query is empty or does not match.
pub fn highlight_ranges(title: &str, query: &str) -> Vec<Range<usize>> {
    let q: Vec<char> = query
        .trim()
        .chars()
        .flat_map(char::to_lowercase)
        .collect();
    if q.is_empty() {
        return Vec::new();
    }
    let t: Vec<(usize, char, usize)> = title
        .char_indices()
        .map(|(i, c)| (i, c.to_lowercase().next().unwrap_or(c), i + c.len_utf8()))
        .collect();
    // whole query as a block
    if t.len() >= q.len() {
        for s in 0..=t.len() - q.len() {
            if t[s..s + q.len()].iter().zip(&q).all(|(a, b)| a.1 == *b) {
                #[allow(clippy::single_range_in_vec_init)]
                return vec![t[s].0..t[s + q.len() - 1].2];
            }
        }
    }
    // letters in order
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    for qc in q.iter().filter(|c| !c.is_whitespace()) {
        let Some(off) = t[at..].iter().position(|x| x.1 == *qc) else {
            return Vec::new();
        };
        let (start, _, end) = t[at + off];
        match out.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => out.push(start..end),
        }
        at += off + 1;
    }
    out
}

/// A title cut into runs: `(text, matched)`.
pub fn segments(title: &str, query: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut pos = 0;
    for r in highlight_ranges(title, query) {
        if r.start > pos {
            out.push((title[pos..r.start].to_owned(), false));
        }
        out.push((title[r.clone()].to_owned(), true));
        pos = r.end;
    }
    if pos < title.len() || out.is_empty() {
        out.push((title[pos..].to_owned(), false));
    }
    out
}

/// Least-recently-used map with a fixed capacity.
#[derive(Debug)]
pub struct Lru<K, V> {
    cap: usize,
    /// Most recent last.
    items: VecDeque<(K, V)>,
}

impl<K: Eq + Hash + Clone, V: Clone> Lru<K, V> {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            items: VecDeque::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The value for `key`, made by `make` on a miss (a failed make is cached too, so a missing
    /// file is not read again on every frame). Evicts the least recently used past the cap.
    pub fn get_or_insert_with(&mut self, key: &K, make: impl FnOnce() -> V) -> V {
        if let Some(i) = self.items.iter().position(|(k, _)| k == key) {
            let it = self.items.remove(i).expect("position is valid");
            let v = it.1.clone();
            self.items.push_back(it);
            return v;
        }
        let v = make();
        self.items.push_back((key.clone(), v.clone()));
        while self.items.len() > self.cap {
            self.items.pop_front();
        }
        v
    }

    pub fn contains(&self, key: &K) -> bool {
        self.items.iter().any(|(k, _)| k == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_match_is_marked_whole() {
        assert_eq!(highlight_ranges("Visual Studio Code", "stu"), vec![7..10]);
        assert_eq!(highlight_ranges("Steam", "S"), vec![0..1]);
        assert_eq!(highlight_ranges("Блокнот", "бло"), vec![0..6]);
    }

    #[test]
    fn scattered_letters_are_marked_one_by_one() {
        assert_eq!(
            highlight_ranges("Visual Studio Code", "vsc"),
            vec![0..1, 2..3, 14..15]
        );
        assert_eq!(highlight_ranges("Sticky Notes", "sn"), vec![0..1, 7..8]);
    }

    #[test]
    fn no_match_no_marks() {
        assert_eq!(highlight_ranges("Steam", "xyz"), Vec::<Range<usize>>::new());
        assert_eq!(highlight_ranges("Steam", ""), Vec::<Range<usize>>::new());
        assert_eq!(highlight_ranges("Steam", "  "), Vec::<Range<usize>>::new());
    }

    #[test]
    fn segments_cover_the_title() {
        let s = segments("Visual Studio Code", "vsc");
        let joined: String = s.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(joined, "Visual Studio Code");
        assert_eq!(s.iter().filter(|(_, h)| *h).count(), 3);
        assert_eq!(segments("Steam", "zz"), vec![("Steam".to_owned(), false)]);
        assert_eq!(segments("", ""), vec![(String::new(), false)]);
    }

    #[test]
    fn the_cache_evicts_the_oldest_and_keeps_the_used() {
        let mut c: Lru<u32, u32> = Lru::new(3);
        for k in 0..3 {
            c.get_or_insert_with(&k, || k * 10);
        }
        // touch 0, then add 3: 1 goes
        assert_eq!(c.get_or_insert_with(&0, || unreachable!()), 0);
        c.get_or_insert_with(&3, || 30);
        assert_eq!(c.len(), 3);
        assert!(c.contains(&0) && c.contains(&2) && c.contains(&3) && !c.contains(&1));
    }

    #[test]
    fn a_miss_is_made_once() {
        let mut c: Lru<&str, Option<u8>> = Lru::new(2);
        let mut calls = 0;
        for _ in 0..3 {
            c.get_or_insert_with(&"missing", || {
                calls += 1;
                None
            });
        }
        assert_eq!(calls, 1);
    }

    #[test]
    fn the_cap_holds_for_many_keys() {
        let mut c: Lru<u32, u32> = Lru::new(64);
        for k in 0..500 {
            c.get_or_insert_with(&k, || k);
        }
        assert_eq!(c.len(), 64);
        assert!(c.contains(&499) && !c.contains(&435) && c.contains(&436));
    }
}

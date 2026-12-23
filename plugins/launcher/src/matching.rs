//! Scoring of a query against the index. Behaviour follows the launcher mock-up: exact and prefix
//! matches, word starts, word initials, letters in order, one typo (queries of 4+ letters), plus
//! the wrong-layout fix and transliteration for Russian input.

use crate::model::{Cand, Entry, KEYWORD_SCORE};
use crate::stats::Stats;
use crate::text::{en_to_ru_layout, has_cyrillic, near1, norm, ru_to_en_layout, translit};

/// One query form with the score it loses (the original text loses nothing).
struct Variant {
    text: String,
    chars: Vec<char>,
    penalty: f64,
}

fn variants(q: &str) -> Vec<Variant> {
    let mut texts = vec![(q.to_owned(), 0.0)];
    if has_cyrillic(q) {
        texts.push((ru_to_en_layout(q), 40.0));
        texts.push((translit(q), 70.0));
    } else if q.chars().any(|c| c.is_ascii_alphabetic()) {
        texts.push((en_to_ru_layout(q), 40.0));
    }
    texts
        .into_iter()
        .map(|(text, penalty)| Variant { chars: text.chars().collect(), text, penalty })
        .collect()
}

#[allow(clippy::many_single_char_names)]
fn score_name(c: &Cand, v: &Variant) -> f64 {
    let q = v.text.as_str();
    let qn = v.chars.len();
    let n = c.norm.as_str();
    if n == q {
        return 1000.0;
    }
    if n.starts_with(q) {
        return 900.0 - (c.len - qn) as f64 * 0.5;
    }
    if c.compact == q {
        return 950.0;
    }
    if c.compact.starts_with(q) {
        return 880.0 - (c.compact_len - qn) as f64 * 0.5;
    }
    let word_start = n.match_indices(q).any(|(i, _)| i > 0 && n.as_bytes()[i - 1] == b' ')
        || c.words.iter().any(|w| w.starts_with(&v.chars));
    if word_start {
        return 800.0 - c.len as f64 * 0.3;
    }
    if qn >= 2 && c.initials.starts_with(q) {
        return 760.0;
    }
    if let Some(at) = n.find(q) {
        return 600.0 - n[..at].chars().count() as f64;
    }
    if qn >= 2 {
        let mut j = 0;
        let mut gaps = 0;
        let mut last: Option<usize> = None;
        for (i, ch) in n.chars().enumerate() {
            if j < qn && ch == v.chars[j] {
                if last.is_some_and(|l| i - l > 1) {
                    gaps += 1;
                }
                last = Some(i);
                j += 1;
            }
        }
        if j == qn {
            return 300.0 + 100.0 * qn as f64 / c.len as f64 - f64::from(gaps) * 12.0;
        }
    }
    if qn >= 4 {
        let compact: Vec<char> = c.compact.chars().collect();
        for w in c.words.iter().chain(std::iter::once(&compact)) {
            if w.len() < 4 {
                continue;
            }
            let cut = |k: usize| &w[..w.len().min(k)];
            if near1(&v.chars, w) || near1(&v.chars, cut(qn)) || near1(&v.chars, cut(qn + 1)) {
                return 420.0;
            }
        }
    }
    0.0
}

/// Best name score of one entry for all query forms; 0 means no match.
fn score_entry(e: &Entry, vars: &[Variant]) -> f64 {
    let mut best = 0.0f64;
    for v in vars {
        for c in &e.prep.cands {
            let s = score_name(c, v);
            if s > 0.0 && (!c.keyword || s >= KEYWORD_SCORE) {
                best = best.max(s - c.penalty - v.penalty);
            }
        }
    }
    best
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub index: usize,
    pub score: f64,
}

/// Ranks the entries for `text`; best first, at most `limit` hits.
pub fn search(entries: &[Entry], text: &str, stats: &Stats, now: u64, limit: usize) -> Vec<Hit> {
    let q = norm(text.trim());
    if q.is_empty() {
        return Vec::new();
    }
    let vars = variants(&q);
    let mut hits: Vec<Hit> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, e)| {
            let s = score_entry(e, &vars);
            (s > 0.0).then(|| Hit { index, score: s + stats.bonus(&e.key, &q, now) })
        })
        .collect();
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| entries[a.index].name.to_lowercase().cmp(&entries[b.index].name.to_lowercase()))
    });
    hits.truncate(limit);
    hits
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Instant;

    use super::*;
    use crate::index::{AssembleCtx, RawItem, Source, assemble};

    fn raw(name: &str, exe: &str, aliases: &[&str]) -> RawItem {
        RawItem {
            source: Source::AppsFolder,
            key: format!("apps:{}", name.to_lowercase()),
            name: name.to_owned(),
            launch: format!("shell:AppsFolder\\{name}"),
            target: Some(format!("C:\\Apps\\{exe}")),
            store: false,
            aliases: aliases.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    pub(crate) fn fake_index() -> Vec<Entry> {
        let mut items = vec![
            raw("Visual Studio Code", "Code.exe", &[]),
            raw("Telegram", "Telegram.exe", &[]),
            raw("Uninstall Telegram", "unins000.exe", &[]),
            raw("Chivalry 2 Help", "help.exe", &[]),
            raw("Notepad", "notepad.exe", &["Блокнот"]),
            raw("Notepad++", "notepad++.exe", &[]),
            raw("Microsoft Edge", "msedge.exe", &[]),
            raw("Paint", "mspaint.exe", &["Paint"]),
            raw("Calculator", "calc.exe", &["Калькулятор"]),
            raw("Command Prompt", "cmd.exe", &["Командная строка"]),
            raw("Visual Studio 2022", "devenv.exe", &[]),
            raw("Google Chrome", "chrome.exe", &[]),
        ];
        for i in 0..240 {
            items.push(raw(&format!("Filler Tool {i} Suite"), &format!("filler{i}.exe"), &[]));
        }
        let ctx = AssembleCtx { old: &[], now: 1_000_000, first_build: true, icons_dir: None };
        assemble(items, &ctx, &|_| Vec::new())
    }

    fn top(entries: &[Entry], q: &str) -> Option<String> {
        let hits = search(entries, q, &Stats::default(), 1_000_000, 8);
        hits.first().map(|h| entries[h.index].name.clone())
    }

    #[test]
    fn matching_table() {
        let idx = fake_index();
        let table = [
            ("vsc", "Visual Studio Code"),
            ("мысщву", "Visual Studio Code"),
            ("телеграм", "Telegram"),
            ("блокнот", "Notepad"),
            ("notepad", "Notepad"),
            ("msedge", "Microsoft Edge"),
            ("notpad", "Notepad"),
            ("калькулятор", "Calculator"),
            ("командная", "Command Prompt"),
            ("edge", "Microsoft Edge"),
            ("chrme", "Google Chrome"),
        ];
        for (q, want) in table {
            assert_eq!(top(&idx, q).as_deref(), Some(want), "query {q:?}");
        }
    }

    #[test]
    fn unwanted_shortcuts_are_not_indexed() {
        let idx = fake_index();
        assert!(idx.iter().all(|e| !e.name.starts_with("Uninstall") && !e.name.ends_with("Help")));
        let hits = search(&idx, "uninstall", &Stats::default(), 0, 8);
        assert!(hits.iter().all(|h| !idx[h.index].name.contains("Uninstall")));
        let none = search(&idx, "zzqx", &Stats::default(), 0, 8);
        assert_eq!(none.len(), 0);
    }

    #[test]
    fn frecency_orders_ties_and_decays() {
        let idx = fake_index();
        let now = 2_000_000;
        let key_of = |name: &str| idx.iter().find(|e| e.name == name).map(|e| e.key.clone()).unwrap();
        let mut stats = Stats::default();
        // "visual studio" matches both equally; with no history the name order decides.
        let first = |s: &Stats, at: u64| {
            let h = search(&idx, "visual studio", s, at, 8);
            idx[h[0].index].name.clone()
        };
        assert_eq!(first(&stats, now), "Visual Studio 2022");
        for _ in 0..5 {
            stats.record(&key_of("Visual Studio Code"), "", now - 3600);
        }
        assert_eq!(first(&stats, now), "Visual Studio Code");
        // A year later the history has faded to nothing.
        let later = now + 365 * 86_400;
        let code = key_of("Visual Studio Code");
        assert!(stats.bonus(&code, "visual studio", later) < stats.bonus(&code, "visual studio", now) / 20.0);
    }

    #[test]
    fn per_query_learning_by_prefix() {
        let idx = fake_index();
        let mut stats = Stats::default();
        let cmd = idx.iter().find(|e| e.name == "Command Prompt").unwrap().key.clone();
        assert_eq!(top(&idx, "p").as_deref(), Some("Paint"));
        stats.record(&cmd, "pro", 1_000_000);
        let h = search(&idx, "p", &stats, 1_000_000, 8);
        assert_eq!(idx[h[0].index].name, "Command Prompt", "a longer learned query boosts its prefix");
        let h = search(&idx, "pro", &stats, 1_000_000, 8);
        assert_eq!(idx[h[0].index].name, "Command Prompt");
    }

    #[test]
    fn search_is_fast() {
        let idx = fake_index();
        assert!(idx.len() >= 250);
        let stats = Stats::default();
        let mut worst = std::time::Duration::ZERO;
        for q in ["vsc", "мысщву", "телеграм", "notpad", "zzqx", "visual studio c", "filler 7"] {
            let t = Instant::now();
            let _ = search(&idx, q, &stats, 0, 20);
            worst = worst.max(t.elapsed());
        }
        let limit = if cfg!(debug_assertions) { 30 } else { 5 };
        assert!(worst.as_millis() < limit, "slowest query took {worst:?}");
    }
}

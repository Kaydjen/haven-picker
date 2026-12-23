//! The index: one entry per launchable program, and its prepared (matching) form.

use serde::{Deserialize, Serialize};

use crate::text::{has_cyrillic, is_sep, norm, translit};

/// Keywords rank below every name.
const KEYWORD_PENALTY: f64 = 200.0;
/// ... and word starts score above this.
pub const KEYWORD_SCORE: f64 = 700.0;

/// One launchable program. The serialised part is what the disk cache keeps.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Entry {
    /// Stable identity (lower-case parsing name or target path). Never changes between scans.
    pub key: String,
    /// Display name in the user's language.
    pub name: String,
    /// Other names: English description, file stem, package name, Russian system name.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Words that find the entry when typed from their start (desktop entries).
    #[serde(default)]
    pub keywords: Vec<String>,
    /// What to hand to the shell: `shell:AppsFolder\<parsing name>` or a file path.
    pub launch: String,
    /// The program file when known (not for packaged apps).
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub store: bool,
    /// What the program is, in its own words (desktop entries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Unix seconds of the first sighting; 0 for entries of the very first index build.
    #[serde(default)]
    pub first_seen: u64,
    /// File name of the PNG in the icon folder, once extracted.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(skip)]
    pub prep: Prepared,
}

/// One searchable name of an entry.
#[derive(Debug, Clone, Default)]
pub struct Cand {
    pub norm: String,
    pub compact: String,
    pub compact_len: usize,
    pub len: usize,
    pub words: Vec<Vec<char>>,
    pub initials: String,
    /// Subtracted from the score (file stems and transliterations rank lower than real names).
    pub penalty: f64,
    /// A keyword: only a match at the start of a word counts.
    pub keyword: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Prepared {
    pub cands: Vec<Cand>,
}

impl Cand {
    fn new(text: &str, penalty: f64) -> Option<Self> {
        let n = norm(text.trim());
        if n.is_empty() {
            return None;
        }
        let compact: String = n.chars().filter(|c| !is_sep(*c)).collect();
        let words: Vec<Vec<char>> =
            n.split(is_sep).filter(|w| !w.is_empty()).map(|w| w.chars().collect()).collect();
        let initials = words.iter().filter_map(|w| w.first()).collect();
        Some(Self {
            len: n.chars().count(),
            compact_len: compact.chars().count(),
            norm: n,
            compact,
            words,
            initials,
            penalty,
            keyword: false,
        })
    }
}

impl Entry {
    /// Builds the matching data: display name, aliases, the program file stem (a little lower)
    /// and a Latin transliteration of every Russian name.
    pub fn prepare(&mut self) {
        let mut cands: Vec<Cand> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut add = |text: &str, penalty: f64| {
            if let Some(c) = Cand::new(text, penalty)
                && !seen.contains(&c.norm)
            {
                seen.push(c.norm.clone());
                cands.push(c);
            }
        };
        add(&self.name, 0.0);
        for a in &self.aliases {
            add(a, 0.0);
        }
        if let Some(t) = &self.target {
            let stem = std::path::Path::new(t).file_stem().and_then(|s| s.to_str());
            if let Some(stem) = stem {
                add(stem, 60.0);
            }
        }
        let ru: Vec<String> = std::iter::once(&self.name)
            .chain(&self.aliases)
            .filter(|s| has_cyrillic(s))
            .map(|s| translit(&norm(s)))
            .collect();
        for t in &ru {
            add(t, 70.0);
        }
        for k in &self.keywords {
            if let Some(c) = Cand::new(k, KEYWORD_PENALTY) {
                cands.push(Cand { keyword: true, ..c });
            }
        }
        self.prep = Prepared { cands };
    }
}

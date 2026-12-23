//! Reading the key files of the desktop entry specification (`.desktop`, `index.theme`,
//! `kdeglobals`).

use std::collections::HashMap;

/// One `[group]` of a key file, with the values as written.
#[derive(Debug, Default)]
pub struct Group(HashMap<String, String>);

impl Group {
    pub fn parse(text: &str, group: &str) -> Option<Self> {
        Self::parse_all(text).remove(group)
    }

    pub fn parse_all(text: &str) -> HashMap<String, Self> {
        let mut groups: HashMap<String, Self> = HashMap::new();
        let mut current = None;
        for line in text.lines() {
            let line = line.trim();
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                current = Some(name.to_owned());
                groups.entry(name.to_owned()).or_default();
            } else if let Some(name) = &current
                && !line.starts_with('#')
                && let Some((key, value)) = line.split_once('=')
                && let Some(group) = groups.get_mut(name)
            {
                group
                    .0
                    .entry(key.trim_end().to_owned())
                    .or_insert_with(|| value.trim_start().to_owned());
            }
        }
        groups
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.0.get(key).map(|v| unescape(v))
    }

    pub fn flag(&self, key: &str) -> bool {
        self.0.get(key).is_some_and(|v| v == "true")
    }

    /// The translation of `key` for the first of `locales` that has one, else the plain value.
    pub fn localized(&self, key: &str, locales: &[String]) -> Option<String> {
        locales
            .iter()
            .find_map(|l| self.get(&format!("{key}[{l}]")))
            .or_else(|| self.get(key))
    }

    /// The parts of a `;` separated value (`\;` is a semicolon inside a part).
    pub fn list(&self, key: &str) -> Vec<String> {
        self.0.get(key).map(|v| split_list(v)).unwrap_or_default()
    }

    pub fn localized_list(&self, key: &str, locales: &[String]) -> Vec<String> {
        let found = locales
            .iter()
            .map(|l| format!("{key}[{l}]"))
            .find(|k| self.0.contains_key(k));
        self.list(found.as_deref().unwrap_or(key))
    }
}

/// `\s`, `\n`, `\t`, `\r` and `\\`; any other backslash stays for who reads the value next.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            other => {
                out.push('\\');
                out.extend(other);
            }
        }
    }
    out
}

fn split_list(value: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        let Some(last) = parts.last_mut() else { break };
        match c {
            ';' => parts.push(String::new()),
            '\\' => match chars.next() {
                Some(';') => last.push(';'),
                other => {
                    last.push('\\');
                    last.extend(other);
                }
            },
            c => last.push(c),
        }
    }
    parts
        .iter()
        .map(|p| unescape(p))
        .filter(|p| !p.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_translations_and_lists() {
        let text = "# c\n[Desktop Entry]\nName = A\\sb\nName[ru]=Б\nKeywords=a\\;b;c;\nFlag=true\n[Other]\nName=no\n";
        let g = Group::parse(text, "Desktop Entry").unwrap();
        assert_eq!(g.get("Name").as_deref(), Some("A b"));
        let ru = ["ru_RU".to_owned(), "ru".to_owned()];
        assert_eq!(g.localized("Name", &ru).as_deref(), Some("Б"));
        assert_eq!(
            g.localized("Name", &["de".to_owned()]).as_deref(),
            Some("A b")
        );
        assert_eq!(g.list("Keywords"), ["a;b", "c"]);
        assert_eq!(g.localized_list("Keywords", &ru), ["a;b", "c"]);
        assert!(g.flag("Flag"));
        assert!(Group::parse(text, "Missing").is_none());
    }
}

//! Text helpers of the matcher: normalisation, keyboard layout fix and transliteration.

/// Lower case and fold the Russian "yo" into "ye".
pub fn norm(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).map(|c| if c == 'ё' { 'е' } else { c }).collect()
}

pub fn has_cyrillic(s: &str) -> bool {
    s.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё'))
}

const RU_KEYS: [(char, char); 33] = [
    ('й', 'q'), ('ц', 'w'), ('у', 'e'), ('к', 'r'), ('е', 't'), ('н', 'y'), ('г', 'u'),
    ('ш', 'i'), ('щ', 'o'), ('з', 'p'), ('х', '['), ('ъ', ']'), ('ф', 'a'), ('ы', 's'),
    ('в', 'd'), ('а', 'f'), ('п', 'g'), ('р', 'h'), ('о', 'j'), ('л', 'k'), ('д', 'l'),
    ('ж', ';'), ('э', '\''), ('я', 'z'), ('ч', 'x'), ('с', 'c'), ('м', 'v'), ('и', 'b'),
    ('т', 'n'), ('ь', 'm'), ('б', ','), ('ю', '.'), ('ё', '`'),
];

const RU_TR: [(char, &str); 33] = [
    ('а', "a"), ('б', "b"), ('в', "v"), ('г', "g"), ('д', "d"), ('е', "e"), ('ё', "e"),
    ('ж', "zh"), ('з', "z"), ('и', "i"), ('й', "y"), ('к', "k"), ('л', "l"), ('м', "m"),
    ('н', "n"), ('о', "o"), ('п', "p"), ('р', "r"), ('с', "s"), ('т', "t"), ('у', "u"),
    ('ф', "f"), ('х', "h"), ('ц', "ts"), ('ч', "ch"), ('ш', "sh"), ('щ', "sch"), ('ы', "y"),
    ('ь', ""), ('ъ', ""), ('э', "e"), ('ю', "yu"), ('я', "ya"),
];

/// Text typed on a Russian layout by mistake, as the same keys give on the English layout.
pub fn ru_to_en_layout(s: &str) -> String {
    s.chars().map(|c| RU_KEYS.iter().find(|(r, _)| *r == c).map_or(c, |(_, e)| *e)).collect()
}

/// Text typed on the English layout by mistake, as the same keys give on the Russian layout.
pub fn en_to_ru_layout(s: &str) -> String {
    s.chars().map(|c| RU_KEYS.iter().find(|(_, e)| *e == c).map_or(c, |(r, _)| *r)).collect()
}

/// Russian letters to Latin ("телеграм" -> "telegram").
pub fn translit(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match RU_TR.iter().find(|(r, _)| *r == c) {
            Some((_, l)) => out.push_str(l),
            None => out.push(c),
        }
    }
    out
}

pub fn is_sep(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '_' | '.' | '(' | ')' | '+')
}

/// True when `a` and `b` differ by at most one edit (substitution, insert, delete, or a swap of
/// two neighbours).
pub fn near1(a: &[char], b: &[char]) -> bool {
    if a == b {
        return true;
    }
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    if a.len() == b.len() {
        if a[i + 1..] == b[i + 1..] {
            return true;
        }
        return i + 1 < a.len() && a[i] == b[i + 1] && a[i + 1] == b[i] && a[i + 2..] == b[i + 2..];
    }
    if a.len() > b.len() { a[i + 1..] == b[i..] } else { b[i + 1..] == a[i..] }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn layout_and_translit() {
        assert_eq!(ru_to_en_layout("мысщву"), "vscode");
        assert_eq!(en_to_ru_layout("ghbdtn"), "привет");
        assert_eq!(translit("телеграм"), "telegram");
        assert_eq!(norm("ЁЖ"), "еж");
    }

    #[test]
    fn one_edit() {
        assert!(near1(&v("notpad"), &v("notepad")));
        assert!(near1(&v("telgram"), &v("telegram")));
        assert!(near1(&v("notepda"), &v("notepad")));
        assert!(near1(&v("nofepad"), &v("notepad")));
        assert!(!near1(&v("nxxepad"), &v("notepad")));
    }
}

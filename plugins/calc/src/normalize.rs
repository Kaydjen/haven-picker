//! Omnivorous input normalizer: keyboard layout repair, Unicode operators, thousands separators,
//! decimal commas, Russian & English phrasings, and numeric scale suffixes.

const RU_TO_EN: [(char, char); 33] = [
    ('й', 'q'), ('ц', 'w'), ('у', 'e'), ('к', 'r'), ('е', 't'), ('н', 'y'), ('г', 'u'),
    ('ш', 'i'), ('щ', 'o'), ('з', 'p'), ('х', '['), ('ъ', ']'), ('ф', 'a'), ('ы', 's'),
    ('в', 'd'), ('а', 'f'), ('п', 'g'), ('р', 'h'), ('о', 'j'), ('л', 'k'), ('д', 'l'),
    ('ж', ';'), ('э', '\''), ('я', 'z'), ('ч', 'x'), ('с', 'c'), ('м', 'v'), ('и', 'b'),
    ('т', 'n'), ('ь', 'm'), ('б', ','), ('ю', '.'), ('ё', '`'),
];

/// Returns `true` if `s` contains any Cyrillic letter.
pub fn has_cyrillic(s: &str) -> bool {
    s.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё'))
}

/// Converts text typed on a Russian JCUKEN layout by mistake into the corresponding English
/// QWERTY characters, preserving case for letters.
pub fn ru_to_en_layout(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let lower = c.to_lowercase().next().unwrap_or(c);
        if let Some((_, en)) = RU_TO_EN.iter().find(|(ru, _)| *ru == lower) {
            if c.is_uppercase() && en.is_ascii_alphabetic() {
                out.push(en.to_ascii_uppercase());
            } else {
                out.push(*en);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Replaces `ё`/`Ё` with `е`/`Е`.
pub fn fold_yo(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'ё' => 'е',
            'Ё' => 'Е',
            other => other,
        })
        .collect()
}

/// Normalizes whitespace (NBSP, thin space, etc.) to single ASCII spaces and trims.
pub fn normalize_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for c in s.chars() {
        if c.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Applies full omnivorous normalization for math / base / percentage queries.
pub fn normalize_math_text(raw: &str) -> String {
    let s = normalize_spaces(raw);
    let s = replace_unicode_ops(&s);
    let s = fix_ru_base_literals(&s);
    let s = replace_multiply_x(&s);
    let s = replace_colon_div(&s);
    let s = strip_thousands_separators(&s);
    let s = normalize_decimal_commas(&s);
    let s = fix_ru_layout_tokens(&s);
    let s = replace_phrasings(&s);
    expand_scale_suffixes(&s)
}

fn replace_unicode_ops(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() + 8);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if i + 1 < chars.len() && matches!(c, '-' | '=') && chars[i + 1] == '>' {
            out.push_str(" to ");
            i += 2;
            continue;
        }
        match c {
            '×' | '·' | '•' => out.push('*'),
            '÷' => out.push('/'),
            '−' | '–' | '—' => out.push('-'),
            '²' => out.push_str("^2"),
            '³' => out.push_str("^3"),
            '√' => out.push_str(" sqrt "),
            'π' | 'Π' => out.push_str("pi"),
            '→' => out.push_str(" to "),
            _ => out.push(c),
        }
        i += 1;
    }
    normalize_spaces(&out)
}

/// Repairs wrong-layout base prefixes like `0чаа` / `0чАА` -> `0xff`, `0и1010` -> `0b1010`,
/// `0щ755` -> `0o755`.
pub fn fix_ru_base_literals(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let prev_is_alnum = i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '.');
        if !prev_is_alnum && chars[i] == '0' && i + 2 < chars.len() {
            let p = chars[i + 1];
            if matches!(p, 'ч' | 'Ч') && is_ru_or_en_hex(chars[i + 2]) {
                out.push_str("0x");
                i += 2;
                while i < chars.len() {
                    if let Some(h) = map_ru_hex_char(chars[i]) {
                        out.push(h);
                        i += 1;
                    } else if chars[i] == '_' {
                        out.push('_');
                        i += 1;
                    } else {
                        break;
                    }
                }
                continue;
            }
            if matches!(p, 'и' | 'И') && matches!(chars[i + 2], '0' | '1') {
                out.push_str("0b");
                i += 2;
                continue;
            }
            if matches!(p, 'щ' | 'Щ') && matches!(chars[i + 2], '0'..='7') {
                out.push_str("0o");
                i += 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn map_ru_hex_char(c: char) -> Option<char> {
    if c.is_ascii_hexdigit() {
        return Some(c);
    }
    match c.to_lowercase().next()? {
        'ф' => Some('a'),
        'и' => Some('b'),
        'с' => Some('c'),
        'в' => Some('d'),
        'у' => Some('e'),
        'а' => Some('f'),
        _ => None,
    }
}

fn is_ru_or_en_hex(c: char) -> bool {
    map_ru_hex_char(c).is_some()
}

/// Replaces `x`/`X`/`х`/`Х` between numbers with `*` while preserving `0x...` hex literals.
fn replace_multiply_x(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if matches!(c, 'x' | 'X' | 'х' | 'Х') {
            // Preserve ASCII `0x...` hex literals.
            if matches!(c, 'x' | 'X')
                && i > 0
                && chars[i - 1] == '0'
                && (i == 1 || !(chars[i - 2].is_alphanumeric() || chars[i - 2] == '.'))
                && i + 1 < chars.len()
                && chars[i + 1].is_ascii_hexdigit()
            {
                out.push(c);
                i += 1;
                continue;
            }

            // Look back past optional spaces for a digit or ')'.
            let mut prev_idx = i;
            while prev_idx > 0 && chars[prev_idx - 1] == ' ' {
                prev_idx -= 1;
            }
            let prev_is_num = prev_idx > 0 && (chars[prev_idx - 1].is_ascii_digit() || chars[prev_idx - 1] == ')');

            // Look ahead past optional spaces for a digit or '('.
            let mut next_idx = i + 1;
            while next_idx < chars.len() && chars[next_idx] == ' ' {
                next_idx += 1;
            }
            let next_is_num = next_idx < chars.len()
                && (chars[next_idx].is_ascii_digit() || chars[next_idx] == '(');

            // Make sure `x` is not part of a longer word (like `xor` or `hex`).
            let attached_left_alpha = i > 0 && chars[i - 1].is_alphabetic();
            let attached_right_alpha = i + 1 < chars.len() && chars[i + 1].is_alphabetic();

            if prev_is_num && next_is_num && !attached_left_alpha && !attached_right_alpha {
                out.push('*');
                i += 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Replaces `:` between numeric/paren operands with `/` for division (e.g. `10:2` -> `10/2`),
/// while preserving bare clock times (`14:30`, `09:05:00`) so they do not false-positive.
fn replace_colon_div(s: &str) -> String {
    if is_bare_clock_time(s.trim()) {
        return s.to_owned();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == ':' {
            let mut prev_idx = i;
            while prev_idx > 0 && chars[prev_idx - 1] == ' ' {
                prev_idx -= 1;
            }
            let prev_is_num = prev_idx > 0
                && (chars[prev_idx - 1].is_ascii_digit() || chars[prev_idx - 1] == ')');

            let mut next_idx = i + 1;
            while next_idx < chars.len() && chars[next_idx] == ' ' {
                next_idx += 1;
            }
            let next_is_num = next_idx < chars.len()
                && (chars[next_idx].is_ascii_digit() || chars[next_idx] == '(');

            if prev_is_num && next_is_num {
                out.push('/');
                continue;
            }
        }
        out.push(c);
    }
    out
}

fn is_bare_clock_time(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 2 && parts.len() != 3 {
        return false;
    }
    if parts[0].is_empty()
        || parts[0].len() > 2
        || parts[1].len() != 2
        || (parts.len() == 3 && parts[2].len() != 2)
    {
        return false;
    }
    if !parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    let Ok(h) = parts[0].parse::<u8>() else {
        return false;
    };
    let Ok(m) = parts[1].parse::<u8>() else {
        return false;
    };
    let sec = if parts.len() == 3 {
        let Ok(sec) = parts[2].parse::<u8>() else {
            return false;
        };
        sec
    } else {
        0
    };
    h < 24 && m < 60 && sec < 60
}

/// Strips `_` inside numeric literals and space thousands separators (`1 250 000`).
pub fn strip_thousands_separators(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;

    // First pass: remove `_` inside numeric literals (including hex/bin/oct).
    let mut no_underscore = Vec::with_capacity(chars.len());
    let mut in_prefixed_lit = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '0'
            && (i == 0 || !chars[i - 1].is_alphanumeric())
            && i + 1 < chars.len()
            && matches!(chars[i + 1], 'x' | 'X' | 'b' | 'B' | 'o' | 'O')
        {
            in_prefixed_lit = true;
            no_underscore.push(c);
            no_underscore.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '_' {
            let prev_ok = !no_underscore.is_empty()
                && (no_underscore[no_underscore.len() - 1].is_ascii_digit()
                    || (in_prefixed_lit
                        && no_underscore[no_underscore.len() - 1].is_ascii_hexdigit()));
            let next_ok = i + 1 < chars.len()
                && (chars[i + 1].is_ascii_digit()
                    || (in_prefixed_lit && chars[i + 1].is_ascii_hexdigit()));
            if prev_ok && next_ok {
                i += 1;
                continue;
            }
        }
        if !c.is_ascii_hexdigit() && c != '_' {
            in_prefixed_lit = false;
        }
        no_underscore.push(c);
        i += 1;
    }

    // Second pass: merge space-grouped thousands (`\d{1,3}( \d{3})+`).
    i = 0;
    let n = no_underscore.len();
    while i < n {
        if no_underscore[i].is_ascii_digit()
            && (i == 0 || !(no_underscore[i - 1].is_alphanumeric() || no_underscore[i - 1] == '.'))
        {
            let start = i;
            let mut j = i;
            while j < n && no_underscore[j].is_ascii_digit() {
                j += 1;
            }
            let first_len = j - start;
            if (1..=3).contains(&first_len) && j < n && no_underscore[j] == ' ' {
                // Check for one or more ` \d{3}` groups.
                let mut cur = j;
                let mut groups = 0usize;
                while cur + 3 < n
                    && no_underscore[cur] == ' '
                    && no_underscore[cur + 1].is_ascii_digit()
                    && no_underscore[cur + 2].is_ascii_digit()
                    && no_underscore[cur + 3].is_ascii_digit()
                    && (cur + 4 == n || !no_underscore[cur + 4].is_ascii_digit())
                {
                    cur += 4;
                    groups += 1;
                }
                if groups > 0 {
                    for ch in &no_underscore[start..cur] {
                        if *ch != ' ' {
                            out.push(*ch);
                        }
                    }
                    i = cur;
                    continue;
                }
            }
        }
        out.push(no_underscore[i]);
        i += 1;
    }
    out
}

/// Converts decimal commas (`1,5`) to `.` while preserving function argument separators
/// (`min(3, 5)`, `gcd(12,18)`, `min(1,5; 2,5)`).
fn normalize_decimal_commas(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == ';' {
            out.push(',');
            continue;
        }
        if c == ','
            && i > 0
            && i + 1 < chars.len()
            && chars[i - 1].is_ascii_digit()
            && chars[i + 1].is_ascii_digit()
        {
            if is_unspaced_multi_arg_comma(&chars, i) {
                out.push(',');
            } else {
                out.push('.');
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Detects `gcd(12,18)` or `min(3,5)` where a single unspaced `,` sits inside a multi-arg
/// function call with no `;` and no `, ` separators.
fn is_unspaced_multi_arg_comma(chars: &[char], comma_pos: usize) -> bool {
    let mut depth = 0i32;
    let mut open_pos = None;
    let mut j = comma_pos;
    while j > 0 {
        j -= 1;
        match chars[j] {
            ')' => depth += 1,
            '(' => {
                if depth == 0 {
                    open_pos = Some(j);
                    break;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    let Some(open) = open_pos else {
        return false;
    };

    // Extract function name immediately before `(`.
    let mut name_end = open;
    while name_end > 0 && chars[name_end - 1] == ' ' {
        name_end -= 1;
    }
    let mut name_start = name_end;
    while name_start > 0 && chars[name_start - 1].is_alphabetic() {
        name_start -= 1;
    }
    let fn_name: String = chars[name_start..name_end]
        .iter()
        .flat_map(|ch| ch.to_lowercase())
        .collect();
    if !matches!(fn_name.as_str(), "min" | "max" | "gcd" | "lcm" | "ьшт" | "ьфч" | "псв" | "дсь") {
        return false;
    }

    // Scan the matching paren body at depth 0.
    let mut d = 0i32;
    let mut comma_count = 0usize;
    let mut has_semi_or_spaced_comma = false;
    let mut k = open + 1;
    while k < chars.len() {
        match chars[k] {
            '(' => d += 1,
            ')' => {
                if d == 0 {
                    break;
                }
                d -= 1;
            }
            ';' if d == 0 => has_semi_or_spaced_comma = true,
            ',' if d == 0 => {
                comma_count += 1;
                if k + 1 < chars.len() && chars[k + 1] == ' ' {
                    has_semi_or_spaced_comma = true;
                }
            }
            _ => {}
        }
        k += 1;
    }
    !has_semi_or_spaced_comma && comma_count == 1
}

/// Maps wrong-keyboard-layout Cyrillic function and keyword tokens back to English.
pub fn fix_ru_layout_tokens(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_alphabetic() {
            let start = i;
            while i < chars.len() && chars[i].is_alphabetic() {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let lower: String = word.chars().flat_map(char::to_lowercase).collect();
            if let Some(mapped) = map_ru_layout_keyword(&lower) {
                out.push_str(mapped);
            } else {
                out.push_str(&word);
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn map_ru_layout_keyword(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "ыйке" | "ышке" => "sqrt",
        "сике" => "cbrt",
        "ышт" => "sin",
        "сщы" => "cos",
        "ефт" => "tan",
        "фышт" => "asin",
        "фсщы" => "acos",
        "фефт" => "atan",
        "зш" => "pi",
        "ефг" => "tau",
        "руч" => "hex",
        "ишт" => "bin",
        "щсе" => "oct",
        "вус" => "dec",
        "ещ" => "to",
        "шт" | "шв" => "in",
        "чщк" => "xor",
        "фтв" => "and",
        "щк" => "or",
        "тще" => "not",
        "ьшт" => "min",
        "ьфч" => "max",
        "дщп" => "log",
        "дт" => "ln",
        "учз" => "exp",
        "фиы" => "abs",
        "кщгтв" => "round",
        "адщщк" => "floor",
        "сушд" => "ceil",
        "псв" => "gcd",
        "дсь" => "lcm",
        "ифыу" => "base",
        "ырд" => "shl",
        "ыок" => "shr",
        _ => return None,
    })
}

/// Replaces Russian and English multi-word / inflected math phrasings with canonical operators.
fn replace_phrasings(s: &str) -> String {
    // Ordered longest-first so multi-word phrases win over single-word substrings.
    const PHRASES: &[(&str, &str)] = &[
        ("квадратный корень из", "sqrt"),
        ("кубический корень из", "cbrt"),
        ("square root of", "sqrt"),
        ("cube root of", "cbrt"),
        ("to the power of", "^"),
        ("multiplied by", "*"),
        ("процентов от", "% of"),
        ("процента от", "% of"),
        ("процент от", "% of"),
        ("percent of", "% of"),
        ("умножить на", "*"),
        ("помножить на", "*"),
        ("разделить на", "/"),
        ("поделить на", "/"),
        ("divided by", "/"),
        ("половина от", "0.5 *"),
        ("половину от", "0.5 *"),
        ("четверть от", "0.25 *"),
        ("quarter of", "0.25 *"),
        ("в квадрате", "^2"),
        ("в степени", "^"),
        ("корень из", "sqrt"),
        ("делить на", "/"),
        ("треть от", "(1/3) *"),
        ("third of", "(1/3) *"),
        ("power of", "^"),
        ("half of", "0.5 *"),
        ("pct of", "% of"),
        ("в кубе", "^3"),
        ("процентах", "%"),
        ("процентов", "%"),
        ("процента", "%"),
        ("процент", "%"),
        ("percent", "%"),
        ("subtract", "-"),
        ("умножить", "*"),
        ("квадрат", "^2"),
        ("squared", "^2"),
        ("степень", "^"),
        ("корень", "sqrt"),
        ("cubed", "^3"),
        ("times", "*"),
        ("минус", "-"),
        ("minus", "-"),
        ("плюс", "+"),
        ("plus", "+"),
        ("over", "/"),
        ("add", "+"),
        ("pct", "%"),
    ];

    let folded = fold_yo(s);
    let mut cur = folded;

    // Handle `% от` -> `% of` explicitly (since `%` is punctuation, not a word char).
    cur = replace_percent_ot(&cur);

    for &(from, to) in PHRASES {
        cur = replace_phrase_boundary(&cur, from, to);
    }
    normalize_spaces(&cur)
}

fn replace_percent_ot(s: &str) -> String {
    let lower: String = s.chars().flat_map(char::to_lowercase).collect();
    let chars: Vec<char> = s.chars().collect();
    let lchars: Vec<char> = lower.chars().collect();
    let mut out = String::with_capacity(s.len() + 4);
    let mut i = 0;
    while i < chars.len() {
        if lchars[i] == '%' {
            let mut j = i + 1;
            while j < lchars.len() && lchars[j] == ' ' {
                j += 1;
            }
            if j + 2 <= lchars.len()
                && lchars[j] == 'о'
                && lchars[j + 1] == 'т'
                && (j + 2 == lchars.len() || !lchars[j + 2].is_alphabetic())
            {
                out.push_str("% of ");
                i = j + 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Replaces `phrase` (case-insensitive) with `replacement` only at alphabetic word boundaries.
fn replace_phrase_boundary(s: &str, phrase: &str, replacement: &str) -> String {
    let s_chars: Vec<char> = s.chars().collect();
    let l_chars: Vec<char> = s.chars().flat_map(char::to_lowercase).collect();
    let p_chars: Vec<char> = phrase.chars().collect();
    if p_chars.is_empty() || l_chars.len() < p_chars.len() || s_chars.len() != l_chars.len() {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < l_chars.len() {
        if i + p_chars.len() <= l_chars.len() && l_chars[i..i + p_chars.len()] == p_chars[..] {
            let left_ok = i == 0 || !l_chars[i - 1].is_alphabetic();
            let right_idx = i + p_chars.len();
            let right_ok = right_idx == l_chars.len() || !l_chars[right_idx].is_alphabetic();
            if left_ok && right_ok {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
                out.push_str(replacement);
                out.push(' ');
                i = right_idx;
                continue;
            }
        }
        out.push(s_chars[i]);
        i += 1;
    }
    out
}

/// Expands numeric scale suffixes (`5k`, `1.5m`, `2тыс`, `1.5 млн`, `2 млрд`, etc.) into
/// parenthesized multiplications `(5 * 1000)` to preserve operator precedence.
fn expand_scale_suffixes(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() + 16);
    let mut i = 0;
    while i < chars.len() {
        // Skip prefixed base literals (`0x...`, `0b...`, `0o...`) completely!
        if chars[i] == '0'
            && (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '.'))
            && i + 1 < chars.len()
            && matches!(chars[i + 1], 'x' | 'X' | 'b' | 'B' | 'o' | 'O')
        {
            out.push(chars[i]);
            out.push(chars[i + 1]);
            i += 2;
            while i < chars.len() && chars[i].is_ascii_hexdigit() {
                out.push(chars[i]);
                i += 1;
            }
            continue;
        }

        if chars[i].is_ascii_digit()
            && (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '.'))
        {
            let num_start = i;
            let mut has_dot = false;
            while i < chars.len() {
                if chars[i].is_ascii_digit() {
                    i += 1;
                } else if chars[i] == '.' && !has_dot && i + 1 < chars.len() && chars[i + 1].is_ascii_digit() {
                    has_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            let num_str: String = chars[num_start..i].iter().collect();

            // Check attached or space-separated suffix.
            let mut suf_start = i;
            let had_space = suf_start < chars.len() && chars[suf_start] == ' ';
            if had_space {
                suf_start += 1;
            }
            let mut suf_end = suf_start;
            while suf_end < chars.len() && chars[suf_end].is_alphabetic() {
                suf_end += 1;
            }
            // Don't match if the suffix is immediately followed by a digit (e.g. `10m2`).
            let followed_by_digit = suf_end < chars.len() && chars[suf_end].is_ascii_digit();
            if suf_end > suf_start && !followed_by_digit {
                let suf: String = chars[suf_start..suf_end]
                    .iter()
                    .flat_map(|c| c.to_lowercase())
                    .collect();
                if let Some(mult) = scale_multiplier(&suf, had_space) {
                    out.push('(');
                    out.push_str(&num_str);
                    out.push_str(" * ");
                    out.push_str(mult);
                    out.push(')');
                    i = suf_end;
                    continue;
                }
            }
            out.push_str(&num_str);
            continue;
        }

        out.push(chars[i]);
        i += 1;
    }
    out
}

fn scale_multiplier(suf: &str, had_space: bool) -> Option<&'static str> {
    // Multi-letter words and `k`/`к` (thousand) work both attached and space-separated.
    // Unit conversions like `300 k to c` / `300 к в с` run on raw query before math normalization.
    match suf {
        "k" | "к" | "тыс" | "тысяч" | "тысячи" | "тысяча" => return Some("1000"),
        "kk" | "кк" | "млн" | "миллион" | "миллиона" | "миллионов" => return Some("1000000"),
        "млрд" | "миллиард" | "миллиарда" | "миллиардов" => return Some("1000000000"),
        _ => {}
    }
    // Single-letter `m`/`м`/`b` only when directly attached to the number (`1.5m`, `2b`).
    if !had_space {
        match suf {
            "m" | "м" => return Some("1000000"),
            "b" => return Some("1000000000"),
            _ => {}
        }
    }
    None
}

//! Pure builders for `CreateProcessW` input: the command line and the environment block.

use std::collections::BTreeMap;

/// Quotes one argument so `CommandLineToArgvW` / the MSVC runtime read it back unchanged.
pub fn quote_arg(arg: &str) -> String {
    const BS: char = 92 as char;
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            BS => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n(BS, backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n(BS, backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    // backslashes before the closing quote must be doubled
    out.extend(std::iter::repeat_n(BS, backslashes * 2));
    out.push('"');
    out
}

/// `exe arg1 arg2 ...` with every part quoted as needed.
pub fn build_command_line(exe: &str, args: &[String]) -> String {
    let mut line = quote_arg(exe);
    for a in args {
        line.push(' ');
        line.push_str(&quote_arg(a));
    }
    line
}

/// UTF-16 environment block (`A=1\0B=2\0\0`) of `base` overridden by `extra`, sorted by name
/// case-insensitively as Windows expects.
pub fn build_env_block(
    base: impl IntoIterator<Item = (String, String)>,
    extra: &BTreeMap<String, String>,
) -> Vec<u16> {
    let mut vars: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (k, v) in base {
        vars.insert(k.to_uppercase(), (k, v));
    }
    for (k, v) in extra {
        vars.insert(k.to_uppercase(), (k.clone(), v.clone()));
    }
    let mut block = Vec::new();
    for (_, (k, v)) in vars {
        block.extend(k.encode_utf16());
        block.push(u16::from(b'='));
        block.extend(v.encode_utf16());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_args_stay_plain() {
        assert_eq!(quote_arg("abc"), "abc");
        assert_eq!(quote_arg(r"C:\dir\file.txt"), r"C:\dir\file.txt");
    }

    #[test]
    fn spaces_empty_and_quotes_are_quoted() {
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg(r#"say "hi""#), r#""say \"hi\"""#);
    }

    #[test]
    fn trailing_backslashes_are_doubled() {
        assert_eq!(quote_arg(r"C:\My Dir\"), r#""C:\My Dir\\""#);
        assert_eq!(quote_arg(r#"a\"b"#), r#""a\\\"b""#);
    }

    #[test]
    fn command_line_joins() {
        let args = vec!["-x".to_owned(), "two words".to_owned()];
        assert_eq!(
            build_command_line(r"C:\Program Files\app.exe", &args),
            r#""C:\Program Files\app.exe" -x "two words""#
        );
    }

    #[test]
    fn env_block_merges_and_terminates() {
        let base = vec![
            ("Path".to_owned(), "p".to_owned()),
            ("A".to_owned(), "1".to_owned()),
        ];
        let mut extra = BTreeMap::new();
        extra.insert("PATH".to_owned(), "q".to_owned());
        extra.insert("B".to_owned(), "2".to_owned());
        let block = build_env_block(base, &extra);
        let text = String::from_utf16(&block).unwrap();
        assert_eq!(text, "A=1\0B=2\0PATH=q\0\0");
    }

    #[test]
    fn empty_env_is_double_nul() {
        assert_eq!(build_env_block([], &BTreeMap::new()), vec![0, 0]);
    }
}

//! The `Exec` line of a desktop entry: words, quoting and field codes.

use std::path::Path;

/// What the field codes that are not about opened files stand for.
#[derive(Debug, Clone, Copy)]
pub struct Fields<'a> {
    /// `%c`: the translated name.
    pub name: &'a str,
    /// `%i`: the `Icon` key.
    pub icon: Option<&'a str>,
    /// `%k`: the desktop file.
    pub file: &'a Path,
}

struct Word {
    text: String,
    quoted: bool,
}

/// Splits into words as the specification says: double quotes, inside which a backslash keeps
/// `"`, `` ` ``, `$` and `\`. Single quotes and backslashes outside quotes work as in a shell,
/// as other desktops read them. `None` when a quote is left open.
fn words(line: &str) -> Option<Vec<Word>> {
    let mut out = Vec::new();
    let mut word: Option<Word> = None;
    let mut chars = line.chars().peekable();
    let empty = || Word {
        text: String::new(),
        quoted: false,
    };
    while let Some(c) = chars.next() {
        if matches!(c, ' ' | '\t' | '\n') {
            out.extend(word.take());
            continue;
        }
        let w = word.get_or_insert_with(empty);
        match c {
            '"' => {
                w.quoted = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' if chars.peek().is_some_and(|n| "\"`$\\".contains(*n)) => {
                            w.text.extend(chars.next());
                        }
                        c => w.text.push(c),
                    }
                }
            }
            '\'' => {
                w.quoted = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => w.text.push(c),
                    }
                }
            }
            '\\' => w.text.extend(chars.next()),
            c => w.text.push(c),
        }
    }
    out.extend(word);
    Some(out)
}

/// The words of a command line without field codes (the terminal setting of KDE).
pub fn split(line: &str) -> Option<Vec<String>> {
    Some(words(line)?.into_iter().map(|w| w.text).collect())
}

/// The program and its arguments. No files or links are passed, so their codes disappear.
/// `None` when the line cannot be read or names no program.
pub fn command(line: &str, fields: Fields) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for word in words(line)? {
        if !word.quoted && word.text == "%i" {
            if let Some(icon) = fields.icon {
                out.extend(["--icon".to_owned(), icon.to_owned()]);
            }
            continue;
        }
        let mut text = String::new();
        let mut chars = word.text.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                text.push(c);
                continue;
            }
            match chars.next() {
                Some('%') => text.push('%'),
                Some('c') => text.push_str(fields.name),
                Some('k') => text.push_str(&fields.file.to_string_lossy()),
                Some('f' | 'F' | 'u' | 'U' | 'i' | 'd' | 'D' | 'n' | 'N' | 'v' | 'm') => {}
                // Not a field code: quoted text such as `date +%H` keeps it.
                other => {
                    text.push('%');
                    text.extend(other);
                }
            }
        }
        if !text.is_empty() || word.quoted {
            out.push(text);
        }
    }
    (!out.first()?.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &str) -> Option<Vec<String>> {
        let fields = Fields {
            name: "My App",
            icon: Some("app-icon"),
            file: Path::new("/a/b.desktop"),
        };
        command(line, fields)
    }

    #[test]
    fn words_and_quotes() {
        assert_eq!(run("prog  a b").unwrap(), ["prog", "a", "b"]);
        assert_eq!(
            run(r#""/opt/My App/run" "a \"q\" \$x \\ \n" """#).unwrap(),
            ["/opt/My App/run", r#"a "q" $x \ \n"#, ""]
        );
        assert_eq!(
            run(r"sh -c 'echo a b' c\ d").unwrap(),
            ["sh", "-c", "echo a b", "c d"]
        );
        assert_eq!(run(r#"prog --x="a b""#).unwrap(), ["prog", "--x=a b"]);
        assert_eq!(run("prog \"open"), None);
        assert_eq!(run(""), None);
        assert_eq!(run("%U"), None);
    }

    #[test]
    fn field_codes() {
        assert_eq!(run("p %f %F %u %U %d %n %v %m end").unwrap(), ["p", "end"]);
        assert_eq!(
            run("p %i --name %c %k 100%%").unwrap(),
            [
                "p",
                "--icon",
                "app-icon",
                "--name",
                "My App",
                "/a/b.desktop",
                "100%"
            ]
        );
        assert_eq!(
            run("p --url=%u --t=%c").unwrap(),
            ["p", "--url=", "--t=My App"]
        );
        assert_eq!(
            run(r#"sh -c "date +%H""#).unwrap(),
            ["sh", "-c", "date +%H"]
        );
        assert_eq!(
            run("flatpak run --file-forwarding org.a.B @@u %U @@").unwrap(),
            [
                "flatpak",
                "run",
                "--file-forwarding",
                "org.a.B",
                "@@u",
                "@@"
            ]
        );
    }
}

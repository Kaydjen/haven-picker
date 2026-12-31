//! Which build of haven this is. A release is built with `HAVEN_VERSION`, a test build with
//! `HAVEN_BUILD`, both read at compile time.

const VERSION: Option<&str> = option_env!("HAVEN_VERSION");
const BUILD: Option<&str> = option_env!("HAVEN_BUILD");

/// The version number, for plugins and `haven state`.
pub fn number() -> &'static str {
    number_of(VERSION, env!("CARGO_PKG_VERSION"))
}

/// What the build is called where a person reads it.
pub fn name() -> String {
    name_of(VERSION, BUILD)
}

fn set(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}

fn number_of<'a>(version: Option<&'a str>, cargo: &'a str) -> &'a str {
    set(version).unwrap_or(cargo)
}

fn name_of(version: Option<&str>, build: Option<&str>) -> String {
    match (set(version), set(build)) {
        (Some(version), _) => format!("haven {version}"),
        (None, Some(build)) => format!("Test build: {build}"),
        (None, None) => "Own build".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_is_called_by_its_number() {
        assert_eq!(name_of(Some("0.1.0"), None), "haven 0.1.0");
        assert_eq!(
            name_of(Some("0.1.0"), Some("main, 31 Dec 2026, c9da023")),
            "haven 0.1.0"
        );
        assert_eq!(number_of(Some("0.2.0"), "0.1.0"), "0.2.0");
    }

    #[test]
    fn a_test_build_is_called_by_where_it_comes_from() {
        assert_eq!(
            name_of(None, Some("main, 31 Dec 2026, c9da023")),
            "Test build: main, 31 Dec 2026, c9da023"
        );
        assert_eq!(number_of(None, "0.1.0"), "0.1.0");
    }

    #[test]
    fn anything_else_is_an_own_build() {
        assert_eq!(name_of(None, None), "Own build");
        assert_eq!(name_of(Some(""), Some("")), "Own build");
        assert_eq!(name_of(Some(""), Some("main")), "Test build: main");
        assert_eq!(number_of(Some(""), "0.1.0"), "0.1.0");
    }
}

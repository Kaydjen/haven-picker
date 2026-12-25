//! The pure part of the Windows side: how a program's application id is named and matched, and
//! how the times of the system media controls are read. Built on every system so that it can be
//! tested there.

/// Ticks of 100 ns in a millisecond.
pub const TICKS_PER_MS: i64 = 10_000;
/// Seconds between 1601-01-01 (where Windows times begin) and 1970-01-01.
const EPOCH_DIFF_S: i64 = 11_644_473_600;

/// The names a session's program is known by, in lower case: the whole id, the program file
/// without `.exe`, the application part of a packaged id, and the display name if known.
pub fn names(app_id: &str, display_name: Option<&str>) -> Vec<String> {
    let id = app_id.to_lowercase();
    let mut names = Vec::new();
    let mut add = |n: &str| {
        if !n.is_empty() && !names.iter().any(|x| x == n) {
            names.push(n.to_owned());
        }
    };
    let (family, app) = id.split_once('!').unwrap_or((id.as_str(), ""));
    let file = family.rsplit(['\\', '/']).next().unwrap_or(family);
    let stem = file.strip_suffix(".exe").unwrap_or(file);
    // `publisher.name_hash` of a packaged program.
    let package = stem.split_once('_').map_or(stem, |(p, _)| p);
    if let Some(n) = display_name {
        add(&n.to_lowercase());
    }
    add(app);
    add(package.rsplit('.').next().unwrap_or(package));
    add(package);
    add(stem);
    add(&id);
    names
}

/// Whether a top level window belongs to the session's program. `window_id` and `process_id`
/// are the application ids of the window and of its process, `exe` the program's path.
pub fn window_matches(
    session: &str,
    window_id: Option<&str>,
    process_id: Option<&str>,
    exe: &str,
) -> bool {
    let same = |a: Option<&str>| a.is_some_and(|a| a.eq_ignore_ascii_case(session));
    if same(window_id) || same(process_id) {
        return true;
    }
    let session = session.to_lowercase();
    let exe = exe.to_lowercase();
    let file = exe.rsplit(['\\', '/']).next().unwrap_or(&exe);
    !file.is_empty()
        && (session == file || session == exe || Some(session.as_str()) == file.strip_suffix(".exe"))
}

/// A Windows time (ticks since 1601) from seconds and nanoseconds since 1970.
pub fn ticks_of_unix(secs: i64, nanos: u32) -> i64 {
    (secs + EPOCH_DIFF_S) * 10_000_000 + i64::from(nanos / 100)
}

/// The position in the track in ms: the reported one, counted on to `now` while it plays.
/// All times are ticks; `updated` 0 means the program never said when.
pub fn position_ms(position: i64, start: i64, updated: i64, now: i64, rate: f64, playing: bool) -> u64 {
    let mut ticks = position.saturating_sub(start).max(0);
    if playing && updated > 0 {
        let passed = now.saturating_sub(updated).max(0);
        ticks = ticks.saturating_add((passed as f64 * rate.max(0.0)) as i64);
    }
    (ticks / TICKS_PER_MS) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_known_by_several_names() {
        assert_eq!(names("Spotify.exe", None), ["spotify", "spotify.exe"]);
        let store = names("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", None);
        assert!(store.contains(&"spotify".to_owned()), "{store:?}");
        assert!(store.contains(&"spotifymusic".to_owned()), "{store:?}");
        let firefox = names("308046B0AF4A39CB", Some("Firefox"));
        assert_eq!(firefox[0], "firefox");
    }

    #[test]
    fn windows_are_matched_by_id_or_program() {
        let exe = r"C:\Program Files\Mozilla Firefox\firefox.exe";
        assert!(window_matches("308046B0AF4A39CB", Some("308046b0af4a39cb"), None, exe));
        assert!(window_matches("App!X", None, Some("app!x"), exe));
        assert!(window_matches("firefox.exe", None, None, exe));
        assert!(window_matches("Firefox", None, None, exe));
        assert!(!window_matches("chrome.exe", None, Some("other"), exe));
        assert!(!window_matches("", None, None, ""));
    }

    #[test]
    fn the_position_counts_on_from_the_report() {
        let s = TICKS_PER_MS * 1000;
        assert_eq!(position_ms(12 * s, 2 * s, 100 * s, 103 * s, 1.0, true), 13_000);
        assert_eq!(position_ms(12 * s, 2 * s, 100 * s, 103 * s, 1.0, false), 10_000);
        assert_eq!(position_ms(12 * s, 0, 0, 103 * s, 1.0, true), 12_000);
        assert_eq!(position_ms(0, 5 * s, 0, 0, 1.0, false), 0);
        assert_eq!(ticks_of_unix(0, 0), 116_444_736_000_000_000);
    }
}

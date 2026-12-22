//! The Recycle Bin in the search: one row that opens it and one that empties it. Both are built in
//! and live outside the scanned index and its cache.

use crate::matching;
use crate::model::Entry;
use crate::stats::Stats;

pub const OPEN_KEY: &str = "builtin:recycle-bin";
pub const EMPTY_KEY: &str = "builtin:empty-recycle-bin";
pub const LOCATION: &str = "shell:RecycleBinFolder";
/// First argument of the helper process that empties the bin.
pub const HELPER_FLAG: &str = "--empty-recycle-bin";

/// Shorter texts never show the rows.
const MIN_LETTERS: usize = 3;
/// Whole words and word starts score above this; letters scattered in a name and typos below.
const STRONG: f64 = 650.0;
/// Taken from a row that only empties: a program whose name fits equally well goes first.
const EMPTY_ONLY_PENALTY: f64 = 250.0;

/// What lies in the bin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contents {
    pub items: u64,
    pub bytes: u64,
}

/// A row to merge into the results.
#[derive(Debug, Clone, PartialEq)]
pub struct BinRow {
    pub key: &'static str,
    pub name: &'static str,
    pub subtitle: String,
    pub score: f64,
}

pub struct RecycleBin {
    open: [Entry; 1],
    empty: [Entry; 1],
}

fn entry(key: &str, name: &str, aliases: &[&str]) -> [Entry; 1] {
    let mut e = Entry {
        key: key.to_owned(),
        name: name.to_owned(),
        aliases: aliases.iter().map(|s| (*s).to_owned()).collect(),
        launch: LOCATION.to_owned(),
        ..Entry::default()
    };
    e.prepare();
    [e]
}

impl Default for RecycleBin {
    fn default() -> Self {
        Self {
            open: entry(OPEN_KEY, "Recycle Bin", &["Bin", "Trash", "Корзина"]),
            empty: entry(
                EMPTY_KEY,
                "Empty Recycle Bin",
                &["Empty Bin", "Empty Trash", "Clear Recycle Bin", "Clear Bin", "Clear Trash", "Очистить корзину"],
            ),
        }
    }
}

impl RecycleBin {
    pub fn entry(&self, key: &str) -> Option<Entry> {
        (key == OPEN_KEY).then(|| self.open[0].clone())
    }

    /// The rows for `text`, best first. `contents` is asked only when the text names the bin;
    /// `None` from it means Windows did not tell.
    pub fn rows(
        &self,
        text: &str,
        stats: &Stats,
        now: u64,
        contents: impl FnOnce() -> Option<Contents>,
    ) -> Vec<BinRow> {
        if text.trim().chars().count() < MIN_LETTERS {
            return Vec::new();
        }
        // The history must not make a weak match strong, so it is added afterwards.
        let score = |e: &[Entry; 1]| {
            matching::search(e, text, &Stats::default(), now, 1)
                .first()
                .map(|h| h.score)
                .filter(|s| *s >= STRONG)
        };
        let (open, empty) = (score(&self.open), score(&self.empty));
        if open.is_none() && empty.is_none() {
            return Vec::new();
        }
        let contents = contents();
        let nothing = contents.is_some_and(|c| c.items == 0);
        let query = crate::text::norm(text.trim());
        let bonus = stats.bonus(OPEN_KEY, &query, now);

        let mut rows = Vec::new();
        // With nothing to empty, the open row is the one that says so.
        let open_score = match (open, empty) {
            (Some(s), _) => Some(s + bonus),
            (None, Some(s)) if nothing => Some(s - EMPTY_ONLY_PENALTY),
            _ => None,
        };
        if let Some(score) = open_score {
            let subtitle = match contents {
                Some(c) if c.items == 0 => "Nothing in it".to_owned(),
                Some(c) => describe(c),
                None => "Deleted files".to_owned(),
            };
            rows.push(BinRow { key: OPEN_KEY, name: "Recycle Bin", subtitle, score });
        }
        if !nothing {
            let subtitle = contents.map_or_else(
                || "Permanently deletes everything in it".to_owned(),
                |c| format!("Permanently deletes {}", describe(c)),
            );
            // Always right below the open row, so that a quick Enter never lands on it.
            let score = open_score
                .map_or_else(|| empty.unwrap_or_default() - EMPTY_ONLY_PENALTY, |s| s - 0.001);
            rows.push(BinRow { key: EMPTY_KEY, name: "Empty Recycle Bin", subtitle, score });
        }
        rows
    }
}

/// `139 items, 8.6 GB`.
fn describe(c: Contents) -> String {
    let items = if c.items == 1 { "1 item".to_owned() } else { format!("{} items", c.items) };
    format!("{items}, {}", size(c.bytes))
}

fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = "bytes";
    for next in ["KB", "MB", "GB", "TB"] {
        // 1023.5 and up would print as "1024".
        if value < 1023.5 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    if unit == "bytes" || value >= 99.95 {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

#[cfg(windows)]
pub use win::{contents, empty, helper_main};

#[cfg(windows)]
#[allow(unsafe_code)]
#[allow(clippy::cast_possible_wrap)]
mod win {
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::{E_ABORT, ERROR_CANCELLED, HWND, POINT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
    };
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::Shell::{SHEmptyRecycleBinW, SHQUERYRBINFO, SHQueryRecycleBinW};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetCursorPos, SW_HIDE, SetForegroundWindow,
        WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
    };
    use windows::core::{HRESULT, PCWSTR, w};

    use super::{Contents, HELPER_FLAG};
    use crate::platform::ComGuard;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const INFINITE: u32 = u32::MAX;

    static BUSY: AtomicBool = AtomicBool::new(false);

    /// Clears the busy mark on every way out.
    struct Busy;

    impl Drop for Busy {
        fn drop(&mut self) {
            BUSY.store(false, Ordering::Release);
        }
    }

    /// What lies in the bins of all drives.
    pub fn contents() -> Option<Contents> {
        let mut info = SHQUERYRBINFO {
            cbSize: u32::try_from(size_of::<SHQUERYRBINFO>()).unwrap_or_default(),
            ..Default::default()
        };
        // SAFETY: an initialised struct with its size set; no path means every drive.
        unsafe { SHQueryRecycleBinW(PCWSTR::null(), &raw mut info) }.ok()?;
        Some(Contents {
            items: u64::try_from(info.i64NumItems).unwrap_or_default(),
            bytes: u64::try_from(info.i64Size).unwrap_or_default(),
        })
    }

    /// Asks Windows to empty the bin and waits until the user answered and the work is done. It
    /// runs in a helper outside haven, so closing haven does not cut it short.
    pub fn empty() -> Result<(), String> {
        if BUSY.swap(true, Ordering::AcqRel) {
            return Err("Windows is already emptying the Recycle Bin or asking about it. \
                        Look for its window"
                .to_owned());
        }
        let _busy = Busy;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        // haven may run as administrator and the helper does not: let it come to the front.
        haven_shell::pass_foreground();
        let line = format!("\"{}\" {HELPER_FLAG}", exe.display());
        let hide = u16::try_from(SW_HIDE.0).unwrap_or_default();
        let code = haven_shell::spawn(&line, None, None, hide, CREATE_NO_WINDOW)
            .map_err(failed)?
            .wait(INFINITE)
            .unwrap_or_default();
        let result = HRESULT(code as i32);
        crate::log_info(&format!("empty the Recycle Bin: {:#010x}", result.0));
        if result.is_ok() || result == E_ABORT || result == ERROR_CANCELLED.to_hresult() {
            return Ok(());
        }
        // Windows does not document the code for "nothing to delete".
        if contents().is_some_and(|c| c.items == 0) { Ok(()) } else { Err(failed(code)) }
    }

    fn failed(code: u32) -> String {
        let reason = std::io::Error::from_raw_os_error(code as i32);
        format!("Could not empty the Recycle Bin: {reason}")
    }

    /// The helper side of [`empty`]: the exit code if the arguments ask for it, else `None`.
    pub fn helper_main() -> Option<i32> {
        let mut args = std::env::args().skip(1);
        if args.next().as_deref() != Some(HELPER_FLAG) || args.next().is_some() {
            return None;
        }
        // SAFETY: first call of the process, before any window exists; failure means blurry text.
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let _com = ComGuard::sta();
        if contents().is_some_and(|c| c.items == 0) {
            return Some(0);
        }
        haven_shell::pass_foreground();
        let owner = front_window();
        // No flags: Windows asks for confirmation, shows the progress and plays its sound.
        // SAFETY: `owner` is a window of this thread or none; no path means every drive.
        let result = unsafe { SHEmptyRecycleBinW(owner, PCWSTR::null(), 0) };
        if let Some(w) = owner {
            // SAFETY: created by this thread and destroyed once.
            let _ = unsafe { DestroyWindow(w) };
        }
        Some(result.err().map_or(0, |e| e.code().0))
    }

    /// A window without a size in the middle of the screen with the mouse. The question of Windows
    /// belongs to it, so it opens there and in front of other programs.
    fn front_window() -> Option<HWND> {
        // SAFETY: plain window calls on this thread with initialised out parameters.
        unsafe {
            let mut at = POINT::default();
            let _ = GetCursorPos(&raw mut at);
            let mut info = MONITORINFO {
                cbSize: u32::try_from(size_of::<MONITORINFO>()).unwrap_or_default(),
                ..Default::default()
            };
            let _ = GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTOPRIMARY), &raw mut info);
            let r = info.rcWork;
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("Recycle Bin"),
                WS_POPUP | WS_VISIBLE,
                (r.left + r.right) / 2,
                (r.top + r.bottom) / 2,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .ok()?;
            let _ = SetForegroundWindow(window);
            Some(window)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: Option<Contents> = Some(Contents { items: 139, bytes: 9_202_300_164 });
    const NOTHING: Option<Contents> = Some(Contents { items: 0, bytes: 0 });

    fn keys(text: &str, stats: &Stats, contents: Option<Contents>) -> Vec<&'static str> {
        let rows = RecycleBin::default().rows(text, stats, 1_000_000, || contents);
        assert!(rows.windows(2).all(|w| w[0].score > w[1].score), "order for {text:?}");
        rows.iter().map(|r| r.key).collect()
    }

    #[test]
    fn names_of_the_bin_open_first_and_empty_second() {
        for text in ["bin", "Bin ", "recycle", "rec", "recycle bin", "trash", "корзина", "корз", "ишт", "rjhpbyf"] {
            assert_eq!(keys(text, &Stats::default(), FULL), [OPEN_KEY, EMPTY_KEY], "{text:?}");
        }
    }

    #[test]
    fn words_for_emptying_show_only_that_row() {
        for text in ["empty", "empty bin", "clear", "clear trash", "очистить", "очистить корзину", "jxbcnbnm"] {
            assert_eq!(keys(text, &Stats::default(), FULL), [EMPTY_KEY], "{text:?}");
        }
    }

    #[test]
    fn other_texts_show_nothing_and_do_not_ask_windows() {
        for text in ["", "b", "bi", "ко", "bni", "tarsh", "emtpy", "ecce", "binary", "calc", "chrome"] {
            let rows = RecycleBin::default()
                .rows(text, &Stats::default(), 0, || panic!("asked for {text:?}"));
            assert_eq!(rows, [], "{text:?}");
        }
    }

    #[test]
    fn an_empty_bin_cannot_be_emptied() {
        assert_eq!(keys("bin", &Stats::default(), NOTHING), [OPEN_KEY]);
        assert_eq!(keys("очистить", &Stats::default(), NOTHING), [OPEN_KEY]);
        let rows = RecycleBin::default().rows("bin", &Stats::default(), 0, || NOTHING);
        assert_eq!(rows[0].subtitle, "Nothing in it");
    }

    #[test]
    fn both_rows_stay_when_windows_does_not_tell() {
        assert_eq!(keys("bin", &Stats::default(), None), [OPEN_KEY, EMPTY_KEY]);
    }

    #[test]
    fn history_lifts_both_rows_and_keeps_their_order() {
        let mut stats = Stats::default();
        stats.record(OPEN_KEY, "bin", 1_000_000);
        assert_eq!(keys("bin", &stats, FULL), [OPEN_KEY, EMPTY_KEY]);
        let row = |s: &Stats| RecycleBin::default().rows("bin", s, 1_000_000, || FULL)[0].score;
        assert!(row(&stats) > row(&Stats::default()) + 1000.0);
        // A mark for the row that empties (an edited history file) changes nothing.
        let mut stats = Stats::default();
        stats.record(EMPTY_KEY, "bin", 1_000_000);
        assert_eq!(keys("bin", &stats, FULL), [OPEN_KEY, EMPTY_KEY]);
    }

    #[test]
    fn only_the_open_row_can_be_launched() {
        let bin = RecycleBin::default();
        assert_eq!(bin.entry(OPEN_KEY).unwrap().launch, LOCATION);
        assert!(bin.entry(EMPTY_KEY).is_none());
    }

    #[test]
    fn subtitles_read_well() {
        let of = |items, bytes| describe(Contents { items, bytes });
        assert_eq!(of(139, 9_202_300_164), "139 items, 8.6 GB");
        assert_eq!(of(1, 0), "1 item, 0 bytes");
        assert_eq!(of(2, 1023), "2 items, 1023 bytes");
        assert_eq!(of(2, 1024), "2 items, 1.0 KB");
        assert_eq!(of(2, 1_048_575), "2 items, 1.0 MB");
        assert_eq!(of(2, 200 * 1024 * 1024), "2 items, 200 MB");
        let rows = RecycleBin::default().rows("bin", &Stats::default(), 0, || FULL);
        assert_eq!(rows[1].subtitle, "Permanently deletes 139 items, 8.6 GB");
    }
}

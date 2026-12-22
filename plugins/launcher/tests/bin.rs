//! The Recycle Bin rows of the engine, with a fake in place of the count of Windows. Nothing here
//! touches the real bin.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use launcher::engine::{Config, Engine, Row};
use launcher::recycle::{Contents, EMPTY_KEY, OPEN_KEY};

const FULL: Option<Contents> = Some(Contents { items: 139, bytes: 9_202_300_164 });
const NOTHING: Option<Contents> = Some(Contents { items: 0, bytes: 0 });

struct Rig {
    engine: Arc<Engine>,
    counts: Arc<AtomicU64>,
    _data: tempfile::TempDir,
}

/// An engine without the system sources whose count takes `takes` and finds `found`.
fn rig(takes: Duration, found: Option<Contents>) -> Rig {
    let data = tempfile::tempdir().expect("temp folder");
    let counts = Arc::new(AtomicU64::new(0));
    let seen = Arc::clone(&counts);
    let cfg = Config {
        data_dir: data.path().to_path_buf(),
        folders: Vec::new(),
        system_sources: false,
        debounce: Duration::from_secs(2),
        helper_exe: None,
    };
    let engine = Engine::start_with_counter(
        cfg,
        Arc::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
            thread::sleep(takes);
            found
        }),
    );
    let started = Instant::now();
    while engine.scans_done() == 0 {
        assert!(started.elapsed() < Duration::from_secs(5), "first scan");
        thread::sleep(Duration::from_millis(5));
    }
    Rig { engine: Arc::new(engine), counts, _data: data }
}

impl Rig {
    fn counts(&self) -> u64 {
        self.counts.load(Ordering::SeqCst)
    }

    fn batches(&self, query: &str) -> Vec<Vec<Row>> {
        let mut batches = Vec::new();
        self.engine.search_in_batches(query, 8, &|| false, &mut |rows| batches.push(rows));
        batches
    }
}

fn seen(rows: &[Row]) -> Vec<(&str, &str, bool)> {
    rows.iter().map(|r| (r.key.as_str(), r.subtitle.as_str(), r.loading)).collect()
}

const WAITING: [(&str, &str, bool); 2] = [
    (OPEN_KEY, "Deleted files", true),
    (EMPTY_KEY, "Permanently deletes everything in it", true),
];
const COUNTED: [(&str, &str, bool); 2] = [
    (OPEN_KEY, "139 items, 8.6 GB", false),
    (EMPTY_KEY, "Permanently deletes 139 items, 8.6 GB", false),
];

#[test]
fn rows_go_out_at_once_and_again_with_the_count() {
    let rig = rig(Duration::from_millis(300), FULL);
    let started = Instant::now();
    let mut batches: Vec<(Duration, Vec<Row>)> = Vec::new();
    rig.engine.search_in_batches("bin", 8, &|| false, &mut |rows| {
        batches.push((started.elapsed(), rows));
    });
    let [(first_at, first), (_, late)] = &batches[..] else { panic!("{batches:?}") };
    assert!(*first_at < Duration::from_millis(20), "first rows after {first_at:?}");
    assert_eq!(seen(first), WAITING);
    assert_eq!(seen(late), COUNTED);
    let scores = |rows: &[Row]| rows.iter().map(|r| r.score).collect::<Vec<_>>();
    assert_eq!(scores(first), scores(late));
}

#[test]
fn keystrokes_share_one_count_and_its_result_is_used_again() {
    let rig = rig(Duration::from_millis(200), FULL);
    let started = Instant::now();
    for query in ["rec", "recy", "recyc", "recycl", "recycle"] {
        assert_eq!(seen(&rig.engine.search(query, 8)), WAITING, "{query}");
    }
    assert!(started.elapsed() < Duration::from_millis(150), "a search waited");
    assert_eq!(seen(rig.batches("recycle").last().unwrap()), COUNTED);
    let again = rig.batches("bin");
    assert_eq!(again.len(), 1, "nothing to send later");
    assert_eq!(seen(&again[0]), COUNTED);
    assert_eq!(rig.counts(), 1);
}

#[test]
fn a_failed_count_leaves_the_stand_in_text() {
    let rig = rig(Duration::from_millis(20), None);
    let batches = rig.batches("bin");
    assert_eq!(batches.len(), 1);
    assert_eq!(seen(&batches[0]), WAITING);
    rig.batches("bin");
    assert_eq!(rig.counts(), 2, "a failed count is not kept");
}

#[test]
fn cancel_ends_the_wait_at_once() {
    let rig = rig(Duration::from_secs(3), FULL);
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    let canceller = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        flag.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let mut batches = 0;
    rig.engine.search_in_batches("bin", 8, &|| cancelled.load(Ordering::SeqCst), &mut |_| {
        batches += 1;
    });
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(batches, 1);
    canceller.join().unwrap();
}

#[test]
fn a_search_without_bin_rows_neither_counts_nor_waits() {
    let rig = rig(Duration::from_secs(3), FULL);
    let started = Instant::now();
    for query in ["bi", "calc", "binary"] {
        let sizes: Vec<usize> = rig.batches(query).iter().map(Vec::len).collect();
        assert_eq!(sizes, [0], "{query}");
    }
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(rig.counts(), 0);
}

#[test]
fn an_empty_bin_keeps_its_rows_and_starts_no_helper() {
    let rig = rig(Duration::from_millis(20), NOTHING);
    let batches = rig.batches("bin");
    assert_eq!(
        seen(batches.last().unwrap()),
        [(OPEN_KEY, "Nothing in it", false), (EMPTY_KEY, "Nothing to delete", false)]
    );
    for query in ["empty", "очистить"] {
        assert_eq!(seen(&rig.engine.search(query, 8)), [(EMPTY_KEY, "Nothing to delete", false)]);
    }
    assert_eq!(rig.engine.empty_bin(|| panic!("the helper was started")), Ok(false));
}

#[test]
fn a_file_deleted_after_the_count_can_be_emptied() {
    let data = tempfile::tempdir().expect("temp folder");
    let items = Arc::new(AtomicU64::new(0));
    let now = Arc::clone(&items);
    let cfg = Config {
        data_dir: data.path().to_path_buf(),
        folders: Vec::new(),
        system_sources: false,
        debounce: Duration::from_secs(2),
        helper_exe: None,
    };
    let counter = move || Some(Contents { items: now.load(Ordering::SeqCst), bytes: 0 });
    let engine = Engine::start_with_counter(cfg, Arc::new(counter));
    assert_eq!(engine.empty_bin(|| panic!("the helper was started")), Ok(false));
    items.store(1, Ordering::SeqCst);
    assert_eq!(engine.empty_bin(|| Ok(())), Ok(true));
}

#[test]
fn emptying_drops_the_count() {
    let rig = rig(Duration::from_millis(20), FULL);
    rig.batches("bin");
    let mut helper = 0;
    assert_eq!(rig.engine.empty_bin(|| { helper += 1; Ok(()) }), Ok(true));
    assert_eq!((helper, rig.counts()), (1, 1), "Enter used the kept count");
    assert_eq!(seen(&rig.engine.search("bin", 8)), WAITING);
    rig.batches("bin");
    assert_eq!(rig.counts(), 2);
    assert_eq!(rig.engine.empty_bin(|| Err("no".to_owned())), Err("no".to_owned()));
    assert_eq!(seen(&rig.engine.search("bin", 8)), WAITING);
}

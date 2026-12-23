//! The launcher engine: cached index served at once, background rescans, live change signals,
//! icons, launch history. The protocol layer in `main.rs` is a thin wrapper around it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::bincount::{BinCount, Counter, Lookup, Ticket};
use crate::cache;
use crate::index::{self, AssembleCtx, RawItem};
use crate::matching;
use crate::model::Entry;
use crate::recycle::{self, Contents, RecycleBin};
use crate::stats::Stats;

/// A "new" mark is shown for this long after the first sighting.
const NEW_FOR_SECS: u64 = 24 * 3600;
/// A search starts a rescan when the last one is older than this.
const STALE_AFTER: Duration = Duration::from_secs(600);
/// A search on a cold start waits this long for the first index.
const FIRST_INDEX_WAIT: Duration = Duration::from_millis(1200);
/// The longest wait for the count of the Recycle Bin. Together with [`FIRST_INDEX_WAIT`] it
/// stays below `search_ms` in `plugin.toml`.
const COUNT_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    /// The user's own folders with programs.
    pub folders: Vec<PathBuf>,
    /// shell:AppsFolder, the desktops, the Start menu watches and the Recycle Bin (off in tests).
    pub system_sources: bool,
    /// Quiet time needed after a change signal before a scan starts.
    pub debounce: Duration,
    /// The program started with `--extract-icons`; `None` turns icons off. Linux draws them
    /// itself and starts nothing.
    pub helper_exe: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// A change signal: scan after the debounce time.
    Debounced,
    /// Scan now.
    Now,
    Stop,
}

/// One search result.
#[derive(Debug, Clone)]
pub struct Row {
    pub key: String,
    pub name: String,
    pub subtitle: String,
    pub icon: Option<PathBuf>,
    pub score: f64,
    pub is_new: bool,
    /// The subtitle is a stand-in; the same key comes again with the real one.
    pub loading: bool,
}

struct Shared {
    cfg: Mutex<Config>,
    index: Mutex<Arc<Vec<Entry>>>,
    ready: Mutex<bool>,
    ready_cv: Condvar,
    stats: Mutex<Stats>,
    last_scan: Mutex<Option<Instant>>,
    scans: Mutex<u64>,
    #[cfg_attr(not(windows), allow(dead_code))]
    icons_tried: Mutex<HashSet<String>>,
    bin: RecycleBin,
    /// `None`: no Recycle Bin rows in the search.
    bin_count: Option<BinCount>,
    tx: Sender<Trigger>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub struct Engine {
    shared: Arc<Shared>,
    scanner: Option<JoinHandle<()>>,
    #[cfg(windows)]
    watcher: Mutex<Option<crate::watch::Watcher>>,
    #[cfg(target_os = "linux")]
    watcher: Mutex<Option<crate::linux::watch::Watcher>>,
    #[cfg(windows)]
    packages: Option<crate::watch::PackageEvents>,
}

impl Engine {
    /// Loads the cache (answers are possible at once) and starts the background work.
    pub fn start(cfg: Config) -> Self {
        let counter = cfg.system_sources.then(|| Arc::new(bin_contents) as Counter);
        Self::build(cfg, counter)
    }

    /// Like [`Engine::start`], with Recycle Bin rows that ask `counter` instead of Windows.
    pub fn start_with_counter(cfg: Config, counter: Counter) -> Self {
        Self::build(cfg, Some(counter))
    }

    fn build(cfg: Config, counter: Option<Counter>) -> Self {
        let cached = cache::load_index(&cfg.data_dir);
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            ready: Mutex::new(cached.is_some()),
            index: Mutex::new(Arc::new(cached.unwrap_or_default())),
            stats: Mutex::new(cache::load_stats(&cfg.data_dir)),
            cfg: Mutex::new(cfg),
            ready_cv: Condvar::new(),
            last_scan: Mutex::new(None),
            scans: Mutex::new(0),
            icons_tried: Mutex::new(HashSet::new()),
            bin: RecycleBin::default(),
            bin_count: counter.map(BinCount::new),
            tx: tx.clone(),
        });
        let _ = tx.send(Trigger::Now);
        let worker = Arc::clone(&shared);
        let scanner = thread::Builder::new()
            .name("launcher-scan".into())
            .spawn(move || scanner_loop(&worker, &rx))
            .ok();
        let engine = Self {
            shared: Arc::clone(&shared),
            scanner,
            #[cfg(any(windows, target_os = "linux"))]
            watcher: Mutex::new(None),
            #[cfg(windows)]
            packages: lock(&shared.cfg).system_sources.then(|| crate::watch::PackageEvents::start(tx)),
        };
        engine.restart_watcher();
        engine
    }

    #[cfg(windows)]
    fn restart_watcher(&self) {
        let cfg = lock(&self.shared.cfg).clone();
        let dirs = crate::platform::watch_dirs(&cfg);
        let w = crate::watch::Watcher::start(dirs, cfg.system_sources, self.shared.tx.clone());
        // The old watcher stops when dropped.
        *lock(&self.watcher) = w;
    }

    #[cfg(target_os = "linux")]
    fn restart_watcher(&self) {
        let cfg = lock(&self.shared.cfg).clone();
        let dirs = crate::linux::watch::watch_dirs(&cfg, &crate::linux::Dirs::from_env());
        // The old watcher stops first: two on one folder are not needed.
        let mut watcher = lock(&self.watcher);
        watcher.take();
        *watcher = crate::linux::watch::Watcher::start(dirs, self.shared.tx.clone());
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    fn restart_watcher(&self) {}

    /// Applies new settings: a changed folder list restarts the watches and rescans.
    pub fn set_folders(&self, folders: Vec<PathBuf>) {
        {
            let mut cfg = lock(&self.shared.cfg);
            if cfg.folders == folders {
                return;
            }
            cfg.folders = folders;
        }
        self.restart_watcher();
        let _ = self.shared.tx.send(Trigger::Now);
    }

    /// Number of finished scans (for tests and logs).
    pub fn scans_done(&self) -> u64 {
        *lock(&self.shared.scans)
    }

    pub fn len(&self) -> usize {
        lock(&self.shared.index).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn wait_ready(&self) {
        let mut ready = lock(&self.shared.ready);
        let deadline = Instant::now() + FIRST_INDEX_WAIT;
        while !*ready {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            ready = self
                .shared
                .ready_cv
                .wait_timeout(ready, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Ranked rows for a query, without waiting for the count of the Recycle Bin. Starts a
    /// rescan when the last one is old.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Row> {
        self.first_rows(query, limit).0
    }

    /// Sends the rows of [`Engine::search`] at once. Bin rows that are still loading are sent
    /// once more when the count is known; this returns early when `cancelled` says so.
    pub fn search_in_batches(
        &self,
        query: &str,
        limit: usize,
        cancelled: &dyn Fn() -> bool,
        send: &mut dyn FnMut(Vec<Row>),
    ) {
        let (rows, ticket) = self.first_rows(query, limit);
        if cancelled() {
            return;
        }
        let mut late: Vec<Row> = rows.iter().filter(|r| r.loading).cloned().collect();
        send(rows);
        let (Some(ticket), Some(count)) = (ticket, &self.shared.bin_count) else { return };
        if let Some(contents) = count.wait(&ticket, COUNT_WAIT, cancelled) {
            for row in &mut late {
                row.subtitle = recycle::subtitle(&row.key, Some(contents));
                row.loading = false;
            }
            send(late);
        }
    }

    fn first_rows(&self, query: &str, limit: usize) -> (Vec<Row>, Option<Ticket>) {
        if query.trim().is_empty() {
            return (Vec::new(), None);
        }
        self.wait_ready();
        let stale = lock(&self.shared.last_scan).is_some_and(|t| t.elapsed() > STALE_AFTER);
        if stale {
            // Mark it fresh now so that every keystroke does not queue another scan.
            *lock(&self.shared.last_scan) = Some(Instant::now());
            let _ = self.shared.tx.send(Trigger::Now);
        }
        let index = Arc::clone(&lock(&self.shared.index));
        let now = now_secs();
        let hits = {
            let stats = lock(&self.shared.stats);
            matching::search(&index, query, &stats, now, limit)
        };
        let icons = cache::icons_dir(&lock(&self.shared.cfg).data_dir);
        let mut rows: Vec<Row> = hits
            .into_iter()
            .map(|h| {
                let e = &index[h.index];
                Row {
                    key: e.key.clone(),
                    name: e.name.clone(),
                    subtitle: second_line(e),
                    icon: e.icon.as_ref().map(|n| icons.join(n)),
                    score: h.score,
                    is_new: e.first_seen != 0 && now.saturating_sub(e.first_seen) < NEW_FOR_SECS,
                    loading: false,
                }
            })
            .collect();
        let mut ticket = None;
        if let Some(count) = &self.shared.bin_count {
            self.add_bin_rows(&mut rows, query, now, &icons);
            rows.truncate(limit);
            ticket = fill_bin_rows(&mut rows, count);
        }
        (rows, ticket)
    }

    /// Puts the Recycle Bin rows at their place by score.
    fn add_bin_rows(&self, rows: &mut Vec<Row>, query: &str, now: u64, icons: &Path) {
        let stats = lock(&self.shared.stats).clone();
        let icon = icons.join(index::icon_name(recycle::OPEN_KEY));
        for b in self.shared.bin.rows(query, &stats, now) {
            let at = rows.partition_point(|r| r.score >= b.score);
            rows.insert(at, Row {
                key: b.key.to_owned(),
                name: b.name.to_owned(),
                subtitle: recycle::subtitle(b.key, None),
                icon: Some(icon.clone()),
                score: b.score,
                is_new: false,
                loading: false,
            });
        }
    }

    /// Empties the bin with `empty`, which returns when the work is over. `Ok(false)`: there was
    /// nothing in it, so `empty` was not called.
    pub fn empty_bin(&self, empty: impl FnOnce() -> Result<(), String>) -> Result<bool, String> {
        let count = self.shared.bin_count.as_ref();
        let contents = count.and_then(|c| {
            let mut found = c.lookup();
            if matches!(found, Lookup::Known(Contents { items: 0, .. })) {
                // Something may have been deleted since: "already empty" needs a new count.
                c.forget();
                found = c.lookup();
            }
            match found {
                Lookup::Known(contents) => Some(contents),
                Lookup::Pending(ticket) => c.wait(&ticket, COUNT_WAIT, &|| false),
            }
        });
        if contents.is_some_and(|c| c.items == 0) {
            return Ok(false);
        }
        let done = empty();
        if let Some(c) = count {
            c.forget();
        }
        done.map(|()| true)
    }

    pub fn entry(&self, key: &str) -> Option<Entry> {
        self.shared
            .bin
            .entry(key)
            .or_else(|| lock(&self.shared.index).iter().find(|e| e.key == key).cloned())
    }

    /// Records a launch for the frecency and the per-query learning and saves the history.
    pub fn record_launch(&self, key: &str, query: &str) {
        let data = lock(&self.shared.cfg).data_dir.clone();
        let mut stats = lock(&self.shared.stats);
        stats.record(key, query, now_secs());
        if let Err(e) = cache::save_stats(&data, &stats) {
            crate::log_warn(&format!("cannot save the launch history: {e}"));
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.shared.tx.send(Trigger::Stop);
        #[cfg(windows)]
        {
            drop(lock(&self.watcher).take());
            drop(self.packages.take());
        }
        #[cfg(target_os = "linux")]
        drop(lock(&self.watcher).take());
        if let Some(t) = self.scanner.take() {
            let _ = t.join();
        }
    }
}

/// Puts the count into the bin rows, or marks them as loading and returns what to wait for.
/// Asks for no count when there is no bin row.
fn fill_bin_rows(rows: &mut [Row], count: &BinCount) -> Option<Ticket> {
    let is_bin = |r: &&mut Row| [recycle::OPEN_KEY, recycle::EMPTY_KEY].contains(&r.key.as_str());
    let mut bin: Vec<&mut Row> = rows.iter_mut().filter(is_bin).collect();
    if bin.is_empty() {
        return None;
    }
    match count.lookup() {
        Lookup::Known(contents) => {
            for row in &mut bin {
                row.subtitle = recycle::subtitle(&row.key, Some(contents));
            }
            None
        }
        Lookup::Pending(ticket) => {
            for row in &mut bin {
                row.loading = true;
            }
            Some(ticket)
        }
    }
}

fn scanner_loop(shared: &Arc<Shared>, rx: &mpsc::Receiver<Trigger>) {
    #[cfg(windows)]
    let _com = crate::platform::ComGuard::sta();
    loop {
        match rx.recv() {
            Ok(Trigger::Stop) | Err(_) => return,
            Ok(Trigger::Now) => {}
            Ok(Trigger::Debounced) => loop {
                let wait = lock(&shared.cfg).debounce;
                match rx.recv_timeout(wait) {
                    Ok(Trigger::Debounced) => {}
                    Ok(Trigger::Now) | Err(RecvTimeoutError::Timeout) => break,
                    Ok(Trigger::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                }
            },
        }
        scan(shared);
    }
}

#[cfg(windows)]
fn collect(cfg: &Config) -> Vec<RawItem> {
    crate::platform::collect(cfg)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn collect(_cfg: &Config) -> Vec<RawItem> {
    Vec::new()
}

#[cfg(windows)]
fn bin_contents() -> Option<recycle::Contents> {
    recycle::contents()
}

#[cfg(target_os = "linux")]
fn bin_contents() -> Option<recycle::Contents> {
    recycle::contents()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn bin_contents() -> Option<recycle::Contents> {
    None
}

#[cfg(windows)]
fn alias_fn(raw: &RawItem) -> Vec<String> {
    crate::platform::aliases(raw)
}

#[cfg(not(windows))]
fn alias_fn(_raw: &RawItem) -> Vec<String> {
    Vec::new()
}

/// One full scan: collect, merge with the known index (identity is kept), publish, save, then
/// extract the icons of entries that have none.
fn scan(shared: &Arc<Shared>) {
    let started = Instant::now();
    let cfg = lock(&shared.cfg).clone();
    #[cfg(not(target_os = "linux"))]
    let raw = collect(&cfg);
    #[cfg(target_os = "linux")]
    let (raw, extras) = crate::linux::apps::collect(&cfg);
    let old = Arc::clone(&lock(&shared.index));
    let first_build = !*lock(&shared.ready);
    let icons = cache::icons_dir(&cfg.data_dir);
    let ctx = AssembleCtx {
        old: &old,
        now: now_secs(),
        first_build,
        icons_dir: cfg.helper_exe.is_some().then_some(icons.as_path()),
    };
    #[cfg(not(target_os = "linux"))]
    let entries = index::assemble(raw, &ctx, &alias_fn);
    #[cfg(target_os = "linux")]
    let entries = {
        let mut entries = index::assemble(raw, &ctx, &alias_fn);
        crate::linux::apps::apply(&mut entries, &extras, &icons);
        entries
    };
    let count = entries.len();
    publish(shared, entries.clone(), &cfg.data_dir);
    crate::log_info(&format!("scan finished: {count} entries in {} ms", started.elapsed().as_millis()));
    *lock(&shared.last_scan) = Some(Instant::now());
    *lock(&shared.scans) += 1;

    #[cfg(not(target_os = "linux"))]
    if let Some(exe) = &cfg.helper_exe {
        extract_missing_icons(shared, exe, &cfg, entries);
    }
    // Drawn here: no helper process is needed on Linux.
    #[cfg(target_os = "linux")]
    if cfg.helper_exe.is_some() && crate::linux::apps::draw_icons(&extras, &icons) {
        let mut entries = entries;
        crate::linux::apps::apply(&mut entries, &extras, &icons);
        publish(shared, entries, &cfg.data_dir);
    }
}

/// What a program's row says under its name.
#[cfg(not(target_os = "linux"))]
fn second_line(e: &Entry) -> String {
    e.target.clone().unwrap_or_else(|| {
        if e.store { "Packaged app".to_owned() } else { e.launch.clone() }
    })
}

/// The path of a desktop file tells the user nothing.
#[cfg(target_os = "linux")]
fn second_line(e: &Entry) -> String {
    e.summary.clone().unwrap_or_default()
}

fn publish(shared: &Shared, entries: Vec<Entry>, data: &Path) {
    if let Err(e) = cache::save_index(data, &entries) {
        crate::log_warn(&format!("cannot save the index cache: {e}"));
    }
    *lock(&shared.index) = Arc::new(entries);
    *lock(&shared.ready) = true;
    shared.ready_cv.notify_all();
}

#[cfg(windows)]
fn extract_missing_icons(shared: &Shared, exe: &Path, cfg: &Config, mut entries: Vec<Entry>) {
    let data = cfg.data_dir.as_path();
    let dir = cache::icons_dir(data);
    let mut todo: Vec<(String, String)> = {
        let tried = lock(&shared.icons_tried);
        entries
            .iter()
            .filter(|e| e.icon.is_none() && !tried.contains(&e.key))
            .map(|e| {
                let src = if e.launch.starts_with("shell:") {
                    e.launch.clone()
                } else {
                    e.target.clone().unwrap_or_else(|| e.launch.clone())
                };
                (index::icon_name(&e.key), src)
            })
            .collect()
    };
    let bin_icon = index::icon_name(recycle::OPEN_KEY);
    if cfg.system_sources
        && !dir.join(&bin_icon).is_file()
        && lock(&shared.icons_tried).insert(recycle::OPEN_KEY.to_owned())
    {
        todo.push((bin_icon, recycle::LOCATION.to_owned()));
    }
    if todo.is_empty() {
        return;
    }
    lock(&shared.icons_tried).extend(entries.iter().filter(|e| e.icon.is_none()).map(|e| e.key.clone()));
    let started = Instant::now();
    if !crate::icons::extract_in_helper(exe, &todo, data, &dir) {
        crate::log_warn("the icon helper did not finish cleanly");
    }
    crate::log_info(&format!("icons: {} requested, helper took {} ms", todo.len(), started.elapsed().as_millis()));
    let mut changed = false;
    for e in &mut entries {
        if e.icon.is_none() {
            let name = index::icon_name(&e.key);
            if dir.join(&name).is_file() {
                e.icon = Some(name);
                changed = true;
            }
        }
    }
    if changed {
        // Keep entries that were published while we worked on icons: the scanner is the only
        // writer of the index, so there are none; publish the icon names as they are.
        publish(shared, entries, data);
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn extract_missing_icons(_: &Shared, _: &Path, _: &Config, _: Vec<Entry>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_search_deadline_covers_both_waits() {
        let ms = include_str!("../plugin.toml")
            .lines()
            .find_map(|l| l.strip_prefix("search_ms = "))
            .and_then(|v| v.trim().parse::<u64>().ok())
            .expect("search_ms in plugin.toml");
        assert!(Duration::from_millis(ms) > FIRST_INDEX_WAIT + COUNT_WAIT);
    }
}

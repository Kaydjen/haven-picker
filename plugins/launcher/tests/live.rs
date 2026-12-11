//! Live tests: a real engine watching a temporary folder (never the user's Start menu). No test
//! starts a program.
#![cfg(windows)]
#![allow(unsafe_code)] // creating a shortcut file needs the shell link COM object

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use launcher::engine::{Config, Engine};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IPersistFile,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{Interface, PCWSTR};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Creates a shortcut file; removed again when dropped, also when the test fails.
struct TempLnk(PathBuf);

impl TempLnk {
    fn create(path: &Path, target: &str) -> Self {
        // SAFETY: COM objects are created, used and released on this thread only.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).expect("shortcut setup");
            let t = wide(target);
            link.SetPath(PCWSTR(t.as_ptr())).expect("shortcut setup");
            let file: IPersistFile = link.cast().expect("shortcut setup");
            let p = wide(&path.to_string_lossy());
            file.Save(PCWSTR(p.as_ptr()), true).expect("shortcut setup");
            drop(file);
            drop(link);
            CoUninitialize();
        }
        Self(path.to_path_buf())
    }
}

impl Drop for TempLnk {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn config(data: &Path, folder: &Path) -> Config {
    Config {
        data_dir: data.to_path_buf(),
        folders: vec![folder.to_path_buf()],
        system_sources: false,
        debounce: Duration::from_secs(2),
        helper_exe: None,
    }
}

fn wait_for(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    f()
}

const NOTEPAD: &str = r"C:\Windows\System32\notepad.exe";

#[test]
fn new_shortcut_appears_and_disappears_and_cache_serves_at_start() {
    let watched = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let engine = Engine::start(config(data.path(), watched.path()));
    assert!(wait_for(Duration::from_secs(5), || engine.scans_done() >= 1), "first scan");
    assert!(engine.search("zebrafinch", 8).is_empty());

    let lnk = TempLnk::create(&watched.path().join("Zebrafinch Probe.lnk"), NOTEPAD);
    let started = Instant::now();
    let found = wait_for(Duration::from_secs(5), || !engine.search("zebrafinch", 8).is_empty());
    assert!(found, "the new shortcut was not found within 5 s");
    eprintln!("shortcut visible after {:?}", started.elapsed());
    let rows = engine.search("zebrafinch", 8);
    assert_eq!(rows[0].name, "Zebrafinch Probe");
    assert!(rows[0].is_new, "added after the first build, so it carries the new mark");

    // A second engine on the same data folder answers from the cache before any scan.
    drop(engine);
    let second = Engine::start(config(data.path(), watched.path()));
    assert!(!second.search("zebrafinch", 8).is_empty(), "answered from the cache at once");
    assert!(!second.search("зебрафинч", 8).is_empty(), "transliteration finds it too");

    drop(lnk);
    let gone = wait_for(Duration::from_secs(6), || second.search("zebrafinch", 8).is_empty());
    assert!(gone, "the removed shortcut still shows");
}

#[test]
fn entries_of_the_first_build_are_never_new() {
    let watched = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let _lnk = TempLnk::create(&watched.path().join("Quokka Tool.lnk"), NOTEPAD);
    let engine = Engine::start(config(data.path(), watched.path()));
    let rows = {
        assert!(wait_for(Duration::from_secs(5), || engine.scans_done() >= 1));
        engine.search("quokka", 8)
    };
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].is_new);
    let key = rows[0].key.clone();
    drop(engine);
    // The identity (key) survives a restart.
    let again = Engine::start(config(data.path(), watched.path()));
    assert!(wait_for(Duration::from_secs(5), || again.scans_done() >= 1));
    assert_eq!(again.search("quokka", 8)[0].key, key);
}

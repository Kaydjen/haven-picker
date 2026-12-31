#![allow(
    clippy::unwrap_used,
    clippy::format_push_string,
    clippy::format_collect,
    clippy::needless_range_loop
)]

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use haven_api::{IssueKind, Os};
use haven_config::io::{
    ConfigDirs, ConfigEvent, Env, Source, atomic_write, load, resolve_config_dir, watch,
};
use haven_config::{STARTER_CONFIG_TOML, builtin_default};
use tempfile::tempdir;

#[test]
fn first_run_writes_the_starter_config_and_last_good() {
    let tmp = tempdir().unwrap();
    let dirs = ConfigDirs::new(tmp.path().join("haven"));
    let loaded = load(&dirs, Os::Windows);
    assert_eq!(loaded.source, Source::ConfigFile);
    assert!(loaded.issues.is_empty(), "{:?}", loaded.issues);
    assert_eq!(
        fs::read_to_string(dirs.config_file()).unwrap(),
        STARTER_CONFIG_TOML
    );
    assert_eq!(
        fs::read_to_string(dirs.last_good_file()).unwrap(),
        STARTER_CONFIG_TOML
    );
    assert!(STARTER_CONFIG_TOML.contains("YOUR settings"));
}

#[test]
fn fallback_order_config_then_last_good_then_builtin() {
    let tmp = tempdir().unwrap();
    let dirs = ConfigDirs::new(tmp.path());

    // 1. good config.toml
    let good = "[menus.mine]\nhotkey = \"Ctrl+F1\"\n".to_owned()
        + &(0..4).map(|i| format!("[[menus.mine.slots]]\nid = \"s{i}\"\naction = {{ type = \"open\", target = \"t\" }}\n")).collect::<String>();
    fs::write(dirs.config_file(), &good).unwrap();
    let l = load(&dirs, Os::Windows);
    assert_eq!(l.source, Source::ConfigFile);
    assert!(l.config.menus.contains_key("mine"));

    // 2. broken config.toml -> last good
    fs::write(dirs.config_file(), "[menus.mine\n").unwrap();
    let l = load(&dirs, Os::Windows);
    assert_eq!(l.source, Source::LastGood);
    assert!(l.config.menus.contains_key("mine"));
    assert!(l.issues.iter().any(|i| i.kind == IssueKind::Syntax));
    assert!(l.issues.iter().any(|i| i.kind == IssueKind::Fallback));
    // the broken file did not overwrite the last good copy
    assert_eq!(fs::read_to_string(dirs.last_good_file()).unwrap(), good);

    // 3. type error is also a rejection
    fs::write(dirs.config_file(), "[tuning]\ntap_ms = \"x\"\n").unwrap();
    assert_eq!(load(&dirs, Os::Windows).source, Source::LastGood);

    // 4. last good broken too -> built-in menu
    fs::write(dirs.last_good_file(), "garbage = = =").unwrap();
    let l = load(&dirs, Os::Windows);
    assert_eq!(l.source, Source::BuiltIn);
    assert_eq!(l.config, builtin_default());

    // 5. no last good at all
    fs::remove_file(dirs.last_good_file()).unwrap();
    assert_eq!(load(&dirs, Os::Windows).source, Source::BuiltIn);

    // 6. fixed again -> back to the file, last good refreshed
    fs::write(dirs.config_file(), &good).unwrap();
    assert_eq!(load(&dirs, Os::Windows).source, Source::ConfigFile);
    assert_eq!(fs::read_to_string(dirs.last_good_file()).unwrap(), good);
}

#[test]
fn menu_level_problems_do_not_trigger_fallback() {
    let tmp = tempdir().unwrap();
    let dirs = ConfigDirs::new(tmp.path());
    fs::write(dirs.config_file(), "[menus.tiny]\n").unwrap();
    let l = load(&dirs, Os::Windows);
    assert_eq!(l.source, Source::ConfigFile);
    assert!(l.config.menus["tiny"].disabled.is_some());
}

#[test]
fn atomic_write_replaces_without_leaving_temp_files() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("sub").join("file.toml");
    atomic_write(&path, b"one").unwrap();
    atomic_write(&path, b"two").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"two");
    let names: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["file.toml"]);
}

#[test]
fn config_dir_resolution_order() {
    let env = Env {
        haven_config: Some("/env".into()),
        appdata: Some("/appdata".into()),
        xdg_config_home: Some("/xdg".into()),
        home: Some("/home/u".into()),
        exe_dir: None,
    };
    let explicit = PathBuf::from("/explicit");
    assert_eq!(
        resolve_config_dir(Some(&explicit), &env, Os::Windows).unwrap(),
        explicit
    );
    assert_eq!(
        resolve_config_dir(None, &env, Os::Windows).unwrap(),
        PathBuf::from("/env")
    );
    let env = Env {
        haven_config: None,
        ..env
    };
    assert_eq!(
        resolve_config_dir(None, &env, Os::Windows).unwrap(),
        PathBuf::from("/appdata").join("haven")
    );
    assert_eq!(
        resolve_config_dir(None, &env, Os::Linux).unwrap(),
        PathBuf::from("/xdg").join("haven")
    );
    let env = Env {
        xdg_config_home: None,
        ..env
    };
    assert_eq!(
        resolve_config_dir(None, &env, Os::Linux).unwrap(),
        PathBuf::from("/home/u/.config").join("haven")
    );
    let env = Env {
        appdata: None,
        home: None,
        ..env
    };
    assert!(resolve_config_dir(None, &env, Os::Windows).is_err());
}

#[test]
fn portable_dir_next_to_the_exe_wins_over_the_os_default() {
    let tmp = tempdir().unwrap();
    fs::create_dir(tmp.path().join("portable")).unwrap();
    let env = Env {
        appdata: Some("/appdata".into()),
        exe_dir: Some(tmp.path().to_owned()),
        ..Env::default()
    };
    assert_eq!(
        resolve_config_dir(None, &env, Os::Windows).unwrap(),
        tmp.path().join("portable")
    );
}

fn drain(rx: &std::sync::mpsc::Receiver<ConfigEvent>, wait: Duration) -> usize {
    let end = Instant::now() + wait;
    let mut n = 0;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        if rx.recv_timeout(left).is_ok() {
            n += 1;
        }
    }
    n
}

#[test]
fn watcher_debounces_temp_and_rename_saves() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("config.toml"), "version = 1\n").unwrap();
    let (_w, rx) = watch(dir, Duration::from_millis(250)).unwrap();

    // An editor save: write a temp file, rename it over config.toml; repeated quickly.
    for i in 0..4 {
        let tmp_file = dir.join(format!(".config.toml.{i}.swp"));
        fs::write(&tmp_file, format!("version = 1\n# {i}\n")).unwrap();
        fs::rename(&tmp_file, dir.join("config.toml")).unwrap();
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        ConfigEvent::Changed
    );
    // The burst produced exactly one event.
    assert_eq!(drain(&rx, Duration::from_millis(800)), 0);

    // A later, separate save produces another one.
    fs::write(dir.join("config.toml"), "version = 1\n# later\n").unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        ConfigEvent::Changed
    );
}

#[test]
fn watcher_ignores_other_files() {
    let tmp = tempdir().unwrap();
    let (_w, rx) = watch(tmp.path(), Duration::from_millis(100)).unwrap();
    fs::write(tmp.path().join("notes.txt"), "x").unwrap();
    fs::write(tmp.path().join("config.toml.tmp"), "x").unwrap();
    assert_eq!(drain(&rx, Duration::from_millis(600)), 0);
}

#[test]
fn watcher_sees_the_file_being_created() {
    let tmp = tempdir().unwrap();
    let (_w, rx) = watch(tmp.path(), Duration::from_millis(100)).unwrap();
    fs::write(tmp.path().join("config.toml"), "version = 1\n").unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        ConfigEvent::Changed
    );
}

#[test]
fn a_lost_config_does_not_take_the_last_good_copy_with_it() {
    let tmp = tempdir().unwrap();
    let dirs = ConfigDirs::new(tmp.path());
    let own = format!("{STARTER_CONFIG_TOML}\n# my own menus\n");
    fs::write(dirs.config_file(), &own).unwrap();
    load(&dirs, Os::Linux);
    fs::remove_file(dirs.config_file()).unwrap();

    let l = load(&dirs, Os::Linux);
    assert_eq!(l.source, Source::ConfigFile);
    assert!(l.issues.iter().any(|i| i.to_string().contains("earlier settings")), "{:?}", l.issues);
    // Also at the next start.
    let l = load(&dirs, Os::Linux);
    assert!(l.issues.is_empty(), "{:?}", l.issues);
    assert_eq!(fs::read_to_string(dirs.last_good_file()).unwrap(), own);

    // Settings made since then are kept as ever.
    let new = format!("{STARTER_CONFIG_TOML}\n# new menus\n");
    fs::write(dirs.config_file(), &new).unwrap();
    load(&dirs, Os::Linux);
    assert_eq!(fs::read_to_string(dirs.last_good_file()).unwrap(), new);
}

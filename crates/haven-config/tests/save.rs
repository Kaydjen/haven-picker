//! `save`: what reaches the disk, and that nothing changes when it fails.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use haven_api::{Os, Severity};
use haven_config::STARTER_CONFIG_TOML as STARTER;
use haven_config::edit::{Edit, EditError, Seg, Val};
use haven_config::io::ConfigDirs;
use haven_config::save::{BACKUP_FILE, SaveError, save};

fn setup() -> (tempfile::TempDir, ConfigDirs) {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = ConfigDirs::new(tmp.path());
    fs::write(dirs.config_file(), STARTER).unwrap();
    (tmp, dirs)
}

fn set(menu_key: &str, value: Val) -> Vec<Edit> {
    vec![Edit::Set {
        path: vec!["menus".into(), "main".into(), menu_key.into()],
        value,
    }]
}

fn change() -> Vec<Edit> {
    set("scale", Val::Float(1.5))
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_change_is_written_and_the_first_one_keeps_a_backup() {
    let (tmp, dirs) = setup();
    let first = save(&dirs, Os::Linux, STARTER, &change()).unwrap();
    assert_eq!(read(&dirs.config_file()), first.text);
    assert_ne!(first.text, STARTER);
    assert_eq!(read(&dirs.backup_file()), STARTER);

    let second = save(
        &dirs,
        Os::Linux,
        &first.text,
        &set("centre", Val::Str("music".into())),
    )
    .unwrap();
    assert_eq!(read(&dirs.config_file()), second.text);
    assert_eq!(read(&dirs.backup_file()), STARTER);
    assert_eq!(names(tmp.path()), ["config.toml", "state"]);
    assert_eq!(names(&dirs.state_dir()), [BACKUP_FILE]);
}

#[test]
fn a_change_that_changes_nothing_writes_nothing() {
    let (tmp, dirs) = setup();
    let saved = save(&dirs, Os::Linux, STARTER, &[]).unwrap();
    assert_eq!(saved.text, STARTER);
    assert_eq!(names(tmp.path()), ["config.toml"]);
}

#[track_caller]
fn untouched(dirs: &ConfigDirs, content: &str) {
    assert_eq!(read(&dirs.config_file()), content);
    assert_eq!(names(&dirs.config_dir), ["config.toml"]);
}

#[test]
fn a_change_from_outside_is_returned_and_kept() {
    let (_tmp, dirs) = setup();
    let outside = format!("{STARTER}# mine\n");
    fs::write(dirs.config_file(), &outside).unwrap();
    let error = save(&dirs, Os::Linux, STARTER, &change()).unwrap_err();
    assert!(
        matches!(&error, SaveError::ChangedOutside { text } if *text == outside),
        "{error:?}"
    );
    untouched(&dirs, &outside);
}

#[test]
fn a_broken_file_is_reported_with_its_line() {
    let (_tmp, dirs) = setup();
    let broken = "version = 1\nmenus = [\n";
    fs::write(dirs.config_file(), broken).unwrap();
    let error = save(&dirs, Os::Linux, broken, &change()).unwrap_err();
    let SaveError::Broken { issues } = error else {
        panic!("{error:?}");
    };
    assert!(issues[0].line.is_some(), "{issues:?}");
    untouched(&dirs, broken);
}

#[test]
fn a_change_haven_would_refuse_or_dim_is_not_written() {
    let (_tmp, dirs) = setup();
    let remove_slot = |index| Edit::Remove {
        path: vec![
            "menus".into(),
            "main".into(),
            "slots".into(),
            Seg::Index(index),
        ],
    };
    for edits in [
        // the file would not load
        set("scale", Val::Str("big".into())),
        set("centre", Val::Str("clock".into())),
        // the menu would be dimmed: too few items
        vec![remove_slot(0), remove_slot(0)],
        // a value that is ignored
        vec![Edit::Set {
            path: vec!["theme".into(), "color".into(), "accent".into()],
            value: Val::Str("reddish".into()),
        }],
    ] {
        let error = save(&dirs, Os::Linux, STARTER, &edits).unwrap_err();
        let SaveError::Rejected { issues } = error else {
            panic!("{edits:?}: {error:?}");
        };
        assert!(!issues.is_empty(), "{edits:?}");
        untouched(&dirs, STARTER);
    }
    let error = save(&dirs, Os::Linux, STARTER, &[remove_slot(99)]).unwrap_err();
    assert!(
        matches!(error, SaveError::Edit(EditError::NotFound(_))),
        "{error:?}"
    );
    untouched(&dirs, STARTER);
}

#[test]
fn problems_that_were_there_before_do_not_block() {
    let (_tmp, dirs) = setup();
    // A second menu with no items is dimmed, and an unknown key is warned about.
    let text = format!("{STARTER}\n[menus.broken]\nhotkey = \"F9\"\nmystery = 1\n");
    fs::write(dirs.config_file(), &text).unwrap();
    let saved = save(&dirs, Os::Linux, &text, &change()).unwrap();
    assert!(saved.issues.iter().any(|i| i.severity == Severity::Error));
    // Also when that menu gets a new name.
    let rename = Edit::RenameMenu {
        from: "broken".into(),
        to: "still".into(),
    };
    save(&dirs, Os::Linux, &saved.text, &[rename]).unwrap();
}

#[test]
fn a_read_only_file_is_left_alone() {
    let (_tmp, dirs) = setup();
    let file = dirs.config_file();
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    let error = save(&dirs, Os::Linux, STARTER, &change()).unwrap_err();
    assert!(matches!(error, SaveError::ReadOnly { .. }), "{error:?}");
    untouched(&dirs, STARTER);
}

#[cfg(unix)]
#[test]
fn a_read_only_folder_is_reported() {
    use std::os::unix::fs::PermissionsExt;

    let (tmp, dirs) = setup();
    // With and without the backup already there.
    for backed_up in [false, true] {
        if backed_up {
            fs::create_dir(dirs.state_dir()).unwrap();
            fs::write(dirs.backup_file(), "old").unwrap();
        }
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o555)).unwrap();
        // Root writes anyway; nothing to check then.
        let root = fs::write(tmp.path().join("probe"), "").is_ok();
        let result = (!root).then(|| save(&dirs, Os::Linux, STARTER, &change()));
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let Some(result) = result else { return };
        let error = result.unwrap_err();
        assert!(matches!(error, SaveError::ReadOnly { .. }), "{error:?}");
        assert_eq!(read(&dirs.config_file()), STARTER);
        let left = names(tmp.path());
        assert!(
            left.iter().all(|n| n == "config.toml" || n == "state"),
            "{left:?}"
        );
    }
    assert_eq!(read(&dirs.backup_file()), "old");
}

#[cfg(unix)]
#[test]
fn a_link_stays_a_link_and_permissions_are_kept() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let target = elsewhere.path().join("mine.toml");
    fs::write(&target, STARTER).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    let dirs = ConfigDirs::new(tmp.path());
    symlink(&target, dirs.config_file()).unwrap();

    let saved = save(&dirs, Os::Linux, STARTER, &change()).unwrap();
    assert!(
        fs::symlink_metadata(dirs.config_file())
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(dirs.config_file()).unwrap(), target);
    assert_eq!(read(&target), saved.text);
    for file in [target.clone(), dirs.backup_file()] {
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{}", file.display());
    }
    assert_eq!(names(elsewhere.path()), ["mine.toml"]);
}

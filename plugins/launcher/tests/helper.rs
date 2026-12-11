//! The icon helper process on a real program file (reads the icon, starts nothing).
#![cfg(windows)]

use std::process::Command;

#[test]
fn helper_writes_a_png_icon() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("icons");
    let list = dir.path().join("list.txt");
    std::fs::write(&list, "notepad.png\tC:\\Windows\\System32\\notepad.exe\nmissing.png\tC:\\no\\such\\file.exe\n")
        .unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_launcher-plugin"))
        .arg("--extract-icons")
        .arg(&list)
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success());
    let png = std::fs::read(out.join("notepad.png")).unwrap();
    assert_eq!(&png[1..4], b"PNG");
    assert!(!out.join("missing.png").exists());
    assert!(!out.join("notepad.tmp").exists());
}

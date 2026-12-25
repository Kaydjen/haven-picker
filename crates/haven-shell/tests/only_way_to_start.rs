//! Guards the rule of this crate: nothing else in haven starts programs for the user. A new way of
//! starting something fails here until it is either moved into `haven-shell` or, when it starts
//! haven's own helper, added to the list with the reason.

use std::fs;
use std::path::Path;

const STARTS: [&str; 4] = ["Command::new", "CreateProcess", "ShellExecute", "WinExec"];

/// Files that may start processes, and what they start.
const ALLOWED: [&str; 7] = [
    "crates/haven-host/src/process.rs",  // haven's plugins (they end with haven)
    "crates/haven-app/src/guard_win.rs", // haven's guard and haven itself
    "crates/haven-app/src/guard_linux.rs", // the same on Linux
    // `haven play`: the game is its own child, waited for; `systemctl` for haven's unit.
    "crates/haven-app/src/play_linux.rs",
    "crates/haven-app/src/play_win.rs", // the same on Windows; `schtasks` for haven's task
    "plugins/launcher/src/icons.rs",     // the launcher's own icon helper
    "crates/haven-testkit/src/fake_plugin.rs", // test build of a fake plugin
];

fn check(dir: &Path, root: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(dir).expect("source folder") {
        let path = entry.expect("entry").path();
        let name = path.strip_prefix(root).expect("inside").to_string_lossy().replace('\\', "/");
        if path.is_dir() {
            let skip = ["target", "tests", "haven-shell"];
            if !path.file_name().is_some_and(|n| skip.iter().any(|s| n == *s)) {
                check(&path, root, found);
            }
        } else if path.extension().is_some_and(|e| e == "rs") && !ALLOWED.contains(&name.as_str()) {
            let text = fs::read_to_string(&path).expect("source file");
            // Unit tests at the end of a file and comments may mention anything.
            let code = text.split("#[cfg(test)]").next().unwrap_or_default();
            let code = code.split("#[cfg(all(test").next().unwrap_or_default();
            for (n, line) in code.lines().enumerate() {
                if !line.trim_start().starts_with("//") && STARTS.iter().any(|s| line.contains(s)) {
                    found.push(format!("{name}:{}: {}", n + 1, line.trim()));
                }
            }
        }
    }
}

#[test]
fn only_haven_shell_starts_programs_for_the_user() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("root");
    let mut found = Vec::new();
    check(&root.join("crates"), &root, &mut found);
    check(&root.join("plugins/launcher"), &root, &mut found);
    assert!(found.is_empty(), "start programs through haven-shell:\n{}", found.join("\n"));
}

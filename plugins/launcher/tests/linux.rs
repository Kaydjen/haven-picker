//! The index and the launching on Linux, on sample folders. Nothing here reads or writes the
//! user's own applications, settings or Trash.

#![cfg(target_os = "linux")]
// The helpers that set up the samples may panic like the tests do.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use launcher::engine::{Config, Engine};
use launcher::linux::Dirs;
use launcher::linux::apps::{self, collect_in};
use launcher::linux::icons::{Finder, draw};
use launcher::linux::launch;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn program(path: &Path, script: &str) {
    write(path, &format!("#!/bin/sh\n{script}\n"));
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn entry(exec: &str, more: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nExec={exec}\n{more}\n")
}

struct Sample {
    root: tempfile::TempDir,
    env: HashMap<&'static str, String>,
}

impl Sample {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let at = |p: &str| root.path().join(p).to_string_lossy().into_owned();
        let env = HashMap::from([
            ("HOME", at("home")),
            ("XDG_DATA_HOME", at("data")),
            ("XDG_DATA_DIRS", at("system")),
            ("XDG_CONFIG_HOME", at("config")),
            ("XDG_CONFIG_DIRS", at("etc")),
            ("XDG_STATE_HOME", at("state")),
            ("FLATPAK_SYSTEM_DIR", at("flatpak")),
            ("XDG_CURRENT_DESKTOP", "KDE".to_owned()),
            ("LANG", "ru_RU.UTF-8".to_owned()),
            ("LANGUAGE", String::new()),
            ("LC_ALL", String::new()),
            ("LC_MESSAGES", String::new()),
            ("PATH", format!("{}:/usr/bin:/bin", at("bin"))),
        ]);
        Self { root, env }
    }

    fn path(&self, p: &str) -> PathBuf {
        self.root.path().join(p)
    }

    fn dirs(&self) -> Dirs {
        Dirs::from(&|name| self.env.get(name).cloned())
    }

    fn file(&self, p: &str, text: &str) -> PathBuf {
        let path = self.path(p);
        write(&path, text);
        path
    }
}

fn names(sample: &Sample) -> Vec<(String, String)> {
    apps::find(&sample.dirs())
        .into_iter()
        .map(|(id, _, app)| (id, app.name))
        .collect()
}

#[test]
fn folders_in_order_of_precedence_with_flatpak_exports() {
    let s = Sample::new();
    s.file("data/applications/a.desktop", &entry("true", "Name=Mine"));
    s.file(
        "system/applications/a.desktop",
        &entry("true", "Name=Theirs"),
    );
    s.file(
        "system/applications/kde/b.desktop",
        &entry("true", "Name=Sub folder"),
    );
    // The same id as the one in the subfolder.
    s.file(
        "data/flatpak/exports/share/applications/kde-b.desktop",
        &entry("true", "Name=Later"),
    );
    s.file(
        "data/flatpak/exports/share/applications/user.desktop",
        &entry("true", "Name=User flatpak"),
    );
    s.file(
        "flatpak/exports/share/applications/sys.desktop",
        &entry("true", "Name=System flatpak"),
    );
    let found = names(&s);
    let want = [
        ("a.desktop", "Mine"),
        ("kde-b.desktop", "Sub folder"),
        ("user.desktop", "User flatpak"),
        ("sys.desktop", "System flatpak"),
    ];
    assert_eq!(found, want.map(|(a, b)| (a.to_owned(), b.to_owned())));
}

#[test]
fn entries_that_are_not_for_this_menu_are_left_out() {
    let s = Sample::new();
    let out = [
        ("hidden", "Hidden=true"),
        ("nodisplay", "NoDisplay=true"),
        ("gnome", "OnlyShowIn=GNOME;"),
        ("not-kde", "NotShowIn=KDE;"),
        ("try", "TryExec=no-such-program-here"),
    ];
    for (id, line) in out {
        s.file(
            &format!("data/applications/{id}.desktop"),
            &entry("true", &format!("Name={id}\n{line}")),
        );
        // A hidden entry hides the system one too.
        s.file(
            &format!("system/applications/{id}.desktop"),
            &entry("true", "Name=below"),
        );
    }
    s.file(
        "data/applications/link.desktop",
        "[Desktop Entry]\nType=Link\nName=Link\nURL=x\n",
    );
    s.file(
        "data/applications/none.desktop",
        "[Desktop Entry]\nType=Application\nName=No exec\n",
    );
    s.file(
        "data/applications/kde.desktop",
        &entry("true", "Name=Help\nOnlyShowIn=KDE;\nTryExec=sh"),
    );
    assert_eq!(names(&s), [("kde.desktop".to_owned(), "Help".to_owned())]);
}

#[test]
fn names_are_translated_and_the_english_ones_still_found() {
    let s = Sample::new();
    s.file(
        "data/applications/files.desktop",
        &entry(
            "true %U",
            "Name=Files\nName[ru]=Файлы\nName[uk]=Файли\nGenericName=File Manager\n\
             GenericName[ru]=Диспетчер файлов\nKeywords=folder;browse;\nKeywords[ru]=папка;",
        ),
    );
    let (items, extras) = collect_in(&config(&s, Vec::new(), true), &s.dirs());
    assert_eq!(items[0].name, "Файлы");
    for alias in ["Files", "Файли", "File Manager", "Диспетчер файлов"] {
        assert!(
            items[0].aliases.iter().any(|a| a == alias),
            "{alias}: {:?}",
            items[0].aliases
        );
    }
    assert_eq!(
        extras["desktop:files.desktop"].keywords,
        ["folder", "browse", "папка"]
    );
}

fn config(s: &Sample, folders: Vec<PathBuf>, system_sources: bool) -> Config {
    Config {
        data_dir: s.path("cache"),
        folders,
        system_sources,
        debounce: Duration::from_millis(100),
        helper_exe: None,
    }
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn changes_in_the_users_folders_are_picked_up() {
    let s = Sample::new();
    let folder = s.path("programs");
    // Not there when the watching starts.
    let engine = Engine::start(config(&s, vec![folder.clone()], false));
    wait_for("first scan", || engine.scans_done() > 0);
    let found = |q: &str| engine.search(q, 8).iter().any(|r| r.name.starts_with(q));

    program(&folder.join("zeta-tool"), "exit 0");
    wait_for("a new folder with a program", || found("zeta"));
    program(&folder.join("sub/omega-tool"), "exit 0");
    wait_for("a program in a subfolder", || found("omega"));
    write(
        &folder.join("kappa.desktop"),
        &entry("true", "Name=Kappa\nKeywords=sigma;"),
    );
    wait_for("a desktop file", || found("Kappa"));
    assert_eq!(
        engine.search("sigm", 8).first().map(|r| r.name.clone()),
        Some("Kappa".to_owned())
    );
    write(&folder.join("kappa.desktop"), &entry("true", "Name=Lambda"));
    wait_for("a changed desktop file", || {
        found("Lambda") && !found("Kappa")
    });
    fs::remove_dir_all(&folder).unwrap();
    wait_for("the folder gone", || engine.is_empty() || !found("zeta"));
    program(&folder.join("theta-tool"), "exit 0");
    wait_for("the folder back", || found("theta"));
}

#[test]
fn icons_come_from_the_current_theme_then_breeze_hicolor_and_pixmaps() {
    let s = Sample::new();
    let theme = |name: &str, dirs: &[(&str, u32)]| {
        let list = dirs.iter().map(|d| d.0).collect::<Vec<_>>().join(",");
        let mut text = format!("[Icon Theme]\nName={name}\nDirectories={list}\n");
        for (dir, size) in dirs {
            writeln!(text, "[{dir}]\nSize={size}\nType=Fixed").unwrap();
        }
        s.file(&format!("system/icons/{name}/index.theme"), &text);
    };
    theme("mine", &[("16", 16), ("64", 64), ("32", 32)]);
    theme("breeze", &[("32", 32)]);
    theme("hicolor", &[("32", 32)]);
    s.file("config/kdeglobals", "[Icons]\nTheme=mine\n");
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#f00"/></svg>"##;
    let files = [
        "icons/mine/16/both.svg",
        "icons/mine/32/both.svg",
        "icons/mine/64/big.svg",
        "icons/mine/16/big.svg",
        "icons/breeze/32/both.svg",
        "icons/breeze/32/from-breeze.svg",
        "icons/hicolor/32/from-hicolor.svg",
        "pixmaps/loose.svg",
    ];
    for f in files {
        s.file(&format!("system/{f}"), svg);
    }
    let finder = Finder::new(&s.dirs());
    let at = |p: &str| Some(s.path("system").join(p));
    assert_eq!(finder.find("both"), at("icons/mine/32/both.svg"));
    assert_eq!(finder.find("big"), at("icons/mine/64/big.svg"));
    assert_eq!(
        finder.find("from-breeze"),
        at("icons/breeze/32/from-breeze.svg")
    );
    assert_eq!(
        finder.find("from-hicolor.png"),
        at("icons/hicolor/32/from-hicolor.svg")
    );
    assert_eq!(finder.find("loose"), at("pixmaps/loose.svg"));
    assert_eq!(finder.find("missing"), None);

    let png = s.path("out.png");
    assert!(draw(&finder.find("both").unwrap(), &png));
    let decoder = png::Decoder::new(fs::File::open(&png).unwrap());
    let mut reader = decoder.read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((info.width, info.height), (32, 32));
    assert_eq!(pixels[..4], [255, 0, 0, 255]);
    // A PNG icon is drawn again at the same size.
    assert!(draw(&png, &s.path("again.png")));
    assert!(!draw(
        &s.file("broken.png", "no picture"),
        &s.path("no.png")
    ));
}

#[test]
fn a_desktop_file_becomes_a_command() {
    let s = Sample::new();
    program(&s.path("bin/my-term"), "exit 0");
    let file = s.file(
        "data/applications/t.desktop",
        &entry(
            r#""/opt/a b/run" --title %c %F"#,
            &format!("Name=T\nTerminal=true\nPath={}", s.path("data").display()),
        ),
    );
    let run = |s: &Sample| launch::command(&file, &s.dirs()).unwrap();
    // Nothing set, or a terminal that is not installed: konsole.
    assert_eq!(run(&s).program, "konsole");
    s.file(
        "etc/kdeglobals",
        "[General]\nTerminalApplication=no-such-terminal\n",
    );
    assert_eq!(run(&s).program, "konsole");
    s.file(
        "config/kdeglobals",
        "[General]\nTerminalApplication=my-term --hold\n",
    );
    let command = run(&s);
    assert_eq!(command.program, "my-term");
    assert_eq!(
        command.args,
        ["--hold", "-e", "/opt/a b/run", "--title", "T"]
    );
    assert_eq!(
        command.cwd,
        Some(s.path("data").to_string_lossy().into_owned())
    );
}

/// A running plugin process, spoken to as haven does it.
struct Plugin {
    child: std::process::Child,
    lines: std::sync::mpsc::Receiver<String>,
}

impl Plugin {
    fn start(s: &Sample) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_launcher-plugin"))
            .envs(&s.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        thread::spawn(move || {
            BufReader::new(out)
                .lines()
                .map_while(Result::ok)
                .try_for_each(|l| tx.send(l))
        });
        Self { child, lines }
    }

    fn send(&mut self, message: &str) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{message}").unwrap();
    }

    /// The first line with `part` in it.
    fn line_with(&self, part: &str) -> String {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(20))
                .expect(part);
            if line.contains(part) {
                return line;
            }
        }
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_plugin_finds_a_program_and_starts_it() {
    let s = Sample::new();
    let marker = s.path("started here");
    program(
        &s.path("bin/sample-app"),
        "printf '%s\\n' \"$PWD\" \"$@\" > \"$1.part\" && mv \"$1.part\" \"$1\"",
    );
    s.file(
        "system/icons/hicolor/index.theme",
        "[Icon Theme]\nName=h\nDirectories=32\n[32]\nSize=32\n",
    );
    s.file(
        "system/icons/hicolor/32/sample.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32"/></svg>"#,
    );
    s.file(
        "system/applications/sample.desktop",
        &entry(
            &format!(r#"sample-app "{}" "two words" %U"#, marker.display()),
            &format!(
                "Name=Sample App\nIcon=sample\nPath={}",
                s.path("system").display()
            ),
        ),
    );

    let mut plugin = Plugin::start(&s);
    plugin.send(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":0,"host_version":"0.1.0","locale":"ru","plugin_dir":".","settings":{}}}"#,
    );
    plugin.line_with(r#""id":1"#);
    let cache = s.path("state/haven/launcher");
    let mut search = 1;
    // The row, once the first scan and the drawing of its icon are done.
    let row = loop {
        search += 1;
        assert!(search < 500, "no row with an icon");
        plugin.send(&format!(
            r#"{{"jsonrpc":"2.0","id":{search},"method":"search.query","params":{{"search_id":{search},"query":"sample","limit":5}}}}"#
        ));
        let line = plugin.line_with("");
        if line.contains("Sample App") && line.contains(".png") {
            break line;
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert!(row.contains("desktop:sample.desktop"), "{row}");
    assert!(cache.join("index.json").is_file() || fs::read_dir(&cache).unwrap().next().is_some());

    plugin.send(
        r#"{"jsonrpc":"2.0","id":1000,"method":"action.invoke","params":{"action":"launch","params":{"id":"desktop:sample.desktop","q":"sample"}}}"#,
    );
    let answer = plugin.line_with(r#""id":1000"#);
    assert!(answer.contains("\"ok\":true"), "{answer}");
    wait_for("the program started", || marker.is_file());
    let said = fs::read_to_string(&marker).unwrap();
    let want =
        [s.path("system"), marker.clone(), "two words".into()].map(|p| p.display().to_string());
    assert_eq!(said.lines().collect::<Vec<_>>(), want);
}

/// What the index finds on this computer: counts only. Run with `--ignored --nocapture`.
#[test]
#[ignore = "reads the applications of this computer"]
fn the_programs_of_this_computer() {
    let dirs = Dirs::from_env();
    let apps = apps::find(&dirs);
    let resolved = |flatpak: bool| {
        apps.iter()
            .filter(|(_, path, app)| {
                app.flatpak == flatpak
                    && launch::command(path, &dirs)
                        .is_ok_and(|c| apps::find_program(&c.program, &dirs.path).is_some())
            })
            .count()
    };
    let flatpak = apps.iter().filter(|a| a.2.flatpak).count();
    let finder = Finder::new(&dirs);
    let out = tempfile::tempdir().unwrap();
    let drawn = apps
        .iter()
        .enumerate()
        .filter(|(i, (_, _, app))| {
            app.icon
                .as_deref()
                .and_then(|n| finder.find(n))
                .is_some_and(|f| draw(&f, &out.path().join(format!("{i}.png"))))
        })
        .count();
    println!(
        "programs: {}, native: {} ({} with a program that exists), flatpak: {flatpak} ({}), with an icon: {drawn}",
        apps.len(),
        apps.len() - flatpak,
        resolved(false),
        resolved(true),
    );
    assert!(resolved(false) > 0);
    assert!(flatpak == 0 || resolved(true) > 0);
}

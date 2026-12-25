//! Whether a program looks like a game. Nothing on Linux says so for certain; Steam, Wine and
//! the desktop entries give the signs.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// The window asked about last, with the answer: the same one is asked about again and again.
static LAST: Mutex<Option<(u32, String, bool)>> = Mutex::new(None);

pub(super) fn is_game(pid: u32, exe: &str, app_id: Option<&str>) -> bool {
    let id = app_id.unwrap_or_default();
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((p, i, game)) = &*last
        && *p == pid
        && i == id
    {
        return *game;
    }
    let game = named_as_game(exe, id)
        || (pid != 0
            && fs::read(format!("/proc/{pid}/environ")).is_ok_and(|env| started_by_steam(&env)))
        || entry_says_game(&application_folders(), exe, id);
    *last = Some((pid, id.to_owned(), game));
    game
}

/// Proton names its windows after Steam's number. A program for Windows counts as a game too:
/// taking a game for something else is the worse mistake.
fn named_as_game(exe: &str, app_id: &str) -> bool {
    app_id.starts_with("steam_app_")
        || matches!(
            exe,
            "wine" | "wine64" | "wine-preloader" | "wine64-preloader" | "gamescope"
        )
}

/// Steam gives everything it starts from the library the number of the game.
fn started_by_steam(environ: &[u8]) -> bool {
    environ
        .split(|b| *b == 0)
        .filter_map(|line| line.strip_prefix(b"SteamAppId="))
        .any(|id| !id.is_empty() && id != b"0")
}

fn application_folders() -> Vec<PathBuf> {
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let home = PathBuf::from(set("HOME").unwrap_or_else(|| "/".to_owned()));
    let data = set("XDG_DATA_HOME").map_or_else(|| home.join(".local/share"), PathBuf::from);
    let shared = set("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    let mut dirs = vec![data.clone(), data.join("flatpak/exports/share")];
    dirs.extend(shared.split(':').map(PathBuf::from));
    dirs.push("/var/lib/flatpak/exports/share".into());
    for dir in &mut dirs {
        dir.push("applications");
    }
    dirs.sort();
    dirs.dedup();
    dirs
}

/// Whether a desktop entry of the category "Game" belongs to the program.
fn entry_says_game(folders: &[PathBuf], exe: &str, app_id: &str) -> bool {
    folders
        .iter()
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .map(|file| file.path())
        .filter(|path| path.extension().is_some_and(|e| e == "desktop"))
        .any(|path| {
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            fs::read_to_string(&path).is_ok_and(|text| game_entry_of(&name, &text, exe, app_id))
        })
}

fn game_entry_of(name: &str, text: &str, exe: &str, app_id: &str) -> bool {
    let (mut game, mut class, mut exec) = (false, "", "");
    let main = text
        .lines()
        .skip_while(|l| l.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|l| !l.starts_with('['));
    for line in main {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Categories" => game = value.split(';').any(|c| c == "Game"),
            "StartupWMClass" => class = value,
            "Exec" => exec = value,
            _ => {}
        }
    }
    // Steam's own entries name Steam as the program, and call everything a game.
    if !game || exec.contains("steam://") {
        return false;
    }
    if !app_id.is_empty() && (app_id == name || app_id == class) {
        return true;
    }
    let first = exec.split_whitespace().next().unwrap_or_default();
    let program = Path::new(first.trim_matches('"')).file_name();
    // Programs that only start others say nothing about them.
    let starter = ["sh", "bash", "env", "flatpak", "python", "python3", "java", "electron", "steam"]
        .contains(&exe);
    !exe.is_empty() && !starter && program.is_some_and(|p| p == exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_and_wine_are_signs() {
        assert!(named_as_game("wine64-preloader", ""));
        assert!(named_as_game("anything", "steam_app_730"));
        assert!(!named_as_game("steam", "steam"));
        assert!(started_by_steam(b"HOME=/h\0SteamAppId=730\0PATH=/bin\0"));
        assert!(!started_by_steam(b"HOME=/h\0SteamAppId=0\0"));
        assert!(!started_by_steam(b"MySteamAppId=730\0SteamAppId=\0"));
    }

    #[test]
    fn a_desktop_entry_says_it_for_its_own_program_only() {
        let dir = tempfile::tempdir().unwrap();
        let entry = |name: &str, rest: &str| {
            let text = format!("[Desktop Entry]\nType=Application\n{rest}\n");
            fs::write(dir.path().join(format!("{name}.desktop")), text).unwrap();
        };
        entry("org.x.Chess", "Categories=Qt;Game;BoardGame;\nExec=/usr/bin/chess %U");
        entry("puzzle", "Categories=Game\nStartupWMClass=Puzzle Window\nExec=env A=1 puzzle");
        entry("mpv", "Categories=AudioVideo;Player;\nExec=mpv --");
        entry("notgame", "Categories=GameTool;\nExec=notgame\n[Desktop Action x]\nCategories=Game;");
        entry("Blender", "Categories=Game;\nExec=steam steam://rungameid/365670");
        let folders = [dir.path().to_owned(), dir.path().join("missing")];
        let game = |exe: &str, id: &str| entry_says_game(&folders, exe, id);
        assert!(game("whatever", "org.x.Chess"));
        assert!(game("chess", ""));
        assert!(game("java", "Puzzle Window"));
        assert!(!game("env", ""));
        assert!(!game("mpv", "mpv"));
        assert!(!game("notgame", "notgame"));
        assert!(!game("steam", "Blender"));
        assert!(!game("", ""));
    }
}

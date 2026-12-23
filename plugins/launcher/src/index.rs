//! Turns the raw findings of a scan into the index: hides shortcuts nobody wants to launch,
//! removes duplicates and keeps the identity (first sighting, icon, names) of known entries.

use std::collections::HashSet;
use std::path::Path;

use crate::model::{Entry, Prepared};
use crate::text::norm;

/// Where a finding came from. The order is the priority when two findings are the same program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    AppsFolder,
    /// A `.desktop` file of the applications folders (Linux).
    DesktopFile,
    Desktop,
    UserFolder,
}

#[derive(Debug, Clone)]
pub struct RawItem {
    pub source: Source,
    pub key: String,
    pub name: String,
    pub launch: String,
    pub target: Option<String>,
    pub store: bool,
    pub aliases: Vec<String>,
}

const DOC_EXTENSIONS: [&str; 10] =
    ["html", "htm", "url", "txt", "pdf", "chm", "rtf", "md", "doc", "docx"];

/// Shortcuts that are not programs the user means to start: uninstallers, help, readme, web pages.
pub fn is_hidden(name: &str, target: Option<&str>) -> bool {
    let n = norm(name);
    let n = n.trim();
    let starts = ["uninstall", "удалить", "удаление", "деинсталл"];
    let ends = [" help", " website", " web site", " справка", " сайт", " manual"];
    let has = ["readme", "read me", "release notes", "что нового", "прочти"];
    let word_help = matches!(n, "help" | "справка" | "website" | "manual");
    if word_help
        || starts.iter().any(|s| n.starts_with(s))
        || ends.iter().any(|s| n.ends_with(s))
        || has.iter().any(|s| n.contains(s))
        || n.ends_with(" uninstall")
    {
        return true;
    }
    if let Some(t) = target {
        // Targets of either system: `Path` alone knows only the separator of the running one.
        let file = t.rsplit(['/', '\\']).next().map(norm).unwrap_or_default();
        let ext = Path::new(&file).extension().and_then(|e| e.to_str()).map(norm).unwrap_or_default();
        if file.starts_with("unins") && ext == "exe" {
            return true;
        }
        if DOC_EXTENSIONS.contains(&ext.as_str()) {
            return true;
        }
    }
    false
}

/// File name of the icon of an entry (a hash of its key).
pub fn icon_name(key: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}.png")
}

pub struct AssembleCtx<'a> {
    pub old: &'a [Entry],
    pub now: u64,
    /// The very first index build: nothing in it counts as new.
    pub first_build: bool,
    pub icons_dir: Option<&'a Path>,
}

/// Builds the index. `extra_aliases` is asked only for entries that are new or changed.
pub fn assemble(
    mut raw: Vec<RawItem>,
    ctx: &AssembleCtx<'_>,
    extra_aliases: &dyn Fn(&RawItem) -> Vec<String>,
) -> Vec<Entry> {
    // A desktop entry says itself whether it belongs in a menu.
    raw.retain(|r| r.source == Source::DesktopFile || !is_hidden(&r.name, r.target.as_deref()));
    raw.sort_by_key(|r| r.source);

    let mut keys: HashSet<String> = HashSet::new();
    let mut app_pairs: HashSet<(String, String)> = HashSet::new();
    let mut app_targets: HashSet<String> = HashSet::new();
    let mut targets: HashSet<String> = HashSet::new();
    let mut out: Vec<Entry> = Vec::with_capacity(raw.len());

    for r in raw {
        let target_l = r.target.as_deref().map(str::to_lowercase);
        if !keys.insert(r.key.clone()) {
            continue;
        }
        if r.source == Source::AppsFolder {
            if let Some(t) = &target_l
                && !app_pairs.insert((t.clone(), norm(&r.name)))
            {
                continue;
            }
        } else if r.source != Source::DesktopFile
            && let Some(t) = &target_l
            && (app_targets.contains(t) || targets.contains(t))
        {
            continue;
        }
        if let Some(t) = target_l {
            if r.source == Source::AppsFolder {
                app_targets.insert(t.clone());
            }
            targets.insert(t);
        }
        out.push(make_entry(r, ctx, extra_aliases));
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.key.cmp(&b.key)));
    out
}

fn make_entry(
    r: RawItem,
    ctx: &AssembleCtx<'_>,
    extra_aliases: &dyn Fn(&RawItem) -> Vec<String>,
) -> Entry {
    let known = ctx.old.iter().find(|e| e.key == r.key);
    let mut e = match known {
        // A desktop file is read whole at every scan, so nothing of it is taken over.
        Some(old)
            if r.source != Source::DesktopFile && old.name == r.name && old.target == r.target =>
        {
            let mut e = old.clone();
            e.launch = r.launch;
            e
        }
        _ => {
            let mut aliases = r.aliases.clone();
            for a in extra_aliases(&r) {
                if !aliases.contains(&a) {
                    aliases.push(a);
                }
            }
            Entry {
                key: r.key,
                name: r.name,
                aliases,
                keywords: Vec::new(),
                launch: r.launch,
                target: r.target,
                store: r.store,
                summary: None,
                first_seen: known.map_or_else(
                    || if ctx.first_build { 0 } else { ctx.now },
                    |old| old.first_seen,
                ),
                icon: known.and_then(|old| old.icon.clone()),
                prep: Prepared::default(),
            }
        }
    };
    if e.icon.is_none()
        && let Some(dir) = ctx.icons_dir
    {
        let name = icon_name(&e.key);
        if dir.join(&name).is_file() {
            e.icon = Some(name);
        }
    }
    e.prepare();
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_unwanted_shortcuts() {
        for (n, t) in [
            ("Uninstall Telegram", None),
            ("Chivalry 2 Help", None),
            ("Foo Readme", None),
            ("Foo Website", None),
            ("Удалить Foo", None),
            ("Foo", Some(r"C:\Foo\unins000.exe")),
            ("Foo docs", Some(r"C:\Foo\index.html")),
        ] {
            assert!(is_hidden(n, t), "{n}");
        }
        for (n, t) in [
            ("Revo Uninstaller", Some(r"C:\Revo\RevoUninPro.exe")),
            ("Notepad", Some(r"C:\Windows\notepad.exe")),
            ("Help Desk Tool", None),
        ] {
            assert!(!is_hidden(n, t), "{n}");
        }
    }
}

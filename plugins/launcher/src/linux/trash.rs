//! The Trash of the freedesktop.org specification: the one in the data folder of the user and the
//! ones on mounted drives. Counting never changes anything; emptying asks first, in a helper
//! process that runs outside haven.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use super::Dirs;
use crate::recycle::{Contents, HELPER_FLAG};

/// Exit codes of the helper.
const DONE: i32 = 0;
const FAILED: i32 = 1;
const CANNOT_ASK: i32 = 3;

/// File systems without a Trash, or where looking could hang or mount something.
const SKIPPED: [&str; 22] = [
    "autofs",
    "binfmt_misc",
    "bpf",
    "cgroup2",
    "cifs",
    "configfs",
    "debugfs",
    "devpts",
    "devtmpfs",
    "efivarfs",
    "fusectl",
    "hugetlbfs",
    "mqueue",
    "nfs",
    "nfs4",
    "proc",
    "pstore",
    "securityfs",
    "smb3",
    "squashfs",
    "sysfs",
    "tracefs",
];

/// The mount points in the text of `/proc/self/mountinfo` that may hold a Trash.
fn mount_points(mountinfo: &str) -> Vec<PathBuf> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (mount, kind) = line.split_once(" - ")?;
            let kind = kind.split(' ').next()?;
            // Of the FUSE ones only disks (`fuseblk`, as NTFS): the others are often remote.
            if SKIPPED.contains(&kind) || kind.starts_with("fuse.") {
                return None;
            }
            let point = mount.split(' ').nth(4)?;
            // The kernel writes these characters as octal numbers.
            let point = point
                .replace("\\040", " ")
                .replace("\\011", "\t")
                .replace("\\134", "\\");
            Some(PathBuf::from(point))
        })
        .collect()
}

/// A folder that is not a link.
fn is_folder(p: &Path) -> bool {
    p.symlink_metadata().is_ok_and(|m| m.is_dir())
}

/// Every Trash of the user: the home one, then `$top/.Trash/$uid` and `$top/.Trash-$uid` of the
/// mounted drives, checked as the specification asks.
pub fn folders(data_home: &Path, mounts: &[PathBuf], uid: u32) -> Vec<PathBuf> {
    let mut found = vec![data_home.join("Trash")];
    for top in mounts {
        let shared = top.join(".Trash");
        let sticky = shared
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0);
        if sticky {
            found.push(shared.join(uid.to_string()));
        }
        found.push(top.join(format!(".Trash-{uid}")));
    }
    let mine = |p: &PathBuf| {
        p.symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.uid() == uid)
    };
    let mut out: Vec<PathBuf> = found
        .iter()
        .take(1)
        .filter(|p| p.is_dir())
        .cloned()
        .collect();
    for p in found.into_iter().skip(1).filter(mine) {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// The folders of this session.
fn all() -> Vec<PathBuf> {
    let uid = fs::metadata("/proc/self").map_or(u32::MAX, |m| m.uid());
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    folders(&Dirs::from_env().data_home, &mount_points(&mounts), uid)
}

fn entries(folder: &Path) -> Vec<PathBuf> {
    if !is_folder(folder) {
        return Vec::new();
    }
    fs::read_dir(folder)
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// Bytes of a file or a folder with all it holds; links are not followed.
fn size(path: &Path) -> u64 {
    let Ok(m) = path.symlink_metadata() else {
        return 0;
    };
    if m.is_dir() {
        entries(path).iter().map(|p| size(p)).sum()
    } else {
        m.len()
    }
}

/// What lies in the given Trash folders.
pub fn count(folders: &[PathBuf]) -> Contents {
    let mut found = Contents { items: 0, bytes: 0 };
    for folder in folders {
        for item in entries(&folder.join("files")) {
            found.items += 1;
            found.bytes += size(&item);
        }
    }
    found
}

/// What lies in the Trash folders of all drives.
pub fn contents() -> Option<Contents> {
    Some(count(&all()))
}

/// Folders without write permission (copied from a disc, say) cannot be emptied as they are.
fn make_writable(folder: &Path) {
    if !is_folder(folder) {
        return;
    }
    if let Ok(m) = folder.metadata() {
        let mut mode = m.permissions();
        mode.set_mode(mode.mode() | 0o700);
        let _ = fs::set_permissions(folder, mode);
    }
    for p in entries(folder) {
        make_writable(&p);
    }
}

/// Deletes a file, a link (not what it points to) or a folder.
fn delete(path: &Path) -> io::Result<()> {
    if !is_folder(path) {
        return fs::remove_file(path);
    }
    fs::remove_dir_all(path).or_else(|_| {
        make_writable(path);
        fs::remove_dir_all(path)
    })
}

/// Deletes everything in the given Trash folders for good. Goes on after an error and returns
/// the first one.
pub fn delete_all(folders: &[PathBuf]) -> io::Result<()> {
    let mut result = Ok(());
    let mut keep = |r: io::Result<()>| {
        if result.is_ok() {
            result = r;
        }
    };
    for folder in folders {
        let files = folder.join("files");
        for p in entries(&files)
            .iter()
            .chain(&entries(&folder.join("expunged")))
        {
            keep(delete(p));
        }
        // The description of what could not be deleted stays with it.
        for p in entries(&folder.join("info")) {
            let kept = p
                .file_stem()
                .is_some_and(|n| files.join(n).symlink_metadata().is_ok());
            if !kept {
                keep(delete(&p));
            }
        }
        let _ = fs::remove_file(folder.join("directorysizes"));
    }
    result
}

/// The user's answer to the question before emptying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    CannotAsk,
}

/// Empties `folders` after `ask` agreed; returns the exit code of the helper.
pub fn empty_after(folders: &[PathBuf], ask: impl FnOnce(Contents) -> Answer) -> i32 {
    let found = count(folders);
    if found.items == 0 {
        return DONE;
    }
    match ask(found) {
        Answer::Yes => match delete_all(folders) {
            Ok(()) => DONE,
            Err(e) => {
                crate::log_warn(&format!("cannot empty the Trash: {e}"));
                FAILED
            }
        },
        Answer::No => DONE,
        Answer::CannotAsk => CANNOT_ASK,
    }
}

/// The confirmation window of KDE.
fn ask(found: Contents) -> Answer {
    let question = crate::recycle::subtitle(crate::recycle::EMPTY_KEY, Some(found));
    let args = [
        "--title".to_owned(),
        "Empty Trash".to_owned(),
        "--warningcontinuecancel".to_owned(),
        format!("{question}. This cannot be undone."),
        "--continue-label".to_owned(),
        "Empty Trash".to_owned(),
    ];
    let code = haven_shell::spawn_watched("kdialog", &args, None, &BTreeMap::new())
        .and_then(haven_shell::Spawned::wait_forever);
    match code {
        Ok(0) => Answer::Yes,
        Ok(1 | 2) => Answer::No,
        _ => Answer::CannotAsk,
    }
}

static BUSY: AtomicBool = AtomicBool::new(false);

/// Clears the busy mark on every way out.
struct Busy;

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

/// Runs the helper and waits until the user answered and the work is done. The helper runs
/// outside haven, so closing haven does not cut it short.
pub fn empty() -> Result<(), String> {
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err(
            "The Trash is already being emptied or asked about. Look for its window".to_owned(),
        );
    }
    let _busy = Busy;
    let failed = |e: io::Error| format!("Could not empty the Trash: {e}");
    let exe = std::env::current_exe().map_err(failed)?;
    let env: BTreeMap<String, String> = std::env::var("XDG_DATA_HOME")
        .into_iter()
        .map(|v| ("XDG_DATA_HOME".to_owned(), v))
        .collect();
    let code = haven_shell::spawn_watched(
        &exe.to_string_lossy(),
        &[HELPER_FLAG.to_owned()],
        None,
        &env,
    )
    .and_then(haven_shell::Spawned::wait_forever)
    .map_err(failed)?;
    crate::log_info(&format!("empty the Trash: exit code {code}"));
    match code {
        DONE => Ok(()),
        CANNOT_ASK => Err(
            "Could not ask before emptying (kdialog). Empty the Trash in the file \
                           manager"
                .to_owned(),
        ),
        _ => Err("Could not delete everything in the Trash".to_owned()),
    }
}

/// The helper side of [`empty`]: the exit code if the arguments ask for it, else `None`.
pub fn helper_main() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(HELPER_FLAG) || args.next().is_some() {
        return None;
    }
    Some(empty_after(&all(), ask))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn trash(root: &Path, names: &[&str]) {
        fs::create_dir_all(root.join("files")).unwrap();
        fs::create_dir_all(root.join("info")).unwrap();
        for n in names {
            fs::write(root.join("files").join(n), "12345").unwrap();
            fs::write(
                root.join("info").join(format!("{n}.trashinfo")),
                "[Trash Info]\n",
            )
            .unwrap();
        }
    }

    fn uid() -> u32 {
        fs::metadata("/proc/self").unwrap().uid()
    }

    #[test]
    fn counts_and_empties_every_folder_without_following_links() {
        let temp = tempfile::tempdir().unwrap();
        let (data, drive) = (temp.path().join("data"), temp.path().join("drive"));
        let home = data.join("Trash");
        trash(&home, &["a.txt", "b"]);
        fs::write(home.join("directorysizes"), "x").unwrap();
        // A folder that may not be written, and a link to a file outside.
        let locked = home.join("files/locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("inner"), "1234567").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        let outside = temp.path().join("outside");
        fs::write(&outside, "keep me").unwrap();
        symlink(&outside, home.join("files/link")).unwrap();
        trash(&drive.join(format!(".Trash-{}", uid())), &["c"]);
        // The shared one counts only with the sticky bit.
        let shared = drive.join(".Trash");
        trash(&shared.join(uid().to_string()), &["d"]);

        let mounts = [drive.clone()];
        assert_eq!(folders(&data, &mounts, uid()).len(), 2);
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
        let all = folders(&data, &mounts, uid());
        assert_eq!(all.len(), 3);

        let link_size = outside.as_os_str().len() as u64;
        assert_eq!(
            count(&all),
            Contents {
                items: 6,
                bytes: 5 * 4 + 7 + link_size
            }
        );
        assert_eq!(empty_after(&all, |_| Answer::No), DONE);
        assert_eq!(empty_after(&all, |_| Answer::CannotAsk), CANNOT_ASK);
        assert_eq!(count(&all).items, 6);
        assert_eq!(empty_after(&all, |_| Answer::Yes), DONE);
        assert_eq!(count(&all), Contents { items: 0, bytes: 0 });
        assert_eq!(fs::read_dir(home.join("info")).unwrap().count(), 0);
        assert!(!home.join("directorysizes").exists());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep me");
        assert_eq!(
            empty_after(&all, |_| panic!("asked about an empty Trash")),
            DONE
        );
    }

    #[test]
    fn a_linked_files_folder_is_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let precious = temp.path().join("precious");
        fs::create_dir(&precious).unwrap();
        fs::write(precious.join("keep"), "x").unwrap();
        let home = temp.path().join("data/Trash");
        fs::create_dir_all(&home).unwrap();
        symlink(&precious, home.join("files")).unwrap();
        delete_all(std::slice::from_ref(&home)).unwrap();
        assert!(precious.join("keep").exists());
    }

    #[test]
    fn mounts_that_may_hold_a_trash() {
        let text = "22 1 0:20 / / rw - btrfs /dev/sda rw\n\
                    23 22 0:21 / /proc rw - proc proc rw\n\
                    40 22 8:1 / /run/media/u/My\\040Disk rw shared:1 - vfat /dev/sdb1 rw\n\
                    41 22 8:2 / /mnt/win rw - fuseblk /dev/sdc1 rw\n\
                    42 22 0:50 / /mnt/far rw - fuse.sshfs host: rw\n\
                    43 22 0:51 / /mnt/nas rw - nfs4 nas:/x rw\n";
        let want = ["/", "/run/media/u/My Disk", "/mnt/win"].map(PathBuf::from);
        assert_eq!(mount_points(text), want);
    }
}

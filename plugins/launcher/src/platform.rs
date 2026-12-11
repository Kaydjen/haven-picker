//! Windows side of the index: shell:AppsFolder, shortcut files, program names and launching.
//! Everything here must run on a thread that did `ComGuard::sta()`.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HWND, MAX_PATH, PROPERTYKEY};
use windows::Win32::Storage::FileSystem::{
    GET_FILE_VERSION_INFO_FLAGS, GetFileVersionInfoExW, GetFileVersionInfoSizeExW, VerQueryValueW,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_Desktop, FOLDERID_PublicDesktop,
    IEnumShellItems, IShellItem, IShellItem2, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderItem,
    SHGetKnownFolderPath, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SLR_NO_UI,
    SLR_NOSEARCH, SLR_NOUPDATE, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
    ShellExecuteExW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, Interface, PCWSTR, PWSTR};

use crate::engine::Config;
use crate::index::{RawItem, Source};
use crate::model::Entry;

/// Keeps COM initialised (single-threaded apartment) on the current thread.
pub struct ComGuard(bool);

impl ComGuard {
    pub fn sta() -> Self {
        // SAFETY: plain COM initialisation of this thread, balanced in `drop`.
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() })
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: matches the successful CoInitializeEx of `sta`.
            unsafe { CoUninitialize() };
        }
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn take(p: PWSTR) -> String {
    // SAFETY: `p` was returned by the shell as a CoTaskMem string; it is freed once, here.
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

const fn pk(d1: u32, d2: u16, d3: u16, d4: [u8; 8], pid: u32) -> PROPERTYKEY {
    PROPERTYKEY { fmtid: GUID::from_values(d1, d2, d3, d4), pid }
}

/// `System.Link.TargetParsingPath`.
const PKEY_TARGET: PROPERTYKEY =
    pk(0xB9B4_B3FC, 0x2B51, 0x4A42, [0xB5, 0xD8, 0x32, 0x41, 0x46, 0xAF, 0xCF, 0x25], 2);

fn known_dir(id: &GUID) -> Option<PathBuf> {
    // SAFETY: plain shell call; the returned string is freed by `take`.
    unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok().map(|p| PathBuf::from(take(p))) }
}

/// Folders that change the index when something is added or removed: (path, with subfolders).
pub fn watch_dirs(cfg: &Config) -> Vec<(PathBuf, bool)> {
    let mut v = Vec::new();
    if cfg.system_sources {
        use windows::Win32::UI::Shell::{FOLDERID_CommonPrograms, FOLDERID_Programs};
        for id in [&FOLDERID_Programs, &FOLDERID_CommonPrograms] {
            v.extend(known_dir(id).map(|d| (d, true)));
        }
        for id in [&FOLDERID_Desktop, &FOLDERID_PublicDesktop] {
            v.extend(known_dir(id).map(|d| (d, false)));
        }
    }
    v.extend(cfg.folders.iter().map(|d| (d.clone(), true)));
    v
}

/// Reads everything that can be launched.
pub fn collect(cfg: &Config) -> Vec<RawItem> {
    let mut out = Vec::new();
    if cfg.system_sources {
        enum_apps(&mut out);
        for id in [&FOLDERID_Desktop, &FOLDERID_PublicDesktop] {
            if let Some(d) = known_dir(id) {
                scan_dir(&d, 1, Source::Desktop, true, &mut out);
            }
        }
    }
    for d in &cfg.folders {
        scan_dir(d, 2, Source::UserFolder, false, &mut out);
    }
    out
}

fn enum_apps(out: &mut Vec<RawItem>) {
    // SAFETY: shell enumeration; every interface is used on this thread only.
    let r: windows::core::Result<()> = (|| unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let en: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut arr: [Option<IShellItem>; 1] = [None];
            let mut n = 0u32;
            let _ = en.Next(&mut arr, Some(&mut n));
            let Some(it) = arr[0].take() else { break };
            if n == 0 {
                break;
            }
            let name = it.GetDisplayName(SIGDN_NORMALDISPLAY).map(take).unwrap_or_default();
            let parsing =
                it.GetDisplayName(SIGDN_PARENTRELATIVEPARSING).map(take).unwrap_or_default();
            if name.is_empty() || parsing.is_empty() {
                continue;
            }
            let target = it
                .cast::<IShellItem2>()
                .ok()
                .and_then(|i2| i2.GetString(&PKEY_TARGET).ok().map(take))
                .filter(|s| !s.is_empty());
            let store = parsing.contains('!') && !parsing.contains('\\');
            out.push(RawItem {
                source: Source::AppsFolder,
                key: format!("apps:{}", parsing.to_lowercase()),
                name,
                launch: format!("shell:AppsFolder\\{parsing}"),
                target,
                store,
                aliases: Vec::new(),
            });
        }
        Ok(())
    })();
    if let Err(e) = r {
        crate::log_warn(&format!("AppsFolder enumeration failed: {e}"));
    }
}

fn is_ext(p: &Path, exts: &[&str]) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Looks for .lnk (and, when `exes`, .exe) files in `dir` and up to `depth` levels of folders.
fn scan_dir(dir: &Path, depth: u32, source: Source, lnk_only: bool, out: &mut Vec<RawItem>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if depth > 1 {
                scan_dir(&p, depth - 1, source, lnk_only, out);
            }
        } else if is_ext(&p, &["lnk"]) {
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
            let target = read_lnk(&p).filter(|t| !t.is_empty());
            if target.as_deref().is_some_and(|t| Path::new(t).is_dir()) {
                continue;
            }
            let key = target.as_deref().unwrap_or(&p.to_string_lossy()).to_lowercase();
            out.push(RawItem {
                source,
                key: format!("path:{key}"),
                name: stem,
                launch: p.to_string_lossy().into_owned(),
                target,
                store: false,
                aliases: Vec::new(),
            });
        } else if !lnk_only && is_ext(&p, &["exe"]) {
            let path = p.to_string_lossy().into_owned();
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
            let name = file_description(&path, 0).unwrap_or_else(|| stem.clone());
            out.push(RawItem {
                source,
                key: format!("path:{}", path.to_lowercase()),
                name,
                launch: path.clone(),
                target: Some(path),
                store: false,
                aliases: vec![stem],
            });
        }
    }
}

/// Target of a shortcut file.
fn read_lnk(path: &Path) -> Option<String> {
    // SAFETY: the shell link object lives and dies inside this function, on this thread.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        let w = wide(&path.to_string_lossy());
        pf.Load(PCWSTR(w.as_ptr()), STGM_READ).ok()?;
        let _ = link.Resolve(HWND::default(), SLR_NO_UI.0 as u32 | SLR_NOUPDATE.0 as u32 | SLR_NOSEARCH.0 as u32);
        let mut buf = [0u16; MAX_PATH as usize];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buf[..n]))
    }
}

/// Splits `WindowsCalculator` into `Windows Calculator`.
fn camel_split(s: &str) -> String {
    let mut out = String::new();
    let mut prev: Option<char> = None;
    for c in s.chars() {
        if c.is_uppercase() && prev.is_some_and(char::is_lowercase) {
            out.push(' ');
        }
        out.push(c);
        prev = Some(c);
    }
    out
}

/// Names beyond the display name: package name for packaged apps, English and Russian program
/// description for programs with a file.
pub fn aliases(raw: &RawItem) -> Vec<String> {
    let mut v = Vec::new();
    if raw.store {
        let family = raw.launch.rsplit('\\').next().unwrap_or_default();
        let family = family.split('_').next().unwrap_or_default();
        if let Some(last) = family.rsplit('.').next().filter(|s| !s.is_empty()) {
            let words = camel_split(last);
            if let Some((first, rest)) = words.split_once(' ')
                && matches!(first, "Windows" | "Microsoft")
            {
                v.push(rest.to_owned());
            }
            v.push(words);
        }
    }
    if let Some(t) = raw.target.as_deref().filter(|t| Path::new(t).is_file()) {
        v.extend(file_description(t, 2));
        v.extend(mui_description(t, "ru-RU"));
        if let Some(stem) = Path::new(t).file_stem().and_then(|s| s.to_str()) {
            v.push(stem.to_owned());
        }
    }
    v
}

/// The Russian description of a system program, from `<dir>\ru-RU\<file>.mui`.
fn mui_description(exe: &str, lang: &str) -> Option<String> {
    let p = Path::new(exe);
    let mui = p.parent()?.join(lang).join(format!("{}.mui", p.file_name()?.to_str()?));
    if !mui.is_file() {
        return None;
    }
    file_description(&mui.to_string_lossy(), 0)
}

/// `FileDescription` of a file's version resource. `flags` 2 asks for the neutral (English) one.
#[allow(clippy::many_single_char_names)]
fn file_description(path: &str, flags: u32) -> Option<String> {
    let fl = GET_FILE_VERSION_INFO_FLAGS(flags);
    let wpath = wide(path);
    // SAFETY: the buffers outlive the calls that fill them; the pointer from VerQueryValueW
    // points into `buf` and is read before `buf` goes away.
    unsafe {
        let size = GetFileVersionInfoSizeExW(fl, PCWSTR(wpath.as_ptr()), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoExW(fl, PCWSTR(wpath.as_ptr()), None, size, buf.as_mut_ptr().cast()).ok()?;
        let query = |sub: &str| -> Option<String> {
            let s = wide(sub);
            let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
            let mut l = 0u32;
            if VerQueryValueW(buf.as_ptr().cast(), PCWSTR(s.as_ptr()), &mut p, &mut l).as_bool()
                && l > 0
                && !p.is_null()
            {
                let sl = std::slice::from_raw_parts(p.cast::<u16>(), l as usize);
                let t = String::from_utf16_lossy(sl);
                let t = t.trim_end_matches('\0').trim().to_owned();
                (!t.is_empty()).then_some(t)
            } else {
                None
            }
        };
        let mut langs: Vec<String> = Vec::new();
        let t = wide("\\VarFileInfo\\Translation");
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut l = 0u32;
        if VerQueryValueW(buf.as_ptr().cast(), PCWSTR(t.as_ptr()), &mut p, &mut l).as_bool()
            && !p.is_null()
        {
            let sl = std::slice::from_raw_parts(p.cast::<u16>(), l as usize / 2);
            langs.extend(sl.chunks_exact(2).map(|c| format!("{:04x}{:04x}", c[0], c[1])));
        }
        langs.extend(["040904b0".to_owned(), "041904b0".to_owned()]);
        langs.iter().find_map(|t| query(&format!("\\StringFileInfo\\{t}\\FileDescription")))
    }
}

/// How the user asked to start a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    Default,
    Admin,
    Folder,
}

impl LaunchMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "" | "default" => Some(Self::Default),
            "admin" => Some(Self::Admin),
            "folder" => Some(Self::Folder),
            _ => None,
        }
    }
}

/// Starts the program (or opens its folder). Never called by tests.
pub fn launch(e: &Entry, mode: LaunchMode) -> Result<(), String> {
    match mode {
        LaunchMode::Default => shell_execute(None, &e.launch, None),
        LaunchMode::Admin => {
            let file = e
                .target
                .as_deref()
                .filter(|t| Path::new(t).is_file())
                .or_else(|| (!e.store).then_some(e.launch.as_str()))
                .ok_or("This app cannot run as administrator")?;
            shell_execute(Some("runas"), file, Path::new(file).parent())
        }
        LaunchMode::Folder => {
            let t = e
                .target
                .as_deref()
                .filter(|t| Path::new(t).is_file())
                .ok_or("This app has no folder")?;
            std::process::Command::new("explorer.exe")
                .raw_arg(format!("/select,\"{t}\""))
                .spawn()
                .map(|_| ())
                .map_err(|err| format!("Could not open the folder: {err}"))
        }
    }
}

fn shell_execute(verb: Option<&str>, file: &str, dir: Option<&Path>) -> Result<(), String> {
    let _com = ComGuard::sta();
    let verb_w = verb.map(wide);
    let file_w = wide(file);
    let dir_w = dir.map(|d| wide(&d.to_string_lossy()));
    let info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpDirectory: dir_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    let mut info = info;
    // SAFETY: `info` and the wide strings it points to stay alive during the call.
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| format!("Could not start the program: {e}"))
}

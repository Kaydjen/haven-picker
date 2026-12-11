//! Change signals: folder watches, the registry key where Store packages are listed, and the
//! package catalog events. Each signal only sends `Trigger::Debounced`; the scanner waits for
//! quiet before it scans.

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};

use windows::ApplicationModel::{
    PackageCatalog, PackageInstallingEventArgs, PackageStatusChangedEventArgs,
    PackageUninstallingEventArgs, PackageUpdatingEventArgs,
};
use windows::Foundation::TypedEventHandler;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
    RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::PCWSTR;

use crate::engine::Trigger;
use crate::platform::wide;

const PACKAGES_KEY: &str =
    "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages";

struct SendHandle(HANDLE);
// SAFETY: an event handle may be signalled from any thread.
unsafe impl Send for SendHandle {}

/// Watches folders and the package registry key on its own thread until dropped.
pub struct Watcher {
    stop: SendHandle,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    pub fn start(dirs: Vec<(PathBuf, bool)>, registry: bool, tx: Sender<Trigger>) -> Option<Self> {
        // SAFETY: a plain manual-reset event, closed in `drop` after the thread has ended.
        let stop = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?;
        let thread_stop = SendHandle(stop);
        let thread = thread::Builder::new()
            .name("launcher-watch".into())
            .spawn(move || watch_loop(&thread_stop, &dirs, registry, &tx))
            .ok()?;
        Some(Self { stop: SendHandle(stop), thread: Some(thread) })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY: the handle is valid until closed here, after the join.
        unsafe {
            let _ = SetEvent(self.stop.0);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
            let _ = CloseHandle(self.stop.0);
        }
    }
}

enum Wait {
    Dir(HANDLE),
    Registry(HKEY),
}

fn watch_loop(stop: &SendHandle, dirs: &[(PathBuf, bool)], registry: bool, tx: &Sender<Trigger>) {
    // SAFETY: every handle is created, waited on and closed inside this function.
    unsafe {
        let mut handles: Vec<HANDLE> = vec![stop.0];
        let mut sources: Vec<Wait> = Vec::new();
        for (dir, subtree) in dirs {
            let w = wide(&dir.to_string_lossy());
            let filter = FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_DIR_NAME
                | FILE_NOTIFY_CHANGE_LAST_WRITE;
            match FindFirstChangeNotificationW(PCWSTR(w.as_ptr()), *subtree, filter) {
                Ok(h) => {
                    handles.push(h);
                    sources.push(Wait::Dir(h));
                }
                Err(e) => crate::log_warn(&format!("cannot watch {}: {e}", dir.display())),
            }
        }
        let mut reg_event = None;
        if registry {
            let mut key = HKEY::default();
            let w = wide(PACKAGES_KEY);
            let err = RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr()), None, KEY_NOTIFY, &mut key);
            if err.is_ok() {
                if let Ok(ev) = CreateEventW(None, false, false, PCWSTR::null()) {
                    arm_registry(key, ev);
                    handles.push(ev);
                    sources.push(Wait::Registry(key));
                    reg_event = Some(ev);
                }
            } else {
                crate::log_warn(&format!("cannot watch the package registry key: {err:?}"));
            }
        }
        // Windows allows at most 64 handles in one wait.
        handles.truncate(64);
        loop {
            let r = WaitForMultipleObjects(&handles, false, INFINITE);
            let i = r.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
            if i == 0 || i >= handles.len() {
                break;
            }
            match &sources[i - 1] {
                Wait::Dir(h) => {
                    let _ = FindNextChangeNotification(*h);
                }
                Wait::Registry(key) => arm_registry(*key, handles[i]),
            }
            if tx.send(Trigger::Debounced).is_err() {
                break;
            }
        }
        for s in &sources {
            match s {
                Wait::Dir(h) => {
                    let _ = FindCloseChangeNotification(*h);
                }
                Wait::Registry(key) => {
                    let _ = RegCloseKey(*key);
                }
            }
        }
        if let Some(ev) = reg_event {
            let _ = CloseHandle(ev);
        }
    }
}

/// Asks the registry to signal `event` once at the next change under `key`.
///
/// # Safety
/// `key` must be an open key with notify access, `event` a valid event handle.
unsafe fn arm_registry(key: HKEY, event: HANDLE) {
    // SAFETY: see the function contract.
    unsafe {
        let _ = RegNotifyChangeKeyValue(
            key,
            true,
            REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET,
            Some(event),
            true,
        );
    }
}

/// Subscribes to Store package events. Returns the guard that keeps the subscription alive;
/// `None` (logged) when the system refuses, the registry watch still covers installs then.
pub struct PackageEvents {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl PackageEvents {
    pub fn start(tx: Sender<Trigger>) -> Self {
        let (stop, stop_rx) = mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name("launcher-packages".into())
            .spawn(move || {
                let catalog = match subscribe(&tx) {
                    Ok(c) => c,
                    Err(e) => {
                        crate::log_warn(&format!("package events are not available: {e}"));
                        return;
                    }
                };
                // Hold the catalog (and with it the subscriptions) until told to stop.
                let _ = stop_rx.recv();
                drop(catalog);
            })
            .ok();
        Self { stop: Some(stop), thread }
    }
}

impl Drop for PackageEvents {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn subscribe(tx: &Sender<Trigger>) -> windows::core::Result<PackageCatalog> {
    // SAFETY: initialises the Windows Runtime on this thread; it is never uninitialised, the
    // thread lives as long as the subscription.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let catalog = PackageCatalog::OpenForCurrentUser()?;
    let t = tx.clone();
    catalog.PackageInstalling(&TypedEventHandler::<PackageCatalog, PackageInstallingEventArgs>::new(
        move |_, _| {
            let _ = t.send(Trigger::Debounced);
            Ok(())
        },
    ))?;
    let t = tx.clone();
    catalog.PackageUpdating(&TypedEventHandler::<PackageCatalog, PackageUpdatingEventArgs>::new(
        move |_, _| {
            let _ = t.send(Trigger::Debounced);
            Ok(())
        },
    ))?;
    let t = tx.clone();
    catalog.PackageUninstalling(&TypedEventHandler::<PackageCatalog, PackageUninstallingEventArgs>::new(
        move |_, _| {
            let _ = t.send(Trigger::Debounced);
            Ok(())
        },
    ))?;
    let t = tx.clone();
    catalog.PackageStatusChanged(&TypedEventHandler::<PackageCatalog, PackageStatusChangedEventArgs>::new(
        move |_, _| {
            let _ = t.send(Trigger::Debounced);
            Ok(())
        },
    ))?;
    Ok(catalog)
}

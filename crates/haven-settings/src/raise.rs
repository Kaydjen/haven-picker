//! `KWin`'s list of windows: brings the own window forward, keeps the small one above the others
//! and names the programs that are open.

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, event_created_child};
use wayland_protocols_plasma::plasma_window_management::client::org_kde_plasma_window::{
    self, OrgKdePlasmaWindow,
};
use wayland_protocols_plasma::plasma_window_management::client::org_kde_plasma_window_management::{
    self, OrgKdePlasmaWindowManagement,
};

/// The bit of `set_state` that activates a window.
const ACTIVE: u32 = 0x1;
/// Those that keep it above the others and out of the taskbar.
const ABOVE: u32 = 0x10 | 0x1000;

struct Known {
    window: OrgKdePlasmaWindow,
    pid: u32,
    title: String,
}

#[derive(Default)]
struct List {
    windows: Vec<Known>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for List {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<OrgKdePlasmaWindowManagement, ()> for List {
    fn event(
        list: &mut Self,
        management: &OrgKdePlasmaWindowManagement,
        event: org_kde_plasma_window_management::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let org_kde_plasma_window_management::Event::WindowWithUuid { uuid, .. } = event {
            list.windows.push(Known {
                window: management.get_window_by_uuid(uuid, qh, ()),
                pid: 0,
                title: String::new(),
            });
        }
    }

    event_created_child!(List, OrgKdePlasmaWindowManagement, []);
}

impl Dispatch<OrgKdePlasmaWindow, ()> for List {
    fn event(
        list: &mut Self,
        window: &OrgKdePlasmaWindow,
        event: org_kde_plasma_window::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(known) = list.windows.iter_mut().find(|k| k.window == *window) else {
            return;
        };
        match event {
            org_kde_plasma_window::Event::PidChanged { pid } => known.pid = pid,
            org_kde_plasma_window::Event::TitleChanged { title } => known.title = title,
            _ => {}
        }
    }
}

/// `None` where the compositor is not `KWin` or does not give this program its list.
fn read() -> Option<(List, EventQueue<List>)> {
    let conn = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<List>(&conn).ok()?;
    let _: OrgKdePlasmaWindowManagement = globals.bind(&queue.handle(), 13..=16, ()).ok()?;
    let mut list = List::default();
    // The windows arrive first, then what is known of each.
    queue.roundtrip(&mut list).ok()?;
    queue.roundtrip(&mut list).ok()?;
    Some((list, queue))
}

/// Activates the window of this process that is not called `but`; `false` when the list cannot
/// do it.
pub fn activate_own(but: &str) -> bool {
    set_own(|title| title != but, ACTIVE)
}

/// Keeps the window of this process called `title` above the others, as soon as it is there.
pub fn keep_above(title: &str) {
    for _ in 0..40 {
        if set_own(|t| t == title, ABOVE) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn set_own(which: impl Fn(&str) -> bool, state: u32) -> bool {
    let Some((mut list, mut queue)) = read() else {
        return false;
    };
    let Some(own) = list
        .windows
        .iter()
        .find(|k| k.pid == std::process::id() && which(&k.title))
    else {
        return false;
    };
    own.window.set_state(state, state);
    queue.roundtrip(&mut list).is_ok()
}

/// The file names of the programs that have a window, sorted, without this one.
pub fn open_programs() -> Vec<String> {
    let Some((list, _)) = read() else {
        return Vec::new();
    };
    let mut names: Vec<String> = list
        .windows
        .iter()
        .filter(|k| k.pid != 0 && k.pid != std::process::id())
        .filter_map(|k| program(k.pid))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

/// The name haven itself knows the program of `pid` by.
fn program(pid: u32) -> Option<String> {
    if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe"))
        && let Some(name) = exe.file_name()
    {
        let name = name.to_string_lossy();
        return Some(name.trim_end_matches(" (deleted)").to_owned());
    }
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(comm.trim().to_owned()).filter(|c| !c.is_empty())
}

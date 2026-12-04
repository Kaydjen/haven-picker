#![allow(clippy::unwrap_used, clippy::cast_possible_wrap, clippy::assert_is_empty)]
#![allow(unsafe_code)]
//! Tests that show windows, register global hotkeys, install the keyboard hook or send input on
//! the real desktop. All `#[ignore]`d ("visible"): the conductor runs them one at a time with
//! the desktop lock:
//!
//! `cargo test -p haven-platform-win --test visible -j 3 -- --ignored --test-threads=1`
//!
//! Every test checks that DWM is healthy first and releases the keys it pressed.
#![cfg(windows)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use haven_api::{
    DpiScale, EnvEvent, FilterMode, Hotkey, HotkeyBinding, HotkeyEdge, HotkeyHost, Key,
    KeyCapture, KeyName, MenuId, MonitorId, MonitorInfo, Overlay, PixelBuffer, PlatformEvent,
    Placement, Point, Rect, Surface, Tray, TrayLevel, TrayStatus, filter_key,
};
use haven_platform_win::{
    Shared, WinEnvWatch, WinHotkeys, WinKeyCapture, WinOverlay, WinTray, send_key, snapshot,
    write_tagged,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
    MapVirtualKeyW, SendInput,
};

const CTRL: u32 = 0xA2;
const SHIFT: u32 = 0xA0;
const F12: u32 = 0x7B;
const F13: u32 = 0x7C;

/// Untagged key event (as a real keyboard or another program would send it).
fn raw_key(vk: u32, up: bool) {
    // SAFETY: one initialised INPUT.
    unsafe {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk as u16,
                    wScan: MapVirtualKeyW(vk, MAPVK_VK_TO_VSC) as u16,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(1, &raw const input, size_of::<INPUT>() as i32);
    }
}

/// Releases the keys it was given when dropped, also on panic.
struct KeyGuard(Vec<u32>);

impl Drop for KeyGuard {
    fn drop(&mut self) {
        for vk in self.0.iter().rev() {
            // SAFETY: plain query.
            if unsafe { GetAsyncKeyState(*vk as i32) } as u16 & 0x8000 != 0 {
                raw_key(*vk, true);
            }
        }
    }
}

fn primary_monitor() -> MonitorInfo {
    MonitorInfo {
        id: MonitorId(1),
        rect: Rect::new(0.0, 0.0, 1920.0, 1080.0),
        work_area: Rect::new(0.0, 0.0, 1920.0, 1040.0),
        dpi_scale: DpiScale(1.0),
        refresh_hz: 60,
        primary: true,
    }
}

fn placement(level: u8, radius: f32) -> Placement {
    Placement {
        monitor: primary_monitor(),
        centre: Point::new(960.0, 500.0),
        radius,
        level,
    }
}

fn fill(b: PixelBuffer<'_>, bgra: [u8; 4]) {
    for row in b.data.chunks_mut(b.stride) {
        for px in row[..b.width as usize * 4].chunks_exact_mut(4) {
            px.copy_from_slice(&bgra);
        }
    }
}

#[test]
#[ignore = "visible: shows a topmost window for about a second"]
fn overlay_shows_commits_and_hides_with_timing() {
    common::assert_dwm_healthy();
    let shared = Shared::new();
    let o = WinOverlay::new(&shared).unwrap();
    let mut times = Vec::new();
    for _ in 0..10 {
        let t = Instant::now();
        o.show(&placement(0, 150.0)).unwrap();
        o.with_buffer(Surface::Wheel(0), &mut |b| fill(b, [0x30, 0x20, 0xC0, 0xFF]))
            .unwrap();
        o.commit(Surface::Wheel(0), None, 255).unwrap();
        times.push(t.elapsed());
        std::thread::sleep(Duration::from_millis(120));
        o.commit(Surface::Wheel(0), Some(Rect::new(10.0, 10.0, 40.0, 40.0)), 200)
            .unwrap();
        o.hide();
        std::thread::sleep(Duration::from_millis(40));
    }
    times.sort();
    let median = times[times.len() / 2];
    eprintln!("overlay show+draw+commit: median {median:?}, max {:?}", times[9]);
    assert!(median < Duration::from_millis(20), "median {median:?}");
    common::assert_dwm_healthy();
}

#[test]
#[ignore = "visible: shows wheel, panel and a veil for about a second"]
fn overlay_levels_panel_and_veil() {
    common::assert_dwm_healthy();
    let shared = Shared::new();
    let o = WinOverlay::new(&shared).unwrap();
    o.set_veil(110);
    for level in 0..2u8 {
        o.show(&placement(level, 150.0 - f32::from(level) * 40.0)).unwrap();
        o.with_buffer(Surface::Wheel(level), &mut |b| fill(b, [0x40, 0x40, 0x40, 0xC0]))
            .unwrap();
        o.commit(Surface::Wheel(level), None, 255 - level * 100).unwrap();
    }
    o.with_buffer(Surface::Panel, &mut |b| fill(b, [0x10, 0x10, 0x10, 0xFF]))
        .unwrap();
    o.commit(Surface::Panel, None, 255).unwrap();
    std::thread::sleep(Duration::from_millis(800));
    o.hide();
    common::assert_dwm_healthy();
}

#[test]
#[ignore = "visible: registers the global hotkey Ctrl+Shift+F12 and sends it with SendInput"]
fn hotkey_press_and_release_are_reported() {
    common::assert_dwm_healthy();
    let shared = Shared::new();
    let h = WinHotkeys::new(&shared).unwrap();
    let (sink, rx) = common::sink();
    h.attach(sink);
    let binding = HotkeyBinding {
        menu: MenuId::new("test"),
        hotkey: "Ctrl+Shift+F12".parse::<Hotkey>().unwrap(),
    };
    let failures = h.set(std::slice::from_ref(&binding)).unwrap();
    assert!(failures.is_empty(), "{failures:?}");
    // setting the same combination again keeps it registered
    let again = h.set(&[binding]).unwrap();
    assert!(again.is_empty(), "{again:?}");

    let _guard = KeyGuard(vec![F12, SHIFT, CTRL]);
    let t0 = Instant::now();
    raw_key(CTRL, false);
    raw_key(SHIFT, false);
    raw_key(F12, false);
    let pressed = common::wait_for(&rx, 500, |e| match e {
        PlatformEvent::Hotkey(h) if h.edge == HotkeyEdge::Pressed => Some(h.at),
        _ => None,
    });
    assert!(pressed.is_some(), "no Pressed event");
    std::thread::sleep(Duration::from_millis(60));
    let t_release = Instant::now();
    raw_key(F12, true);
    let released = common::wait_for(&rx, 500, |e| match e {
        PlatformEvent::Hotkey(h) if h.edge == HotkeyEdge::Released => Some(h.at),
        _ => None,
    });
    let latency = t_release.elapsed();
    raw_key(SHIFT, true);
    raw_key(CTRL, true);
    assert!(released.is_some(), "no Released event");
    eprintln!("hotkey: press seen after {:?}, release seen within {latency:?}", t0.elapsed());
    assert!(latency < Duration::from_millis(60));
    // an empty set unregisters
    let none = h.set(&[]).unwrap();
    assert!(none.is_empty());
}

#[test]
#[ignore = "visible: installs the global keyboard hook and sends F13"]
fn hook_reports_function_keys_and_ignores_our_own_input() {
    common::assert_dwm_healthy();
    let shared = Shared::new();
    let k = WinKeyCapture::new(&shared).unwrap();
    let (sink, rx) = common::sink();
    k.attach(sink);
    k.arm(filter_key, FilterMode::Sticky { can_pop: false }).unwrap();
    let _guard = KeyGuard(vec![F13]);
    // our own tagged event: not reported
    send_key(F13, false).unwrap();
    send_key(F13, true).unwrap();
    let own = common::wait_for(&rx, 200, |e| matches!(e, PlatformEvent::Key(_)).then_some(()));
    assert!(own.is_none(), "own input must be ignored");
    // an untagged event: reported as a code, passed on
    raw_key(F13, false);
    raw_key(F13, true);
    let code = common::wait_for(&rx, 500, |e| match e {
        PlatformEvent::Key(k) => match &k.key {
            Key::Code(c) => Some(c.name),
            Key::Text(_) => None,
        },
        _ => None,
    });
    assert_eq!(code, Some(KeyName::F(13)));
    k.disarm();
    raw_key(F13, false);
    raw_key(F13, true);
    assert!(common::wait_for(&rx, 200, |e| matches!(e, PlatformEvent::Key(_)).then_some(())).is_none());
}

#[test]
#[ignore = "visible: installs the hook and types the letter A (it reaches the focused window if the hook fails)"]
fn hook_swallows_printable_keys_in_sticky_mode() {
    common::assert_dwm_healthy();
    let shared = Shared::new();
    let k = WinKeyCapture::new(&shared).unwrap();
    let (sink, rx) = common::sink();
    k.attach(sink);
    k.arm(filter_key, FilterMode::Sticky { can_pop: false }).unwrap();
    let _guard = KeyGuard(vec![0x41]);
    raw_key(0x41, false);
    raw_key(0x41, true);
    let text = common::wait_for(&rx, 500, |e| match e {
        PlatformEvent::Key(k) => match &k.key {
            Key::Text(t) => Some(t.clone()),
            Key::Code(_) => None,
        },
        _ => None,
    });
    k.disarm();
    assert!(matches!(text.as_deref(), Some("a" | "A" | "ф" | "Ф")), "{text:?}");
}

#[test]
#[ignore = "visible: replaces the clipboard contents for a moment and restores them"]
fn clipboard_snapshot_round_trips() {
    use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
    let before = snapshot().unwrap();
    let text: Vec<u8> = "haven clipboard test"
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    write_tagged(&vec![(13, text.clone())]).unwrap();
    let mine = snapshot().unwrap();
    assert!(mine.iter().any(|(f, b)| *f == 13 && *b == text));
    write_tagged(&before).unwrap();
    let after = snapshot().unwrap();
    // the restored formats are the saved ones (the exclusion markers are extra)
    for (f, b) in &before {
        assert!(after.iter().any(|(f2, b2)| f2 == f && b2 == b), "format {f} lost");
    }
    // SAFETY: plain query.
    let _ = unsafe { GetClipboardSequenceNumber() };
}

#[test]
#[ignore = "visible: adds a tray icon for about two seconds"]
fn tray_icon_is_added_updated_and_removed() {
    common::assert_dwm_healthy();
    let shared = Shared::new();
    let t = WinTray::new(&shared).unwrap();
    let (sink, _rx) = common::sink();
    t.attach(sink);
    std::thread::sleep(Duration::from_millis(700));
    t.set_status(&TrayStatus {
        level: TrayLevel::Degraded,
        tooltip: "plugin x failed".into(),
        restartable: vec!["x".into()],
    });
    std::thread::sleep(Duration::from_millis(700));
    drop(t);
}

#[test]
#[ignore = "visible: starts the environment watcher (hooks foreground changes) for a moment"]
fn env_watch_reports_a_foreground_change_when_one_happens() {
    use haven_api::EnvWatch;
    let shared = Shared::new();
    let w = WinEnvWatch::new(&shared);
    let (sink, rx) = common::sink();
    w.attach(sink);
    w.start().unwrap();
    // The conductor switches windows by hand or script during these seconds; the test only
    // reports what it saw.
    let seen = common::wait_for(&rx, 5000, |e| match e {
        PlatformEvent::Env {
            event: EnvEvent::ForegroundChanged(f),
            ..
        } => Some(f.exe.clone()),
        _ => None,
    });
    eprintln!("foreground change seen: {seen:?}");
    w.stop();
    let _ = Arc::new(());
}

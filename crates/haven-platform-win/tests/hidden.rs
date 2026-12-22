#![allow(clippy::unwrap_used, clippy::cast_possible_wrap, clippy::assert_is_empty)]
#![allow(unsafe_code)]
//! Tests that show no window, register no hotkey, install no hook and send no input.
#![cfg(windows)]

mod common;

use haven_api::{
    Displays, EnvWatch, Foreground, HotkeyHost, Injector, KeyCapture, Overlay,
    PointerFeed, PointerMode, Point, Surface, FilterMode,
};
use haven_platform_win::{
    Shared, WinDisplays, WinEnvWatch, WinForeground, WinHotkeys, WinInjector, WinKeyCapture,
    WinOverlay, WinPointer,
};

#[test]
fn displays_report_one_primary_monitor_with_a_dpi() {
    let d = WinDisplays;
    let all = d.monitors();
    assert!(!all.is_empty());
    assert_eq!(all.iter().filter(|m| m.primary).count(), 1);
    assert!(all[0].primary, "the primary monitor comes first");
    for m in &all {
        assert!(m.rect.w > 0.0 && m.rect.h > 0.0);
        assert!(m.dpi_scale.0 >= 1.0 - f32::EPSILON);
        assert!(m.work_area.w <= m.rect.w + 0.5);
    }
    let centre = all[0].rect.centre();
    assert_eq!(d.at_point(centre).map(|m| m.id), Some(all[0].id));
    assert!(d.at_point(Point::new(-1_000_000.0, -1_000_000.0)).is_none());
}

#[test]
fn shared_clock_does_not_go_back() {
    let c = Shared::new().clock();
    let a = c.now();
    let b = c.now();
    assert!(b >= a);
}

#[test]
fn foreground_query_works_or_says_none() {
    if let Some(info) = WinForeground.current() {
        assert_ne!(info.window, 0);
    }
}

#[test]
fn pointer_feed_starts_and_stops_in_both_modes() {
    let shared = Shared::new();
    let p = WinPointer::new(&shared).unwrap();
    let (sink, _rx) = common::sink();
    p.attach(sink);
    assert!(p.cursor_position().is_some());
    for mode in [PointerMode::Cursor, PointerMode::Raw] {
        p.start(mode).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        p.stop();
    }
}

#[test]
fn overlay_without_show_has_no_buffers_and_rejects_deep_levels() {
    let shared = Shared::new();
    let o = WinOverlay::new(&shared).unwrap();
    let err = o
        .with_buffer(Surface::Wheel(0), &mut |_| panic!("no buffer yet"))
        .unwrap_err();
    assert_eq!(err.kind, "no_buffer");
    assert_eq!(
        o.with_buffer(Surface::Wheel(9), &mut |_| {}).unwrap_err().kind,
        "invalid"
    );
    assert_eq!(o.commit(Surface::Wheel(0), None, 255).unwrap_err().kind, "not_shown");
    o.hide();
}

#[test]
fn env_watch_starts_and_stops() {
    let w = WinEnvWatch::new(&Shared::new());
    let (sink, _rx) = common::sink();
    w.attach(sink);
    w.start().unwrap();
    w.start().unwrap();
    w.stop();
    w.start().unwrap();
    w.stop();
}

#[test]
fn hotkey_host_accepts_an_empty_set() {
    let shared = Shared::new();
    let keys = std::sync::Arc::new(WinKeyCapture::new(&shared).unwrap());
    let h = WinHotkeys::new(&shared, keys).unwrap();
    let none = h.set(&[]).unwrap();
    assert!(none.is_empty());
    assert!(shared.chords().is_empty());
    assert!(WinInjector::new(&shared).chord_released());
}

#[test]
fn disarmed_key_capture_takes_mode_changes_quietly() {
    let shared = Shared::new();
    let k = WinKeyCapture::new(&shared).unwrap();
    k.set_mode(FilterMode::Search);
    k.disarm();
}

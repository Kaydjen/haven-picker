//! The music player in real frames: what it must leave alone, what a partial update hands over,
//! and what a frame costs. Needs Segoe UI or Noto Sans (or `HAVEN_FONT_DIR`).

#![allow(clippy::cast_possible_wrap)]

use std::sync::Arc;

use haven_api::{
    DynView, MenuView, PixelBuffer, PlayerLook, PlayerTrack, PlayerTurn, PlayerView, Point, Rect,
    Stamp, TrailLevel, TurnAim, View, ViewMode,
};
use haven_ui::{FsIcons, WheelRenderer, demo};

struct Buf {
    side: u32,
    data: Vec<u8>,
}

impl Buf {
    fn new(side: u32) -> Self {
        Self {
            side,
            data: vec![0; (side * side * 4) as usize],
        }
    }

    fn pb(&mut self) -> PixelBuffer<'_> {
        PixelBuffer {
            width: self.side,
            height: self.side,
            stride: self.side as usize * 4,
            data: &mut self.data,
        }
    }
}

fn wheel(scale: f32) -> Option<(WheelRenderer, Arc<MenuView>, u32)> {
    let fonts = Arc::new(demo::load_fonts()?);
    let w = WheelRenderer::new(fonts, Box::new(FsIcons::default()));
    let mut menu = demo::menu("m", demo::slots(8, &[], &[]), scale);
    menu.player = true;
    let menu = Arc::new(menu);
    let side = WheelRenderer::extent(&menu) as u32 * 2;
    Some((w, menu, side))
}

fn player() -> PlayerView {
    PlayerView {
        track: Arc::new(PlayerTrack {
            id: "a".into(),
            title: Some("Night Ferry".into()),
            artist: Some("Coastline Radio".into()),
            image: None,
        }),
        playing: true,
        length_ms: Some(200_000),
        position_ms: 50_000,
        at: Stamp(0),
        rate: 1.0,
        volume: Some(0.5),
        hint: Some("Click: pause".into()),
        in_hole: false,
        turn: None,
        can_turn: true,
        look: PlayerLook::default(),
    }
}

fn sticky(menu: &Arc<MenuView>, player: Option<PlayerView>) -> View {
    let mut v = demo::open_view(menu, None, Point::default());
    v.dynamic.mode = ViewMode::Sticky;
    v.dynamic.player = player;
    v
}

/// Frames every 8 ms until past the open animation and the fades.
fn settle(w: &mut WheelRenderer, view: &View, from: u64, buf: &mut Buf) -> u64 {
    let mut now = from;
    for _ in 0..60 {
        w.frame(view, now, &mut buf.pb());
        now += 8;
    }
    now
}

fn closed() -> View {
    View {
        menu: None,
        dynamic: DynView::default(),
    }
}

/// The settled picture of `view` from a fresh start.
fn picture(w: &mut WheelRenderer, view: &View, side: u32) -> Vec<u8> {
    let mut buf = Buf::new(side);
    w.frame(&closed(), 0, &mut buf.pb());
    settle(w, view, 1000, &mut buf);
    buf.data
}

#[test]
fn a_nested_wheel_and_the_closing_flash_show_no_player() {
    let Some((mut w, menu, side)) = wheel(1.0) else {
        return;
    };
    let mut nested = sticky(&menu, None);
    nested.dynamic.trail = vec![TrailLevel {
        menu: menu.clone(),
        centre: Point::default(),
        chosen: 1,
    }];
    let mut closing = sticky(&menu, None);
    closing.dynamic.mode = ViewMode::Closing;
    closing.dynamic.flash = Some(2);
    for view in [nested, closing] {
        let plain = picture(&mut w, &view, side);
        let mut with = view.clone();
        with.dynamic.player = Some(player());
        assert!(
            picture(&mut w, &with, side) == plain,
            "{:?}",
            view.dynamic.mode
        );
    }
}

#[test]
fn the_held_wheel_shows_the_same_player() {
    let Some((mut w, menu, side)) = wheel(1.0) else {
        return;
    };
    let tapped = sticky(&menu, Some(player()));
    let mut held = tapped.clone();
    held.dynamic.mode = ViewMode::Hold;
    assert!(picture(&mut w, &held, side) == picture(&mut w, &tapped, side));
}

#[test]
fn a_player_that_goes_away_leaves_the_pixels_as_without_one() {
    let Some((mut w, menu, side)) = wheel(1.0) else {
        return;
    };
    let without = sticky(&menu, None);
    let plain = picture(&mut w, &without, side);
    assert!(picture(&mut w, &sticky(&menu, Some(player())), side) != plain);

    let mut buf = Buf::new(side);
    w.frame(&closed(), 0, &mut buf.pb());
    let now = settle(&mut w, &sticky(&menu, Some(player())), 1000, &mut buf);
    settle(&mut w, &without, now, &mut buf);
    assert!(buf.data == plain);
}

/// Every changed pixel lies inside the reported box.
fn assert_inside(before: &[u8], after: &[u8], side: u32, dirty: Option<Rect>, step: usize) {
    for (i, (a, b)) in before.chunks_exact(4).zip(after.chunks_exact(4)).enumerate() {
        if a != b {
            let (x, y) = ((i % side as usize) as f32, (i / side as usize) as f32);
            let inside = dirty
                .is_some_and(|r| x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h);
            assert!(inside, "step {step}: pixel {x},{y} changed outside {dirty:?}");
        }
    }
}

#[test]
fn partial_updates_equal_a_full_redraw() {
    let Some((mut w, menu, side)) = wheel(1.0) else {
        return;
    };
    let base = player();
    let change = |f: &dyn Fn(&mut PlayerView)| {
        let mut v = base.clone();
        f(&mut v);
        v
    };
    let turned = change(&|v| {
        v.turn = Some(PlayerTurn {
            angle: 75.0,
            aim: TurnAim::Seek(60_000),
        });
    });
    // (player, hot slot, time until the frame)
    let steps: Vec<(Option<PlayerView>, Option<usize>, u64)> = vec![
        (Some(base.clone()), None, 33),
        (Some(base.clone()), None, 700),
        (Some(base.clone()), Some(2), 50),
        (Some(base.clone()), Some(2), 500),
        (Some(base.clone()), None, 500),
        (Some(change(&|v| v.volume = Some(0.8))), None, 33),
        (Some(change(&|v| v.volume = Some(0.8))), None, 2000),
        (Some(change(&|v| v.in_hole = true)), None, 33),
        (Some(change(&|v| v.in_hole = true)), None, 1100),
        (Some(turned), None, 33),
        (Some(change(&|v| v.playing = false)), None, 500),
        (Some(change(&|v| v.look.title = false)), None, 33),
        (None, None, 33),
        (Some(base.clone()), None, 33),
    ];
    let mut buf = Buf::new(side);
    w.frame(&closed(), 0, &mut buf.pb());
    let mut now = settle(&mut w, &sticky(&menu, Some(base.clone())), 1000, &mut buf);
    for (i, (player, hot, after)) in steps.into_iter().enumerate() {
        let mut view = sticky(&menu, player);
        view.dynamic.hot = hot;
        now += after;
        let before = buf.data.clone();
        let out = w.frame(&view, now, &mut buf.pb());
        assert_inside(&before, &buf.data, side, out.dirty, i);
        // the same moment drawn from nothing
        w.invalidate(0);
        let mut full = Buf::new(side);
        w.frame(&view, now, &mut full.pb());
        assert!(full.data == buf.data, "step {i} differs from a full redraw");
    }
}

#[test]
fn a_still_player_hands_over_nothing() {
    let Some((mut w, menu, side)) = wheel(1.0) else {
        return;
    };
    let mut paused = player();
    paused.playing = false;
    let view = sticky(&menu, Some(paused));
    let mut buf = Buf::new(side);
    w.frame(&closed(), 0, &mut buf.pb());
    let now = settle(&mut w, &view, 1000, &mut buf);
    let out = w.frame(&view, now + 5000, &mut buf.pb());
    assert_eq!(out.dirty, None);
    assert_eq!(out.next_ms, None);
    assert!(out.done_animating);
}

/// `cargo test -p haven-ui --release --test player -- --ignored --nocapture frame_cost`
#[test]
#[ignore = "timing: run in a release build"]
fn frame_cost_of_a_turning_record() {
    for scale in [1.0, 2.25] {
        let Some((mut w, menu, side)) = wheel(scale) else {
            return;
        };
        let view = sticky(&menu, Some(player()));
        let mut buf = Buf::new(side);
        w.frame(&closed(), 0, &mut buf.pb());
        let mut now = settle(&mut w, &view, 1000, &mut buf);
        let mut times = Vec::new();
        let mut boxed = 0.0;
        for _ in 0..600 {
            now += 33;
            let t = std::time::Instant::now();
            let out = w.frame(&view, now, &mut buf.pb());
            times.push(t.elapsed().as_secs_f64() * 1000.0);
            boxed = out.dirty.map_or(boxed, |r| r.w * r.h);
        }
        times.sort_by(f64::total_cmp);
        let mean = times.iter().sum::<f64>() / times.len() as f64;
        println!(
            "scale {scale}: median {:.3} ms, mean {mean:.3} ms, worst {:.3} ms, \
             {:.1} % of one core at 30 fps, box {boxed} of {} px",
            times[times.len() / 2],
            times[times.len() - 1],
            mean * 30.0 / 10.0,
            side * side
        );
    }
}

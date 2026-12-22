//! Frame-time numbers at scale 2.25 against the budgets (release build):
//! open-animation frame <= 8 ms, hot frame <= 2 ms, panel redraw <= 4 ms.
//!
//! `cargo run -p haven-ui --example bench --release`

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_arguments,
    clippy::cast_possible_wrap
)]

mod common;

use std::sync::Arc;
use std::time::Instant;

use haven_api::{DynView, MenuView, Point, SearchRow, SearchView, ToastKind, ToastView, ViewMode};
use haven_ui::demo;
use haven_ui::wheel::build_layers;
use haven_ui::{FsIcons, Theme};

use common::{Buf, renderers, wheel_side};

fn stats(v: &mut [f64]) -> (f64, f64, f64) {
    v.sort_by(|a, b| a.partial_cmp(b).expect("no NaN"));
    let at = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
    (at(0.5), at(0.9), v[v.len() - 1])
}

fn line(name: &str, v: &mut [f64], budget: Option<f64>) {
    let (m, p90, max) = stats(v);
    let verdict = budget.map_or(String::new(), |b| {
        format!("  budget {b} ms: {}", if p90 <= b { "ok" } else { "OVER" })
    });
    println!("{name:<44} median {m:6.2} ms  p90 {p90:6.2} ms  max {max:6.2} ms{verdict}");
}

fn main() {
    let scale = 2.25;
    let (mut wheel, mut panel) = renderers();
    let fonts = wheel.fonts().clone();

    // Cache build.
    for n in [8, 12] {
        let menu = demo::menu("b", demo::slots(n, &[], &[]), scale);
        let mut v = Vec::new();
        let mut bytes = 0;
        for _ in 0..15 {
            let t = Instant::now();
            let l = build_layers(&menu, scale, &fonts, &FsIcons::default());
            v.push(t.elapsed().as_secs_f64() * 1000.0);
            bytes = l.bytes;
        }
        line(
            &format!(
                "cache build, {n} slots, 2.25x ({:.1} MB)",
                bytes as f64 / 1e6
            ),
            &mut v,
            None,
        );
    }

    // Open animation: frames every 4 ms (a worst-case pace) from the closed state.
    let menu: Arc<MenuView> = Arc::new(demo::menu("o", demo::slots(8, &[], &[]), scale));
    wheel.prepare(&menu);
    let view = demo::open_view(&menu, Some(1), Point::new(30.0, -60.0));
    let side = wheel_side(&view);
    let mut buf = Buf::new(side, side);
    println!("buffer {side}x{side} px");
    let mut closed = view.clone();
    closed.dynamic.mode = ViewMode::Closed;
    let mut open = Vec::new();
    let mut open_frames = 0;
    for run in 0..30u64 {
        let t0 = 100_000 + run * 10_000;
        wheel.frame(&closed, t0 - 1, &mut buf.pixel_buffer());
        let mut t = 0;
        while t <= 200 {
            let s = Instant::now();
            let out = wheel.frame(&view, t0 + t, &mut buf.pixel_buffer());
            let ms = s.elapsed().as_secs_f64() * 1000.0;
            if out.dirty.is_some() && !out.done_animating {
                open.push(ms);
                open_frames += 1;
            }
            t += 4;
        }
    }
    println!("open animation frames measured: {open_frames}");
    line(
        "open animation frame (8 slots, 2.25x)",
        &mut open,
        Some(8.0),
    );

    // Hot change: the pointer moves to the next slot every 150 ms; frames every 16 ms while the
    // 100 ms transition runs (two sectors change).
    let mut hot = Vec::new();
    let mut t = 1_000_000;
    let mut view = view;
    wheel.frame(&view, t, &mut buf.pixel_buffer());
    for i in 0..60 {
        view.dynamic.hot = Some(i % 8);
        for _ in 0..9 {
            t += 16;
            let a = Instant::now();
            let out = wheel.frame(&view, t, &mut buf.pixel_buffer());
            let ms = a.elapsed().as_secs_f64() * 1000.0;
            if out.dirty.is_some() {
                hot.push(ms);
            }
        }
    }
    line(
        "hot change frame (one change, 100 ms tween)",
        &mut hot,
        Some(2.0),
    );

    // Stress: the hot slot changes every frame, so about six tweens overlap.
    let mut sweep = Vec::new();
    for i in 0..400 {
        t += 16;
        view.dynamic.hot = Some(i % 8);
        let a = Instant::now();
        let out = wheel.frame(&view, t, &mut buf.pixel_buffer());
        let ms = a.elapsed().as_secs_f64() * 1000.0;
        if out.dirty.is_some() {
            sweep.push(ms);
        }
    }
    line(
        "fast sweep frame (change every frame, stress)",
        &mut sweep,
        None,
    );

    // Pointer-only frame (dot moves).
    let mut dot = Vec::new();
    for i in 0..400 {
        t += 16;
        view.dynamic.dot = Point::new((i % 40) as f32, -(i % 30) as f32);
        let a = Instant::now();
        let out = wheel.frame(&view, t, &mut buf.pixel_buffer());
        let ms = a.elapsed().as_secs_f64() * 1000.0;
        if out.dirty.is_some() {
            dot.push(ms);
        }
    }
    line("dot move frame", &mut dot, Some(2.0));

    // Panel redraw: search with 6 rows, typing.
    let theme = Theme::default();
    let rows: Vec<SearchRow> = (0..6)
        .map(|i| SearchRow {
            new: false,
            title: format!("Terminal {i}"),
            subtitle: Some("C:\\Windows\\System32\\cmd.exe".to_owned()),
            plugin: "apps".to_owned(),
            icon: Some("builtin:terminal".to_owned()),
            dim: i == 4,
            id: i.to_string(),
            loading: false,
        })
        .collect();
    let mk = |q: &str, sel: usize| DynView {
        mode: ViewMode::Search,
        search: Some(SearchView {
            query: q.to_owned(),
            scope: None,
            rows: rows.clone(),
            selected: Some(sel),
            ..SearchView::default()
        }),
        toast: Some(ToastView::plain(ToastKind::Info, "ok")),
        ..DynView::default()
    };
    let d0 = mk("t", 0);
    let lay = panel.layout(&d0, &theme);
    let (w, h) = lay.size_px(scale);
    let mut pbuf = Buf::new(w, h);
    println!("panel buffer {w}x{h} px");
    let first = Instant::now();
    panel.render(&d0, &theme, scale, &mut pbuf.pixel_buffer());
    println!(
        "panel first render {:.2} ms",
        first.elapsed().as_secs_f64() * 1000.0
    );
    let mut pv = Vec::new();
    for i in 0..200 {
        let d = mk(&"terminal"[..=(i % 8)], i % 6);
        let a = Instant::now();
        panel.render(&d, &theme, scale, &mut pbuf.pixel_buffer());
        pv.push(a.elapsed().as_secs_f64() * 1000.0);
    }
    line(
        "panel redraw (search+6 rows+toast, 2.25x)",
        &mut pv,
        Some(4.0),
    );
    println!("cache: {:?}", wheel.cache_stats());
}

//! Renders real frames into buffers and checks what changed. Needs Segoe UI or Noto Sans (or `HAVEN_FONT_DIR`).

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_arguments,
    clippy::cast_possible_wrap
)]

use std::sync::Arc;

use haven_api::{
    CardButton, CardView, DynView, PixelBuffer, Point, RequestId, SearchRow, SearchView, ToastKind,
    ToastView, TrailLevel, View, ViewMode,
};
use haven_ui::demo;
use haven_ui::panel::PanelRenderer;
use haven_ui::{FsIcons, Theme, WheelRenderer};

struct Buf {
    w: u32,
    h: u32,
    data: Vec<u8>,
}

impl Buf {
    fn new(w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            data: vec![0; (w * h * 4) as usize],
        }
    }

    fn pb(&mut self) -> PixelBuffer<'_> {
        PixelBuffer {
            width: self.w,
            height: self.h,
            stride: self.w as usize * 4,
            data: &mut self.data,
        }
    }

    fn has_accent(&self) -> bool {
        // BGRA: strongly red pixel.
        self.data
            .chunks_exact(4)
            .any(|p| p[3] == 255 && p[2] > 200 && p[1] < 80 && p[0] < 80)
    }
}

fn wheel() -> Option<(WheelRenderer, Arc<haven_api::MenuView>, u32)> {
    let fonts = Arc::new(demo::load_fonts()?);
    let w = WheelRenderer::new(fonts, Box::new(FsIcons::default()));
    let menu = Arc::new(demo::menu("m", demo::slots(8, &[], &[]), 1.0));
    let side = WheelRenderer::extent(&menu) as u32 * 2;
    Some((w, menu, side))
}

#[test]
fn first_frame_is_full_then_nothing_changes() {
    let Some((mut w, menu, side)) = wheel() else {
        return;
    };
    let mut b = Buf::new(side, side);
    let v = demo::open_view(&menu, None, Point::default());
    let a = w.frame(&v, 1000, &mut b.pb());
    assert_eq!(
        a.dirty.map(|r| (r.w, r.h)),
        Some((side as f32, side as f32))
    );
    assert!(!a.done_animating);
    let f = w.frame(&v, 1400, &mut b.pb());
    assert!(f.dirty.is_some(), "last stagger step still changes pixels");
    let g = w.frame(&v, 1500, &mut b.pb());
    assert!(g.done_animating);
    assert!(g.dirty.is_none(), "same pixels, nothing to commit");
    assert_eq!(g.alpha, 255);
    assert!(!b.has_accent(), "no accent without a hot slot");
}

#[test]
fn hot_change_touches_two_sectors_only() {
    let Some((mut w, menu, side)) = wheel() else {
        return;
    };
    let mut b = Buf::new(side, side);
    let mut v = demo::open_view(&menu, Some(0), Point::default());
    w.frame(&v, 1000, &mut b.pb());
    w.frame(&v, 2000, &mut b.pb());
    assert!(b.has_accent(), "the hot slot carries the accent");
    v.dynamic.hot = Some(4);
    // The accent follows the new target at once; the lift tween starts at the change.
    assert!(w.frame(&v, 2016, &mut b.pb()).dirty.is_some());
    let f = w.frame(&v, 2040, &mut b.pb());
    let r = f.dirty.expect("changed");
    // Slot 0 (top) and slot 4 (bottom): the union is tall, but never the whole window area.
    assert!(r.w * r.h < (side * side) as f32 * 0.9);
    assert!(
        r.h > r.w,
        "two opposite sectors are tall and narrow-ish: {r:?}"
    );
    assert!(!f.done_animating, "hot transition runs for 100 ms");
    let done = w.frame(&v, 2200, &mut b.pb());
    assert!(done.done_animating);
}

#[test]
fn dot_move_dirties_a_small_rect() {
    let Some((mut w, menu, side)) = wheel() else {
        return;
    };
    let mut b = Buf::new(side, side);
    let mut v = demo::open_view(&menu, None, Point::default());
    w.frame(&v, 1000, &mut b.pb());
    w.frame(&v, 2000, &mut b.pb());
    v.dynamic.dot = Point::new(40.0, -30.0);
    let f = w.frame(&v, 2016, &mut b.pb());
    let r = f.dirty.expect("dot moved");
    assert!(r.w < 200.0 && r.h < 200.0, "{r:?}");
}

#[test]
fn closed_view_clears_once() {
    let Some((mut w, menu, side)) = wheel() else {
        return;
    };
    let mut b = Buf::new(side, side);
    let v = demo::open_view(&menu, Some(1), Point::default());
    w.frame(&v, 1000, &mut b.pb());
    w.frame(&v, 2000, &mut b.pb());
    assert!(b.data.iter().any(|&x| x != 0));
    let c = w.frame(&View::closed(), 3000, &mut b.pb());
    assert!(c.dirty.is_some());
    assert!(b.data.iter().all(|&x| x == 0));
    let c2 = w.frame(&View::closed(), 3016, &mut b.pb());
    assert!(c2.dirty.is_none() && c2.done_animating);
}

#[test]
fn cache_is_keyed_by_revisions_and_dpi() {
    let Some((mut w, menu, _)) = wheel() else {
        return;
    };
    w.prepare(&menu);
    w.prepare(&menu);
    assert_eq!(w.cache_stats().builds, 1);
    let mut m2 = (*menu).clone();
    m2.slot_rev = 2;
    w.prepare(&m2);
    assert_eq!(w.cache_stats().builds, 2);
    assert_eq!(w.cache_stats().entries, 1, "the old revision is dropped");
    let mut m3 = m2.clone();
    m3.scale = 2.25;
    w.prepare(&m3);
    assert_eq!(w.cache_stats().entries, 2, "another DPI is another entry");
    let mut m4 = m3.clone();
    m4.theme_rev = 9;
    w.prepare(&m4);
    assert_eq!(w.cache_stats().builds, 4);
}

#[test]
fn parent_levels_are_faded_by_constant_alpha_without_animation() {
    let Some((mut w, menu, side)) = wheel() else {
        return;
    };
    let child = Arc::new(demo::menu("child", demo::slots(5, &[], &[]), 1.0));
    let v = View {
        menu: Some(child),
        dynamic: DynView {
            mode: ViewMode::Hold,
            wheel_visible: true,
            trail: vec![TrailLevel {
                menu,
                centre: Point::new(0.0, 0.0),
                chosen: 1,
            }],
            centre: Point::new(120.0, 0.0),
            dot: Point::new(120.0, 0.0),
            ..DynView::default()
        },
    };
    let mut p = Buf::new(side, side);
    let f = w.frame_level(&v, 0, 1000, &mut p.pb());
    assert!(f.alpha < 255 && f.alpha > 0);
    assert!(f.done_animating);
    assert!(p.has_accent(), "the chosen slot of the parent stays lit");
    let again = w.frame_level(&v, 0, 1016, &mut p.pb());
    assert!(again.dirty.is_none(), "trail is not redrawn");
    // the label-free look of the parent was not ready: it is asked for once, then used
    let pending = w.take_pending_trail();
    assert_eq!(pending.len(), 1);
    assert!(pending[0].slots.iter().all(|s| s.label.is_empty()));
    w.prepare(&pending[0]);
    let after = w.frame_level(&v, 0, 1032, &mut p.pb());
    assert!(after.dirty.is_some(), "redrawn with the quiet look");
    let rest = w.take_pending_trail();
    assert_eq!(rest.len(), 0);
    let mut c = Buf::new(side, side);
    let f1 = w.frame(&v, 1000, &mut c.pb());
    assert!(f1.alpha < 255, "the open ramp starts transparent");
    assert!(!f1.done_animating);
    let f2 = w.frame(&v, 1200, &mut c.pb());
    assert_eq!(f2.alpha, 255);
    assert!(f2.done_animating);
}

#[test]
fn a_closed_folder_is_cleared_after_the_wheel_under_it_was_drawn() {
    let Some((mut w, menu, side)) = wheel() else {
        return;
    };
    let mut child = (*menu).clone();
    child.id = "m/s0".into();
    let child = Arc::new(child);
    let mut root = Buf::new(side, side);
    let mut top = Buf::new(side, side);
    let mut v = demo::open_view(&child, None, Point::default());
    v.dynamic.trail = vec![TrailLevel {
        menu: menu.clone(),
        centre: Point::default(),
        chosen: 0,
    }];
    w.frame_level(&v, 0, 1000, &mut root.pb());
    w.frame_level(&v, 1, 1000, &mut top.pb());
    assert!(top.data.iter().any(|&p| p != 0));
    // back to the root: its frame comes first, as the app draws the levels
    let back = demo::open_view(&menu, None, Point::default());
    w.frame_level(&back, 0, 1100, &mut root.pb());
    let gone = w.frame_level(&back, 1, 1100, &mut top.pb());
    assert!(gone.dirty.is_some(), "the folder's buffer must be committed");
    assert!(top.data.iter().all(|&p| p == 0), "and be empty");
}

#[test]
fn panel_card_returns_button_rects() {
    let Some(fonts) = demo::load_fonts() else {
        return;
    };
    let mut p = PanelRenderer::new(Arc::new(fonts), Box::new(FsIcons::default())).expect("panel");
    let th = Theme::default();
    let d = DynView {
        mode: ViewMode::Hold,
        card: Some(CardView {
            card: RequestId(3),
            title: "T".into(),
            body: "Body text".into(),
            buttons: ["a", "b", "c", "d"]
                .iter()
                .map(|i| CardButton {
                    id: (*i).into(),
                    label: (*i).into(),
                })
                .collect(),
        }),
        ..DynView::default()
    };
    let lay = p.layout(&d, &th);
    let (w, h) = lay.size_px(2.25);
    let mut b = Buf::new(w, h);
    let f = p.render(&d, &th, 2.25, &mut b.pb());
    // at most three buttons, then the close cross
    assert_eq!(f.buttons.len(), 4, "{:?}", f.buttons);
    assert_eq!(f.buttons[3].0, haven_api::CLOSE_BUTTON);
    for (_, r) in &f.buttons {
        assert!(r.x >= 0.0 && r.y >= 0.0 && r.x + r.w <= w as f32 && r.y + r.h <= h as f32);
    }
    assert!(f.buttons[0].1.x + f.buttons[0].1.w <= f.buttons[1].1.x);
    assert!(b.data.chunks_exact(4).any(|p| p[3] > 0));
    // Dropping the card clears the panel buffer.
    let none = DynView::default();
    let g = p.render(&none, &th, 2.25, &mut b.pb());
    assert!(g.dirty.is_some() && g.buttons.is_empty());
    assert!(b.data.iter().all(|&x| x == 0));
}

#[test]
fn panel_search_and_toast_stack_without_overlap() {
    let Some(fonts) = demo::load_fonts() else {
        return;
    };
    let mut p = PanelRenderer::new(Arc::new(fonts), Box::new(FsIcons::default())).expect("panel");
    let th = Theme::default();
    let rows = (0..10)
        .map(|i| SearchRow {
            new: false,
            title: format!("row {i}"),
            subtitle: None,
            plugin: "p".into(),
            icon: None,
            dim: false,
            id: i.to_string(),
            loading: false,
        })
        .collect();
    let d = DynView {
        mode: ViewMode::Search,
        search: Some(SearchView {
            query: "r".into(),
            scope: Some("apps".into()),
            rows,
            selected: Some(9),
            ..SearchView::default()
        }),
        toast: Some(ToastView::plain(ToastKind::Error, "x")),
        ..DynView::default()
    };
    let lay = p.layout(&d, &th);
    let (ly, lh) = lay.list.expect("list block");
    assert!(lay.field_y.expect("field") < ly);
    assert!(lay.toast_y.expect("toast") >= ly + lh);
    assert_eq!(lay.rows_shown.len(), th.max_rows);
    assert!(lay.rows_shown.contains(&9), "the selected row is in view");
    let (w, h) = lay.size_px(1.0);
    let mut b = Buf::new(w, h);
    assert!(p.render(&d, &th, 1.0, &mut b.pb()).dirty.is_some());
}

/// Alpha of the pixel at `r` pixels from the centre towards `deg` (0 = up, clockwise).
fn alpha_at(b: &Buf, r: f32, deg: f32) -> u8 {
    let a = deg.to_radians();
    let x = (b.w as f32 / 2.0 + r * a.sin()).round() as u32;
    let y = (b.h as f32 / 2.0 - r * a.cos()).round() as u32;
    b.data[((y * b.w + x) * 4 + 3) as usize]
}

#[test]
fn wheel_has_an_opaque_base_so_gaps_never_show_the_background() {
    let Some((mut w, menu, side)) = wheel() else {
        return;
    };
    let mut b = Buf::new(side, side);
    let v = demo::open_view(&menu, None, Point::default());
    w.frame(&v, 1000, &mut b.pb());
    w.frame(&v, 2000, &mut b.pb());
    // between hub and sectors, and across the gaps between sectors, every pixel is opaque
    for step in 0..720 {
        let deg = step as f32 * 0.5;
        for r in [44.0, 80.0, 120.0] {
            assert_eq!(alpha_at(&b, r, deg), 255, "r {r} at {deg} deg");
        }
    }
    // outside the wheel the shadow only fades: no jump between neighbouring pixels
    let mut prev = alpha_at(&b, 175.0, 180.0);
    for r in 176..195 {
        let a = alpha_at(&b, r as f32, 180.0);
        assert!(u16::from(prev) <= u16::from(a) + 9 && a <= prev.saturating_add(9), "r {r}: {prev} -> {a}");
        prev = a;
    }
}

#[test]
fn a_closable_message_has_a_body_and_a_cross_area() {
    let Some(fonts) = demo::load_fonts() else {
        return;
    };
    let mut p = PanelRenderer::new(Arc::new(fonts), Box::new(FsIcons::default())).expect("panel");
    let th = Theme::default();
    let mut toast = ToastView::plain(ToastKind::Error, "Terminal: could not start the program");
    toast.id = 9;
    toast.closable = true;
    let d = DynView {
        toast: Some(toast.clone()),
        ..DynView::default()
    };
    let lay = p.layout(&d, &th);
    let (w, h) = lay.size_px(1.0);
    let mut b = Buf::new(w, h);
    let f = p.render(&d, &th, 1.0, &mut b.pb());
    let ids: Vec<&str> = f.buttons.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, [haven_api::OPEN_BUTTON, haven_api::CLOSE_BUTTON]);
    let (body, cross) = (&f.buttons[0].1, &f.buttons[1].1);
    assert!(cross.x > body.x + body.w / 2.0, "the cross is at the right end");
    assert!(cross.x + cross.w <= body.x + body.w + 0.5);
    // a plain toast takes no mouse
    let plain = DynView {
        toast: Some(ToastView::plain(ToastKind::Info, "ok")),
        ..DynView::default()
    };
    let f = p.render(&plain, &th, 1.0, &mut b.pb());
    assert_eq!(f.buttons.len(), 0);
}

#[test]
fn a_message_alone_is_as_wide_as_its_text() {
    let Some(fonts) = demo::load_fonts() else {
        return;
    };
    let p = PanelRenderer::new(Arc::new(fonts), Box::new(FsIcons::default())).expect("panel");
    let th = Theme::default();
    let width = |text: &str, closable: bool| {
        let mut toast = ToastView::plain(ToastKind::Info, text);
        toast.closable = closable;
        p.layout(&DynView { toast: Some(toast), ..DynView::default() }, &th).width
    };
    let name = width("main (1 of 6)", false);
    assert!(name > 80.0 && name < 200.0, "{name}");
    assert!(width("main (1 of 6)", true) > name, "room for the cross");
    assert_eq!(width(&"long ".repeat(60), false), th.search_width);
}

#[test]
fn a_long_card_body_is_cut_to_a_few_lines() {
    let Some(fonts) = demo::load_fonts() else {
        return;
    };
    let p = PanelRenderer::new(Arc::new(fonts), Box::new(FsIcons::default())).expect("panel");
    let th = Theme::default();
    let card = |body: String| DynView {
        card: Some(CardView {
            card: RequestId(1),
            title: "t".into(),
            body,
            buttons: Vec::new(),
        }),
        ..DynView::default()
    };
    let short = p.layout(&card("one line".into()), &th).height;
    let long = p.layout(&card("word ".repeat(2000)), &th).height;
    let longer = p.layout(&card("word ".repeat(4000)), &th).height;
    assert!(long > short);
    assert!((long - longer).abs() < 0.01, "capped: {long} vs {longer}");
}

//! Renders the search field and the result list in each state. With `HAVEN_SHOTS=<dir>` the
//! frames are also written there as PNG files (over a mid-grey backdrop) for a visual check.
//! Needs Segoe UI or Noto Sans (or `HAVEN_FONT_DIR`); the tests do nothing without a font.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use haven_api::{
    DynView, FieldPlace, FieldView, PixelBuffer, SearchRow, SearchView, TextView, ViewMode,
};
use haven_ui::demo;
use haven_ui::panel::{
    field_size_px, FieldRenderer, ListSlot, PanelRenderer, FIELD_CLOSE_ID, FIELD_ID, PIN_ID,
    ROW_PREFIX,
};
use haven_ui::{FsIcons, Theme};

const SCALE: f32 = 1.5;

struct Buf {
    w: u32,
    h: u32,
    data: Vec<u8>,
}

impl Buf {
    fn new((w, h): (u32, u32)) -> Self {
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

    fn count(&self, f: impl Fn(u8, u8, u8, u8) -> bool) -> usize {
        self.data
            .chunks_exact(4)
            .filter(|p| f(p[2], p[1], p[0], p[3]))
            .count()
    }

    fn save(&self, name: &str) {
        let Some(dir) = std::env::var_os("HAVEN_SHOTS") else {
            return;
        };
        let mut rgb = Vec::with_capacity((self.w * self.h * 3) as usize);
        for p in self.data.chunks_exact(4) {
            let a = u32::from(p[3]);
            for c in [p[2], p[1], p[0]] {
                // premultiplied over a grey backdrop
                rgb.push((u32::from(c) + (255 - a) * 56 / 255).min(255) as u8);
            }
        }
        let path = PathBuf::from(dir).join(format!("{name}.png"));
        let file = std::fs::File::create(path).expect("shot file");
        let mut enc = png::Encoder::new(file, self.w, self.h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .expect("png header")
            .write_image_data(&rgb)
            .expect("png data");
    }
}

fn row(title: &str, sub: Option<&str>, new: bool) -> SearchRow {
    SearchRow {
        title: title.into(),
        subtitle: sub.map(Into::into),
        plugin: "apps".into(),
        icon: None,
        new,
        dim: false,
        id: title.into(),
        loading: false,
    }
}

fn rows(n: usize) -> Vec<SearchRow> {
    let names = [
        "Visual Studio Code",
        "Visual Studio 2022",
        "Windows Terminal",
        "Notepad",
        "Steam",
        "Firefox",
        "Discord",
        "Calculator",
    ];
    (0..n)
        .map(|i| {
            row(
                names[i % names.len()],
                Some("C:\\Program Files\\App\\app.exe"),
                i == 1,
            )
        })
        .collect()
}

fn text(s: &str, caret: usize, anchor: usize) -> TextView {
    TextView {
        text: s.into(),
        caret,
        anchor,
    }
}

fn menu_view(t: TextView, search: Option<SearchView>) -> DynView {
    DynView {
        mode: ViewMode::Search,
        field: Some(FieldView {
            text: t,
            active: true,
            blurred: false,
            place: FieldPlace::OverWheel,
            can_pin: true,
        }),
        search,
        ..DynView::default()
    }
}

fn search(q: &str, n: usize, selected: usize) -> SearchView {
    SearchView {
        query: q.into(),
        rows: rows(n),
        selected: Some(selected),
        max_rows: 6,
        ..SearchView::default()
    }
}

fn panel() -> Option<PanelRenderer> {
    let fonts = Arc::new(demo::load_fonts()?);
    let mut p = PanelRenderer::new(fonts, Box::new(FsIcons::default())).expect("panel");
    p.set_blink(false);
    Some(p)
}

fn draw(p: &mut PanelRenderer, d: &DynView, th: &Theme, name: &str) -> (Buf, haven_ui::PanelFrame) {
    let lay = p.layout(d, th);
    let mut b = Buf::new(lay.size_px(SCALE));
    let f = p.render(d, th, SCALE, &mut b.pb());
    b.save(name);
    (b, f)
}

fn is_red(r: u8, g: u8, b: u8, a: u8) -> bool {
    a > 100 && r > 120 && g < 90 && b < 90
}

#[test]
fn empty_field_shows_the_placeholder_and_no_list() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let d = menu_view(text("", 0, 0), None);
    let lay = p.layout(&d, &th);
    assert_eq!(lay.list, None);
    assert_eq!(lay.height, th.search_height);
    let (b, f) = draw(&mut p, &d, &th, "field-empty");
    // the placeholder is grey text on black: some light pixels, no red except the caret
    assert!(b.count(|r, g, bl, a| a == 255 && r > 60 && g > 60 && bl > 60) > 50);
    assert!(f.field.is_some());
    let ids: Vec<&str> = f.buttons.iter().map(|(i, _)| i.as_str()).collect();
    assert!(ids.contains(&FIELD_ID) && ids.contains(&PIN_ID), "{ids:?}");
    // the ink field is true black: no fill other than the field colour
    assert!(b.count(|r, g, bl, a| a == 255 && r < 12 && g < 12 && bl < 12) > 1000);
}

#[test]
fn typed_text_with_a_selection_paints_the_selection() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let plain = menu_view(text("visual studio", 13, 13), None);
    let (a, _) = draw(&mut p, &plain, &th, "field-typed");
    let sel = menu_view(text("visual studio", 6, 0), None);
    let (b, _) = draw(&mut p, &sel, &th, "field-selection");
    // selection colour is the accent at 35 %: a dark red block that the plain frame lacks
    let dark_red = |r: u8, g: u8, bl: u8, al: u8| al == 255 && r > 40 && r < 120 && g < 30 && bl < 30;
    assert!(b.count(dark_red) > a.count(dark_red) + 200);
}

#[test]
fn the_caret_blinks_only_when_asked_and_only_in_an_active_field() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let d = menu_view(text("ab", 2, 2), None);
    let (_, f) = draw(&mut p, &d, &th, "field-caret");
    assert_eq!(f.redraw_in, None, "blink is off in this renderer");
    p.set_blink(true);
    let (_, f) = draw(&mut p, &d, &th, "field-caret-blink");
    let t = f.redraw_in.expect("a blink timer");
    assert!(t.as_millis() > 0 && t.as_millis() <= 530, "{t:?}");
    let mut idle = d.clone();
    idle.field.as_mut().expect("field").active = false;
    let (_, f) = draw(&mut p, &idle, &th, "field-idle");
    assert_eq!(f.redraw_in, None);
}

#[test]
#[allow(clippy::many_single_char_names)]
fn list_below_has_rows_selection_bar_and_new_mark() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let d = menu_view(text("vis", 3, 3), Some(search("vis", 8, 0)));
    let lay = p.layout(&d, &th);
    let (ly, lh) = lay.list.expect("list");
    assert!(ly > th.search_height && !lay.above);
    assert_eq!(lay.rows_shown, 0..6);
    assert!((lh - (12.0 + 6.0 * th.row_height)).abs() < 0.01);
    let (b, f) = draw(&mut p, &d, &th, "field-list-below");
    assert!(b.count(is_red) > 20, "selected bar and NEW pill are red");
    let rows: Vec<&str> = f
        .buttons
        .iter()
        .filter(|(i, _)| i.starts_with(ROW_PREFIX))
        .map(|(i, _)| i.as_str())
        .collect();
    assert_eq!(rows.len(), 6);
    // without the new mark the NEW pill disappears
    let mut plain = d.clone();
    for r in &mut plain.search.as_mut().expect("search").rows {
        r.new = false;
    }
    let (c, _) = draw(&mut p, &plain, &th, "field-list-no-new");
    let pill = |r: u8, g: u8, bl: u8, a: u8| a == 255 && r > 20 && r < 60 && g < 14 && bl < 14;
    assert!(b.count(pill) > c.count(pill));
}

#[test]
fn list_above_puts_the_best_row_next_to_the_field() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let d = menu_view(text("vis", 3, 3), Some(search("vis", 8, 0)));
    p.set_slot(Some(ListSlot {
        above: true,
        rows: 4,
    }));
    let lay = p.layout(&d, &th);
    let (ly, lh) = lay.list.expect("list");
    assert!(lay.above && ly == 0.0 && lay.field_y.expect("field") > ly + lh);
    assert_eq!(lay.rows_shown.len(), 4);
    let (_, f) = draw(&mut p, &d, &th, "field-list-above");
    let y_of = |id: &str| f.buttons.iter().find(|(i, _)| i == id).expect("row").1.y;
    // row 0 is the one nearest the field: the lowest of the list
    assert!(y_of(&format!("{ROW_PREFIX}0")) > y_of(&format!("{ROW_PREFIX}3")));
    p.set_slot(None);
}

#[test]
fn rows_scroll_with_first_and_keep_the_selection_visible() {
    let Some(p) = panel() else { return };
    let th = Theme::default();
    let mut s = search("a", 20, 12);
    s.first = 10;
    let d = menu_view(text("a", 1, 1), Some(s));
    let lay = p.layout(&d, &th);
    assert_eq!(lay.rows_shown, 10..16);
    let mut s = search("a", 20, 3);
    s.first = 10;
    let d = menu_view(text("a", 1, 1), Some(s));
    assert_eq!(p.layout(&d, &th).rows_shown, 3..9);
}

#[test]
fn pinned_field_outline_follows_the_focus() {
    let Some(fonts) = demo::load_fonts() else { return };
    let mut r = FieldRenderer::new(Arc::new(fonts), Box::new(FsIcons::default())).expect("field");
    r.set_blink(false);
    let th = Theme::default();
    let t = text("notes", 5, 5);
    let size = field_size_px(&th, SCALE);
    let mut on = Buf::new(size);
    let fon = r.render_field(&t, true, false, &th, SCALE, &mut on.pb());
    on.save("field-pinned-focused");
    let mut off = Buf::new(size);
    r.render_field(&t, false, false, &th, SCALE, &mut off.pb());
    off.save("field-pinned-unfocused");
    let mut hov = Buf::new(size);
    r.render_field(&t, true, true, &th, SCALE, &mut hov.pb());
    hov.save("field-pinned-hover");
    // focused: red outline; unfocused: grey outline, no strong red outside the pin
    assert!(on.count(is_red) > off.count(is_red) + 100);
    assert_ne!(hov.data, on.data, "hover crosses the pin");
    let pin = fon.pin.expect("pin button");
    assert!(pin.x > size.0 as f32 / 2.0);
    assert!(fon.dirty.is_some());
}

#[test]
#[allow(clippy::many_single_char_names)]
fn the_pin_button_of_the_menu_field_shows_a_tooltip_on_hover() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let d = menu_view(text("", 0, 0), None);
    let (a, fa) = draw(&mut p, &d, &th, "field-pin-idle");
    p.set_pin_hover(true);
    let lay = p.layout(&d, &th);
    assert!(lay.tip_y.is_some() && lay.height > th.search_height);
    let (b, fb) = draw(&mut p, &d, &th, "field-pin-hover");
    assert!(b.h > a.h);
    assert_eq!(fa.pin.is_some(), fb.pin.is_some());
    // a field that cannot be pinned has no pin and no tooltip
    let mut no = d.clone();
    no.field.as_mut().expect("field").can_pin = false;
    let (_, f) = draw(&mut p, &no, &th, "field-no-pin");
    assert!(f.pin.is_none());
    p.set_pin_hover(false);
}

#[test]
fn direct_search_without_a_menu_field_gets_a_field_from_the_query() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let d = DynView {
        mode: ViewMode::Search,
        search: Some(search("note", 3, 0)),
        ..DynView::default()
    };
    let lay = p.layout(&d, &th);
    assert_eq!(lay.field_y, Some(0.0));
    assert!(lay.list.is_some());
    draw(&mut p, &d, &th, "field-direct");
}

#[test]
fn missing_icons_fall_back_to_the_builtin_one() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let mut s = search("a", 2, 0);
    s.rows[0].icon = Some("C:\\no\\such\\icon.png".into());
    let d = menu_view(text("a", 1, 1), Some(s));
    let (b, _) = draw(&mut p, &d, &th, "field-icon-fallback");
    // the fallback tile is drawn in the dim colour: light grey strokes at the row start
    assert!(b.count(|r, g, bl, a| a == 255 && r > 70 && r == g && g == bl) > 100);
}

#[test]
fn zero_jump_invariance_and_hit_offset_at_100_and_225_dpi() {
    let Some(fonts) = demo::load_fonts() else { return };
    let fonts = Arc::new(fonts);
    let mut p = PanelRenderer::new(Arc::clone(&fonts), Box::new(FsIcons::default())).expect("panel");
    p.set_blink(false);
    let th = Theme::default();
    let sample = "hello привет world";

    // Render the same text with caret at different offsets (inactive = no caret bar drawn):
    // every single glyph pixel must be bit-for-bit identical.
    for scale in [1.0_f32, 2.25] {
        let mut ref_buf = None;
        for (i, _) in sample.char_indices() {
            let mut d = menu_view(text(sample, i, i), None);
            d.field.as_mut().expect("field").active = false;
            let lay = p.layout(&d, &th);
            let mut b = Buf::new(lay.size_px(scale));
            p.render(&d, &th, scale, &mut b.pb());
            if let Some(prev) = &ref_buf {
                assert_eq!(&b.data, prev, "glyph pixels jumped at offset {i}, scale {scale}");
            } else {
                ref_buf = Some(b.data);
            }
        }

        // Verify hit_offset matches glyph boundaries at physical px = sizes.field * scale.
        let px = haven_ui::panel::text_sizes(&th).field * scale;
        let bold = th.font_weight >= 600;
        let mut acc = 0.0_f32;
        for (i, c) in sample.char_indices() {
            let adv = fonts.advance(c, px, bold);
            let left_of_center = (acc + adv * 0.25).max(0.0);
            let right_of_center = acc + adv * 0.75;
            assert_eq!(
                p.hit_offset(sample, left_of_center, &th, scale),
                i,
                "left of char '{c}' at scale {scale}"
            );
            assert_eq!(
                p.hit_offset(sample, right_of_center, &th, scale),
                i + c.len_utf8(),
                "right of char '{c}' at scale {scale}"
            );
            acc += adv;
        }
    }
}

#[test]
fn field_scroll_tracks_caret_and_clamps_when_text_shrinks() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let long = "abcdefghijklmnopqrstuvwxyz 0123456789 ".repeat(4);
    let d_end = menu_view(text(&long, long.len(), long.len()), None);
    let (_, f_end) = draw(&mut p, &d_end, &th, "field-scroll-end");
    let scroll_end = f_end.field.expect("field geom").scroll;
    assert!(scroll_end > 50.0, "long text scrolled right: {scroll_end}");

    let d_start = menu_view(text(&long, 0, 0), None);
    let (_, f_start) = draw(&mut p, &d_start, &th, "field-scroll-start");
    assert_eq!(f_start.field.expect("field geom").scroll, 0.0);

    // Scroll right again, then shrink text -> scroll clamps back to 0.
    let _ = draw(&mut p, &d_end, &th, "field-scroll-end2");
    let d_short = menu_view(text("hi", 2, 2), None);
    let (_, f_short) = draw(&mut p, &d_short, &th, "field-scroll-short");
    assert_eq!(f_short.field.expect("field geom").scroll, 0.0);
}

#[test]
fn clamped_text_band_preserves_drag_rim_at_100_and_225_dpi() {
    let Some(fonts) = demo::load_fonts() else { return };
    let fonts = Arc::new(fonts);
    let mut p = PanelRenderer::new(Arc::clone(&fonts), Box::new(FsIcons::default())).expect("panel");
    p.set_blink(false);
    let mut pr = FieldRenderer::new(Arc::clone(&fonts), Box::new(FsIcons::default())).expect("pinned");
    pr.set_blink(false);

    let custom = Theme {
        font_size: 24.0,
        search_font_size: 22.0,
        search_height: 28.0,
        ..Theme::default()
    };

    let d = menu_view(text("gjpqy Hello", 0, 5), None);
    for th in [&Theme::default(), &custom] {
        for scale in [1.0_f32, 2.25] {
            let lay = p.layout(&d, th);
            let mut b = Buf::new(lay.size_px(scale));
            let f = p.render(&d, th, scale, &mut b.pb());
            let view = f.field.expect("field geom").view;
            let field_top = lay.field_y.unwrap() * scale;
            let field_bottom = (lay.field_y.unwrap() + th.search_height) * scale;
            let top_rim = view.y - field_top;
            let bottom_rim = field_bottom - view.bottom();
            assert!(
                top_rim >= 8.0 * scale - 1e-3,
                "top rim {top_rim} < {} (scale={scale}, search_height={})",
                8.0 * scale,
                th.search_height
            );
            assert!(
                bottom_rim >= 8.0 * scale - 1e-3,
                "bottom rim {bottom_rim} < {} (scale={scale}, search_height={})",
                8.0 * scale,
                th.search_height
            );
            assert!((top_rim - bottom_rim).abs() < 1e-3, "band centered vertically");
            assert!((view.x - th.search_padding * scale).abs() < 1e-3);
            // `haven:field` button uses the clamped band
            let btn = f
                .buttons
                .iter()
                .find(|(id, _)| id == haven_ui::panel::FIELD_ID)
                .expect("haven:field")
                .1;
            assert_eq!(btn, view);

            // Pinned field uses the same clamped band
            let mut pb = Buf::new(field_size_px(th, scale));
            let pf = pr.render_field(&d.field.as_ref().unwrap().text, true, false, th, scale, &mut pb.pb());
            let pview = pf.text.expect("pinned geom").view;
            assert_eq!(pview.y, view.y);
            assert_eq!(pview.h, view.h);
            assert!(pb.count(|r, g, bl, a| a > 0 && (r > 180 || g > 180 || bl > 180)) > 10);
        }
    }
}

#[test]
fn blurred_field_emits_close_button_without_caret_or_overlap() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let active_view = menu_view(text("= 2+2", 5, 5), None);
    let (active_buf, active_frame) = draw(&mut p, &active_view, &th, "field-active-for-blur-cmp");
    assert!(
        !active_frame
            .buttons
            .iter()
            .any(|(id, _)| id == FIELD_CLOSE_ID),
        "active field must not emit haven:field_close"
    );

    let mut blurred_view = active_view;
    let f = blurred_view.field.as_mut().expect("field");
    f.active = false;
    f.blurred = true;
    let (blurred_buf, blurred_frame) = draw(&mut p, &blurred_view, &th, "field-blurred");

    let field_rect = blurred_frame
        .buttons
        .iter()
        .find(|(id, _)| id == FIELD_ID)
        .expect("haven:field")
        .1;
    let close_rect = blurred_frame
        .buttons
        .iter()
        .find(|(id, _)| id == FIELD_CLOSE_ID)
        .expect("haven:field_close")
        .1;
    let pin_rect = blurred_frame
        .buttons
        .iter()
        .find(|(id, _)| id == PIN_ID)
        .expect("haven:pin")
        .1;

    assert!(
        field_rect.right() <= close_rect.x,
        "haven:field ({}) must not overlap haven:field_close ({})",
        field_rect.right(),
        close_rect.x
    );
    assert!(
        close_rect.right() <= pin_rect.x,
        "haven:field_close ({}) must lie strictly to the left of haven:pin ({})",
        close_rect.right(),
        pin_rect.x
    );
    assert!(
        active_buf.count(is_red) > blurred_buf.count(is_red),
        "caret is not drawn when blurred"
    );
}

#[test]
fn list_pad_outer_border_is_outside_row_hit_rects() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let d = menu_view(text("app", 3, 3), Some(search("app", 3, 0)));
    for scale in [1.0_f32, 2.25] {
        let lay = p.layout(&d, &th);
        let (ly, lh) = lay.list.expect("list");
        let mut b = Buf::new(lay.size_px(scale));
        let f = p.render(&d, &th, scale, &mut b.pb());
        let hit = |x: f32, y: f32| {
            f.buttons
                .iter()
                .rev()
                .find(|(_, r)| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
                .map(|(id, _)| id.as_str())
        };
        let pad = haven_ui::panel::LIST_PAD * scale;
        let ly_px = ly * scale;
        let lh_px = lh * scale;
        let w_px = lay.width * scale;
        // Left, right, top, bottom outer LIST_PAD border of the list hit no region -> rim drag
        assert_eq!(hit(pad * 0.5, ly_px + lh_px * 0.5), None);
        assert_eq!(hit(w_px - pad * 0.5, ly_px + lh_px * 0.5), None);
        assert_eq!(hit(w_px * 0.5, ly_px + pad * 0.5), None);
        assert_eq!(hit(w_px * 0.5, ly_px + lh_px - pad * 0.5), None);
        // Inside the first row hits haven:row:0
        assert_eq!(hit(w_px * 0.5, ly_px + pad + 4.0 * scale), Some("haven:row:0"));
    }
}

/// Cost of one full panel frame at 4K / 225 % (the field-in and list-in animations need a
/// frame to fit in 20 ms for six frames in 120 ms). Run in release:
/// `cargo test -p haven-ui --release --test field -- --ignored --nocapture frame_cost`.
#[test]
#[ignore = "timing: run in a release build"]
fn frame_cost_at_4k_225() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let d = menu_view(text("vis", 3, 3), Some(search("vis", 8, 0)));
    let scale = 2.25;
    let lay = p.layout(&d, &th);
    let mut b = Buf::new(lay.size_px(scale));
    let _ = p.render(&d, &th, scale, &mut b.pb());
    let mut times = Vec::new();
    for i in 0..20 {
        let mut d2 = d.clone();
        d2.search.as_mut().expect("search").selected = Some(i % 8);
        let t = std::time::Instant::now();
        let _ = p.render(&d2, &th, scale, &mut b.pb());
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    println!("panel {:?} px: median {:.1} ms, worst {:.1} ms", lay.size_px(scale), times[10], times[19]);
}

// ---- rows whose second line comes later ----

/// A list of one row with `sub` as its subtitle.
fn one_row(sub: Option<&str>, loading: bool) -> DynView {
    let mut s = search("vis", 1, 0);
    s.rows = vec![SearchRow {
        loading,
        ..row("Visual Studio Code", sub, false)
    }];
    menu_view(text("vis", 3, 3), Some(s))
}

fn draw_at(p: &mut PanelRenderer, d: &DynView, now: Instant) -> (Buf, Option<Duration>) {
    let theme = Theme::default();
    let mut buf = Buf::new(p.layout(d, &theme).size_px(SCALE));
    let frame = p.render_at(d, &theme, SCALE, &mut buf.pb(), now);
    (buf, frame.redraw_in)
}

/// The frame of a loaded row with `sub`, drawn by another renderer.
fn loaded(sub: Option<&str>) -> Vec<u8> {
    let mut p = panel().expect("a font");
    draw_at(&mut p, &one_row(sub, false), Instant::now()).0.data
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn a_loading_row_is_blank_then_steps_its_dots() {
    let Some(mut p) = panel() else { return };
    let d = one_row(Some("the fallback"), true);
    let t0 = Instant::now();
    let (blank, next) = draw_at(&mut p, &d, t0);
    assert_eq!(next, Some(ms(100)));
    assert!(blank.data == loaded(Some("")), "no fallback text while loading");
    let (b, next) = draw_at(&mut p, &d, t0 + ms(50));
    assert!(b.data == blank.data);
    assert_eq!(next, Some(ms(50)));
    let (b, next) = draw_at(&mut p, &d, t0 + ms(150));
    b.save("row-loading");
    assert!(b.data == loaded(Some("•")));
    assert!(b.data != blank.data);
    assert_eq!(next, Some(ms(250)));
    for (at, dots) in [(400, "• •"), (700, "• • •"), (1000, "•")] {
        let (b, next) = draw_at(&mut p, &d, t0 + ms(at));
        assert!(b.data == loaded(Some(dots)), "at {at} ms");
        assert_eq!(next, Some(ms(300)), "at {at} ms");
    }
    let (b, next) = draw_at(&mut p, &one_row(Some("the rest"), false), t0 + ms(1100));
    assert!(b.data == loaded(Some("the rest")));
    assert_eq!(next, None, "nothing to repaint once loaded");
}

#[test]
fn the_title_and_the_row_height_are_the_same_loading_and_loaded() {
    let Some(mut p) = panel() else { return };
    let th = Theme::default();
    let d = one_row(None, true);
    let lay = p.layout(&d, &th);
    let done = one_row(Some("C:\\Program Files\\App\\app.exe"), false);
    assert_eq!(lay, p.layout(&done, &th));
    let (ly, _) = lay.list.expect("list");
    // the upper half of the row, where the title of a row with a second line is
    let y0 = ((ly + haven_ui::panel::LIST_PAD) * SCALE).ceil() as usize;
    let y1 = y0 + (th.row_height * SCALE / 2.0) as usize;
    let t0 = Instant::now();
    let (waiting, _) = draw_at(&mut p, &d, t0);
    let (full, _) = draw_at(&mut p, &done, t0);
    let stride = waiting.w as usize * 4;
    assert!(waiting.data[y0 * stride..y1 * stride] == full.data[y0 * stride..y1 * stride]);
    assert!(loaded(Some("")) != loaded(None), "a one-line row puts its title elsewhere");
}

#[test]
fn the_dots_go_on_when_keystrokes_replace_the_list() {
    let Some(mut p) = panel() else { return };
    let t0 = Instant::now();
    let d = one_row(Some("fallback"), true);
    draw_at(&mut p, &d, t0);
    // the old list is gone for a moment, then the row is back
    draw_at(&mut p, &menu_view(text("visu", 4, 4), Some(search("visu", 0, 0))), t0 + ms(40));
    draw_at(&mut p, &d, t0 + ms(80));
    let (b, _) = draw_at(&mut p, &d, t0 + ms(150));
    assert!(b.data == loaded(Some("•")), "100 ms since it first loaded");
    // gone for longer: a new run
    draw_at(&mut p, &menu_view(text("visu", 4, 4), Some(search("visu", 0, 0))), t0 + ms(200));
    let (b, next) = draw_at(&mut p, &d, t0 + ms(900));
    assert!(b.data == loaded(Some("")));
    assert_eq!(next, Some(ms(100)));
}

#[test]
fn with_reduce_motion_the_dots_stand_still() {
    let Some(mut p) = panel() else { return };
    p.set_reduce_motion(true);
    let d = one_row(Some("fallback"), true);
    let t0 = Instant::now();
    assert_eq!(draw_at(&mut p, &d, t0).1, Some(ms(100)));
    for at in [150, 900] {
        let (b, next) = draw_at(&mut p, &d, t0 + ms(at));
        assert!(b.data == loaded(Some("• • •")), "at {at} ms");
        assert_eq!(next, None);
    }
}

#[test]
fn a_loading_row_out_of_sight_asks_for_no_repaint() {
    let Some(mut p) = panel() else { return };
    let mut s = search("vis", 8, 0);
    s.rows[7].loading = true;
    let mut d = menu_view(text("vis", 3, 3), Some(s));
    let t0 = Instant::now();
    assert_eq!(draw_at(&mut p, &d, t0).1, None);
    let s = d.search.as_mut().expect("search");
    (s.first, s.selected) = (2, Some(7));
    assert_eq!(draw_at(&mut p, &d, t0 + ms(40)).1, Some(ms(60)));
}

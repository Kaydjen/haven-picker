//! Renders every state of the wheel and the panel to PNG files, headless.
//!
//! `cargo run -p haven-ui --example shots --release [-- <out dir>]`; the default directory is
//! `shots/` at the workspace root (not committed).

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_arguments,
    clippy::cast_possible_wrap
)]

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use haven_api::{
    CardButton, CardView, DimKind, DynView, MenuView, Point, RequestId, SearchRow, SearchView,
    ToastKind, ToastView, TrailLevel, View, ViewMode,
};
use haven_ui::demo;
use haven_ui::panel::PanelRenderer;
use haven_ui::{Theme, WheelRenderer};

use common::{Buf, renderers, theme_of, wheel_side};

/// Backdrop the premultiplied buffers are composited on for the PNG (a mid-grey desktop).
const BACKDROP: [u8; 3] = [0x3b, 0x3e, 0x45];

fn write_png(path: &Path, w: u32, h: u32, rgb: &[u8]) {
    let file = std::fs::File::create(path).expect("create png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .expect("png header")
        .write_image_data(rgb)
        .expect("png data");
}

/// A canvas the buffers are laid on; `put` blends premultiplied BGRA with a window alpha.
struct Canvas {
    w: u32,
    h: u32,
    rgb: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32) -> Self {
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for _ in 0..w * h {
            rgb.extend_from_slice(&BACKDROP);
        }
        Self { w, h, rgb }
    }

    fn put(&mut self, b: &Buf, ox: i32, oy: i32, alpha: u8) {
        for y in 0..b.h as i32 {
            for x in 0..b.w as i32 {
                let (cx, cy) = (x + ox, y + oy);
                if cx < 0 || cy < 0 || cx >= self.w as i32 || cy >= self.h as i32 {
                    continue;
                }
                let s = &b.data[((y as u32 * b.w + x as u32) * 4) as usize..][..4];
                let k = u32::from(alpha);
                let sa = u32::from(s[3]) * k / 255;
                if sa == 0 {
                    continue;
                }
                let d = &mut self.rgb[((cy as u32 * self.w + cx as u32) * 3) as usize..][..3];
                for (c, sv) in [(0, s[2]), (1, s[1]), (2, s[0])] {
                    let src = u32::from(sv) * k / 255;
                    d[c] = (src + u32::from(d[c]) * (255 - sa) / 255).min(255) as u8;
                }
            }
        }
    }

    fn save(&self, path: &Path) {
        write_png(path, self.w, self.h, &self.rgb);
    }
}

struct Ctx {
    out: PathBuf,
    wheel: WheelRenderer,
    panel: PanelRenderer,
    count: usize,
}

impl Ctx {
    fn shot(&mut self, name: &str, canvas: &Canvas) {
        let p = self.out.join(format!("{name}.png"));
        canvas.save(&p);
        self.count += 1;
        println!("{}", p.display());
    }

    /// One wheel frame sequence: renders `times` in order (incremental, as in production) and
    /// saves the buffer after the last one.
    fn wheel_at(&mut self, name: &str, view: &View, times: &[u64]) -> Vec<f32> {
        let side = wheel_side(view);
        let mut buf = Buf::new(side, side);
        let mut dirty = Vec::new();
        for &t in times {
            let out = self.wheel.frame(view, t, &mut buf.pixel_buffer());
            dirty.push(common::area(out.dirty) / (side * side) as f32);
        }
        let mut c = Canvas::new(side, side);
        c.put(&buf, 0, 0, 255);
        self.shot(name, &c);
        dirty
    }

    /// An open animation: the frames at `marks` ms after the open, saved separately.
    fn open_anim(&mut self, tag: &str, view: &View) {
        self.wheel.invalidate(0);
        let side = wheel_side(view);
        let mut buf = Buf::new(side, side);
        let mut closed = view.clone();
        closed.dynamic.mode = ViewMode::Closed;
        let t0 = 10_000;
        self.wheel.frame(&closed, t0 - 20, &mut buf.pixel_buffer());
        let marks = [0u64, 40, 80, 120, 160];
        let mut t = 0;
        for m in marks {
            // Intermediate 8 ms frames, like a running render loop.
            while t < m {
                t = (t + 8).min(m);
                self.wheel.frame(view, t0 + t, &mut buf.pixel_buffer());
            }
            if m == 0 {
                self.wheel.frame(view, t0, &mut buf.pixel_buffer());
            }
            let mut c = Canvas::new(side, side);
            c.put(&buf, 0, 0, 255);
            self.shot(&format!("open_{m:03}ms_{tag}"), &c);
        }
        let mut closed = view.clone();
        closed.dynamic.mode = ViewMode::Closed;
        self.wheel
            .frame(&closed, t0 + 1000, &mut buf.pixel_buffer());
    }

    fn panel_shot(&mut self, name: &str, dynv: &DynView, theme: &Theme, scale: f32) {
        let lay = self.panel.layout(dynv, theme);
        let (w, h) = lay.size_px(scale);
        let mut buf = Buf::new(w, h);
        let fr = self
            .panel
            .render(dynv, theme, scale, &mut buf.pixel_buffer());
        assert!(fr.dirty.is_some(), "{name}: nothing drawn");
        let mut c = Canvas::new(w + 40, h + 40);
        c.put(&buf, 20, 20, 255);
        // Mark the card buttons' hit rectangles in the check image only.
        self.shot(name, &c);
        for (id, r) in &fr.buttons {
            println!(
                "  button {id}: x={:.0} y={:.0} w={:.0} h={:.0}",
                r.x, r.y, r.w, r.h
            );
        }
    }
}

fn menu_with(n: usize, weights: &[f32], heights: &[f32], scale: f32, id: &str) -> Arc<MenuView> {
    Arc::new(demo::menu(id, demo::slots(n, weights, heights), scale))
}

fn dot_toward(i: usize, n: usize, r: f32) -> Point {
    let a = (360.0 / n as f32 * i as f32).to_radians();
    Point::new(r * a.sin(), -r * a.cos())
}

fn main() {
    let out = std::env::args().nth(1).map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shots"),
        PathBuf::from,
    );
    std::fs::create_dir_all(&out).expect("create shots dir");
    let (wheel, panel) = renderers();
    let mut cx = Ctx {
        out,
        wheel,
        panel,
        count: 0,
    };

    for (tag, scale) in [("s100", 1.0_f32), ("s225", 2.25)] {
        let m8 = menu_with(8, &[], &[], scale, &format!("m8-{tag}"));
        let hot_view = demo::open_view(&m8, Some(2), dot_toward(2, 8, 80.0));

        // Open animation, from the closed state.
        cx.open_anim(tag, &demo::open_view(&m8, Some(2), dot_toward(2, 8, 60.0)));

        // Idle open, hot slot.
        cx.wheel_at(
            &format!("idle_{tag}"),
            &demo::open_view(&m8, None, Point::default()),
            &[0, 400],
        );
        cx.wheel_at(&format!("hot_{tag}"), &hot_view, &[0, 400]);

        // Slot counts.
        for n in [4, 8, 12] {
            let m = menu_with(n, &[], &[], scale, &format!("m{n}-{tag}"));
            cx.wheel_at(
                &format!("slots{n}_{tag}"),
                &demo::open_view(&m, Some(1), dot_toward(1, n, 70.0)),
                &[0, 400],
            );
        }

        // Dim slots: disabled, pending, failed (and one hovered dim slot).
        let mut md = demo::menu(&format!("dim-{tag}"), demo::slots(8, &[], &[]), scale);
        md.slots[1].dim = demo::dim(DimKind::Disabled);
        md.slots[3].dim = demo::dim(DimKind::Pending);
        md.slots[5].dim = demo::dim(DimKind::Failed);
        md.slots[6].dim = demo::dim(DimKind::Failed);
        let md = Arc::new(md);
        cx.wheel_at(
            &format!("dim_{tag}"),
            &demo::open_view(&md, Some(6), dot_toward(6, 8, 70.0)),
            &[0, 400],
        );

        // Uneven weights and heights.
        let mu = menu_with(
            7,
            &[2.0, 1.0, 1.0, 1.5, 0.7, 1.0, 1.0],
            &[1.0, 0.5, 0.8, 1.2, 0.65, 1.0, 1.1],
            scale,
            &format!("uneven-{tag}"),
        );
        cx.wheel_at(
            &format!("uneven_{tag}"),
            &demo::open_view(&mu, Some(3), dot_toward(3, 7, 90.0)),
            &[0, 400],
        );

        // Hot slot with a custom slot colour and fill alpha option.
        let mut mt = demo::menu(&format!("alpha-{tag}"), demo::slots(8, &[], &[]), scale);
        mt.theme
            .effect
            .insert("fill_alpha".into(), haven_api::Value::Float(0.88));
        mt.slots[0].color = Some("#7fd4ff".into());
        let mt = Arc::new(mt);
        cx.wheel_at(
            &format!("fillalpha_{tag}"),
            &demo::open_view(&mt, Some(0), Point::default()),
            &[0, 400],
        );

        // Flash on select: closing, chosen slot pulses (at 45 ms the pulse peaks).
        let mut flash = hot_view.clone();
        cx.wheel.invalidate(0);
        let side = wheel_side(&flash);
        let mut buf = Buf::new(side, side);
        cx.wheel.frame(&hot_view, 20_000, &mut buf.pixel_buffer());
        cx.wheel.frame(&hot_view, 20_400, &mut buf.pixel_buffer());
        flash.dynamic.mode = ViewMode::Closing;
        flash.dynamic.flash = Some(2);
        for (t, nm) in [(20_400, "a"), (20_445, "b"), (20_480, "c")] {
            cx.wheel.frame(&flash, t, &mut buf.pixel_buffer());
            let mut c = Canvas::new(side, side);
            c.put(&buf, 0, 0, 255);
            cx.shot(&format!("flash_{nm}_{tag}"), &c);
        }
        let mut closed = flash.clone();
        closed.dynamic.mode = ViewMode::Closed;
        cx.wheel.frame(&closed, 21_000, &mut buf.pixel_buffer());

        // Nested depth 2 with trail: root (level 0), child (level 1), grandchild active (level 2).
        let root = menu_with(8, &[], &[], scale, &format!("root-{tag}"));
        let child = menu_with(6, &[], &[], scale, &format!("child-{tag}"));
        let grand = menu_with(5, &[], &[], scale, &format!("grand-{tag}"));
        let c0 = Point::new(0.0, 0.0);
        let c1 = Point::new(150.0, -40.0);
        let c2 = Point::new(260.0, 70.0);
        let nested = View {
            menu: Some(grand.clone()),
            dynamic: DynView {
                mode: ViewMode::Hold,
                wheel_visible: true,
                centre: c2,
                dot: Point::new(c2.x + 25.0, c2.y - 55.0),
                hot: Some(0),
                trail: vec![
                    TrailLevel {
                        menu: root.clone(),
                        centre: c0,
                        chosen: 2,
                    },
                    TrailLevel {
                        menu: child.clone(),
                        centre: c1,
                        chosen: 3,
                    },
                ],
                ..DynView::default()
            },
        };
        let side = wheel_side(&nested);
        let s = scale;
        let (cw, ch) = (side as f32 + 300.0 * s, side as f32 + 160.0 * s);
        let mut canvas = Canvas::new(cw as u32, ch as u32);
        let origin = (cw / 2.0 - 150.0 * s, ch / 2.0 - 15.0 * s);
        for level in 0..3 {
            let mut buf = Buf::new(side, side);
            cx.wheel
                .frame_level(&nested, level, 30_000, &mut buf.pixel_buffer());
            let out = cx
                .wheel
                .frame_level(&nested, level, 30_400, &mut buf.pixel_buffer());
            let c = [c0, c1, c2][level];
            let ox = origin.0 + c.x * s - side as f32 / 2.0;
            let oy = origin.1 + c.y * s - side as f32 / 2.0;
            canvas.put(&buf, ox as i32, oy as i32, out.alpha);
        }
        cx.shot(&format!("nested_{tag}"), &canvas);
    }

    // Panel states at both scales.
    for (tag, scale) in [("s100", 1.0_f32), ("s225", 2.25)] {
        let theme = theme_of(&demo::open_view(
            &menu_with(8, &[], &[], scale, "p"),
            None,
            Point::default(),
        ));
        let rows = |n: usize| -> Vec<SearchRow> {
            let t = [
                (
                    "Terminal",
                    Some("C:\\Windows\\System32\\cmd.exe"),
                    "apps",
                    Some("builtin:terminal"),
                ),
                ("Telegram", Some("Messenger"), "apps", Some("builtin:globe")),
                (
                    "Task Manager",
                    Some("taskmgr.exe"),
                    "apps",
                    Some("builtin:settings"),
                ),
                (
                    "Terminal (Admin)",
                    Some("wt.exe -p Admin"),
                    "apps",
                    Some("builtin:terminal"),
                ),
                (
                    "Теплица заметки",
                    Some("D:\\Документы\\notes.md"),
                    "files",
                    Some("builtin:folder"),
                ),
                ("Translate selection", None, "web", Some("builtin:search")),
            ];
            t.iter()
                .take(n)
                .enumerate()
                .map(|(i, (a, b, c, d))| SearchRow {
                    new: false,
                    title: (*a).to_owned(),
                    subtitle: b.map(str::to_owned),
                    plugin: (*c).to_owned(),
                    icon: d.map(str::to_owned),
                    dim: i == 3,
                    id: i.to_string(),
                    loading: false,
                })
                .collect()
        };
        let mk = |d: DynView| d;
        let search = mk(DynView {
            mode: ViewMode::Search,
            search: Some(SearchView {
                query: "te".to_owned(),
                scope: None,
                rows: rows(6),
                selected: Some(1),
                ..SearchView::default()
            }),
            ..DynView::default()
        });
        cx.panel_shot(&format!("search_rows_{tag}"), &search, &theme, scale);
        // Two rows whose second line has not come yet: at first, and once the dots run.
        let mut waiting = search.clone();
        for r in waiting.search.iter_mut().flat_map(|s| s.rows.iter_mut().skip(1).step_by(2)) {
            r.loading = true;
        }
        cx.panel.forget_loading();
        cx.panel_shot(&format!("search_loading_blank_{tag}"), &waiting, &theme, scale);
        let (w, h) = cx.panel.layout(&waiting, &theme).size_px(scale);
        let mut unseen = Buf::new(w, h);
        cx.panel.forget_loading();
        let earlier = Instant::now()
            .checked_sub(Duration::from_millis(450))
            .expect("an earlier instant");
        cx.panel
            .render_at(&waiting, &theme, scale, &mut unseen.pixel_buffer(), earlier);
        cx.panel_shot(&format!("search_loading_dots_{tag}"), &waiting, &theme, scale);
        let scoped = DynView {
            mode: ViewMode::Search,
            search: Some(SearchView {
                query: "ter".to_owned(),
                scope: Some("apps".to_owned()),
                rows: rows(3),
                selected: Some(0),
                ..SearchView::default()
            }),
            ..DynView::default()
        };
        cx.panel_shot(&format!("search_scope_{tag}"), &scoped, &theme, scale);
        let empty = DynView {
            mode: ViewMode::Search,
            search: Some(SearchView::default()),
            ..DynView::default()
        };
        cx.panel_shot(&format!("search_empty_{tag}"), &empty, &theme, scale);
        for (k, name) in [
            (ToastKind::Info, "info"),
            (ToastKind::Warning, "warning"),
            (ToastKind::Error, "error"),
        ] {
            let d = DynView {
                mode: ViewMode::Hold,
                wheel_visible: true,
                toast: Some(ToastView::plain(k, "Plugin notes stopped answering")),
                ..DynView::default()
            };
            cx.panel_shot(&format!("toast_{name}_{tag}"), &d, &theme, scale);
        }
        let card = |n: usize| {
            DynView {
            mode: ViewMode::Hold,
            wheel_visible: true,
            card: Some(CardView {
                card: RequestId(1),
                title: "Translation".to_owned(),
                body: "The quick brown fox jumps over the lazy dog. Быстрая коричневая лиса прыгает через ленивую собаку.".to_owned(),
                buttons: ["Copy", "Replace", "Close"]
                    .iter()
                    .take(n)
                    .map(|l| CardButton {
                        id: l.to_lowercase(),
                        label: (*l).to_owned(),
                    })
                    .collect(),
            }),
            ..DynView::default()
        }
        };
        cx.panel_shot(&format!("card3_{tag}"), &card(3), &theme, scale);
        cx.panel_shot(&format!("card1_{tag}"), &card(1), &theme, scale);
        // Everything at once.
        let mut all = search.clone();
        all.toast = Some(ToastView::plain(ToastKind::Warning, "Search is limited to apps"));
        all.card = card(2).card;
        cx.panel_shot(&format!("panel_all_{tag}"), &all, &theme, scale);
    }
    println!("{} shots", cx.count);
}

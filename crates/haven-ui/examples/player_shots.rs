//! Renders the states of the music player in the centre of the wheel to PNG files, headless.
//!
//! `cargo run -p haven-ui --example player_shots --release [-- <out dir>]`; the default directory
//! is `shots/player/` at the workspace root (not committed). The cover is a generated picture.

#![allow(clippy::cast_possible_wrap)]

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use haven_api::{
    MenuView, MonitorId, MonitorInfo, Point, PlayerImage, PlayerTrack, PlayerTurn, PlayerView,
    Rect, RecordLook, Stamp, TurnAim, View, ViewMode,
};
use haven_ui::{WheelRenderer, demo};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

use common::{Buf, renderers, wheel_side};

/// Backdrop of the PNG (the desktop behind the see-through window).
const BACKDROP: [u8; 3] = [0x2b, 0x2b, 0x2b];

const HINT: &str = "Click: pause  \u{b7}  Right: next  \u{b7}  Middle: previous  \u{b7}  Wheel: volume";

/// A small landscape: sky, sun, two waves.
fn sample_cover() -> String {
    let mut pm = Pixmap::new(300, 300).expect("pixmap");
    let paint = |r, g, b| {
        let mut p = Paint::default();
        p.set_color_rgba8(r, g, b, 255);
        p.anti_alias = true;
        p
    };
    let at = Transform::from_row(3.0, 0.0, 0.0, 3.0, 150.0, 150.0);
    pm.fill(tiny_skia::Color::from_rgba8(0x24, 0x44, 0x5a, 255));
    let sun = PathBuilder::from_circle(14.0, -14.0, 17.0).expect("circle");
    pm.fill_path(&sun, &paint(0xd9, 0x8f, 0x4e), FillRule::Winding, at, None);
    for (y, colour) in [(12.0, (0xf0, 0xd9, 0xb0)), (26.0, (0x24, 0x44, 0x5a))] {
        let mut pb = PathBuilder::new();
        pb.move_to(-50.0, y);
        pb.quad_to(-25.0, y - 10.0, 0.0, y);
        pb.quad_to(25.0, y + 10.0, 50.0, y);
        pb.line_to(50.0, 50.0);
        pb.line_to(-50.0, 50.0);
        pb.close();
        let wave = pb.finish().expect("path");
        let (r, g, b) = colour;
        pm.fill_path(&wave, &paint(r, g, b), FillRule::Winding, at, None);
    }
    base64::engine::general_purpose::STANDARD.encode(pm.encode_png().expect("png"))
}

fn menu(scale: f32) -> Arc<MenuView> {
    let names = [
        ("Terminal", "terminal"),
        ("Files", "folder"),
        ("Notes", "clipboard"),
        ("Web", "globe"),
        ("Settings", "settings"),
        ("Reload", "reload"),
    ];
    let mut slots = demo::slots(names.len(), &[], &[]);
    for (s, (label, icon)) in slots.iter_mut().zip(names) {
        label.clone_into(&mut s.label);
        s.icon = Some(format!("builtin:{icon}"));
        s.has_children = false;
    }
    let mut menu = demo::menu("player", slots, scale);
    menu.player = true;
    Arc::new(menu)
}

fn playing(image: &str) -> PlayerView {
    PlayerView {
        track: Arc::new(PlayerTrack {
            id: "night-ferry".into(),
            title: Some("Night Ferry".into()),
            artist: Some("Coastline Radio".into()),
            image: Some(PlayerImage::Base64(image.to_owned())),
        }),
        playing: true,
        length_ms: Some(214_000),
        position_ms: 83_000,
        at: Stamp(0),
        rate: 1.0,
        volume: Some(0.55),
        hint: Some(HINT.to_owned()),
        in_hole: false,
        turn: None,
        can_turn: true,
        look: haven_api::PlayerLook::default(),
    }
}

/// One picture: the menu opens with the first view, later views follow after the open.
struct Shot {
    name: &'static str,
    player: Vec<PlayerView>,
    hot: Option<usize>,
    /// The wheel is this far above the bottom of the work area, logical pixels.
    low: bool,
    /// Time between the last view and the picture, milliseconds.
    wait: u64,
}

fn render(wheel: &mut WheelRenderer, menu: &Arc<MenuView>, shot: &Shot) -> Buf {
    let scale = menu.scale;
    let mut view = demo::open_view(menu, shot.hot, Point::default());
    view.dynamic.mode = ViewMode::Sticky;
    let work = Rect::new(0.0, 0.0, 4000.0, 2400.0);
    view.dynamic.monitor = Some(MonitorInfo {
        id: MonitorId(1),
        rect: work,
        work_area: work,
        dpi_scale: haven_api::DpiScale(scale),
        refresh_hz: 60,
        primary: true,
    });
    let y = if shot.low { 2400.0 - 196.0 * scale } else { 1200.0 };
    view.dynamic.centre = Point::new(2000.0, y);
    view.dynamic.dot = view.dynamic.centre;
    if let Some(hot) = shot.hot {
        let a = (60.0 * hot as f32).to_radians();
        view.dynamic.dot.x += 90.0 * a.sin();
        view.dynamic.dot.y -= 90.0 * a.cos();
    }

    let side = wheel_side(&view);
    let mut buf = Buf::new(side, side);
    let closed = View {
        menu: None,
        dynamic: haven_api::DynView::default(),
    };
    wheel.frame(&closed, 0, &mut buf.pixel_buffer());
    let mut now = 1000;
    for (i, player) in shot.player.iter().enumerate() {
        view.dynamic.player = Some(player.clone());
        // past the open animation and any fade
        for _ in 0..50 {
            wheel.frame(&view, now, &mut buf.pixel_buffer());
            wheel.wait_covers();
            now += 8;
        }
        if i + 1 == shot.player.len() {
            now += shot.wait;
            wheel.frame(&view, now, &mut buf.pixel_buffer());
        }
    }
    if shot.player.is_empty() {
        for _ in 0..50 {
            wheel.frame(&view, now, &mut buf.pixel_buffer());
            now += 8;
        }
    }
    buf
}

fn write_png(path: &Path, b: &Buf) {
    let mut rgb = Vec::with_capacity((b.w * b.h * 3) as usize);
    for p in b.data.chunks_exact(4) {
        let keep = 255 - u32::from(p[3]);
        for (c, back) in [p[2], p[1], p[0]].into_iter().zip(BACKDROP) {
            rgb.push((u32::from(c) + u32::from(back) * keep / 255).min(255) as u8);
        }
    }
    let file = std::fs::File::create(path).expect("create png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), b.w, b.h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .expect("png header")
        .write_image_data(&rgb)
        .expect("png data");
}

fn shots(image: &str) -> Vec<Shot> {
    let one = |name, player| Shot {
        name,
        player: vec![player],
        hot: None,
        low: false,
        wait: 0,
    };
    let base = playing(image);
    let change = |f: &dyn Fn(&mut PlayerView)| {
        let mut v = base.clone();
        f(&mut v);
        v
    };
    let track = |id: &str, title: &str, artist: &str, image: Option<PlayerImage>| {
        Arc::new(PlayerTrack {
            id: id.into(),
            title: Some(title.into()),
            artist: Some(artist.into()),
            image,
        })
    };
    let mut volume = one("volume", base.clone());
    volume.player.push(change(&|v| v.volume = Some(0.6)));
    let mut hint = one("hint", change(&|v| v.in_hole = true));
    hint.wait = 1100;
    let mut lit = one("lit", base.clone());
    lit.hot = Some(1);
    let mut above = one("above", change(&|v| v.in_hole = true));
    above.low = true;
    above.wait = 1100;
    vec![
        one("play", base.clone()),
        one("pause", change(&|v| v.playing = false)),
        Shot {
            name: "none",
            player: Vec::new(),
            hot: None,
            low: false,
            wait: 0,
        },
        one(
            "nocover",
            change(&|v| v.track = track("b", "Night Ferry", "Coastline Radio", None)),
        ),
        one(
            "long",
            change(&|v| {
                v.track = track(
                    "c",
                    "The Long Way Round to the Harbour, Part Two",
                    "Eight Quiet Rooms",
                    Some(PlayerImage::Base64(image.to_owned())),
                );
            }),
        ),
        volume,
        hint,
        one(
            "turn",
            change(&|v| {
                v.turn = Some(PlayerTurn {
                    angle: 130.0,
                    aim: TurnAim::Seek(96_000),
                });
            }),
        ),
        one("cover-only", change(&|v| v.look.look = RecordLook::Cover)),
        lit,
        above,
    ]
}

fn main() {
    let out = std::env::args().nth(1).map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shots/player"),
        PathBuf::from,
    );
    std::fs::create_dir_all(&out).expect("create shots dir");
    let (mut wheel, _) = renderers();
    let image = sample_cover();
    for (tag, scale) in [("s100", 1.0_f32), ("s225", 2.25)] {
        let menu = menu(scale);
        for shot in shots(&image) {
            let buf = render(&mut wheel, &menu, &shot);
            let path = out.join(format!("{}_{tag}.png", shot.name));
            write_png(&path, &buf);
            println!("{}", path.display());
        }
    }
}

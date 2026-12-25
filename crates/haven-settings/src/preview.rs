//! The wheel beside the rows, drawn by the renderer of haven itself.

use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine as _;
use haven_api::{
    Config, MenuView, Os, PixelBuffer, PlayerImage, PlayerLook, PlayerTrack, PlayerView, Point,
    RecordLook, Stamp, ViewMode,
};
use haven_core::resolve::resolve_config;
use haven_ui::{FsIcons, WheelRenderer};
use tiny_skia::{
    Color, FillRule, Paint, PathBuilder, Pixmap, PixmapMut, Stroke, StrokeDash, Transform,
};

use crate::state::PreviewSpec;
use crate::view::PreviewKind;

/// The words under the wheel while the pointer is elsewhere; the window colours two of them.
pub(crate) const TRY_CAPTION: &str = "Move the mouse out from the centre to try it. White is the safe zone, red is where an item starts.";

/// A finished picture: `side` by `side` pixels, RGBA with premultiplied alpha.
pub struct Picture {
    pub side: u32,
    pub rgba: Vec<u8>,
    pub caption: String,
}

pub struct Painter {
    renderer: Option<WheelRenderer>,
    os: Os,
    rev: u64,
    clock: u64,
    cover: Option<String>,
}

impl Painter {
    /// `base` is the folder that relative icon paths start from.
    pub fn new(base: Option<PathBuf>, os: Os) -> Self {
        let renderer = haven_ui::demo::load_fonts()
            .map(|fonts| WheelRenderer::new(Arc::new(fonts), Box::new(FsIcons { base })));
        Self {
            renderer,
            os,
            rev: 0,
            clock: 0,
            cover: sample_cover(),
        }
    }

    /// The wheel of `spec` in a square of `side` pixels; `None` when there is nothing to draw.
    pub fn draw(&mut self, spec: &PreviewSpec, side: u32) -> Option<Picture> {
        if side < 16 {
            return None;
        }
        let renderer = self.renderer.as_mut()?;
        let config = haven_config::parse(&spec.text, self.os).ok()?.config;
        self.rev += 1;
        let (menus, _) = resolve_config(&config, self.rev);
        let menu = spec
            .menu
            .as_ref()
            .and_then(|name| menus.iter().find(|(id, _)| id.to_string() == *name))
            .or_else(|| menus.iter().next())?
            .1;

        let mut view: MenuView = (*menu.wheel.view).clone();
        view.scale = 1.0;
        let look = player_look(&config);
        view.player &= look.is_some();
        let extent = WheelRenderer::extent(&view).max(1);
        #[allow(clippy::cast_precision_loss)]
        let scale = side as f32 / (2.0 * extent as f32);
        view.scale = scale;
        let view = Arc::new(view);

        let (inner, outer) = menu.wheel.ring;
        let dead = config.tuning.dead_zone;
        let launch = (inner + config.tuning.launch_at.clamp(0.0, 1.0) * (outer - inner)).max(dead);
        #[allow(clippy::cast_precision_loss)]
        let half = side as f32 / 2.0;

        let mut hot = None;
        let mut dot = Point::new(0.0, 0.0);
        let mut progress = 0.0;
        let tried = spec.kind == PreviewKind::Try;
        let caption = if tried || spec.kind == PreviewKind::Float || spec.pointer.is_some() {
            let mut caption = if tried { TRY_CAPTION } else { "" }.to_owned();
            if let Some((x, y)) = spec.pointer {
                dot = Point::new(x * half, y * half);
                let (dx, dy) = (x * half / scale, y * half / scale);
                let r = dx.hypot(dy);
                if r < dead {
                    "Safe zone: nothing is chosen.".clone_into(&mut caption);
                } else if let Some(i) = haven_ui::wheel::slot_at_angle(
                    &view.slots,
                    (dot - Point::new(0.0, 0.0)).angle_deg(),
                ) {
                    hot = Some(i);
                    progress = ((r - dead) / (launch - dead).max(1.0)).clamp(0.0, 1.0);
                    let label = match view.slots[i].label.as_str() {
                        "" => "This item".to_owned(),
                        l => format!("\"{l}\""),
                    };
                    caption = if r >= launch {
                        format!("{label} starts here.")
                    } else {
                        format!("{label} is lit. Go on to the red line to start it.")
                    };
                }
            }
            caption
        } else {
            if !view.slots.is_empty() {
                hot = Some(0);
                progress = 1.0;
            }
            String::new()
        };

        let mut shown = haven_ui::demo::open_view(&view, hot, dot);
        shown.dynamic.hot_progress = progress;
        if view.player
            && let Some(look) = look
        {
            // The player shows on a wheel that stays open by itself.
            shown.dynamic.mode = ViewMode::Sticky;
            shown.dynamic.player = Some(sample_player(look, self.cover.clone()));
        }
        let stride = side as usize * 4;
        let mut data = vec![0; stride * side as usize];
        renderer.invalidate(0);
        for _ in 0..2 {
            // The cover of the sample track is decoded beside the drawing.
            self.clock += 10_000;
            renderer.frame(
                &shown,
                self.clock,
                &mut PixelBuffer {
                    width: side,
                    height: side,
                    stride,
                    data: &mut data,
                },
            );
            renderer.wait_covers();
        }
        // The renderer writes BGRA.
        for pixel in data.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        if tried {
            let mut pixmap = PixmapMut::from_bytes(&mut data, side, side)?;
            circle(&mut pixmap, half, dead * scale, (0xd8, 0xd8, 0xdc), scale);
            circle(&mut pixmap, half, launch * scale, (0xe5, 0x35, 0x3b), scale);
        }
        Some(Picture {
            side,
            rgba: data,
            caption,
        })
    }
}

/// The look `[plugins.music]` asks for; `None` while the plugin is off.
pub(crate) fn player_look(config: &Config) -> Option<PlayerLook> {
    let entry = config.plugins.entries.get("music");
    if entry.is_some_and(|e| !e.enabled) {
        return None;
    }
    let get = |key: &str| entry.and_then(|e| e.settings.get(key));
    let flag = |key: &str| !matches!(get(key), Some(haven_api::Value::Bool(false)));
    Some(PlayerLook {
        look: match get("look").and_then(haven_api::Value::as_str) {
            Some("cover") => RecordLook::Cover,
            _ => RecordLook::Record,
        },
        // A still picture.
        spin: false,
        progress: flag("progress"),
        title: flag("title"),
        hints: flag("hints"),
    })
}

/// A track that is not playing anywhere: what the wheel looks like with one.
pub(crate) fn sample_player(look: PlayerLook, cover: Option<String>) -> PlayerView {
    PlayerView {
        track: Arc::new(PlayerTrack {
            id: "sample".to_owned(),
            title: Some("Night Ferry".to_owned()),
            artist: Some("Coastline Radio".to_owned()),
            image: cover.map(PlayerImage::Base64),
        }),
        playing: true,
        length_ms: Some(214_000),
        position_ms: 83_000,
        at: Stamp(0),
        rate: 1.0,
        volume: None,
        hint: None,
        in_hole: false,
        turn: None,
        can_turn: false,
        look,
    }
}

/// The cover of the sample track, as a PNG in base64: a low sun over water.
pub(crate) fn sample_cover() -> Option<String> {
    let mut pixmap = Pixmap::new(256, 256)?;
    let paint = |r, g, b| {
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(r, g, b, 255));
        paint.anti_alias = true;
        paint
    };
    let (sky, sun, haze) = (
        paint(0x24, 0x44, 0x5a),
        paint(0xd9, 0x8f, 0x4e),
        paint(0xf0, 0xd9, 0xb0),
    );
    // Drawn in a square of 100 with the middle at 0.
    let place = Transform::from_row(2.56, 0.0, 0.0, 2.56, 128.0, 128.0);
    pixmap.fill(Color::from_rgba8(0x24, 0x44, 0x5a, 255));
    let circle = PathBuilder::from_circle(14.0, -14.0, 17.0)?;
    pixmap.fill_path(&circle, &sun, FillRule::Winding, place, None);
    for (top, colour) in [(12.0, &haze), (26.0, &sky)] {
        let mut wave = PathBuilder::new();
        wave.move_to(-50.0, top);
        wave.quad_to(-25.0, top - 10.0, 0.0, top);
        wave.quad_to(25.0, top + 10.0, 50.0, top);
        wave.line_to(50.0, 50.0);
        wave.line_to(-50.0, 50.0);
        wave.close();
        pixmap.fill_path(&wave.finish()?, colour, FillRule::Winding, place, None);
    }
    Some(base64::engine::general_purpose::STANDARD.encode(pixmap.encode_png().ok()?))
}

/// A dashed circle around the middle.
fn circle(pixmap: &mut PixmapMut<'_>, half: f32, radius: f32, rgb: (u8, u8, u8), scale: f32) {
    let Some(path) = PathBuilder::from_circle(half, half, radius) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgb.0, rgb.1, rgb.2, 255));
    paint.anti_alias = true;
    let stroke = Stroke {
        width: (1.5 * scale).max(1.0),
        dash: StrokeDash::new(vec![5.0 * scale, 5.0 * scale], 0.0),
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

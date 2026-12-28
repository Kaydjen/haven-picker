//! The music player in the centre of the wheel: the record with its cover, the line of time or
//! volume round it, and the plate with the track's name under the wheel (above it when there is
//! no room below).
//!
//! [`Timeline`] turns views and the clock into what is to be shown; [`PlayerLayer`] keeps the
//! pictures, says what changed and paints it. Sizes are logical pixels times the menu's scale.

use std::sync::Arc;

use haven_api::{PixelBuffer, PlayerTrack, PlayerView, RecordLook, Stamp, TurnAim};
use tiny_skia::{FillRule, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::anim::ease;
use crate::cache::{IRect, Layer};
use crate::cover::{Cover, CoverState, CoverStore, resample};
use crate::fonts::Fonts;
use crate::theme::{Easing, Rgba, Theme};

/// One turn of the record while the music plays, in milliseconds.
const TURN_MS: f32 = 9000.0;
/// Time between two frames of a turning record.
pub const SPIN_FRAME_MS: u64 = 33;
/// How long the volume stays after it changed.
pub const VOLUME_MS: u64 = 1300;
/// How long the pointer rests in the hole before the plate shows the hint.
pub const HINT_MS: u64 = 1000;
/// Opacity of the record while an item is lit, and while the music is paused.
const LIT_DIM: f32 = 0.35;
const PAUSED_DIM: f32 = 0.45;
/// Longest title or artist, characters.
const MAX_CHARS: usize = 32;

/// Gap between the longest item and the plate, and the plate's heights.
const PLATE_GAP: f32 = 13.0;
const PLATE_H: f32 = 42.0;
const PLATE_H_ONE: f32 = 28.0;
const PLATE_H_THREE: f32 = 59.0;
/// Room the tallest plate needs beyond the body of the wheel.
pub(crate) const PLATE_REACH: f32 = PLATE_GAP + PLATE_H_THREE + 2.0;
/// Third line of the plate, under the hint of a track that can be turned.
const TURN_LINE: &str = "Hold and turn: rewind or skip";
/// Second line of the plate.
const SECOND_LINE: Rgba = Rgba::rgb(0xa0, 0xa1, 0xa8);

// ---------------------------------------------------------------- time

/// What the first line of the plate is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Headline {
    Track,
    Volume(u8),
    /// Turned by hand: the time the track will jump to, whole seconds.
    Seek(u64),
    Next,
    Previous,
}

/// Everything the words of the plate depend on, apart from the track itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlateKey {
    pub head: Headline,
    pub hint: bool,
    /// The hint has a line about turning the record.
    pub turn_line: bool,
    pub paused: bool,
    pub length_s: Option<u64>,
}

/// What the player shows at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    /// Turn of the cover, degrees clockwise.
    pub angle: f32,
    /// Opacity of the record.
    pub dim: f32,
    /// The line round the record: filled part, wide (volume), opacity.
    pub line: Option<(f32, bool, f32)>,
    pub plate: Option<PlateKey>,
    /// An opacity is on its way: frames are wanted at the display rate.
    pub fading: bool,
    /// The picture changes by itself after this long; `None` = only with a new view.
    pub next_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
pub struct Env {
    pub now_ms: u64,
    /// The clock of [`PlayerView::at`].
    pub stamp: Stamp,
    /// An item is lit.
    pub lit: bool,
    pub reduce_motion: bool,
    pub fade_ms: f32,
    pub easing: Easing,
    /// Length of the whole line in pixels: it decides how often the time has to advance.
    pub line_px: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct Fade {
    from: f32,
    to: f32,
    t0: u64,
    set: bool,
}

impl Fade {
    /// The value now and whether it still moves. The first target is taken at once.
    fn to(&mut self, target: f32, now: u64, dur: f32, easing: Easing) -> (f32, bool) {
        if !self.set {
            *self = Self {
                from: target,
                to: target,
                t0: now,
                set: true,
            };
        }
        let at = |f: &Self| {
            let p = if dur <= 0.0 {
                1.0
            } else {
                (now.saturating_sub(f.t0) as f32 / dur).min(1.0)
            };
            (f.from + (f.to - f.from) * ease(easing, p), p < 1.0 && (f.from - f.to).abs() > f32::EPSILON)
        };
        if (self.to - target).abs() > f32::EPSILON {
            self.from = at(self).0;
            self.to = target;
            self.t0 = now;
        }
        at(self)
    }
}

/// The clockwork of the player: what it remembers between frames.
#[derive(Debug, Default)]
pub struct Timeline {
    dim: Fade,
    line_op: Fade,
    /// Angle of the cover when `spinning_since` started, or while it stands.
    base: f32,
    spinning_since: Option<u64>,
    /// Angle at which the hand took the record.
    held_at: Option<f32>,
    volume: Option<f32>,
    volume_until: u64,
    hole_since: Option<u64>,
    track: String,
}

impl Timeline {
    fn angle_at(&self, now: u64) -> f32 {
        let run = self
            .spinning_since
            .map_or(0.0, |s| (now.saturating_sub(s) % TURN_MS as u64) as f32);
        (self.base + run * 360.0 / TURN_MS).rem_euclid(360.0)
    }

    pub fn step(&mut self, v: &PlayerView, env: Env) -> Step {
        let now = env.now_ms;
        let look = v.look;
        let record = look.look == RecordLook::Record;

        // The record: the hand rules, else it turns while the music plays.
        let spinning = record && look.spin && !env.reduce_motion && v.playing && v.turn.is_none();
        if let Some(turn) = v.turn {
            let now_at = self.angle_at(now);
            let held = *self.held_at.get_or_insert(now_at);
            self.spinning_since = None;
            self.base = (held + turn.angle).rem_euclid(360.0);
        } else {
            self.held_at = None;
            if spinning {
                self.spinning_since.get_or_insert(now);
            } else {
                self.base = self.angle_at(now);
                self.spinning_since = None;
            }
        }
        let angle = if record { self.angle_at(now) } else { 0.0 };

        // Volume: shown for a while after it changed on the same track.
        let id = &v.track.id;
        let same_track = self.track == *id;
        if !same_track {
            self.track.clone_from(id);
        }
        if let (true, Some(old), Some(new)) = (same_track, self.volume, v.volume)
            && percent(old) != percent(new)
        {
            self.volume_until = now + VOLUME_MS;
        }
        if v.volume.is_some() {
            self.volume = v.volume;
        }
        let turning = v.turn.map(|t| t.aim);
        let volume = v
            .volume
            .filter(|_| now < self.volume_until && turning.is_none());

        // The hint: after a rest in the hole.
        if v.in_hole && turning.is_none() {
            self.hole_since.get_or_insert(now);
        } else {
            self.hole_since = None;
        }
        let hint_due = self
            .hole_since
            .filter(|_| look.hints && v.hint.is_some())
            .map(|t| t + HINT_MS);
        let hint = hint_due.is_some_and(|t| now >= t) && volume.is_none();

        let dim_to = if env.lit {
            LIT_DIM
        } else if v.playing || turning.is_some() {
            1.0
        } else {
            PAUSED_DIM
        };
        let (dim, dim_moves) = self.dim.to(dim_to, now, env.fade_ms, env.easing);
        let op_to = if env.lit && volume.is_none() { 0.35 } else { 0.95 };
        let (op, op_moves) = self.line_op.to(op_to, now, env.fade_ms, env.easing);

        let position = v.position_at(env.stamp);
        let length = v.length_ms.filter(|l| *l > 0);
        let part = |ms: u64| length.map_or(0.0, |l| (ms as f32 / l as f32).clamp(0.0, 1.0));
        let line = (look.progress || volume.is_some() || turning.is_some()).then(|| {
            let fill = match (volume, turning) {
                (Some(vol), _) => vol.clamp(0.0, 1.0),
                (None, Some(TurnAim::Seek(ms))) => part(ms),
                (None, Some(TurnAim::Next)) => 1.0,
                (None, Some(TurnAim::Previous)) => 0.0,
                (None, None) => part(position),
            };
            (fill, volume.is_some(), op)
        });

        let head = match (turning, volume) {
            (Some(TurnAim::Seek(ms)), _) => Headline::Seek(ms / 1000),
            (Some(TurnAim::Next), _) => Headline::Next,
            (Some(TurnAim::Previous), _) => Headline::Previous,
            (None, Some(vol)) => Headline::Volume(percent(vol)),
            (None, None) => Headline::Track,
        };
        let plate = (look.title || volume.is_some() || hint || turning.is_some()).then(|| PlateKey {
            head,
            hint,
            turn_line: hint && v.can_turn,
            paused: !v.playing,
            length_s: length.map(|l| l / 1000),
        });

        // What will change without a new view.
        let mut next = spinning.then_some(SPIN_FRAME_MS);
        let mut due = |ms: u64| next = Some(next.map_or(ms, |n| n.min(ms)));
        if let Some(l) = length
            && look.progress
            && v.playing
            && turning.is_none()
            && volume.is_none()
            && v.rate > 0.0
            && position < l
        {
            let per_pixel = l as f32 / env.line_px.max(1.0) / v.rate;
            due((per_pixel as u64).clamp(100, 60_000));
        }
        if volume.is_some() {
            due(self.volume_until - now);
        }
        if let Some(t) = hint_due
            && now < t
        {
            due(t - now);
        }

        Step {
            angle,
            dim,
            line,
            plate,
            fading: dim_moves || (line.is_some() && op_moves),
            next_ms: next,
        }
    }
}

fn percent(volume: f32) -> u8 {
    (volume.clamp(0.0, 1.0) * 100.0).round() as u8
}

/// `m:ss`.
pub fn clock_text(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// At most [`MAX_CHARS`] characters, the last one an ellipsis when something was cut.
pub fn cut(text: &str) -> String {
    if text.chars().count() <= MAX_CHARS {
        return text.to_owned();
    }
    let kept: String = text.chars().take(MAX_CHARS - 1).collect();
    format!("{}\u{2026}", kept.trim_end())
}

/// The two lines of the plate; the second may be empty. `None` = nothing to say.
pub fn plate_lines(key: PlateKey, track: &PlayerTrack, hint: Option<&str>) -> Option<(String, String)> {
    let title = track.title.as_deref().map(cut);
    let artist = track.artist.as_deref().map(cut);
    let quiet = hint.filter(|_| key.hint).map(str::to_owned);
    let second = |rest: Option<String>| {
        quiet
            .clone()
            .or_else(|| key.paused.then(|| "Paused".to_owned()))
            .or(rest)
            .unwrap_or_default()
    };
    let about = title.clone().or_else(|| artist.clone()).unwrap_or_default();
    let lines = match key.head {
        Headline::Seek(at) => {
            let of = key.length_s.map(|l| format!(" / {}", clock_text(l)));
            (format!("{}{}", clock_text(at), of.unwrap_or_default()), about)
        }
        Headline::Next => ("Next track".to_owned(), about),
        Headline::Previous => ("Previous track".to_owned(), about),
        Headline::Volume(p) => (format!("Volume {p} %"), second(artist)),
        Headline::Track => match (title, artist) {
            (Some(t), a) => (t, second(a)),
            (None, Some(a)) => (a, second(None)),
            (None, None) => {
                let s = second(None);
                if s.is_empty() {
                    return None;
                }
                (s, String::new())
            }
        },
    };
    Some(lines)
}

/// Top of the plate relative to the wheel centre, physical pixels. It goes above the wheel when
/// the tallest plate of the menu (with `hints`, three lines) would not fit between the wheel and
/// the bottom of the work area, so that it does not change sides while the menu is open.
pub fn plate_top(
    body: f32,
    height: f32,
    hints: bool,
    scale: f32,
    centre_y: f32,
    work_bottom: Option<f32>,
) -> i32 {
    let reach = (body + PLATE_GAP) * scale;
    let tallest = if hints { PLATE_H_THREE } else { PLATE_H };
    let above = work_bottom.is_some_and(|b| centre_y + reach + tallest * scale > b);
    if above {
        (-reach - height * scale).round() as i32
    } else {
        reach.round() as i32
    }
}

// ---------------------------------------------------------------- pictures

/// A premultiplied BGRA rectangle (`A<<24 | R<<16 | G<<8 | B`).
#[derive(Debug, Default)]
struct Bitmap {
    w: i32,
    h: i32,
    px: Vec<u32>,
}

impl Bitmap {
    fn blank(w: i32, h: i32) -> Self {
        Self {
            w,
            h,
            px: vec![0; (w * h) as usize],
        }
    }

    fn take(&mut self, pm: &Pixmap) {
        (self.w, self.h) = (pm.width() as i32, pm.height() as i32);
        self.px.clear();
        self.px.extend(pm.data().chunks_exact(4).map(|p| {
            u32::from(p[3]) << 24 | u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2])
        }));
    }

    fn from_pixmap(pm: &Pixmap) -> Self {
        let mut b = Self::default();
        b.take(pm);
        b
    }
}

/// Source-over of `src` with its top left corner at `(x, y)` of the buffer, inside `clip`.
fn blit(dst: &mut PixelBuffer<'_>, src: &Bitmap, x: i32, y: i32, op: u8, clip: IRect) {
    if op == 0 {
        return;
    }
    let r = IRect::new(x, y, x + src.w, y + src.h)
        .intersect(clip)
        .intersect(IRect::new(0, 0, dst.width as i32, dst.height as i32));
    if r.is_empty() {
        return;
    }
    for row in r.y0..r.y1 {
        let from = ((row - y) * src.w + r.x0 - x) as usize;
        let n = (r.x1 - r.x0) as usize;
        let d = &mut dst.data[row as usize * dst.stride + r.x0 as usize * 4..][..n * 4];
        for (d, &s) in d.chunks_exact_mut(4).zip(&src.px[from..from + n]) {
            if s == 0 {
                continue;
            }
            let s = if op == 255 { s } else { mul(s, u32::from(op)) };
            let a = s >> 24;
            if a == 255 {
                d.copy_from_slice(&s.to_le_bytes());
            } else if a != 0 {
                let under = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
                d.copy_from_slice(&s.wrapping_add(mul(under, 255 - a)).to_le_bytes());
            }
        }
    }
}

/// All four channels times `a / 255`.
#[inline]
fn mul(x: u32, a: u32) -> u32 {
    let rb = (x & 0x00FF_00FF) * a + 0x0080_0080;
    let rb = ((rb + ((rb >> 8) & 0x00FF_00FF)) >> 8) & 0x00FF_00FF;
    let ag = ((x >> 8) & 0x00FF_00FF) * a + 0x0080_0080;
    let ag = (ag + ((ag >> 8) & 0x00FF_00FF)) & 0xFF00_FF00;
    rb | ag
}

/// Draws `src` turned by `degrees` (clockwise) about its centre over `out`, which has the same
/// square size. Only the disc of `radius` is visited.
fn turn_over(out: &mut Bitmap, src: &Bitmap, degrees: f32, radius: f32) {
    let side = out.w;
    let c = side as f32 / 2.0;
    let (sin, cos) = degrees.to_radians().sin_cos();
    let reach = radius + 1.5;
    let fixed = |v: f32| (v * 65536.0) as i32;
    let (du, dv) = (fixed(cos), fixed(-sin));
    for y in 0..side {
        let dy = y as f32 + 0.5 - c;
        let span = reach * reach - dy * dy;
        if span <= 0.0 {
            continue;
        }
        let span = span.sqrt();
        let x0 = ((c - span - 0.5).floor() as i32).max(0);
        let x1 = ((c + span + 0.5).ceil() as i32).min(side);
        let dx = x0 as f32 + 0.5 - c;
        // inverse of the clockwise turn, sampled at pixel centres
        let mut u = fixed(cos * dx + sin * dy + c - 0.5);
        let mut v = fixed(-sin * dx + cos * dy + c - 0.5);
        for x in x0..x1 {
            let (ix, iy) = (u >> 16, v >> 16);
            let (fx, fy) = (((u >> 8) & 255) as u32, ((v >> 8) & 255) as u32);
            u += du;
            v += dv;
            if ix < 0 || iy < 0 || ix >= side - 1 || iy >= side - 1 {
                continue;
            }
            let i = (iy * side + ix) as usize;
            let w = side as usize;
            let (p00, p10, p01, p11) = (src.px[i], src.px[i + 1], src.px[i + w], src.px[i + w + 1]);
            if p00 | p10 | p01 | p11 == 0 {
                continue;
            }
            let w11 = (fx * fy) >> 8;
            let (w10, w01) = (fx - w11, fy - w11);
            let w00 = 256 - w10 - w01 - w11;
            let lane = |sh: u32| {
                let m = |p: u32| (p >> sh) & 0x00FF_00FF;
                ((m(p00) * w00 + m(p10) * w10 + m(p01) * w01 + m(p11) * w11) >> 8) & 0x00FF_00FF
            };
            let s = lane(0) | (lane(8) << 8);
            let a = s >> 24;
            let d = &mut out.px[(y * side + x) as usize];
            *d = if a == 255 {
                s
            } else {
                s.wrapping_add(mul(*d, 255 - a))
            };
        }
    }
}

fn paint(c: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p.anti_alias = true;
    p
}

fn stroke(width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: LineCap::Round,
        ..Stroke::default()
    }
}

/// What the pictures of the record were built for.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ArtKey {
    scale: f32,
    inner: f32,
    fg: Rgba,
    fg_dim: Rgba,
    record: bool,
    cover: u32,
}

/// The pictures of one record: squares of side `2 * half` around the wheel centre.
struct Art {
    key: ArtKey,
    half: i32,
    /// Radius of what turns.
    radius: f32,
    /// Disc and grooves; empty in the cover-only look.
    base: Bitmap,
    /// The cover with the light mark of the record.
    spin: Bitmap,
    /// The record as it looks now: `spin` turned over `base`.
    face: Bitmap,
    face_angle: Option<u16>,
    track: Bitmap,
    arc: Bitmap,
    arc_key: Option<(u16, bool)>,
    arc_pm: Pixmap,
    dot: Layer,
}

impl Art {
    fn build(key: ArtKey, cover: Option<&Cover>, pending: bool) -> Option<Self> {
        let s = key.scale;
        let mr = (key.inner - 7.0).max(8.0) * s;
        let rr = (key.inner - 3.5) * s;
        let q = if key.record { mr * 0.66 } else { mr };
        let half = (rr + 3.0 * s).ceil() as i32 + 1;
        let side = (half * 2) as u32;
        let centre = Transform::from_translate(half as f32, half as f32);
        let circle = |r: f32| PathBuilder::from_circle(0.0, 0.0, r);
        let fill = |pm: &mut Pixmap, r: f32, c: Rgba| {
            if let Some(p) = circle(r) {
                pm.fill_path(&p, &paint(c), FillRule::Winding, centre, None);
            }
        };
        let ring = |pm: &mut Pixmap, r: f32, width: f32, c: Rgba| {
            if let Some(p) = circle(r) {
                pm.stroke_path(&p, &paint(c), &stroke(width), centre, None);
            }
        };
        let white = |a: f32| Rgba::rgb(255, 255, 255).with_alpha_f(a);

        let mut pm = Pixmap::new(side, side)?;
        if key.record {
            fill(&mut pm, mr, Rgba::rgb(8, 8, 8));
            for (i, k) in [0.98, 0.91, 0.84, 0.77, 0.71].into_iter().enumerate() {
                ring(&mut pm, mr * k, 0.8 * s, white(if i == 0 { 0.16 } else { 0.07 }));
            }
        }
        let base = Bitmap::from_pixmap(&pm);

        pm.fill(tiny_skia::Color::TRANSPARENT);
        if let Some(c) = cover {
            put_cover(&mut pm, c, q);
        } else {
            fill(&mut pm, q, Rgba::rgb(0x26, 0x26, 0x26));
            if !pending {
                put_note(&mut pm, half as f32, q, key.fg_dim);
            }
        }
        if key.record {
            let (sin, cos) = 18f32.to_radians().sin_cos();
            let mut pb = PathBuilder::new();
            pb.move_to(mr * 0.72 * sin, -mr * 0.72 * cos);
            pb.line_to(mr * 0.95 * sin, -mr * 0.95 * cos);
            if let Some(p) = pb.finish() {
                let mut st = stroke(1.2 * s);
                st.line_cap = LineCap::Butt;
                pm.stroke_path(&p, &paint(white(0.28)), &st, centre, None);
            }
        }
        let spin = Bitmap::from_pixmap(&pm);

        pm.fill(tiny_skia::Color::TRANSPARENT);
        ring(&mut pm, rr, 2.0 * s, white(0.12));
        let track = Bitmap::from_pixmap(&pm);

        // The pointer's dot gets a dark rim so that it stays visible on any cover.
        let dr = (6.5 * s).ceil() as i32 + 2;
        let mut dot = Pixmap::new(dr as u32 * 2, dr as u32 * 2)?;
        let at = Transform::from_translate(dr as f32, dr as f32);
        for (r, c) in [(5.15, Rgba::rgb(8, 8, 8)), (3.4, key.fg)] {
            if let Some(p) = circle(r * s) {
                dot.fill_path(&p, &paint(c), FillRule::Winding, at, None);
            }
        }

        Some(Self {
            key,
            half,
            radius: mr,
            face: Bitmap::blank(half * 2, half * 2),
            face_angle: None,
            base,
            spin,
            track,
            arc: Bitmap::default(),
            arc_key: None,
            arc_pm: Pixmap::new(side, side)?,
            dot: Layer::from_pixmap(&dot, -dr, -dr),
        })
    }

    /// Turns the record to `quarter` quarter degrees.
    fn turn_to(&mut self, quarter: u16) {
        if self.face_angle == Some(quarter) {
            return;
        }
        self.face.px.copy_from_slice(&self.base.px);
        if quarter == 0 {
            for (d, &s) in self.face.px.iter_mut().zip(&self.spin.px) {
                *d = s.wrapping_add(mul(*d, 255 - (s >> 24)));
            }
        } else {
            turn_over(&mut self.face, &self.spin, f32::from(quarter) / 4.0, self.radius);
        }
        self.face_angle = Some(quarter);
    }

    /// The filled part of the line: `steps` half pixels of its length.
    fn draw_arc(&mut self, steps: u16, wide: bool, fg: Rgba) {
        if self.arc_key == Some((steps, wide)) {
            return;
        }
        let s = self.key.scale;
        let r = (self.key.inner - 3.5) * s;
        let full = std::f32::consts::TAU * r;
        let degrees = (f32::from(steps) / 2.0 / full * 360.0).min(360.0);
        self.arc_pm.fill(tiny_skia::Color::TRANSPARENT);
        if steps > 0 {
            let path = if degrees >= 359.9 {
                PathBuilder::from_circle(0.0, 0.0, r)
            } else {
                arc(r, degrees)
            };
            if let Some(p) = path {
                let at = Transform::from_translate(self.half as f32, self.half as f32);
                let width = if wide { 4.0 } else { 2.0 } * s;
                self.arc_pm
                    .stroke_path(&p, &paint(fg), &stroke(width), at, None);
            }
        }
        self.arc.take(&self.arc_pm);
        self.arc_key = Some((steps, wide));
    }
}

/// A circular arc clockwise from the top.
fn arc(r: f32, degrees: f32) -> Option<tiny_skia::Path> {
    let at = |a: f32| (r * a.sin(), -r * a.cos());
    let mut pb = PathBuilder::new();
    pb.move_to(0.0, -r);
    let n = ((degrees / 60.0).ceil() as usize).max(1);
    let d = degrees.to_radians() / n as f32;
    let k = 4.0 / 3.0 * (d / 4.0).tan() * r;
    for i in 0..n {
        let (a0, a1) = (d * i as f32, d * (i + 1) as f32);
        let (p0, p1) = (at(a0), at(a1));
        pb.cubic_to(
            p0.0 + k * a0.cos(),
            p0.1 + k * a0.sin(),
            p1.0 - k * a1.cos(),
            p1.1 - k * a1.sin(),
            p1.0,
            p1.1,
        );
    }
    pb.finish()
}

/// The cover as a disc of radius `q` in the middle of `pm`.
fn put_cover(pm: &mut Pixmap, cover: &Cover, q: f32) {
    // even, so that the disc stays centred in the even square around it
    let d = q.ceil() as usize * 2;
    let pixels = resample(&cover.rgba, cover.side, d as u32);
    let side = pm.width() as usize;
    let c = side as f32 / 2.0;
    let from = (side - d.min(side)) / 2;
    let data = pm.data_mut();
    for y in 0..d.min(side) {
        for x in 0..d.min(side) {
            let (dx, dy) = ((from + x) as f32 + 0.5 - c, (from + y) as f32 + 0.5 - c);
            let cover_of = (q + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            if cover_of <= 0.0 {
                continue;
            }
            let src = &pixels[(y * d + x) * 4..][..4];
            let dst = &mut data[((from + y) * side + from + x) * 4..][..4];
            let a = f32::from(src[3]) / 255.0 * cover_of;
            for i in 0..4 {
                dst[i] = (f32::from(src[i]) * cover_of + f32::from(dst[i]) * (1.0 - a) + 0.5) as u8;
            }
        }
    }
}

/// The stand-in of a track without a cover: a quiet note.
fn put_note(pm: &mut Pixmap, centre: f32, q: f32, colour: Rgba) {
    let mut pb = PathBuilder::new();
    pb.move_to(9.0, 18.0);
    pb.line_to(9.0, 6.0);
    pb.line_to(19.0, 4.0);
    pb.line_to(19.0, 16.0);
    pb.push_circle(6.5, 18.0, 2.5);
    pb.push_circle(16.5, 16.0, 2.5);
    let Some(p) = pb.finish() else {
        return;
    };
    let k = q / 24.0;
    let at = Transform::from_row(k, 0.0, 0.0, k, centre - q * 0.5, centre - q * 0.62);
    let st = Stroke {
        width: 1.8,
        ..Stroke::default()
    };
    pm.stroke_path(&p, &paint(colour), &st, at, None);
}

// ---------------------------------------------------------------- plate

#[derive(PartialEq)]
struct PlateSource {
    key: PlateKey,
    track: Arc<PlayerTrack>,
    hint: Option<String>,
    scale: f32,
    fill: Rgba,
    fg: Rgba,
    max_w: i32,
}

fn draw_plate(src: &PlateSource, fonts: &Fonts) -> Option<Bitmap> {
    let (a, b) = plate_lines(src.key, &src.track, src.hint.as_deref())?;
    let s = src.scale;
    let (first, second) = (13.0 * s, 11.5 * s);
    let room = (src.max_w as f32 - 30.0 * s).max(1.0);
    let a = fonts.ellipsize(&a, first, true, room);
    let turn = if src.key.turn_line { TURN_LINE } else { "" };
    let rest: Vec<String> = [b.as_str(), turn]
        .into_iter()
        .filter(|line| !line.is_empty())
        .map(|line| fonts.ellipsize(line, second, false, room))
        .collect();
    let wa = fonts.measure(&a, first, true);
    let widest = rest
        .iter()
        .map(|line| fonts.measure(line, second, false))
        .fold(wa, f32::max);
    let mut w = ((widest + 30.0 * s).ceil() as i32).min(src.max_w).max(1);
    // the same parity as the window keeps the plate exactly in the middle
    w += w & 1;
    let height = [PLATE_H_ONE, PLATE_H, PLATE_H_THREE][rest.len()];
    let h = (height * s).round() as i32;
    let mut pm = Pixmap::new(w as u32, h as u32)?;
    let r = (10.0 * s).min(h as f32 / 2.0);
    if let Some(p) = rounded(w as f32, h as f32, r) {
        pm.fill_path(&p, &paint(src.fill), FillRule::Winding, Transform::identity(), None);
    }
    let x = |width: f32| ((w as f32 - width) / 2.0).round();
    fonts.draw(&mut pm, &a, x(wa), (17.5 * s).round(), first, true, src.fg);
    for (line, baseline) in rest.iter().zip([33.5, 49.5]) {
        let at = x(fonts.measure(line, second, false));
        let y = (baseline * s).round();
        fonts.draw(&mut pm, line, at, y, second, false, SECOND_LINE);
    }
    Some(Bitmap::from_pixmap(&pm))
}

fn rounded(w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(r, 0.0);
    pb.line_to(w - r, 0.0);
    pb.cubic_to(w - r + k, 0.0, w, r - k, w, r);
    pb.line_to(w, h - r);
    pb.cubic_to(w, h - r + k, w - r + k, h, w - r, h);
    pb.line_to(r, h);
    pb.cubic_to(r - k, h, 0.0, h - r + k, 0.0, h - r);
    pb.line_to(0.0, r);
    pb.cubic_to(0.0, r - k, r - k, 0.0, r, 0.0);
    pb.close();
    pb.finish()
}

// ---------------------------------------------------------------- layer

/// What the player shows, in pixel-sized steps: two equal values draw identical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shown {
    art: u32,
    /// Half-size of the square of the record.
    half: i32,
    /// Quarter degrees.
    angle: u16,
    dim: u8,
    /// Filled length in half pixels, wide, opacity.
    line: Option<(u16, bool, u8)>,
    /// Opacity of the whole player (it fades in with the hub).
    hub: u8,
    plate: Option<(u32, IRect)>,
}

impl Shown {
    fn record(&self) -> IRect {
        IRect::new(-self.half, -self.half, self.half, self.half)
    }

    /// Everything the player covers.
    fn area(&self) -> IRect {
        let r = self.record();
        self.plate.map_or(r, |(_, p)| r.union(p))
    }
}

/// Where the player is drawn and what surrounds it.
pub(crate) struct Place<'a> {
    pub view: &'a PlayerView,
    pub theme: &'a Theme,
    pub fonts: &'a Fonts,
    pub scale: f32,
    /// Inner radius of the ring and outer radius of its longest item, logical pixels.
    pub inner: f32,
    pub body: f32,
    /// Wheel centre on screen and the bottom of the monitor's work area, physical pixels.
    pub centre_y: f32,
    pub work_bottom: Option<f32>,
    /// Half-size of the wheel's window.
    pub extent: i32,
    pub lit: bool,
    /// A folder is open around the wheel: the record stays, the plate does not.
    pub pale: bool,
    pub hub_alpha: u8,
    pub now_ms: u64,
    pub stamp: Stamp,
    pub reduce_motion: bool,
}

/// The player of the root wheel: its memory, its pictures and what is on the buffer.
#[derive(Default)]
pub(crate) struct PlayerLayer {
    pub covers: CoverStore,
    timeline: Timeline,
    track: Option<Arc<PlayerTrack>>,
    cover: Option<CoverState>,
    cover_rev: u32,
    art: Option<Art>,
    art_rev: u32,
    plate: Option<(PlateSource, Bitmap)>,
    plate_rev: u32,
    next: Option<Shown>,
    painted: Option<Shown>,
}

/// How the next frame of the player relates to what is on the buffer.
#[derive(Default)]
pub(crate) struct Update {
    /// Changed area relative to the wheel centre.
    pub dirty: IRect,
    pub fading: bool,
    pub next_ms: Option<u64>,
}

impl PlayerLayer {
    /// No player in this frame: forgets everything but the covers.
    pub fn hide(&mut self) -> Update {
        let dirty = self.painted.map_or_else(IRect::default, |p| p.area());
        let covers = std::mem::take(&mut self.covers);
        let painted = self.painted;
        *self = Self {
            covers,
            painted,
            art_rev: self.art_rev,
            plate_rev: self.plate_rev,
            ..Self::default()
        };
        Update {
            dirty,
            ..Update::default()
        }
    }

    /// The buffer was cleared or is about to be drawn anew.
    pub fn forget_painted(&mut self) {
        self.painted = None;
    }

    /// The buffer now holds what [`Self::paint`] draws.
    pub fn painted(&mut self) {
        self.painted = self.next;
    }

    pub fn update(&mut self, at: &Place<'_>) -> Update {
        let view = at.view;
        // The cover is asked for once per track and polled while it is being decoded.
        let new_track = self
            .track
            .as_ref()
            .is_none_or(|t| !Arc::ptr_eq(t, &view.track) && **t != *view.track);
        if new_track || matches!(self.cover, Some(CoverState::Pending) | None) {
            let state = self
                .covers
                .get(&view.track.id, view.track.image.as_ref());
            if new_track || !matches!(state, CoverState::Pending) || self.cover.is_none() {
                self.cover = Some(state);
                self.cover_rev = self.cover_rev.wrapping_add(1);
            }
            self.track = Some(Arc::clone(&view.track));
        }

        let inner = at.inner;
        let step = self.timeline.step(
            view,
            Env {
                now_ms: at.now_ms,
                stamp: at.stamp,
                lit: at.lit,
                reduce_motion: at.reduce_motion,
                fade_ms: at.theme.fade_ms
                    * if at.reduce_motion {
                        at.theme.reduce_motion_scale
                    } else {
                        1.0
                    },
                easing: at.theme.easing,
                line_px: std::f32::consts::TAU * (inner - 3.5) * at.scale,
            },
        );

        let key = ArtKey {
            scale: at.scale,
            inner,
            fg: at.theme.fg,
            fg_dim: at.theme.fg_dim,
            record: view.look.look == RecordLook::Record,
            cover: self.cover_rev,
        };
        if self.art.as_ref().is_none_or(|a| a.key != key) {
            let (cover, pending) = match &self.cover {
                Some(CoverState::Ready(c)) => (Some(&**c), false),
                Some(CoverState::Pending) => (None, true),
                _ => (None, false),
            };
            self.art = Art::build(key, cover, pending);
            self.art_rev = self.art_rev.wrapping_add(1);
        }

        let plate = step.plate.filter(|_| !at.pale).and_then(|k| {
            let src = PlateSource {
                key: k,
                track: Arc::clone(&view.track),
                hint: view.hint.as_ref().filter(|_| k.hint).cloned(),
                scale: at.scale,
                fill: at.theme.hub,
                fg: at.theme.fg,
                max_w: at.extent * 2 - 4,
            };
            if self.plate.as_ref().is_none_or(|(old, _)| *old != src) {
                self.plate = draw_plate(&src, at.fonts).map(|b| (src, b));
                self.plate_rev = self.plate_rev.wrapping_add(1);
            }
            let (_, bitmap) = self.plate.as_ref()?;
            let top = plate_top(
                at.body,
                bitmap.h as f32 / at.scale,
                view.look.hints,
                at.scale,
                at.centre_y,
                at.work_bottom,
            );
            let rect = IRect::new(-bitmap.w / 2, top, bitmap.w / 2, top + bitmap.h);
            Some((self.plate_rev, rect))
        });

        let mut next = None;
        if let Some(art) = &mut self.art {
            let angle = (step.angle * 4.0).round() as u16 % 1440;
            art.turn_to(angle);
            let q8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            let line = step.line.map(|(part, wide, op)| {
                let full = std::f32::consts::TAU * (inner - 3.5) * at.scale;
                let steps = (part * full * 2.0).round() as u16;
                art.draw_arc(steps, wide, at.theme.fg);
                (steps, wide, q8(op))
            });
            next = Some(Shown {
                art: self.art_rev,
                half: art.half,
                angle,
                dim: q8(step.dim),
                line,
                hub: at.hub_alpha,
                plate,
            });
        }
        self.next = next;

        let dirty = match (self.painted, next) {
            (None, None) => IRect::default(),
            (Some(one), None) | (None, Some(one)) => one.area(),
            (Some(a), Some(b)) => {
                let mut d = IRect::default();
                if (a.art, a.angle, a.dim, a.line, a.hub) != (b.art, b.angle, b.dim, b.line, b.hub)
                {
                    d = a.record().union(b.record());
                }
                if a.plate != b.plate || a.hub != b.hub {
                    for (_, p) in [a.plate, b.plate].into_iter().flatten() {
                        d = d.union(p);
                    }
                }
                d
            }
        };
        Update {
            dirty,
            fading: step.fading,
            next_ms: step.next_ms,
        }
    }

    /// The pointer's dot while the player is there.
    pub fn dot(&self) -> Option<&Layer> {
        self.next.and(self.art.as_ref()).map(|a| &a.dot)
    }

    /// Draws the player over the wheel, inside `clip` (buffer pixels).
    pub fn paint(&self, dst: &mut PixelBuffer<'_>, centre: (i32, i32), clip: IRect) {
        let (Some(shown), Some(art)) = (self.next, &self.art) else {
            return;
        };
        let (x, y) = (centre.0 - art.half, centre.1 - art.half);
        let both = |a: u8, b: u8| ((u32::from(a) * u32::from(b) + 127) / 255) as u8;
        blit(dst, &art.face, x, y, both(shown.dim, shown.hub), clip);
        if let Some((_, _, op)) = shown.line {
            blit(dst, &art.track, x, y, shown.hub, clip);
            blit(dst, &art.arc, x, y, both(op, shown.hub), clip);
        }
        if let (Some((_, r)), Some((_, plate))) = (shown.plate, &self.plate) {
            blit(dst, plate, centre.0 + r.x0, centre.1 + r.y0, shown.hub, clip);
        }
    }
}

#[cfg(test)]
mod tests {
    use haven_api::{PlayerLook, PlayerTurn};

    use super::*;

    fn view() -> PlayerView {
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
            volume: Some(0.6),
            hint: Some("Click: pause".into()),
            in_hole: false,
            turn: None,
            can_turn: true,
            look: PlayerLook::default(),
        }
    }

    fn env(now: u64) -> Env {
        Env {
            now_ms: now,
            stamp: Stamp(now),
            lit: false,
            reduce_motion: false,
            fade_ms: 100.0,
            easing: Easing::Linear,
            line_px: 320.0,
        }
    }

    #[test]
    fn the_record_turns_while_playing_and_keeps_its_angle() {
        let mut t = Timeline::default();
        let mut v = view();
        assert_eq!(t.step(&v, env(1000)).angle, 0.0);
        let s = t.step(&v, env(3250));
        assert!((s.angle - 90.0).abs() < 0.01);
        assert_eq!(s.next_ms, Some(SPIN_FRAME_MS));
        v.playing = false;
        assert!((t.step(&v, env(3250)).angle - 90.0).abs() < 0.01);
        assert!((t.step(&v, env(60_000)).angle - 90.0).abs() < 0.01);
        v.playing = true;
        assert!((t.step(&v, env(70_000)).angle - 90.0).abs() < 0.01);
    }

    #[test]
    fn the_hand_leads_the_record_and_leaves_it_where_it_was() {
        let mut t = Timeline::default();
        let mut v = view();
        t.step(&v, env(0));
        v.turn = Some(PlayerTurn {
            angle: 0.0,
            aim: TurnAim::Seek(50_000),
        });
        let held = t.step(&v, env(1000)).angle;
        assert!((held - 40.0).abs() < 0.01);
        v.turn = Some(PlayerTurn {
            angle: -100.0,
            aim: TurnAim::Seek(42_000),
        });
        let s = t.step(&v, env(5000));
        assert!((s.angle - 300.0).abs() < 0.01, "{}", s.angle);
        assert_eq!(s.line.map(|l| l.0), Some(0.21));
        assert_eq!(s.plate.map(|p| p.head), Some(Headline::Seek(42)));
        assert_eq!(s.next_ms, None);
        v.turn = None;
        assert!((t.step(&v, env(6000)).angle - 300.0).abs() < 0.01);
    }

    #[test]
    fn a_record_taken_while_it_stands_turns_from_its_angle() {
        let mut t = Timeline::default();
        let mut v = view();
        t.step(&v, env(0));
        v.playing = false;
        t.step(&v, env(2250));
        v.turn = Some(PlayerTurn {
            angle: 10.0,
            aim: TurnAim::Next,
        });
        for now in [3000, 4000] {
            let s = t.step(&v, env(now));
            assert!((s.angle - 100.0).abs() < 0.01, "{}", s.angle);
            assert_eq!(s.line.map(|l| l.0), Some(1.0));
        }
    }

    #[test]
    fn no_spin_leaves_only_the_line_to_advance() {
        let mut t = Timeline::default();
        let mut v = view();
        let still = |t: &mut Timeline, v: &PlayerView, reduce| {
            let e = Env {
                reduce_motion: reduce,
                ..env(1000)
            };
            t.step(v, e).next_ms
        };
        // 200 s over 320 pixels
        assert_eq!(still(&mut t, &v, true), Some(625));
        v.look.spin = false;
        assert_eq!(still(&mut t, &v, false), Some(625));
        v.look.progress = false;
        assert_eq!(still(&mut t, &v, false), None);
        v.look = PlayerLook::default();
        v.playing = false;
        assert_eq!(still(&mut t, &v, false), None);
        v.playing = true;
        v.look.look = RecordLook::Cover;
        assert_eq!(still(&mut t, &v, false), Some(625));
    }

    #[test]
    fn the_volume_shows_for_a_while_after_a_change() {
        let mut t = Timeline::default();
        let mut v = view();
        v.playing = false;
        assert_eq!(t.step(&v, env(0)).plate.map(|p| p.head), Some(Headline::Track));
        v.volume = Some(0.65);
        let s = t.step(&v, env(100));
        assert_eq!(s.plate.map(|p| p.head), Some(Headline::Volume(65)));
        assert_eq!(s.line.map(|l| (l.0, l.1)), Some((0.65, true)));
        assert_eq!(s.next_ms, Some(VOLUME_MS));
        let s = t.step(&v, env(100 + VOLUME_MS));
        assert_eq!(s.plate.map(|p| p.head), Some(Headline::Track));
        assert_eq!(s.next_ms, None);
        // another track with another volume is not a change of the volume
        v.track = Arc::new(PlayerTrack {
            id: "b".into(),
            ..(*v.track).clone()
        });
        v.volume = Some(0.2);
        assert_eq!(t.step(&v, env(9000)).plate.map(|p| p.head), Some(Headline::Track));
    }

    #[test]
    fn the_hint_comes_after_a_rest_in_the_hole() {
        let mut t = Timeline::default();
        let mut v = view();
        v.playing = false;
        v.in_hole = true;
        assert_eq!(t.step(&v, env(0)).next_ms, Some(HINT_MS));
        assert!(!t.step(&v, env(999)).plate.is_some_and(|p| p.hint));
        assert!(t.step(&v, env(1000)).plate.is_some_and(|p| p.hint));
        v.in_hole = false;
        assert!(!t.step(&v, env(1100)).plate.is_some_and(|p| p.hint));
        v.look.hints = false;
        v.in_hole = true;
        assert_eq!(t.step(&v, env(2000)).next_ms, None);
    }

    #[test]
    fn a_lit_item_fades_the_record_and_leaving_it_brings_it_back() {
        let mut t = Timeline::default();
        let v = view();
        assert_eq!(t.step(&v, env(0)).dim, 1.0);
        let lit = |now| Env {
            lit: true,
            ..env(now)
        };
        let s = t.step(&v, lit(10));
        assert!(s.fading && (s.dim - 1.0).abs() < 1e-3);
        assert!((t.step(&v, lit(60)).dim - 0.675).abs() < 1e-3);
        let s = t.step(&v, lit(110));
        assert!(!s.fading && (s.dim - LIT_DIM).abs() < 1e-3);
        assert!(t.step(&v, env(200)).fading);
        assert_eq!(t.step(&v, env(300)).dim, 1.0);
    }

    #[test]
    fn a_hidden_title_hides_the_plate_until_there_is_something_to_say() {
        let mut t = Timeline::default();
        let mut v = view();
        v.look.title = false;
        assert_eq!(t.step(&v, env(0)).plate, None);
        v.volume = Some(0.7);
        assert!(t.step(&v, env(10)).plate.is_some());
    }

    #[test]
    fn long_names_end_with_an_ellipsis() {
        assert_eq!(cut("Night Ferry"), "Night Ferry");
        let long = cut("The Long Way Round to the Harbour, Part Two");
        assert_eq!(long, "The Long Way Round to the Harbo\u{2026}");
        assert_eq!(cut(&"é".repeat(32)).chars().count(), 32);
        assert!(cut(&"é".repeat(33)).ends_with('\u{2026}'));
        assert_eq!(cut(&format!("{} tail of it", "x".repeat(30))), format!("{}\u{2026}", "x".repeat(30)));
    }

    #[test]
    fn the_plate_says_what_matters_now() {
        let v = view();
        let key = |head, hint, paused| PlateKey {
            head,
            hint,
            turn_line: false,
            paused,
            length_s: Some(214),
        };
        let lines = |k| plate_lines(k, &v.track, v.hint.as_deref()).expect("lines");
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(
            lines(key(Headline::Track, false, false)),
            pair("Night Ferry", "Coastline Radio")
        );
        assert_eq!(lines(key(Headline::Track, false, true)), pair("Night Ferry", "Paused"));
        assert_eq!(lines(key(Headline::Track, true, true)), pair("Night Ferry", "Click: pause"));
        assert_eq!(
            lines(key(Headline::Volume(60), false, false)),
            pair("Volume 60 %", "Coastline Radio")
        );
        assert_eq!(lines(key(Headline::Seek(83), false, false)), pair("1:23 / 3:34", "Night Ferry"));
        assert_eq!(lines(key(Headline::Next, false, false)), pair("Next track", "Night Ferry"));
    }

    #[test]
    fn the_plate_goes_above_when_there_is_no_room_below() {
        // body 150, gap 13, tallest plate 59 with hints and 42 without, at scale 1
        let top = |height, hints, centre| plate_top(150.0, height, hints, 1.0, centre, Some(1040.0));
        assert_eq!(top(42.0, false, 835.0), 163);
        assert_eq!(top(42.0, false, 836.0), -205);
        assert_eq!(top(42.0, true, 818.0), 163);
        assert_eq!(top(42.0, true, 819.0), -205);
        // the same side when the hint makes the plate taller
        assert_eq!(top(59.0, true, 818.0), 163);
        assert_eq!(top(59.0, true, 819.0), -222);
        assert_eq!(plate_top(150.0, 42.0, false, 2.0, 700.0, Some(1040.0)), -410);
        assert_eq!(plate_top(150.0, 42.0, true, 1.0, 5000.0, None), 163);
    }

    #[test]
    fn the_hint_of_a_track_that_can_be_turned_has_a_third_line() {
        let mut v = view();
        v.in_hole = true;
        let plate = |v: &PlayerView| {
            let mut t = Timeline::default();
            t.step(v, env(0));
            t.step(v, env(HINT_MS)).plate.expect("plate")
        };
        let three = plate(&v);
        assert!(three.hint && three.turn_line);
        v.can_turn = false;
        let two = plate(&v);
        assert!(two.hint && !two.turn_line);
        v.can_turn = true;
        v.in_hole = false;
        assert!(!plate(&v).turn_line);

        let Some(fonts) = crate::demo::load_fonts() else {
            return;
        };
        let height = |key| {
            let source = PlateSource {
                key,
                track: Arc::clone(&v.track),
                hint: v.hint.clone(),
                scale: 1.0,
                fill: Rgba::rgb(14, 14, 14),
                fg: Rgba::rgb(238, 238, 240),
                max_w: 400,
            };
            draw_plate(&source, &fonts).expect("plate").h
        };
        assert_eq!((height(two), height(three)), (42, 59));
    }
}

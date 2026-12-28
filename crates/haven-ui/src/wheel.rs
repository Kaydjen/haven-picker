//! The wheel: geometry, cached layers and the per-frame compositor.
//!
//! Angles follow the core (`haven_api::Vector::angle_deg`): 0 = up, clockwise. Layers are built
//! once per `(menu, dpi, theme_rev, slot_rev)` with tiny-skia (sector fill and border, label by
//! fontdue, icon by resvg or the png decoder); a frame is only a blit of those layers into the
//! platform's premultiplied BGRA buffer, limited to the rectangle that changed.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use haven_api::{
    BAND_APART, DimKind, DynView, MenuView, PixelBuffer, Point, Rect, SlotView, Stamp, View,
    ViewMode,
};
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Stroke, StrokeDash,
    Transform,
};

use crate::anim::{Accent, AnimFrame, Animator, SlotAnim, lift_scale, open_scale_at};
use crate::cache::{
    CacheKey, CacheStats, DEFAULT_CAP_BYTES, IRect, Layer, LayerCache, SlotLayers, WheelLayers,
};
use crate::fonts::Fonts;
use crate::icons::{self, IconSource};
use crate::player::{PLATE_REACH, Place, PlayerLayer, Update};
use crate::theme::{IconStyle, LabelMode, Rgba, Theme};

// ---------------------------------------------------------------- geometry

/// One slot in logical pixels and degrees.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SlotGeom {
    pub a0: f32,
    pub a1: f32,
    pub r_in: f32,
    /// Outer radius of the normal look (inner + depth x height).
    pub r_out: f32,
}

impl SlotGeom {
    pub fn mid(&self) -> f32 {
        f32::midpoint(self.a0, self.a1)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Geom {
    pub inner: f32,
    pub outer: f32,
    pub slots: Vec<SlotGeom>,
}

/// Clamp of the visual radial depth factor.
pub const HEIGHT_MIN: f32 = 0.5;
pub const HEIGHT_MAX: f32 = 1.2;

pub fn geometry(menu: &MenuView, theme: &Theme) -> Geom {
    let (inner, outer) = theme.ring_radii(menu.inner, menu.outer);
    let depth = outer - inner;
    let slots = menu
        .slots
        .iter()
        .map(|s| SlotGeom {
            a0: s.span.start,
            a1: s.span.end.max(s.span.start + 0.01),
            r_in: inner,
            r_out: inner + depth * s.height.clamp(HEIGHT_MIN, HEIGHT_MAX),
        })
        .collect();
    Geom {
        inner,
        outer,
        slots,
    }
}

/// Which slot covers `angle_deg` (0 = up, clockwise; any real number), by angular span only.
/// Spans may start below 0 or end above 360. The first slot that covers the angle wins.
pub fn slot_at_angle(slots: &[SlotView], angle_deg: f32) -> Option<usize> {
    let a = angle_deg.rem_euclid(360.0);
    slots.iter().position(|s| {
        let len = s.span.end - s.span.start;
        if len >= 360.0 {
            return true;
        }
        let rel = (a - s.span.start).rem_euclid(360.0);
        rel < len
    })
}

/// Slot under `p` for a wheel centred at `centre`: angle through [`slot_at_angle`], radius
/// between half the inner radius and the slot's own outer radius.
pub fn slot_at_point(menu: &MenuView, theme: &Theme, centre: Point, p: Point) -> Option<usize> {
    let v = p - centre;
    let i = slot_at_angle(&menu.slots, v.angle_deg())?;
    let g = geometry(menu, theme);
    let r = v.len();
    (r >= g.inner * 0.5 && r <= g.slots[i].r_out).then_some(i)
}

/// Half-size of the square window that holds the wheel, physical pixels.
pub fn extent_px(menu: &MenuView, theme: &Theme, scale: f32) -> i32 {
    let g = geometry(menu, theme);
    let ring = ring_radius(&g, theme.lift_px) + theme.shadow_radius * 2.0 + 12.0;
    // the plate of the music player hangs below (or above) the wheel
    let plate = if menu.player { body_radius(&g) + PLATE_REACH } else { 0.0 };
    (ring.max(plate) * scale).ceil() as i32
}

/// Outer radius of the resting ring (the longest slot), logical pixels.
fn body_radius(g: &Geom) -> f32 {
    g.slots.iter().map(|s| s.r_out).fold(g.outer, f32::max)
}

/// Radius that holds the ring, a lifted cell and its accent line.
fn ring_radius(g: &Geom, lift_px: f32) -> f32 {
    body_radius(g) + lift_px + ACCENT_ROOM
}

/// Room outside a lifted cell for its accent line (radius + 4, stroke, growth), logical pixels.
const ACCENT_ROOM: f32 = 14.0;

// ---------------------------------------------------------------- paths

fn pt(r: f32, deg: f32) -> (f32, f32) {
    let a = deg.to_radians();
    (r * a.sin(), -r * a.cos())
}

/// Appends a circular arc from `from` to `to` degrees (current point must be at `from`).
fn arc_to(pb: &mut PathBuilder, r: f32, from: f32, to: f32) {
    let n = (((to - from).abs() / 60.0).ceil() as usize).max(1);
    let d = (to - from) / n as f32;
    for i in 0..n {
        let a0 = from + d * i as f32;
        let a1 = a0 + d;
        let k = 4.0 / 3.0 * (d.to_radians() / 4.0).tan();
        let (p0, p3) = (pt(r, a0), pt(r, a1));
        let (r0, r1) = (a0.to_radians(), a1.to_radians());
        // Tangent of P(a) = (r sin a, -r cos a) is (r cos a, r sin a).
        pb.cubic_to(
            p0.0 + k * r * r0.cos(),
            p0.1 + k * r * r0.sin(),
            p3.0 - k * r * r1.cos(),
            p3.1 - k * r * r1.sin(),
            p3.0,
            p3.1,
        );
    }
}

/// Sector outline with parallel edges `gap` apart (physical px). Returns the path and its fill
/// rule (a full ring is an annulus).
fn sector_path(a0: f32, a1: f32, r_in: f32, r_out: f32, gap: f32) -> Option<(Path, FillRule)> {
    let mut pb = PathBuilder::new();
    if a1 - a0 >= 359.5 {
        pb.push_circle(0.0, 0.0, r_out);
        pb.push_circle(0.0, 0.0, r_in);
        return pb.finish().map(|p| (p, FillRule::EvenOdd));
    }
    let h = gap / 2.0;
    let d_out = (h / r_out).clamp(0.0, 1.0).asin().to_degrees();
    let d_in = (h / r_in).clamp(0.0, 1.0).asin().to_degrees();
    let (mut o0, mut o1) = (a0 + d_out, a1 - d_out);
    let (mut i0, mut i1) = (a0 + d_in, a1 - d_in);
    if o1 <= o0 {
        let m = f32::midpoint(a0, a1);
        (o0, o1) = (m - 0.05, m + 0.05);
    }
    if i1 <= i0 {
        let m = f32::midpoint(a0, a1);
        (i0, i1) = (m - 0.05, m + 0.05);
    }
    let s = pt(r_out, o0);
    pb.move_to(s.0, s.1);
    arc_to(&mut pb, r_out, o0, o1);
    let l = pt(r_in, i1);
    pb.line_to(l.0, l.1);
    arc_to(&mut pb, r_in, i1, i0);
    pb.close();
    pb.finish().map(|p| (p, FillRule::Winding))
}

fn paint(c: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p.anti_alias = true;
    p
}

fn disc(r: f32) -> Option<Path> {
    PathBuilder::from_circle(0.0, 0.0, r)
}

// ---------------------------------------------------------------- build

/// 4x4 ordered-dither thresholds in `0..16`.
const BAYER4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Shadow alpha at `e` pixels outside the body edge, `0.0..=1.0` of the peak: a cosine bell.
fn shadow_profile(e: f32, spread: f32) -> f32 {
    if e <= 0.0 {
        1.0
    } else if e >= spread {
        0.0
    } else {
        f32::midpoint(1.0, (std::f32::consts::PI * e / spread).cos())
    }
}

/// Fills `pm` with a smooth premultiplied shadow of peak alpha `peak` under a body whose
/// centre is at `(cx, cy)` of the pixmap. `outside` says how far a point (relative to that
/// centre) is outside the body; zero or less is inside.
fn paint_shadow(
    pm: &mut Pixmap,
    (cx, cy): (f32, f32),
    spread: f32,
    colour: Rgba,
    peak: f32,
    outside: impl Fn(f32, f32) -> f32,
) {
    let w = pm.width() as usize;
    let peak = peak.clamp(0.0, 1.0) * 255.0;
    let rgb = [colour.r, colour.g, colour.b].map(f32::from);
    for (y, row) in pm.data_mut().chunks_exact_mut(w * 4).enumerate() {
        let dy = y as f32 + 0.5 - cy;
        for (x, px) in row.chunks_exact_mut(4).enumerate() {
            let dx = x as f32 + 0.5 - cx;
            let e = outside(dx, dy);
            if e >= spread {
                continue;
            }
            let a = peak * shadow_profile(e, spread);
            let t = (f32::from(BAYER4[y & 3][x & 3]) + 0.5) / 16.0;
            let a8 = (a + t).floor().clamp(0.0, 255.0);
            if a8 <= 0.0 {
                continue;
            }
            let k = a8 / 255.0;
            px[0] = (rgb[0] * k).round() as u8;
            px[1] = (rgb[1] * k).round() as u8;
            px[2] = (rgb[2] * k).round() as u8;
            px[3] = a8 as u8;
        }
    }
}

/// How far the point `(x, y)` is outside the half ring between `r_in` and `r_out` whose middle
/// points along the unit vector `m`.
fn outside_half_ring((x, y): (f32, f32), m: (f32, f32), r_in: f32, r_out: f32) -> f32 {
    let along = x * m.0 + y * m.1;
    let across = (y * m.0 - x * m.1).abs();
    if along >= 0.0 {
        let r = x.hypot(y);
        (r_in - r).max(r - r_out)
    } else {
        // nearest to one of the two straight ends
        along.hypot((r_in - across).max(across - r_out).max(0.0))
    }
}

/// Strength of the names and marks of a wheel that stays readable behind a semicircle.
const QUIET: f32 = 0.4;

/// The view of a parent wheel behind a semicircle: the same content under its own cache
/// identity, built pale by [`build_quiet_layers`].
pub fn quiet_view(menu: &MenuView) -> MenuView {
    let mut m = menu.clone();
    m.slot_rev ^= 0x7175_6965 << 32;
    m
}

/// The view of a parent wheel kept as trail: no labels, icons or quick keys, so the nested
/// wheel in front stays readable. Its cache identity differs from the full view.
pub fn trail_view(menu: &MenuView) -> MenuView {
    let mut m = menu.clone();
    for s in &mut m.slots {
        s.label.clear();
        s.icon = None;
    }
    // another wheel identity (high half), the same look revision (low half)
    m.slot_rev ^= 0x7472_6169 << 32;
    m
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Normal,
    Hot,
}

fn dim_factor(k: DimKind) -> f32 {
    match k {
        DimKind::Disabled | DimKind::Failed => 0.55,
        DimKind::Pending => 0.62,
    }
}

struct Ctx<'a> {
    theme: &'a Theme,
    s: f32,
    fonts: &'a Fonts,
    /// The cells are those of a semicircle.
    band: bool,
    /// A wheel behind a semicircle: resting cells are pale, the hot look is lit but not lifted.
    quiet: bool,
}

struct SlotContent {
    icon: Option<Pixmap>,
    label: Option<String>,
    colour: Option<Rgba>,
}

struct LayerBox {
    origin: (i32, i32),
    size: (u32, u32),
}

fn draw_slot(
    ctx: &Ctx<'_>,
    g: &SlotGeom,
    slot: &SlotView,
    content: &SlotContent,
    dim: Option<DimKind>,
    look: Look,
    lb: &LayerBox,
) -> Pixmap {
    let Ctx {
        theme: t,
        s,
        fonts,
        band,
        quiet,
    } = ctx;
    let (s, band, quiet) = (*s, *band, *quiet);
    let (origin, size) = (lb.origin, lb.size);
    let mut pm = Pixmap::new(size.0, size.1).expect("layer size is non-zero");
    let ts = Transform::from_translate(-(origin.0 as f32), -(origin.1 as f32));
    let hot = look == Look::Hot;
    let strength = if quiet && !hot { QUIET } else { 1.0 };
    let r_out = g.r_out * s;
    let r_in = g.r_in * s;
    let gap = t.gap * s;
    let Some((path, rule)) = sector_path(g.a0, g.a1, r_in, r_out, gap) else {
        return pm;
    };

    // The lifted cell: a short soft shadow under it, baked here so lifting is only a move. The
    // resting wheel has one shadow for the whole ring (in the ring layer), not one per sector.
    if hot && dim.is_none() && !quiet {
        let shift = Transform::from_translate(-(origin.0 as f32), -(origin.1 as f32) + 3.0 * s);
        for k in 1..=2 {
            let w = 2.0 * 2.0 * s * k as f32;
            pm.stroke_path(
                &path,
                &paint(t.shadow.with_alpha_f(t.shadow_alpha * 0.28)),
                &Stroke {
                    width: w,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                },
                shift,
                None,
            );
        }
    }

    // Flat fills only, no gradients.
    let fill = if hot {
        t.bg_active
    } else if dim == Some(DimKind::Failed) {
        t.dead
    } else {
        t.bg.with_alpha_f(t.fill_alpha)
    };
    pm.fill_path(&path, &paint(fill), rule, ts, None);
    if t.border_width > 0.0 {
        // A faint line on the outer edge only.
        let (a0, a1) = (g.a0 + 0.6, g.a1 - 0.6);
        let mut pb = PathBuilder::new();
        let st = pt(r_out, a0);
        pb.move_to(st.0, st.1);
        arc_to(&mut pb, r_out, a0, a1.max(a0 + 0.1));
        if let Some(p) = pb.finish() {
            pm.stroke_path(
                &p,
                &paint(Rgba::new(255, 255, 255, 33)),
                &Stroke {
                    width: t.border_width * s,
                    ..Stroke::default()
                },
                ts,
                None,
            );
        }
    }

    // Content: icon and/or label at the middle of the sector.
    let mid = g.mid();
    let r_n = g.r_out * s;
    let r_c = f32::midpoint(r_in, r_n);
    let (cx, cy) = pt(r_c, mid);
    let dimf = dim.map_or(1.0, dim_factor);
    let base_col = content.colour.unwrap_or(t.fg);
    let col = if hot {
        base_col
    } else {
        base_col.with_alpha_f(0.8)
    }
    .with_alpha_f(dimf * strength);
    let px = t.label_font_size * s;
    let span = (g.a1 - g.a0).min(180.0);
    let chord = 2.0 * r_c * (span.to_radians() / 2.0).sin() - gap - 8.0 * s;
    let avail = (r_n - r_in) - 10.0 * s;
    // A label is horizontal: in a top or bottom sector it runs across the sector (chord), in a
    // side sector along it (ring depth). Width of a horizontal line through the centre of a
    // depth x chord box turned by `mid`.
    let (sin, cos) = (mid.to_radians().sin().abs(), mid.to_radians().cos().abs());
    let across = |len: f32, part: f32| if part > 1e-3 { len / part } else { f32::INFINITY };
    // Keep clear of the hub dot at the inner edge and of the outer arc; a semicircle has no hub.
    let room = if band { 12.0 } else { 24.0 };
    let max_w = across((r_n - r_in) - room * s, sin)
        .min(across(chord, cos))
        .clamp(24.0 * s, 130.0 * s);
    let line_h = px * 1.15;
    let label = (t.label_mode == LabelMode::Always)
        .then_some(content.label.as_deref())
        .flatten()
        .filter(|l| !l.is_empty());
    let icon_h = content.icon.as_ref().map_or(0.0, |i| i.height() as f32);
    let (show_icon, show_label) = match (content.icon.is_some(), label.is_some()) {
        (true, true) if icon_h + 3.0 * s + line_h > avail => (true, false),
        (i, l) => (i, l),
    };
    let total = match (show_icon, show_label) {
        (true, true) => icon_h + 3.0 * s + line_h,
        (true, false) => icon_h,
        (false, true) => line_h,
        _ => 0.0,
    };
    let mut y = cy - total / 2.0;
    let (ox, oy) = (origin.0 as f32, origin.1 as f32);
    if show_icon && let Some(ic) = &content.icon {
        let mut ic = ic.clone();
        if t.icon_style == IconStyle::Mono {
            icons::tint(&mut ic, col);
        } else if dimf * strength < 1.0 {
            icons::fade(&mut ic, dimf * strength);
        }
        let x = (cx - ic.width() as f32 / 2.0 - ox).round() as i32;
        let yy = (y - oy).round() as i32;
        pm.draw_pixmap(
            x,
            yy,
            ic.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        y += icon_h + 3.0 * s;
    }
    if show_label && let Some(l) = label {
        let text = fonts.ellipsize(l, px, hot, max_w);
        fonts.draw_centred(&mut pm, &text, cx - ox, y + line_h / 2.0 - oy, px, hot, col);
    }
    // Markers on the outer rim.
    let rim = r_out;
    let a = mid.to_radians();
    let tang = (a.cos(), a.sin());
    if slot.has_children && dim.is_none() {
        let (tip, base) = (pt(rim - 7.0 * s, mid), pt(rim - 11.5 * s, mid));
        let half = 3.8 * s;
        let mut pb = PathBuilder::new();
        pb.move_to(base.0 + tang.0 * half, base.1 + tang.1 * half);
        pb.line_to(tip.0, tip.1);
        pb.line_to(base.0 - tang.0 * half, base.1 - tang.1 * half);
        if let Some(p) = pb.finish() {
            pm.stroke_path(
                &p,
                &paint(t.fg_dim.with_alpha_f(strength)),
                &Stroke {
                    width: 1.5 * s,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                },
                ts,
                None,
            );
        }
    }
    match dim {
        Some(DimKind::Pending) => {
            let half = ((g.a1 - g.a0) * 0.3).min(40.0);
            let mut pb = PathBuilder::new();
            let st = pt(rim - 5.0 * s, mid - half);
            pb.move_to(st.0, st.1);
            arc_to(&mut pb, rim - 5.0 * s, mid - half, mid + half);
            if let Some(p) = pb.finish() {
                pm.stroke_path(
                    &p,
                    &paint(t.fg_dim.with_alpha_f(0.8 * strength)),
                    &Stroke {
                        width: 1.6 * s,
                        dash: StrokeDash::new(vec![4.0 * s, 4.0 * s], 0.0),
                        ..Stroke::default()
                    },
                    ts,
                    None,
                );
            }
        }
        Some(DimKind::Failed) => {
            let (x, y) = pt(rim - 7.0 * s, mid);
            if let Some(p) = PathBuilder::from_circle(x, y, 2.6 * s) {
                let c = t.danger.with_alpha_f(strength);
                pm.fill_path(&p, &paint(c), FillRule::Winding, ts, None);
            }
        }
        _ => {}
    }
    pm
}

fn bounds_of(path: &Path, pad: f32) -> IRect {
    let b = path.bounds();
    IRect::new(
        (b.left() - pad).floor() as i32,
        (b.top() - pad).floor() as i32,
        (b.right() + pad).ceil() as i32,
        (b.bottom() + pad).ceil() as i32,
    )
}

fn centred_pixmap(side: i32) -> Pixmap {
    Pixmap::new(side as u32 * 2, side as u32 * 2).expect("layer size is non-zero")
}

/// One soft drop shadow under the whole wheel: a smooth radial falloff (cosine bell on the
/// distance from the body edge), dithered so 8-bit alpha shows no rings. Then an opaque dark
/// base under every sector, so the gaps between sectors and the band between hub and sectors
/// read as thin dark lines on any background.
fn disc_base(theme: &Theme, geom: &Geom, s: f32) -> Layer {
    let ring_r = ring_radius(geom, theme.lift_px) * s;
    let spread = theme.shadow_radius * 2.0 * s;
    let down = 8.0 * s;
    let rr = (ring_r + spread + down + 3.0 * s).ceil() as i32;
    let mut pm = centred_pixmap(rr);
    if theme.shadow_alpha > 0.0 {
        let body_r = (body_radius(geom) * s).max(1.0);
        let at = (rr as f32, rr as f32 + down);
        paint_shadow(&mut pm, at, spread, theme.shadow, theme.shadow_alpha * 0.7, |x, y| {
            (x * x + y * y).sqrt() - body_r
        });
    }
    let base = theme.hub.with_alpha_f(theme.fill_alpha);
    for g in &geom.slots {
        // a hair wider than the sector so neighbours overlap and no anti-aliased seam shows
        let r_in = (1.0 * s).max(1.0);
        if let Some((p, rule)) = sector_path(g.a0 - 0.4, g.a1 + 0.4, r_in, g.r_out * s, 0.0) {
            pm.fill_path(
                &p,
                &paint(base),
                rule,
                Transform::from_translate(rr as f32, rr as f32),
                None,
            );
        }
    }
    Layer::from_pixmap(&pm, -rr, -rr)
}

/// Shadow and dark base of a semicircle, only as large as its shape. The base also fills the
/// line towards the wheel behind it, so nothing shines through there.
fn band_base(theme: &Theme, geom: &Geom, s: f32) -> Layer {
    let (Some(first), Some(last)) = (geom.slots.first(), geom.slots.last()) else {
        return Layer::new(0, 0, 0, 0, Vec::new());
    };
    let (lo, hi) = (first.a0, last.a1);
    let r_in = (geom.inner - BAND_APART - 1.0).max(1.0) * s;
    let r_out = body_radius(geom) * s;
    let spread = theme.shadow_radius * 2.0 * s;
    let down = 8.0 * s;
    let Some((shape, _)) = sector_path(lo, hi, r_in, r_out, 0.0) else {
        return Layer::new(0, 0, 0, 0, Vec::new());
    };
    let b = bounds_of(&shape, spread + down + 3.0 * s);
    let mut pm = Pixmap::new((b.x1 - b.x0) as u32, (b.y1 - b.y0) as u32)
        .expect("layer size is non-zero");
    let (cx, cy) = (-b.x0 as f32, -b.y0 as f32);
    if theme.shadow_alpha > 0.0 {
        let middle = pt(1.0, f32::midpoint(lo, hi));
        paint_shadow(
            &mut pm,
            (cx, cy + down),
            spread,
            theme.shadow,
            theme.shadow_alpha * 0.7,
            |x, y| outside_half_ring((x, y), middle, r_in, r_out),
        );
    }
    let base = paint(theme.hub.with_alpha_f(theme.fill_alpha));
    let n = geom.slots.len();
    for (i, g) in geom.slots.iter().enumerate() {
        // as on the wheel, but the two ends of the semicircle stay straight
        let a0 = if i == 0 { g.a0 } else { g.a0 - 0.4 };
        let a1 = if i + 1 == n { g.a1 } else { g.a1 + 0.4 };
        if let Some((p, rule)) = sector_path(a0, a1, r_in, g.r_out * s, 0.0) {
            pm.fill_path(&p, &base, rule, Transform::from_translate(cx, cy), None);
        }
    }
    Layer::from_pixmap(&pm, b.x0, b.y0)
}

/// Builds every layer of a menu at `scale`.
pub fn build_layers(
    menu: &MenuView,
    scale: f32,
    fonts: &Fonts,
    icon_src: &dyn IconSource,
) -> WheelLayers {
    build(menu, scale, fonts, icon_src, false)
}

/// The layers of a wheel that stays readable behind a semicircle, see [`quiet_view`].
pub fn build_quiet_layers(
    menu: &MenuView,
    scale: f32,
    fonts: &Fonts,
    icon_src: &dyn IconSource,
) -> WheelLayers {
    build(menu, scale, fonts, icon_src, true)
}

fn build(
    menu: &MenuView,
    scale: f32,
    fonts: &Fonts,
    icon_src: &dyn IconSource,
    quiet: bool,
) -> WheelLayers {
    let theme = Theme::resolve(&menu.theme);
    let geom = geometry(menu, &theme);
    let s = scale;
    let ctx = Ctx {
        theme: &theme,
        s,
        fonts,
        band: menu.band,
        quiet,
    };
    let icon_px = (theme.icon_size * s).round().max(1.0) as u32;
    let pad = (theme.shadow_radius + theme.border_width + 3.0) * s + 3.0;
    let mut slots = Vec::with_capacity(menu.slots.len());
    let mut bytes = 0;
    let mut extent = 0;
    for (sv, g) in menu.slots.iter().zip(&geom.slots) {
        let content = SlotContent {
            icon: sv
                .icon
                .as_deref()
                .and_then(|k| icon_src.load(k))
                .and_then(|b| icons::rasterize(&b, icon_px)),
            label: Some(sv.label.clone()),
            colour: sv.color.as_deref().and_then(Rgba::parse),
        };
        let dim = sv.dim.as_ref().or(menu.dim.as_ref()).map(|d| d.kind);
        let hot_path = sector_path(
            g.a0,
            g.a1,
            g.r_in * s,
            g.r_out * s + (theme.lift_px + ACCENT_ROOM) * s,
            theme.gap * s,
        )
        .map(|p| p.0);
        let b = hot_path
            .as_ref()
            .map_or(IRect::new(0, 0, 1, 1), |p| bounds_of(p, pad));
        let lb = LayerBox {
            origin: (b.x0, b.y0),
            size: ((b.x1 - b.x0) as u32, (b.y1 - b.y0) as u32),
        };
        let normal = draw_slot(&ctx, g, sv, &content, dim, Look::Normal, &lb);
        let hot = draw_slot(&ctx, g, sv, &content, dim, Look::Hot, &lb);
        let (normal, hot) = (
            Layer::from_pixmap(&normal, b.x0, b.y0),
            Layer::from_pixmap(&hot, b.x0, b.y0),
        );
        bytes += normal.bytes() + hot.bytes();
        extent = extent.max(b.x0.abs()).max(b.x1).max(b.y0.abs()).max(b.y1);
        let m = g.mid().to_radians();
        slots.push(SlotLayers {
            normal,
            hot,
            flash: OnceLock::new(),
            bounds: b,
            dir: (m.sin(), -m.cos()),
            pivot: pt(f32::midpoint(g.r_in, g.r_out) * s, g.mid()),
        });
    }

    let ring = if menu.band {
        band_base(&theme, &geom, s)
    } else {
        disc_base(&theme, &geom, s)
    };
    bytes += ring.bytes();
    let r = ring.rect();
    extent = extent.max(-r.x0).max(-r.y0).max(r.x1).max(r.y1);

    // A semicircle has no hub: the one of the wheel behind it stays in view.
    let hub = if menu.band {
        Layer::new(0, 0, 0, 0, Vec::new())
    } else {
        let hr = (theme.centre_radius * s + 3.0 * s).ceil() as i32;
        let mut pm = centred_pixmap(hr);
        let tr = Transform::from_translate(hr as f32, hr as f32);
        if let Some(p) = disc(theme.centre_radius * s) {
            pm.fill_path(&p, &paint(theme.hub), FillRule::Winding, tr, None);
        }
        Layer::from_pixmap(&pm, -hr, -hr)
    };
    bytes += hub.bytes();

    let dr = (6.5 * s).ceil() as i32 + 2;
    let mut pm = centred_pixmap(dr);
    let tr = Transform::from_translate(dr as f32, dr as f32);
    if let Some(p) = disc(4.5 * s) {
        pm.fill_path(
            &p,
            &paint(Rgba::new(0, 0, 0, 150)),
            FillRule::Winding,
            tr,
            None,
        );
    }
    if let Some(p) = disc(3.4 * s) {
        pm.fill_path(&p, &paint(theme.fg), FillRule::Winding, tr, None);
    }
    let dot = Layer::from_pixmap(&pm, -dr, -dr);
    bytes += dot.bytes();

    WheelLayers {
        theme,
        geom,
        scale,
        ring,
        slots,
        hub,
        dot,
        extent,
        bytes,
    }
}

impl WheelLayers {
    /// A white copy of the cell, built on first use: the flash lightens the chosen cell with it.
    pub fn flash_layer(&self, i: usize) -> &Layer {
        let sl = &self.slots[i];
        sl.flash.get_or_init(|| {
            let g = &self.geom.slots[i];
            let s = self.scale;
            let b = sl.bounds;
            let mut pm = Pixmap::new((b.x1 - b.x0) as u32, (b.y1 - b.y0) as u32).expect("size");
            if let Some((p, rule)) = sector_path(
                g.a0,
                g.a1,
                g.r_in * s,
                g.r_out * s,
                self.theme.gap * s,
            ) {
                pm.fill_path(
                    &p,
                    &paint(Rgba::rgb(255, 255, 255)),
                    rule,
                    Transform::from_translate(-(b.x0 as f32), -(b.y0 as f32)),
                    None,
                );
            }
            Layer::from_pixmap(&pm, b.x0, b.y0)
        })
    }
}

// ---------------------------------------------------------------- blit

#[inline]
fn mul_lanes(x: u32, a: u32) -> u32 {
    let rb = (x & 0x00FF_00FF) * a + 0x0080_0080;
    let rb = ((rb + ((rb >> 8) & 0x00FF_00FF)) >> 8) & 0x00FF_00FF;
    let ag = ((x >> 8) & 0x00FF_00FF) * a + 0x0080_0080;
    let ag = (ag + ((ag >> 8) & 0x00FF_00FF)) & 0xFF00_FF00;
    rb | ag
}

#[inline]
fn add_sat(a: u32, b: u32) -> u32 {
    let rb = (a & 0x00FF_00FF) + (b & 0x00FF_00FF);
    let ag = ((a >> 8) & 0x00FF_00FF) + ((b >> 8) & 0x00FF_00FF);
    let rb = (rb | (((rb >> 8) & 0x0001_0001) * 0xFF)) & 0x00FF_00FF;
    let ag = (ag | (((ag >> 8) & 0x0001_0001) * 0xFF)) & 0x00FF_00FF;
    rb | (ag << 8)
}

/// Source-over of `layer` (opacity `op`) placed at `(ox, oy)` into the buffer, only inside `clip`.
/// With `onto_clear` the destination is known to be zero there, so pixels are copied.
fn blit_mode(
    dst: &mut PixelBuffer<'_>,
    layer: &Layer,
    ox: i32,
    oy: i32,
    op: u8,
    clip: IRect,
    onto_clear: bool,
) {
    if op == 0 {
        return;
    }
    let bufr = IRect::new(0, 0, dst.width as i32, dst.height as i32);
    let r = layer
        .rect()
        .translate(ox, oy)
        .intersect(clip)
        .intersect(bufr);
    if r.is_empty() {
        return;
    }
    let (lx, ly) = (layer.x + ox, layer.y + oy);
    let opq = u32::from(op);
    for y in r.y0..r.y1 {
        let row = (y - ly) as usize;
        let (sa, sb) = layer.spans[row];
        let x0 = r.x0.max(lx + sa as i32);
        let x1 = r.x1.min(lx + sb as i32);
        if x1 <= x0 {
            continue;
        }
        let n = (x1 - x0) as usize;
        let sx0 = (x0 - lx) as usize;
        let src = layer.row_pixels(row, sx0 as u32, n);
        let drow = &mut dst.data[y as usize * dst.stride + x0 as usize * 4..][..n * 4];
        if onto_clear && op == 255 {
            for (d, &s) in drow.chunks_exact_mut(4).zip(src) {
                d.copy_from_slice(&s.to_le_bytes());
            }
            continue;
        }
        for (d, &s) in drow.chunks_exact_mut(4).zip(src) {
            if s == 0 {
                continue;
            }
            let s = if op == 255 { s } else { mul_lanes(s, opq) };
            let sa = s >> 24;
            if sa == 255 {
                d.copy_from_slice(&s.to_le_bytes());
            } else if sa != 0 {
                let dv = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
                let out = add_sat(s, mul_lanes(dv, 255 - sa));
                d.copy_from_slice(&out.to_le_bytes());
            }
        }
    }
}

fn blit(dst: &mut PixelBuffer<'_>, layer: &Layer, ox: i32, oy: i32, op: u8, clip: IRect) {
    blit_mode(dst, layer, ox, oy, op, clip, false);
}

fn clear(dst: &mut PixelBuffer<'_>, r: IRect) {
    let r = r.intersect(IRect::new(0, 0, dst.width as i32, dst.height as i32));
    if r.is_empty() {
        return;
    }
    for y in r.y0..r.y1 {
        dst.data[y as usize * dst.stride + r.x0 as usize * 4..][..(r.x1 - r.x0) as usize * 4]
            .fill(0);
    }
}

// ---------------------------------------------------------------- frame

/// Quantised visual state of one slot; two equal values draw identical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotVis {
    pub alpha: u8,
    /// Lift amount.
    pub hot: u8,
    pub flash: u8,
    /// 0 = no accent line, 1 = growing line (length in `grow`), 2 = the chosen cell's line.
    pub accent: u8,
    pub grow: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Vis {
    pub slots: Vec<SlotVis>,
    pub hub: u8,
    /// Dot offset from the wheel centre and its alpha; `None` = hidden.
    pub dot: Option<(i32, i32, u8)>,
    /// A slot drawn in its hot look where it rests: the opened folder behind a semicircle.
    pub lit: Option<usize>,
}

fn q8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Turns animation values into quantised pixel-level state.
pub fn visual(layers: &WheelLayers, anim: &AnimFrame, dot: Option<(f32, f32)>) -> Vis {
    let slots = layers
        .slots
        .iter()
        .zip(&anim.slots)
        .map(|(_, a): (&SlotLayers, &SlotAnim)| {
            let (accent, grow) = match a.accent {
                Accent::None => (0, 0),
                Accent::Grow(p) => (1, q8(p)),
                Accent::Fire => (2, 255),
            };
            SlotVis {
                alpha: q8(a.alpha),
                hot: q8(a.hot),
                flash: q8(a.flash),
                accent,
                grow,
            }
        })
        .collect();
    let hub = q8(anim.hub_alpha);
    Vis {
        slots,
        hub,
        dot: dot.map(|(x, y)| (x.round() as i32, y.round() as i32, hub)),
        lit: None,
    }
}

fn slot_rect(l: &SlotLayers, v: SlotVis) -> IRect {
    if v.alpha == 0 { IRect::default() } else { l.bounds }
}

fn dot_rect(layers: &WheelLayers, d: (i32, i32, u8)) -> IRect {
    if d.2 == 0 {
        IRect::default()
    } else {
        layers.dot.rect().translate(d.0, d.1)
    }
}

fn hub_rect(layers: &WheelLayers, a: u8) -> IRect {
    if a == 0 {
        IRect::default()
    } else {
        layers.hub.rect()
    }
}

/// What changed between two visual states, relative to the wheel centre.
pub fn diff_rect(layers: &WheelLayers, old: &Vis, new: &Vis) -> IRect {
    let mut r = IRect::default();
    for ((l, a), b) in layers.slots.iter().zip(&old.slots).zip(&new.slots) {
        if a != b {
            r = r.union(slot_rect(l, *a)).union(slot_rect(l, *b));
        }
    }
    if old.hub != new.hub {
        r = r
            .union(hub_rect(layers, old.hub))
            .union(hub_rect(layers, new.hub));
    }
    if old.lit != new.lit {
        for i in [old.lit, new.lit].into_iter().flatten() {
            if let Some(l) = layers.slots.get(i) {
                r = r.union(l.bounds);
            }
        }
    }
    if old.dot != new.dot {
        for d in [old.dot, new.dot].into_iter().flatten() {
            r = r.union(dot_rect(layers, d));
        }
    }
    r
}

/// Bilinear mix of four premultiplied pixels `[00, 10, 01, 11]`; `fx`, `fy` in `0..=256`.
#[inline]
fn bilerp(p: [u32; 4], fx: u32, fy: u32) -> u32 {
    const M: u32 = 0x00FF_00FF;
    let w00 = ((256 - fx) * (256 - fy)) >> 8;
    let w10 = (fx * (256 - fy)) >> 8;
    let w01 = ((256 - fx) * fy) >> 8;
    let w11 = 256 - w00 - w10 - w01;
    let w = [w00, w10, w01, w11];
    let lane = |sh: u32| {
        let mut sum = 0;
        for k in 0..4 {
            sum += ((p[k] >> sh) & M) * w[k];
        }
        (sum >> 8) & M
    };
    lane(0) | (lane(8) << 8)
}

/// Where the lifted cell goes: the bitmap is moved `lift_px` outward and grown about the cell's
/// middle. Returns the move in physical pixels and the scale.
pub fn lift_transform(layers: &WheelLayers, slot: usize, hot: f32) -> ((f32, f32), f32) {
    let l = &layers.slots[slot];
    let d = layers.theme.lift_px * layers.scale * hot.clamp(0.0, 1.0);
    ((l.dir.0 * d, l.dir.1 * d), lift_scale(hot))
}

/// Source-over of `layer` moved by `shift` and scaled by `sc` about `pivot` (both relative to the
/// wheel centre `centre` in the buffer), bilinear, opacity `op`, only inside `clip` (buffer pixels).
fn blit_xf(
    dst: &mut PixelBuffer<'_>,
    layer: &Layer,
    centre: (i32, i32),
    pivot: (f32, f32),
    sc: f32,
    shift: (f32, f32),
    op: u8,
    clip: IRect,
) {
    if op == 0 || sc <= 0.0 {
        return;
    }
    let map = |x: f32, p: f32, sh: f32| p + (x - p) * sc + sh;
    let r = layer.rect();
    let bx0 = map(r.x0 as f32, pivot.0, shift.0).floor() as i32 - 1;
    let bx1 = map(r.x1 as f32, pivot.0, shift.0).ceil() as i32 + 1;
    let by0 = map(r.y0 as f32, pivot.1, shift.1).floor() as i32 - 1;
    let by1 = map(r.y1 as f32, pivot.1, shift.1).ceil() as i32 + 1;
    let area = IRect::new(bx0 + centre.0, by0 + centre.1, bx1 + centre.0, by1 + centre.1)
        .intersect(clip)
        .intersect(IRect::new(0, 0, dst.width as i32, dst.height as i32));
    if area.is_empty() {
        return;
    }
    let opq = u32::from(op);
    let inv = 1.0 / sc;
    for y in area.y0..area.y1 {
        let v = pivot.1 + ((y - centre.1) as f32 + 0.5 - shift.1 - pivot.1) * inv - layer.y as f32 - 0.5;
        let (vy, fy) = (v.floor(), v - v.floor());
        let (vy, fy) = (vy as i32, (fy * 256.0) as u32);
        for x in area.x0..area.x1 {
            let u = pivot.0 + ((x - centre.0) as f32 + 0.5 - shift.0 - pivot.0) * inv - layer.x as f32 - 0.5;
            let (ux, fx) = (u.floor(), u - u.floor());
            let (ux, fx) = (ux as i32, (fx * 256.0) as u32);
            let (p00, p10) = (layer.get(ux, vy), layer.get(ux + 1, vy));
            let (p01, p11) = (layer.get(ux, vy + 1), layer.get(ux + 1, vy + 1));
            if p00 | p10 | p01 | p11 == 0 {
                continue;
            }
            let src = bilerp([p00, p10, p01, p11], fx, fy);
            let src = if op == 255 { src } else { mul_lanes(src, opq) };
            let sa = src >> 24;
            if sa == 0 {
                continue;
            }
            let d = &mut dst.data[y as usize * dst.stride + x as usize * 4..][..4];
            if sa == 255 {
                d.copy_from_slice(&src.to_le_bytes());
            } else {
                let dv = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
                d.copy_from_slice(&add_sat(src, mul_lanes(dv, 255 - sa)).to_le_bytes());
            }
        }
    }
}

/// The growing accent line of slot `i`: an even arc along the outer edge of the lifted cell,
/// radius `r_out + 4`, round caps. It grows from the middle of the cell: 20 % of its length at
/// `grow = 0`, all of it at 1. Returns the line as a layer already moved with the cell.
fn accent_layer(layers: &WheelLayers, i: usize, accent: u8, grow: f32, hot: f32) -> Option<Layer> {
    let (g, l, t, s) = (&layers.geom.slots[i], &layers.slots[i], &layers.theme, layers.scale);
    let fire = accent == 2;
    let r_out = g.r_out;
    let mid_r = f32::midpoint(g.r_in, g.r_out);
    let half_full = (g.a1 - g.a0) / 2.0 - 0.8 * 140.0 / mid_r - 5.0 * 140.0 / r_out;
    let half = accent_half_angle(half_full, if fire { 1.0 } else { grow });
    if half <= 0.0 {
        return None;
    }
    let r = (r_out + 4.0) * s;
    let mid = g.mid();
    let mut pb = PathBuilder::new();
    let st = pt(r, mid - half);
    pb.move_to(st.0, st.1);
    arc_to(&mut pb, r, mid - half, mid + half);
    let path = pb.finish()?;
    let (shift, sc) = lift_transform(layers, i, hot);
    let ts = Transform::from_translate(shift.0, shift.1)
        .pre_translate(l.pivot.0, l.pivot.1)
        .pre_scale(sc, sc)
        .pre_translate(-l.pivot.0, -l.pivot.1);
    let width = if fire { 4.0 } else { 2.5 } * s;
    let b = path.clone().transform(ts)?.bounds();
    let pad = width + 2.0;
    let rect = IRect::new(
        (b.left() - pad).floor() as i32,
        (b.top() - pad).floor() as i32,
        (b.right() + pad).ceil() as i32,
        (b.bottom() + pad).ceil() as i32,
    );
    let mut pm = Pixmap::new((rect.x1 - rect.x0) as u32, (rect.y1 - rect.y0) as u32)?;
    let colour = if fire { t.accent.brighter() } else { t.accent };
    pm.stroke_path(
        &path,
        &paint(colour),
        &Stroke {
            width,
            line_cap: LineCap::Round,
            ..Stroke::default()
        },
        ts.post_translate(-(rect.x0 as f32), -(rect.y0 as f32)),
        None,
    );
    Some(Layer::from_pixmap(&pm, rect.x0, rect.y0))
}

/// Half-length in degrees of the accent line at pointer progress `p`: 20 % of `full` at 0.
pub fn accent_half_angle(full: f32, p: f32) -> f32 {
    full * (0.2 + 0.8 * p.clamp(0.0, 1.0))
}

/// Draws everything that touches `clip` (centre-relative) into the buffer.
fn compose(
    dst: &mut PixelBuffer<'_>,
    layers: &WheelLayers,
    vis: &Vis,
    centre: (i32, i32),
    clip: IRect,
    player: Option<&PlayerLayer>,
) {
    let (cx, cy) = centre;
    let clip_abs = clip.translate(cx, cy);
    clear(dst, clip_abs);
    blit_mode(dst, &layers.ring, cx, cy, 255, clip_abs, true);
    let touches = |l: &SlotLayers, v: &SlotVis| {
        v.alpha != 0 && !slot_rect(l, *v).translate(cx, cy).intersect(clip_abs).is_empty()
    };
    // resting cells first, lifted ones on top of their neighbours
    for (i, (l, v)) in layers.slots.iter().zip(&vis.slots).enumerate() {
        if v.hot == 0 && touches(l, v) {
            let look = if vis.lit == Some(i) { &l.hot } else { &l.normal };
            blit(dst, look, cx, cy, v.alpha, clip_abs);
        }
    }
    for (i, (l, v)) in layers.slots.iter().zip(&vis.slots).enumerate() {
        if v.hot == 0 {
            if v.flash > 0 && touches(l, v) {
                blit(dst, layers.flash_layer(i), cx, cy, flash_op(*v), clip_abs);
            }
            continue;
        }
        if !touches(l, v) {
            continue;
        }
        let h = f32::from(v.hot) / 255.0;
        let (shift, sc) = lift_transform(layers, i, h);
        blit_xf(dst, &l.hot, centre, l.pivot, sc, shift, v.alpha, clip_abs);
        if v.flash > 0 {
            blit_xf(dst, layers.flash_layer(i), centre, l.pivot, sc, shift, flash_op(*v), clip_abs);
        }
    }
    for (i, (l, v)) in layers.slots.iter().zip(&vis.slots).enumerate() {
        if v.accent == 0 || !touches(l, v) {
            continue;
        }
        let h = f32::from(v.hot) / 255.0;
        if let Some(a) = accent_layer(layers, i, v.accent, f32::from(v.grow) / 255.0, h) {
            blit(dst, &a, cx, cy, v.alpha, clip_abs);
        }
    }
    blit(dst, &layers.hub, cx, cy, vis.hub, clip_abs);
    if let Some(p) = player {
        p.paint(dst, centre, clip_abs);
    }
    if let Some(d) = vis.dot {
        let dot = player.and_then(PlayerLayer::dot).unwrap_or(&layers.dot);
        blit(dst, dot, cx + d.0, cy + d.1, d.2, clip_abs);
    }
}

/// Opacity of the flash copy of a cell: a light lift of its fill, never a colour change.
fn flash_op(v: SlotVis) -> u8 {
    (u32::from(v.alpha) * u32::from(v.flash) * 20 / (255 * 255)) as u8
}

/// Draws `snap` (a copy of the finished wheel) into `dst` scaled by `sc` about `centre`, bilinear,
/// inside the square of half-size `half` around the centre. The rest of the square is cleared.
pub fn scale_snapshot(
    dst: &mut PixelBuffer<'_>,
    snap: &[u8],
    centre: (i32, i32),
    sc: f32,
    half: i32,
) -> IRect {
    let square = IRect::new(centre.0 - half, centre.1 - half, centre.0 + half, centre.1 + half);
    scale_area(dst, snap, centre, sc, square)
}

/// The part of the buffer an opening semicircle can cover, relative to the centre: what it was
/// drawn on, plus the same drawn `from` times as large, where the animation starts.
fn band_reach(layers: &WheelLayers, vis: &Vis, from: f32) -> IRect {
    let ring = &layers.ring;
    let full = layers.slots.iter().zip(&vis.slots).fold(
        IRect::new(ring.x, ring.y, ring.x + ring.w as i32, ring.y + ring.h as i32),
        |r, (l, v)| r.union(slot_rect(l, *v)),
    );
    let near = |v: i32| (v as f32 * from).floor() as i32;
    let far = |v: i32| (v as f32 * from).ceil() as i32;
    let small = IRect::new(near(full.x0), near(full.y0), far(full.x1), far(full.y1));
    let both = full.union(small);
    // the bilinear filter reaches one source pixel further
    IRect::new(both.x0 - 2, both.y0 - 2, both.x1 + 2, both.y1 + 2)
}

/// [`scale_snapshot`] for the pixels of `area` only; the rest of the buffer is not touched.
fn scale_area(
    dst: &mut PixelBuffer<'_>,
    snap: &[u8],
    centre: (i32, i32),
    sc: f32,
    area: IRect,
) -> IRect {
    let (w, h) = (dst.width as i32, dst.height as i32);
    let area = area.intersect(IRect::new(0, 0, w, h));
    if area.is_empty() || sc <= 0.0 {
        return area;
    }
    clear(dst, area);
    let inv = 1.0 / sc;
    // per column: first source pixel and the fraction towards the next, 0..=256
    let cols: Vec<(i32, u32)> = (area.x0..area.x1)
        .map(|x| {
            let u = centre.0 as f32 + ((x - centre.0) as f32 + 0.5) * inv - 0.5;
            let f = u.floor();
            (f as i32, ((u - f) * 256.0) as u32)
        })
        .collect();
    let stride = dst.stride;
    let px = |x: i32, y: i32| -> u32 {
        if x < 0 || y < 0 || x >= w || y >= h {
            return 0;
        }
        let o = y as usize * stride + x as usize * 4;
        u32::from_le_bytes([snap[o], snap[o + 1], snap[o + 2], snap[o + 3]])
    };
    let rows = (area.y1 - area.y0) as usize;
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .clamp(1, 6)
        .min(rows.div_ceil(64));
    let per = rows.div_ceil(threads).max(1);
    let body = &mut dst.data[area.y0 as usize * stride..area.y1 as usize * stride];
    let work = |first: usize, chunk: &mut [u8]| {
        for (k, line) in chunk.chunks_mut(stride).enumerate() {
            let y = area.y0 + (first + k) as i32;
            let v = centre.1 as f32 + ((y - centre.1) as f32 + 0.5) * inv - 0.5;
            let (vf, fy) = (v.floor(), ((v - v.floor()) * 256.0) as u32);
            let vy = vf as i32;
            let row = &mut line[..w as usize * 4];
            for (x, &(ux, fx)) in (area.x0..area.x1).zip(&cols) {
                let (p00, p10) = (px(ux, vy), px(ux + 1, vy));
                let (p01, p11) = (px(ux, vy + 1), px(ux + 1, vy + 1));
                if p00 | p10 | p01 | p11 == 0 {
                    continue;
                }
                let o = bilerp([p00, p10, p01, p11], fx, fy);
                row[x as usize * 4..][..4].copy_from_slice(&o.to_le_bytes());
            }
        }
    };
    if threads <= 1 {
        work(0, body);
    } else {
        std::thread::scope(|sc| {
            for (i, chunk) in body.chunks_mut(per * stride).enumerate() {
                let work = &work;
                sc.spawn(move || work(i * per, chunk));
            }
        });
    }
    area
}

// ---------------------------------------------------------------- renderer

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameOutput {
    /// Changed area in buffer pixels; `None` = nothing to commit.
    pub dirty: Option<Rect>,
    /// No animation is running: the caller may stop ticking (pointer moves still redraw).
    pub done_animating: bool,
    /// Whole-surface opacity for `Overlay::commit`: 255 for the active wheel, less for trail.
    pub alpha: u8,
    /// The picture changes by itself: the caller draws again after this many milliseconds.
    pub next_ms: Option<u64>,
}

#[derive(Default)]
struct Level {
    anim: Animator,
    vis: Option<Vis>,
    key: Option<CacheKey>,
    dims: (u32, u32),
    /// The finished wheel, drawn once when the open animation starts; each frame of the open
    /// animation only scales this picture. Empty when no open animation runs.
    snap: Vec<u8>,
    /// The buffer holds a scaled copy of `snap`, not the wheel at rest.
    scaled: bool,
}

/// Opacity of a parent wheel `depth` levels behind the active one (1 = direct parent).
pub fn trail_alpha(depth: usize) -> u8 {
    match depth {
        0 => 255,
        1 => 80,
        2 => 46,
        _ => 28,
    }
}

pub struct WheelRenderer {
    fonts: Arc<Fonts>,
    icons: Box<dyn IconSource>,
    cache: LayerCache,
    levels: Vec<Level>,
    pending_trail: Vec<Arc<MenuView>>,
    /// The wanted trail looks that are the pale ones: [`Self::prepare`] builds them that way.
    quiet: HashSet<CacheKey>,
    reduce_motion: bool,
    flash_ms: u32,
    /// The music player in the centre of the root wheel.
    player: PlayerLayer,
    /// The clock of the player's position, see [`Self::set_time`].
    stamp: Stamp,
}

impl WheelRenderer {
    pub fn new(fonts: Arc<Fonts>, icons: Box<dyn IconSource>) -> Self {
        Self {
            fonts,
            icons,
            cache: LayerCache::new(DEFAULT_CAP_BYTES),
            levels: Vec::new(),
            pending_trail: Vec::new(),
            quiet: HashSet::new(),
            reduce_motion: false,
            flash_ms: 110,
            player: PlayerLayer::default(),
            stamp: Stamp::default(),
        }
    }

    /// The core's time of the next frames: how far the track of the player has got.
    pub fn set_time(&mut self, stamp: Stamp) {
        self.stamp = stamp;
    }

    /// `waker` is called, from another thread, when a cover is ready to be drawn.
    pub fn set_cover_waker(&mut self, waker: Arc<dyn Fn() + Send + Sync>) {
        self.player.covers.set_waker(waker);
    }

    /// Blocks until every cover asked for is decoded (offscreen rendering and tests).
    pub fn wait_covers(&self) {
        self.player.covers.wait();
    }

    pub fn with_cache_cap(mut self, bytes: usize) -> Self {
        self.cache = LayerCache::new(bytes);
        self
    }

    pub fn set_reduce_motion(&mut self, on: bool) {
        self.reduce_motion = on;
    }

    pub fn set_flash_ms(&mut self, ms: u32) {
        self.flash_ms = ms;
    }

    pub fn cache_stats(&self) -> CacheStats {
        self.cache.stats()
    }

    pub fn fonts(&self) -> &Arc<Fonts> {
        &self.fonts
    }

    /// Builds the layers of `menu` ahead of the first frame.
    pub fn prewarm(&mut self, menu: &MenuView) {
        self.prepare(menu);
    }

    /// Trail looks that were wanted but not built yet (the parent was drawn with its labels
    /// meanwhile). The caller builds them with [`Self::prepare`] and draws the frame again.
    pub fn take_pending_trail(&mut self) -> Vec<Arc<MenuView>> {
        std::mem::take(&mut self.pending_trail)
    }

    /// Builds (or fetches) the layers of `menu` ahead of the first frame.
    pub fn prepare(&mut self, menu: &MenuView) -> Arc<WheelLayers> {
        let key = CacheKey::new(&menu.id, menu.scale, menu.theme_rev, menu.slot_rev);
        let (fonts, icons) = (&*self.fonts, &*self.icons);
        let quiet = self.quiet.contains(&key);
        self.cache.get_or_build(&key, || {
            if quiet {
                build_quiet_layers(menu, menu.scale, fonts, icons)
            } else {
                build_layers(menu, menu.scale, fonts, icons)
            }
        })
    }

    /// Half-size of the window the menu needs, physical pixels.
    pub fn extent(menu: &MenuView) -> i32 {
        extent_px(menu, &Theme::resolve(&menu.theme), menu.scale)
    }

    /// Radius of what is drawn (ring, a lifted cell and its accent line, no shadow), physical
    /// pixels: a field below the wheel starts past it.
    pub fn drawn_radius(menu: &MenuView) -> f32 {
        let theme = Theme::resolve(&menu.theme);
        ring_radius(&geometry(menu, &theme), theme.lift_px) * menu.scale
    }

    /// Forgets what was drawn at `level`; the next frame redraws the whole buffer.
    pub fn invalidate(&mut self, level: usize) {
        if let Some(l) = self.levels.get_mut(level) {
            l.vis = None;
        }
    }

    /// Frame of the active wheel (the deepest level).
    pub fn frame(&mut self, view: &View, now_ms: u64, buf: &mut PixelBuffer<'_>) -> FrameOutput {
        self.frame_level(view, view.dynamic.trail.len(), now_ms, buf)
    }

    /// Frame of the wheel at `level`: the active one animates, parents (`level < trail.len()`)
    /// are drawn at rest with their chosen slot hot, and `alpha` says how faded their window is.
    /// Behind a semicircle a parent is not faded: it is pale, its chosen slot is lit, and it
    /// goes away together with the active level.
    pub fn frame_level(
        &mut self,
        view: &View,
        level: usize,
        now_ms: u64,
        buf: &mut PixelBuffer<'_>,
    ) -> FrameOutput {
        let dynv: &DynView = &view.dynamic;
        let active = dynv.trail.len();
        while self.levels.len() <= level.max(active) {
            self.levels.push(Level::default());
        }
        if level == active {
            // What a closed level last drew is kept, so that its own frame clears the buffer.
            for l in &mut self.levels[active + 1..] {
                *l = Level {
                    vis: l.vis.take(),
                    ..Level::default()
                };
            }
        }
        let (menu, chosen) = match level.cmp(&active) {
            std::cmp::Ordering::Less => (
                dynv.trail.get(level).map(|t| t.menu.clone()),
                dynv.trail.get(level).map(|t| t.chosen),
            ),
            std::cmp::Ordering::Equal => (view.menu.clone(), None),
            std::cmp::Ordering::Greater => (None, None),
        };
        let quiet = level < active && view.menu.as_ref().is_some_and(|m| m.band);
        let alpha = trail_alpha(if quiet { 0 } else { active.saturating_sub(level) });
        let full = IRect::new(0, 0, buf.width as i32, buf.height as i32);
        let closed = dynv.mode == ViewMode::Closed;
        let Some(menu) = menu.filter(|_| !closed) else {
            let lvl = &mut self.levels[level];
            lvl.anim.reset();
            let was = lvl.vis.take().is_some();
            if was {
                clear(buf, full);
            }
            if level == 0 {
                self.player.hide();
                self.player.forget_painted();
            }
            return FrameOutput {
                dirty: was.then(|| full.to_api()),
                done_animating: true,
                alpha,
                next_ms: None,
            };
        };

        // A parent behind a nested wheel is drawn without labels, one behind a semicircle pale.
        // Its look is built on first need, not ahead (it would double the memory of every menu
        // with submenus); until it exists the parent keeps its normal look.
        let menu = if level < active {
            let tv = Arc::new(if quiet { quiet_view(&menu) } else { trail_view(&menu) });
            let key = CacheKey::new(&tv.id, tv.scale, tv.theme_rev, tv.slot_rev);
            if self.cache.contains(&key) {
                tv
            } else {
                if quiet {
                    self.quiet.insert(key);
                }
                if !self.pending_trail.iter().any(|p| p.slot_rev == tv.slot_rev && p.id == tv.id) {
                    self.pending_trail.push(tv);
                }
                menu
            }
        } else {
            menu
        };
        let layers = self.prepare(&menu);
        let key = CacheKey::new(&menu.id, menu.scale, menu.theme_rev, menu.slot_rev);
        let lvl = &mut self.levels[level];
        let n = menu.slots.len();
        let (anim, dot) = if quiet {
            // It fades for the search and at closing as the active level does; what that one
            // lights or flashes is not taken over.
            if dynv.mode != ViewMode::Closing {
                lvl.anim.settle(n, None, now_ms);
            }
            let calm = DynView {
                hot: None,
                flash: None,
                ..dynv.clone()
            };
            let a = lvl
                .anim
                .update(&calm, n, &layers.theme, self.reduce_motion, now_ms);
            (a, None)
        } else if let Some(chosen) = chosen {
            lvl.anim.settle(n, Some(chosen), now_ms);
            (AnimFrame::rest(n, Some(chosen)), None)
        } else {
            lvl.anim.set_flash_ms(self.flash_ms);
            let a = lvl
                .anim
                .update(dynv, n, &layers.theme, self.reduce_motion, now_ms);
            let show_dot = matches!(dynv.mode, ViewMode::Hold | ViewMode::Sticky);
            let v = dynv.dot - dynv.centre;
            let max = layers.extent as f32 - 4.0;
            let dist = v.len() * layers.scale;
            let k = if dist > max { max / dist } else { 1.0 };
            (
                a,
                show_dot.then(|| (v.dx * layers.scale * k, v.dy * layers.scale * k)),
            )
        };
        let mut vis = visual(&layers, &anim, dot);
        vis.lit = chosen.filter(|_| quiet);
        let centre = (buf.width as i32 / 2, buf.height as i32 / 2);
        let redraw_all = lvl.vis.is_none()
            || lvl.key.as_ref() != Some(&key)
            || lvl.dims != (buf.width, buf.height);
        let open_a = if anim.open < 1.0 { q8(anim.open) } else { 255 };
        let fade = u32::from(q8(anim.fade)) * u32::from(open_a);
        let alpha = (u32::from(alpha) * fade / (255 * 255)) as u8;
        let opening = chosen.is_none() && anim.open < 1.0;
        // The player belongs to the centre of the root wheel, held open or not.
        let player = if level == 0 {
            // With a semicircle open it stays in view, pale.
            let shown = (active == 0 || quiet)
                && matches!(dynv.mode, ViewMode::Hold | ViewMode::Sticky);
            match dynv.player.as_ref().filter(|_| shown) {
                Some(view) => {
                    if redraw_all {
                        self.player.forget_painted();
                    }
                    self.player.update(&Place {
                        view,
                        theme: &layers.theme,
                        fonts: &self.fonts,
                        scale: layers.scale,
                        inner: layers.geom.inner,
                        body: body_radius(&layers.geom),
                        centre_y: dynv.centre.y,
                        work_bottom: dynv.monitor.as_ref().map(|m| m.work_area.bottom()),
                        extent: extent_px(&menu, &layers.theme, layers.scale),
                        lit: !quiet && dynv.hot.is_some(),
                        pale: quiet,
                        hub_alpha: if quiet { q8(anim.hub_alpha * QUIET) } else { vis.hub },
                        now_ms,
                        stamp: self.stamp,
                        reduce_motion: self.reduce_motion,
                    })
                }
                None => self.player.hide(),
            }
        } else {
            Update::default()
        };
        let done_animating = !anim.animating && !player.fading;
        let next_ms = player.next_ms;
        let mut dirty;
        if opening {
            // Open animation: the wheel is drawn once with its shadow; a frame is that picture
            // scaled a little plus the window opacity.
            if redraw_all || lvl.snap.is_empty() {
                compose(
                    buf,
                    &layers,
                    &vis,
                    centre,
                    full.translate(-centre.0, -centre.1),
                    (level == 0).then_some(&self.player),
                );
                if level == 0 {
                    self.player.painted();
                }
                lvl.snap = buf.data[..buf.stride * buf.height as usize].to_vec();
                lvl.vis = Some(vis.clone());
                lvl.key = Some(key);
                lvl.dims = (buf.width, buf.height);
                lvl.scaled = false;
                dirty = Some(full);
            } else {
                dirty = None;
            }
            let sc = open_scale_at(layers.theme.open_scale, anim.open);
            if sc < 0.999 {
                // Half of a semicircle's square is empty: only its own part is scaled.
                let scaled = match lvl.vis.as_ref().filter(|_| menu.band) {
                    Some(drawn) => {
                        let reach = band_reach(&layers, drawn, layers.theme.open_scale);
                        let area = reach.translate(centre.0, centre.1);
                        scale_area(buf, &lvl.snap, centre, sc, area)
                    }
                    None => scale_snapshot(buf, &lvl.snap, centre, sc, layers.extent + 2),
                };
                // A buffer composed just now goes out whole: the window may be wider than the
                // square that is scaled.
                dirty = Some(dirty.unwrap_or(scaled));
                lvl.scaled = true;
            }
            return FrameOutput {
                dirty: dirty.map(IRect::to_api),
                done_animating,
                alpha,
                next_ms,
            };
        }
        let restored = lvl.scaled && !lvl.snap.is_empty();
        if restored {
            let n = buf.stride * buf.height as usize;
            buf.data[..n].copy_from_slice(&lvl.snap);
        }
        lvl.scaled = false;
        lvl.snap = Vec::new();
        let (clip, d) = if redraw_all {
            (full.translate(-centre.0, -centre.1), Some(full))
        } else {
            let d = diff_rect(&layers, lvl.vis.as_ref().unwrap_or(&vis), &vis).union(player.dirty);
            let abs = d.translate(centre.0, centre.1).intersect(full);
            (d, (!d.is_empty() && !abs.is_empty()).then_some(abs))
        };
        dirty = if restored { Some(full) } else { d };
        if d.is_some() {
            let player = (level == 0).then_some(&self.player);
            compose(buf, &layers, &vis, centre, clip, player);
        }
        if level == 0 {
            self.player.painted();
        }
        lvl.vis = Some(vis);
        lvl.key = Some(key);
        lvl.dims = (buf.width, buf.height);
        FrameOutput {
            dirty: dirty.map(IRect::to_api),
            done_animating,
            alpha,
            next_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use haven_api::{AngleSpan, MenuId, SlotId, Vector};

    fn slot(i: usize, start: f32, end: f32) -> SlotView {
        SlotView {
            id: SlotId::new(format!("s{i}")),
            label: format!("S{i}"),
            icon: None,
            color: None,
            span: AngleSpan { start, end },
            height: 1.0,
            dim: None,
            has_children: false,
        }
    }

    fn even(n: usize, start: f32) -> Vec<SlotView> {
        let w = 360.0 / n as f32;
        (0..n)
            .map(|i| slot(i, start + w * i as f32, start + w * (i + 1) as f32))
            .collect()
    }

    fn square(side: u32, data: &mut [u8]) -> PixelBuffer<'_> {
        PixelBuffer {
            width: side,
            height: side,
            stride: side as usize * 4,
            data,
        }
    }

    #[test]
    fn an_opening_semicircle_scales_all_of_its_picture() {
        let fonts = crate::demo::load_fonts().expect("fonts");
        // up, to the side and down
        for middle in [0.0f32, 90.0, 180.0] {
            let slots = (0..6)
                .map(|i| {
                    let a = (middle - 90.0 + 30.0 * i as f32).rem_euclid(360.0);
                    slot(i, a, a + 30.0)
                })
                .collect();
            let menu = MenuView {
                band: true,
                inner: Some(175.0),
                outer: Some(285.0),
                ..test_menu(slots)
            };
            let layers = build_layers(&menu, 1.5, &fonts, &crate::NoIcons);
            let vis = visual(&layers, &AnimFrame::rest(6, Some(2)), None);
            let half = layers.extent + 2;
            let side = half as u32 * 2;
            let buffer = || vec![0u8; (side * side * 4) as usize];
            let centre = (half, half);
            let mut snap = buffer();
            let full = IRect::new(-half, -half, half, half);
            compose(&mut square(side, &mut snap), &layers, &vis, centre, full, None);
            let from = 0.8;
            let reach = band_reach(&layers, &vis, from).translate(half, half);
            for sc in [from, 0.9, 0.99] {
                let (mut whole, mut part) = (snap.clone(), snap.clone());
                scale_snapshot(&mut square(side, &mut whole), &snap, centre, sc, half);
                scale_area(&mut square(side, &mut part), &snap, centre, sc, reach);
                assert!(whole == part, "middle {middle}, scale {sc}");
            }
        }
    }

    #[test]
    fn angle_convention_matches_core() {
        // Four quadrants starting at 315 degrees so that slot 0 is centred on "up".
        let slots = even(4, -45.0);
        for (v, want) in [
            (Vector::new(0.0, -1.0), 0),
            (Vector::new(1.0, 0.0), 1),
            (Vector::new(0.0, 1.0), 2),
            (Vector::new(-1.0, 0.0), 3),
        ] {
            assert_eq!(slot_at_angle(&slots, v.angle_deg()), Some(want), "{v:?}");
        }
    }

    #[test]
    fn spans_wrap_and_boundaries() {
        let slots = even(8, 0.0);
        assert_eq!(slot_at_angle(&slots, 0.0), Some(0));
        assert_eq!(slot_at_angle(&slots, 44.9), Some(0));
        assert_eq!(slot_at_angle(&slots, 45.0), Some(1));
        assert_eq!(slot_at_angle(&slots, 359.9), Some(7));
        assert_eq!(slot_at_angle(&slots, -10.0), Some(7));
        assert_eq!(slot_at_angle(&slots, 365.0), Some(0));
        // A half circle leaves the other half empty.
        let half = vec![slot(0, 0.0, 90.0), slot(1, 90.0, 180.0)];
        assert_eq!(slot_at_angle(&half, 200.0), None);
    }

    #[test]
    fn uneven_spans_and_heights() {
        let slots = vec![
            slot(0, 0.0, 180.0),
            slot(1, 180.0, 270.0),
            slot(2, 270.0, 360.0),
        ];
        assert_eq!(slot_at_angle(&slots, 100.0), Some(0));
        assert_eq!(slot_at_angle(&slots, 200.0), Some(1));
        assert_eq!(slot_at_angle(&slots, 300.0), Some(2));
        let mut menu = test_menu(slots);
        menu.slots[1].height = 0.2;
        menu.slots[2].height = 3.0;
        let th = Theme::default();
        let g = geometry(&menu, &th);
        let depth = g.outer - g.inner;
        assert!((g.slots[0].r_out - (g.inner + depth)).abs() < 1e-3);
        assert!((g.slots[1].r_out - (g.inner + depth * HEIGHT_MIN)).abs() < 1e-3);
        assert!((g.slots[2].r_out - (g.inner + depth * HEIGHT_MAX)).abs() < 1e-3);
    }

    #[test]
    fn point_hit_uses_angle_and_radius() {
        let menu = test_menu(even(8, -22.5));
        let th = Theme::default();
        let c = Point::new(500.0, 500.0);
        // Straight up, inside the ring: slot 0. Straight right: slot 2.
        assert_eq!(
            slot_at_point(&menu, &th, c, Point::new(500.0, 400.0)),
            Some(0)
        );
        assert_eq!(
            slot_at_point(&menu, &th, c, Point::new(600.0, 500.0)),
            Some(2)
        );
        // Beyond the outer radius or in the hub: nothing.
        assert_eq!(slot_at_point(&menu, &th, c, Point::new(500.0, 200.0)), None);
        assert_eq!(slot_at_point(&menu, &th, c, Point::new(505.0, 500.0)), None);
    }

    fn test_menu(slots: Vec<SlotView>) -> MenuView {
        MenuView {
            band: false,
            id: MenuId::new("t"),
            theme_rev: 1,
            slot_rev: 1,
            theme: haven_api::ThemeConfig::default(),
            scale: 1.0,
            inner: None,
            outer: None,
            slots,
            dim: None,
            player: false,
        }
    }

    #[test]
    fn only_a_menu_with_a_player_gets_room_for_the_plate() {
        let mut menu = test_menu(crate::demo::slots(8, &[], &[]));
        let th = Theme::resolve(&menu.theme);
        let g = geometry(&menu, &th);
        let plain = ring_radius(&g, th.lift_px) + th.shadow_radius * 2.0 + 12.0;
        assert_eq!(extent_px(&menu, &th, 1.0), plain.ceil() as i32);
        menu.player = true;
        assert!(extent_px(&menu, &th, 1.0) as f32 >= body_radius(&g) + PLATE_REACH);
    }

    #[test]
    fn sector_path_is_valid_for_any_span() {
        for (a0, a1) in [
            (0.0, 45.0),
            (350.0, 400.0),
            (10.0, 10.2),
            (0.0, 360.0),
            (-90.0, 90.0),
        ] {
            assert!(sector_path(a0, a1, 54.0, 150.0, 4.0).is_some(), "{a0} {a1}");
        }
    }

    #[test]
    fn blit_blends_premultiplied_over() {
        // 50 % white, premultiplied.
        let layer = Layer::new(0, 0, 1, 1, vec![0x8080_8080]);
        let mut data = [0u8; 4 * 4];
        data[0..4].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        let mut buf = PixelBuffer {
            width: 2,
            height: 2,
            stride: 8,
            data: &mut data[..],
        };
        blit(&mut buf, &layer, 0, 0, 255, IRect::new(0, 0, 2, 2));
        let p = u32::from_le_bytes([buf.data[0], buf.data[1], buf.data[2], buf.data[3]]);
        assert_eq!(p >> 24, 255);
        assert!((p & 0xFF).abs_diff(0x80) <= 1);
        // Outside the clip nothing is touched.
        blit(&mut buf, &layer, 1, 0, 255, IRect::new(0, 0, 1, 2));
        assert_eq!(&buf.data[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn accent_grows_from_a_fifth_to_the_full_cell() {
        assert!((accent_half_angle(40.0, 0.0) - 8.0).abs() < 1e-4);
        assert!((accent_half_angle(40.0, 1.0) - 40.0).abs() < 1e-4);
        assert!(accent_half_angle(40.0, 0.5) > accent_half_angle(40.0, 0.25));
        assert!((accent_half_angle(40.0, 7.0) - 40.0).abs() < 1e-4);
    }

    #[test]
    fn scaled_snapshot_shrinks_about_the_centre() {
        // 8x8 buffer, an opaque 4x4 block in the middle.
        let mut snap = vec![0u8; 8 * 8 * 4];
        for y in 2..6 {
            for x in 2..6 {
                snap[(y * 8 + x) * 4..][..4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
            }
        }
        let mut data = vec![0u8; 8 * 8 * 4];
        let mut buf = PixelBuffer {
            width: 8,
            height: 8,
            stride: 32,
            data: &mut data[..],
        };
        let area = scale_snapshot(&mut buf, &snap, (4, 4), 0.5, 4);
        assert_eq!(area, IRect::new(0, 0, 8, 8));
        let at = |d: &[u8], x: usize, y: usize| d[(y * 8 + x) * 4 + 3];
        assert_eq!(at(buf.data, 4, 4), 255);
        assert_eq!(at(buf.data, 1, 1), 0);
        assert_eq!(at(buf.data, 2, 4), 0);
        // Scale 1 reproduces the block.
        scale_snapshot(&mut buf, &snap, (4, 4), 1.0, 4);
        assert_eq!(at(buf.data, 2, 2), 255);
        assert_eq!(at(buf.data, 1, 1), 0);
    }

    #[test]
    fn lifted_blit_moves_and_scales_the_cell() {
        let layer = Layer::new(0, 0, 2, 2, vec![0xFFFF_FFFF; 4]);
        let mut data = vec![0u8; 16 * 16 * 4];
        let mut buf = PixelBuffer {
            width: 16,
            height: 16,
            stride: 64,
            data: &mut data[..],
        };
        let clip = IRect::new(0, 0, 16, 16);
        blit_xf(&mut buf, &layer, (8, 8), (1.0, 1.0), 1.0, (4.0, 0.0), 255, clip);
        let a = |x: usize, y: usize| buf.data[(y * 16 + x) * 4 + 3];
        assert_eq!(a(8 + 4, 8), 255);
        assert_eq!(a(8, 8), 0);
        // op 0 draws nothing.
        let mut data2 = vec![0u8; 16 * 16 * 4];
        let mut b2 = PixelBuffer {
            width: 16,
            height: 16,
            stride: 64,
            data: &mut data2[..],
        };
        blit_xf(&mut b2, &layer, (8, 8), (1.0, 1.0), 1.0, (0.0, 0.0), 0, clip);
        assert!(b2.data.iter().all(|b| *b == 0));
    }

    #[test]
    fn dirty_rect_covers_changes_only() {
        // Build layers without fonts is not possible; use a synthetic layer set.
        let l = |x0: i32, y0: i32, x1: i32, y1: i32| SlotLayers {
            normal: Layer::new(x0, y0, 1, 1, vec![0]),
            hot: Layer::new(x0, y0, 1, 1, vec![0]),
            flash: OnceLock::new(),
            bounds: IRect::new(x0, y0, x1, y1),
            dir: (0.0, -1.0),
            pivot: (0.0, 0.0),
        };
        let empty = Layer::new(-2, -2, 0, 0, vec![]);
        let layers = WheelLayers {
            theme: Theme::default(),
            geom: Geom::default(),
            scale: 1.0,
            ring: empty.clone(),
            slots: vec![l(-100, -100, -50, -50), l(50, 50, 100, 100)],
            hub: Layer::new(-10, -10, 20, 20, vec![0; 400]),
            dot: Layer::new(-3, -3, 6, 6, vec![0; 36]),
            extent: 200,
            bytes: 0,
        };
        let sv = SlotVis {
            alpha: 255,
            hot: 0,
            flash: 0,
            accent: 0,
            grow: 0,
        };
        let a = Vis {
            slots: vec![sv, sv],
            hub: 255,
            dot: None,
            lit: None,
        };
        assert!(diff_rect(&layers, &a, &a).is_empty());
        let mut b = a.clone();
        b.slots[1].hot = 128;
        assert_eq!(diff_rect(&layers, &a, &b), IRect::new(50, 50, 100, 100));
        let mut c = b.clone();
        c.slots[0].hot = 255;
        assert_eq!(diff_rect(&layers, &b, &c), IRect::new(-100, -100, -50, -50));
        let mut d = a.clone();
        d.dot = Some((10, 20, 255));
        assert_eq!(diff_rect(&layers, &a, &d), IRect::new(7, 17, 13, 23));
        // Hot change of slot 0 plus a moved dot: the union of both.
        let mut e = d.clone();
        e.slots[0].hot = 10;
        assert_eq!(
            diff_rect(&layers, &a, &e),
            IRect::new(-100, -100, -50, -50).union(IRect::new(7, 17, 13, 23))
        );
    }

    #[test]
    fn trail_alpha_fades_with_depth() {
        assert_eq!(trail_alpha(0), 255);
        assert!(trail_alpha(1) > trail_alpha(2));
        assert!(trail_alpha(2) > trail_alpha(3));
    }

    #[test]
    fn shadow_falls_off_smoothly() {
        assert!((shadow_profile(-3.0, 20.0) - 1.0).abs() < f32::EPSILON);
        assert!(shadow_profile(20.0, 20.0).abs() < f32::EPSILON);
        let mut prev = 1.0;
        for i in 0..=200 {
            let v = shadow_profile(i as f32 * 0.1, 20.0);
            assert!(v <= prev + 1e-6, "monotonic");
            assert!(prev - v < 0.02, "no jumps");
            prev = v;
        }
    }

    #[test]
    fn trail_look_has_no_text_and_its_own_identity() {
        let mut m = test_menu(even(4, 0.0));
        m.slots[0].label = "Name".into();
        let t = trail_view(&m);
        assert!(t.slots.iter().all(|s| s.label.is_empty()));
        assert_ne!(t.slot_rev, m.slot_rev);
    }
}

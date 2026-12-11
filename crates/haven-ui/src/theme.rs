//! Theme resolution: the dynamic tokens of `MenuView.theme` become typed values with defaults
//! (black plus one red accent, opaque fills, no blur). Unknown or malformed tokens fall back to
//! the default; the config layer has already reported them.

use std::collections::BTreeMap;

use haven_api::{ThemeConfig, Value};

/// Straight (non-premultiplied) RGBA colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// `#rgb`, `#rrggbb` or `#rrggbbaa`.
    pub fn parse(s: &str) -> Option<Self> {
        let h = s.trim().strip_prefix('#')?;
        if !h.is_ascii() {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
        let nib = |i: usize| u8::from_str_radix(&h[i..=i], 16).ok().map(|v| v * 17);
        match h.len() {
            3 => Some(Self::rgb(nib(0)?, nib(1)?, nib(2)?)),
            6 => Some(Self::rgb(byte(0)?, byte(2)?, byte(4)?)),
            8 => Some(Self::new(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            _ => None,
        }
    }

    /// A lighter shade: each channel moves 15 % of the way to white.
    pub fn brighter(self) -> Self {
        let up = |c: u8| (f32::from(c) + (255.0 - f32::from(c)) * 0.15).round() as u8;
        Self {
            r: up(self.r),
            g: up(self.g),
            b: up(self.b),
            a: self.a,
        }
    }

    pub fn with_alpha_f(self, a: f32) -> Self {
        let a = (f32::from(self.a) * a.clamp(0.0, 1.0)).round() as u8;
        Self { a, ..self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelMode {
    Always,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconStyle {
    /// Icon alpha is a mask painted in the text colour.
    Mono,
    /// Icon keeps its own colours.
    Original,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Easing {
    /// `cubic-bezier(.2,.8,.2,1)`.
    Out,
    Linear,
    Bezier(f32, f32, f32, f32),
}

/// Resolved tokens. Lengths are logical pixels (multiplied by the DPI scale when drawn).
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub bg: Rgba,
    pub bg_hover: Rgba,
    pub bg_active: Rgba,
    /// Hub disc and the fill of a failed slot (flat, darker than the sectors).
    pub hub: Rgba,
    pub dead: Rgba,
    pub fg: Rgba,
    pub fg_dim: Rgba,
    pub accent: Rgba,
    pub border: Rgba,
    pub shadow: Rgba,
    pub danger: Rgba,

    pub inner_radius: f32,
    pub outer_radius: f32,
    pub gap: f32,
    pub border_width: f32,
    pub submenu_scale: f32,

    pub icon_size: f32,
    pub icon_style: IconStyle,
    pub label_mode: LabelMode,
    pub label_font_size: f32,

    pub centre_radius: f32,

    pub search_width: f32,
    pub search_height: f32,
    pub search_radius: f32,
    pub search_padding: f32,
    pub search_font_size: f32,
    pub search_bg: Rgba,
    pub search_fg: Rgba,
    pub caret: Rgba,
    pub row_height: f32,
    pub row_selected_bg: Rgba,
    pub max_rows: usize,
    /// Colour of the hint in the empty field.
    pub placeholder: Rgba,
    pub placeholder_text: String,
    /// Colour of the letters of a result title that match the query.
    pub highlight: Rgba,

    pub font_family: String,
    /// `font.size` as a factor of the designed size: 13 = 1.0 (stored in pixels as written).
    pub font_size: f32,
    pub font_weight: u16,

    /// Outline of a pinned field that has the keyboard / does not, width, opacity, corner radius.
    pub pinned_outline: Rgba,
    pub pinned_outline_unfocused: Rgba,
    pub pinned_outline_width: f32,
    pub pinned_outline_opacity: f32,
    pub pinned_radius: f32,
    /// The pin button while pinned.
    pub pinned_icon: Rgba,
    pub pinned_icon_opacity: f32,

    pub shadow_radius: f32,
    pub shadow_alpha: f32,
    /// Alpha of the normal sector fill; 1.0 = opaque.
    pub fill_alpha: f32,

    pub open_ms: f32,
    pub close_ms: f32,
    /// Wheel fade when the field takes over the keyboard, and back.
    pub fade_ms: f32,
    /// Hot cell lift (and its way back).
    pub lift_ms: f32,
    /// How far the hot cell moves outward, logical pixels.
    pub lift_px: f32,
    /// Start size of the open animation (1 = fade only).
    pub open_scale: f32,
    /// Appear time of the field and of the list; read by the panel.
    pub field_in_ms: f32,
    pub list_in_ms: f32,
    pub easing: Easing,
    /// Duration multiplier when reduce motion is on.
    pub reduce_motion_scale: f32,
}

impl Default for Theme {
    fn default() -> Self {
        let bg = Rgba::rgb(0x16, 0x16, 0x16);
        Self {
            bg,
            bg_hover: Rgba::rgb(0x1e, 0x1e, 0x1e),
            bg_active: Rgba::rgb(0x22, 0x22, 0x22),
            hub: Rgba::rgb(0x0e, 0x0e, 0x0e),
            dead: Rgba::rgb(0x10, 0x10, 0x10),
            fg: Rgba::rgb(0xee, 0xee, 0xf0),
            fg_dim: Rgba::rgb(0x8c, 0x8d, 0x94),
            accent: Rgba::rgb(0xe5, 0x35, 0x3b),
            border: Rgba::rgb(0x2a, 0x2a, 0x2a),
            shadow: Rgba::rgb(0, 0, 0),
            danger: Rgba::rgb(0xd9, 0x82, 0x2b),
            inner_radius: haven_api::DEFAULT_INNER_RADIUS,
            outer_radius: haven_api::DEFAULT_RING_RADIUS,
            gap: 4.0,
            border_width: 1.0,
            submenu_scale: 0.8,
            icon_size: 28.0,
            icon_style: IconStyle::Mono,
            label_mode: LabelMode::Always,
            label_font_size: 13.0,
            centre_radius: 34.0,
            search_width: 560.0,
            search_height: 52.0,
            search_radius: 14.0,
            search_padding: 20.0,
            search_font_size: 18.0,
            search_bg: Rgba::rgb(0x06, 0x06, 0x06),
            search_fg: Rgba::rgb(0xee, 0xee, 0xf0),
            caret: Rgba::rgb(0xe5, 0x35, 0x3b),
            row_height: 46.0,
            row_selected_bg: Rgba::rgb(0x24, 0x24, 0x24),
            max_rows: 6,
            placeholder: Rgba::rgb(0x5a, 0x5a, 0x5a),
            placeholder_text: "Type to search programs".to_owned(),
            highlight: Rgba::rgb(0xf4, 0xf4, 0xf4),
            font_family: "Segoe UI".to_owned(),
            font_size: 13.0,
            font_weight: 400,
            pinned_outline: Rgba::rgb(0xe5, 0x35, 0x3b),
            pinned_outline_unfocused: Rgba::rgb(0x3a, 0x3a, 0x3a),
            pinned_outline_width: 2.0,
            pinned_outline_opacity: 1.0,
            pinned_radius: 14.0,
            pinned_icon: Rgba::rgb(0xe5, 0x35, 0x3b),
            pinned_icon_opacity: 0.6,
            shadow_radius: 11.0,
            shadow_alpha: 0.5,
            fill_alpha: 1.0,
            open_ms: 120.0,
            close_ms: 110.0,
            fade_ms: 140.0,
            lift_ms: 120.0,
            lift_px: 8.0,
            open_scale: 0.94,
            field_in_ms: 120.0,
            list_in_ms: 120.0,
            easing: Easing::Out,
            reduce_motion_scale: 0.25,
        }
    }
}

type Section = BTreeMap<String, Value>;

fn num(s: &Section, key: &str, min: f32, max: f32, default: f32) -> f32 {
    s.get(key)
        .and_then(Value::as_f64)
        .map_or(default, |v| (v as f32).clamp(min, max))
}

fn col(s: &Section, key: &str, default: Rgba) -> Rgba {
    s.get(key)
        .and_then(Value::as_str)
        .and_then(Rgba::parse)
        .unwrap_or(default)
}

fn text<'a>(s: &'a Section, key: &str) -> Option<&'a str> {
    s.get(key).and_then(Value::as_str)
}

fn parse_easing(s: &Section, default: Easing) -> Easing {
    match s.get("easing") {
        Some(Value::Str(n)) => match n.as_str() {
            "linear" => Easing::Linear,
            "out" | "ease_out" | "default" => Easing::Out,
            _ => default,
        },
        Some(Value::List(v)) if v.len() == 4 => {
            let f: Vec<f32> = v
                .iter()
                .filter_map(|x| x.as_f64().map(|x| x as f32))
                .collect();
            if f.len() == 4 {
                Easing::Bezier(
                    f[0].clamp(0.0, 1.0),
                    f[1].clamp(-2.0, 2.0),
                    f[2].clamp(0.0, 1.0),
                    f[3].clamp(-2.0, 2.0),
                )
            } else {
                default
            }
        }
        _ => default,
    }
}

impl Theme {
    pub fn resolve(cfg: &ThemeConfig) -> Self {
        let d = Self::default();
        let c = &cfg.color;
        let r = &cfg.ring;
        let i = &cfg.item;
        let s = &cfg.search;
        let p = &cfg.pinned;
        let e = &cfg.effect;
        let m = &cfg.motion;
        let bg = col(c, "bg", d.bg);
        let fg = col(c, "fg", d.fg);
        Self {
            bg,
            bg_hover: col(c, "bg_hover", d.bg_hover),
            bg_active: col(c, "bg_active", d.bg_active),
            hub: col(c, "hub", d.hub),
            dead: col(c, "dead", d.dead),
            fg,
            fg_dim: col(c, "fg_dim", d.fg_dim),
            accent: col(c, "accent", d.accent),
            border: col(c, "border", d.border),
            shadow: col(c, "shadow", d.shadow),
            danger: col(c, "danger", d.danger),
            inner_radius: num(r, "inner_radius", 8.0, 2000.0, d.inner_radius),
            outer_radius: num(r, "outer_radius", 16.0, 4000.0, d.outer_radius),
            gap: num(r, "gap", 0.0, 64.0, d.gap),
            border_width: num(r, "border_width", 0.0, 16.0, d.border_width),
            submenu_scale: num(r, "submenu_scale", 0.3, 1.5, d.submenu_scale),
            icon_size: num(i, "icon_size", 8.0, 256.0, d.icon_size),
            icon_style: match text(i, "icon_style") {
                Some("original") => IconStyle::Original,
                _ => d.icon_style,
            },
            label_mode: match text(i, "label_mode") {
                Some("none") => LabelMode::None,
                _ => d.label_mode,
            },
            label_font_size: num(i, "label_font_size", 6.0, 96.0, d.label_font_size),
            centre_radius: num(&cfg.center, "radius", 4.0, 1000.0, d.centre_radius),
            search_width: num(s, "width", 200.0, 2000.0, d.search_width),
            search_height: num(s, "height", 24.0, 200.0, d.search_height),
            search_radius: num(s, "radius", 0.0, 64.0, d.search_radius),
            search_padding: num(s, "padding", 0.0, 64.0, d.search_padding),
            search_font_size: num(s, "font_size", 8.0, 96.0, d.search_font_size),
            search_bg: col(s, "bg", d.search_bg),
            search_fg: col(s, "fg", fg),
            caret: col(s, "caret", d.caret),
            row_height: num(s, "row_height", 20.0, 120.0, d.row_height),
            row_selected_bg: col(s, "row_selected_bg", d.row_selected_bg),
            max_rows: num(s, "max_rows", 1.0, 20.0, d.max_rows as f32) as usize,
            placeholder: col(s, "placeholder", d.placeholder),
            placeholder_text: text(s, "placeholder_text").map_or(d.placeholder_text, str::to_owned),
            highlight: col(s, "highlight", d.highlight),
            font_family: text(&cfg.font, "family")
                .filter(|f| !f.trim().is_empty())
                .map_or(d.font_family, str::to_owned),
            font_size: num(&cfg.font, "size", 6.0, 48.0, d.font_size),
            font_weight: num(&cfg.font, "weight", 100.0, 900.0, f32::from(d.font_weight)).round() as u16,
            pinned_outline: col(p, "outline_color", d.pinned_outline),
            pinned_outline_unfocused: col(p, "outline_color_unfocused", d.pinned_outline_unfocused),
            pinned_outline_width: num(p, "outline_width", 0.0, 8.0, d.pinned_outline_width),
            pinned_outline_opacity: num(p, "outline_opacity", 0.0, 1.0, d.pinned_outline_opacity),
            pinned_radius: num(p, "corner_radius", 0.0, 64.0, d.pinned_radius),
            pinned_icon: col(p, "icon_color", d.pinned_icon),
            pinned_icon_opacity: num(p, "icon_opacity", 0.0, 1.0, d.pinned_icon_opacity),
            shadow_radius: num(e, "shadow_radius", 0.0, 64.0, d.shadow_radius),
            shadow_alpha: num(e, "shadow_alpha", 0.0, 1.0, d.shadow_alpha),
            fill_alpha: num(e, "fill_alpha", 0.0, 1.0, d.fill_alpha),
            open_ms: num(m, "open_ms", 0.0, 2000.0, d.open_ms),
            close_ms: num(m, "close_ms", 0.0, 2000.0, d.close_ms),
            fade_ms: num(m, "fade_ms", 0.0, 2000.0, d.fade_ms),
            lift_ms: num(m, "lift_ms", 0.0, 2000.0, d.lift_ms),
            lift_px: num(m, "lift_px", 0.0, 40.0, d.lift_px),
            open_scale: num(m, "open_scale", 0.5, 1.0, d.open_scale),
            field_in_ms: num(m, "field_in_ms", 0.0, 2000.0, d.field_in_ms),
            list_in_ms: num(m, "list_in_ms", 0.0, 2000.0, d.list_in_ms),
            easing: parse_easing(m, d.easing),
            reduce_motion_scale: num(m, "reduce_motion_scale", 0.0, 1.0, d.reduce_motion_scale),
        }
    }

    /// Radius a slot of height 1.0 reaches, in logical pixels (menu overrides win).
    pub fn ring_radii(&self, inner: Option<f32>, outer: Option<f32>) -> (f32, f32) {
        let i = inner.unwrap_or(self.inner_radius).max(8.0);
        let o = outer.unwrap_or(self.outer_radius).max(i + 8.0);
        (i, o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_core_and_the_renderer_resolve_the_same_ring() {
        let mut cfg = ThemeConfig::default();
        let cases: [(Option<f32>, Option<f32>); 4] =
            [(None, None), (Some(30.0), None), (None, Some(300.0)), (Some(100.0), Some(101.0))];
        for tokens in [None, Some((20.0, 90.0)), Some((1.0, 5000.0))] {
            cfg.ring.clear();
            if let Some((i, o)) = tokens {
                cfg.ring.insert("inner_radius".into(), Value::Float(i));
                cfg.ring.insert("outer_radius".into(), Value::Float(o));
            }
            for (inner, outer) in cases {
                assert_eq!(
                    Theme::resolve(&cfg).ring_radii(inner, outer),
                    cfg.ring_radii(inner, outer),
                    "{tokens:?} {inner:?} {outer:?}"
                );
            }
        }
    }

    #[test]
    fn defaults_are_black_and_red_and_opaque() {
        let t = Theme::resolve(&ThemeConfig::default());
        assert_eq!(t, Theme::default());
        assert!(t.accent.r > 200 && t.accent.g < 80 && t.accent.b < 80);
        assert!((t.fill_alpha - 1.0).abs() < f32::EPSILON);
        assert!(t.bg.r < 0x20 && t.bg.g < 0x20 && t.bg.b < 0x20);
    }

    #[test]
    fn tokens_override_and_bad_values_fall_back() {
        let mut cfg = ThemeConfig::default();
        cfg.color
            .insert("accent".into(), Value::Str("#00ff80".into()));
        cfg.color.insert("fg".into(), Value::Str("nonsense".into()));
        cfg.effect.insert("fill_alpha".into(), Value::Float(0.88));
        cfg.ring.insert("gap".into(), Value::Int(10));
        cfg.ring
            .insert("outer_radius".into(), Value::Str("x".into()));
        cfg.motion
            .insert("easing".into(), Value::Str("linear".into()));
        let t = Theme::resolve(&cfg);
        assert_eq!(t.accent, Rgba::rgb(0, 255, 128));
        assert_eq!(t.fg, Theme::default().fg);
        assert!((t.fill_alpha - 0.88).abs() < 1e-6);
        assert!((t.gap - 10.0).abs() < 1e-6);
        assert!((t.outer_radius - 150.0).abs() < 1e-6);
        assert_eq!(t.easing, Easing::Linear);
    }

    #[test]
    fn motion_defaults_match_the_mock_up() {
        let t = Theme::resolve(&ThemeConfig::default());
        assert_eq!(
            (t.open_ms, t.fade_ms, t.lift_ms, t.lift_px, t.field_in_ms, t.list_in_ms),
            (120.0, 140.0, 120.0, 8.0, 120.0, 120.0)
        );
        assert!((t.open_scale - 0.94).abs() < 1e-6);
    }

    #[test]
    fn motion_values_are_clamped_and_bad_ones_fall_back() {
        let mut cfg = ThemeConfig::default();
        let m = &mut cfg.motion;
        m.insert("open_ms".into(), Value::Int(0));
        m.insert("fade_ms".into(), Value::Int(-5));
        m.insert("lift_ms".into(), Value::Int(99_999));
        m.insert("lift_px".into(), Value::Float(12.5));
        m.insert("field_in_ms".into(), Value::Str("slow".into()));
        m.insert("open_scale".into(), Value::Float(0.1));
        let t = Theme::resolve(&cfg);
        assert_eq!(t.open_ms, 0.0);
        assert_eq!(t.fade_ms, 0.0);
        assert_eq!(t.lift_ms, 2000.0);
        assert!((t.lift_px - 12.5).abs() < 1e-6);
        assert_eq!(t.field_in_ms, 120.0);
        assert!((t.open_scale - 0.5).abs() < 1e-6);
    }

    #[test]
    fn colour_forms() {
        assert_eq!(Rgba::parse("#f00"), Some(Rgba::rgb(255, 0, 0)));
        assert_eq!(
            Rgba::parse("#11223380"),
            Some(Rgba::new(0x11, 0x22, 0x33, 0x80))
        );
        assert_eq!(Rgba::parse("#12"), None);
        assert_eq!(Rgba::parse("red"), None);
    }

    #[test]
    fn radii_are_ordered() {
        let t = Theme::default();
        let (i, o) = t.ring_radii(Some(100.0), Some(50.0));
        assert!(o > i);
    }
}

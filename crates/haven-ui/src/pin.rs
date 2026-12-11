//! The pin button drawn into a small bitmap (tiny-skia), so every state looks the same on any
//! DPI and needs nothing from the UI toolkit.
//!
//! * `Idle`: grey outline, tilted (the menu field offers to pin).
//! * `Pinned`: filled and upright in the pin colour at its opacity.
//! * `PinnedHover`: grey outline with a cross over it (a click unpins).

use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform,
};

use crate::theme::Rgba;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PinState {
    Idle,
    Pinned,
    PinnedHover,
}

/// Colours of one draw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinColours {
    /// Outline of the idle and hovered pin.
    pub grey: Rgba,
    /// Fill of the pinned pin (opacity already applied).
    pub pinned: Rgba,
    /// The cross.
    pub cross: Rgba,
    /// Colour of the field behind (the cross is cut out of the pin with it).
    pub cut: Rgba,
}

fn paint(c: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p.anti_alias = true;
    p
}

fn line_stroke(w: f32) -> Stroke {
    Stroke {
        width: w,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    }
}

/// Draws the pin into a `px` x `px` bitmap (premultiplied).
pub fn draw(px: u32, state: PinState, c: &PinColours) -> Option<Pixmap> {
    let mut pm = Pixmap::new(px.max(1), px.max(1))?;
    let k = px as f32 / 24.0;
    let to_px = Transform::from_scale(k, k);
    let mut head = PathBuilder::new();
    head.move_to(9.0, 3.0);
    head.line_to(15.0, 3.0);
    head.line_to(14.0, 9.0);
    head.line_to(17.0, 12.0);
    head.line_to(17.0, 14.0);
    head.line_to(7.0, 14.0);
    head.line_to(7.0, 12.0);
    head.line_to(10.0, 9.0);
    head.close();
    let head = head.finish()?;
    let mut stem = PathBuilder::new();
    stem.move_to(12.0, 14.0);
    stem.line_to(12.0, 21.0);
    let stem = stem.finish()?;
    let (head, stem) = if state == PinState::Idle {
        let tilt = Transform::from_rotate_at(45.0, 12.0, 12.0);
        (head.transform(tilt)?, stem.transform(tilt)?)
    } else {
        (head, stem)
    };
    let sw = 1.6;
    match state {
        PinState::Pinned => {
            pm.fill_path(&head, &paint(c.pinned), FillRule::Winding, to_px, None);
            pm.stroke_path(&head, &paint(c.pinned), &line_stroke(sw), to_px, None);
            pm.stroke_path(&stem, &paint(c.pinned), &line_stroke(sw), to_px, None);
        }
        PinState::Idle | PinState::PinnedHover => {
            pm.stroke_path(&head, &paint(c.grey), &line_stroke(sw), to_px, None);
            pm.stroke_path(&stem, &paint(c.grey), &line_stroke(sw), to_px, None);
        }
    }
    if state == PinState::PinnedHover {
        let mut x = PathBuilder::new();
        x.move_to(5.0, 5.0);
        x.line_to(19.0, 19.0);
        let x = x.finish()?;
        pm.stroke_path(&x, &paint(c.cut), &line_stroke(5.0), to_px, None);
        pm.stroke_path(&x, &paint(c.cross), &line_stroke(2.0), to_px, None);
    }
    Some(pm)
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: PinColours = PinColours {
        grey: Rgba::rgb(0x8a, 0x8a, 0x8a),
        pinned: Rgba::new(0xe5, 0x35, 0x3b, 153),
        cross: Rgba::rgb(0xef, 0x4b, 0x4e),
        cut: Rgba::rgb(6, 6, 6),
    };

    fn ink(pm: &Pixmap) -> usize {
        pm.data().chunks_exact(4).filter(|p| p[3] > 0).count()
    }

    #[test]
    fn the_three_states_differ() {
        let a = draw(40, PinState::Idle, &C).expect("idle");
        let b = draw(40, PinState::Pinned, &C).expect("pinned");
        let h = draw(40, PinState::PinnedHover, &C).expect("hover");
        assert!(ink(&a) > 50 && ink(&b) > 50 && ink(&h) > 50);
        assert_ne!(a.data(), b.data());
        assert_ne!(b.data(), h.data());
        // the pinned head is filled: much more ink than the outline
        assert!(ink(&b) > ink(&a));
    }

    #[test]
    fn the_pinned_pin_uses_the_pin_colour() {
        let b = draw(48, PinState::Pinned, &C).expect("pinned");
        // centre of the head (12, 8) in the 24 grid: red, premultiplied at 60 %
        let i = ((16 * 48 + 24) * 4) as usize;
        let p = &b.data()[i..i + 4];
        assert!(p[0] > p[1] && p[0] > p[2], "{p:?}");
        assert!((i32::from(p[3]) - 153).abs() < 12, "{p:?}");
    }
}

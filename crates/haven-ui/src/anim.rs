//! Animation as pure functions of time. The view carries targets only; this module turns
//! `(targets, now_ms)` into the visual values of one frame: open = the whole wheel grows from
//! `open_scale` to 1 while it fades in (no per-sector stagger), the hot cell lifts, the wheel fades
//! out and back when the field takes the keyboard, flash on select, fade-out on close. The caller
//! passes the clock; nothing here reads one.

use haven_api::{DynView, ViewMode};

use crate::theme::{Easing, Theme};

/// Share of the lifted cell size added at full lift (1.04 at `hot = 1`).
pub const LIFT_GROW: f32 = 0.04;
const FLASH_RISE_MS: f32 = 45.0;
const FLASH_HOLD: f32 = 0.55;

/// Easing curve value for `t` in `[0, 1]`.
pub fn ease(e: Easing, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match e {
        Easing::Linear => t,
        Easing::Out => bezier(0.2, 0.8, 0.2, 1.0, t),
        Easing::Bezier(a, b, c, d) => bezier(a, b, c, d, t),
    }
}

/// CSS `cubic-bezier(x1, y1, x2, y2)`: solve x(s) = t by bisection, return y(s).
fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let at = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..24 {
        let mid = f32::midpoint(lo, hi);
        if at(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(y1, y2, f32::midpoint(lo, hi))
}

/// Accent line on the outer edge of the hot cell.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Accent {
    #[default]
    None,
    /// Grows from the middle of the cell with the pointer's progress (`0..=1`).
    Grow(f32),
    /// The slot was chosen: full length, thicker, brighter.
    Fire,
}

/// Scale of the lifted cell at lift amount `hot` (`0..=1`).
pub fn lift_scale(hot: f32) -> f32 {
    1.0 + LIFT_GROW * hot.clamp(0.0, 1.0)
}

/// Whole-wheel scale during the open animation: `from` at `open = 0`, 1 at `open = 1`.
pub fn open_scale_at(from: f32, open: f32) -> f32 {
    from + (1.0 - from) * open.clamp(0.0, 1.0)
}

/// Visual values of one slot for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SlotAnim {
    /// Opacity of the whole sector, `0..=1`.
    pub alpha: f32,
    /// Lift amount, `0..=1`: 0 = resting cell, 1 = fully lifted (moved out and larger).
    pub hot: f32,
    /// Flash amount, `0..=1`.
    pub flash: f32,
    pub accent: Accent,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AnimFrame {
    pub slots: Vec<SlotAnim>,
    pub hub_alpha: f32,
    /// Progress of the open animation, `0..=1` (eased); 1 = at rest.
    pub open: f32,
    /// Opacity of the whole wheel window: 1 when the wheel is shown, less while it fades for
    /// the field.
    pub fade: f32,
    /// Nothing is shown (closed).
    pub closed: bool,
    /// Something still moves: the caller keeps ticking until this is false.
    pub animating: bool,
}

impl AnimFrame {
    /// Everything at rest and visible, `hot` lit.
    pub fn rest(n: usize, hot: Option<usize>) -> Self {
        Self {
            slots: (0..n)
                .map(|i| SlotAnim {
                    alpha: 1.0,
                    hot: if hot == Some(i) { 1.0 } else { 0.0 },
                    flash: 0.0,
                    accent: if hot == Some(i) {
                        Accent::Grow(1.0)
                    } else {
                        Accent::None
                    },
                })
                .collect(),
            hub_alpha: 1.0,
            open: 1.0,
            fade: 1.0,
            closed: false,
            animating: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Closed,
    Open {
        t0: u64,
    },
    /// Shown at rest from an earlier time (a parent wheel that becomes active again).
    Settled,
    Closing {
        t0: u64,
    },
}

#[derive(Debug, Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    t0: u64,
}

impl Tween {
    fn at(&self, now: u64, dur: f32, e: Easing) -> f32 {
        if dur <= 0.0 {
            return self.to;
        }
        let p = (now.saturating_sub(self.t0)) as f32 / dur;
        self.from + (self.to - self.from) * ease(e, p)
    }

    fn running(&self, now: u64, dur: f32) -> bool {
        dur > 0.0
            && (self.to - self.from).abs() > f32::EPSILON
            && ((now.saturating_sub(self.t0)) as f32) < dur
    }
}

/// Holds the little state animation needs between frames (phase and hot tweens).
#[derive(Debug, Clone)]
pub struct Animator {
    phase: Phase,
    hot: Vec<Tween>,
    flash_t0: Option<u64>,
    /// Opacity of the wheel for the field: eased towards 1 (wheel shown) or 0.
    fade: Tween,
    flash_ms: f32,
}

impl Default for Animator {
    fn default() -> Self {
        Self::new()
    }
}

impl Animator {
    pub fn new() -> Self {
        Self {
            phase: Phase::Closed,
            hot: Vec::new(),
            flash_t0: None,
            fade: Tween {
                from: 1.0,
                to: 1.0,
                t0: 0,
            },
            flash_ms: 110.0,
        }
    }

    /// Duration of the flash pulse (the core's `tuning.flash_ms`).
    pub fn set_flash_ms(&mut self, ms: u32) {
        self.flash_ms = ms as f32;
    }

    pub fn reset(&mut self) {
        self.phase = Phase::Closed;
        self.hot.clear();
        self.flash_t0 = None;
        self.fade = Tween {
            from: 1.0,
            to: 1.0,
            t0: 0,
        };
    }

    /// Marks the level as shown at rest with slot `hot` lit (a parent wheel in the trail), so
    /// that it does not replay the open animation when it becomes the active wheel again.
    pub fn settle(&mut self, n: usize, hot: Option<usize>, now_ms: u64) {
        self.phase = Phase::Settled;
        self.flash_t0 = None;
        self.hot = (0..n)
            .map(|i| {
                let v = if hot == Some(i) { 1.0 } else { 0.0 };
                Tween {
                    from: v,
                    to: v,
                    t0: now_ms,
                }
            })
            .collect();
    }

    /// Advances to `now_ms` and returns the visual values. `n` is the slot count of the menu.
    pub fn update(
        &mut self,
        view: &DynView,
        n: usize,
        theme: &Theme,
        reduce_motion: bool,
        now_ms: u64,
    ) -> AnimFrame {
        let k = if reduce_motion {
            theme.reduce_motion_scale
        } else {
            1.0
        };
        let open_ms = theme.open_ms * k;
        let close_ms = theme.close_ms * k;
        let lift_ms = theme.lift_ms * k;
        let fade_ms = theme.fade_ms * k;
        let e = theme.easing;

        // Phase transitions.
        let was_closed = matches!(self.phase, Phase::Closed);
        match (view.mode, self.phase) {
            (ViewMode::Closed, _) => {
                self.phase = Phase::Closed;
                self.flash_t0 = None;
            }
            (ViewMode::Closing, Phase::Open { .. } | Phase::Settled | Phase::Closed) => {
                self.phase = Phase::Closing { t0: now_ms };
                self.flash_t0 = Some(now_ms);
            }
            (ViewMode::Closing, Phase::Closing { .. })
            | (_, Phase::Open { .. } | Phase::Settled) => {}
            (_, Phase::Closed | Phase::Closing { .. }) => {
                self.phase = Phase::Open { t0: now_ms };
                self.flash_t0 = None;
            }
        }
        if matches!(self.phase, Phase::Closed) {
            self.hot.clear();
            return AnimFrame {
                slots: vec![SlotAnim::default(); n],
                hub_alpha: 0.0,
                open: 0.0,
                fade: 0.0,
                closed: true,
                animating: false,
            };
        }

        // Hot targets.
        let target_hot = match view.mode {
            ViewMode::Closing => view.flash.or(view.hot),
            _ => view.hot,
        };
        let fresh = was_closed || self.hot.len() != n;
        if self.hot.len() != n {
            self.hot = vec![
                Tween {
                    from: 0.0,
                    to: 0.0,
                    t0: now_ms
                };
                n
            ];
        }
        let mut animating = false;
        for (i, t) in self.hot.iter_mut().enumerate() {
            let to = if target_hot == Some(i) { 1.0 } else { 0.0 };
            if fresh {
                *t = Tween {
                    from: to,
                    to,
                    t0: now_ms,
                };
            } else if (t.to - to).abs() > f32::EPSILON {
                let cur = t.at(now_ms, lift_ms, e);
                *t = Tween {
                    from: cur,
                    to,
                    t0: now_ms,
                };
            }
            animating |= t.running(now_ms, lift_ms);
        }

        // Wheel visibility for the field.
        let fade_to = if view.wheel_visible { 1.0 } else { 0.0 };
        if fresh {
            self.fade = Tween {
                from: fade_to,
                to: fade_to,
                t0: now_ms,
            };
        } else if (self.fade.to - fade_to).abs() > f32::EPSILON {
            self.fade = Tween {
                from: self.fade.at(now_ms, fade_ms, e),
                to: fade_to,
                t0: now_ms,
            };
        }
        animating |= self.fade.running(now_ms, fade_ms);
        let fade = self.fade.at(now_ms, fade_ms, e);

        // Open / closing envelope.
        let (open, closing_q) = match self.phase {
            Phase::Open { t0 } => {
                let t = now_ms.saturating_sub(t0) as f32;
                if open_ms > 0.0 && t < open_ms {
                    animating = true;
                    (ease(e, t / open_ms), None)
                } else {
                    (1.0, None)
                }
            }
            Phase::Closing { t0 } => {
                let q = if close_ms <= 0.0 {
                    1.0
                } else {
                    now_ms.saturating_sub(t0) as f32 / close_ms
                };
                // The wheel was fully open when the choice was made.
                (1.0, Some(q.clamp(0.0, 1.0)))
            }
            Phase::Settled | Phase::Closed => (1.0, None),
        };
        let flash_t = self.flash_t0.map(|t0| now_ms.saturating_sub(t0) as f32);
        let mut slots = Vec::with_capacity(n);
        for i in 0..n {
            let mut s = SlotAnim {
                alpha: 1.0,
                hot: self.hot[i].at(now_ms, lift_ms, e),
                flash: 0.0,
                accent: Accent::None,
            };
            if target_hot == Some(i) {
                s.accent = if closing_q.is_some() {
                    Accent::Fire
                } else {
                    Accent::Grow(view.hot_progress.clamp(0.0, 1.0))
                };
            }
            if let Some(q) = closing_q {
                let chosen = view.flash == Some(i);
                if !chosen {
                    s.alpha *= 1.0 - ease(e, q);
                }
                if chosen && let Some(ft) = flash_t {
                    s.flash = flash_curve(ft, self.flash_ms * k);
                }
            }
            slots.push(s);
        }
        if let Some(q) = closing_q {
            if q < 1.0 {
                animating = true;
            }
            if let Some(ft) = flash_t
                && ft < self.flash_ms * k
            {
                animating = true;
            }
        }
        let hub_alpha = match closing_q {
            Some(q) => 1.0 - ease(e, q),
            None => 1.0,
        };
        AnimFrame {
            slots,
            hub_alpha,
            open,
            fade,
            closed: false,
            animating,
        }
    }
}

/// Flash pulse: rises to 1 in 45 ms, settles to 0.55 by `dur`.
pub fn flash_curve(t: f32, dur: f32) -> f32 {
    if dur <= 0.0 {
        return FLASH_HOLD;
    }
    let rise = FLASH_RISE_MS.min(dur * 0.4);
    if t < rise {
        (t / rise).clamp(0.0, 1.0)
    } else {
        let q = ((t - rise) / (dur - rise).max(1.0)).clamp(0.0, 1.0);
        1.0 - (1.0 - FLASH_HOLD) * q
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_view() -> DynView {
        DynView {
            mode: ViewMode::Hold,
            wheel_visible: true,
            ..DynView::default()
        }
    }

    #[test]
    fn easing_endpoints_and_monotone() {
        for e in [Easing::Out, Easing::Linear] {
            assert!(ease(e, 0.0).abs() < 1e-3);
            assert!((ease(e, 1.0) - 1.0).abs() < 1e-3);
            let mut prev = 0.0;
            for k in 0..=20 {
                let v = ease(e, k as f32 / 20.0);
                assert!(v + 1e-4 >= prev);
                prev = v;
            }
        }
    }

    #[test]
    fn lift_and_open_transforms() {
        assert!((lift_scale(0.0) - 1.0).abs() < 1e-6);
        assert!((lift_scale(1.0) - 1.04).abs() < 1e-6);
        assert!((lift_scale(5.0) - 1.04).abs() < 1e-6);
        assert!((open_scale_at(0.94, 0.0) - 0.94).abs() < 1e-6);
        assert!((open_scale_at(0.94, 1.0) - 1.0).abs() < 1e-6);
        assert!((open_scale_at(0.94, 0.5) - 0.97).abs() < 1e-6);
    }

    #[test]
    fn open_is_one_ramp_for_the_whole_wheel_and_ends_at_open_ms() {
        let th = Theme::default();
        let mut a = Animator::new();
        let v = open_view();
        let f0 = a.update(&v, 8, &th, false, 1000);
        assert!(f0.animating && !f0.closed);
        assert!(f0.open < 0.01);
        // every sector is at full strength: the wheel animates as one picture
        assert!(f0.slots.iter().all(|s| (s.alpha - 1.0).abs() < 1e-6));
        let f60 = a.update(&v, 8, &th, false, 1060);
        assert!(f60.open > 0.3 && f60.open < 1.0);
        let f119 = a.update(&v, 8, &th, false, 1119);
        assert!(f119.animating);
        let f120 = a.update(&v, 8, &th, false, 1120);
        assert!(!f120.animating);
        assert!((f120.open - 1.0).abs() < 1e-6);
    }

    #[test]
    fn open_ms_zero_shows_the_wheel_at_once() {
        let th = Theme {
            open_ms: 0.0,
            ..Theme::default()
        };
        let mut a = Animator::new();
        let f = a.update(&open_view(), 4, &th, false, 10);
        assert!(!f.animating && (f.open - 1.0).abs() < 1e-6);
    }

    #[test]
    fn hot_tween_takes_lift_ms_and_starts_from_current() {
        let th = Theme::default();
        let mut a = Animator::new();
        let mut v = open_view();
        v.hot = Some(1);
        a.update(&v, 4, &th, false, 0);
        let f = a.update(&v, 4, &th, false, 500);
        assert!((f.slots[1].hot - 1.0).abs() < 1e-3);
        assert!(!f.animating);
        v.hot = Some(2);
        let f = a.update(&v, 4, &th, false, 500);
        assert!((f.slots[1].hot - 1.0).abs() < 1e-3);
        let f = a.update(&v, 4, &th, false, 550);
        assert!(f.animating);
        assert!(f.slots[1].hot < 1.0 && f.slots[1].hot > 0.0);
        assert!(f.slots[2].hot > 0.0 && f.slots[2].hot < 1.0);
        let f = a.update(&v, 4, &th, false, 620);
        assert!(!f.animating);
        assert!((f.slots[2].hot - 1.0).abs() < 1e-3 && f.slots[1].hot.abs() < 1e-3);
    }

    #[test]
    fn accent_follows_the_pointer_progress_and_fires_on_closing() {
        let th = Theme::default();
        let mut a = Animator::new();
        let mut v = open_view();
        v.hot = Some(1);
        v.hot_progress = 0.4;
        a.update(&v, 4, &th, false, 0);
        let f = a.update(&v, 4, &th, false, 500);
        assert_eq!(f.slots[1].accent, Accent::Grow(0.4));
        assert_eq!(f.slots[0].accent, Accent::None);
        v.hot = None;
        assert_eq!(
            a.update(&v, 4, &th, false, 501).slots[1].accent,
            Accent::None
        );
        v.hot = Some(1);
        v.mode = ViewMode::Closing;
        v.flash = Some(1);
        assert_eq!(
            a.update(&v, 4, &th, false, 600).slots[1].accent,
            Accent::Fire
        );
    }

    #[test]
    fn closing_flashes_chosen_and_fades_others() {
        let th = Theme::default();
        let mut a = Animator::new();
        let mut v = open_view();
        v.hot = Some(0);
        a.update(&v, 4, &th, false, 0);
        a.update(&v, 4, &th, false, 500);
        v.mode = ViewMode::Closing;
        v.flash = Some(0);
        let f = a.update(&v, 4, &th, false, 600);
        assert!(f.animating);
        let f = a.update(&v, 4, &th, false, 645);
        assert!(f.slots[0].flash > 0.95);
        assert!(f.slots[1].alpha < 1.0);
        assert!((f.slots[0].alpha - 1.0).abs() < 1e-3);
        let f = a.update(&v, 4, &th, false, 800);
        assert!(!f.animating);
        assert!(f.slots[2].alpha < 0.01);
        v.mode = ViewMode::Closed;
        assert!(a.update(&v, 4, &th, false, 900).closed);
    }

    #[test]
    fn the_wheel_fades_out_for_the_field_and_back_in() {
        let th = Theme::default();
        let mut a = Animator::new();
        let mut v = open_view();
        a.update(&v, 4, &th, false, 0);
        a.update(&v, 4, &th, false, 500);
        v.wheel_visible = false;
        let f = a.update(&v, 4, &th, false, 600);
        assert!(f.animating && f.fade > 0.99);
        let f = a.update(&v, 4, &th, false, 670);
        assert!(f.fade < 0.9 && f.fade > 0.0 && f.animating);
        let f = a.update(&v, 4, &th, false, 740);
        assert!(!f.animating && f.fade < 0.01);
        // back: fades in again from where it stood
        v.wheel_visible = true;
        let f = a.update(&v, 4, &th, false, 800);
        assert!(f.fade < 0.01 && f.animating);
        let f = a.update(&v, 4, &th, false, 870);
        assert!(f.fade > 0.1 && f.fade < 1.0);
        let f = a.update(&v, 4, &th, false, 940);
        assert!(!f.animating && f.fade > 0.99);
    }

    #[test]
    fn fade_ms_zero_switches_at_once() {
        let th = Theme {
            fade_ms: 0.0,
            ..Theme::default()
        };
        let mut a = Animator::new();
        let mut v = open_view();
        a.update(&v, 4, &th, false, 0);
        v.wheel_visible = false;
        let f = a.update(&v, 4, &th, false, 500);
        assert!(f.fade < 1e-6 && !f.animating);
    }

    #[test]
    fn reduce_motion_shortens() {
        let th = Theme::default();
        let mut a = Animator::new();
        let v = open_view();
        a.update(&v, 8, &th, true, 0);
        assert!(!a.update(&v, 8, &th, true, 31).animating);
    }
}

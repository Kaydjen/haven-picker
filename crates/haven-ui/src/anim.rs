//! Animation as pure functions of time. The view carries targets only; this module turns
//! `(targets, now_ms)` into the visual values of one frame (Q26): open = fade + sector stagger +
//! a small radial inward offset (no whole-wheel scaling), hot pop and colour transition, flash on
//! select, fade-out on close. The caller passes the clock; nothing here reads one.

use haven_api::{DynView, ViewMode};

use crate::theme::{Easing, Theme};

/// Stagger between neighbouring sectors, milliseconds.
pub const STAGGER_STEP_MS: f32 = 14.0;
/// The whole stagger (delay of the last sector) never exceeds this.
pub const STAGGER_CAP_MS: f32 = 60.0;
/// Radial offset at the start of the open animation, logical pixels, inward.
pub const OPEN_OFFSET_PX: f32 = 10.0;
/// Pop of the hot slot outward, logical pixels (baked into the hot layer).
pub const HOT_POP_PX: f32 = 6.0;
const FLASH_RISE_MS: f32 = 45.0;
const FLASH_HOLD: f32 = 0.55;

/// Delay between sectors for `n` slots: `min(14, 60 / (n - 1))`.
pub fn stagger_step(n: usize) -> f32 {
    if n <= 1 {
        0.0
    } else {
        STAGGER_STEP_MS.min(STAGGER_CAP_MS / (n - 1) as f32)
    }
}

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

/// Visual values of one slot for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SlotAnim {
    /// Opacity of the whole sector, `0..=1`.
    pub alpha: f32,
    /// Remaining inward offset as a fraction of [`OPEN_OFFSET_PX`], `1` at the start, `0` at rest.
    pub inward: f32,
    /// Hot look amount, `0..=1`: cross-fade between the normal and the hot layer.
    pub hot: f32,
    /// Flash amount, `0..=1`.
    pub flash: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AnimFrame {
    pub slots: Vec<SlotAnim>,
    pub hub_alpha: f32,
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
                    inward: 0.0,
                    hot: if hot == Some(i) { 1.0 } else { 0.0 },
                    flash: 0.0,
                })
                .collect(),
            hub_alpha: 1.0,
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
        dur > 0.0 && ((now.saturating_sub(self.t0)) as f32) < dur
    }
}

/// Holds the little state animation needs between frames (phase and hot tweens).
#[derive(Debug, Clone)]
pub struct Animator {
    phase: Phase,
    hot: Vec<Tween>,
    flash_t0: Option<u64>,
    /// Search mode began here: the panel takes the wheel's place and the wheel fades out.
    search_t0: Option<u64>,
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
            search_t0: None,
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
        self.search_t0 = None;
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
        let hover_ms = theme.hover_ms * k;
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
                let cur = t.at(now_ms, hover_ms, e);
                *t = Tween {
                    from: cur,
                    to,
                    t0: now_ms,
                };
            }
            animating |= t.running(now_ms, hover_ms);
        }

        // Open / closing envelope per slot.
        let step = stagger_step(n) * k;
        let last_delay = step * n.saturating_sub(1) as f32;
        let slot_dur = (open_ms - last_delay).max(1.0);
        let mut slots = Vec::with_capacity(n);
        let (open_t, closing_q) = match self.phase {
            Phase::Open { t0 } => (now_ms.saturating_sub(t0) as f32, None),
            Phase::Closing { t0 } => {
                let q = if close_ms <= 0.0 {
                    1.0
                } else {
                    now_ms.saturating_sub(t0) as f32 / close_ms
                };
                // The wheel was fully open when the choice was made.
                (open_ms + 1.0, Some(q.clamp(0.0, 1.0)))
            }
            Phase::Settled => (1.0e9, None),
            Phase::Closed => (0.0, None),
        };
        if open_ms > 0.0 && open_t < open_ms {
            animating = true;
        }
        if view.mode == ViewMode::Search {
            self.search_t0.get_or_insert(now_ms);
        } else {
            self.search_t0 = None;
        }
        let search_k = self.search_t0.map(|t0| {
            let q = if close_ms <= 0.0 {
                1.0
            } else {
                (now_ms.saturating_sub(t0) as f32 / close_ms).clamp(0.0, 1.0)
            };
            if q < 1.0 {
                animating = true;
            }
            1.0 - ease(e, q)
        });
        let flash_t = self.flash_t0.map(|t0| now_ms.saturating_sub(t0) as f32);
        for i in 0..n {
            let (alpha, inward) = if open_ms <= 0.0 {
                (1.0, 0.0)
            } else {
                let p = ((open_t - i as f32 * step) / slot_dur).clamp(0.0, 1.0);
                let ep = ease(e, p);
                (ep, 1.0 - ep)
            };
            let mut s = SlotAnim {
                alpha,
                inward,
                hot: self.hot[i].at(now_ms, hover_ms, e),
                flash: 0.0,
            };
            if let Some(q) = closing_q {
                let chosen = view.flash == Some(i);
                if !chosen {
                    s.alpha *= 1.0 - ease(e, q);
                }
                if chosen && let Some(ft) = flash_t {
                    s.flash = flash_curve(ft, self.flash_ms * k);
                }
            }
            if let Some(k) = search_k {
                s.alpha *= k;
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
            None => slots.first().map_or(1.0, |s| s.alpha),
        };
        AnimFrame {
            slots,
            hub_alpha,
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
            ..DynView::default()
        }
    }

    #[test]
    fn stagger_is_capped_at_60_ms() {
        for n in 1..=12 {
            let total = stagger_step(n) * n.saturating_sub(1) as f32;
            assert!(total <= STAGGER_CAP_MS + 1e-3, "n={n} total={total}");
        }
        assert!((stagger_step(4) - 14.0).abs() < 1e-4);
        assert!((stagger_step(5) - 14.0).abs() < 1e-4);
        assert!((stagger_step(12) - 60.0 / 11.0).abs() < 1e-4);
        assert!((stagger_step(8) * 7.0 - 60.0).abs() < 1e-3);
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
    fn open_staggers_and_ends_at_open_ms() {
        let th = Theme::default();
        let mut a = Animator::new();
        let v = open_view();
        let f0 = a.update(&v, 8, &th, false, 1000);
        assert!(f0.animating && !f0.closed);
        assert!(f0.slots[0].alpha < 0.01);
        assert!((f0.slots[7].inward - 1.0).abs() < 1e-3);
        // At 40 ms the first sectors are further along than the last.
        let f40 = a.update(&v, 8, &th, false, 1040);
        assert!(f40.slots[0].alpha > f40.slots[3].alpha);
        assert!(f40.slots[3].alpha > f40.slots[7].alpha);
        assert!(f40.slots[7].alpha < 0.01);
        // Done exactly at open_ms.
        let f159 = a.update(&v, 8, &th, false, 1159);
        assert!(f159.animating);
        let f160 = a.update(&v, 8, &th, false, 1160);
        assert!(!f160.animating);
        assert!(
            f160.slots
                .iter()
                .all(|s| (s.alpha - 1.0).abs() < 1e-3 && s.inward.abs() < 1e-3)
        );
    }

    #[test]
    fn hot_tween_takes_hover_ms_and_starts_from_current() {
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
        let f = a.update(&v, 4, &th, false, 600);
        assert!(!f.animating);
        assert!((f.slots[2].hot - 1.0).abs() < 1e-3 && f.slots[1].hot.abs() < 1e-3);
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
    fn search_fades_the_wheel_out() {
        let th = Theme::default();
        let mut a = Animator::new();
        let mut v = open_view();
        a.update(&v, 4, &th, false, 0);
        a.update(&v, 4, &th, false, 500);
        v.mode = ViewMode::Search;
        let f = a.update(&v, 4, &th, false, 600);
        assert!(f.animating && f.slots[0].alpha > 0.9);
        let f = a.update(&v, 4, &th, false, 660);
        assert!(f.slots[0].alpha < 0.9 && f.hub_alpha < 0.9);
        let f = a.update(&v, 4, &th, false, 800);
        assert!(!f.animating && f.slots[0].alpha < 0.01 && f.hub_alpha < 0.01);
    }

    #[test]
    fn reduce_motion_shortens() {
        let th = Theme::default();
        let mut a = Animator::new();
        let v = open_view();
        a.update(&v, 8, &th, true, 0);
        assert!(!a.update(&v, 8, &th, true, 41).animating);
    }
}

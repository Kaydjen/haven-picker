//! Pure geometry: slot spans from weights, angle to slot, monitor and pointer-source choice.

use haven_api::config::{AppRule, PointerMode, PointerSource, Tuning};
use haven_api::{
    AngleSpan, Capabilities, ForegroundInfo, FullscreenKind, MonitorInfo, Point, Rect, Vector,
};

/// Outer radius of a wheel in logical pixels when the menu does not set one.
pub const DEFAULT_OUTER_RADIUS: f32 = 170.0;

/// Depth of the semicircle of a folder, logical pixels at wheel scale 1.
pub const BAND_DEPTH: f32 = 76.0;

pub use haven_api::BAND_APART;

/// Clamp of the radial depth factor of a cell (`height` in the file), as it is drawn.
const HEIGHT_RANGE: (f32, f32) = (0.5, 1.2);

/// How far out the cells of a wheel with this ring reach: its outer radius, or further where a
/// cell is longer than the ring is deep.
pub fn cell_reach(ring: (f32, f32), heights: impl Iterator<Item = f32>) -> f32 {
    let (inner, outer) = ring;
    heights
        .map(|h| inner + (outer - inner) * h.clamp(HEIGHT_RANGE.0, HEIGHT_RANGE.1))
        .fold(outer, f32::max)
}

/// The spans of a semicircle whose middle is at `middle` degrees.
pub fn band_spans(weights: &[f32], middle: f32) -> Vec<AngleSpan> {
    let first = slot_spans(weights, 0.0, 180.0)
        .first()
        .map_or(0.0, |s| s.end - s.start);
    slot_spans(weights, middle - 90.0 + first / 2.0, 180.0)
}

/// Smallest angular weight; keeps a zero or broken weight from collapsing a slot.
const MIN_WEIGHT: f32 = 0.01;

/// Angular spans of the slots. `start_angle` is the direction (degrees clockwise from up) of the
/// centre of the first slot; `sweep` is the total arc; widths follow the weights.
pub fn slot_spans(weights: &[f32], start_angle: f32, sweep: f32) -> Vec<AngleSpan> {
    if weights.is_empty() {
        return Vec::new();
    }
    let ws: Vec<f32> = weights
        .iter()
        .map(|w| {
            if w.is_finite() {
                w.max(MIN_WEIGHT)
            } else {
                1.0
            }
        })
        .collect();
    let total: f32 = ws.iter().sum();
    let widths: Vec<f32> = ws.iter().map(|w| sweep * w / total).collect();
    let mut at = (start_angle - widths[0] / 2.0).rem_euclid(360.0);
    widths
        .iter()
        .map(|w| {
            let span = AngleSpan {
                start: at,
                end: at + w,
            };
            at += w;
            span
        })
        .collect()
}

/// The slot an angle falls into, `None` in the gap of a partial sweep. Total: every angle maps to
/// exactly one slot or none, and the result does not depend on how the angle is wrapped.
pub fn slot_at(spans: &[AngleSpan], angle: f32) -> Option<usize> {
    let first = spans.first()?;
    let last = spans.last()?;
    let sweep = last.end - first.start;
    let rel = (angle - first.start).rem_euclid(360.0);
    if rel >= sweep {
        return None;
    }
    spans
        .iter()
        .position(|s| rel < s.end - first.start)
        .or(Some(spans.len() - 1))
}

/// The monitor holding `p`; else the primary; else the first; else a 1080p stand-in so the core
/// never has to refuse an open.
pub fn pick_monitor(monitors: &[MonitorInfo], p: Option<Point>) -> MonitorInfo {
    if let Some(p) = p
        && let Some(m) = monitors.iter().find(|m| m.rect.contains(p))
    {
        return m.clone();
    }
    monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| monitors.first())
        .cloned()
        .unwrap_or_else(|| MonitorInfo {
            id: haven_api::MonitorId(0),
            rect: Rect::new(0.0, 0.0, 1920.0, 1080.0),
            work_area: Rect::new(0.0, 0.0, 1920.0, 1080.0),
            dpi_scale: haven_api::DpiScale(1.0),
            refresh_hz: 60,
            primary: true,
        })
}

/// Cursor deltas or Raw Input deltas (design 4.3). `auto`: cursor, except over a fullscreen or
/// borderless foreground or for an app listed with `pointer = "raw"`. Without raw input the
/// answer is always the cursor.
pub fn choose_pointer_mode(
    tuning: &Tuning,
    caps: &Capabilities,
    fg: &ForegroundInfo,
    rule: Option<&AppRule>,
    blind: bool,
) -> PointerMode {
    if !caps.raw_input {
        return PointerMode::Cursor;
    }
    if blind {
        return PointerMode::Raw;
    }
    match tuning.pointer_source {
        PointerSource::Cursor => PointerMode::Cursor,
        PointerSource::Raw => PointerMode::Raw,
        PointerSource::Auto => match rule.and_then(|r| r.pointer) {
            Some(mode) => mode,
            None if fg.fullscreen != FullscreenKind::None => PointerMode::Raw,
            None => PointerMode::Cursor,
        },
    }
}

/// Edge rule of the `auto` source (design 4.3): on an axis where the edge of a monitor stops the
/// cursor (`stuck`: across, down) while the mouse goes on, the tick uses the raw delta times the
/// pointer-speed factor, otherwise the cursor delta. In the tick that reaches the edge the cursor
/// still went a part of the way: the longer of the two counts.
pub fn edge_rule_delta(cursor: Vector, raw: Vector, stuck: (bool, bool), factor: f32) -> Vector {
    let axis = |cursor: f32, raw: f32, stuck: bool| {
        let raw = raw * factor;
        if stuck && raw.abs() > cursor.abs() { raw } else { cursor }
    };
    Vector::new(
        axis(cursor.dx, raw.dx, stuck.0),
        axis(cursor.dy, raw.dy, stuck.1),
    )
}

/// True when `p` sits on the border of `monitor` (one pixel tolerance).
pub fn at_monitor_edge(monitor: &Rect, p: Point) -> bool {
    p.x <= monitor.x + 1.0
        || p.y <= monitor.y + 1.0
        || p.x >= monitor.right() - 2.0
        || p.y >= monitor.bottom() - 2.0
}

/// How far a pointer at `dist` from the origin has gone from the dead zone edge (`dead`) to the
/// launch distance (`launch`): 0 inside the dead zone, 1 at or past the launch point.
pub fn launch_progress(dist: f32, dead: f32, launch: f32) -> f32 {
    let span = launch - dead;
    if span <= f32::EPSILON {
        return if dist >= launch { 1.0 } else { 0.0 };
    }
    ((dist - dead) / span).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_progress_runs_from_dead_zone_to_launch_point() {
        assert!(launch_progress(10.0, 25.0, 100.0).abs() < 1e-6);
        assert!(launch_progress(25.0, 25.0, 100.0).abs() < 1e-6);
        assert!((launch_progress(62.5, 25.0, 100.0) - 0.5).abs() < 1e-6);
        assert!((launch_progress(100.0, 25.0, 100.0) - 1.0).abs() < 1e-6);
        assert!((launch_progress(400.0, 25.0, 100.0) - 1.0).abs() < 1e-6);
        // the dead zone reaches the launch point: a step, never a division by zero
        assert!(launch_progress(30.0, 40.0, 40.0).abs() < 1e-6);
        assert!((launch_progress(40.0, 40.0, 40.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn equal_weights_centre_first_slot_on_start() {
        let spans = slot_spans(&[1.0; 4], 0.0, 360.0);
        assert_eq!(spans.len(), 4);
        assert!((spans[0].start - 315.0).abs() < 1e-3);
        assert!((spans[0].end - 405.0).abs() < 1e-3);
        assert_eq!(slot_at(&spans, 0.0), Some(0));
        assert_eq!(slot_at(&spans, 90.0), Some(1));
        assert_eq!(slot_at(&spans, 180.0), Some(2));
        assert_eq!(slot_at(&spans, 270.0), Some(3));
        assert_eq!(slot_at(&spans, 359.9), Some(0));
    }

    #[test]
    fn weights_change_widths() {
        let spans = slot_spans(&[2.0, 1.0, 1.0], 0.0, 360.0);
        assert!((spans[0].end - spans[0].start - 180.0).abs() < 1e-3);
        assert!((spans[1].end - spans[1].start - 90.0).abs() < 1e-3);
        assert_eq!(slot_at(&spans, 80.0), Some(0));
        assert_eq!(slot_at(&spans, 100.0), Some(1));
    }

    #[test]
    fn partial_sweep_has_a_gap() {
        let spans = slot_spans(&[1.0, 1.0], 90.0, 180.0);
        assert_eq!(slot_at(&spans, 90.0), Some(0));
        assert_eq!(slot_at(&spans, 180.0), Some(1));
        assert_eq!(slot_at(&spans, 300.0), None);
    }

    #[test]
    fn slot_at_is_total_and_stable_under_wrapping() {
        let spans = slot_spans(&[1.0, 2.0, 0.5, 1.0, 1.0], 37.0, 360.0);
        let mut a = -720.0_f32;
        while a < 720.0 {
            let r = slot_at(&spans, a);
            assert!(r.is_some());
            assert_eq!(r, slot_at(&spans, a + 360.0), "angle {a}");
            a += 0.7;
        }
    }

    #[test]
    fn broken_weights_do_not_collapse() {
        let spans = slot_spans(&[0.0, f32::NAN, -3.0, 1.0], 0.0, 360.0);
        assert!(spans.iter().all(|s| s.end > s.start));
    }

    #[test]
    fn pointer_mode_rules() {
        let caps = Capabilities::default();
        let tuning = Tuning::default();
        let desktop = ForegroundInfo::default();
        let game = ForegroundInfo {
            fullscreen: FullscreenKind::Borderless,
            ..ForegroundInfo::default()
        };
        assert_eq!(
            choose_pointer_mode(&tuning, &caps, &desktop, None, false),
            PointerMode::Cursor
        );
        assert_eq!(
            choose_pointer_mode(&tuning, &caps, &game, None, false),
            PointerMode::Raw
        );
        let rule = AppRule {
            pointer: Some(PointerMode::Raw),
            ..AppRule::default()
        };
        assert_eq!(
            choose_pointer_mode(&tuning, &caps, &desktop, Some(&rule), false),
            PointerMode::Raw
        );
        let no_raw = Capabilities {
            raw_input: false,
            ..caps
        };
        assert_eq!(
            choose_pointer_mode(&tuning, &no_raw, &game, None, false),
            PointerMode::Cursor
        );
        assert_eq!(
            choose_pointer_mode(&tuning, &caps, &desktop, None, true),
            PointerMode::Raw
        );
    }

    #[test]
    fn edge_rule_uses_raw_when_pinned() {
        let c = Vector::new(0.0, 0.0);
        let r = Vector::new(4.0, -2.0);
        assert_eq!(edge_rule_delta(c, r, (false, false), 2.0), c);
        assert_eq!(edge_rule_delta(c, r, (true, true), 2.0), Vector::new(8.0, -4.0));
        // Sliding down along the right edge: only the way across is missing.
        let sliding = Vector::new(0.0, 9.0);
        let push = Vector::new(4.0, 5.0);
        assert_eq!(edge_rule_delta(sliding, push, (true, false), 2.0), Vector::new(8.0, 9.0));
        // The tick that reaches the edge is not cut short, nor made shorter by a slow factor.
        let last = Vector::new(3.0, 0.0);
        assert_eq!(edge_rule_delta(last, r, (true, false), 2.0).dx, 8.0);
        assert_eq!(edge_rule_delta(last, r, (true, false), 0.5).dx, 3.0);
        let m = Rect::new(0.0, 0.0, 100.0, 100.0);
        assert!(at_monitor_edge(&m, Point::new(99.0, 50.0)));
        assert!(!at_monitor_edge(&m, Point::new(50.0, 50.0)));
    }
}

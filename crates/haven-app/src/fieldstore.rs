//! Saved fields come back on the screens of today: a field whose monitor is gone (or whose place
//! is off every monitor) moves to the main monitor.

use haven_api::{FieldsSnapshot, MonitorInfo, Point};

/// The monitor a field belongs to is named by its id in the saved file.
pub fn monitor_name(m: &MonitorInfo) -> String {
    m.id.0.to_string()
}

/// Margin kept between a moved field and the edge of the work area.
const MARGIN: f32 = 24.0;

/// Moves the fields that are no longer on a monitor to the main one (top-left of its work area,
/// each next one a little lower so they do not hide each other).
pub fn fit_to_monitors(mut snap: FieldsSnapshot, monitors: &[MonitorInfo]) -> FieldsSnapshot {
    let Some(main) = monitors.iter().find(|m| m.primary).or_else(|| monitors.first()) else {
        return snap;
    };
    let mut moved = 0.0_f32;
    for f in &mut snap.pinned {
        let on_known = f.monitor.is_empty()
            || monitors.iter().any(|m| monitor_name(m) == f.monitor);
        let visible = monitors.iter().any(|m| m.rect.contains(f.pos));
        if on_known && visible {
            continue;
        }
        f.pos = Point::new(
            main.work_area.x + MARGIN,
            main.work_area.y + MARGIN + moved * 56.0,
        );
        f.monitor = monitor_name(main);
        moved += 1.0;
    }
    snap
}

#[cfg(test)]
mod tests {
    use super::*;
    use haven_api::{DpiScale, FieldId, MonitorId, PinnedField, Rect};

    fn monitor(id: u32, x: f32, primary: bool) -> MonitorInfo {
        MonitorInfo {
            id: MonitorId(id.into()),
            rect: Rect::new(x, 0.0, 1920.0, 1080.0),
            work_area: Rect::new(x, 0.0, 1920.0, 1040.0),
            dpi_scale: DpiScale(1.0),
            refresh_hz: 60,
            primary,
        }
    }

    fn field(id: u64, x: f32, monitor: &str) -> PinnedField {
        PinnedField {
            id: FieldId(id),
            text: format!("t{id}"),
            pos: Point::new(x, 300.0),
            monitor: monitor.into(),
        }
    }

    #[test]
    fn fields_on_a_present_monitor_stay_and_lost_ones_go_to_the_main_monitor() {
        let monitors = [monitor(1, 0.0, true), monitor(2, 1920.0, false)];
        let snap = FieldsSnapshot {
            menu_text: String::new(),
            pinned: vec![field(1, 2100.0, "2"), field(2, 3000.0, "7"), field(3, 5000.0, "")],
            next_id: 4,
        };
        let out = fit_to_monitors(snap.clone(), &monitors);
        assert_eq!(out.pinned[0], snap.pinned[0]);
        assert!(out.pinned[1].pos.x < 1920.0 && out.pinned[1].monitor == "1");
        assert!(out.pinned[2].pos.x < 1920.0);
        assert!(out.pinned[2].pos.y > out.pinned[1].pos.y, "moved fields do not overlap");
        assert_eq!(out.pinned[1].text, "t2");
        // the second monitor is gone
        let out = fit_to_monitors(snap, &monitors[..1]);
        assert!(out.pinned.iter().all(|f| f.pos.x < 1920.0));
    }
}

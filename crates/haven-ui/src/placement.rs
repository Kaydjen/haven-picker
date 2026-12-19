//! Where the field and its result list go on the monitor. Pure maths in physical pixels of the
//! virtual desktop, so it is tested without a window.

use haven_api::{FieldPlace, Point, Rect};

/// Rows the list must be able to show below the field, or it goes above.
pub const MIN_ROWS: usize = 4;

/// What the placement depends on.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaceInput {
    pub place: FieldPlace,
    /// Centre of the wheel.
    pub centre: Point,
    /// Half of the wheel window side: the field below the wheel starts past it.
    pub wheel_extent: f32,
    /// Work area of the monitor.
    pub work: Rect,
    /// Field width and height.
    pub field: (f32, f32),
    /// Rows the list would show if it had room.
    pub rows_wanted: usize,
    pub row_h: f32,
    /// Padding inside the list, top and bottom each.
    pub list_pad: f32,
    pub gap_below: f32,
    pub gap_above: f32,
    /// Space between the wheel and a field below it.
    pub wheel_gap: f32,
}

/// The answer: the field rectangle, the side of the list and the rows that fit.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub field: Rect,
    pub above: bool,
    pub rows: usize,
}

fn clamp(v: f32, lo: f32, hi: f32) -> f32 {
    v.max(lo).min(hi.max(lo))
}

fn fit(room: f32, i: &PlaceInput) -> usize {
    if room <= 2.0 * i.list_pad || i.row_h <= 0.0 {
        return 0;
    }
    (((room - 2.0 * i.list_pad) / i.row_h).floor() as usize).min(i.rows_wanted)
}

/// Decides the side and row count of the list for a field already placed at `field_pos`
/// (for instance after the user dragged the unpinned panel).
pub fn place_at(i: &PlaceInput, field_pos: Point) -> Placed {
    let (w, h) = i.field;
    let field = Rect::new(field_pos.x, field_pos.y, w, h);
    if i.rows_wanted == 0 {
        return Placed { field, above: false, rows: 0 };
    }
    let below_room = i.work.bottom() - field.bottom() - i.gap_below;
    let above_room = field.y - i.gap_above - i.work.y;
    let need = 2.0 * i.list_pad + i.row_h * i.rows_wanted.min(MIN_ROWS) as f32;
    let above = below_room < need && above_room > below_room;
    let rows = if above { fit(above_room, i) } else { fit(below_room, i) };
    Placed { field, above, rows }
}

/// Places the field by `place` and decides the side of the list: below, unless the field and
/// [`MIN_ROWS`] rows do not fit under it (then above, when that gives more room).
pub fn place(i: &PlaceInput) -> Placed {
    let (w, h) = i.field;
    let w = w.min(i.work.w);
    let x = clamp(i.centre.x - w / 2.0, i.work.x, i.work.right() - w);
    let y = match i.place {
        FieldPlace::OverWheel => i.centre.y - h / 2.0,
        FieldPlace::BelowWheel => i.centre.y + i.wheel_extent + i.wheel_gap,
        FieldPlace::TopThird => i.work.y + i.work.h / 6.0 - h / 2.0,
        FieldPlace::Centre => i.work.y + i.work.h / 2.0 - h / 2.0,
    };
    let x = if matches!(i.place, FieldPlace::TopThird | FieldPlace::Centre) {
        clamp(i.work.x + (i.work.w - w) / 2.0, i.work.x, i.work.right() - w)
    } else {
        x
    };
    let y = clamp(y, i.work.y, i.work.bottom() - h);
    let mut clamped = i.clone();
    clamped.field = (w, h);
    place_at(&clamped, Point::new(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(place: FieldPlace, cy: f32) -> PlaceInput {
        PlaceInput {
            place,
            centre: Point::new(960.0, cy),
            wheel_extent: 165.0,
            work: Rect::new(0.0, 0.0, 1920.0, 1040.0),
            field: (560.0, 52.0),
            rows_wanted: 8,
            row_h: 46.0,
            list_pad: 6.0,
            gap_below: 1.0,
            gap_above: 8.0,
            wheel_gap: 12.0,
        }
    }

    #[test]
    fn over_wheel_is_centred_on_the_wheel() {
        let p = place(&input(FieldPlace::OverWheel, 500.0));
        assert_eq!(p.field, Rect::new(680.0, 474.0, 560.0, 52.0));
        assert!(!p.above);
        assert_eq!(p.rows, 8);
    }

    #[test]
    fn below_wheel_starts_under_the_ring() {
        let p = place(&input(FieldPlace::BelowWheel, 300.0));
        assert_eq!(p.field.y, 300.0 + 165.0 + 12.0);
        assert!(!p.above);
    }

    #[test]
    fn top_third_is_centred_horizontally_in_the_top_sixth_line() {
        let mut i = input(FieldPlace::TopThird, 0.0);
        i.centre = Point::new(100.0, 100.0);
        let p = place(&i);
        assert_eq!(p.field.x, 680.0);
        assert!((p.field.y + 26.0 - 1040.0 / 6.0).abs() < 0.01);
    }

    #[test]
    fn the_list_goes_up_only_when_four_rows_do_not_fit_below() {
        // field bottom 1040 - 52 - 40 = 948 -> 1000; room below 40
        let p = place(&input(FieldPlace::OverWheel, 1000.0));
        assert!(p.above, "{p:?}");
        assert_eq!(p.rows, 8);
        // exactly four rows plus padding fit below: stays below with 4 rows
        let mut i = input(FieldPlace::OverWheel, 0.0);
        let need = 12.0 + 4.0 * 46.0 + 1.0;
        i.centre.y = 1040.0 - 26.0 - need;
        let p = place(&i);
        assert!(!p.above, "{p:?}");
        assert_eq!(p.rows, 4);
        i.centre.y += 1.0;
        assert!(place(&i).above);
    }

    #[test]
    fn rows_are_limited_by_the_room_and_the_wish() {
        let mut i = input(FieldPlace::OverWheel, 600.0);
        i.rows_wanted = 3;
        assert_eq!(place(&i).rows, 3);
        i.rows_wanted = 20;
        let p = place(&i);
        assert!(!p.above);
        assert_eq!(p.rows, ((1040.0_f32 - 626.0 - 1.0 - 12.0) / 46.0).floor() as usize);
    }

    #[test]
    fn no_rows_no_list() {
        let mut i = input(FieldPlace::OverWheel, 1000.0);
        i.rows_wanted = 0;
        let p = place(&i);
        assert!(!p.above);
        assert_eq!(p.rows, 0);
    }

    #[test]
    fn the_field_stays_inside_the_work_area() {
        let mut i = input(FieldPlace::BelowWheel, 1000.0);
        i.centre.x = 5.0;
        let p = place(&i);
        assert_eq!(p.field.x, 0.0);
        assert_eq!(p.field.bottom(), 1040.0);
        i.centre.x = 1915.0;
        assert_eq!(place(&i).field.right(), 1920.0);
    }
}

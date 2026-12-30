//! Where the cursor cannot follow the mouse, from plain numbers.

use haven_api::Vector;

/// The axes (across, down) on which the cursor at `p` cannot go on the way the mouse went (`by`):
/// `reachable` says whether it can be at a point. The next pixel decides, so an edge between two
/// monitors of different size stops it only where there is no other monitor.
pub fn stuck_axes(
    p: (i32, i32),
    by: Vector,
    reachable: impl Fn((i32, i32)) -> bool,
) -> (bool, bool) {
    let step = |v: f32| {
        if v > 0.0 {
            1
        } else if v < 0.0 {
            -1
        } else {
            0
        }
    };
    let (x, y) = (step(by.dx), step(by.dy));
    (
        x != 0 && !reachable((p.0 + x, p.1)),
        y != 0 && !reachable((p.0, p.1 + y)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 100 x 100 monitor with a lower one, 100 x 50, to its right; their tops are level.
    fn two_monitors((x, y): (i32, i32)) -> bool {
        ((0..100).contains(&x) && (0..100).contains(&y))
            || ((100..200).contains(&x) && (0..50).contains(&y))
    }

    fn stuck(x: i32, y: i32, dx: f32, dy: f32) -> (bool, bool) {
        stuck_axes((x, y), Vector::new(dx, dy), two_monitors)
    }

    #[test]
    fn only_the_way_off_the_screen_is_stuck() {
        assert_eq!(stuck(50, 20, 5.0, -5.0), (false, false));
        assert_eq!(stuck(0, 20, -5.0, 5.0), (true, false), "sliding down the left edge");
        assert_eq!(stuck(0, 20, 5.0, 0.0), (false, false), "back from the edge");
        assert_eq!(stuck(0, 0, -5.0, -5.0), (true, true), "in the corner");
        assert_eq!(stuck(0, 0, 0.0, 0.0), (false, false), "the mouse rests");
    }

    #[test]
    fn an_edge_between_monitors_stops_only_where_no_monitor_goes_on() {
        assert_eq!(stuck(99, 20, 5.0, 0.0), (false, false), "over to the other one");
        assert_eq!(stuck(99, 80, 5.0, 0.0), (true, false), "nothing beside this part");
        assert_eq!(stuck(150, 49, 0.0, 5.0), (false, true), "the lower edge of the small one");
    }
}

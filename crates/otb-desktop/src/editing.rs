//! Where widgets go when they are moved, added, resized or tidied (`WidgetEditing.cpp`, C# DesktopWidgetStore and
//! DesktopWidgets.SnapPosition / Arrange): the 24 DIP placement grid, a neighbour's edge or the margin within 14,
//! the nearest free place 8 clear of the others. Places are DIPs from a monitor's work area corner.

use crate::layout::STEP;
use crate::tiles::GAP;

/// How far a widget keeps clear of the others when it is placed.
const CLEARANCE: f32 = 8.0;
/// How close an edge pulls.
const REACH: f32 = 14.0;
/// The most widgets the file holds.
pub const LIMIT: usize = 24;

/// A widget's place and size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub fn touches(&self, o: &Area) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
}

/// `FindFree`: the free grid place nearest to `wanted`, 8 clear of `blocked`, inside `width` x `height`; `wanted` itself
/// when the screen is full.
pub fn find_free(wanted: Area, blocked: &[Area], width: f32, height: f32) -> Area {
    let mut best = wanted;
    let mut nearest = f64::MAX;
    let mut y = STEP;
    while y + wanted.h <= height {
        let mut x = STEP;
        while x + wanted.w <= width {
            let distance = f64::from(x - wanted.x).powi(2) + f64::from(y - wanted.y).powi(2);
            let clear = Area { x: x - CLEARANCE, y: y - CLEARANCE, w: wanted.w + CLEARANCE * 2.0, h: wanted.h + CLEARANCE * 2.0 };
            if distance < nearest && !blocked.iter().any(|o| clear.touches(o)) {
                best = Area { x, y, ..wanted };
                nearest = distance;
            }
            x += STEP;
        }
        y += STEP;
    }
    best
}

/// `Closest`: the nearest of `edges` within reach, else the grid line.
fn closest(value: f32, edges: &[f32]) -> f32 {
    let mut best = (value / STEP).round() * STEP;
    let mut distance = REACH;
    for &edge in edges {
        let gap = (edge - value).abs();
        if gap < distance {
            distance = gap;
            best = edge;
        }
    }
    best.max(0.0)
}

/// `SnapPosition`: flush with a neighbour's edge (14 apart) or the 24 margin when close, else on the grid; kept on the
/// work area (`width` x `height`).
pub fn snap(moved: Area, others: &[Area], width: f32, height: f32) -> (f32, f32) {
    let mut xs = vec![STEP, width - STEP - moved.w];
    let mut ys = vec![STEP, height - STEP - moved.h];
    for o in others {
        xs.extend([o.x, o.x + o.w - moved.w, o.x + o.w + GAP, o.x - GAP - moved.w]);
        ys.extend([o.y, o.y + o.h - moved.h, o.y + o.h + GAP, o.y - GAP - moved.h]);
    }
    (closest(moved.x, &xs).clamp(0.0, (width - moved.w).max(0.0)), closest(moved.y, &ys).clamp(0.0, (height - moved.h).max(0.0)))
}

/// `Arrange`: columns along the right edge, keeping the top-to-bottom order; the new place of each of `areas`.
pub fn arrange(areas: &[Area], width: f32, height: f32) -> Vec<(f32, f32)> {
    let mut order: Vec<usize> = (0..areas.len()).collect();
    order.sort_by(|&a, &b| areas[a].y.total_cmp(&areas[b].y).then(areas[a].x.total_cmp(&areas[b].x)));
    let mut places = vec![(0.0, 0.0); areas.len()];
    let (mut right, mut y, mut column) = (width - STEP, STEP, 0.0f32);
    for i in order {
        let a = areas[i];
        if y > STEP && y + a.h > height - STEP {
            right -= column + GAP;
            y = STEP;
            column = 0.0;
        }
        places[i] = ((right - a.w).max(0.0), y);
        column = column.max(a.w);
        y += a.h + GAP;
    }
    places
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: f32, y: f32, w: f32, h: f32) -> Area {
        Area { x, y, w, h }
    }

    #[test]
    fn places_snap_free_and_arrange_as_the_c_sharp_store() {
        // A drop over another widget moves to the nearest free place, 8 clear of it.
        let other = area(24.0, 24.0, 190.0, 190.0);
        let free = find_free(area(30.0, 30.0, 190.0, 88.0), &[other], 1200.0, 800.0);
        assert!(!area(free.x - 8.0, free.y - 8.0, free.w + 16.0, free.h + 16.0).touches(&other));
        assert_eq!((free.x, free.y), (240.0, 24.0), "a tie goes to the first found, row by row");
        // Close under a neighbour: flush with its left edge, 14 below it.
        let (x, y) = snap(area(29.0, 24.0 + 190.0 + 14.0 + 5.0, 88.0, 88.0), &[other], 1200.0, 800.0);
        assert_eq!((x, y), (24.0, 228.0));
        // Far from everything: on the grid.
        assert_eq!(snap(area(500.0, 410.0, 88.0, 88.0), &[], 1200.0, 800.0), (504.0, 408.0));
        // Tidied: one column against the right edge, then the next to its left.
        let places = arrange(&[area(0.0, 300.0, 190.0, 300.0), area(0.0, 0.0, 190.0, 300.0), area(9.0, 9.0, 88.0, 88.0)], 1000.0, 700.0);
        assert_eq!(places[1], (786.0, 24.0));
        assert_eq!(places[2], (888.0, 338.0));
        assert_eq!(places[0], (582.0, 24.0));
    }
}

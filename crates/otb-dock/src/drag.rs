//! Reordering the apps row by dragging (`native/src/dock/DockDrag.cpp` `DropAt`, `Arranged`, `PreviewDrop`): where
//! a dragged app would land, the row that results, and how far each icon slides to make room. Pure; the dock owns
//! the pointer, the ghost window and the slides' motion.
//!
//! Keys compare case-insensitively ([`DockItem::key`] is already lower case). Dropping an app among the pinned ones
//! pins it; among the running ones unpins it.

use crate::layout::{DockLayout, HEIGHT};
use crate::state::DockItem;

/// Where a dragged app would be dropped (`DockDrop`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DockDrop {
    /// Over the apps pill (with the C# margins); outside, nothing is reordered.
    pub inside: bool,
    /// The app it lands beside; `None` for the empty pinned group.
    pub target: Option<String>,
    /// After the target rather than before.
    pub after: bool,
    /// The group it joins.
    pub pinned: bool,
}

/// The C# margins around the apps canvas that still count as over it: along the row, before and after it, and
/// across it (12 on the outer side, 18 beyond the edge side).
const ALONG_MARGIN: f32 = 12.0;
const ACROSS_BEFORE: f32 = 12.0;
const ACROSS_AFTER: f32 = 18.0;

/// The drop at `along`/`across` DIPs on the apps window (`DropAt`; a vertical dock's caller maps its axes): the
/// nearest slot centre as the row stands now, and which half of it.
pub fn drop_at(layout: &DockLayout, items: &[DockItem], along: f32, across: f32) -> DockDrop {
    let x = along;
    if !(-ALONG_MARGIN..=layout.apps_width + ALONG_MARGIN).contains(&x) || !(-ACROSS_BEFORE..=HEIGHT + ACROSS_AFTER).contains(&across) {
        return DockDrop::default();
    }
    let mut drop = DockDrop { inside: true, ..Default::default() };
    let mut best = f32::MAX;
    for (i, item) in items.iter().enumerate() {
        let centre = layout.item_x(i) + layout.pitch / 2.0;
        let distance = (x - centre).abs();
        if distance < best {
            best = distance;
            drop.target = Some(item.key.clone());
            drop.after = x >= centre;
            drop.pinned = item.pinned;
        }
    }
    // No pins yet and left of the first app: into the empty pinned group.
    if !items.iter().any(|i| i.pinned) && !items.is_empty() && x < layout.item_x(0) {
        drop.target = None;
        drop.pinned = true;
    }
    drop
}

/// The row as `(key, pinned)` after dropping `dragged` at `drop` (`Arranged`); the row as it is when the drop is
/// outside or onto itself. Pinned apps stay first.
pub fn arranged(items: &[DockItem], dragged: &str, drop: &DockDrop) -> Vec<(String, bool)> {
    let mut order: Vec<(String, bool)> = items.iter().map(|i| (i.key.clone(), i.pinned)).collect();
    if !drop.inside || drop.target.as_deref() == Some(dragged) {
        return order;
    }
    let Some(from) = order.iter().position(|(k, _)| k == dragged) else {
        return order;
    };
    let (key, _) = order.remove(from);
    let moving = (key, drop.pinned);
    match &drop.target {
        None if drop.pinned => order.insert(0, moving),
        None => order.push(moving),
        Some(target) => match order.iter().position(|(k, _)| k == target) {
            Some(at) => order.insert(at + usize::from(drop.after), moving),
            None => order.push(moving),
        },
    }
    // Stable: pinned first, each group keeping its order.
    let (mut pinned, unpinned): (Vec<_>, Vec<_>) = order.into_iter().partition(|(_, p)| *p);
    pinned.extend(unpinned);
    pinned
}

/// How far (DIPs) each item must slide from its place to its slot in `order` (`PreviewDrop`'s targets).
pub fn slide_targets(layout: &DockLayout, items: &[DockItem], order: &[(String, bool)]) -> Vec<(String, f32)> {
    order
        .iter()
        .enumerate()
        .filter_map(|(slot, (key, pinned))| {
            let i = items.iter().position(|it| &it.key == key)?;
            let target = layout.apps_first + layout.pitch * slot as f32 + if *pinned { 0.0 } else { layout.group_gap } - layout.item_x(i);
            Some((key.clone(), target))
        })
        .collect()
}

/// The pinned count of `order`, for where the divider goes during a drag.
pub fn pinned_count(order: &[(String, bool)]) -> usize {
    order.iter().filter(|(_, p)| *p).count()
}

/// What a finished drag changed, for the owner to save (`data::SetDockPinned`, `data::SetDockOrder`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockReorder {
    pub key: String,
    /// `Some` when the app moved between the pinned and running groups.
    pub pinned: Option<bool>,
    /// The whole row's keys in their new order.
    pub order: Vec<String>,
    /// The row's keys before the drag (`SetDockOrder`'s `visible`).
    pub before: Vec<String>,
    /// The moved app as the dock knew it (for pinning a running app).
    pub pin: crate::state::Pin,
}

/// The change a drop makes, or `None` when the row stays as it is.
pub fn reorder(items: &[DockItem], dragged: &str, drop: &DockDrop) -> Option<DockReorder> {
    if !drop.inside {
        return None;
    }
    let order = arranged(items, dragged, drop);
    let before: Vec<(String, bool)> = items.iter().map(|i| (i.key.clone(), i.pinned)).collect();
    if order == before {
        return None;
    }
    let moved = items.iter().find(|i| i.key == dragged)?;
    let now = order.iter().find(|(k, _)| k == dragged).map(|(_, p)| *p)?;
    Some(DockReorder {
        key: dragged.to_owned(),
        pinned: (now != moved.pinned).then_some(now),
        order: order.into_iter().map(|(k, _)| k).collect(),
        before: items.iter().map(|i| i.key.clone()).collect(),
        pin: moved.pin.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{APP_PITCH, ClockMode, DockInputs, PowerSlot};
    use crate::state::Pin;

    fn row(pinned: &[&str], running: &[&str]) -> Vec<DockItem> {
        let item = |k: &&str, p| DockItem::new(Pin { key: (*k).into(), ..Default::default() }, p);
        pinned.iter().map(|k| item(k, true)).chain(running.iter().map(|k| item(k, false))).collect()
    }

    fn layout(items: &[DockItem]) -> DockLayout {
        let inputs = DockInputs {
            screen_width: 1440.0,
            edge: crate::layout::Edge::Bottom,
            dex: false,
            edge_gap: 12.0,
            start_gap: 12.0,
            search_button: true,
            desktops_button: true,
            apps_left: false,
            unpinned: items.iter().map(|i| !i.pinned).collect(),
            forced_capacity: None,
            media_space: 0.0,
            media_inside: 0.0,
            duo_status: false,
            power: PowerSlot::Battery,
            clock_mode: ClockMode::Both,
            clock_widest: 90.0,
            input_width: 0.0,
            desktop_strip: false,
            extras: 0,
        };
        DockLayout::compute(&inputs, |_, _| 0.0)
    }

    fn keys(order: &[(String, bool)]) -> Vec<&str> {
        order.iter().map(|(k, _)| k.as_str()).collect()
    }

    #[test]
    fn drop_lands_beside_the_nearest_slot_and_outside_is_nothing() {
        let items = row(&["a", "b", "c"], &[]);
        let l = layout(&items);
        let centre = |i: usize| l.item_x(i) + APP_PITCH / 2.0;
        let d = drop_at(&l, &items, centre(1) + 3.0, 20.0);
        assert_eq!((d.inside, d.target.as_deref(), d.after, d.pinned), (true, Some("b"), true, true));
        assert!(!drop_at(&l, &items, centre(1), 80.0).inside, "below the pill");
        assert!(!drop_at(&l, &items, -20.0, 20.0).inside);
    }

    #[test]
    fn arranged_moves_within_and_across_groups() {
        let items = row(&["a", "b", "c"], &["x"]);
        let after_c = DockDrop { inside: true, target: Some("c".into()), after: true, pinned: true };
        assert_eq!(keys(&arranged(&items, "a", &after_c)), ["b", "c", "a", "x"]);
        // A running app dropped before a pin becomes pinned; the pins stay first.
        let before_a = DockDrop { inside: true, target: Some("a".into()), after: false, pinned: true };
        let order = arranged(&items, "x", &before_a);
        assert_eq!(keys(&order), ["x", "a", "b", "c"]);
        assert!(order[0].1);
        // A pin dropped among the running apps is unpinned and goes after the pins.
        let after_x = DockDrop { inside: true, target: Some("x".into()), after: true, pinned: false };
        assert_eq!(keys(&arranged(&items, "a", &after_x)), ["b", "c", "x", "a"]);
        // Outside or onto itself: unchanged.
        assert_eq!(keys(&arranged(&items, "a", &DockDrop::default())), ["a", "b", "c", "x"]);
        let onto_self = DockDrop { inside: true, target: Some("a".into()), after: true, pinned: true };
        assert_eq!(keys(&arranged(&items, "a", &onto_self)), ["a", "b", "c", "x"]);
    }

    #[test]
    fn slides_and_reorder_report_the_change() {
        let items = row(&["a", "b"], &["x"]);
        let l = layout(&items);
        let drop = DockDrop { inside: true, target: Some("b".into()), after: true, pinned: true };
        let order = arranged(&items, "a", &drop);
        let slides = slide_targets(&l, &items, &order);
        let slide = |k: &str| slides.iter().find(|(key, _)| key == k).map(|(_, s)| *s).expect("slide");
        assert_eq!((slide("a"), slide("b"), slide("x")), (APP_PITCH, -APP_PITCH, 0.0));
        assert_eq!(pinned_count(&order), 2);
        let change = reorder(&items, "a", &drop).expect("changed");
        assert_eq!((change.pinned, change.order), (None, vec!["b".to_owned(), "a".to_owned(), "x".to_owned()]));
        assert_eq!(change.before, ["a", "b", "x"]);
        let unpin = DockDrop { inside: true, target: Some("x".into()), after: true, pinned: false };
        assert_eq!(reorder(&items, "a", &unpin).expect("changed").pinned, Some(false));
        assert_eq!(reorder(&items, "a", &DockDrop::default()), None);
    }
}

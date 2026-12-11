//! Pure geometry of the horizontal (bottom/top) dock: start piece, apps pill, status pill, the overflow split and
//! hit testing, all in DIPs (`native/src/dock/Dock.cpp:279-386`, `DockOverflowRow.cpp`, `DockSides.cpp:210`).
//!
//! Nothing here touches windows or monitors; the surfaces read the result. Dex and vertical docks are separate.

pub const HEIGHT: f32 = 44.0;
pub const APP_PITCH: f32 = 46.0;
pub const APP_GROUP_GAP: f32 = 12.0;
pub const SEARCH_X: f32 = 10.0;
pub const SEARCH_WIDTH: f32 = 42.0;
pub const TRAILING: f32 = 22.0;
pub const START_SIZE: f32 = 40.0;
pub const RADIUS: f32 = 22.0;
pub const STATUS_INSET: f32 = 7.0;
pub const TRAY_WIDTH: f32 = 32.0;
pub const EXTRA_WIDTH: f32 = 24.0;
pub const TRAY_X: f32 = STATUS_INSET;
pub const QUICK_X: f32 = TRAY_X + TRAY_WIDTH;

/// Battery column of the status pill (`PowerDisplay.Slot`): 54 for a battery, 78 for typed-in watts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSlot {
    None,
    Battery,
    Watts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockMode {
    Both,
    TimeOnly,
    DateOnly,
}

impl ClockMode {
    fn width(self) -> f32 {
        match self {
            Self::Both => 94.0,
            Self::TimeOnly => 82.0,
            Self::DateOnly => 76.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DockInputs {
    pub screen_width: f32,
    pub edge_gap: f32,
    pub start_gap: f32,
    pub search_button: bool,
    pub desktops_button: bool,
    pub apps_left: bool,
    /// Per app of the whole row: `true` when it is not pinned (gets the extra group gap).
    pub unpinned: Vec<bool>,
    /// `Some(n)`: probe cap on how many apps may stay on the pill.
    pub forced_capacity: Option<usize>,
    pub media_space: f32,
    pub media_inside: f32,
    pub duo_status: bool,
    pub power: PowerSlot,
    pub clock_mode: ClockMode,
    /// Width of the widest clock text, to pull the clock column in as far as it still fits.
    pub clock_widest: f32,
    pub input_width: f32,
    pub desktop_strip: bool,
    pub extras: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DockLayout {
    pub apps_first: f32,
    pub desktops_x: f32,
    pub power_width: f32,
    pub clock_width: f32,
    pub input_width: f32,
    pub strip_width: f32,
    pub lead: f32,
    pub status_width: f32,
    pub quick_x: f32,
    pub clock_x: f32,
    pub extras_x: f32,
    pub power_x: f32,
    pub input_x: f32,
    pub status_x: f32,
    pub pinned_tray: f32,
    pub extras: usize,
    /// How many apps stay on the pill; the rest are `hidden` behind the "more" key.
    pub visible: usize,
    pub hidden: usize,
    pub more_x: f32,
    pub apps_width: f32,
    pub apps_x: f32,
    pub start_x: f32,
    unpinned: Vec<bool>,
    pub search_button: bool,
    pub desktops_button: bool,
}

/// Left edge of the apps pill at its narrowest: start piece, gap, and the media capsule's room.
pub fn minimum_apps(edge_gap: f32, start_gap: f32, media_space: f32, status_at: f32) -> f32 {
    let base = edge_gap + 2.0 + 40.0 + start_gap;
    if media_space > 0.0 { media_space.min((status_at - 204.0).max(1.0)) + base + 10.0 } else { base }
}

impl DockLayout {
    /// `pinned_tray(at, available)` returns the width the pinned tray icons add to the status pill.
    pub fn compute(i: &DockInputs, pinned_tray: impl FnOnce(f32, f32) -> f32) -> Self {
        let search = if i.search_button { SEARCH_WIDTH } else { 0.0 };
        let desktops_x = SEARCH_X + search;
        let apps_first = SEARCH_X + search + if i.desktops_button { SEARCH_WIDTH } else { 0.0 };

        let power_width = match i.power {
            _ if i.duo_status => 0.0,
            PowerSlot::Battery => 54.0,
            PowerSlot::Watts => 78.0,
            PowerSlot::None => 0.0,
        };
        let mut clock_width = i.clock_mode.width();
        clock_width -= (clock_width - (i.clock_widest + 8.0)).clamp(0.0, 15.0);
        let input_width = if i.duo_status { 0.0 } else { i.input_width };
        let strip_width = if i.desktop_strip { 12.0 } else { 0.0 };
        let lead = if i.media_inside > 0.0 && i.apps_left { i.media_inside + 10.0 } else { 0.0 };
        let base = if i.duo_status {
            172.0
        } else {
            (i.screen_width * 0.25).clamp(226.0, 252.0) + power_width - 58.0
        };
        let mut status_width =
            base - (94.0 - clock_width) + EXTRA_WIDTH * i.extras as f32 + input_width + strip_width + lead;
        let pinned = pinned_tray(QUICK_X + lead, (i.screen_width - status_width - 280.0).clamp(24.0, 288.0));
        status_width += pinned;
        let quick_x = QUICK_X + lead + pinned;
        let clock_x = status_width - STATUS_INSET - clock_width - strip_width;
        let extras_x = clock_x - EXTRA_WIDTH * i.extras as f32;
        let power_x = extras_x - power_width;
        let input_x = power_x - input_width;
        let status_x = i.screen_width - status_width - i.edge_gap;

        let min_apps = minimum_apps(i.edge_gap, i.start_gap, i.media_space, status_x);
        let fixed = apps_first + 22.0;
        let mut capacity = ((fixed.max(status_x - min_apps - 12.0) - fixed) / APP_PITCH).floor().max(0.0) as usize;
        if let Some(forced) = i.forced_capacity.filter(|f| *f > 0) {
            capacity = capacity.min(forced);
        }
        let total = i.unpinned.len();
        let (visible, hidden) = if total > capacity && capacity > 0 { (capacity - 1, total - (capacity - 1)) } else { (total, 0) };
        let more_x = apps_first + APP_PITCH * visible as f32 + APP_GROUP_GAP;
        let apps_width = apps_first + APP_PITCH * (visible + usize::from(hidden > 0)) as f32 + TRAILING;
        let apps_x = if i.apps_left {
            min_apps
        } else {
            min_apps.max(((i.screen_width - apps_width) / 2.0).min(status_x - apps_width - 12.0))
        };
        Self {
            apps_first,
            desktops_x,
            power_width,
            clock_width,
            input_width,
            strip_width,
            lead,
            status_width,
            quick_x,
            clock_x,
            extras_x,
            power_x,
            input_x,
            status_x,
            pinned_tray: pinned,
            extras: i.extras,
            visible,
            hidden,
            more_x,
            apps_width,
            apps_x,
            start_x: apps_x - i.start_gap - START_SIZE,
            unpinned: i.unpinned.clone(),
            search_button: i.search_button,
            desktops_button: i.desktops_button,
        }
    }

    /// Left of app `index` on the pill: pitch steps plus the group gap before an unpinned app.
    pub fn item_x(&self, index: usize) -> f32 {
        let unpinned = self.unpinned.get(index).copied().unwrap_or(false);
        self.apps_first + APP_PITCH * index as f32 + if unpinned { APP_GROUP_GAP } else { 0.0 }
    }

    /// What is under `dip` (x on the apps window).
    pub fn hit_item(&self, dip: f32) -> ItemHit {
        if self.search_button && (SEARCH_X..SEARCH_X + SEARCH_WIDTH).contains(&dip) {
            return ItemHit::Search;
        }
        if self.desktops_button && (self.desktops_x..self.desktops_x + SEARCH_WIDTH).contains(&dip) {
            return ItemHit::Desktops;
        }
        for i in 0..self.visible {
            let left = self.item_x(i);
            if (left..left + APP_PITCH).contains(&dip) {
                return ItemHit::App(i);
            }
        }
        if self.hidden > 0 && (self.more_x..self.more_x + APP_PITCH).contains(&dip) {
            return ItemHit::More;
        }
        ItemHit::None
    }

    /// What is under `dip` (x on the status window), `Dock::HitStatus`.
    pub fn hit_status(&self, dip: f32) -> StatusHit {
        if self.strip_width > 0.0 && dip >= self.clock_x + self.clock_width && dip < self.status_width {
            return StatusHit::DesktopStrip;
        }
        if self.lead > 0.0 && dip < TRAY_X + self.lead {
            return StatusHit::MediaLead;
        }
        if dip < TRAY_X + self.lead || dip >= self.clock_x + self.clock_width {
            return StatusHit::None;
        }
        if dip < QUICK_X + self.lead {
            return StatusHit::Tray;
        }
        if dip < self.quick_x {
            return StatusHit::None;
        }
        if dip < self.input_x {
            return StatusHit::Quick;
        }
        if dip < self.power_x {
            return StatusHit::Input;
        }
        if dip < self.extras_x {
            return StatusHit::Power;
        }
        if dip < self.clock_x {
            let index = (((dip - self.extras_x) / EXTRA_WIDTH) as usize).min(self.extras.saturating_sub(1));
            return StatusHit::Extra(index);
        }
        StatusHit::Clock
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemHit {
    Search,
    Desktops,
    App(usize),
    More,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusHit {
    DesktopStrip,
    MediaLead,
    Tray,
    Quick,
    Input,
    Power,
    Extra(usize),
    Clock,
    None,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(apps: usize) -> DockInputs {
        DockInputs {
            screen_width: 1440.0,
            edge_gap: 12.0,
            start_gap: 12.0,
            search_button: true,
            desktops_button: true,
            apps_left: false,
            unpinned: vec![false; apps],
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
        }
    }

    #[test]
    fn pills_are_centred_and_status_columns_run_from_the_right() {
        let l = DockLayout::compute(&inputs(5), |_, _| 0.0);
        assert_eq!(l.apps_first, 94.0);
        assert_eq!((l.visible, l.hidden), (5, 0));
        assert_eq!(l.apps_width, 94.0 + 46.0 * 5.0 + 22.0);
        assert!((l.apps_x - (1440.0 - l.apps_width) / 2.0).abs() < 0.01, "centred on the screen");
        // 25 % of 1440 is capped at 252; the battery slot is 54, so the capsule is 4 narrower than 252+58-58.
        assert_eq!(l.status_width, 252.0 + 54.0 - 58.0);
        assert_eq!(l.status_x, 1440.0 - l.status_width - 12.0);
        assert_eq!(l.clock_x, l.status_width - STATUS_INSET - l.clock_width);
        assert_eq!(l.start_x, l.apps_x - 12.0 - 40.0);
    }

    #[test]
    fn overflow_keeps_a_place_for_the_more_key() {
        let mut i = inputs(40);
        i.screen_width = 900.0;
        let l = DockLayout::compute(&i, |_, _| 0.0);
        assert!(l.hidden > 0 && l.visible + l.hidden == 40);
        assert_eq!(l.more_x, l.apps_first + APP_PITCH * l.visible as f32 + APP_GROUP_GAP);
        assert_eq!(l.hit_item(l.more_x + 1.0), ItemHit::More);
        // Probe cap.
        let mut i = inputs(6);
        i.forced_capacity = Some(3);
        let l = DockLayout::compute(&i, |_, _| 0.0);
        assert_eq!((l.visible, l.hidden), (2, 4));
        // The apps pill never overlaps the status pill.
        assert!(l.apps_x + l.apps_width + 12.0 <= l.status_x + 0.01);
    }

    #[test]
    fn hit_testing_buttons_apps_and_status_parts() {
        let mut i = inputs(3);
        i.unpinned = vec![false, false, true];
        i.extras = 2;
        let l = DockLayout::compute(&i, |_, _| 0.0);
        assert_eq!(l.hit_item(11.0), ItemHit::Search);
        assert_eq!(l.hit_item(l.desktops_x + 1.0), ItemHit::Desktops);
        assert_eq!(l.hit_item(l.item_x(1) + 5.0), ItemHit::App(1));
        assert_eq!(l.item_x(2), 94.0 + 92.0 + 12.0, "group gap before an unpinned app");
        assert_eq!(l.hit_item(5.0), ItemHit::None);

        assert_eq!(l.hit_status(TRAY_X + 1.0), StatusHit::Tray);
        assert_eq!(l.hit_status(l.quick_x + 1.0), StatusHit::Quick);
        assert_eq!(l.hit_status(l.power_x + 1.0), StatusHit::Power);
        assert_eq!(l.hit_status(l.extras_x + EXTRA_WIDTH + 1.0), StatusHit::Extra(1));
        assert_eq!(l.hit_status(l.clock_x + 1.0), StatusHit::Clock);
        assert_eq!(l.hit_status(l.status_width + 5.0), StatusHit::None);
    }

    #[test]
    fn media_room_strip_and_pinned_tray_widen_the_status_pill() {
        let plain = DockLayout::compute(&inputs(3), |_, _| 0.0);
        let mut i = inputs(3);
        i.apps_left = true;
        i.media_inside = 100.0;
        i.desktop_strip = true;
        let l = DockLayout::compute(&i, |at, _| {
            assert_eq!(at, QUICK_X + 110.0, "pinned tray starts after the media room");
            40.0
        });
        assert_eq!(l.status_width, plain.status_width + 110.0 + 12.0 + 40.0);
        assert_eq!(l.hit_status(l.status_width - 1.0), StatusHit::DesktopStrip);
        assert_eq!(l.hit_status(TRAY_X + 5.0), StatusHit::MediaLead);
        assert_eq!(l.apps_x, minimum_apps(12.0, 12.0, 0.0, l.status_x), "apps at the left hug the start piece");
    }
}

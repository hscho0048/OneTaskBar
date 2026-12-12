//! Pure geometry of the horizontal (bottom/top) dock: start piece, apps pill, status pill, the overflow split and
//! hit testing, all in DIPs (`native/src/dock/Dock.cpp:279-386`, `DockOverflowRow.cpp`, `DockSides.cpp:210`).
//!
//! Nothing here touches windows or monitors; the surfaces read the result. A vertical (left/right) dock runs along
//! the monitor's height with its own status column (`DockSides.cpp:37`); Dex is separate.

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

/// The Dex bar (`DockDex.cpp:14-17`): one 42 DIP bar across the bottom; finder pill, start key and app list key at
/// fixed places before the apps, which stand centred with them as one group; desktops and show-desktop at the right.
pub const DEX_BAR: f32 = 42.0;
pub const DEX_PILL_WIDTH: f32 = 120.0;
pub const DEX_PILL_HEIGHT: f32 = 28.0;
pub const DEX_START_LEFT: f32 = 130.0;
pub const DEX_GRID_LEFT: f32 = 166.0;
pub const DEX_KEY: f32 = 34.0;
const DEX_APPS_START: f32 = 206.0;
const DEX_TRAILING: f32 = 4.0;
pub const DEX_NAV_KEY: f32 = 38.0;
const DEX_NAV_END: f32 = 12.0;
const DEX_PITCH: f32 = 41.0;
const DEX_GROUP_GAP: f32 = 21.0;

/// The screen edge the dock sits on (`DockEdge`: 0 left, 1 top, 2 right, 3 bottom; `Settings::effective_dock_edge`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Edge {
    Left,
    Top,
    Right,
    #[default]
    Bottom,
}

impl Edge {
    pub fn from_setting(value: i32) -> Self {
        match value {
            0 => Self::Left,
            1 => Self::Top,
            2 => Self::Right,
            _ => Self::Bottom,
        }
    }

    pub fn vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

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
    /// Length of the monitor along the dock: its width, or its height for a vertical dock.
    pub screen_width: f32,
    /// The edge the dock sits on; left and right run apps and status down the side.
    pub edge: Edge,
    /// The Dex bar instead of pills (`DexDesktop`); always at the bottom.
    pub dex: bool,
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
    pub vertical: bool,
    pub edge: Edge,
    /// Step between apps and the extra gap before the running group (46/12; Dex 41/21).
    pub pitch: f32,
    pub group_gap: f32,
    /// The Dex bar's group start (`dexLeft`); `None` for the pills.
    pub dex_left: Option<f32>,
}

/// Left edge of the apps pill at its narrowest: start piece, gap, and the media capsule's room.
pub fn minimum_apps(edge_gap: f32, start_gap: f32, media_space: f32, status_at: f32) -> f32 {
    let base = edge_gap + 2.0 + 40.0 + start_gap;
    if media_space > 0.0 { media_space.min((status_at - 204.0).max(1.0)) + base + 10.0 } else { base }
}

impl DockLayout {
    /// `pinned_tray(at, available)` returns the width the pinned tray icons add to the status pill.
    pub fn compute(i: &DockInputs, pinned_tray: impl FnOnce(f32, f32) -> f32) -> Self {
        if i.dex {
            return Self::compute_dex(i);
        }
        if i.edge.vertical() {
            return Self::compute_side(i, pinned_tray);
        }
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
            vertical: false,
            edge: i.edge,
            pitch: APP_PITCH,
            group_gap: APP_GROUP_GAP,
            dex_left: None,
        }
    }

    /// The Dex bar (`Dock::LayoutDex`): the whole width, every app shown, the group centred.
    fn compute_dex(i: &DockInputs) -> Self {
        fn no_tray(_: f32, _: f32) -> f32 {
            0.0
        }
        let mut l = Self::compute(&DockInputs { dex: false, edge: Edge::Bottom, ..i.clone() }, no_tray);
        let total = i.unpinned.len();
        let cluster = DEX_APPS_START + DEX_PITCH * total as f32 + DEX_GROUP_GAP + DEX_TRAILING;
        let left = ((i.screen_width - cluster) / 2.0).max(0.0);
        l.pitch = DEX_PITCH;
        l.group_gap = DEX_GROUP_GAP;
        l.dex_left = Some(left);
        l.apps_first = left + DEX_APPS_START;
        l.apps_width = i.screen_width;
        l.apps_x = 0.0;
        l.start_x = 0.0;
        (l.visible, l.hidden) = (total, 0);
        l.search_button = true;
        l.desktops_button = true;
        l
    }

    /// Show-desktop key's left on the Dex bar; the desktops key is one key before it.
    pub fn dex_show_x(&self) -> f32 {
        self.apps_width - DEX_NAV_END - DEX_NAV_KEY
    }

    /// The vertical dock (`Dock::LayoutSide`): status column of tray, quick, battery, extras and a stacked clock at
    /// the bottom, apps centred above it. Positions are along the monitor's height.
    fn compute_side(i: &DockInputs, pinned_tray: impl FnOnce(f32, f32) -> f32) -> Self {
        let mut flat = DockInputs { edge: Edge::Bottom, ..i.clone() };
        flat.power = PowerSlot::None;
        flat.duo_status = false;
        // A plain fn (not a closure): the same instance of `compute` either way, no endless generic recursion.
        fn no_tray(_: f32, _: f32) -> f32 {
            0.0
        }
        let mut l = Self::compute(&flat, no_tray);
        let power_width = if !i.duo_status && i.power != PowerSlot::None { 22.0 } else { 0.0 };
        let extras = EXTRA_WIDTH * i.extras as f32;
        let base_status = 2.0 + 22.0 + 34.0 + power_width + extras + 50.0;
        let pinned = pinned_tray(24.0, (i.screen_width - base_status - 250.0).clamp(24.0, 240.0));
        let clock_width = match i.clock_mode {
            ClockMode::Both => 48.0,
            ClockMode::TimeOnly => 34.0,
            ClockMode::DateOnly => 20.0,
        };
        l.power_width = power_width;
        l.clock_width = clock_width;
        l.input_width = 0.0;
        l.strip_width = 0.0;
        l.lead = 0.0;
        l.pinned_tray = pinned;
        l.quick_x = 24.0 + pinned;
        l.power_x = 2.0 + 22.0 + 34.0 + pinned;
        l.input_x = l.power_x;
        l.extras_x = l.power_x + power_width;
        l.clock_x = l.extras_x + extras;
        l.status_width = l.clock_x + clock_width + 2.0;
        l.status_x = i.screen_width - l.status_width - 12.0;
        // The overflow split and centring as the bottom dock, against the side status column.
        let min_apps = minimum_apps(i.edge_gap, i.start_gap, i.media_space, l.status_x);
        let fixed = l.apps_first + 22.0;
        let mut capacity = ((fixed.max(l.status_x - min_apps - 12.0) - fixed) / APP_PITCH).floor().max(0.0) as usize;
        if let Some(forced) = i.forced_capacity.filter(|f| *f > 0) {
            capacity = capacity.min(forced);
        }
        let total = i.unpinned.len();
        (l.visible, l.hidden) = if total > capacity && capacity > 0 { (capacity - 1, total - (capacity - 1)) } else { (total, 0) };
        l.more_x = l.apps_first + APP_PITCH * l.visible as f32 + APP_GROUP_GAP;
        l.apps_width = l.apps_first + APP_PITCH * (l.visible + usize::from(l.hidden > 0)) as f32 + TRAILING;
        l.apps_x = min_apps.max(((i.screen_width - l.apps_width) / 2.0).min(l.status_x - l.apps_width - 12.0));
        l.start_x = l.apps_x - i.start_gap - START_SIZE;
        l.vertical = true;
        l.edge = i.edge;
        l
    }

    /// Left of app `index` on the pill: pitch steps plus the group gap before an unpinned app.
    pub fn item_x(&self, index: usize) -> f32 {
        let unpinned = self.unpinned.get(index).copied().unwrap_or(false);
        self.apps_first + self.pitch * index as f32 + if unpinned { self.group_gap } else { 0.0 }
    }

    /// The Dex bar's keys under `dip` (`Dock::HitDex`).
    fn hit_dex(&self, left: f32, dip: f32) -> ItemHit {
        let show = self.dex_show_x();
        if (left..left + DEX_PILL_WIDTH).contains(&dip) {
            ItemHit::Search
        } else if (left + DEX_START_LEFT..left + DEX_START_LEFT + DEX_KEY).contains(&dip) {
            ItemHit::DexStart
        } else if (left + DEX_GRID_LEFT..left + DEX_GRID_LEFT + DEX_KEY).contains(&dip) {
            ItemHit::DexApps
        } else if (show - DEX_NAV_KEY..show).contains(&dip) {
            ItemHit::Desktops
        } else if (show..show + DEX_NAV_KEY).contains(&dip) {
            ItemHit::ShowDesktop
        } else {
            ItemHit::None
        }
    }

    /// What is under `dip` (x on the apps window).
    pub fn hit_item(&self, dip: f32) -> ItemHit {
        if let Some(left) = self.dex_left {
            let key = self.hit_dex(left, dip);
            if key != ItemHit::None {
                return key;
            }
            return (0..self.visible).find(|i| (self.item_x(*i)..self.item_x(*i) + self.pitch).contains(&dip)).map_or(ItemHit::None, ItemHit::App);
        }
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
        if self.vertical {
            return self.hit_side_status(dip);
        }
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

    /// What is under `dip` (y on the side status window), `Dock::SideStatusHit`.
    fn hit_side_status(&self, dip: f32) -> StatusHit {
        if dip < 2.0 || dip >= self.status_width - 2.0 {
            return StatusHit::None;
        }
        if dip < 24.0 {
            return StatusHit::Tray;
        }
        if dip < self.quick_x {
            return StatusHit::None;
        }
        if dip < self.power_x {
            return StatusHit::Quick;
        }
        if dip < self.extras_x {
            return StatusHit::Power;
        }
        if dip < self.clock_x && self.extras > 0 {
            let index = (((dip - self.extras_x) / EXTRA_WIDTH) as usize).min(self.extras - 1);
            return StatusHit::Extra(index);
        }
        StatusHit::Clock
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemHit {
    Search,
    Desktops,
    /// Dex bar: start key, app list key, show desktop.
    DexStart,
    DexApps,
    ShowDesktop,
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
            edge: Edge::Bottom,
            dex: false,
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
    fn the_dex_bar_spans_the_width_with_its_group_centred() {
        let dex = DockLayout::compute(&DockInputs { dex: true, unpinned: vec![false, false, true], ..inputs(3) }, |_, _| unreachable!("no status"));
        let cluster = 206.0 + 41.0 * 3.0 + 21.0 + 4.0;
        let left = (1440.0 - cluster) / 2.0;
        assert_eq!((dex.dex_left, dex.apps_width, dex.apps_first), (Some(left), 1440.0, left + 206.0));
        assert_eq!((dex.item_x(1), dex.item_x(2)), (left + 206.0 + 41.0, left + 206.0 + 82.0 + 21.0), "running group 21 apart");
        let hits: Vec<_> = [left + 5.0, left + 140.0, left + 170.0, left + 210.0, 1440.0 - 12.0 - 38.0 - 5.0, 1440.0 - 12.0 - 5.0, 1440.0 - 5.0]
            .iter()
            .map(|d| dex.hit_item(*d))
            .collect();
        use ItemHit::*;
        assert_eq!(hits, [Search, DexStart, DexApps, App(0), Desktops, ShowDesktop, None]);
        // Many apps never go behind a "more" key; a narrow screen keeps the group at the left edge.
        let many = DockLayout::compute(&DockInputs { dex: true, screen_width: 600.0, ..inputs(30) }, |_, _| 0.0);
        assert_eq!((many.visible, many.hidden, many.dex_left), (30, 0, Some(0.0)));
    }

    #[test]
    fn a_vertical_dock_stacks_its_status_column_at_the_bottom_of_the_side() {
        let side = DockInputs { screen_width: 1080.0, edge: Edge::Left, extras: 1, ..inputs(5) };
        let l = DockLayout::compute(&side, |at, available| {
            assert_eq!((at, available), (24.0, 240.0), "tray at 24, at most 240");
            24.0
        });
        // DockSides.cpp:42-51: battery 22, a tray icon 24, one extra 24, both-lines clock 48.
        assert_eq!((l.quick_x, l.power_x, l.extras_x, l.clock_x), (48.0, 82.0, 104.0, 128.0));
        assert_eq!(l.status_width, 128.0 + 48.0 + 2.0);
        assert_eq!(l.status_x, 1080.0 - l.status_width - 12.0);
        assert!((l.apps_x - (1080.0 - l.apps_width) / 2.0).abs() < 0.01, "centred along the height");
        assert_eq!(l.start_x, l.apps_x - 12.0 - START_SIZE);
        let hits: Vec<_> = [1.0, 10.0, 30.0, 60.0, 90.0, 110.0, 150.0, 177.0].iter().map(|d| l.hit_status(*d)).collect();
        use StatusHit::*;
        assert_eq!(hits, [None, Tray, None, Quick, Power, Extra(0), Clock, None]);
        // Not enough height: apps go behind the "more" key, as on the bottom.
        let short = DockLayout::compute(&DockInputs { screen_width: 600.0, unpinned: vec![false; 12], ..side }, |_, _| 0.0);
        assert!(short.hidden > 0 && short.apps_x + short.apps_width <= short.status_x - 12.0 + 0.01);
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

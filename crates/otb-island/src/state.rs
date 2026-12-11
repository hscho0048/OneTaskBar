//! What the island shows and how its shape moves (`native/src/island/Island.cpp`, `IslandParts.h`): the resting
//! pill (idle, or compact for a live activity or media with up to two neighbours beside it), the passing moments
//! (volume or brightness, charging, a notification) and the opened card; the shape springs from where it is to its
//! target while the content comes in after it.
//!
//! Pure: the owner passes the time and which sources are live, and asks [`IslandState::deadline`] when to wake for a
//! moment to end. No timers.

use std::time::{Duration, Instant};

use otb_core::Rect;
use otb_gfx::Spring;

/// DIPs. The host is as wide as the biggest card; shapes are centred in it, 1 below the top.
pub const HOST_WIDTH: f32 = 380.0;
pub const HOST_HEIGHT: f32 = 200.0;
pub const TOP_INSET: f32 = 1.0;
pub const HEIGHT: f32 = 24.0;
pub const IDLE_WIDTH: f32 = 46.0;
pub const COMPACT_WIDTH: f32 = 108.0;
pub const SATELLITE_GAP: f32 = 6.0;
pub const LEVEL_WIDTH: f32 = 236.0;
pub const LEVEL_HEIGHT: f32 = 42.0;
pub const CARD_WIDTH: f32 = 360.0;
pub const MEDIA_CARD_HEIGHT: f32 = 192.0;
pub const ACTIVITY_CARD_HEIGHT: f32 = 96.0;
pub const CARD_RADIUS: f32 = 38.0;
pub const NOTICE_WIDTH: f32 = 360.0;
pub const NOTICE_HEIGHT: f32 = 156.0;
pub const NOTICE_RADIUS: f32 = 29.0;
/// The squircle island's cards (`SquircleIsland`, from the phone videos): dropped 12 below the top.
pub const SQUIRCLE_CARD_WIDTH: f32 = 357.0;
pub const SQUIRCLE_CARD_HEIGHT: f32 = 150.0;
pub const SQUIRCLE_CARD_RADIUS: f32 = 46.0;
pub const SQUIRCLE_CARD_TOP: f32 = 12.0;
pub const SQUIRCLE_ACTIVITY_WIDTH: f32 = 330.0;
pub const SQUIRCLE_ACTIVITY_HEIGHT: f32 = 88.0;

/// How long a passing moment stays.
pub const VOLUME_HOLD: Duration = Duration::from_millis(1600);
pub const CHARGE_HOLD: Duration = Duration::from_millis(3000);
pub const NOTICE_HOLD: Duration = Duration::from_millis(7000);
/// A notice the pointer rests on stays this much longer each time it would go.
pub const NOTICE_KEEP: Duration = Duration::from_millis(2000);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Idle,
    Compact,
    Volume,
    Charge,
    Card,
    Notice,
}

/// What a compact pill or card is about, in the order they take the pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Source {
    #[default]
    None,
    Recording,
    Timer,
    Stopwatch,
    Media,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Content {
    pub kind: Kind,
    pub value: i32,
    pub muted: bool,
    pub source: Source,
    /// A level moment about the brightness rather than the volume.
    pub light: bool,
}

/// `Smooth`: smoothstep of `t` in 0..1.
pub fn smooth(t: f64) -> f32 {
    let k = t.clamp(0.0, 1.0) as f32;
    k * k * (3.0 - 2.0 * k)
}

fn mix(a: Rect, b: Rect, k: f32) -> Rect {
    Rect::from_ltrb(a.left + (b.left - a.left) * k, a.top + (b.top - a.top) * k, a.right + (b.right - a.right) * k, a.bottom + (b.bottom - a.bottom) * k)
}

fn union(a: Rect, b: Rect) -> Rect {
    Rect::from_ltrb(a.left.min(b.left), a.top.min(b.top), a.right.max(b.right), a.bottom.max(b.bottom))
}

/// The shape for `of`: the squircle island's (`SquircleTarget`) differs only in its cards.
pub fn target_shape_for(of: &Content, squircle: bool) -> Rect {
    if squircle && of.kind == Kind::Card {
        let (width, height) = if of.source == Source::Media { (SQUIRCLE_CARD_WIDTH, SQUIRCLE_CARD_HEIGHT) } else { (SQUIRCLE_ACTIVITY_WIDTH, SQUIRCLE_ACTIVITY_HEIGHT) };
        let left = (HOST_WIDTH - width) / 2.0;
        return Rect::from_ltrb(left, SQUIRCLE_CARD_TOP, left + width, SQUIRCLE_CARD_TOP + height);
    }
    target_shape(of)
}

/// The shape for `of` on the Mac-style island (`TargetShape`).
pub fn target_shape(of: &Content) -> Rect {
    let (width, height) = match of.kind {
        Kind::Idle => (IDLE_WIDTH, HEIGHT),
        Kind::Compact => (COMPACT_WIDTH, HEIGHT),
        Kind::Volume | Kind::Charge => (LEVEL_WIDTH, LEVEL_HEIGHT),
        Kind::Card => (CARD_WIDTH, if of.source == Source::Media { MEDIA_CARD_HEIGHT } else { ACTIVITY_CARD_HEIGHT }),
        Kind::Notice => (NOTICE_WIDTH, NOTICE_HEIGHT),
    };
    let left = (HOST_WIDTH - width) / 2.0;
    Rect::from_ltrb(left, TOP_INSET, left + width, TOP_INSET + height)
}

/// Neighbour circle `index` (0 right, 1 left) beside `pill`, `grown` 0..1 of the way out from inside its end
/// (`Satellite`).
pub fn satellite(pill: Rect, index: usize, grown: f32) -> Rect {
    let size = HEIGHT * (0.5 + 0.5 * grown);
    let middle = TOP_INSET + HEIGHT / 2.0;
    let out = (HEIGHT + SATELLITE_GAP) * grown - HEIGHT / 2.0;
    let x = if index == 0 { pill.right + out } else { pill.left - out };
    Rect::from_ltrb(x - size / 2.0, middle - size / 2.0, x + size / 2.0, middle + size / 2.0)
}

/// The corner radius of the black shape (`Render`): the card's 38, the notice's 29, else a pill.
pub fn radius(kind: Kind, shape: Rect) -> f32 {
    let half = (shape.bottom - shape.top) / 2.0;
    match kind {
        Kind::Card => CARD_RADIUS.min(half),
        Kind::Notice => NOTICE_RADIUS.min(half),
        _ => half,
    }
}

#[derive(Debug, Clone)]
pub struct IslandState {
    pub content: Content,
    /// What the shape is changing from.
    pub before: Content,
    pub from: Rect,
    pub to: Rect,
    pub current: Rect,
    spring: Spring,
    /// Seconds since the content changed, and since the neighbours changed.
    pub content_age: f64,
    pub neighbour_age: f64,
    /// The level pill's fill, 0..100, easing to the value.
    pub level_shown: f32,
    pub neighbours: Vec<Source>,
    /// Brought into the pill by a press on its circle.
    pub preferred: Source,
    live: Vec<Source>,
    expires: Option<Instant>,
    animations: bool,
    /// The squircle island (`SquircleIsland`).
    pub squircle: bool,
    /// A squircle pill changing activity: where the new one comes from (-1 left, 1 right, 0 none).
    pub swap: i32,
}

impl IslandState {
    pub fn new(animations: bool) -> Self {
        let content = Content::default();
        let shape = target_shape(&content);
        let mut spring = Spring::new(34.0, 0.86);
        spring.reset(1.0);
        Self {
            content,
            before: content,
            from: shape,
            to: shape,
            current: shape,
            spring,
            content_age: 10.0,
            neighbour_age: 10.0,
            level_shown: 0.0,
            neighbours: Vec::new(),
            preferred: Source::None,
            live: Vec::new(),
            expires: None,
            animations,
            squircle: false,
            swap: 0,
        }
    }

    /// The live sources now, the pill's first (`Sources`).
    pub fn sources(&self) -> Vec<Source> {
        let mut list = Vec::new();
        if self.live.contains(&self.preferred) {
            list.push(self.preferred);
        }
        for source in [Source::Recording, Source::Timer, Source::Stopwatch, Source::Media] {
            if source != self.preferred && self.live.contains(&source) {
                list.push(source);
            }
        }
        list
    }

    /// What it shows when nothing passing is on it (`Resting`).
    pub fn resting(&self) -> Content {
        match self.sources().first() {
            Some(&source) => Content { kind: Kind::Compact, source, ..Content::default() },
            None => Content::default(),
        }
    }

    /// The area that takes the pointer: the shape, and a compact pill's neighbours (`Covered`).
    pub fn covered(&self, shape: Rect) -> Rect {
        if self.content.kind != Kind::Compact {
            return shape;
        }
        (0..self.neighbours.len()).fold(shape, |area, i| union(area, satellite(self.to, i, 1.0)))
    }

    /// Which sources are live (activities running, media playing with a title); the resting island follows
    /// (`Rearrange`).
    pub fn set_live(&mut self, mut live: Vec<Source>, now: Instant) {
        live.sort();
        live.dedup();
        self.live = live;
        self.rearrange(now);
    }

    /// The live sources in their fixed order, for the slivers (`Ordered`).
    pub fn ordered(&self) -> Vec<Source> {
        [Source::Recording, Source::Timer, Source::Stopwatch, Source::Media].into_iter().filter(|s| self.live.contains(s)).collect()
    }

    /// The sliver at the left (-1) or right (1) of the settled squircle pill, for the activities before or after its
    /// own (`Sliver`).
    pub fn sliver(&self, side: i32) -> Option<Rect> {
        if self.content.kind != Kind::Compact {
            return None;
        }
        let list = self.ordered();
        let at = list.iter().position(|s| *s == self.content.source)?;
        if (side < 0 && at == 0) || (side > 0 && at + 1 >= list.len()) {
            return None;
        }
        let middle = (self.to.top + self.to.bottom) / 2.0;
        Some(if side < 0 {
            Rect::from_ltrb(self.to.left - 8.0, middle - 9.0, self.to.left - 2.0, middle + 9.0)
        } else {
            Rect::from_ltrb(self.to.right + 2.0, middle - 9.0, self.to.right + 8.0, middle + 9.0)
        })
    }

    /// The activity before (-1) or after (1) takes the pill (`Step_`: a sliver pressed, the wheel).
    pub fn step_activity(&mut self, side: i32, now: Instant) {
        let list = self.ordered();
        let Some(at) = list.iter().position(|s| *s == self.content.source) else { return };
        let next = at as i64 + i64::from(side.signum());
        if let Some(&source) = usize::try_from(next).ok().and_then(|i| list.get(i)) {
            self.preferred = source;
            self.rearrange(now);
        }
    }

    pub fn press_neighbour(&mut self, index: usize, now: Instant) {
        if let Some(&source) = self.neighbours.get(index) {
            self.preferred = source;
            self.rearrange(now);
        }
    }

    fn rearrange(&mut self, now: Instant) {
        if self.content.kind == Kind::Card && !self.live.contains(&self.content.source) {
            self.set_expanded(false, now);
            return;
        }
        let list = self.sources();
        let beside: Vec<Source> = list.iter().skip(1).take(2).copied().collect();
        if beside != self.neighbours {
            self.neighbour_age = if beside.len() > self.neighbours.len() { 0.0 } else { 10.0 };
            self.neighbours = beside;
        }
        // Only a resting island changes shape; a passing moment keeps its place.
        if matches!(self.content.kind, Kind::Idle | Kind::Compact) {
            self.present(self.resting(), None, now);
        }
    }

    /// Shows `next`, for `hold` if it is a passing moment (`Present`).
    pub fn present(&mut self, next: Content, hold: Option<Duration>, now: Instant) {
        let same = next.kind == self.content.kind && next.source == self.content.source;
        if !same {
            self.before = self.content;
            // Charging fills from empty; a level that comes up shows where it already is.
            self.level_shown = if next.kind == Kind::Charge || next.muted { 0.0 } else { next.value as f32 };
        }
        self.content = next;
        if let Some(hold) = hold {
            self.expires = Some(now + hold);
        } else if matches!(next.kind, Kind::Idle | Kind::Compact | Kind::Card) {
            self.expires = None;
        }
        if same {
            if next.kind != Kind::Volume || !self.animations {
                self.level_shown = if next.muted { 0.0 } else { next.value.max(0) as f32 };
            }
            return;
        }
        // The words leave at once; the shape moves from wherever it is now.
        self.content_age = 0.0;
        self.from = self.current;
        self.to = target_shape_for(&next, self.squircle);
        // Two squircle pills give way to each other from the side the new activity comes from.
        self.swap = if self.squircle && self.before.kind == Kind::Compact && next.kind == Kind::Compact {
            if next.source > self.before.source { 1 } else { -1 }
        } else {
            0
        };
        self.spring.reset(0.0);
        self.spring.set_target(1.0);
        if !self.animations {
            self.spring.reset(1.0);
            self.current = self.to;
            self.content_age = 10.0;
            self.neighbour_age = 10.0;
        }
    }

    pub fn show_volume(&mut self, volume: i32, muted: bool, now: Instant) {
        // The open card is not interrupted.
        if self.content.kind != Kind::Card {
            self.present(Content { kind: Kind::Volume, value: volume.clamp(0, 100), muted, ..Content::default() }, Some(VOLUME_HOLD), now);
        }
    }

    pub fn show_brightness(&mut self, percent: i32, now: Instant) -> bool {
        if self.content.kind == Kind::Card {
            return false;
        }
        self.present(Content { kind: Kind::Volume, value: percent.clamp(0, 100), light: true, ..Content::default() }, Some(VOLUME_HOLD), now);
        true
    }

    pub fn show_charge(&mut self, percent: i32, now: Instant) {
        if self.content.kind != Kind::Card {
            self.present(Content { kind: Kind::Charge, value: percent, ..Content::default() }, Some(CHARGE_HOLD), now);
        }
    }

    pub fn show_notice(&mut self, now: Instant) -> bool {
        if self.content.kind == Kind::Card {
            return false;
        }
        self.present(Content { kind: Kind::Notice, ..Content::default() }, Some(NOTICE_HOLD), now);
        true
    }

    /// Opens the card of the pill's source, or closes it back to rest (`SetExpanded`).
    pub fn set_expanded(&mut self, expanded: bool, now: Instant) {
        if expanded == (self.content.kind == Kind::Card) {
            return;
        }
        if expanded {
            if let Some(&source) = self.sources().first() {
                self.present(Content { kind: Kind::Card, source, ..Content::default() }, None, now);
            }
        } else {
            self.present(self.resting(), None, now);
            self.rearrange(now);
        }
    }

    /// When a passing moment ends.
    pub fn deadline(&self) -> Option<Instant> {
        self.expires
    }

    /// A passing moment ran out: back to rest, unless a notice has the pointer on it (`kExpiry`).
    pub fn expire(&mut self, now: Instant, pointer_on_notice: bool) {
        if self.expires.is_none_or(|at| now < at) {
            return;
        }
        if self.content.kind == Kind::Notice && pointer_on_notice {
            self.expires = Some(now + NOTICE_KEEP);
            return;
        }
        self.expires = None;
        if matches!(self.content.kind, Kind::Volume | Kind::Charge | Kind::Notice) {
            self.present(self.resting(), None, now);
            self.rearrange(now);
        }
    }

    /// One frame (`Step`); true while anything still moves. The charge's light runs for 3 s.
    pub fn step(&mut self, seconds: f64) -> bool {
        self.spring.step(seconds);
        self.content_age += seconds;
        self.neighbour_age += seconds;
        self.current = mix(self.from, self.to, self.spring.value() as f32);
        let level = matches!(self.content.kind, Kind::Volume | Kind::Charge);
        let aim = if !level || self.content.muted { 0.0 } else { self.content.value.max(0) as f32 };
        if level {
            // The charge rises more slowly than a held key moves.
            let rate = if self.content.kind == Kind::Charge { 4.5 } else { 20.0 };
            self.level_shown += (aim - self.level_shown) * (1.0 - (-seconds * rate).exp()) as f32;
        }
        if (aim - self.level_shown).abs() < 0.25 {
            self.level_shown = aim;
        }
        let settled = self.spring.at_rest()
            && self.content_age > 0.42
            && self.neighbour_age > 0.42
            && (!level || self.level_shown == aim)
            && !(self.content.kind == Kind::Charge && self.content_age < 3.0);
        if settled {
            self.current = self.to;
        }
        !settled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(island: &mut IslandState) -> usize {
        let mut frames = 0;
        while island.step(1.0 / 60.0) {
            frames += 1;
            assert!(frames < 600, "settles");
        }
        frames
    }

    #[test]
    fn shapes_are_centred_in_the_host_one_below_the_top() {
        let idle = target_shape(&Content::default());
        assert_eq!((idle.left, idle.top, idle.right - idle.left, idle.bottom - idle.top), (167.0, 1.0, 46.0, 24.0));
        let card = target_shape(&Content { kind: Kind::Card, source: Source::Media, ..Content::default() });
        assert_eq!((card.left, card.bottom), (10.0, 193.0));
        assert_eq!(target_shape(&Content { kind: Kind::Card, source: Source::Timer, ..Content::default() }).bottom, 97.0);
        assert_eq!((radius(Kind::Card, card), radius(Kind::Idle, idle)), (38.0, 12.0));
        // A neighbour comes out from inside the pill's end to 6 beside it, growing to a full circle.
        let pill = target_shape(&Content { kind: Kind::Compact, ..Content::default() });
        let out = satellite(pill, 0, 1.0);
        assert_eq!((out.left, out.right - out.left), (pill.right + 6.0, 24.0));
        let inside = satellite(pill, 1, 0.0);
        assert_eq!((inside.right - inside.left, (inside.left + inside.right) / 2.0), (12.0, pill.left + 12.0));
    }

    #[test]
    fn live_sources_rest_as_a_compact_pill_with_two_neighbours_at_most() {
        let now = Instant::now();
        let mut island = IslandState::new(true);
        island.set_live(vec![Source::Media, Source::Timer, Source::Recording, Source::Stopwatch], now);
        assert_eq!((island.content.kind, island.content.source), (Kind::Compact, Source::Recording));
        assert_eq!(island.neighbours, [Source::Timer, Source::Stopwatch]);
        assert_eq!(island.neighbour_age, 0.0, "new neighbours grow out");
        // A press on a neighbour brings it into the pill.
        island.press_neighbour(1, now);
        assert_eq!((island.content.source, island.neighbours.clone()), (Source::Stopwatch, vec![Source::Recording, Source::Timer]));
        settle(&mut island);
        assert_eq!(island.current, island.to);
        let pointer = island.covered(island.to);
        assert!(pointer.left < island.to.left && pointer.right > island.to.right, "the neighbours take the pointer too");
        // Nothing live: back to the idle pill.
        island.set_live(Vec::new(), now);
        assert_eq!((island.content.kind, island.neighbours.len()), (Kind::Idle, 0));
    }

    #[test]
    fn passing_moments_hold_then_rest_and_the_card_is_not_interrupted() {
        let now = Instant::now();
        let mut island = IslandState::new(true);
        island.set_live(vec![Source::Media], now);
        island.show_volume(40, false, now);
        assert_eq!((island.content.kind, island.deadline()), (Kind::Volume, Some(now + VOLUME_HOLD)));
        assert_eq!(island.level_shown, 40.0, "a level shows where it is");
        island.show_volume(80, false, now + Duration::from_millis(100));
        settle(&mut island);
        assert_eq!(island.level_shown, 80.0, "and runs to the new value");
        island.expire(now + Duration::from_millis(1000), false);
        assert_eq!(island.content.kind, Kind::Volume, "not yet");
        island.expire(now + VOLUME_HOLD + Duration::from_millis(200), false);
        assert_eq!((island.content.kind, island.deadline()), (Kind::Compact, None));
        // Charging fills from empty and keeps its light for 3 s.
        island.show_charge(70, now);
        assert_eq!(island.level_shown, 0.0);
        let frames = settle(&mut island);
        assert!(frames >= 179, "about 3 s of frames, got {frames}");
        // A notice the pointer rests on stays.
        island.show_notice(now);
        island.expire(now + NOTICE_HOLD, true);
        assert_eq!((island.content.kind, island.deadline()), (Kind::Notice, Some(now + NOTICE_HOLD + NOTICE_KEEP)));
        island.expire(now + NOTICE_HOLD + NOTICE_KEEP, false);
        assert_eq!(island.content.kind, Kind::Compact);
        // The open card ignores volume; its source ending closes it.
        island.set_expanded(true, now);
        assert_eq!((island.content.kind, island.content.source), (Kind::Card, Source::Media));
        island.show_volume(10, false, now);
        assert_eq!(island.content.kind, Kind::Card);
        island.set_live(Vec::new(), now);
        assert_eq!(island.content.kind, Kind::Idle);
    }

    #[test]
    fn the_squircle_pill_steps_between_activities_by_its_slivers() {
        let now = Instant::now();
        let mut island = IslandState::new(true);
        island.squircle = true;
        island.set_live(vec![Source::Timer, Source::Media, Source::Recording], now);
        assert_eq!(island.content.source, Source::Recording);
        assert!(island.sliver(-1).is_none() && island.sliver(1).is_some(), "only those after");
        island.step_activity(1, now);
        assert_eq!((island.content.source, island.swap), (Source::Timer, 1), "comes from the right");
        assert!(island.sliver(-1).is_some() && island.sliver(1).is_some());
        island.step_activity(-1, now);
        assert_eq!((island.content.source, island.swap), (Source::Recording, -1));
        island.set_expanded(true, now);
        assert_eq!((island.to.top, island.to.right - island.to.left), (SQUIRCLE_CARD_TOP, SQUIRCLE_ACTIVITY_WIDTH), "the activity card drops below");
    }

    #[test]
    fn without_animations_the_shape_jumps() {
        let now = Instant::now();
        let mut island = IslandState::new(false);
        island.set_live(vec![Source::Timer], now);
        assert_eq!(island.current, target_shape(&island.content));
        assert!(!island.step(1.0 / 60.0));
    }
}

//! The notification centre (`native/src/launcher/NoticePanel.cpp`, `NoticeSwipe.cpp`; C# NotificationWindow, UI 9.5,
//! non-Dex): a 394 x 584 glass panel above the status pill with the time and date (the calendar) and the
//! do-not-disturb key, "알림  N" and "모두 지우기", the Windows notifications grouped by app as capsules (title and
//! time, two lines of body, the group's count; a group unfolds into its cards, a long one shows its text whole),
//! "빠른 설정  ›", and "Windows 알림 연결" while access is missing.
//!
//! Clearing is the user's own act only: "모두 지우기" and a card swiped away remove real Windows notifications, and
//! nothing else does. Access is never asked for unless "Windows 알림 연결" is pressed. Previews show a sample list
//! ([`Notices::probe_sample`]) that removes only from itself.
//!
//! A capsule shows its sender's logo (the installed app's icon); a right click offers "삭제" for one notification
//! and "이 앱의 알림 모두 지우기" for a folded group — the user's own act, as a swipe.
//!
//! ponytail: the pictures a notification brings and the logo on unfolded cards, the cards' unfold motion and the
//! unseen count for the dock clock's badge are not drawn yet.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_widgets::text::TextAlign;
use otb_winrt::notification_feed::{NotificationAccess, NotificationCommand, NotificationFeedService, NotificationItem, NotificationState};
use otb_winrt::service::Subscription;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL};
use windows::core::Result as WinResult;

use crate::panel::{Painter, PanelContent, Placing};

const WIDTH: f32 = 394.0;
const HEIGHT: f32 = 584.0;
pub const RADIUS: f32 = 30.0;
const LEFT: f32 = 20.0;
const TOP: f32 = 22.0;
const RIGHT: f32 = 20.0;
const BOTTOM: f32 = 16.0;

const DISTURB: i32 = 1;
const CLEAR: i32 = 2;
const ACCESS: i32 = 3;
const QUICK: i32 = 4;
const CLOCK: i32 = 5;
const GROUPS: i32 = 100;
const HEADERS: i32 = 400;
const ITEMS: i32 = 1000;
const MORE: i32 = 100_000;
const OUTPUT: i32 = 6;
const SHUFFLE: i32 = 7;
const PREVIOUS: i32 = 8;
const PLAY: i32 = 9;
const NEXT: i32 = 10;
const SEEK: i32 = 11;
const MEDIA_IDS: crate::media_card::MediaIds = crate::media_card::MediaIds { output: OUTPUT, shuffle: SHUFFLE, previous: PREVIOUS, play: PLAY, next: NEXT, seek: SEEK };

/// What the notification centre asks of its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeRequest {
    /// "빠른 설정  ›": quick settings takes its place.
    Quick,
    /// The clock: the calendar beside it.
    Calendar,
    /// A notification pressed: its app comes forward.
    Open(NotificationItem),
    /// The media card's output key: the sound page.
    Sound,
}

type FeedSub = Subscription<NotificationState, NotificationCommand, otb_winrt::notification_feed::NotificationWorkerDriver<otb_winrt::notification_feed::WinRtNotificationBackend>>;
type MediaSub = Subscription<otb_winrt::media_session::MediaState, otb_winrt::media_session::MediaCommand, otb_winrt::media_session::MediaWorkerDriver<otb_winrt::media_session::WinRtMediaBackend>>;
type AudioSub = Subscription<otb_system::audio::AudioState, otb_system::audio::AudioCommand, otb_system::audio::AudioWorkerDriver<otb_system::Win32AudioBackend>>;
type DndSub = Subscription<otb_system::DndState, otb_system::DndCommand, otb_system::dnd::DndWorkerDriver<otb_system::QuietHoursDndBackend>>;

/// The sources it watches while open.
#[derive(Clone, Default)]
pub struct NoticeServices {
    pub feed: Option<Arc<NotificationFeedService>>,
    pub dnd: Option<Arc<otb_system::DndService>>,
    /// What plays (the card at the top of the list) and the output's name for it.
    pub media: Option<Arc<otb_winrt::media_session::MediaSessionService>>,
    pub audio: Option<Arc<otb_system::AudioService>>,
}

/// A card dragged sideways (`NotificationSwipe`): it leaves the list or springs back.
#[derive(Debug, Clone, Default)]
struct Swipe {
    id: i32,
    /// Kept by notification: the list may change underneath.
    targets: Vec<u32>,
    origin: Point,
    width: f32,
    offset: f32,
    velocity: f32,
    last_offset: f32,
    last_at: Option<Instant>,
    dragging: bool,
    settling: bool,
    remove: bool,
    from: f32,
    to: f32,
    elapsed: f64,
}

/// `NotificationSwipe.Commits`: far enough, or a quick flick the same way.
fn commits(distance: f32, velocity: f32, width: f32) -> bool {
    let reach = 64.0f32.max(120.0f32.min(width * 0.28));
    distance.abs() >= reach || (distance.abs() >= 32.0 && velocity.abs() > 0.7 && (distance > 0.0) == (velocity > 0.0))
}

/// `NotificationStack.AppKey`: the app id, else its name, else the item itself.
fn app_key(item: &NotificationItem) -> String {
    if !item.app_id.is_empty() {
        format!("id:{}", item.app_id)
    } else if !item.app_name.is_empty() {
        format!("name:{}", item.app_name)
    } else {
        format!("unknown:{}", item.id)
    }
}

/// `NotificationStack.Group`: by app, each newest first, the groups by their newest item (the feed is newest first).
fn groups(items: &[NotificationItem]) -> Vec<(String, Vec<usize>)> {
    let mut out: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let key = app_key(item);
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some((_, list)) => list.push(i),
            None => out.push((key, vec![i])),
        }
    }
    out
}

/// "H:mm" of a notification's FILETIME ticks, local.
fn time_of(created: i64) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let utc = FILETIME { dwLowDateTime: created as u32, dwHighDateTime: (created >> 32) as u32 };
    let (mut universal, mut at) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: plain conversions between locals (the current time zone).
    unsafe {
        let _ = FileTimeToSystemTime(&utc, &mut universal);
        let _ = SystemTimeToTzSpecificLocalTime(None, &universal, &mut at);
    }
    format!("{}:{:02}", at.wHour, at.wMinute)
}

pub struct Notices {
    services: NoticeServices,
    feed: Option<FeedSub>,
    dnd_sub: Option<DndSub>,
    window: isize,
    state: NotificationState,
    dnd: otb_system::DndState,
    /// A sample list (previews): presses and swipes change only it.
    probe: bool,
    expanded: HashSet<String>,
    full: HashSet<u32>,
    scroll: f32,
    list_height: f32,
    view: Rect,
    /// Card areas as last drawn, for swipes.
    hits: Vec<(Rect, i32)>,
    swipe: Swipe,
    requests: Vec<NoticeRequest>,
    close: bool,
    next_second: Option<Instant>,
    media_sub: Option<MediaSub>,
    audio_sub: Option<AudioSub>,
    media: otb_winrt::media_session::MediaState,
    device: String,
    card: crate::media_card::MediaCard,
    wave_due: Option<Instant>,
    /// The senders' logos, and the right-click menu (its items, where, for which card).
    icons: otb_dock::paint::DockIcons,
    menu: Option<(Vec<otb_widgets::glass_menu::GlassMenuItem>, windows::Win32::Foundation::POINT, i32)>,
}

impl Notices {
    pub fn new(services: NoticeServices) -> Self {
        Self {
            services,
            feed: None,
            dnd_sub: None,
            window: 0,
            state: NotificationState::default(),
            dnd: otb_system::DndState::default(),
            probe: false,
            expanded: HashSet::new(),
            full: HashSet::new(),
            scroll: 0.0,
            list_height: 0.0,
            view: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0),
            hits: Vec::new(),
            swipe: Swipe::default(),
            requests: Vec::new(),
            close: false,
            next_second: None,
            media_sub: None,
            audio_sub: None,
            media: otb_winrt::media_session::MediaState::default(),
            device: String::new(),
            card: crate::media_card::MediaCard::new(MEDIA_IDS),
            wave_due: None,
            icons: otb_dock::paint::DockIcons::with_capacity(16),
            menu: None,
        }
    }

    /// The sender's logo (`NoticePanel::Logo`: the installed app's icon), 42 DIPs.
    fn logo(&mut self, p: &Painter<'_, '_>, item: &NotificationItem) -> Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap> {
        if item.app_id.is_empty() || self.probe {
            return None;
        }
        let source = format!("shell:AppsFolder\\{}", item.app_id);
        self.icons.bitmap_for(&p.dc, &item.app_id, move || source, (42.0 * p.scale()).round() as u32)
    }

    pub fn take_requests(&mut self) -> Vec<NoticeRequest> {
        std::mem::take(&mut self.requests)
    }

    /// How many notifications it shows (the probe's check).
    pub fn count(&self) -> usize {
        self.state.items.len()
    }

    /// Previews: four sample notifications (three from one app) in place of Windows' own; nothing reaches Windows.
    pub fn probe_sample(&mut self, unfold: bool) {
        self.probe = true;
        let now = {
            // SAFETY: reads the system time.
            let ft = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
            (i64::from(ft.dwHighDateTime) << 32) | i64::from(ft.dwLowDateTime)
        };
        let item = |id: u32, app: &str, title: &str, body: &str, minutes: i64| NotificationItem {
            id,
            app_id: format!("Sample.{app}"),
            app_name: app.into(),
            title: title.into(),
            body: body.into(),
            created_ticks: now - minutes * 600_000_000,
            rich_buds: false,
        };
        self.state = NotificationState {
            version: 1,
            access: NotificationAccess::Allowed,
            items: vec![
                item(1, "Messages", "Hosung", "Are we still on for the build review this afternoon?", 2),
                item(2, "Messages", "Team", "The release notes draft is ready for a look.", 9),
                item(3, "Calendar", "Design sync", "In 15 minutes · Room 4", 12),
                item(4, "Messages", "Build bot", "Nightly build passed: 412 tests, 0 failures, a long line of words to wrap onto a second and a third line.", 30),
            ],
        };
        if unfold {
            self.expanded.insert("id:Sample.Messages".into());
        }
    }

    fn waker(&self) -> otb_winrt::Waker {
        let target = self.window;
        Arc::new(move || {
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { PostMessageW(Some(HWND(target as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
        })
    }

    fn allowed(&self) -> bool {
        self.state.access == NotificationAccess::Allowed
    }

    /// The notifications a card stands for (a folded group: all of the app's).
    fn targets(&self, id: i32) -> Vec<u32> {
        let items = &self.state.items;
        if id >= MORE {
            return Vec::new();
        }
        if id >= ITEMS {
            return items.get((id - ITEMS) as usize).map(|i| vec![i.id]).unwrap_or_default();
        }
        if (GROUPS..HEADERS).contains(&id) {
            return groups(items).get((id - GROUPS) as usize).map(|(_, list)| list.iter().map(|&i| items[i].id).collect()).unwrap_or_default();
        }
        Vec::new()
    }

    /// Removes these notifications: from Windows (the user swiped them away), or from the sample.
    fn remove(&mut self, ids: &[u32]) {
        if self.probe {
            self.state.items.retain(|i| !ids.contains(&i.id));
            return;
        }
        if let Some(feed) = &self.services.feed {
            for id in ids {
                feed.send(NotificationCommand::Remove(*id));
            }
        }
    }

    // --- drawing ------------------------------------------------------------------------------------------------

    fn card_colors(&self, p: &Painter<'_, '_>) -> (Color, Color, Color) {
        // NotificationStyle: pale cards with dark words, or #C92A3331 with light ones in the dark look.
        if p.look.dark || !p.look.day {
            (Color::from_rgba8(0x2A, 0x33, 0x31, 0xC9), Color::from_rgba8(0xF5, 0xF7, 0xFA, 0xFF), Color::from_rgba8(0xCD, 0xD4, 0xDE, 0xFF))
        } else {
            (Color::from_rgba8(0xF7, 0xFF, 0xF9, 0xBD), Color::from_rgba8(0x14, 0x20, 0x1C, 0xFF), Color::from_rgba8(0x3D, 0x4B, 0x45, 0xFF))
        }
    }

    /// In the dark look a card is the panels' card face (film and rim), else its pale tint.
    fn paint_card(&self, p: &mut Painter<'_, '_>, card: Rect, radius: f32, face: Color) -> WinResult<()> {
        if !p.look.day {
            return p.card(card, radius);
        }
        p.fill(card, radius, face)
    }

    /// Draws a card where the swipe holds it.
    fn swiped(&self, p: &mut Painter<'_, '_>, id: i32, card: Rect, body: impl FnOnce(&mut Painter<'_, '_>) -> WinResult<()>) -> WinResult<()> {
        let s = &self.swipe;
        if id != s.id || (!s.dragging && !s.settling) || self.targets(id) != s.targets {
            return body(p);
        }
        let mut opacity = 0.18f32.max(1.0 - s.offset.abs() / card.width().max(1.0) * 0.7);
        if s.settling && s.remove {
            opacity *= (1.0 - s.elapsed / 0.17).max(0.0) as f32;
        }
        p.moved(s.offset, 0.0, opacity, body)
    }

    fn more(&self, p: &mut Painter<'_, '_>, item: usize, rect: Rect, ink: Color) -> WinResult<()> {
        let whole = self.state.items.get(item).is_some_and(|i| self.full.contains(&i.id));
        // The chevron points down to show more, up to fold.
        let glyph: &'static str = if whole { "M5,15 L12,8 19,15" } else { "M5,9 L12,16 19,9" };
        p.press(MORE + item as i32, rect, |p| p.glyph(glyph, Point::new((rect.left + rect.right) / 2.0, (rect.top + rect.bottom) / 2.0), 13.0, ink))
    }

    /// One notification as a card of an unfolded group, or alone with its text whole: its height.
    fn entry_height(&self, p: &mut Painter<'_, '_>, item: &NotificationItem, grouped: bool) -> f32 {
        let w = (p.width - RIGHT - 38.0) - (LEFT + 13.0);
        let whole = self.full.contains(&item.id);
        let title = p.text_height(&item.title, 14.0, 600, w);
        let body = p.text_height(&item.body, 12.0, 400, w);
        (if grouped { 8.0 } else { 13.0 }) + 14.0 + 7.0 + if whole { title } else { title.min(44.0) } + 4.0 + if whole { body } else { body.min(90.0) } + 31.0
    }

    fn draw_entry(&self, p: &mut Painter<'_, '_>, item: &NotificationItem, row: Rect, grouped: bool, ink: Color, soft: Color) -> WinResult<()> {
        let (left, right) = (row.left + 13.0, p.width - RIGHT - 38.0);
        let w = right - left;
        let whole = self.full.contains(&item.id);
        let mut y = row.top + if grouped { 8.0 } else { 13.0 };
        let when = if grouped { time_of(item.created_ticks) } else { format!("{}  ·  {}", item.app_name, time_of(item.created_ticks)) };
        p.label(&when, 10.0, 400, TextAlign::Leading, Rect::from_ltrb(left, y, right, y + 14.0), soft)?;
        y += 14.0 + 7.0;
        let mut title_h = p.text_height(&item.title, 14.0, 600, w);
        if !whole {
            title_h = title_h.min(44.0);
        }
        p.paragraph(&item.title, 14.0, 600, TextAlign::Leading, Rect::from_ltrb(left, y, right, y + title_h), ink)?;
        y += title_h + 4.0;
        let mut body_h = p.text_height(&item.body, 12.0, 400, w);
        if !whole {
            body_h = body_h.min(90.0);
        }
        p.paragraph(&item.body, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(left, y, right, y + body_h), ink)
    }

    /// A folded group or a single notification as a capsule (at least 80 high, a pill); its height with the gaps.
    fn capsule(&mut self, p: &mut Painter<'_, '_>, index: usize, list: &[usize], top: f32, draw: bool) -> WinResult<f32> {
        let item = self.state.items[list[0]].clone();
        let grouped = list.len() > 1;
        let (left, right) = (LEFT, p.width - RIGHT);
        let (face, ink, soft) = self.card_colors(p);
        let id = GROUPS + index as i32;
        if !grouped && self.full.contains(&item.id) {
            let height = self.entry_height(p, &item, false);
            if draw {
                let card = Rect::from_ltrb(left, top + 4.0, right, top + 4.0 + height);
                self.hits.push((card, id));
                self.swiped(p, id, card, |p| {
                    p.press(id, card, |p| {
                        self.paint_card(p, card, 28.0, face)?;
                        self.draw_entry(p, &item, card, false, ink, soft)
                    })?;
                    self.more(p, list[0], Rect::from_ltrb(right - 34.0, card.bottom - 32.0, right - 7.0, card.bottom - 5.0), soft)
                })?;
            }
            return Ok(4.0 + height + 7.0);
        }
        let right_column = if grouped { 28.0 } else { 12.0 };
        let logo = if draw { self.logo(p, &item) } else { None };
        // The column is kept while the icon is still being read, so the text does not move when it comes.
        let icon_column = if item.app_id.is_empty() || self.probe { 0.0 } else { 53.0 };
        let (text_left, text_right) = (left + 16.0 + icon_column, right - if grouped { 17.0 } else { 39.0 } - right_column);
        let time = time_of(item.created_ticks);
        let time_w = p.text_width(&time, 10.0, 400) + 1.0;
        let title_h = 19.0;
        let body_h = if item.body.is_empty() { 0.0 } else { 38.0f32.min(p.text_height(&item.body, 12.0, 400, text_right - text_left)) };
        let content = title_h + if item.body.is_empty() { 0.0 } else { 3.0 + body_h };
        let height = 80.0f32.max(content + 34.0);
        if !draw {
            return Ok(4.0 + height + 7.0);
        }
        let card = Rect::from_ltrb(left, top + 4.0, right, top + 4.0 + height);
        self.hits.push((card, id));
        let long = !grouped && (p.text_width(&item.title, 14.0, 600) > text_right - text_left - time_w - 8.0 || (!item.body.is_empty() && p.text_height(&item.body, 12.0, 400, text_right - text_left) > 38.0));
        let count = list.len();
        self.swiped(p, id, card, |p| {
            p.press(id, card, |p| {
                self.paint_card(p, card, 64.0f32.min(height / 2.0), face)?;
                if let Some(logo) = &logo {
                    let mid = (card.top + card.bottom) / 2.0;
                    p.bitmap(logo, Rect::from_ltrb(left + 16.0, mid - 21.0, left + 58.0, mid + 21.0));
                }
                let y = (card.top + card.bottom) / 2.0 - content / 2.0;
                p.label(&time, 10.0, 400, TextAlign::Trailing, Rect::from_ltrb(text_right - time_w, y + 1.0, text_right, y + 1.0 + title_h), soft)?;
                p.label(&item.title, 14.0, 600, TextAlign::Leading, Rect::from_ltrb(text_left, y, text_right - time_w - 8.0, y + title_h), ink)?;
                p.paragraph(&item.body, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(text_left, y + title_h + 3.0, text_right, y + title_h + 3.0 + body_h), ink)?;
                if grouped {
                    p.label(&count.to_string(), 18.0, 400, TextAlign::Trailing, Rect::from_ltrb(right - 17.0 - right_column - 5.0, card.top, right - 17.0, card.bottom), soft)?;
                }
                Ok(())
            })?;
            if long {
                let mid = (card.top + card.bottom) / 2.0;
                self.more(p, list[0], Rect::from_ltrb(right - 33.0, mid - 13.5, right - 6.0, mid + 13.5), soft)?;
            }
            Ok(())
        })?;
        Ok(4.0 + height + 7.0)
    }

    /// An unfolded group: "App  ·  N개" with a chevron, then a card per item (radius 28).
    fn unfolded(&mut self, p: &mut Painter<'_, '_>, index: usize, list: &[usize], top: f32, draw: bool) -> WinResult<f32> {
        let items: Vec<NotificationItem> = list.iter().map(|&i| self.state.items[i].clone()).collect();
        let heights: Vec<f32> = items.iter().map(|i| self.entry_height(p, i, true)).collect();
        let total = 8.0 + 28.0 + heights.iter().sum::<f32>();
        if !draw {
            return Ok(4.0 + total + 7.0);
        }
        let (left, right) = (LEFT, p.width - RIGHT);
        let (face, ink, soft) = self.card_colors(p);
        let card = Rect::from_ltrb(left, top + 4.0, right, top + 4.0 + total);
        self.paint_card(p, card, 28.0, face)?;
        let heading = format!("{}  ·  {}{}", items[0].app_name, items.len(), if otb_i18n::is_korean() { "개" } else { "" });
        let header = Rect::from_ltrb(left + 13.0, card.top + 8.0, right - 38.0, card.top + 36.0);
        let heading_w = p.text_width(&heading, 11.0, 400);
        p.press(HEADERS + index as i32, header, |p| {
            p.label(&heading, 11.0, 400, TextAlign::Leading, header, soft)?;
            p.glyph("M5,15 L12,8 19,15", Point::new(header.left + heading_w + 13.5, (header.top + header.bottom) / 2.0), 13.0, soft)
        })?;
        let mut y = card.top + 36.0;
        for (i, item) in items.iter().enumerate() {
            let row = Rect::from_ltrb(left, y, right, y + heights[i]);
            let id = ITEMS + list[i] as i32;
            self.hits.push((row, id));
            self.swiped(p, id, row, |p| p.press(id, row, |p| self.draw_entry(p, item, row, true, ink, soft)))?;
            let w = right - 38.0 - (left + 13.0);
            if self.full.contains(&item.id) || p.text_height(&item.title, 14.0, 600, w) > 44.0 || p.text_height(&item.body, 12.0, 400, w) > 90.0 {
                self.more(p, list[i], Rect::from_ltrb(right - 34.0, row.bottom - 32.0, right - 7.0, row.bottom - 5.0), soft)?;
            }
            y += heights[i];
        }
        Ok(4.0 + total + 7.0)
    }

    fn draw_list(&mut self, p: &mut Painter<'_, '_>, top: f32, bottom: f32) -> WinResult<()> {
        let (ink, soft) = (p.ink(), p.muted());
        let (left, right) = (LEFT, p.width - RIGHT);
        self.view = Rect::from_ltrb(0.0, top, p.width, bottom);
        self.hits.clear();
        let list = if self.allowed() { groups(&self.state.items) } else { Vec::new() };
        let open = |s: &Self, key: &str, n: usize| n > 1 && s.expanded.contains(key);
        // The media card first while something plays: 130 high, radius 28, 12 above the cards.
        let playing = self.media.active && !self.media.title.is_empty();
        let media_space = if playing { 130.0 + 12.0 } else { 0.0 };
        let mut total = media_space;
        for (i, (key, items)) in list.iter().enumerate() {
            total += if open(self, key, items.len()) { self.unfolded(p, i, items, 0.0, false)? } else { self.capsule(p, i, items, 0.0, false)? };
        }
        self.list_height = total;
        self.scroll = self.scroll.clamp(0.0, (total - self.view.height()).max(0.0));
        let scroll = self.scroll;
        let most = (total - self.view.height()).max(0.0);
        p.scrolled(self.view, (scroll > 0.5, scroll < most - 0.5), |p| {
            if playing {
                let media = self.media.clone();
                let device = self.device.clone();
                self.card.draw(p, Rect::from_ltrb(left, top - scroll, right, top - scroll + 130.0), 28.0, &media, &device)?;
            }
            let top = top + media_space;
            if list.is_empty() {
                // "알림이 없습니다." or why there are none.
                let message = otb_i18n::t(if self.allowed() { "알림이 없습니다." } else { "Windows 알림 연결" });
                let why = match self.state.access {
                    NotificationAccess::Unavailable => "Windows 알림이 아직 연결되지 않았습니다. 아래 버튼으로 연결하세요.",
                    NotificationAccess::Denied => "Windows 설정에서 알림 접근이 꺼져 있습니다.",
                    NotificationAccess::Allowed => "",
                    _ => "알림을 읽으려면 Windows의 허용이 필요합니다.",
                };
                let y = top + 36.0;
                p.label(&message, 15.0, 600, TextAlign::Center, Rect::from_ltrb(left + 20.0, y, right - 20.0, y + 22.0), ink)?;
                if !why.is_empty() {
                    p.paragraph(&otb_i18n::t(why), 12.0, 400, TextAlign::Center, Rect::from_ltrb(left + 20.0, y + 31.0, right - 20.0, y + 91.0), soft)?;
                }
                return Ok(());
            }
            let mut y = top - scroll;
            for (i, (key, items)) in list.iter().enumerate() {
                let unfolded = open(self, key, items.len());
                let h = if unfolded { self.unfolded(p, i, items, y, false)? } else { self.capsule(p, i, items, y, false)? };
                if y + h >= top && y <= bottom {
                    if unfolded {
                        self.unfolded(p, i, items, y, true)?;
                    } else {
                        self.capsule(p, i, items, y, true)?;
                    }
                }
                y += h;
            }
            Ok(())
        })
    }

    fn settle(&mut self, remove: bool) {
        let s = &mut self.swipe;
        s.dragging = false;
        s.settling = true;
        s.remove = remove;
        s.from = s.offset;
        s.to = if remove { s.offset.signum() * 100.0f32.max(s.width + 28.0) } else { 0.0 };
        s.elapsed = 0.0;
    }
}

impl PanelContent for Notices {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
        self.icons.set_wake(window);
    }

    /// A right click (`NoticePanel::Menu`): one notification can be deleted; a folded group offers its app's all.
    fn context(&mut self, id: i32) {
        let targets = self.targets(id);
        if targets.is_empty() {
            return;
        }
        let label = if id < ITEMS && targets.len() > 1 { "이 앱의 알림 모두 지우기" } else { "삭제" };
        let mut at = windows::Win32::Foundation::POINT::default();
        // SAFETY: a plain pointer read.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) };
        self.menu = Some((vec![otb_widgets::glass_menu::GlassMenuItem::action(1, otb_i18n::t(label))], at, id));
    }

    fn take_menu(&mut self) -> Option<(Vec<otb_widgets::glass_menu::GlassMenuItem>, windows::Win32::Foundation::POINT)> {
        self.menu.as_ref().map(|(items, at, _)| (items.clone(), *at))
    }

    fn menu_chosen(&mut self, choice: i32) {
        let Some((_, _, id)) = self.menu.take() else { return };
        if choice == 1 {
            let targets = self.targets(id);
            self.remove(&targets);
        }
    }

    fn load(&mut self) {
        let wake = self.waker();
        if !self.probe {
            // Reading only: access is never asked for here (only "Windows 알림 연결" asks).
            self.feed = self.services.feed.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
            self.expanded.clear();
            self.full.clear();
        }
        self.dnd_sub = self.services.dnd.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
        self.media_sub = self.services.media.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
        self.audio_sub = self.services.audio.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
        self.card.reset();
        self.poll();
        (self.scroll, self.swipe, self.close) = (0.0, Swipe::default(), false);
        self.next_second = Some(next_second());
    }

    fn left(&mut self) {
        self.media_sub = None;
        self.audio_sub = None;
        self.wave_due = None;
        self.feed = None;
        self.dnd_sub = None;
        self.next_second = None;
        self.swipe = Swipe::default();
    }

    fn released(&mut self) {
        self.card.release();
        self.icons = otb_dock::paint::DockIcons::with_capacity(16);
        self.icons.set_wake(HWND(self.window as *mut _));
    }

    fn poll(&mut self) -> bool {
        let mut changed = self.icons.take_arrived();
        if let Some(s) = self.feed.as_ref().and_then(|s| s.receiver().try_iter().last())
            && !self.probe
        {
            changed |= s != self.state;
            self.state = s;
        }
        if let Some(s) = self.dnd_sub.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            changed |= s != self.dnd;
            self.dnd = s;
        }
        if let Some(s) = self.media_sub.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            changed |= s != self.media;
            self.media = s;
        }
        if let Some(s) = self.audio_sub.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            changed |= s.device_name != self.device;
            self.device = s.device_name;
        }
        if changed {
            self.wave_due = self.card.next_frame(&self.media, true);
        }
        changed
    }

    fn preferred(&self) -> (f32, f32) {
        (WIDTH, HEIGHT)
    }

    /// `DockGeometry.Popup`, as quick settings.
    fn position(&self, (w, h): (f32, f32), at: &Placing) -> Point {
        let (sw, sh) = at.screen;
        let y = sh - h - if at.vertical { 0.0 } else { at.band } - 8.0;
        Point::new((sw - w - 12.0).max(12.0), y.min(sh - h - 12.0).max(12.0))
    }

    fn due(&self) -> Option<Instant> {
        [self.next_second, self.wave_due].into_iter().flatten().min()
    }

    /// The clock's seconds and the media card's wave.
    fn time_changed(&mut self) -> bool {
        if self.next_second.is_some_and(|at| Instant::now() >= at) {
            self.next_second = Some(next_second());
        }
        self.wave_due = self.card.next_frame(&self.media, self.next_second.is_some());
        true
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let (ink, soft) = (p.ink(), p.muted());
        let (left, right) = (LEFT, p.width - RIGHT);
        // The header (66 high): the time (28 semibold) over the date (12), one key for the calendar; do not disturb
        // (42) at the right.
        // SAFETY: reads the local time.
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let time = format!("{}:{:02}:{:02}", now.wHour, now.wMinute, now.wSecond);
        let date = otb_shell::i18n::format_date(&now, "M월 d일 dddd");
        let header_h = 66.0;
        let block = TOP + (header_h - 37.0 - 17.0) / 2.0;
        let clock_w = p.text_width(&time, 28.0, 600).max(p.text_width(&date, 12.0, 400)) + 2.0;
        p.press(CLOCK, Rect::from_ltrb(left + 5.0, block, left + 5.0 + clock_w, block + 54.0), |p| {
            p.label(&time, 28.0, 600, TextAlign::Leading, Rect::from_ltrb(left + 5.0, block, right - 50.0, block + 37.0), ink)?;
            p.label(&date, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(left + 5.0, block + 37.0, right - 50.0, block + 54.0), soft)
        })?;
        let (dx, dy) = (right - 3.0 - 21.0, TOP + header_h / 2.0);
        let quiet = self.dnd.enabled;
        let (on_face, on_ink) = (otb_theme::on_face_color(p.look, 1.0), otb_theme::on_ink_color(p.look, 1.0));
        p.press(DISTURB, Rect::from_ltrb(dx - 21.0, dy - 21.0, dx + 21.0, dy + 21.0), |p| {
            if quiet {
                p.circle(Point::new(dx, dy), 21.0, on_face)?;
            } else {
                p.card(Rect::from_ltrb(dx - 21.0, dy - 21.0, dx + 21.0, dy + 21.0), 21.0)?;
            }
            p.named("dnd", Point::new(dx, dy), 20.0, if quiet { on_ink } else { ink }, None)
        })?;
        // "알림  N" and "모두 지우기" on a 39 row.
        let count = if self.allowed() { self.state.items.len() } else { 0 };
        let row = TOP + 79.0;
        p.reveal_row(0, |p| {
            let label = if count > 0 { format!("{}  {count}", otb_i18n::t("알림")) } else { otb_i18n::t("알림") };
            p.label(&label, 17.0, 600, TextAlign::Leading, Rect::from_ltrb(left + 6.0, row, right - 120.0, row + 39.0), ink)?;
            let clear_text = otb_i18n::t("모두 지우기");
            let clear_w = p.text_width(&clear_text, 13.0, 400) + 24.0 + 1.3;
            let clear = Rect::from_ltrb(right - 3.0 - clear_w, row, right - 3.0, row + 39.0);
            let alpha = if count > 0 { 1.0 } else { 0.4 };
            p.press(CLEAR, clear, |p| {
                p.faded(alpha, |p| {
                    p.card(clear, 19.5)?;
                    p.label(&clear_text, 13.0, 400, TextAlign::Center, clear, ink)
                })
            })
        })?;
        // The bottom keys: "Windows 알림 연결" (40) while access is missing, "빠른 설정  ›" (36) above.
        let mut bottom = p.height - BOTTOM;
        let allowed = self.allowed();
        p.reveal_row(1, |p| {
            if !allowed {
                let access = Rect::from_ltrb(left, bottom - 40.0, right, bottom);
                let word = otb_i18n::t("Windows 알림 연결");
                p.press(ACCESS, access, |p| {
                    p.card(access, 20.0)?;
                    p.label(&word, 13.0, 400, TextAlign::Center, access, ink)
                })?;
                bottom -= 48.0;
            }
            let quick = Rect::from_ltrb(left, bottom - 36.0, right, bottom);
            let word = format!("{}  ›", otb_i18n::t("빠른 설정"));
            p.press(QUICK, quick, |p| {
                p.card(quick, 18.0)?;
                p.label(&word, 13.0, 400, TextAlign::Center, quick, ink)
            })
        })?;
        let list_bottom = bottom - 36.0 - 8.0;
        p.reveal_row(2, |p| self.draw_list(p, row + 39.0 + 7.0, list_bottom))
    }

    fn pointer(&mut self, message: u32, at: Point) -> bool {
        if let Some(action) = self.card.pointer(message, at, &self.media) {
            if let Some(crate::media_card::MediaAction::Command(command)) = action
                && let Some(media) = &self.services.media
            {
                media.send(command);
            }
            return true;
        }
        if self.swipe.settling {
            return false;
        }
        match message {
            WM_LBUTTONDOWN => {
                self.swipe = Swipe::default();
                if let Some((rect, id)) = self.hits.iter().find(|(r, _)| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom).copied() {
                    self.swipe = Swipe { id, width: rect.width(), origin: at, targets: self.targets(id), last_at: Some(Instant::now()), ..Swipe::default() };
                }
                // A click still goes through.
                false
            }
            WM_MOUSEMOVE if self.swipe.id != 0 => {
                let (dx, dy) = (at.x - self.swipe.origin.x, at.y - self.swipe.origin.y);
                if !self.swipe.dragging {
                    if dy.abs() > 12.0 && dy.abs() > dx.abs() {
                        self.swipe = Swipe::default();
                        return false;
                    }
                    if dx.abs() < 12.0 || dx.abs() < dy.abs() * 1.2 {
                        return false;
                    }
                    self.swipe.dragging = true;
                }
                let now = Instant::now();
                if let Some(last) = self.swipe.last_at {
                    let ms = now.duration_since(last).as_secs_f32() * 1000.0;
                    if ms > 0.0 {
                        self.swipe.velocity = (dx - self.swipe.last_offset) / ms;
                    }
                }
                (self.swipe.last_at, self.swipe.last_offset, self.swipe.offset) = (Some(now), dx, dx);
                true
            }
            WM_LBUTTONUP if self.swipe.dragging => {
                // A pause before letting go is no flick.
                if self.swipe.last_at.is_some_and(|t| t.elapsed() > Duration::from_millis(100)) {
                    self.swipe.velocity = 0.0;
                }
                let remove = commits(self.swipe.offset, self.swipe.velocity, self.swipe.width);
                self.settle(remove);
                true
            }
            WM_LBUTTONUP => {
                self.swipe = Swipe::default();
                false
            }
            _ => false,
        }
    }

    fn step(&mut self, seconds: f64) -> bool {
        if !self.swipe.settling {
            return false;
        }
        self.swipe.elapsed += seconds;
        let span = if self.swipe.remove { 0.19 } else { 0.23 };
        let t = (self.swipe.elapsed / span).min(1.0);
        self.swipe.offset = self.swipe.from + (self.swipe.to - self.swipe.from) * otb_gfx::motion::spring_position(t, 1.0) as f32;
        if t >= 1.0 {
            let done = std::mem::take(&mut self.swipe);
            if done.remove {
                self.remove(&done.targets);
            }
            return false;
        }
        true
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        let next = (self.scroll - f32::from(delta) / 120.0 * 48.0).clamp(0.0, (self.list_height - self.view.height()).max(0.0));
        let moved = next != self.scroll;
        self.scroll = next;
        moved
    }

    fn pressed(&mut self, id: i32) {
        // A card that was swiped is not also clicked.
        if self.swipe.dragging || self.swipe.settling {
            return;
        }
        let list = groups(&self.state.items);
        match id {
            MORE.. => {
                let index = (id - MORE) as usize;
                if let Some(item) = self.state.items.get(index)
                    && !self.full.remove(&item.id)
                {
                    self.full.insert(item.id);
                }
            }
            ITEMS..MORE => {
                if let Some(item) = self.state.items.get((id - ITEMS) as usize).cloned() {
                    self.requests.push(NoticeRequest::Open(item));
                    self.close = true;
                }
            }
            HEADERS..ITEMS => {
                if let Some((key, _)) = list.get((id - HEADERS) as usize) {
                    self.expanded.remove(key);
                }
            }
            GROUPS..HEADERS => {
                let Some((key, items)) = list.get((id - GROUPS) as usize) else { return };
                // A folded group unfolds; a single notification opens.
                if items.len() > 1 {
                    self.expanded.insert(key.clone());
                } else {
                    self.requests.push(NoticeRequest::Open(self.state.items[items[0]].clone()));
                    self.close = true;
                }
            }
            OUTPUT => {
                self.requests.push(NoticeRequest::Sound);
                self.close = true;
            }
            SHUFFLE | PREVIOUS | PLAY | NEXT => {
                if let Some(crate::media_card::MediaAction::Command(command)) = self.card.pressed(id, &self.media)
                    && let Some(media) = &self.services.media
                {
                    media.send(command);
                }
            }
            CLOCK => self.requests.push(NoticeRequest::Calendar),
            QUICK => self.requests.push(NoticeRequest::Quick),
            DISTURB => {
                if self.dnd.available
                    && let Some(dnd) = &self.services.dnd
                {
                    dnd.send(otb_system::DndCommand::Toggle);
                }
            }
            // "모두 지우기": every notification, the user's own press.
            CLEAR => {
                if self.probe {
                    self.state.items.clear();
                } else if !self.state.items.is_empty()
                    && let Some(feed) = &self.services.feed
                {
                    feed.send(NotificationCommand::ClearAll);
                }
            }
            // "Windows 알림 연결": the only place access is asked for; a refusal changes only in Windows' settings.
            ACCESS => {
                if self.state.access == NotificationAccess::Denied {
                    let target = windows::core::HSTRING::from("ms-settings:privacy-notifications");
                    // SAFETY: opens the settings page with the shell.
                    unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), &target, None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
                } else if let Some(feed) = &self.services.feed
                    && !self.probe
                {
                    feed.send(NotificationCommand::RequestAccess);
                }
            }
            _ => {}
        }
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }
}

fn next_second() -> Instant {
    // SAFETY: reads the local time.
    let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    Instant::now() + Duration::from_millis(1010 - u64::from(now.wMilliseconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_by_app_and_swipes_commit_far_or_fast() {
        let mut n = Notices::new(NoticeServices::default());
        n.probe_sample(false);
        let g = groups(&n.state.items);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].1, vec![0, 1, 3], "the app's items newest first");
        assert_eq!(n.targets(GROUPS), vec![1, 2, 4], "a folded group stands for all of them");
        assert_eq!(n.targets(ITEMS + 2), vec![3]);
        assert!(commits(120.0, 0.0, 354.0) && !commits(60.0, 0.0, 354.0));
        assert!(commits(-40.0, -1.0, 354.0), "a flick");
        assert!(!commits(40.0, -1.0, 354.0), "not against its own way");
        // A sample swiped away leaves only the sample.
        n.remove(&[1, 2, 4]);
        assert_eq!(n.count(), 1);
        n.pressed(CLEAR);
        assert_eq!(n.count(), 0, "the sample is cleared; Windows is never asked");
    }
}

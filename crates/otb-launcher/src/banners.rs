//! The notification popups (`native/src/launcher/NoticeBanners.cpp`, C# NotificationBanners, non-Fluid): a new
//! Windows notification shows for 7 s as a card at the bottom right above the dock (370 wide, 98 or 126 high, radius
//! 27), at most three stacked upward 9 apart, one per app (a newer one from the same app takes its place and counts
//! "알림 N개"). Hovering keeps it; its X only hides it (Windows keeps the notification); a click opens the sending app.
//! Galaxy Connect's phone notifications (and Samsung's storage / camera sharing and browser helper) are small instead:
//! 330 wide, 54 or 68 high, radius 22, centred words, rising at the bottom centre, never taken by the island.
//!
//! Only notifications that arrive while the app runs count (the first reading is the baseline), only those created
//! in the last 25 s, and only for apps Windows lets show banners. While the C# One TaskBar runs it shows its own.
//! Nothing here removes a notification: the feed is only read.
//!
//! ponytail: the Fluid UI's pill and its unfolding, the icon's colour spill and the refraction still come with the
//! Fluid look; the sender's own logo (the notification's picture) with the notice centre's logos.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_gfx::{GraphicsDevice, WinComp};
use otb_widgets::text::TextAlign;
use otb_winrt::notification_feed::{NotificationAccess, NotificationItem, NotificationState};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect};
use windows::core::Result as WinResult;

use crate::panel::{DockSide, Painter, Panel, PanelContent, PanelStyle, Placing};

const RADIUS: f32 = 27.0;
const COMPACT_RADIUS: f32 = 22.0;
const SHOWN_FOR: Duration = Duration::from_secs(7);
const CLOSE_KEY: i32 = 1;
const CARD: i32 = 2;

fn key(item: &NotificationItem) -> (String, u32) {
    (item.app_id.clone(), item.id)
}

fn app_key(item: &NotificationItem) -> &str {
    if item.app_id.is_empty() { &item.app_name } else { &item.app_id }
}

/// `NotificationBanners.Fresh`: created between 5 s ahead and 25 s ago (`created` in 100 ns ticks since 1601).
fn fresh(created: i64, now: i64) -> bool {
    let age = (now - created) as f64 / 1e7;
    (-5.0..=25.0).contains(&age)
}

fn now_ticks() -> i64 {
    // SAFETY: plain clock read.
    let now = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    ((now.dwHighDateTime as i64) << 32) | now.dwLowDateTime as i64
}

fn read_dword(path: &str, name: &str, fallback: u32) -> u32 {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let mut value = fallback;
    let mut size = 4u32;
    // SAFETY: a DWORD read into a 4-byte value.
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, &windows::core::HSTRING::from(path), &windows::core::HSTRING::from(name), RRF_RT_REG_DWORD, None, Some((&mut value as *mut u32).cast()), Some(&mut size)) };
    if read.is_ok() { value } else { fallback }
}

/// `NotificationBanners.AppAllows`: Windows' banners are on, for all apps and for this one.
fn app_allows(app_id: &str) -> bool {
    if read_dword(r"Software\Microsoft\Windows\CurrentVersion\PushNotifications", "ToastEnabled", 1) == 0 {
        return false;
    }
    if app_id.is_empty() || app_id.contains(['\\', '/']) {
        return true;
    }
    let path = format!(r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\{app_id}");
    read_dword(&path, "Enabled", 1) != 0 && read_dword(&path, "ShowBanners", 1) != 0
}

/// `NotificationBanners.IsGalaxyConnect`: Galaxy Connect, Samsung's storage or camera sharing, the browser helper.
pub fn is_galaxy_connect(item: &NotificationItem) -> bool {
    let (id, app) = (item.app_id.to_lowercase(), item.app_name.to_lowercase());
    if id.contains("samsungcontinuityservice") || item.app_name == "갤럭시 커넥트" || app == "galaxy connect" {
        return true;
    }
    if id.contains("samsungelectronics") || app.contains("samsung") || item.app_name.contains("삼성") || item.app_name.contains("갤럭시") {
        let text = format!("{} {}", item.title, item.body).to_lowercase();
        if ["저장공간", "카메라 공유", "카메라를 공유", "storage sharing", "camera sharing", "share storage", "share camera"].iter().any(|p| text.contains(p)) {
            return true;
        }
    }
    id.contains("samsungaccountpluginforsa") || app.contains("browser helper") || id.contains("samsungbrowserhelper")
}

/// One popup: the app's notifications (newest first) and when it goes.
pub struct Card {
    entries: Vec<NotificationItem>,
    compact: bool,
    expires: Instant,
    /// Its place from the bottom (DIPs above the dock's band) in the stack.
    lift: f32,
    window: isize,
    icons: otb_dock::paint::DockIcons,
    opened: Option<NotificationItem>,
    close: bool,
}

impl Card {
    fn new(item: NotificationItem) -> Self {
        Self {
            compact: is_galaxy_connect(&item),
            entries: vec![item],
            expires: Instant::now() + SHOWN_FOR,
            lift: 0.0,
            window: 0,
            icons: otb_dock::paint::DockIcons::with_capacity(4),
            opened: None,
            close: false,
        }
    }

    fn entry(&self) -> &NotificationItem {
        &self.entries[0]
    }

    fn size(&self) -> (f32, f32) {
        let plain = self.entry().body.is_empty();
        if self.compact { (330.0, if plain { 54.0 } else { 68.0 }) } else { (370.0, if plain { 98.0 } else { 126.0 }) }
    }

    /// The pointer is over the card.
    fn hovered(&self) -> bool {
        let mut at = windows::Win32::Foundation::POINT::default();
        let mut rect = windows::Win32::Foundation::RECT::default();
        // SAFETY: plain cursor and window reads.
        unsafe { GetCursorPos(&mut at).is_ok() && GetWindowRect(HWND(self.window as *mut _), &mut rect).is_ok() && at.x >= rect.left && at.x < rect.right && at.y >= rect.top && at.y < rect.bottom }
    }
}

impl PanelContent for Card {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
        self.icons.set_wake(window);
    }

    fn activates(&self) -> bool {
        false
    }

    fn closes_outside(&self) -> bool {
        false
    }

    fn preferred(&self) -> (f32, f32) {
        self.size()
    }

    /// Bottom right above the dock, or (the small popup) bottom centre.
    fn position(&self, (w, h): (f32, f32), at: &Placing) -> Point {
        let bottom = at.work.bottom - 4.0 - self.lift;
        if self.compact { Point::new((at.screen.0 - w) / 2.0, bottom - h) } else { Point::new(at.work.right - w, bottom - h) }
    }

    fn released(&mut self) {
        self.icons = otb_dock::paint::DockIcons::with_capacity(4);
    }

    /// The card: the icon (32) in a 45 column, the app (11, "· 알림 N개"), the title (14 semibold, up to 39 high)
    /// and the body (12, up to 34 high); the X (13 in a 28 key) 7 from the top right. The small one has no app name
    /// and centres its icon (26) and words.
    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let (width, height) = (p.width, p.height);
        let entry = self.entry().clone();
        let muted = Color::from_rgba8(0xC4, 0xC7, 0xCE, 255);
        let (title_ink, words) = (Color::from_rgba8(0xF6, 0xF7, 0xF9, 255), Color::from_rgba8(0xD3, 0xD6, 0xDC, 255));
        let (title_ink, words, muted) = if p.look.day { (p.ink(), p.ink().with_alpha(0.82), p.muted()) } else { (title_ink, words, muted) };
        let whole = Rect::from_ltrb(0.0, 0.0, width, height);
        let icon_size = if self.compact { 26.0 } else { 32.0 };
        let pixels = (icon_size * p.scale()).round() as u32;
        let icon = (!entry.app_id.is_empty())
            .then(|| {
                let source = format!("shell:AppsFolder\\{}", entry.app_id);
                self.icons.bitmap_for(&p.dc, &entry.app_id.to_lowercase(), || source, pixels)
            })
            .flatten();
        let count = self.entries.len();
        let compact = self.compact;
        p.press(CARD, whole, |p| {
            if compact {
                let left = if icon.is_some() { (width - 44.0 - 37.0 - 200.0).max(0.0) / 2.0 + 14.0 } else { 14.0 };
                if let Some(icon) = &icon {
                    p.bitmap(icon, Rect::from_ltrb(left + 1.0, height / 2.0 - 13.0, left + 27.0, height / 2.0 + 13.0));
                }
                let x = left + if icon.is_some() { 37.0 } else { 0.0 };
                let right = width - 30.0;
                let title_h = 18.0;
                let body_h = if entry.body.is_empty() { 0.0 } else { 16.0 };
                let y = (height - (title_h + 2.0 + body_h)) / 2.0;
                p.label(&entry.title, 13.0, 600, TextAlign::Center, Rect::from_ltrb(x, y, right, y + title_h), title_ink)?;
                if !entry.body.is_empty() {
                    p.label(&entry.body, 11.5, 400, TextAlign::Center, Rect::from_ltrb(x, y + title_h + 2.0, right, y + title_h + 2.0 + body_h), words)?;
                }
                return Ok(());
            }
            let left = 17.0 + if icon.is_some() { 45.0 } else { 0.0 };
            let right = width - 33.0;
            let sender = if count > 1 { otb_i18n::t(&format!("{}  ·  알림 {count}개", entry.app_name)) } else { entry.app_name.clone() };
            let sender_h = 15.0;
            let title_h = p.text_height(&entry.title, 14.0, 600, (right - 12.0 - left).max(1.0)).min(39.0);
            let body_h = if entry.body.is_empty() { 0.0 } else { p.text_height(&entry.body, 12.0, 400, (right - 4.0 - left).max(1.0)).min(34.0) };
            let block = (if icon.is_some() { 39.0f32 } else { 0.0 }).max(sender_h + 5.0 + title_h + 3.0 + body_h);
            let mut y = 14.0 + ((height - 27.0 - block) / 2.0).max(0.0);
            if let Some(icon) = &icon {
                p.bitmap(icon, Rect::from_ltrb(18.5, y + 5.5, 50.5, y + 37.5));
            }
            p.label(&sender, 11.0, 400, TextAlign::Leading, Rect::from_ltrb(left, y, right, y + sender_h), muted)?;
            y += sender_h + 5.0;
            p.paragraph(&entry.title, 14.0, 600, TextAlign::Leading, Rect::from_ltrb(left, y, right - 12.0, y + title_h), title_ink)?;
            y += title_h + 3.0;
            if !entry.body.is_empty() {
                p.paragraph(&entry.body, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(left, y, right - 4.0, (y + 34.0).min(height - 13.0)), words)?;
            }
            Ok(())
        })?;
        let close = Rect::from_ltrb(width - 35.0, 7.0, width - 7.0, 35.0);
        p.press(CLOSE_KEY, close, |p| p.named("close", Point::new(width - 21.0, 21.0), 13.0, muted, None))
    }

    fn pressed(&mut self, id: i32) {
        if id == CARD {
            self.opened = Some(self.entry().clone());
        }
        self.close = true;
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }

    fn due(&self) -> Option<Instant> {
        Some(self.expires)
    }

    /// `NotificationBanners.Expire`: a hovered card gets 2 s more.
    fn time_changed(&mut self) -> bool {
        let now = Instant::now();
        if now < self.expires {
            return false;
        }
        if self.hovered() {
            self.expires = now + Duration::from_secs(2);
        } else {
            self.close = true;
        }
        false
    }
}

/// Picks the popups out of the feed's readings: the baseline, then the new and fresh ones (the three newest, oldest
/// first) that the app's settings allow.
#[derive(Default)]
pub struct BannerFeed {
    known: HashSet<(String, u32)>,
    baseline: bool,
}

impl BannerFeed {
    /// The notifications to pop up from this reading (none while the C# app shows its own).
    pub fn take(&mut self, state: &NotificationState, now: i64, allows: impl Fn(&str) -> bool) -> Vec<NotificationItem> {
        if state.access != NotificationAccess::Allowed {
            return Vec::new();
        }
        let current: HashSet<(String, u32)> = state.items.iter().map(key).collect();
        let mut fresh: Vec<NotificationItem> = state.items.iter().filter(|i| !self.known.contains(&key(i)) && self::fresh(i.created_ticks, now)).cloned().collect();
        self.known = current;
        if !std::mem::replace(&mut self.baseline, true) {
            return Vec::new();
        }
        fresh.sort_by_key(|i| i.created_ticks);
        if fresh.len() > 3 {
            fresh.drain(..fresh.len() - 3);
        }
        fresh.retain(|i| allows(&i.app_id));
        fresh
    }
}

/// The popups on screen.
pub struct Banners {
    feed: BannerFeed,
    cards: Vec<Panel<Card>>,
    opened: Vec<NotificationItem>,
}

impl Default for Banners {
    fn default() -> Self {
        Self::new()
    }
}

impl Banners {
    pub fn new() -> Self {
        Self { feed: BannerFeed::default(), cards: Vec::new(), opened: Vec::new() }
    }

    /// A new reading of the feed: cards whose notifications are gone go; new ones pop up unless `take` (the Buds
    /// popup, the island) shows them.
    pub fn observe(&mut self, comp: &mut WinComp, device: &GraphicsDevice, side: DockSide, state: &NotificationState, mut take: impl FnMut(&NotificationItem) -> bool) -> Vec<NotificationItem> {
        let current: HashSet<(String, u32)> = state.items.iter().map(key).collect();
        for card in &mut self.cards {
            card.content.entries.retain(|i| current.contains(&key(i)));
            if card.content.entries.is_empty() {
                card.hide_now();
            }
        }
        self.cards.retain(|c| !c.content.entries.is_empty());
        let fresh = if otb_storage::csharp_running() { Vec::new() } else { self.feed.take(state, now_ticks(), app_allows) };
        let mut shown = Vec::new();
        for item in fresh {
            shown.push(item.clone());
            if !is_galaxy_connect(&item) && take(&item) {
                continue;
            }
            self.show(comp, item);
        }
        self.layout(comp, device, side);
        shown
    }

    /// Previews (`Probe`): `items` pop up without the freshness, app and C# checks.
    pub fn probe(&mut self, comp: &mut WinComp, device: &GraphicsDevice, side: DockSide, items: Vec<NotificationItem>) {
        for item in items {
            self.show(comp, item);
        }
        self.layout(comp, device, side);
    }

    /// A card for `item`: its app's card takes it (and counts it), else a new card (the oldest goes past three).
    fn show(&mut self, comp: &mut WinComp, item: NotificationItem) {
        {
            if let Some(card) = self.cards.iter_mut().find(|c| app_key(c.content.entry()) == app_key(&item)) {
                card.content.entries.insert(0, item);
                card.content.expires = Instant::now() + SHOWN_FOR;
                card.repaint();
                return;
            }
            while self.cards.len() >= 3 {
                self.cards.remove(0).hide_now();
            }
            let content = Card::new(item);
            let radius = if content.compact { COMPACT_RADIUS } else { RADIUS };
            match Panel::new(comp, "One TaskBar \u{b7} notification popup", radius, PanelStyle::Appear, content) {
                Ok(card) => self.cards.push(card),
                Err(e) => tracing::warn!(%e, "notification popup"),
            }
        }
    }

    /// Stacked upward 9 apart (the small ones 8 apart in their own stack), the newest lowest.
    fn layout(&mut self, comp: &mut WinComp, device: &GraphicsDevice, side: DockSide) {
        let (mut normal, mut small) = (0.0f32, 0.0f32);
        for card in self.cards.iter_mut().rev() {
            let (_, h) = card.content.size();
            let lift = if card.content.compact { &mut small } else { &mut normal };
            let moved = (card.content.lift - *lift).abs() > 0.5;
            card.content.lift = *lift;
            *lift += h + if card.content.compact { 8.0 } else { 9.0 };
            let result = if card.visible() { if moved { card.place_again(comp, device, side) } else { Ok(()) } } else { card.open(comp, device, side) };
            if let Err(e) = result {
                tracing::warn!(%e, "notification popup not shown");
            }
        }
    }

    /// Frames, closes and clicks; the stack settles again when one goes.
    pub fn frame(&mut self, comp: &mut WinComp, device: &GraphicsDevice, side: DockSide) -> bool {
        let mut animating = false;
        for card in &mut self.cards {
            card.frame(comp, device);
            animating |= card.animating();
            if let Some(item) = card.content.opened.take() {
                self.opened.push(item);
            }
        }
        let before = self.cards.len();
        self.cards.retain(|c| c.visible() || c.animating());
        if self.cards.len() != before {
            self.layout(comp, device, side);
        }
        animating
    }

    pub fn next_wake(&self) -> Option<Duration> {
        self.cards.iter().filter_map(|c| c.next_wake()).min()
    }

    /// The notifications whose card was clicked (the sender opens).
    pub fn take_opened(&mut self) -> Vec<NotificationItem> {
        std::mem::take(&mut self.opened)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u32, app: &str, created: i64) -> NotificationItem {
        NotificationItem { id, app_id: app.into(), app_name: app.into(), title: format!("t{id}"), created_ticks: created, ..Default::default() }
    }

    #[test]
    fn only_new_and_fresh_notifications_after_the_baseline_pop_up() {
        let now = 1_000_000_000_000i64;
        let sec = 10_000_000i64;
        let mut feed = BannerFeed::default();
        let mut state = NotificationState { access: NotificationAccess::Allowed, items: vec![item(1, "a", now)], ..Default::default() };
        assert!(feed.take(&state, now, |_| true).is_empty(), "the first reading is the baseline");
        state.items.push(item(2, "b", now - 30 * sec));
        state.items.push(item(3, "c", now - sec));
        let shown = feed.take(&state, now, |_| true);
        assert_eq!(shown.iter().map(|i| i.id).collect::<Vec<_>>(), [3], "older than 25 s is not shown");
        assert!(feed.take(&state, now, |_| true).is_empty(), "a known one is not shown again");
        for id in 4..9 {
            state.items.push(item(id, "d", now - (9 - id as i64) * sec));
        }
        let shown = feed.take(&state, now, |app| app != "x");
        assert_eq!(shown.iter().map(|i| i.id).collect::<Vec<_>>(), [6, 7, 8], "the three newest, oldest first");
        state.access = NotificationAccess::Denied;
        assert!(feed.take(&state, now, |_| true).is_empty());
    }

    #[test]
    fn galaxy_connect_is_recognised() {
        let mut phone = item(1, "SAMSUNGELECTRONICSCoLtd.SamsungContinuityService_xyz!App", 0);
        assert!(is_galaxy_connect(&phone));
        phone = item(1, "Microsoft.Teams", 0);
        assert!(!is_galaxy_connect(&phone));
        phone.app_name = "Samsung Settings".into();
        phone.body = "카메라 공유를 시작했습니다".into();
        assert!(is_galaxy_connect(&phone));
    }
}

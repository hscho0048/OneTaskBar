//! The settings window (`SettingsWindow.cpp`, `SettingsNavigation.cpp`): 1000 x 740 in the middle of the screen, an
//! ordinary window; on the left the UI version, the pages (or the search's matches) and "One TaskBar 종료", the search
//! box at the bottom; on the right the chosen page's cards, scrolled by the wheel; a drop-down list over everything while
//! it is open. Sliders write once, when let go; text boxes on Enter (the watts box also when it is left).
//!
//! Under the UI version a small code-drawn miniature of quick settings in that version (C# `UIVersionPreview`) and
//! its description. A page shown (opened, or another one chosen) brings its cards in one after another, each rising
//! and fading in, with the app's animations on.
//!
//! ponytail: the miniature's Fluid lights are flat colours (C# drew a gradient and two radial lamps).

use std::cell::RefCell;
use std::rc::Rc;

use otb_core::{Point, Rect};
use otb_launcher::panel::{Painter, PanelContent, Placing, now_ms};
use otb_widgets::TextField;
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};
use windows::core::Result as WinResult;

use crate::blocks::{BlockPainter, Drag, FIRST_ID, Palette, Spots, ViewState, palette};
use crate::model::{Context, Host, Section, Writer};
use crate::pages_b::{Ask, Line};

const WIDTH: f32 = 1000.0;
const HEIGHT: f32 = 740.0;
const LEFT: f32 = 28.0;
const RIGHT: f32 = 28.0;
const PAGE_LEFT: f32 = 350.0;
const BODY: f32 = 104.0;
const BODY_BOTTOM: f32 = 720.0;
const LIST_BOTTOM: f32 = 664.0;
const ENTRY: f32 = 44.0;
const VERSIONS: [i32; 4] = [85, 90, 95, 100];
const VERSION_NAMES: [&str; 4] = ["8.5", "9.0", "9.5", "플루이드 베타"];
const ENTRY_COLOURS: [u32; 4] = [0x3478FD, 0x24A148, 0xF08A3C, 0x8A5CE6];
const VERSION_WORDS: [&str; 4] = [
    "묶음 중심의 기본 빠른 설정입니다. 밝기·음량과 보조 버튼이 같은 줄에 표시됩니다.",
    "항목별 이동·크기 조절과 독립된 보조 버튼을 지원합니다. 미디어에 웨이브 재생바가 표시됩니다.",
    "9.0의 배치를 유지하면서 실시간 배경 블러와 유리 가장자리 굴절·반사를 적용합니다.",
    "베타 · 9.5 다음 인터페이스입니다. 모든 패널의 유리 아래에 따뜻한 빛이 고이고 테두리가 빛을 받으며, 다이나믹 아일랜드가 스프링처럼 늘어났다 돌아옵니다. 리퀴드 글래스가 항상 켜집니다.",
];
const PREVIEW_SCALE: f32 = 0.72;
/// A page's cards come in over this long, each a little after the one before.
const ARRIVAL: f32 = 0.32;
const ARRIVAL_STAGGER: f32 = 0.045;

/// The miniature of quick settings in UI `version` (`UIVersionPreview.OnRender`), 130 x 132 DIPs at `origin`, scaled.
fn version_preview(p: &mut Painter<'_, '_>, origin: Point, version: i32) -> WinResult<()> {
    use otb_core::Color;
    let (glass, modern, fluid) = (version >= 95, version >= 90, version >= 100);
    let k = PREVIEW_SCALE;
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_ltrb(origin.x + x * k, origin.y + y * k, origin.x + (x + w) * k, origin.y + (y + h) * k);
    let argb = |v: u32| Color::new(((v >> 16) & 255) as f32 / 255.0, ((v >> 8) & 255) as f32 / 255.0, (v & 255) as f32 / 255.0, (v >> 24) as f32 / 255.0);
    p.fill(at(0.0, 0.0, 130.0, 132.0), 16.0 * k, argb(if glass { 0xFF45_6A7A } else { 0xFF45_4B50 }))?;
    if glass {
        p.fill(at(4.0, 4.0, 122.0, 124.0), 13.0 * k, argb(if fluid { 0xFF6A_5CA8 } else { 0xFF3A_8AA0 }))?;
    }
    let card = argb(if fluid { 0x66F4_EEF8 } else if glass { 0x589B_A6B1 } else { 0x747E_878C });
    let rim = (glass || fluid).then(|| argb(if fluid { 0xB0FF_FFFF } else { 0x78FF_FFFF }));
    let white = argb(0xFFFF_FFFF);
    let round = if fluid { 15.0 } else { 12.0 } * k;
    let plate = |p: &mut Painter<'_, '_>, r: Rect, corner: f32| -> WinResult<()> {
        p.fill(r, corner, card)?;
        match rim {
            Some(c) => p.outline(r, corner, 0.8, c),
            None => Ok(()),
        }
    };
    for x in [9.0, 69.0] {
        plate(p, at(x, 11.0, 52.0, 24.0), round)?;
        p.circle(Point::new(origin.x + (x + 12.0) * k, origin.y + 23.0 * k), 8.0 * k, white)?;
        p.fill(at(x + 25.0, 20.0, 18.0, 3.0), 1.5 * k, argb(0xDAFF_FFFF))?;
    }
    plate(p, at(9.0, 41.0, 112.0, 25.0), 12.0 * k)?;
    for i in 0..4 {
        p.circle(Point::new(origin.x + (25.0 + i as f32 * 27.0) * k, origin.y + 53.5 * k), 7.5 * k, argb(0x70FF_FFFF))?;
    }
    for i in 0..2 {
        let top = 72.0 + i as f32 * 21.0;
        plate(p, at(9.0, top, if modern { 88.0 } else { 112.0 }, 16.0), 8.0 * k)?;
        p.fill(at(9.0, top, if i == 0 { 58.0 } else { 31.0 }, 16.0), 8.0 * k, white)?;
        let (cx, r) = if modern { (113.0, 8.0) } else { (110.0, 5.0) };
        p.circle(Point::new(origin.x + cx * k, origin.y + (top + 8.0) * k), r * k, argb(0x90FF_FFFF))?;
    }
    plate(p, at(9.0, 114.0, 112.0, 9.0), 4.5 * k)?;
    if fluid {
        let tag = at(80.0, 2.0, 46.0, 13.0);
        p.fill(tag, 6.5 * k, argb(0xFFFF_8A3D))?;
        p.label("BETA", 8.5 * k.max(0.9), 600, TextAlign::Center, tag, white)?;
    }
    Ok(())
}

/// How far a card `index` of a page shown `seconds` ago has come in (0 just shown, 1 in place).
fn arrived(seconds: f32, index: usize) -> f32 {
    let t = ((seconds - ARRIVAL_STAGGER * index as f32) / ARRIVAL).clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

const CLOSE: i32 = 1;
const EXIT: i32 = 2;
const CLEAR_SEARCH: i32 = 3;
const DROP_AWAY: i32 = 4;
/// The search box's owner key among the fields.
const SEARCH: usize = usize::MAX;

/// What the window asks of the app beyond the pages' host: the worker answers and whether the C# app is installed.
pub struct SettingsServices {
    pub host: Box<dyn Host>,
    pub ask: Rc<dyn Ask>,
    pub classic: bool,
}

pub struct Settings {
    ctx: Rc<Context>,
    ask: Rc<dyn Ask>,
    place_line: Line,
    answer: Line,
    /// What a worker the app started for an action tells (the notification link, the C# removal).
    told: Line,
    classic: bool,
    sections: Vec<Section>,
    page: usize,
    page_scroll: f32,
    list_scroll: f32,
    page_extent: f32,
    list_extent: f32,
    view: Rc<RefCell<ViewState>>,
    spots: Spots,
    /// The one editor the window feeds: the focused field's words while it has the keyboard.
    editor: Rc<RefCell<TextField>>,
    query: String,
    dragging: Option<Drag>,
    /// The worker lines as last drawn.
    lines: (String, String),
    window: isize,
    close: bool,
    dark: bool,
    /// When the page on show came up (its cards come in), and whether the app's animations are on.
    shown_at: Option<std::time::Instant>,
    motion: bool,
}

impl Settings {
    /// The app's animations (`Animations` and Windows' own): off, pages show at once.
    pub fn set_motion(&mut self, on: bool) {
        self.motion = on;
    }

    /// Seconds since the page came up, while its cards are still coming in.
    fn arrival(&self) -> Option<f32> {
        let seconds = self.shown_at?.elapsed().as_secs_f32();
        (self.motion && seconds < ARRIVAL + ARRIVAL_STAGGER * 12.0).then_some(seconds)
    }

    pub fn new(services: SettingsServices) -> Self {
        let ctx = Context::new(services.host);
        Self {
            ctx,
            ask: services.ask,
            place_line: Line::default(),
            answer: Line::default(),
            told: Line::default(),
            classic: services.classic,
            sections: Vec::new(),
            page: 0,
            page_scroll: 0.0,
            list_scroll: 0.0,
            page_extent: 0.0,
            list_extent: 0.0,
            view: Rc::default(),
            spots: Spots::default(),
            editor: Rc::new(RefCell::new(TextField::new(200))),
            query: String::new(),
            dragging: None,
            lines: (String::new(), String::new()),
            window: 0,
            close: false,
            dark: false,
            shown_at: None,
            motion: true,
        }
    }

    /// The window's colours: the app's mode (`UITheme` 2 dark, 1 light, 0 following Windows' apps mode).
    pub fn set_dark(&mut self, dark: bool) {
        self.dark = dark;
    }

    /// A reply for a worker the app starts for an action: shown under the title when it comes.
    pub fn reply(&self) -> crate::pages_b::Reply {
        self.told.reply(self.window)
    }

    /// A line under the title (what the app answered an action with).
    pub fn say(&self, line: &str) {
        self.ctx.say(line);
    }

    fn writer(&self) -> Writer {
        Writer(Rc::clone(&self.ctx))
    }

    fn shown(&self, index: usize) -> bool {
        self.sections.get(index).is_some_and(|s| s.visible.as_ref().is_none_or(|v| v()))
    }

    /// The pages the search leaves (all of them without a question).
    fn matches(&self) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        (0..self.sections.len())
            .filter(|&i| self.shown(i))
            .filter(|&i| {
                let s = &self.sections[i];
                query.is_empty() || otb_i18n::t(&s.name).to_lowercase().contains(&query) || s.keywords.to_lowercase().contains(&query) || s.name.to_lowercase().contains(&query) || s.summary.to_lowercase().contains(&query)
            })
            .collect()
    }

    /// Moves the keyboard to `owner` (a field, the search, or none): the field left keeps the editor's words, and a
    /// field that commits on leaving does.
    fn focus(&mut self, owner: Option<usize>) {
        let window = HWND(self.window as *mut _);
        let mut view = self.view.borrow_mut();
        if view.focused == owner {
            return;
        }
        if let Some(old) = view.focused {
            let text = self.editor.borrow().shown();
            if old != SEARCH
                && let Some(field) = view.fields.get_mut(&old)
            {
                field.text = text.clone();
                if field.commit_on_leave
                    && let Some(commit) = field.commit.clone()
                {
                    drop(view);
                    commit(&text);
                    view = self.view.borrow_mut();
                }
            }
        }
        view.focused = owner;
        let (text, masked) = match owner {
            Some(SEARCH) => (self.query.clone(), false),
            Some(k) => view.fields.get(&k).map_or((String::new(), false), |f| (f.text.clone(), f.masked)),
            None => (String::new(), false),
        };
        drop(view);
        let mut editor = self.editor.borrow_mut();
        editor.set_masked(masked);
        editor.set_text(&text, now_ms());
        otb_widgets::text_field_host::set_focus(&mut editor, window, owner.is_some(), now_ms());
    }

    fn choose(&mut self, index: usize) {
        if index != self.page {
            self.page = index;
            self.page_scroll = 0.0;
            self.shown_at = Some(std::time::Instant::now());
            self.view.borrow_mut().combo = None;
        }
    }

    fn left(&mut self, p: &mut Painter<'_, '_>, pal: Palette) -> WinResult<()> {
        let right = if self.list_extent > LIST_BOTTOM - BODY { 319.0 } else { 323.0 };
        let view_rect = Rect::from_ltrb(LEFT, BODY, 330.0, LIST_BOTTOM);
        let mut extent = 0.0;
        let matches = self.matches();
        let list_scroll = self.list_scroll;
        let page = self.page;
        let ctx = Rc::clone(&self.ctx);
        let sections: Vec<(String, &'static str, String)> = self.sections.iter().map(|s| (s.name.clone(), s.icon, s.summary.clone())).collect();
        let query_empty = self.query.trim().is_empty();
        let list_most = (self.list_extent - (LIST_BOTTOM - BODY)).max(0.0);
        p.scrolled(view_rect, (list_scroll > 0.5, list_scroll < list_most - 0.5), |p| {
            let mut y = BODY - list_scroll;
            p.label(&otb_i18n::t("UI 버전"), 13.0, 400, TextAlign::Leading, Rect::from_ltrb(43.0, y, right, y + 19.0), pal.muted)?;
            y += 26.0;
            let preview_h = 132.0 * PREVIEW_SCALE + 14.0;
            p.fill(Rect::from_ltrb(LEFT, y, right, y + 68.0 + preview_h), 24.0, pal.card)?;
            let version = ctx.prefs.borrow().int("UIVersion", 85);
            let chosen: i32 = if version >= 100 { 3 } else if version >= 95 { 2 } else if version >= 90 { 1 } else { 0 };
            let at = chosen as usize;
            version_preview(p, Point::new(LEFT + 18.0, y + 62.0), VERSIONS[at])?;
            let words_left = LEFT + 18.0 + 130.0 * PREVIEW_SCALE + 14.0;
            p.label(&otb_i18n::t("미리보기"), 11.0, 400, TextAlign::Leading, Rect::from_ltrb(words_left, y + 62.0, right - 14.0, y + 78.0), pal.muted)?;
            p.paragraph(&otb_i18n::t(VERSION_WORDS[at]), 11.0, 400, TextAlign::Leading, Rect::from_ltrb(words_left, y + 80.0, right - 14.0, y + 62.0 + 132.0 * PREVIEW_SCALE), pal.text)?;
            let mut painter = BlockPainter { p, palette: pal, state: Rc::clone(&self.view), spots: &mut self.spots, draw: true, editor: None, arrival: None };
            let w = Writer(Rc::clone(&ctx));
            painter.combo_box(
                Rect::from_ltrb(47.0, y + 12.0, right - 18.0, y + 56.0),
                1,
                VERSION_NAMES.map(otb_i18n::t).to_vec(),
                chosen,
                Rc::new(move |i| {
                    if let Some(&next) = VERSIONS.get(i as usize)
                        && w.int("UIVersion", 85) != next
                    {
                        w.set_int("UIVersion", next);
                    }
                }),
            )?;
            y += 80.0 + preview_h;
            if matches.is_empty() {
                painter.p.label(&otb_i18n::t("검색 결과가 없습니다"), 14.0, 400, TextAlign::Center, Rect::from_ltrb(LEFT, y + 16.0, right, y + 48.0), pal.muted)?;
                y += 64.0;
            } else {
                painter.p.fill(Rect::from_ltrb(LEFT, y, right, y + matches.len() as f32 * ENTRY + 8.0), 24.0, pal.card)?;
                y += 4.0;
                for &index in &matches {
                    let (name, icon, summary) = &sections[index];
                    let top = y;
                    let shade = Rect::from_ltrb(LEFT + 8.0, top + 2.0, right - 6.0, top + ENTRY - 2.0);
                    let selected = index == page;
                    let name = otb_i18n::t(name);
                    let summary = otb_i18n::t(summary);
                    let pick = Rc::new(std::cell::Cell::new(None));
                    let chosen = Rc::clone(&pick);
                    painter.button(Rect::from_ltrb(LEFT + 4.0, top, right - 4.0, top + ENTRY), Rc::new(move || chosen.set(Some(index))), |p| {
                        if selected {
                            p.fill(shade, 17.0, pal.accent_light)?;
                        }
                        let centre = Point::new(shade.left + 19.0, top + ENTRY / 2.0);
                        p.circle(centre, 14.0, Palette::colour(ENTRY_COLOURS[index % 4]))?;
                        p.named(icon, centre, 17.0, pal.white, None)?;
                        p.label(&name, 14.0, 600, TextAlign::Leading, Rect::from_ltrb(shade.left + 43.0, top + 4.0, right - 12.0, top + 24.0), pal.text)?;
                        p.label(&summary, 10.0, 400, TextAlign::Leading, Rect::from_ltrb(shade.left + 43.0, top + 25.0, right - 12.0, top + 39.0), pal.muted)
                    })?;
                    PICKS.with(|picks| picks.borrow_mut().push(pick));
                    y += ENTRY;
                }
                y += 12.0;
            }
            if query_empty {
                let exit = Rect::from_ltrb(LEFT, y + 8.0, right, y + 64.0);
                let id = FIRST_ID + painter.spots.clicks.len() as i32;
                painter.spots.clicks.push(Rc::new(|| {}));
                EXIT_ID.with(|e| e.set(id));
                painter.p.press(id, exit, |p| {
                    p.fill(exit, 20.0, pal.card)?;
                    p.named("power", Point::new(exit.left + 29.0, exit.top + 28.0), 21.0, pal.red, None)?;
                    p.label(&otb_i18n::t("One TaskBar 종료"), 14.0, 600, TextAlign::Leading, Rect::from_ltrb(exit.left + 51.0, exit.top + 8.0, exit.right - 10.0, exit.top + 29.0), pal.red)?;
                    p.label(&otb_i18n::t("Windows 작업표시줄을 복원합니다"), 11.0, 400, TextAlign::Leading, Rect::from_ltrb(exit.left + 51.0, exit.top + 30.0, exit.right - 10.0, exit.bottom - 5.0), pal.muted)
                })?;
                y += 64.0;
            }
            extent = y + list_scroll - BODY;
            Ok(())
        })?;
        self.list_extent = extent;
        // The search box at the foot.
        let pill = Rect::from_ltrb(LEFT, 674.0, 323.0, BODY_BOTTOM);
        p.fill(pill, 23.0, pal.card)?;
        p.outline(pill, 23.0, 0.7, pal.stroke)?;
        p.named("search", Point::new(pill.left + 30.0, 697.0), 18.0, pal.muted, None)?;
        let text = Rect::from_ltrb(77.0, 685.0, if self.query.is_empty() { 310.0 } else { 284.0 }, 710.0);
        if self.view.borrow().focused == Some(SEARCH) {
            let editor = Rc::clone(&self.editor);
            p.text_field(&mut editor.borrow_mut(), text, 15.0, pal.text, &otb_i18n::t("설정 검색"), pal.muted)?;
        } else {
            let shown = if self.query.is_empty() { otb_i18n::t("설정 검색") } else { self.query.clone() };
            p.label(&shown, 15.0, 400, TextAlign::Leading, text, if self.query.is_empty() { pal.muted } else { pal.text })?;
        }
        self.spots.fields.push((pill, SEARCH));
        if !self.query.is_empty() {
            let clear = Rect::from_ltrb(287.0, 683.0, 315.0, 711.0);
            p.press(CLEAR_SEARCH, clear, |p| p.named("close", Point::new(301.0, 697.0), 15.0, pal.muted, None))?;
        }
        Ok(())
    }

    fn page(&mut self, p: &mut Painter<'_, '_>, pal: Palette) -> WinResult<()> {
        let Some(section) = self.sections.get(self.page) else { return Ok(()) };
        let view = Rect::from_ltrb(PAGE_LEFT - 2.0, BODY, WIDTH - RIGHT + 2.0, BODY_BOTTOM);
        let right = if self.page_extent > BODY_BOTTOM - BODY { 963.0 } else { 967.0 };
        let y = BODY - self.page_scroll;
        let name = otb_i18n::t(&section.name);
        let blocks = section.blocks.clone();
        let mut bottom = 0.0;
        let editor = Rc::clone(&self.editor);
        let state = Rc::clone(&self.view);
        let arrival = self.arrival();
        let spots = &mut self.spots;
        let (scroll, most) = (self.page_scroll, (self.page_extent - (BODY_BOTTOM - BODY)).max(0.0));
        p.scrolled(view, (scroll > 0.5, scroll < most - 0.5), |p| {
            let k = arrival.map_or(1.0, |t| arrived(t, 0));
            p.moved(0.0, 12.0 * (1.0 - k), k, |p| p.label(&name, 28.0, 700, TextAlign::Leading, Rect::from_ltrb(PAGE_LEFT + 8.0, y, right, y + 36.0), pal.text))?;
            let mut painter = BlockPainter { p, palette: pal, state, spots, draw: true, editor: Some(&editor), arrival };
            bottom = painter.cards(&blocks, PAGE_LEFT, right, y + 48.0, view)?;
            Ok(())
        })?;
        self.page_extent = bottom + self.page_scroll - BODY - 16.0;
        // The scroll bar.
        let (seen, limit) = (BODY_BOTTOM - BODY, self.page_extent - (BODY_BOTTOM - BODY));
        if limit > 0.5 {
            let thumb = (seen * seen / self.page_extent).max(40.0);
            let top = BODY + (seen - thumb) * (self.page_scroll / limit).clamp(0.0, 1.0);
            p.fill(Rect::from_ltrb(right + 4.0, top, right + 8.0, top + thumb), 2.0, pal.accent_light)?;
        }
        Ok(())
    }

    fn drop_down(&mut self, p: &mut Painter<'_, '_>, pal: Palette) -> WinResult<()> {
        let Some(combo) = self.view.borrow().combo.clone() else { return Ok(()) };
        // A press anywhere else only closes it.
        p.spot(DROP_AWAY, Rect::from_ltrb(0.0, 0.0, WIDTH, HEIGHT));
        let count = combo.options.len();
        let content = count as f32 * 42.0;
        let tall = content.min(320.0) + 10.0;
        let mut top = combo.rect.bottom + 5.0;
        if top + tall > HEIGHT - 8.0 {
            top = (combo.rect.top - 5.0 - tall).max(8.0);
        }
        let card = Rect::from_ltrb(combo.rect.left, top, combo.rect.right, top + tall);
        p.fill(card, 14.0, pal.card)?;
        p.outline(card, 14.0, 1.0, pal.stroke)?;
        let scroll = combo.scroll.clamp(0.0, (content - (tall - 10.0)).max(0.0));
        let inside = Rect::from_ltrb(card.left, card.top + 5.0, card.right, card.bottom - 5.0);
        let state = Rc::clone(&self.view);
        let spots = &mut self.spots;
        p.clipped(inside, |p| {
            let mut painter = BlockPainter { p, palette: pal, state: Rc::clone(&state), spots, draw: true, editor: None, arrival: None };
            for (i, label) in combo.options.iter().enumerate() {
                let y = inside.top + i as f32 * 42.0 - scroll;
                if y + 42.0 < inside.top || y > inside.bottom {
                    continue;
                }
                let item = Rect::from_ltrb(card.left + 6.0, y + 2.0, card.right - 6.0, y + 40.0);
                let selected = i as i32 == combo.selected;
                let (pick, view) = (Rc::clone(&combo.pick), Rc::clone(&state));
                let label = label.clone();
                painter.button(
                    item,
                    Rc::new(move || {
                        view.borrow_mut().combo = None;
                        pick(i as i32);
                    }),
                    |p| {
                        if selected {
                            p.fill(item, 10.0, pal.accent)?;
                        }
                        p.label(&label, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(item.left + 12.0, item.top, item.right - 12.0, item.bottom), if selected { pal.white } else { pal.text })
                    },
                )?;
            }
            Ok(())
        })
    }
}

thread_local! {
    /// The page picks the list's entries ask for (read after the press that set one).
    static PICKS: RefCell<Vec<Rc<std::cell::Cell<Option<usize>>>>> = const { RefCell::new(Vec::new()) };
    static EXIT_ID: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

impl Palette {
    pub fn colour(v: u32) -> otb_core::Color {
        otb_core::Color::from_rgb(v, 1.0)
    }
}

impl PanelContent for Settings {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
        self.ctx.window.set(self.window);
    }

    fn ordinary_window(&self) -> bool {
        true
    }

    fn closes_outside(&self) -> bool {
        false
    }

    fn text_field(&self) -> Option<Rc<RefCell<TextField>>> {
        Some(Rc::clone(&self.editor))
    }

    fn text_changed(&mut self) {
        if self.view.borrow().focused == Some(SEARCH) {
            self.query = self.editor.borrow().shown();
            self.list_scroll = 0.0;
            // A question takes the first page it finds.
            if let Some(&first) = self.matches().first()
                && !self.query.trim().is_empty()
            {
                self.choose(first);
            }
        }
    }

    fn key(&mut self, vk: u16) -> bool {
        // Enter commits the focused field.
        if vk == windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0 {
            let focused = self.view.borrow().focused;
            if let Some(k) = focused.filter(|&k| k != SEARCH) {
                let text = self.editor.borrow().shown();
                let commit = {
                    let mut view = self.view.borrow_mut();
                    view.fields.get_mut(&k).and_then(|f| {
                        f.text = text.clone();
                        f.commit.clone()
                    })
                };
                if let Some(commit) = commit {
                    commit(&text);
                }
                return true;
            }
        }
        false
    }

    fn load(&mut self) {
        self.ctx.prefs.borrow_mut().load();
        // §5.1-2: once, the Fluid page's own speed folds into the one animation speed.
        if otb_storage::DataStore::from_env().writable() {
            let mut changed = false;
            self.ctx.prefs.borrow_mut().edit(|m| changed = crate::pages_b::migrate_fluid_speed(m));
            if changed {
                self.ctx.host.changed("FluidMotionSpeed");
            }
        }
        let w = self.writer();
        self.sections = crate::pages_b::build_sections(&w, &self.ask, &self.place_line, &self.answer, self.classic);
        *self.view.borrow_mut() = ViewState::default();
        (self.close, self.page_scroll, self.list_scroll, self.query) = (false, 0.0, 0.0, String::new());
        self.shown_at = Some(std::time::Instant::now());
        if self.page >= self.sections.len() || !self.shown(self.page) {
            self.page = 0;
        }
        self.ctx.say("");
    }

    fn left(&mut self) {
        self.focus(None);
        self.view.borrow_mut().combo = None;
    }

    fn released(&mut self) {
        self.sections.clear();
        self.spots = Spots::default();
    }

    /// The charge preview plays frame by frame until it ends, and a page's cards come in; otherwise nothing moves.
    fn step(&mut self, _dt: f64) -> bool {
        if self.arrival().is_none() {
            self.shown_at = None;
        }
        self.view.borrow().charging() || self.shown_at.is_some()
    }

    fn poll(&mut self) -> bool {
        // A page's write, or a worker's answer, asks for a redraw; nothing else does.
        let lines = (self.place_line.get(), self.answer.get());
        let answered = lines != self.lines;
        self.lines = lines;
        let told = std::mem::take(&mut *self.told.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if !told.is_empty() {
            self.ctx.say(&told);
            return true;
        }
        self.ctx.dirty.replace(false) || answered
    }

    fn preferred(&self) -> (f32, f32) {
        (WIDTH, HEIGHT)
    }

    fn position(&self, size: (f32, f32), at: &Placing) -> Point {
        Point::new(at.work.left + (at.work.width() - size.0) / 2.0, at.work.top + (at.work.height() - size.1) / 2.0)
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let pal = palette(self.dark);
        self.spots = Spots::default();
        PICKS.with(|picks| picks.borrow_mut().clear());
        p.fill(Rect::from_ltrb(0.0, 0.0, WIDTH, HEIGHT), 28.0, pal.surface)?;
        p.outline(Rect::from_ltrb(0.0, 0.0, WIDTH, HEIGHT), 28.0, 1.0, pal.stroke)?;
        p.label(&otb_i18n::t("설정"), 32.0, 700, TextAlign::Leading, Rect::from_ltrb(35.0, 36.0, 300.0, 82.0), pal.text)?;
        let close = Rect::from_ltrb(935.0, 41.0, 971.0, 77.0);
        p.press(CLOSE, close, |p| p.named("close", Point::new(953.0, 59.0), 19.0, pal.text, None))?;
        let status = self.ctx.status.borrow().clone();
        if !status.is_empty() {
            p.label(&status, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(33.0, 82.0, WIDTH - 33.0, 101.0), pal.muted)?;
        }
        self.left(p, pal)?;
        self.page(p, pal)?;
        self.drop_down(p, pal)
    }

    fn pointer(&mut self, message: u32, at: Point) -> bool {
        match message {
            WM_LBUTTONDOWN => {
                if self.view.borrow().combo.is_none()
                    && let Some(drag) = self.spots.drags.iter().find(|d| at.x >= d.rect.left && at.x < d.rect.right && at.y >= d.rect.top && at.y < d.rect.bottom).cloned()
                {
                    self.view.borrow_mut().slider = Some((drag.key, drag.value_at(at.x)));
                    self.dragging = Some(drag);
                    return true;
                }
                // A press on a text box gives it the keyboard; anywhere else takes it away.
                let field = self.spots.fields.iter().rev().find(|(r, _)| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom).map(|(_, k)| *k);
                self.focus(field);
                false
            }
            WM_MOUSEMOVE => match &self.dragging {
                Some(drag) => {
                    self.view.borrow_mut().slider = Some((drag.key, drag.value_at(at.x)));
                    true
                }
                None => false,
            },
            WM_LBUTTONUP => match self.dragging.take() {
                Some(drag) => {
                    // The value is written once, when the pointer lets go.
                    let next = drag.value_at(at.x);
                    self.view.borrow_mut().slider = None;
                    if let (Some(get), Some(set)) = (&drag.get, &drag.set)
                        && get() != next
                    {
                        set(next);
                    }
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    fn wheel(&mut self, delta: i16, at: Point) -> bool {
        let step = -f32::from(delta) / 120.0 * 80.0;
        if let Some(combo) = self.view.borrow_mut().combo.as_mut() {
            combo.scroll = (combo.scroll + step).max(0.0);
            return true;
        }
        if at.x < PAGE_LEFT - 10.0 {
            self.list_scroll = (self.list_scroll + step).clamp(0.0, (self.list_extent - (LIST_BOTTOM - BODY)).max(0.0));
        } else {
            self.page_scroll = (self.page_scroll + step).clamp(0.0, (self.page_extent - (BODY_BOTTOM - BODY)).max(0.0));
        }
        true
    }

    fn pressed(&mut self, id: i32) {
        match id {
            CLOSE => self.close = true,
            CLEAR_SEARCH => {
                self.query.clear();
                if self.view.borrow().focused == Some(SEARCH) {
                    self.editor.borrow_mut().set_text("", now_ms());
                }
            }
            DROP_AWAY => self.view.borrow_mut().combo = None,
            EXIT => {}
            id if id >= FIRST_ID => {
                if EXIT_ID.with(std::cell::Cell::get) == id {
                    self.ctx.host.action("quit", 0);
                    return;
                }
                // The focused field's words go into it before its button acts.
                let focused = self.view.borrow().focused.filter(|&k| k != SEARCH);
                if let Some(k) = focused {
                    let text = self.editor.borrow().shown();
                    if let Some(f) = self.view.borrow_mut().fields.get_mut(&k) {
                        f.text = text;
                    }
                }
                if let Some(click) = self.spots.click(id) {
                    click();
                }
                let picked = PICKS.with(|picks| picks.borrow().iter().find_map(|p| p.take()));
                if let Some(index) = picked {
                    self.choose(index);
                }
            }
            _ => {}
        }
    }

    fn back(&mut self) -> bool {
        let mut view = self.view.borrow_mut();
        if view.combo.take().is_some() {
            return true;
        }
        false
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }
}
